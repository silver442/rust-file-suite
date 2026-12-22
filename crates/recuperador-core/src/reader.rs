//! Lector de bloques: recorre un origen (imagen o unidad cruda) en chunks de
//! tamaño fijo, múltiplo de 4096 bytes.

use std::io::{self, ErrorKind, Read};
use std::sync::atomic::{AtomicBool, Ordering};

/// Tamaño de chunk: 1 MiB.
pub const CHUNK_SIZE: usize = 1024 * 1024;

// Verificación en tiempo de compilación: si alguien cambia CHUNK_SIZE a un
// valor no alineado, el programa ni siquiera compila.
const _: () = assert!(CHUNK_SIZE.is_multiple_of(4096));

/// Resumen de una lectura completa.
#[derive(Debug, Default)]
pub struct ReadStats {
    pub blocks: u64,
    pub bytes: u64,
    /// La lectura se detuvo antes del final porque se pidió cancelar.
    pub cancelled: bool,
}

/// Lee `src` chunk a chunk y entrega cada uno al callback junto con su offset
/// absoluto. Si el callback devuelve `Err`, la lectura se detiene y el error
/// se propaga al llamador. Antes de cada chunk consulta `cancel`: si está
/// activo, para como si hubiera llegado al final y marca `stats.cancelled`.
///
/// `len` es el tamaño total si se conoce. Una unidad cruda de Windows no
/// devuelve una lectura corta al final: si se pide más allá del último
/// sector, `ReadFile` falla. Con `Some(len)` nunca se pide más de lo que
/// queda; como el tamaño de un disco es múltiplo de sector (512/4096), el
/// último chunk también lo es aunque no llegue a 1 MiB.
///
/// `R: Read` es un genérico con *trait bound*: sirve cualquier tipo que sepa
/// leer (`File`, o un `Cursor` en los tests). El compilador genera una
/// versión especializada para cada tipo, sin coste en tiempo de ejecución.
///
/// Ownership: esta función es dueña del buffer; el callback solo recibe un
/// préstamo inmutable (`&[u8]`) válido durante esa llamada. Así se reutiliza
/// un único buffer de 1 MiB para todo el origen.
pub fn read_chunks<R, F>(
    mut src: R,
    len: Option<u64>,
    cancel: &AtomicBool,
    mut on_chunk: F,
) -> io::Result<ReadStats>
where
    R: Read,
    F: FnMut(u64, &[u8]) -> io::Result<()>,
{
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut stats = ReadStats::default();

    loop {
        if cancel.load(Ordering::Relaxed) {
            stats.cancelled = true;
            break;
        }
        let want = match len {
            Some(total) => (total - stats.bytes).min(CHUNK_SIZE as u64) as usize,
            None => CHUNK_SIZE,
        };
        if want == 0 {
            break; // se leyó exactamente `len`
        }
        let n = fill_chunk(&mut src, &mut buf[..want])?;
        if n == 0 {
            break; // EOF
        }
        // `&buf[..n]` es un slice: una vista de solo los `n` bytes válidos
        // (el último chunk puede ser más corto que CHUNK_SIZE).
        on_chunk(stats.bytes, &buf[..n])?;
        stats.blocks += 1;
        stats.bytes += n as u64;
        if n < want {
            break; // chunk corto => no queda más
        }
    }
    Ok(stats)
}

/// Llama a `read()` hasta llenar `buf` o llegar a EOF. `read()` puede devolver
/// menos bytes de los pedidos aunque no sea el final (lecturas parciales),
/// y puede fallar con `Interrupted`, en cuyo caso simplemente se reintenta.
fn fill_chunk<R: Read>(src: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match src.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const SECTOR: usize = 512;

    /// Emula una unidad cruda: solo acepta lecturas de sectores completos y
    /// falla (como `ReadFile`) si se le pide algo más allá del final.
    struct FakeDisk {
        data: Vec<u8>,
        pos: usize,
    }

    impl Read for FakeDisk {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !buf.len().is_multiple_of(SECTOR) || self.pos + buf.len() > self.data.len() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "lectura fuera del disco",
                ));
            }
            buf.copy_from_slice(&self.data[self.pos..self.pos + buf.len()]);
            self.pos += buf.len();
            Ok(buf.len())
        }
    }

    fn chunk_sizes<R: Read>(src: R, len: Option<u64>) -> (Vec<usize>, ReadStats) {
        let mut sizes = Vec::new();
        let stats = read_chunks(src, len, &AtomicBool::new(false), |_, c| {
            sizes.push(c.len());
            Ok(())
        })
        .unwrap();
        (sizes, stats)
    }

    #[test]
    fn final_de_disco_no_multiplo_de_chunk() {
        let size = CHUNK_SIZE + 3 * SECTOR;
        let disk = FakeDisk {
            data: vec![7; size],
            pos: 0,
        };
        let (sizes, stats) = chunk_sizes(disk, Some(size as u64));
        assert_eq!(sizes, [CHUNK_SIZE, 3 * SECTOR]);
        assert_eq!(stats.bytes, size as u64);
        assert_eq!(stats.blocks, 2);
    }

    #[test]
    fn disco_multiplo_exacto_no_pide_de_mas() {
        let disk = FakeDisk {
            data: vec![0; 2 * CHUNK_SIZE],
            pos: 0,
        };
        let (sizes, _) = chunk_sizes(disk, Some(2 * CHUNK_SIZE as u64));
        assert_eq!(sizes, [CHUNK_SIZE, CHUNK_SIZE]);
    }

    #[test]
    fn sin_longitud_lee_hasta_eof() {
        let (sizes, stats) = chunk_sizes(Cursor::new(vec![1; CHUNK_SIZE + 10]), None);
        assert_eq!(sizes, [CHUNK_SIZE, 10]);
        assert_eq!(stats.bytes, CHUNK_SIZE as u64 + 10);
    }

    #[test]
    fn eof_temprana_con_longitud_no_es_error() {
        let (sizes, _) = chunk_sizes(Cursor::new(vec![1; 100]), Some(CHUNK_SIZE as u64));
        assert_eq!(sizes, [100]);
    }

    #[test]
    fn cancelar_detiene_tras_el_chunk_en_curso() {
        let cancel = AtomicBool::new(false);
        let mut sizes = Vec::new();
        let stats = read_chunks(
            Cursor::new(vec![0; 3 * CHUNK_SIZE]),
            None,
            &cancel,
            |_, c| {
                sizes.push(c.len());
                cancel.store(true, Ordering::Relaxed);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(sizes, [CHUNK_SIZE]);
        assert_eq!(stats.bytes, CHUNK_SIZE as u64);
        assert!(stats.cancelled);
    }
}
