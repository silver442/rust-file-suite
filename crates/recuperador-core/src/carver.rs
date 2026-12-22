//! Motor de carving: busca headers en un flujo de chunks, detecta el final de
//! cada archivo (footer o recorrido de boxes MP4) y lo vuelca a disco.
//!
//! El estado entre chunks son dos cosas:
//! - `carry`: los últimos bytes del chunk anterior que aún no se pudieron
//!   decidir (podrían ser el inicio de un header o de un footer partido).
//! - `active`: el archivo que se está extrayendo, si lo hay. Puede abarcar
//!   cualquier número de chunks; se escribe en streaming, sin cargarlo entero.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::mem;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::mp4::{self, BoxHeader, Walk};
use crate::signatures::{End, HeaderCheck, SIGNATURES, Signature};

/// Opciones del carving (vienen de la línea de comandos).
#[derive(Debug, Clone)]
pub struct Config {
    /// Formatos a buscar.
    pub types: Vec<&'static Signature>,
    /// Los archivos más pequeños se descartan (miniaturas, basura).
    pub min_size: u64,
    /// Sustituye el límite máximo de cada formato.
    pub max_size: Option<u64>,
    /// Escanea y cuenta sin crear ni escribir nada en disco.
    pub dry_run: bool,
    /// Descarta duplicados exactos (mismo SHA-256).
    pub dedup: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            types: SIGNATURES.iter().collect(),
            min_size: 0,
            max_size: None,
            dry_run: false,
            dedup: true,
        }
    }
}

/// Un archivo recuperado con éxito.
#[derive(Debug)]
pub struct Recovered {
    /// En `--dry-run`, la ruta que tendría (no existe).
    pub path: PathBuf,
    pub kind: &'static str,
    pub offset: u64,
    pub size: u64,
}

/// Resultado final del carving.
#[derive(Debug)]
pub struct Report {
    pub recovered: Vec<Recovered>,
    /// Archivos empezados pero borrados (sin final válido o > límite).
    pub discarded: usize,
    /// Headers rechazados por la validación estructural (no se creó archivo).
    pub rejected: usize,
    /// Completos pero idénticos (SHA-256) a uno ya recuperado.
    pub duplicates: usize,
    /// Completos pero por debajo de `min_size`.
    pub too_small: usize,
}

/// Archivo en curso de extracción. Se escribe en `<offset>.<ext>.part` y solo
/// se renombra a su nombre final cuando se completa.
struct Active {
    sig: &'static Signature,
    start: u64,
    max: u64,
    part_path: PathBuf,
    /// `None` en `--dry-run`: se cuenta todo, pero no se escribe nada.
    out: Option<BufWriter<File>>,
    written: u64,
    /// SHA-256 calculado al vuelo mientras se escribe, sin releer el archivo.
    hasher: Option<Sha256>,
    /// Estado del recorrido de boxes (solo formatos `End::Boxes`).
    walk: Option<Walk>,
}

impl Active {
    /// Escribe `data` si no se supera `max`. Devuelve `Ok(false)` si el
    /// límite se superaría (el llamador descarta el archivo).
    fn write(&mut self, data: &[u8]) -> io::Result<bool> {
        if self.written + data.len() as u64 > self.max {
            return Ok(false);
        }
        // `if let Some(x) = &mut opt` presta mutablemente el contenido del
        // `Option` sin sacarlo de `self`.
        if let Some(out) = &mut self.out {
            out.write_all(data)?;
        }
        if let Some(hasher) = &mut self.hasher {
            hasher.update(data);
        }
        self.written += data.len() as u64;
        Ok(true)
    }

    /// Cierra y borra el `.part`. Recibe `self` por valor: tras llamar a
    /// `discard`, el `Active` deja de existir (el compilador impide reusarlo).
    fn discard(self) -> io::Result<()> {
        match self.out {
            Some(out) => {
                drop(out); // cerrar el handle antes de borrar (necesario en Windows)
                fs::remove_file(&self.part_path)
            }
            None => Ok(()),
        }
    }
}

pub struct Carver {
    out_dir: PathBuf,
    config: Config,
    /// Bytes de cola a arrastrar entre chunks para no perder un header
    /// partido (incluye el `header_offset` del MP4).
    lookahead: usize,
    carry: Vec<u8>,
    carry_start: u64,
    active: Option<Active>,
    recovered: Vec<Recovered>,
    seen: HashSet<[u8; 32]>,
    discarded: usize,
    rejected: usize,
    duplicates: usize,
    too_small: usize,
}

impl Carver {
    /// Crea el carver y su carpeta de salida (si no existe y no es dry-run).
    pub fn new(out_dir: &Path, config: Config) -> io::Result<Self> {
        if !config.dry_run {
            fs::create_dir_all(out_dir)?;
        }
        let lookahead = config
            .types
            .iter()
            .map(|s| s.header_offset + s.header.len())
            .max()
            .unwrap_or(1);
        Ok(Self {
            out_dir: out_dir.to_path_buf(),
            config,
            lookahead,
            carry: Vec::new(),
            carry_start: 0,
            active: None,
            recovered: Vec::new(),
            seen: HashSet::new(),
            discarded: 0,
            rejected: 0,
            duplicates: 0,
            too_small: 0,
        })
    }

    /// Procesa el chunk que empieza en el offset absoluto `offset`. Los
    /// chunks deben llegar en orden y sin huecos.
    pub fn process(&mut self, offset: u64, chunk: &[u8]) -> io::Result<()> {
        // `mem::take` saca el Vec de `self.carry` dejando uno vacío en su
        // lugar: tomamos ownership sin clonar y sin pelear con el borrow checker.
        let mut buf = mem::take(&mut self.carry);
        debug_assert_eq!(self.carry_start + buf.len() as u64, offset);
        let base = offset - buf.len() as u64;
        buf.extend_from_slice(chunk);
        self.scan(&buf, base, false)
    }

    /// Archivos recuperados hasta ahora (para el reporte de progreso).
    pub fn recovered_count(&self) -> usize {
        self.recovered.len()
    }

    /// Avisa de que el próximo chunk empieza en `resume_at` y NO continúa al
    /// anterior (p. ej. se saltó una zona ocupada del volumen). El tramo actual
    /// se cierra como si fuera un EOF: así nunca se pegan dos zonas separadas
    /// del disco como si fueran un solo archivo contiguo.
    pub fn discontinuity(&mut self, resume_at: u64) -> io::Result<()> {
        self.end_stream()?;
        self.carry_start = resume_at;
        Ok(())
    }

    /// Termina el flujo (EOF): resuelve lo pendiente en `carry` y cierra el
    /// archivo activo.
    pub fn finish(mut self) -> io::Result<Report> {
        self.end_stream()?;
        Ok(Report {
            recovered: self.recovered,
            discarded: self.discarded,
            rejected: self.rejected,
            duplicates: self.duplicates,
            too_small: self.too_small,
        })
    }

    /// Fin de un tramo contiguo: resuelve `carry` con semántica de EOF y
    /// cierra el archivo activo. Un MP4 que acaba justo aquí tras un box
    /// completo es válido; cualquier otro archivo a medias se descarta (y su
    /// `.part` se borra). Deja `carry` vacío.
    fn end_stream(&mut self) -> io::Result<()> {
        let buf = mem::take(&mut self.carry);
        self.scan(&buf, self.carry_start, true)?;
        if let Some(active) = self.active.take() {
            let at_box_end = active
                .walk
                .as_ref()
                .is_some_and(|w| w.next_box == active.written);
            if at_box_end {
                self.end_boxes(active)?;
            } else {
                self.drop_active(active)?;
            }
        }
        Ok(())
    }

    /// Recorre `buf` (cuyo byte 0 está en el offset absoluto `base`).
    /// Si `eof` es `false`, deja en `carry` lo que aún no se puede decidir.
    fn scan(&mut self, buf: &[u8], base: u64, eof: bool) -> io::Result<()> {
        // Próximo inicio de cada formato en `buf`: `None` = sin buscar aún,
        // `Some(None)` = no aparece más. Evita reescanear el chunk entero por
        // cada firma tras cada header rechazado (coste cuadrático).
        let mut hits: Vec<Option<Option<usize>>> = vec![None; self.config.types.len()];
        let mut pos = 0;
        while pos < buf.len() {
            let rest = &buf[pos..];

            // `Option::take` saca el valor y deja `None`: si no lo volvemos a
            // poner en `self.active`, el archivo queda cerrado/descartado.
            let Some(mut active) = self.active.take() else {
                // --- Sin archivo activo: buscar el inicio más cercano. ---
                // El header se busca a partir de `header_offset`, así el
                // índice encontrado es directamente el inicio del archivo.
                let found = self
                    .config
                    .types
                    .iter()
                    .zip(hits.iter_mut())
                    .filter_map(|(&sig, hit)| {
                        if matches!(hit, Some(Some(at)) if *at < pos) {
                            *hit = None; // quedó atrás: volver a buscar
                        }
                        let at = *hit.get_or_insert_with(|| {
                            let rest = buf.get(pos + sig.header_offset..)?;
                            find(rest, sig.header).map(|i| pos + i)
                        });
                        at.map(|at| (at, sig))
                    })
                    .min_by_key(|(at, _)| *at);
                match found {
                    Some((at, sig)) => {
                        let header_len = match sig.validate.map(|f| f(&buf[at..])) {
                            None => sig.header_offset + sig.header.len(),
                            Some(HeaderCheck::Valid(n)) => n,
                            // Falso positivo (o cabecera cortada por el EOF):
                            // seguir buscando justo después de este byte.
                            Some(HeaderCheck::Invalid) => {
                                self.rejected += 1;
                                pos = at + 1;
                                continue;
                            }
                            Some(HeaderCheck::NeedMore) if eof => {
                                self.rejected += 1;
                                pos = at + 1;
                                continue;
                            }
                            // Aún no se puede decidir: arrastrar todo desde el
                            // header (sin crear archivo) hasta el próximo chunk.
                            Some(HeaderCheck::NeedMore) => {
                                return self.set_carry(buf, base, at);
                            }
                        };
                        let mut active = self.open(sig, base + at as u64, header_len)?;
                        if active.write(&buf[at..at + header_len])? {
                            self.active = Some(active);
                            pos = at + header_len;
                        } else {
                            self.drop_active(active)?;
                            pos = at + 1;
                        }
                    }
                    None if eof => pos = buf.len(),
                    None => {
                        // Guardar la cola por si hay un header partido.
                        let keep = rest.len().min(self.lookahead - 1);
                        return self.set_carry(buf, base, buf.len() - keep);
                    }
                }
                continue;
            };

            match active.sig.end {
                // --- Formato con footer: buscarlo. ---
                End::Footer {
                    footer,
                    trailing_eol,
                } => match find(rest, footer) {
                    Some(i) => {
                        let after = i + footer.len();
                        let eol = if trailing_eol {
                            eol_len(&rest[after..], eof)
                        } else {
                            Some(0)
                        };
                        match eol {
                            Some(extra) => {
                                let end = after + extra;
                                if active.write(&rest[..end])? {
                                    self.complete(active)?;
                                    pos += end;
                                } else {
                                    self.drop_active(active)?; // superó el límite
                                }
                            }
                            None => {
                                // Footer encontrado pero el posible EOL está en
                                // el próximo chunk: escribir hasta el footer y
                                // arrastrar el footer para re-evaluarlo.
                                if active.write(&rest[..i])? {
                                    self.active = Some(active);
                                    return self.set_carry(buf, base, pos + i);
                                }
                                self.drop_active(active)?;
                            }
                        }
                    }
                    None if eof => {
                        self.drop_active(active)?; // EOF sin footer: incompleto
                        pos = buf.len();
                    }
                    None => {
                        // Escribir todo menos una cola de `footer.len() - 1`
                        // bytes, que podría ser el inicio de un footer partido.
                        let keep = rest.len().min(footer.len() - 1);
                        let safe = rest.len() - keep;
                        if active.write(&rest[..safe])? {
                            self.active = Some(active);
                            return self.set_carry(buf, base, pos + safe);
                        }
                        // Superó el límite: descartar y seguir buscando headers
                        // desde `pos` (el bucle vuelve a la rama sin archivo).
                        self.drop_active(active)?;
                    }
                },

                // --- MP4: recorrer boxes de nivel superior. ---
                End::Boxes => {
                    let next_box = active.walk.as_ref().map_or(0, |w| w.next_box);
                    if active.written < next_box {
                        // Dentro de un box: copiar su contenido tal cual, en
                        // streaming (un `mdat` puede medir cientos de MiB).
                        let n = (next_box - active.written).min(rest.len() as u64) as usize;
                        if active.write(&rest[..n])? {
                            self.active = Some(active);
                        } else {
                            self.drop_active(active)?;
                        }
                        pos += n;
                        continue;
                    }
                    // En la frontera entre boxes: leer la siguiente cabecera.
                    match mp4::parse_box(rest) {
                        // Cabecera partida entre chunks: esperar al siguiente.
                        BoxHeader::NeedMore if !eof => {
                            self.active = Some(active);
                            return self.set_carry(buf, base, pos);
                        }
                        BoxHeader::Box { size, kind }
                            if kind != *b"ftyp" && active.written + size <= active.max =>
                        {
                            if let Some(walk) = &mut active.walk {
                                walk.push(kind, size);
                            }
                            self.active = Some(active);
                        }
                        // Basura, otro `ftyp` (empieza otro video), un box que
                        // excede el límite o EOF: el archivo termina al final
                        // del último box válido, sin escribir estos bytes, y
                        // el escaneo sigue desde `pos`.
                        _ => self.end_boxes(active)?,
                    }
                }
            }
        }
        self.set_carry(buf, base, buf.len())
    }

    /// Guarda `buf[from..]` como cola para el próximo chunk.
    fn set_carry(&mut self, buf: &[u8], base: u64, from: usize) -> io::Result<()> {
        self.carry = buf[from..].to_vec();
        self.carry_start = base + from as u64;
        Ok(())
    }

    fn open(&self, sig: &'static Signature, start: u64, header_len: usize) -> io::Result<Active> {
        let part_path = self.out_dir.join(format!("0x{start:08x}.{}.part", sig.ext));
        let out = if self.config.dry_run {
            None
        } else {
            Some(BufWriter::new(File::create(&part_path)?))
        };
        Ok(Active {
            sig,
            start,
            max: self.config.max_size.unwrap_or(sig.max_size),
            part_path,
            out,
            written: 0,
            // `bool::then` devuelve `Some(f())` si es `true` y `None` si no.
            hasher: self.config.dedup.then(Sha256::new),
            walk: matches!(sig.end, End::Boxes).then(|| Walk::new(header_len as u64)),
        })
    }

    /// Fin de un MP4: válido solo si se vieron `moov` y `mdat`.
    fn end_boxes(&mut self, active: Active) -> io::Result<()> {
        if active.walk.as_ref().is_some_and(Walk::is_complete) {
            self.complete(active)
        } else {
            self.drop_active(active)
        }
    }

    /// Archivo completo: aplicar filtros (tamaño mínimo, duplicados) y, si
    /// pasa, cerrar y renombrar a `NNNN_0xOFFSET.ext`.
    fn complete(&mut self, mut active: Active) -> io::Result<()> {
        if active.written < self.config.min_size {
            self.too_small += 1;
            return active.discard();
        }
        if let Some(hasher) = active.hasher.take() {
            let digest: [u8; 32] = hasher.finalize().into();
            // `insert` devuelve `false` si el hash ya estaba: duplicado.
            if !self.seen.insert(digest) {
                self.duplicates += 1;
                return active.discard();
            }
        }
        let Active {
            sig,
            start,
            part_path,
            out,
            written,
            ..
        } = active;
        let name = format!("{:04}_0x{start:08x}.{}", self.recovered.len() + 1, sig.ext);
        let path = self.out_dir.join(name);
        if let Some(mut out) = out {
            out.flush()?;
            drop(out);
            fs::rename(&part_path, &path)?;
        }
        self.recovered.push(Recovered {
            path,
            kind: sig.name,
            offset: start,
            size: written,
        });
        Ok(())
    }

    fn drop_active(&mut self, active: Active) -> io::Result<()> {
        self.discarded += 1;
        active.discard()
    }
}

/// Posición de la primera aparición de `needle` en `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Longitud del fin de línea al inicio de `bytes`. `None` significa "aún no se
/// sabe": faltan bytes y no estamos en EOF.
fn eol_len(bytes: &[u8], eof: bool) -> Option<usize> {
    // Patrones sobre slices: `[a, b, ..]` encaja si empieza por a, b.
    match bytes {
        [b'\r', b'\n', ..] => Some(2),
        [] | [b'\r'] if !eof => None,
        [b'\r', ..] | [b'\n', ..] => Some(1),
        _ => Some(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::tests::{bx, bx_large, ftyp, mp4};
    use crate::signatures::find_signature;

    const PNG_HEAD: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    const PNG_FOOT: &[u8] = &[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];

    fn png() -> Vec<u8> {
        [PNG_HEAD, b"cuerpo-del-png-de-prueba", PNG_FOOT].concat()
    }

    /// Carpeta temporal única por test (los tests corren en paralelo).
    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("usb_recovery_test_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// Pasa `stream` al carver cortado en los índices `cuts` y devuelve el
    /// contenido de cada archivo recuperado y el reporte.
    fn carve_with(
        name: &str,
        stream: &[u8],
        cuts: &[usize],
        config: Config,
    ) -> (Vec<Vec<u8>>, Report) {
        let dir = temp_dir(name);
        let dry_run = config.dry_run;
        let mut carver = Carver::new(&dir, config).unwrap();
        let mut prev = 0;
        for &cut in cuts.iter().chain([&stream.len()]) {
            carver.process(prev as u64, &stream[prev..cut]).unwrap();
            prev = cut;
        }
        let report = carver.finish().unwrap();
        if dry_run {
            assert!(!dir.exists(), "dry-run creó la carpeta de salida");
            return (Vec::new(), report);
        }
        let files = report
            .recovered
            .iter()
            .map(|r| fs::read(&r.path).unwrap())
            .collect();
        let leftovers = fs::read_dir(&dir).unwrap().count();
        assert_eq!(
            leftovers,
            report.recovered.len(),
            "quedaron .part sin limpiar"
        );
        fs::remove_dir_all(&dir).unwrap();
        (files, report)
    }

    fn carve(name: &str, stream: &[u8], cuts: &[usize]) -> (Vec<Vec<u8>>, usize) {
        let (files, report) = carve_with(name, stream, cuts, Config::default());
        (files, report.discarded)
    }

    /// Segmento JPEG: FF, marcador, longitud big-endian y `payload`.
    fn seg(marker: u8, payload: &[u8]) -> Vec<u8> {
        let len = (payload.len() + 2) as u16;
        [&[0xFF, marker][..], &len.to_be_bytes(), payload].concat()
    }

    /// JPEG sintético con una miniatura EXIF completa (con su propio FF D9)
    /// dentro de APP1, que el carver NO debe tomar como final.
    fn jpeg_with_thumbnail() -> Vec<u8> {
        let thumb = [&[0xFF, 0xD8, 0xFF, 0xDB][..], b"mini", &[0xFF, 0xD9]].concat();
        [
            &[0xFF, 0xD8][..],
            &seg(0xE1, &[b"Exif\0\0".as_slice(), &thumb].concat()),
            &seg(0xDB, &[0; 65]),
            &seg(0xC0, &[8, 0, 1, 0, 1, 1, 1, 0x11, 0]),
            &seg(0xC4, &[0; 20]),
            &seg(0xDA, &[1, 1, 0, 0, 0x3F, 0]),
            &[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56], // datos con FF 00 y RST0
            &[0xFF, 0xD9],
        ]
        .concat()
    }

    #[test]
    fn jpeg_no_se_corta_en_miniatura_exif_en_cada_frontera() {
        let file = jpeg_with_thumbnail();
        let stream = with_padding(&file);
        for cut in 1..stream.len() {
            let (files, _) = carve(&format!("jpeg_thumb_{cut}"), &stream, &[cut]);
            assert_eq!(files, vec![file.clone()], "falló con corte en {cut}");
        }
    }

    #[test]
    fn jpeg_falso_no_oculta_un_png_cercano() {
        // FF D8 FF seguido de basura: se rechaza y el PNG de justo después
        // (dentro del rango que "abarcaría" el segmento falso) se recupera.
        let file = png();
        let stream = [&[0xFF, 0xD8, 0xFF, 0xE0, 0x10, 0x00][..], &file, &[0u8; 8]].concat();
        let (files, discarded) = carve("jpeg_falso", &stream, &[4]);
        assert_eq!(files, vec![file]);
        assert_eq!(discarded, 0);
    }

    #[test]
    fn ruido_aleatorio_no_produce_jpeg_ni_mp4() {
        // 32 MiB de ruido xorshift con muchos FF D8 FF y "ftyp" sembrados.
        let mut x: u64 = 0x5EED_CAFE_F00D_BEEF;
        let mut stream: Vec<u8> = (0..4 * 1024 * 1024)
            .flat_map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x.to_le_bytes()
            })
            .collect();
        for at in (1000..stream.len() - 3).step_by(64 * 1024) {
            stream[at..at + 3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
            stream[at + 500..at + 504].copy_from_slice(b"ftyp");
        }
        let cuts: Vec<usize> = (1..32).map(|k| k * 1024 * 1024).collect();
        let (files, discarded) = carve("ruido", &stream, &cuts);
        assert!(files.is_empty(), "{} falsos positivos", files.len());
        assert_eq!(discarded, 0);
    }

    fn with_padding(file: &[u8]) -> Vec<u8> {
        [&[0u8; 13][..], file, &[0u8; 11]].concat()
    }

    #[test]
    fn png_partido_en_cada_frontera_posible() {
        // Cubre header partido, footer partido y archivo entre dos chunks.
        let file = png();
        let stream = with_padding(&file);
        for cut in 1..stream.len() {
            let (files, _) = carve(&format!("png_{cut}"), &stream, &[cut]);
            assert_eq!(files, vec![file.clone()], "falló con corte en {cut}");
        }
    }

    #[test]
    fn archivo_que_abarca_muchos_chunks() {
        let file = png();
        let stream = with_padding(&file);
        let cuts: Vec<usize> = (3..stream.len()).step_by(3).collect();
        let (files, _) = carve("muchos_chunks", &stream, &cuts);
        assert_eq!(files, vec![file]);
    }

    #[test]
    fn pdf_incluye_eol_partido_entre_chunks() {
        let file = b"%PDF-1.4\ncontenido\n%%EOF\r\n".to_vec();
        let stream = with_padding(&file);
        for cut in 1..stream.len() {
            let (files, _) = carve(&format!("pdf_{cut}"), &stream, &[cut]);
            assert_eq!(files, vec![file.clone()], "falló con corte en {cut}");
        }
    }

    #[test]
    fn dos_archivos_seguidos() {
        let a = png();
        let b = b"%PDF-1.7 x %%EOF\n".to_vec();
        let stream = [&a[..], &[0u8; 5], &b[..]].concat();
        let (files, _) = carve("dos", &stream, &[a.len() + 2]);
        assert_eq!(files, vec![a, b]);
    }

    #[test]
    fn header_sin_footer_se_descarta() {
        let stream = with_padding(&[PNG_HEAD, b"sin final"].concat());
        let (files, discarded) = carve("sin_footer", &stream, &[10]);
        assert!(files.is_empty());
        assert_eq!(discarded, 1);
    }

    // --- MP4 ---

    #[test]
    fn mp4_partido_en_cada_frontera_posible() {
        // Incluye cortes dentro de la cabecera de cada box (también la del
        // largesize del mdat) y dentro del propio ftyp.
        let file = mp4();
        let stream = with_padding(&file);
        for cut in 1..stream.len() {
            let (files, discarded) = carve(&format!("mp4_{cut}"), &stream, &[cut]);
            assert_eq!(files, vec![file.clone()], "falló con corte en {cut}");
            assert_eq!(discarded, 0, "corte {cut}");
        }
    }

    #[test]
    fn mp4_en_chunks_de_un_byte() {
        let file = mp4();
        let stream = with_padding(&file);
        let cuts: Vec<usize> = (1..stream.len()).collect();
        let (files, _) = carve("mp4_1b", &stream, &cuts);
        assert_eq!(files, vec![file]);
    }

    #[test]
    fn mp4_termina_en_basura_y_el_escaneo_continua() {
        // Tras el MP4 viene basura y luego un PNG: el MP4 se corta justo al
        // final de su último box y el PNG se recupera igual.
        let file = mp4();
        let stream = [&file[..], b"\xAB\xCDbasura", &png()].concat();
        let (files, _) = carve("mp4_basura", &stream, &[file.len() + 3]);
        assert_eq!(files, vec![file, png()]);
    }

    #[test]
    fn mp4_que_acaba_justo_en_el_eof() {
        let file = mp4();
        let (files, _) = carve("mp4_eof", &[&[0u8; 7][..], &file].concat(), &[20]);
        assert_eq!(files, vec![file]);
    }

    #[test]
    fn mp4_sin_moov_o_sin_mdat_se_descarta() {
        let sin_moov = [ftyp(), bx(b"free", &[]), bx(b"mdat", b"datos")].concat();
        let sin_mdat = [ftyp(), bx(b"moov", b"meta")].concat();
        for (name, file) in [("sin_moov", sin_moov), ("sin_mdat", sin_mdat)] {
            let (files, discarded) = carve(name, &with_padding(&file), &[]);
            assert!(files.is_empty(), "{name}");
            assert_eq!(discarded, 1, "{name}");
        }
    }

    #[test]
    fn mp4_truncado_dentro_de_un_box_se_descarta() {
        let file = mp4();
        let (files, discarded) = carve("mp4_trunc", &file[..file.len() - 3], &[]);
        assert!(files.is_empty());
        assert_eq!(discarded, 1);
    }

    #[test]
    fn dos_mp4_seguidos_son_dos_archivos() {
        // El segundo ftyp marca el inicio de otro video, no un box más.
        let a = mp4();
        let b = [ftyp(), bx_large(b"mdat", b"otro"), bx(b"moov", b"m")].concat();
        let (files, _) = carve("dos_mp4", &[&a[..], &b].concat(), &[a.len() - 2]);
        assert_eq!(files, vec![a, b]);
    }

    #[test]
    fn mp4_que_supera_el_maximo_se_descarta() {
        let config = Config { max_size: Some(100), ..Config::default() };
        let file = [ftyp(), bx(b"moov", b"m"), bx(b"mdat", &[7; 200])].concat();
        let (files, report) = carve_with("mp4_max", &with_padding(&file), &[], config);
        assert!(files.is_empty());
        assert_eq!(report.discarded, 1);
    }

    // --- Opciones ---

    #[test]
    fn dedup_descarta_duplicados_exactos() {
        let stream = [png(), vec![0; 9], png(), mp4(), mp4()].concat();
        let (files, report) = carve_with("dedup", &stream, &[30], Config::default());
        assert_eq!(files, vec![png(), mp4()]);
        assert_eq!(report.duplicates, 2);

        let no_dedup = Config { dedup: false, ..Config::default() };
        let (files, report) = carve_with("no_dedup", &stream, &[30], no_dedup);
        assert_eq!(files.len(), 4);
        assert_eq!(report.duplicates, 0);
    }

    #[test]
    fn min_size_filtra_archivos_pequenos() {
        let big_pdf = [b"%PDF-1.4\n".as_slice(), &[b'x'; 100], b"%%EOF"].concat();
        let stream = [png(), big_pdf.clone()].concat();
        let config = Config { min_size: 50, ..Config::default() };
        let (files, report) = carve_with("min_size", &stream, &[], config);
        assert_eq!(files, vec![big_pdf]);
        assert_eq!(report.too_small, 1);
    }

    #[test]
    fn types_limita_los_formatos() {
        let stream = [png(), b"%PDF-1 %%EOF".to_vec(), mp4()].concat();
        let types = vec![find_signature("mp4").unwrap(), find_signature("pdf").unwrap()];
        let config = Config { types, ..Config::default() };
        let (files, _) = carve_with("types", &stream, &[5], config);
        assert_eq!(files, vec![b"%PDF-1 %%EOF".to_vec(), mp4()]);
    }

    #[test]
    fn dry_run_no_escribe_nada_pero_cuenta() {
        let stream = [png(), mp4(), png()].concat();
        let config = Config { dry_run: true, ..Config::default() };
        let (_, report) = carve_with("dry_run", &stream, &[17], config);
        let sizes: Vec<u64> = report.recovered.iter().map(|r| r.size).collect();
        assert_eq!(sizes, [png().len() as u64, mp4().len() as u64]);
        assert_eq!(report.duplicates, 1);
    }

    /// Pasa cada tramo `(offset, bytes)` precedido de una discontinuidad.
    fn carve_segments(name: &str, segments: &[(u64, &[u8])]) -> (Vec<Vec<u8>>, Report) {
        let dir = temp_dir(name);
        let mut carver = Carver::new(&dir, Config::default()).unwrap();
        for &(offset, bytes) in segments {
            carver.discontinuity(offset).unwrap();
            carver.process(offset, bytes).unwrap();
        }
        let report = carver.finish().unwrap();
        let files = report
            .recovered
            .iter()
            .map(|r| fs::read(&r.path).unwrap())
            .collect();
        let leftovers = fs::read_dir(&dir).unwrap().count();
        assert_eq!(leftovers, report.recovered.len(), "quedaron .part sin limpiar");
        fs::remove_dir_all(&dir).unwrap();
        (files, report)
    }

    #[test]
    fn discontinuidad_descarta_el_archivo_en_curso() {
        // El PNG empieza en un tramo y su footer está en el siguiente: sin la
        // discontinuidad se pegarían como un solo archivo.
        let file = png();
        let (files, report) =
            carve_segments("disc_activo", &[(0, &file[..12]), (4096, &file[12..])]);
        assert!(files.is_empty());
        assert_eq!(report.discarded, 1);
    }

    #[test]
    fn discontinuidad_vacia_el_carry() {
        // Header partido justo en la frontera: no debe reconstruirse.
        let file = with_padding(&png());
        let (files, report) =
            carve_segments("disc_carry", &[(0, &file[..16]), (8192, &file[16..])]);
        assert!(files.is_empty());
        assert_eq!(report.discarded, 0);
    }

    #[test]
    fn archivos_completos_dentro_de_cada_tramo_se_recuperan() {
        let (a, b) = (with_padding(&png()), with_padding(&mp4()));
        let (files, report) = carve_segments("disc_ok", &[(0, &a), (1 << 20, &b)]);
        assert_eq!(files, [png(), mp4()]);
        assert_eq!(report.recovered[1].offset, (1 << 20) + 13);
    }

    #[test]
    fn mp4_que_acaba_justo_en_la_discontinuidad_es_valido() {
        let file = mp4();
        let (files, _) = carve_segments("disc_mp4", &[(0, &file), (1 << 20, &[0u8; 64])]);
        assert_eq!(files, [file]);
    }
}
