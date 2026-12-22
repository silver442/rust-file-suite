//! Modo NTFS: recupera archivos borrados leyendo la $MFT y el $Bitmap del
//! volumen, en vez de buscar firmas. Conserva el nombre y la ruta original,
//! y sabe exactamente dónde está y cuánto mide cada archivo.
//!
//! Flujo: boot sector -> registro 0 ($MFT, con sus data runs) -> registro 6
//! ($Bitmap) -> recorrido de toda la $MFT -> rutas, integridad y extracción.
//!
//! Todo el acceso al volumen pasa por `Disk::read_at`, que alinea cada
//! lectura a 4096 bytes (regla 3) y nunca escribe en el origen (regla 1).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use crate::carver::Carver;
use crate::reader::ReadStats;
use crate::signatures::{Signature, find_signature};

/// Alineación de todas las lecturas del volumen (múltiplo de 512 y de 4096).
const ALIGN: u64 = 4096;
/// Tamaño de bloque de lectura al recorrer la $MFT o extraer un archivo.
const CHUNK: usize = 1024 * 1024;
const _: () = assert!(CHUNK.is_multiple_of(ALIGN as usize));
/// El Update Sequence Array protege cada bloque de 512 bytes de un registro.
const FIXUP_STRIDE: usize = 512;
/// Registro del directorio raíz (`.`).
const ROOT: u64 = 5;
/// Registros 0..16 reservados para los metadatos del sistema ($MFT, $Bitmap...).
const FIRST_USER_RECORD: u64 = 16;
/// Profundidad máxima de directorios al reconstruir una ruta (evita ciclos).
const MAX_DEPTH: usize = 256;

const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_END: u32 = 0xFFFF_FFFF;
const FLAG_IN_USE: u16 = 0x0001;
const FLAG_DIRECTORY: u16 = 0x0002;
/// Flags de atributo que impiden copiar los clústeres tal cual.
const ATTR_COMPRESSED: u16 = 0x0001;
const ATTR_ENCRYPTED: u16 = 0x4000;

/// Error de formato (datos que no son NTFS válido). `io::Error` con
/// `InvalidData` permite propagarlo con `?` igual que un fallo de lectura.
fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, msg.into())
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    // `try_into` convierte el slice de 2 bytes en `[u8; 2]`; falla (y aquí
    // devuelve `None`) si el slice no mide exactamente eso.
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

// ---------------------------------------------------------------------------
// Boot sector
// ---------------------------------------------------------------------------

/// Geometría del volumen, leída del boot sector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    pub bytes_per_sector: u64,
    pub cluster_size: u64,
    pub total_clusters: u64,
    pub mft_lcn: u64,
    pub mft_record_size: usize,
}

/// Valida el OEM ID `"NTFS    "` y calcula la geometría.
pub fn parse_boot(sector: &[u8]) -> io::Result<Boot> {
    let bad = || invalid("boot sector demasiado corto");
    if sector.get(3..11) != Some(b"NTFS    ") {
        return Err(invalid(
            "el sector 0 no es un boot sector NTFS (¿es un disco con tabla de \
             particiones? usa la letra del volumen, p. ej. F:)",
        ));
    }
    if sector.get(510..512) != Some(&[0x55, 0xAA][..]) {
        return Err(invalid("boot sector NTFS sin la marca 55 AA"));
    }
    let bytes_per_sector = u64::from(u16_at(sector, 0x0B).ok_or_else(bad)?);
    if !(512..=4096).contains(&bytes_per_sector) || !bytes_per_sector.is_power_of_two() {
        return Err(invalid(format!(
            "bytes por sector inválidos: {bytes_per_sector}"
        )));
    }
    // Hasta 128 sectores por clúster el valor es directo; por encima se
    // guarda como exponente negativo: 2^(256 - v).
    let spc = match sector[0x0D] {
        0 => return Err(invalid("sectores por clúster = 0")),
        v @ 1..=0x80 => u64::from(v),
        v => 1u64.checked_shl(256 - u32::from(v)).ok_or_else(bad)?,
    };
    let cluster_size = bytes_per_sector * spc;
    if !cluster_size.is_power_of_two() || cluster_size > 2 * 1024 * 1024 {
        return Err(invalid(format!(
            "tamaño de clúster inválido: {cluster_size}"
        )));
    }
    let total_sectors = u64_at(sector, 0x28).ok_or_else(bad)?;
    let mft_lcn = u64_at(sector, 0x30).ok_or_else(bad)?;
    // Positivo: clústeres por registro; negativo: 2^(-v) bytes.
    let mft_record_size = match sector[0x40] as i8 {
        v @ 1.. => u64::from(v as u8) * cluster_size,
        v @ -31..=-1 => 1u64 << -v,
        _ => return Err(invalid("tamaño de registro de la $MFT inválido")),
    };
    if !mft_record_size.is_power_of_two()
        || !(FIXUP_STRIDE as u64..=64 * 1024).contains(&mft_record_size)
    {
        return Err(invalid(format!(
            "tamaño de registro de la $MFT inválido: {mft_record_size}"
        )));
    }
    let total_clusters = total_sectors / spc;
    if mft_lcn >= total_clusters {
        return Err(invalid("el LCN de la $MFT está fuera del volumen"));
    }
    Ok(Boot {
        bytes_per_sector,
        cluster_size,
        total_clusters,
        mft_lcn,
        mft_record_size: mft_record_size as usize,
    })
}

// ---------------------------------------------------------------------------
// Registros de la $MFT
// ---------------------------------------------------------------------------

/// Aplica el Update Sequence Array (fixup). NTFS sustituye los 2 últimos
/// bytes de cada bloque de 512 por un número de secuencia (USN) y guarda los
/// originales en el USA: si un bloque no lleva el USN, la escritura quedó a
/// medias y el registro no es fiable.
///
/// Recibe `&mut [u8]`: un préstamo mutable, así que corrige el registro en el
/// mismo buffer donde se leyó, sin copiarlo.
pub fn apply_fixup(rec: &mut [u8]) -> Result<(), &'static str> {
    let usa_offset = usize::from(u16_at(rec, 0x04).ok_or("registro corto")?);
    let usa_count = usize::from(u16_at(rec, 0x06).ok_or("registro corto")?);
    let strides = rec.len() / FIXUP_STRIDE;
    if usa_count != strides + 1 || usa_offset + 2 * usa_count > rec.len() || usa_offset < 0x28 {
        return Err("Update Sequence Array inválido");
    }
    let usn = [rec[usa_offset], rec[usa_offset + 1]];
    for i in 0..strides {
        let tail = (i + 1) * FIXUP_STRIDE - 2;
        if rec[tail..tail + 2] != usn {
            return Err("fixup no coincide (escritura incompleta)");
        }
        let saved = usa_offset + 2 * (i + 1);
        rec.copy_within(saved..saved + 2, tail);
    }
    Ok(())
}

/// Un tramo contiguo de un atributo no residente. `lcn: None` es un hueco
/// (sparse): ocupa VCNs pero no tiene clústeres y se lee como ceros.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub lcn: Option<u64>,
    pub len: u64,
}

/// Decodifica una lista de data runs. Cada run empieza por un byte cuyo
/// nibble bajo es cuántos bytes ocupa la longitud y el alto cuántos ocupa el
/// desplazamiento (con signo, relativo al LCN del run anterior). `00` termina.
/// Rechaza runs que se salgan del volumen.
pub fn decode_runs(mut data: &[u8], total_clusters: u64) -> Result<Vec<Run>, &'static str> {
    let mut runs = Vec::new();
    let mut lcn: i64 = 0;
    loop {
        let Some((&head, rest)) = data.split_first() else {
            return Err("data runs sin terminador");
        };
        if head == 0 {
            return Ok(runs);
        }
        let (len_size, off_size) = (usize::from(head & 0x0F), usize::from(head >> 4));
        if len_size == 0 || len_size > 8 || off_size > 8 || rest.len() < len_size + off_size {
            return Err("data run mal formado");
        }
        let mut len_bytes = [0u8; 8];
        len_bytes[..len_size].copy_from_slice(&rest[..len_size]);
        let len = u64::from_le_bytes(len_bytes);
        if len == 0 {
            return Err("data run de longitud 0");
        }
        let run_lcn = if off_size == 0 {
            None
        } else {
            let off_bytes = &rest[len_size..len_size + off_size];
            // Extensión de signo: si el byte más alto tiene el bit 7, rellenar con FF.
            let fill = if off_bytes[off_size - 1] & 0x80 != 0 {
                0xFF
            } else {
                0
            };
            let mut b = [fill; 8];
            b[..off_size].copy_from_slice(off_bytes);
            lcn = lcn
                .checked_add(i64::from_le_bytes(b))
                .ok_or("desplazamiento de data run desbordado")?;
            let start = u64::try_from(lcn).map_err(|_| "LCN negativo")?;
            match start.checked_add(len) {
                Some(end) if end <= total_clusters => Some(start),
                _ => return Err("data run fuera del volumen"),
            }
        };
        runs.push(Run { lcn: run_lcn, len });
        data = &rest[len_size + off_size..];
    }
}

/// Atributo `$FILE_NAME` (0x30).
#[derive(Debug, Clone)]
struct FileName {
    parent: u64,
    parent_seq: u16,
    namespace: u8,
    name: String,
}

impl FileName {
    /// Preferencia de espacio de nombres: Win32 (1) y Win32+DOS (3) primero,
    /// luego POSIX (0) y en último lugar el nombre corto DOS 8.3 (2).
    fn rank(&self) -> u8 {
        match self.namespace {
            1 | 3 => 0,
            0 => 1,
            _ => 2,
        }
    }
}

/// Contenido del `$DATA` sin nombre de un registro.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DataAttr {
    /// Archivo pequeño: los bytes viven dentro del propio registro.
    Resident(Vec<u8>),
    NonResident {
        runs: Vec<Run>,
        size: u64,
        /// Más allá de este punto el contenido es cero aunque haya clústeres.
        initialized: u64,
    },
    /// Comprimido, cifrado o con los runs repartidos en registros de
    /// extensión ($ATTRIBUTE_LIST): no se puede copiar tal cual.
    Unsupported,
}

#[derive(Debug)]
struct Record {
    seq: u16,
    flags: u16,
    /// Referencia al registro base; distinto de 0 en registros de extensión.
    base: u64,
    name: Option<FileName>,
    data: Option<DataAttr>,
}

/// Parsea un registro ya leído: aplica el fixup y extrae nombre y `$DATA`.
/// `Ok(None)` = sin firma `FILE` (registro nunca usado).
fn parse_record(rec: &mut [u8], total_clusters: u64) -> Result<Option<Record>, &'static str> {
    if !rec.starts_with(b"FILE") {
        return Ok(None);
    }
    apply_fixup(rec)?;
    // Tras el fixup el registro ya no cambia: el resto solo necesita leerlo.
    let rec: &[u8] = rec;
    let short = "cabecera de registro corta";
    let seq = u16_at(rec, 0x10).ok_or(short)?;
    let first_attr = usize::from(u16_at(rec, 0x14).ok_or(short)?);
    let flags = u16_at(rec, 0x16).ok_or(short)?;
    let used = (u32_at(rec, 0x18).ok_or(short)? as usize).min(rec.len());
    let base = u64_at(rec, 0x20).ok_or(short)? & 0x0000_FFFF_FFFF_FFFF;

    let mut name: Option<FileName> = None;
    let mut data = None;
    let mut at = first_attr;
    while let Some(kind) = u32_at(rec, at) {
        if kind == ATTR_END {
            break;
        }
        let len = u32_at(rec, at + 4).ok_or("atributo cortado")? as usize;
        if len < 0x18 || !len.is_multiple_of(8) || at + len > used {
            return Err("longitud de atributo inválida");
        }
        let attr = &rec[at..at + len];
        let non_resident = attr[8] != 0;
        let name_len = attr[9];
        match (kind, non_resident) {
            (ATTR_FILE_NAME, false) => {
                if let Some(fname) = resident_value(attr).and_then(parse_file_name)
                    && name.as_ref().is_none_or(|n| fname.rank() < n.rank())
                {
                    name = Some(fname);
                }
            }
            // Solo el stream sin nombre: los ADS (`archivo:stream`) se ignoran.
            (ATTR_DATA, _) if name_len == 0 && data.is_none() => {
                data = Some(parse_data(attr, non_resident, total_clusters)?);
            }
            _ => {}
        }
        at += len;
    }
    Ok(Some(Record {
        seq,
        flags,
        base,
        name,
        data,
    }))
}

/// Valor de un atributo residente: longitud u32 en +0x10 y offset u16 en +0x14.
fn resident_value(attr: &[u8]) -> Option<&[u8]> {
    let len = u32_at(attr, 0x10)? as usize;
    let off = usize::from(u16_at(attr, 0x14)?);
    attr.get(off..off.checked_add(len)?)
}

fn parse_file_name(v: &[u8]) -> Option<FileName> {
    let parent_ref = u64_at(v, 0)?;
    let chars = usize::from(*v.get(0x40)?);
    let namespace = *v.get(0x41)?;
    // `as_chunks::<2>` ve el slice como `&[[u8; 2]]`: arrays de tamaño fijo,
    // así que `from_le_bytes` no necesita comprobar longitudes.
    let (pairs, _) = v.get(0x42..0x42 + 2 * chars)?.as_chunks::<2>();
    let utf16: Vec<u16> = pairs.iter().map(|&p| u16::from_le_bytes(p)).collect();
    Some(FileName {
        parent: parent_ref & 0x0000_FFFF_FFFF_FFFF,
        parent_seq: (parent_ref >> 48) as u16,
        namespace,
        name: String::from_utf16_lossy(&utf16),
    })
}

fn parse_data(
    attr: &[u8],
    non_resident: bool,
    total_clusters: u64,
) -> Result<DataAttr, &'static str> {
    let flags = u16_at(attr, 0x0C).ok_or("atributo cortado")?;
    if flags & (ATTR_COMPRESSED | ATTR_ENCRYPTED) != 0 {
        return Ok(DataAttr::Unsupported);
    }
    if !non_resident {
        let value = resident_value(attr).ok_or("$DATA residente cortado")?;
        return Ok(DataAttr::Resident(value.to_vec()));
    }
    let short = "$DATA no residente cortado";
    let lowest_vcn = u64_at(attr, 0x10).ok_or(short)?;
    if lowest_vcn != 0 {
        // Es un fragmento: el resto de los runs está en otro registro.
        return Ok(DataAttr::Unsupported);
    }
    let runs_off = usize::from(u16_at(attr, 0x20).ok_or(short)?);
    let size = u64_at(attr, 0x30).ok_or(short)?;
    let initialized = u64_at(attr, 0x38).ok_or(short)?.min(size);
    let runs = decode_runs(attr.get(runs_off..).ok_or(short)?, total_clusters)?;
    Ok(DataAttr::NonResident {
        runs,
        size,
        initialized,
    })
}

// ---------------------------------------------------------------------------
// Acceso al volumen
// ---------------------------------------------------------------------------

/// Lector de bytes del volumen. Genérico sobre `Read + Seek`: en producción
/// es un `File` (imagen o `\\.\F:`) y en los tests un disco en memoria.
struct Disk<R> {
    inner: R,
    len: u64,
    cluster_size: u64,
    /// Buffer reutilizado para las lecturas alineadas.
    scratch: Vec<u8>,
}

impl<R: Read + Seek> Disk<R> {
    /// Lee `buf.len()` bytes desde `offset`. La petición real al dispositivo
    /// se amplía a múltiplos de 4096 (recortada al final del volumen, que es
    /// múltiplo de sector) y luego se copia solo lo pedido.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let end = offset + buf.len() as u64;
        if end > self.len {
            return Err(invalid("lectura más allá del final del volumen"));
        }
        let start = offset / ALIGN * ALIGN;
        let aligned_end = end.div_ceil(ALIGN).saturating_mul(ALIGN).min(self.len);
        self.scratch.resize((aligned_end - start) as usize, 0);
        self.inner.seek(SeekFrom::Start(start))?;
        self.inner.read_exact(&mut self.scratch)?;
        let skip = (offset - start) as usize;
        buf.copy_from_slice(&self.scratch[skip..skip + buf.len()]);
        Ok(())
    }

    /// Lee `buf.len()` bytes de un atributo no residente a partir del byte
    /// lógico `offset`, traduciendo VCN -> LCN con sus runs. Un run sparse
    /// se rellena con ceros.
    fn read_runs(&mut self, runs: &[Run], offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let cs = self.cluster_size;
        let mut run_start = 0u64; // byte lógico donde empieza el run actual
        let mut done = 0;
        for run in runs {
            if done == buf.len() {
                break;
            }
            let run_end = run_start + run.len * cs;
            let want = offset + done as u64;
            if want >= run_start && want < run_end {
                let n = (run_end - want).min((buf.len() - done) as u64) as usize;
                let dst = &mut buf[done..done + n];
                match run.lcn {
                    None => dst.fill(0),
                    Some(lcn) => self.read_at(lcn * cs + (want - run_start), dst)?,
                }
                done += n;
            }
            run_start = run_end;
        }
        if done < buf.len() {
            return Err(invalid("los data runs no cubren todo el atributo"));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Volumen NTFS
// ---------------------------------------------------------------------------

/// Estado de los clústeres de un archivo borrado según el $Bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    /// Todos sus clústeres siguen libres (o es residente): muy probablemente intacto.
    Intact,
    /// Algunos clústeres ya pertenecen a otro archivo.
    Partial,
    /// Todos sus clústeres están ocupados por otros archivos.
    Overwritten,
}

impl Integrity {
    pub fn label(self) -> &'static str {
        match self {
            Integrity::Intact => "intacto",
            Integrity::Partial => "parcial",
            Integrity::Overwritten => "sobrescrito",
        }
    }
}

#[derive(Debug, Clone)]
enum Content {
    Resident(Vec<u8>),
    Runs { runs: Vec<Run>, initialized: u64 },
}

/// Un archivo borrado encontrado en la $MFT.
#[derive(Debug, Clone)]
pub struct DeletedFile {
    pub record: u64,
    /// Ruta original reconstruida (`\Fotos\playa.jpg`). Si un directorio
    /// intermedio ya no existe, empieza por `[huérfano]`.
    pub path: String,
    pub name: String,
    pub size: u64,
    pub integrity: Integrity,
    content: Content,
}

/// Resultado de recorrer la $MFT.
#[derive(Debug, Default)]
pub struct Scan {
    pub files: Vec<DeletedFile>,
    /// Registros con firma `FILE` leídos.
    pub records: u64,
    /// Registros con fixup o atributos corruptos (ignorados).
    pub corrupt: usize,
    /// Borrados que no se pueden extraer (comprimidos, cifrados, $ATTRIBUTE_LIST).
    pub unsupported: usize,
}

/// Entrada del índice ligero `registro -> (padre, nombre)`.
struct Node {
    parent: u64,
    parent_seq: u16,
    seq: u16,
    in_use: bool,
    name: String,
}

/// Un volumen NTFS abierto en solo lectura.
pub struct Ntfs<R> {
    disk: Disk<R>,
    pub boot: Boot,
    mft_runs: Vec<Run>,
    mft_size: u64,
}

impl<R: Read + Seek> Ntfs<R> {
    /// Lee el boot sector y el registro 0 ($MFT) para saber dónde está toda
    /// la tabla, aunque esté fragmentada. `len` es el tamaño del volumen.
    pub fn open(inner: R, len: u64) -> io::Result<Self> {
        let mut disk = Disk {
            inner,
            len,
            cluster_size: 0,
            scratch: Vec::new(),
        };
        let mut sector = [0u8; 512];
        disk.read_at(0, &mut sector)?;
        let boot = parse_boot(&sector)?;
        disk.cluster_size = boot.cluster_size;
        if boot.total_clusters.saturating_mul(boot.cluster_size) > len {
            return Err(invalid(
                "el boot sector declara un volumen mayor que el origen",
            ));
        }

        let mut rec = vec![0u8; boot.mft_record_size];
        disk.read_at(boot.mft_lcn * boot.cluster_size, &mut rec)?;
        let mft = parse_record(&mut rec, boot.total_clusters)
            .map_err(|e| invalid(format!("registro 0 ($MFT): {e}")))?
            .ok_or_else(|| invalid("el registro 0 no tiene la firma FILE"))?;
        let Some(DataAttr::NonResident { runs, size, .. }) = mft.data else {
            return Err(invalid(
                "el $DATA de la $MFT no es un atributo no residente válido",
            ));
        };
        if runs.first().and_then(|r| r.lcn) != Some(boot.mft_lcn) {
            return Err(invalid(
                "el primer run de la $MFT no coincide con el boot sector",
            ));
        }
        let rs = boot.mft_record_size as u64;
        Ok(Self {
            disk,
            mft_size: size / rs * rs,
            boot,
            mft_runs: runs,
        })
    }

    /// Número de registros de la $MFT.
    pub fn record_count(&self) -> u64 {
        self.mft_size / self.boot.mft_record_size as u64
    }

    /// Lee y parsea el registro `id` (para los metadatos, como $Bitmap).
    fn read_record(&mut self, id: u64) -> io::Result<Record> {
        let mut rec = vec![0u8; self.boot.mft_record_size];
        // Campos distintos de `self` (`disk` y `mft_runs`) se pueden prestar a
        // la vez, uno mutable y otro inmutable: el compilador ve que no se pisan.
        self.disk
            .read_runs(&self.mft_runs, id * rec.len() as u64, &mut rec)?;
        parse_record(&mut rec, self.boot.total_clusters)
            .map_err(|e| invalid(format!("registro {id}: {e}")))?
            .ok_or_else(|| invalid(format!("el registro {id} no tiene la firma FILE")))
    }

    /// Lee el $Bitmap completo (registro 6): un bit por clúster, 1 = ocupado.
    fn read_bitmap(&mut self) -> io::Result<Vec<u8>> {
        let need = self.boot.total_clusters.div_ceil(8);
        let mut bitmap = match self.read_record(6)?.data {
            Some(DataAttr::NonResident {
                runs,
                size,
                initialized,
            }) if size >= need && initialized >= need => {
                let mut buf = vec![0u8; need as usize];
                self.disk.read_runs(&runs, 0, &mut buf)?;
                buf
            }
            Some(DataAttr::Resident(v)) if v.len() as u64 >= need => v,
            _ => return Err(invalid("$Bitmap (registro 6) ausente o demasiado corto")),
        };
        bitmap.truncate(need as usize);
        Ok(bitmap)
    }

    /// Tramos de clústeres libres consecutivos según el $Bitmap, como
    /// `(lcn_inicial, cantidad)`, en orden de disco.
    pub fn free_extents(&mut self) -> io::Result<Vec<(u64, u64)>> {
        let bitmap = self.read_bitmap()?;
        Ok(free_extents(&bitmap, self.boot.total_clusters))
    }

    /// Recorre toda la $MFT y devuelve los archivos borrados (no directorios)
    /// con su ruta original y su estado de integridad.
    pub fn scan(&mut self) -> io::Result<Scan> {
        let bitmap = self.read_bitmap()?;
        let rs = self.boot.mft_record_size;
        let mut scan = Scan::default();
        let mut nodes: HashMap<u64, Node> = HashMap::new();
        let mut deleted: Vec<(u64, Option<DataAttr>)> = Vec::new();

        let mut buf = vec![0u8; CHUNK];
        let mut offset = 0u64;
        while offset < self.mft_size {
            let n = (self.mft_size - offset).min(CHUNK as u64) as usize;
            self.disk.read_runs(&self.mft_runs, offset, &mut buf[..n])?;
            // `chunks_exact_mut` parte el buffer en registros de `rs` bytes,
            // cada uno un préstamo mutable independiente (para el fixup).
            for (i, rec) in buf[..n].chunks_exact_mut(rs).enumerate() {
                let id = offset / rs as u64 + i as u64;
                let record = match parse_record(rec, self.boot.total_clusters) {
                    Ok(Some(r)) => r,
                    Ok(None) => continue,
                    Err(_) => {
                        scan.corrupt += 1;
                        continue;
                    }
                };
                scan.records += 1;
                if record.base != 0 {
                    continue; // registro de extensión de otro archivo
                }
                let in_use = record.flags & FLAG_IN_USE != 0;
                let is_dir = record.flags & FLAG_DIRECTORY != 0;
                let Some(fname) = record.name else { continue };
                nodes.insert(
                    id,
                    Node {
                        parent: fname.parent,
                        parent_seq: fname.parent_seq,
                        seq: record.seq,
                        in_use,
                        name: fname.name,
                    },
                );
                if !in_use && !is_dir && id >= FIRST_USER_RECORD {
                    deleted.push((id, record.data));
                }
            }
            offset += n as u64;
        }

        let cs = self.boot.cluster_size;
        for (id, data) in deleted {
            let (size, integrity, content) = match data {
                Some(DataAttr::Resident(v)) => {
                    (v.len() as u64, Integrity::Intact, Content::Resident(v))
                }
                Some(DataAttr::NonResident {
                    runs,
                    size,
                    initialized,
                }) => {
                    let covered: u64 = runs.iter().map(|r| r.len * cs).sum();
                    if covered < size {
                        scan.corrupt += 1;
                        continue;
                    }
                    let integrity = integrity(&runs, size, cs, &bitmap);
                    (size, integrity, Content::Runs { runs, initialized })
                }
                Some(DataAttr::Unsupported) | None => {
                    scan.unsupported += 1;
                    continue;
                }
            };
            scan.files.push(DeletedFile {
                record: id,
                path: build_path(&nodes, id),
                name: nodes[&id].name.clone(),
                size,
                integrity,
                content,
            });
        }
        Ok(scan)
    }

    /// Entrega el contenido de `file` por bloques al callback, hasta su
    /// tamaño real. Lo que pase de `initialized` se entrega como ceros.
    pub fn read_file<F>(&mut self, file: &DeletedFile, mut sink: F) -> io::Result<()>
    where
        F: FnMut(&[u8]) -> io::Result<()>,
    {
        let (runs, initialized) = match &file.content {
            Content::Resident(v) => return sink(v),
            Content::Runs { runs, initialized } => (runs, *initialized),
        };
        let mut buf = vec![0u8; CHUNK];
        let mut offset = 0u64;
        while offset < file.size {
            let n = (file.size - offset).min(CHUNK as u64) as usize;
            let chunk = &mut buf[..n];
            self.disk.read_runs(runs, offset, chunk)?;
            if offset + n as u64 > initialized {
                let from = initialized.saturating_sub(offset) as usize;
                chunk[from..].fill(0);
            }
            sink(chunk)?;
            offset += n as u64;
        }
        Ok(())
    }
}

/// Cuántos de los clústeres que ocupa el archivo (hasta `size`) están
/// marcados en uso. Un clúster fuera del bitmap cuenta como ocupado.
fn integrity(runs: &[Run], size: u64, cluster_size: u64, bitmap: &[u8]) -> Integrity {
    let in_use = |c: u64| {
        bitmap
            .get((c / 8) as usize)
            .is_none_or(|b| b & (1 << (c % 8)) != 0)
    };
    let mut need = size.div_ceil(cluster_size);
    let (mut total, mut used) = (0u64, 0u64);
    for run in runs {
        if need == 0 {
            break;
        }
        let n = run.len.min(need);
        need -= n; // los huecos sparse también consumen VCNs
        if let Some(lcn) = run.lcn {
            total += n;
            used += (lcn..lcn + n).filter(|&c| in_use(c)).count() as u64;
        }
    }
    match used {
        0 => Integrity::Intact,
        u if u == total => Integrity::Overwritten,
        _ => Integrity::Partial,
    }
}

/// Agrupa los bits a 0 del bitmap en tramos `(lcn, cantidad)`. Los bits que
/// sobran en el último byte (más allá de `total_clusters`) se ignoran.
fn free_extents(bitmap: &[u8], total_clusters: u64) -> Vec<(u64, u64)> {
    let mut extents = Vec::new();
    let mut start: Option<u64> = None;
    for c in 0..total_clusters {
        let used = bitmap[(c / 8) as usize] & (1 << (c % 8)) != 0;
        match (used, start) {
            (false, None) => start = Some(c),
            (true, Some(s)) => {
                extents.push((s, c - s));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        extents.push((s, total_clusters - s));
    }
    extents
}

/// File carving solo sobre `extents` (tramos libres del volumen). Lee cada
/// tramo en chunks de hasta 1 MiB cuyos cortes caen en múltiplos de 1 MiB
/// del volumen (así cada lectura está alineada a 4096 salvo en los bordes
/// del tramo, que `read_at` alinea por su cuenta). Antes de cada tramo avisa
/// al carver de la discontinuidad: un archivo nunca cruza una zona ocupada.
///
/// `on_progress(bytes_libres_leídos, recuperados)` se llama tras cada chunk.
/// Si `cancel` se activa, para antes del siguiente chunk (`stats.cancelled`).
pub fn carve_free_space<R: Read + Seek>(
    ntfs: &mut Ntfs<R>,
    extents: &[(u64, u64)],
    carver: &mut Carver,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, usize),
) -> io::Result<ReadStats> {
    let cs = ntfs.boot.cluster_size;
    let mut buf = vec![0u8; CHUNK];
    let mut stats = ReadStats::default();
    'tramos: for &(lcn, count) in extents {
        let (mut pos, end) = (lcn * cs, (lcn + count) * cs);
        carver.discontinuity(pos)?;
        while pos < end {
            if cancel.load(Ordering::Relaxed) {
                stats.cancelled = true;
                break 'tramos;
            }
            let n = (CHUNK as u64 - pos % CHUNK as u64).min(end - pos) as usize;
            ntfs.disk.read_at(pos, &mut buf[..n])?;
            carver.process(pos, &buf[..n])?;
            pos += n as u64;
            stats.blocks += 1;
            stats.bytes += n as u64;
            on_progress(stats.bytes, carver.recovered_count());
        }
    }
    Ok(stats)
}

/// Reconstruye la ruta subiendo por los padres hasta la raíz. Si un padre
/// falta o su número de secuencia no corresponde (el registro se reutilizó
/// para otra cosa), la ruta se marca como huérfana.
fn build_path(nodes: &HashMap<u64, Node>, id: u64) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut cur = id;
    let mut orphan = true;
    for _ in 0..MAX_DEPTH {
        let node = &nodes[&cur];
        parts.push(&node.name);
        if node.parent == ROOT {
            orphan = false;
            break;
        }
        match nodes.get(&node.parent) {
            Some(p) if node.parent != cur && seq_matches(p, node.parent_seq) => cur = node.parent,
            _ => break,
        }
    }
    parts.reverse();
    let prefix = if orphan { "[huérfano]\\" } else { "\\" };
    format!("{prefix}{}", parts.join("\\"))
}

/// Windows incrementa el número de secuencia de un registro al liberarlo,
/// así que un directorio borrado tiene uno más que el que guardan sus hijos.
fn seq_matches(parent: &Node, expected: u16) -> bool {
    expected == 0
        || parent.seq == expected
        || (!parent.in_use && parent.seq == expected.wrapping_add(1))
}

// ---------------------------------------------------------------------------
// Selección y extracción
// ---------------------------------------------------------------------------

/// Opciones del modo NTFS (vienen de la línea de comandos).
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `None` = cualquier extensión.
    pub types: Option<Vec<&'static Signature>>,
    pub min_size: u64,
    /// `None` = sin límite (aquí el tamaño es exacto, no una estimación).
    pub max_size: Option<u64>,
    /// Subcadena de la ruta, comparada en minúsculas.
    pub path_filter: Option<String>,
    pub only_intact: bool,
    /// Números de registro de la $MFT elegidos uno a uno (casillas de la
    /// GUI). `None` = sin selección: deciden los demás filtros (el CLI).
    pub selected_records: Option<HashSet<u64>>,
    pub list: bool,
    pub dry_run: bool,
    pub dedup: bool,
}

impl Options {
    /// ¿Pasa `file` todos los filtros?
    pub fn matches(&self, file: &DeletedFile) -> bool {
        let selected_ok = self
            .selected_records
            .as_ref()
            .is_none_or(|records| records.contains(&file.record));
        let type_ok = self.types.as_ref().is_none_or(|types| {
            let sig = file
                .name
                .rsplit_once('.')
                .and_then(|(_, ext)| find_signature(ext));
            sig.is_some_and(|sig| types.iter().any(|t| std::ptr::eq(*t, sig)))
        });
        let path_ok = self
            .path_filter
            .as_ref()
            .is_none_or(|f| file.path.to_lowercase().contains(&f.to_lowercase()));
        let size_ok =
            file.size >= self.min_size && self.max_size.is_none_or(|max| file.size <= max);
        let intact_ok = !self.only_intact || file.integrity == Integrity::Intact;
        selected_ok && type_ok && path_ok && size_ok && intact_ok
    }
}

impl Scan {
    /// Los archivos que pasan los filtros de `opts`, en el orden del escaneo.
    /// Son préstamos (`&DeletedFile`) de `self`: no se copia ninguno.
    pub fn matching(&self, opts: &Options) -> Vec<&DeletedFile> {
        self.files.iter().filter(|f| opts.matches(f)).collect()
    }
}

/// Un archivo extraído (o que se extraería, en `--dry-run`).
#[derive(Debug)]
pub struct Extracted {
    pub original: String,
    pub out: PathBuf,
    pub size: u64,
    pub integrity: Integrity,
}

#[derive(Debug, Default)]
pub struct Recovery {
    pub extracted: Vec<Extracted>,
    pub duplicates: usize,
    /// Se detuvo antes de terminar; `extracted` tiene lo completado.
    pub cancelled: bool,
}

/// Extrae `files` a `out_dir` como `NNNN_nombre`. Igual que el carver,
/// escribe en `.part` y renombra al terminar, y calcula el SHA-256 al vuelo
/// para descartar duplicados exactos. En `dry_run` lee y cuenta, sin crear
/// nada. `on_progress(bytes, archivos)` se llama tras cada bloque.
///
/// `cancel` se consulta antes de cada archivo y de cada bloque: el archivo a
/// medias se descarta (con su `.part`) y se devuelve lo ya completado.
pub fn recover<R: Read + Seek>(
    ntfs: &mut Ntfs<R>,
    files: &[&DeletedFile],
    out_dir: &Path,
    opts: &Options,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, usize),
) -> io::Result<Recovery> {
    if !opts.dry_run {
        fs::create_dir_all(out_dir)?;
    }
    let mut report = Recovery::default();
    let mut seen: HashSet<[u8; 32]> = HashSet::new();
    let mut bytes = 0u64;
    for file in files {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let name = format!("{:04}_{}", report.extracted.len() + 1, sanitize(&file.name));
        let path = out_dir.join(&name);
        let part = out_dir.join(format!("{name}.part"));
        let mut out = match opts.dry_run {
            true => None,
            false => Some(BufWriter::new(File::create(&part)?)),
        };
        let mut hasher = opts.dedup.then(Sha256::new);
        let done = report.extracted.len();
        let result = ntfs.read_file(file, |chunk| {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(ErrorKind::Interrupted, "cancelado"));
            }
            if let Some(out) = &mut out {
                out.write_all(chunk)?;
            }
            if let Some(h) = &mut hasher {
                h.update(chunk);
            }
            bytes += chunk.len() as u64;
            on_progress(bytes, done);
            Ok(())
        });
        // Cerrar el handle antes de renombrar o borrar (necesario en Windows).
        let flushed = match out.take() {
            Some(mut w) => w.flush(),
            None => Ok(()),
        };
        let duplicate = hasher.is_some_and(|h| !seen.insert(h.finalize().into()));
        if let Err(e) = result.and(flushed) {
            let _ = fs::remove_file(&part);
            // La cancelación no es un error: se devuelve lo completado.
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            return Err(e);
        }
        if duplicate {
            report.duplicates += 1;
            if !opts.dry_run {
                fs::remove_file(&part)?;
            }
            continue;
        }
        if !opts.dry_run {
            fs::rename(&part, &path)?;
        }
        report.extracted.push(Extracted {
            original: file.path.clone(),
            out: path,
            size: file.size,
            integrity: file.integrity,
        });
    }
    Ok(report)
}

/// Nombre seguro para Windows: sustituye los caracteres prohibidos (posibles
/// en nombres POSIX de NTFS) y los de control.
fn sanitize(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let clean = clean.trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        "sin_nombre".to_string()
    } else {
        clean.to_string()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SECTOR: u64 = 512;
    const CS: u64 = 2048; // 4 sectores por clúster
    const RS: usize = 1024; // registro de $MFT
    const CLUSTERS: u64 = 64;
    /// $MFT de 32 registros en tres fragmentos; el tercero va hacia atrás.
    const MFT_RUNS: [(u64, u64); 3] = [(4, 4), (20, 4), (10, 8)];
    const MFT_RECORDS: usize = 32;
    const BITMAP_LCN: u64 = 8;

    /// Disco estricto: falla (como `ReadFile` en un volumen crudo) si una
    /// lectura no empieza en múltiplo de 4096 o no mide múltiplo de sector.
    struct StrictDisk {
        data: Vec<u8>,
        pos: u64,
    }

    impl Read for StrictDisk {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let end = self.pos + buf.len() as u64;
            if !self.pos.is_multiple_of(ALIGN)
                || !(buf.len() as u64).is_multiple_of(SECTOR)
                || end > self.data.len() as u64
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "lectura no alineada",
                ));
            }
            buf.copy_from_slice(&self.data[self.pos as usize..end as usize]);
            self.pos = end;
            Ok(buf.len())
        }
    }

    impl Seek for StrictDisk {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            let SeekFrom::Start(p) = pos else {
                unreachable!("solo se usa SeekFrom::Start")
            };
            self.pos = p;
            Ok(p)
        }
    }

    fn boot_sector() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[3..11].copy_from_slice(b"NTFS    ");
        b[0x0B..0x0D].copy_from_slice(&(SECTOR as u16).to_le_bytes());
        b[0x0D] = (CS / SECTOR) as u8;
        b[0x28..0x30].copy_from_slice(&(CLUSTERS * CS / SECTOR).to_le_bytes());
        b[0x30..0x38].copy_from_slice(&MFT_RUNS[0].0.to_le_bytes());
        b[0x40] = (-10i8) as u8; // 2^10 = 1024 bytes por registro
        b[510] = 0x55;
        b[511] = 0xAA;
        b
    }

    /// Codifica data runs (inverso de `decode_runs`) con el mínimo de bytes.
    fn encode_runs(runs: &[(Option<u64>, u64)]) -> Vec<u8> {
        fn min_bytes(v: i64, signed: bool) -> usize {
            (1..=8)
                .find(|&n| {
                    let bits = 8 * n as u32;
                    if signed {
                        bits == 64 || (v >= -(1i64 << (bits - 1)) && v < (1i64 << (bits - 1)))
                    } else {
                        bits == 64 || (v as u64) < (1u64 << bits)
                    }
                })
                .unwrap()
        }
        let mut out = Vec::new();
        let mut prev = 0i64;
        for &(lcn, len) in runs {
            let ls = min_bytes(len as i64, false);
            let (os, off) = match lcn {
                Some(l) => {
                    let off = l as i64 - prev;
                    prev = l as i64;
                    (min_bytes(off, true), off)
                }
                None => (0, 0),
            };
            out.push((os << 4 | ls) as u8);
            out.extend_from_slice(&len.to_le_bytes()[..ls]);
            out.extend_from_slice(&off.to_le_bytes()[..os]);
        }
        out.push(0);
        out
    }

    fn attr_resident(kind: u32, name: &str, value: &[u8]) -> Vec<u8> {
        let name16: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let value_off = (0x18 + name16.len()).next_multiple_of(8);
        let len = (value_off + value.len()).next_multiple_of(8);
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&kind.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[9] = (name16.len() / 2) as u8;
        a[10..12].copy_from_slice(&0x18u16.to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[0x14..0x16].copy_from_slice(&(value_off as u16).to_le_bytes());
        a[0x18..0x18 + name16.len()].copy_from_slice(&name16);
        a[value_off..value_off + value.len()].copy_from_slice(value);
        a
    }

    fn attr_data_runs(runs: &[(Option<u64>, u64)], size: u64, initialized: u64) -> Vec<u8> {
        let encoded = encode_runs(runs);
        let len = (0x40 + encoded.len()).next_multiple_of(8);
        let vcns: u64 = runs.iter().map(|r| r.1).sum();
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&ATTR_DATA.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[8] = 1;
        a[0x18..0x20].copy_from_slice(&(vcns - 1).to_le_bytes());
        a[0x20..0x22].copy_from_slice(&0x40u16.to_le_bytes());
        a[0x28..0x30].copy_from_slice(&(vcns * CS).to_le_bytes());
        a[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        a[0x38..0x40].copy_from_slice(&initialized.to_le_bytes());
        a[0x40..0x40 + encoded.len()].copy_from_slice(&encoded);
        a
    }

    /// `$FILE_NAME` con referencia al padre (registro + secuencia).
    fn attr_name(parent: u64, parent_seq: u16, namespace: u8, name: &str) -> Vec<u8> {
        let utf16: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut v = vec![0u8; 0x42];
        v[0..8].copy_from_slice(&(parent | u64::from(parent_seq) << 48).to_le_bytes());
        v[0x40] = (utf16.len() / 2) as u8;
        v[0x41] = namespace;
        v.extend_from_slice(&utf16);
        attr_resident(ATTR_FILE_NAME, "", &v)
    }

    /// Registro completo con cabecera, atributos y fixup aplicado (USN en
    /// la cola de cada bloque de 512 y los bytes originales en el USA).
    fn record(seq: u16, flags: u16, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; RS];
        r[0..4].copy_from_slice(b"FILE");
        let usa_count = RS / FIXUP_STRIDE + 1;
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes());
        r[6..8].copy_from_slice(&(usa_count as u16).to_le_bytes());
        r[0x10..0x12].copy_from_slice(&seq.to_le_bytes());
        r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        let mut at = 0x38;
        for a in attrs {
            r[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        r[at..at + 4].copy_from_slice(&ATTR_END.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&((at + 8) as u32).to_le_bytes());
        r[0x1C..0x20].copy_from_slice(&(RS as u32).to_le_bytes());
        let usn = [0x07, 0x00];
        r[0x30..0x32].copy_from_slice(&usn);
        for i in 0..RS / FIXUP_STRIDE {
            let tail = (i + 1) * FIXUP_STRIDE - 2;
            r.copy_within(tail..tail + 2, 0x32 + 2 * i);
            r[tail..tail + 2].copy_from_slice(&usn);
        }
        r
    }

    /// Contenido determinista distinto por clúster.
    fn cluster_bytes(lcn: u64) -> Vec<u8> {
        (0..CS).map(|i| (lcn * 31 + i * 7 % 251) as u8).collect()
    }

    const FOTO_SIZE: u64 = 3 * CS + 700;
    const NOTA: &[u8] = b"%PDF-1.4 nota residente %%EOF";

    /// Byte del disco donde vive el registro `id`, siguiendo `MFT_RUNS`.
    fn record_offset(id: usize) -> usize {
        let per_cluster = CS as usize / RS;
        let mut first = 0;
        for (lcn, len) in MFT_RUNS {
            let count = len as usize * per_cluster;
            if id < first + count {
                return lcn as usize * CS as usize + (id - first) * RS;
            }
            first += count;
        }
        panic!("registro {id} fuera de la $MFT de prueba");
    }

    /// Volumen sintético de 64 clústeres de 2 KiB:
    /// - $MFT de 32 registros en tres fragmentos (LCN 4, 20 y 10: el último
    ///   run tiene desplazamiento negativo). Los archivos de prueba (16+)
    ///   caen en el tercero.
    /// - 16 vivo.jpg (vivo, ignorado), 17 Fotos (directorio borrado),
    ///   18 \Fotos\nota.pdf (borrado residente), 19 foto vacaciones.jpg (no
    ///   residente, fragmentado con un hueco sparse, nombres DOS + Win32 y
    ///   un ADS), 20 viejo.png (clústeres reutilizados), 21 medio.mp4
    ///   (parcial y con initialized < size), 22 copia.pdf (duplicado de
    ///   nota.pdf), 23 un registro con el fixup roto.
    pub(crate) fn test_volume() -> Vec<u8> {
        let mut disk = vec![0u8; (CLUSTERS * CS) as usize];
        disk[..512].copy_from_slice(&boot_sector());
        for lcn in 25..CLUSTERS {
            let at = (lcn * CS) as usize;
            disk[at..at + CS as usize].copy_from_slice(&cluster_bytes(lcn));
        }

        let mut used: Vec<u64> = vec![0, BITMAP_LCN, 50, 51, 55];
        for (lcn, len) in MFT_RUNS {
            used.extend(lcn..lcn + len);
        }
        let mut bitmap = vec![0u8; (CLUSTERS / 8) as usize];
        for c in used {
            bitmap[(c / 8) as usize] |= 1 << (c % 8);
        }
        let bm_at = (BITMAP_LCN * CS) as usize;
        disk[bm_at..bm_at + bitmap.len()].copy_from_slice(&bitmap);

        let mft_runs: Vec<_> = MFT_RUNS.iter().map(|&(l, n)| (Some(l), n)).collect();
        let mft_size = MFT_RECORDS as u64 * RS as u64;
        let bm_size = bitmap.len() as u64;
        let live = FLAG_IN_USE;
        let mut roto = record(2, 0, &[attr_name(ROOT, 5, 3, "roto.txt")]);
        roto[RS - 1] ^= 0xFF;
        let records = [
            (
                0,
                record(
                    1,
                    live,
                    &[
                        attr_name(ROOT, 5, 3, "$MFT"),
                        attr_data_runs(&mft_runs, mft_size, mft_size),
                    ],
                ),
            ),
            (
                5,
                record(5, live | FLAG_DIRECTORY, &[attr_name(ROOT, 5, 3, ".")]),
            ),
            (
                6,
                record(
                    6,
                    live,
                    &[
                        attr_name(ROOT, 5, 3, "$Bitmap"),
                        attr_data_runs(&[(Some(BITMAP_LCN), 1)], bm_size, bm_size),
                    ],
                ),
            ),
            (
                16,
                record(
                    1,
                    live,
                    &[
                        attr_name(ROOT, 5, 3, "vivo.jpg"),
                        attr_resident(ATTR_DATA, "", b"no tocar"),
                    ],
                ),
            ),
            // Directorio borrado: su secuencia subió de 3 a 4 al liberarlo.
            (
                17,
                record(4, FLAG_DIRECTORY, &[attr_name(ROOT, 5, 1, "Fotos")]),
            ),
            (
                18,
                record(
                    2,
                    0,
                    &[
                        attr_name(17, 3, 3, "nota.pdf"),
                        attr_resident(ATTR_DATA, "", NOTA),
                    ],
                ),
            ),
            (
                19,
                record(
                    2,
                    0,
                    &[
                        attr_name(17, 3, 2, "FOTOVA~1.JPG"),
                        attr_name(17, 3, 1, "foto vacaciones.jpg"),
                        attr_resident(ATTR_DATA, "stream", b"ADS ignorado"),
                        attr_data_runs(
                            &[(Some(30), 2), (None, 1), (Some(40), 1)],
                            FOTO_SIZE,
                            FOTO_SIZE,
                        ),
                    ],
                ),
            ),
            (
                20,
                record(
                    2,
                    0,
                    &[
                        attr_name(ROOT, 5, 3, "viejo.png"),
                        attr_data_runs(&[(Some(50), 2)], 2 * CS, 2 * CS),
                    ],
                ),
            ),
            (
                21,
                record(
                    2,
                    0,
                    &[
                        attr_name(ROOT, 5, 3, "medio.mp4"),
                        attr_data_runs(&[(Some(54), 2)], 2 * CS - 10, CS),
                    ],
                ),
            ),
            (
                22,
                record(
                    2,
                    0,
                    &[
                        attr_name(ROOT, 5, 3, "copia.pdf"),
                        attr_resident(ATTR_DATA, "", NOTA),
                    ],
                ),
            ),
            (23, roto),
        ];
        for (id, rec) in records {
            let at = record_offset(id);
            disk[at..at + RS].copy_from_slice(&rec);
        }
        disk
    }

    fn open_test_volume() -> Ntfs<StrictDisk> {
        let data = test_volume();
        let len = data.len() as u64;
        Ntfs::open(StrictDisk { data, pos: 0 }, len).unwrap()
    }

    fn find<'a>(scan: &'a Scan, name: &str) -> &'a DeletedFile {
        scan.files.iter().find(|f| f.name == name).unwrap()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("usb_recovery_ntfs_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn boot_sector_valido_e_invalido() {
        let boot = parse_boot(&boot_sector()).unwrap();
        assert_eq!(
            boot,
            Boot {
                bytes_per_sector: 512,
                cluster_size: CS,
                total_clusters: CLUSTERS,
                mft_lcn: 4,
                mft_record_size: RS,
            }
        );
        let mut fat = boot_sector();
        fat[3..11].copy_from_slice(b"MSDOS5.0");
        assert!(parse_boot(&fat).unwrap_err().to_string().contains("NTFS"));
        let mut sin_marca = boot_sector();
        sin_marca[511] = 0;
        assert!(parse_boot(&sin_marca).is_err());
        // Registro de 2 clústeres (valor positivo) y clústeres de 128 KiB (0xF8).
        let mut b = boot_sector();
        b[0x40] = 2;
        assert_eq!(parse_boot(&b).unwrap().mft_record_size, 2 * CS as usize);
        b[0x0D] = 0xF8;
        b[0x28..0x30].copy_from_slice(&(1u64 << 20).to_le_bytes());
        b[0x40] = (-10i8) as u8;
        assert_eq!(parse_boot(&b).unwrap().cluster_size, 512 << 8);
    }

    #[test]
    fn data_runs_con_offset_negativo_y_sparse() {
        // len 0x18 en LCN 0x5634; len 5 a -16 (0x5624); hueco de 3 clústeres.
        let raw = [0x21, 0x18, 0x34, 0x56, 0x11, 0x05, 0xF0, 0x01, 0x03, 0x00];
        assert_eq!(
            decode_runs(&raw, 0x10000).unwrap(),
            [
                Run {
                    lcn: Some(0x5634),
                    len: 0x18
                },
                Run {
                    lcn: Some(0x5624),
                    len: 5
                },
                Run { lcn: None, len: 3 },
            ]
        );
        assert!(decode_runs(&raw, 0x5000).is_err(), "fuera del volumen");
        assert!(decode_runs(&raw[..4], 0x10000).is_err(), "sin terminador");
        assert!(
            decode_runs(&[0x10, 0x00], 10).is_err(),
            "longitud de 0 bytes"
        );
        let ida_y_vuelta = [(Some(20), 4), (Some(10), 8), (None, 2), (Some(300), 1)];
        let runs = decode_runs(&encode_runs(&ida_y_vuelta), 1000).unwrap();
        let back: Vec<_> = runs.iter().map(|r| (r.lcn, r.len)).collect();
        assert_eq!(back, ida_y_vuelta);
    }

    #[test]
    fn fixup_restaura_y_detecta_escrituras_incompletas() {
        let original = record(1, FLAG_IN_USE, &[attr_name(ROOT, 5, 3, "a.txt")]);
        let mut rec = original.clone();
        // Sin fixup, la cola del primer bloque guarda el USN, no el dato real.
        assert_eq!(rec[510..512], [0x07, 0x00]);
        apply_fixup(&mut rec).unwrap();
        assert_eq!(rec[510..512], original[0x32..0x34]);

        let mut roto = original;
        roto[RS - 2] = 0x08;
        assert!(apply_fixup(&mut roto).is_err());
    }

    #[test]
    fn escanea_solo_borrados_con_rutas_e_integridad() {
        let mut ntfs = open_test_volume();
        assert_eq!(ntfs.record_count(), MFT_RECORDS as u64);
        let scan = ntfs.scan().unwrap();

        let mut found: Vec<(&str, u64, Integrity)> = scan
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.size, f.integrity))
            .collect();
        found.sort_by_key(|f| f.0);
        let nota = NOTA.len() as u64;
        assert_eq!(
            found,
            [
                (r"\Fotos\foto vacaciones.jpg", FOTO_SIZE, Integrity::Intact),
                (r"\Fotos\nota.pdf", nota, Integrity::Intact),
                (r"\copia.pdf", nota, Integrity::Intact),
                (r"\medio.mp4", 2 * CS - 10, Integrity::Partial),
                (r"\viejo.png", 2 * CS, Integrity::Overwritten),
            ]
        );
        assert_eq!(scan.corrupt, 1);
        assert_eq!(scan.unsupported, 0);
        assert_eq!(find(&scan, "nota.pdf").record, 18);
    }

    #[test]
    fn huerfano_si_el_padre_se_reutilizo() {
        let node = |parent, parent_seq, seq, in_use, name: &str| Node {
            parent,
            parent_seq,
            seq,
            in_use,
            name: name.into(),
        };
        // El registro 41 ahora es otro directorio (secuencia 9, en uso).
        let nodes = HashMap::from([
            (40, node(41, 3, 2, false, "a.jpg")),
            (41, node(ROOT, 5, 9, true, "Otro")),
        ]);
        assert_eq!(build_path(&nodes, 40), r"[huérfano]\a.jpg");
    }

    fn read_all(ntfs: &mut Ntfs<StrictDisk>, file: &DeletedFile) -> Vec<u8> {
        let mut out = Vec::new();
        ntfs.read_file(file, |c| {
            out.extend_from_slice(c);
            Ok(())
        })
        .unwrap();
        out
    }

    #[test]
    fn lee_residente_fragmentado_sparse_y_no_inicializado() {
        let mut ntfs = open_test_volume();
        let scan = ntfs.scan().unwrap();

        assert_eq!(read_all(&mut ntfs, find(&scan, "nota.pdf")), NOTA);

        let foto = [
            cluster_bytes(30),
            cluster_bytes(31),
            vec![0; CS as usize],
            cluster_bytes(40)[..700].to_vec(),
        ]
        .concat();
        assert_eq!(
            read_all(&mut ntfs, find(&scan, "foto vacaciones.jpg")),
            foto
        );

        // initialized = 1 clúster: el resto se entrega como ceros.
        let medio = read_all(&mut ntfs, find(&scan, "medio.mp4"));
        assert_eq!(medio.len() as u64, 2 * CS - 10);
        assert_eq!(medio[..CS as usize], cluster_bytes(54));
        assert!(medio[CS as usize..].iter().all(|&b| b == 0));
    }

    #[test]
    fn filtros_de_tipo_ruta_tamano_e_integridad() {
        let mut ntfs = open_test_volume();
        let scan = ntfs.scan().unwrap();
        let names = |opts: &Options| -> Vec<String> {
            let mut v: Vec<String> = scan
                .files
                .iter()
                .filter(|f| opts.matches(f))
                .map(|f| f.name.clone())
                .collect();
            v.sort();
            v
        };
        let jpg_pdf = Options {
            types: Some(vec![
                find_signature("jpg").unwrap(),
                find_signature("pdf").unwrap(),
            ]),
            ..Options::default()
        };
        assert_eq!(
            names(&jpg_pdf),
            ["copia.pdf", "foto vacaciones.jpg", "nota.pdf"]
        );
        let ruta = Options {
            path_filter: Some("fOtOs\\".into()),
            ..Options::default()
        };
        assert_eq!(names(&ruta), ["foto vacaciones.jpg", "nota.pdf"]);
        let medianos = Options {
            min_size: CS,
            max_size: Some(2 * CS - 1),
            ..Options::default()
        };
        assert_eq!(names(&medianos), ["medio.mp4"]);
        let intactos = Options {
            only_intact: true,
            ..Options::default()
        };
        assert_eq!(
            names(&intactos),
            ["copia.pdf", "foto vacaciones.jpg", "nota.pdf"]
        );
        // La selección por registro se combina con los demás filtros, y un
        // registro que no está entre los borrados (16 está vivo) no aporta nada.
        let elegidos = Options {
            selected_records: Some(HashSet::from([16, 19, 20])),
            ..Options::default()
        };
        assert_eq!(names(&elegidos), ["foto vacaciones.jpg", "viejo.png"]);
        let elegidos_intactos = Options {
            only_intact: true,
            ..elegidos.clone()
        };
        assert_eq!(names(&elegidos_intactos), ["foto vacaciones.jpg"]);
        let ninguno = Options {
            selected_records: Some(HashSet::new()),
            ..Options::default()
        };
        assert!(scan.matching(&ninguno).is_empty());
    }

    #[test]
    fn recupera_a_disco_con_dedup() {
        let mut ntfs = open_test_volume();
        let scan = ntfs.scan().unwrap();
        let mut files: Vec<&DeletedFile> = scan.files.iter().collect();
        files.sort_by_key(|f| f.record);
        let dir = temp_dir("recupera");
        let opts = Options {
            dedup: true,
            ..Options::default()
        };
        let report = recover(
            &mut ntfs,
            &files,
            &dir,
            &opts,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();

        assert_eq!(report.duplicates, 1, "copia.pdf es idéntico a nota.pdf");
        let outs: Vec<String> = report
            .extracted
            .iter()
            .map(|e| e.out.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            outs,
            [
                "0001_nota.pdf",
                "0002_foto vacaciones.jpg",
                "0003_viejo.png",
                "0004_medio.mp4"
            ]
        );
        assert_eq!(fs::read(&report.extracted[0].out).unwrap(), NOTA);
        assert_eq!(
            fs::read(&report.extracted[1].out).unwrap().len() as u64,
            FOTO_SIZE
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4, "quedaron .part");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dry_run_no_crea_nada() {
        let mut ntfs = open_test_volume();
        let scan = ntfs.scan().unwrap();
        let files: Vec<&DeletedFile> = scan.files.iter().collect();
        let dir = temp_dir("dry_run");
        let opts = Options {
            dry_run: true,
            ..Options::default()
        };
        let report = recover(
            &mut ntfs,
            &files,
            &dir,
            &opts,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(report.extracted.len(), 5, "sin dedup se cuentan los 5");
        assert!(!dir.exists());
    }

    #[test]
    fn cancelar_conserva_lo_completado_sin_dejar_part() {
        let mut ntfs = open_test_volume();
        let scan = ntfs.scan().unwrap();
        let mut files: Vec<&DeletedFile> = scan.files.iter().collect();
        files.sort_by_key(|f| f.record);
        let dir = temp_dir("cancelado");
        let cancel = AtomicBool::new(false);
        // Se cancela durante el primer archivo (un solo bloque): ese termina
        // y el resto ya no se empieza.
        let report = recover(
            &mut ntfs,
            &files,
            &dir,
            &Options::default(),
            &cancel,
            |_, _| {
                cancel.store(true, Ordering::Relaxed);
            },
        )
        .unwrap();
        assert!(report.cancelled);
        assert_eq!(report.extracted.len(), 1);
        assert_eq!(fs::read(&report.extracted[0].out).unwrap(), NOTA);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "quedaron .part");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rechaza_volumen_que_no_es_ntfs() {
        let mut data = test_volume();
        data[3..11].copy_from_slice(b"EXFAT   ");
        let len = data.len() as u64;
        assert!(Ntfs::open(StrictDisk { data, pos: 0 }, len).is_err());
    }

    #[test]
    fn nombres_seguros_para_windows() {
        assert_eq!(sanitize("a:b*c?.jpg"), "a_b_c_.jpg");
        assert_eq!(sanitize("raro. "), "raro");
        assert_eq!(sanitize(".."), "sin_nombre");
    }

    #[test]
    fn tramos_libres_del_bitmap() {
        // 0b1100_0110 0b0000_0001: libres 0, 3-5 y 9-11 (los bits 12+ sobran).
        assert_eq!(free_extents(&[0xC6, 0xF1], 12), [(0, 1), (3, 3), (9, 3)]);
        assert_eq!(free_extents(&[0x00], 8), [(0, 8)]);
        assert!(free_extents(&[0xFF], 8).is_empty());

        let mut ntfs = open_test_volume();
        assert_eq!(
            ntfs.free_extents().unwrap(),
            [(1, 3), (9, 1), (18, 2), (24, 26), (52, 3), (56, 8)]
        );
    }

    /// PNG sintético de `len` bytes (sin firmas accidentales en el cuerpo).
    fn png_file(len: usize, seed: u8) -> Vec<u8> {
        const HEAD: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        const FOOT: &[u8] = &[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];
        let body = (0..len - HEAD.len() - FOOT.len()).map(|i| (i % 200) as u8 + seed);
        HEAD.iter()
            .copied()
            .chain(body)
            .chain(FOOT.iter().copied())
            .collect()
    }

    fn put(disk: &mut [u8], lcn: u64, bytes: &[u8]) {
        let at = (lcn * CS) as usize;
        disk[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Volumen de `test_volume` con tres PNG en sus clústeres:
    /// - vivo en 50-51 (ocupados): no debe recuperarse;
    /// - borrado en 30-31 (libres y contiguos): debe salir idéntico;
    /// - partido en 54 (libre), 55 (ocupado) y 56 (libre): no debe pegarse.
    fn free_space_volume() -> (Vec<u8>, [Vec<u8>; 3]) {
        let mut disk = test_volume();
        let pngs = [
            png_file(CS as usize + 300, 1),
            png_file(2 * CS as usize - 50, 2),
            png_file(2 * CS as usize + 100, 3),
        ];
        put(&mut disk, 50, &pngs[0]);
        put(&mut disk, 30, &pngs[1]);
        put(&mut disk, 54, &pngs[2]);
        (disk, pngs)
    }

    fn sha256(data: &[u8]) -> [u8; 32] {
        Sha256::digest(data).into()
    }

    #[test]
    fn carving_de_espacio_libre_salta_ocupados_y_no_pega_tramos() {
        let (data, [_vivo, borrado, _partido]) = free_space_volume();
        let len = data.len() as u64;
        let mut ntfs = Ntfs::open(StrictDisk { data, pos: 0 }, len).unwrap();
        let extents = ntfs.free_extents().unwrap();
        let free: u64 = extents.iter().map(|&(_, n)| n * CS).sum();

        let dir = temp_dir("espacio_libre");
        let mut carver = Carver::new(&dir, Default::default()).unwrap();
        let mut last_progress = 0;
        let no_cancel = AtomicBool::new(false);
        let stats = carve_free_space(&mut ntfs, &extents, &mut carver, &no_cancel, |b, _| {
            last_progress = b
        })
        .unwrap();
        let report = carver.finish().unwrap();

        // Solo se leyó (y se midió el progreso sobre) el espacio libre.
        assert_eq!(stats.bytes, free);
        assert_eq!(last_progress, free);
        // Solo el PNG borrado y contiguo, idéntico por SHA-256 y en su offset.
        assert_eq!(report.recovered.len(), 1, "{report:?}");
        let r = &report.recovered[0];
        assert_eq!(r.offset, 30 * CS);
        assert_eq!(sha256(&fs::read(&r.path).unwrap()), sha256(&borrado));
        // El partido se empezó en el tramo 52-54 y se descartó al saltar el 55.
        assert_eq!(report.discarded, 1);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "quedaron .part");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sin_free_space_only_se_recuperan_vivos_y_se_pega_el_partido() {
        // Control: el carving lineal de todo el volumen sí ve el PNG vivo y
        // une el partido a través del clúster ocupado (lo que se quiere evitar).
        let (data, [vivo, borrado, partido]) = free_space_volume();
        let mut carver = Carver::new(
            Path::new("no_se_usa"),
            crate::carver::Config {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
        carver.process(0, &data).unwrap();
        let report = carver.finish().unwrap();
        // También aparece nota.pdf, residente dentro de la propia $MFT.
        let mut found: Vec<(u64, u64)> = report
            .recovered
            .iter()
            .filter(|r| r.kind == "PNG")
            .map(|r| (r.offset, r.size))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                (30 * CS, borrado.len() as u64),
                (50 * CS, vivo.len() as u64),
                (54 * CS, partido.len() as u64),
            ]
        );
    }
}
