//! Motor de carving: busca headers/footers en un flujo de chunks y vuelca a
//! disco los archivos encontrados.
//!
//! El estado entre chunks son dos cosas:
//! - `carry`: los últimos bytes del chunk anterior que aún no se pudieron
//!   decidir (podrían ser el inicio de un header o de un footer partido).
//! - `active`: el archivo que se está extrayendo, si lo hay. Puede abarcar
//!   cualquier número de chunks; se escribe en streaming, sin cargarlo entero.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::mem;
use std::path::{Path, PathBuf};

use crate::signatures::{HeaderCheck, SIGNATURES, Signature, max_header_len};

/// Un archivo recuperado con éxito.
#[derive(Debug)]
pub struct Recovered {
    pub path: PathBuf,
    pub kind: &'static str,
    pub offset: u64,
    pub size: u64,
}

/// Resultado final del carving.
#[derive(Debug)]
pub struct Report {
    pub recovered: Vec<Recovered>,
    /// Archivos empezados pero borrados (sin footer o > `max_size`).
    pub discarded: usize,
    /// Headers rechazados por la validación estructural (no se creó archivo).
    pub rejected: usize,
}

/// Archivo en curso de extracción. Se escribe en `<offset>.<ext>.part` y solo
/// se renombra a su nombre final cuando aparece el footer.
struct Active {
    sig: &'static Signature,
    start: u64,
    part_path: PathBuf,
    out: BufWriter<File>,
    written: u64,
}

impl Active {
    /// Escribe `data` si no se supera `max_size`. Devuelve `Ok(false)` si el
    /// límite se superaría (el llamador descarta el archivo).
    fn write(&mut self, data: &[u8]) -> io::Result<bool> {
        if self.written + data.len() as u64 > self.sig.max_size {
            return Ok(false);
        }
        self.out.write_all(data)?;
        self.written += data.len() as u64;
        Ok(true)
    }

    /// Cierra y borra el `.part`. Recibe `self` por valor: tras llamar a
    /// `discard`, el `Active` deja de existir (el compilador impide reusarlo).
    fn discard(self) -> io::Result<()> {
        drop(self.out); // cerrar el handle antes de borrar (necesario en Windows)
        fs::remove_file(&self.part_path)
    }
}

pub struct Carver {
    out_dir: PathBuf,
    carry: Vec<u8>,
    carry_start: u64,
    active: Option<Active>,
    recovered: Vec<Recovered>,
    discarded: usize,
    rejected: usize,
}

impl Carver {
    /// Crea el carver y su carpeta de salida (si no existe).
    pub fn new(out_dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(out_dir)?;
        Ok(Self {
            out_dir: out_dir.to_path_buf(),
            carry: Vec::new(),
            carry_start: 0,
            active: None,
            recovered: Vec::new(),
            discarded: 0,
            rejected: 0,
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

    /// Termina el flujo (EOF): resuelve lo pendiente en `carry` y descarta un
    /// archivo que se haya quedado sin footer. Devuelve los recuperados.
    pub fn finish(mut self) -> io::Result<Report> {
        let buf = mem::take(&mut self.carry);
        self.scan(&buf, self.carry_start, true)?;
        if let Some(active) = self.active.take() {
            active.discard()?;
            self.discarded += 1;
        }
        Ok(Report {
            recovered: self.recovered,
            discarded: self.discarded,
            rejected: self.rejected,
        })
    }

    /// Recorre `buf` (cuyo byte 0 está en el offset absoluto `base`).
    /// Si `eof` es `false`, deja en `carry` lo que aún no se puede decidir.
    fn scan(&mut self, buf: &[u8], base: u64, eof: bool) -> io::Result<()> {
        let mut pos = 0;
        while pos < buf.len() {
            let rest = &buf[pos..];

            // `Option::take` saca el valor y deja `None`: si no lo volvemos a
            // poner en `self.active`, el archivo queda cerrado/descartado.
            let Some(mut active) = self.active.take() else {
                // --- Sin archivo activo: buscar el header más cercano. ---
                let found = SIGNATURES
                    .iter()
                    .filter_map(|sig| find(rest, sig.header).map(|i| (i, sig)))
                    .min_by_key(|(i, _)| *i);
                match found {
                    Some((i, sig)) => {
                        let at = pos + i;
                        let header_len = match sig.validate.map(|f| f(&buf[at..])) {
                            None => sig.header.len(),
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
                        let mut active = self.open(sig, base + at as u64)?;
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
                        let keep = rest.len().min(max_header_len() - 1);
                        return self.set_carry(buf, base, buf.len() - keep);
                    }
                }
                continue;
            };

            // --- Con archivo activo: buscar su footer. ---
            let sig = active.sig;
            match find(rest, sig.footer) {
                Some(i) => {
                    let after = i + sig.footer.len();
                    let eol = if sig.trailing_eol {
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
                                self.drop_active(active)?; // superó max_size
                            }
                        }
                        None => {
                            // Footer encontrado pero el posible EOL está en el
                            // próximo chunk: escribir hasta el footer y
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
                    let keep = rest.len().min(sig.footer.len() - 1);
                    let safe = rest.len() - keep;
                    if active.write(&rest[..safe])? {
                        self.active = Some(active);
                        return self.set_carry(buf, base, pos + safe);
                    }
                    // Superó max_size: descartar y seguir buscando headers
                    // desde `pos` (el bucle vuelve a la rama sin archivo).
                    self.drop_active(active)?;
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

    fn open(&self, sig: &'static Signature, start: u64) -> io::Result<Active> {
        let part_path = self.out_dir.join(format!("0x{start:08x}.{}.part", sig.ext));
        Ok(Active {
            sig,
            start,
            out: BufWriter::new(File::create(&part_path)?),
            part_path,
            written: 0,
        })
    }

    /// Footer encontrado: cerrar y renombrar a `NNNN_0xOFFSET.ext`.
    fn complete(&mut self, active: Active) -> io::Result<()> {
        let Active {
            sig,
            start,
            part_path,
            mut out,
            written,
        } = active;
        out.flush()?;
        drop(out);
        let name = format!("{:04}_0x{start:08x}.{}", self.recovered.len() + 1, sig.ext);
        let path = self.out_dir.join(name);
        fs::rename(&part_path, &path)?;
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
    /// contenido de cada archivo recuperado.
    fn carve(name: &str, stream: &[u8], cuts: &[usize]) -> (Vec<Vec<u8>>, usize) {
        let dir = temp_dir(name);
        let mut carver = Carver::new(&dir).unwrap();
        let mut prev = 0;
        for &cut in cuts.iter().chain([&stream.len()]) {
            carver.process(prev as u64, &stream[prev..cut]).unwrap();
            prev = cut;
        }
        let report = carver.finish().unwrap();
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
    fn ruido_aleatorio_no_produce_jpeg() {
        // 32 MiB de ruido xorshift con muchos FF D8 FF sembrados a mano.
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
}
