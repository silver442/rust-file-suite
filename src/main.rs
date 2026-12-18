mod carver;
mod reader;
mod signatures;

use std::path::Path;
use std::process::ExitCode;

use carver::Carver;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, image, out_dir] = args.as_slice() else {
        eprintln!("Uso: usb_recovery <ruta_imagen> <carpeta_salida>");
        return ExitCode::FAILURE;
    };

    // `Result` obliga a tratar el error: `match` separa el caso Ok del Err.
    match run(Path::new(image), Path::new(out_dir)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(image: &Path, out_dir: &Path) -> std::io::Result<()> {
    let mut carver = Carver::new(out_dir)?;
    // El closure toma prestado `carver` de forma mutable (&mut) durante la
    // lectura; cualquier `Err` que devuelva detiene `read_chunks`.
    let stats = reader::read_chunks(image, |offset, chunk| carver.process(offset, chunk))?;
    let report = carver.finish()?;

    println!("Origen:         {}", image.display());
    println!("Bloques leídos: {}", stats.blocks);
    println!(
        "Bytes leídos:   {} ({:.2} MiB)",
        stats.bytes,
        stats.bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "\nRecuperados: {} (descartados: {}, headers rechazados: {})",
        report.recovered.len(),
        report.discarded,
        report.rejected
    );
    for r in &report.recovered {
        println!(
            "  {:<5} offset {:>10} (0x{:08x})  {:>9} bytes  -> {}",
            r.kind,
            r.offset,
            r.offset,
            r.size,
            r.path.display()
        );
    }
    Ok(())
}
