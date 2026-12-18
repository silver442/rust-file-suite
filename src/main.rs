mod reader;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(arg) = std::env::args().nth(1) else {
        eprintln!("Uso: usb_recovery <ruta_imagen>");
        return ExitCode::FAILURE;
    };
    let path = Path::new(&arg);

    // `Result` obliga a tratar el error: `match` separa el caso Ok del Err.
    // El closure `|_, _| {}` ignora los chunks por ahora; el carver se
    // engancha aquí más adelante.
    match reader::read_chunks(path, |_offset, _chunk| {}) {
        Ok(stats) => {
            println!("Archivo:        {}", path.display());
            println!("Tamaño chunk:   {} bytes", reader::CHUNK_SIZE);
            println!("Bloques leídos: {}", stats.blocks);
            println!(
                "Bytes leídos:   {} ({:.2} MiB)",
                stats.bytes,
                stats.bytes as f64 / (1024.0 * 1024.0)
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Error leyendo {}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}
