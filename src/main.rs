mod carver;
mod cli;
mod device;
mod mp4;
mod progress;
mod reader;
mod signatures;

use std::process::ExitCode;

use clap::Parser;

use carver::Carver;
use cli::Cli;
use progress::Progress;

fn main() -> ExitCode {
    // `parse` muestra la ayuda o el error de uso y sale si los argumentos no
    // son válidos; si vuelve, `cli` ya está tipado y validado.
    let cli = Cli::parse();

    // `Result` obliga a tratar el error: `match` separa el caso Ok del Err.
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> std::io::Result<()> {
    let config = cli.config().map_err(std::io::Error::other)?;
    let dry_run = config.dry_run;
    let src = device::parse_source(&cli.source);
    // Regla 2 antes de tocar nada: ni siquiera se abre el origen si el
    // destino está en la misma unidad o disco físico.
    device::validate_output(&src, &cli.out_dir)?;
    let (file, len) = device::open_source(&src)?;

    let mut carver = Carver::new(&cli.out_dir, config)?;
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

    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    println!("Origen:         {}", src.path().display());
    println!("Bloques leídos: {}", stats.blocks);
    println!("Bytes leídos:   {} ({:.2} MiB)", stats.bytes, mib(stats.bytes));

    let total: u64 = report.recovered.iter().map(|r| r.size).sum();
    let verb = if dry_run { "Se recuperarían" } else { "Recuperados" };
    println!(
        "\n{verb}: {} ({:.2} MiB) | descartados: {}, headers rechazados: {}, \
         duplicados: {}, bajo --min-size: {}",
        report.recovered.len(),
        mib(total),
        report.discarded,
        report.rejected,
        report.duplicates,
        report.too_small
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
    if dry_run {
        println!("\n--dry-run: no se creó ni escribió nada en disco.");
    }
    Ok(())
}
