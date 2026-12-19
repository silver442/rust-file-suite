mod carver;
mod device;
mod progress;
mod reader;
mod signatures;

use std::path::Path;
use std::process::ExitCode;

use carver::Carver;
use progress::Progress;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, source, out_dir] = args.as_slice() else {
        eprintln!("Uso: usb_recovery <origen> <carpeta_salida>");
        eprintln!(
            r"  <origen>: imagen (test.img), unidad (F: o \.\F:) o disco (\.\PhysicalDrive2)"
        );
        eprintln!("  Los discos (y a veces las unidades) requieren ejecutar como Administrador.");
        return ExitCode::FAILURE;
    };

    // `Result` obliga a tratar el error: `match` separa el caso Ok del Err.
    match run(source, Path::new(out_dir)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(source: &str, out_dir: &Path) -> std::io::Result<()> {
    let src = device::parse_source(source);
    // Regla 2 antes de tocar nada: ni siquiera se abre el origen si el
    // destino está en la misma unidad o disco físico.
    device::validate_output(&src, out_dir)?;
    let (file, len) = device::open_source(&src)?;

    let mut carver = Carver::new(out_dir)?;
    let mut progress = Progress::new(Some(len));
    // El closure toma prestados `carver` y `progress` de forma mutable (&mut)
    // durante la lectura; cualquier `Err` que devuelva detiene `read_chunks`.
    let result = reader::read_chunks(file, Some(len), |offset, chunk| {
        carver.process(offset, chunk)?;
        progress.tick(offset + chunk.len() as u64, carver.recovered_count());
        Ok(())
    });
    // Cerrar la línea de progreso también si hubo error, para que el mensaje
    // no quede pegado a ella.
    progress.finish();
    let stats = result.map_err(|e| device::explain(e, &src))?;
    let report = carver.finish()?;

    println!("Origen:         {}", src.path().display());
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
