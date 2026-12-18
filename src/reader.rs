//! Lector de bloques: recorre un archivo (o, más adelante, una unidad física)
//! en chunks de tamaño fijo, múltiplo de 4096 bytes.

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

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
}

/// Lee `path` en solo lectura, chunk a chunk, y entrega cada uno al callback
/// junto con su offset absoluto dentro del origen. Si el callback devuelve
/// `Err`, la lectura se detiene y el error se propaga al llamador.
///
/// Ownership: esta función es dueña del buffer; el callback solo recibe un
/// préstamo inmutable (`&[u8]`) válido durante esa llamada. Así se reutiliza
/// un único buffer de 1 MiB para todo el archivo.
pub fn read_chunks<F>(path: &Path, mut on_chunk: F) -> io::Result<ReadStats>
where
    F: FnMut(u64, &[u8]) -> io::Result<()>,
{
    // `File::open` abre siempre en modo solo lectura.
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut stats = ReadStats::default();

    loop {
        let n = fill_chunk(&mut file, &mut buf)?;
        if n == 0 {
            break; // EOF
        }
        // `&buf[..n]` es un slice: una vista de solo los `n` bytes válidos
        // (el último chunk puede ser más corto que CHUNK_SIZE).
        on_chunk(stats.bytes, &buf[..n])?;
        stats.blocks += 1;
        stats.bytes += n as u64;
        if n < buf.len() {
            break; // chunk corto => no queda más
        }
    }
    Ok(stats)
}

/// Llama a `read()` hasta llenar `buf` o llegar a EOF. `read()` puede devolver
/// menos bytes de los pedidos aunque no sea el final (lecturas parciales),
/// y puede fallar con `Interrupted`, en cuyo caso simplemente se reintenta.
fn fill_chunk(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
