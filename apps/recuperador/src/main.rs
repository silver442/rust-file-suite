mod cli;
mod progress;

use std::io;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::Parser;

use cli::{Cli, Mode};
use progress::Progress;
use recuperador_core::engine::{CarveJob, NtfsJob};
use recuperador_core::ntfs::DeletedFile;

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

fn run(cli: &Cli) -> io::Result<()> {
    // El CLI aún no atiende Ctrl+C: el flag existe para el motor, pero nadie
    // lo activa. Una GUI le pasaría `CancelToken::flag()`.
    let cancel = AtomicBool::new(false);
    match cli.mode {
        Mode::Carve => run_carve(cli, &cancel),
        Mode::Ntfs => run_ntfs(cli, &cancel),
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn run_carve(cli: &Cli, cancel: &AtomicBool) -> io::Result<()> {
    let config = cli.config().map_err(io::Error::other)?;
    let dry_run = config.dry_run;
    // `config()` ya rechazó --list en este modo, así que clap exigió la carpeta.
    let out_dir = cli
        .out_dir
        .as_deref()
        .ok_or_else(|| io::Error::other("falta la carpeta de salida"))?;
    // `prepare` aplica la regla 2 antes de abrir el origen y, con
    // --free-space-only, valida el volumen NTFS antes de crear la carpeta.
    let job = CarveJob::prepare(&cli.source, out_dir, config, cli.free_space_only)?;
    let source = job.source().path();
    if let Some(free) = job.free_space() {
        println!(
            "Espacio libre:  {} tramos, {:.2} MiB de {:.2} MiB ({:.1}%)",
            free.extents,
            mib(free.free_bytes),
            mib(free.volume_len),
            free.free_bytes as f64 * 100.0 / free.volume_len.max(1) as f64
        );
    }
    let outcome = job.run(&mut Progress::new(None), cancel)?;
    let (stats, report) = (outcome.stats, outcome.report);

    println!("Origen:         {}", source.display());
    println!("Bloques leídos: {}", stats.blocks);
    println!(
        "Bytes leídos:   {} ({:.2} MiB)",
        stats.bytes,
        mib(stats.bytes)
    );

    let total: u64 = report.recovered.iter().map(|r| r.size).sum();
    let verb = if dry_run {
        "Se recuperarían"
    } else {
        "Recuperados"
    };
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
    if stats.cancelled {
        println!("\nCancelado: el escaneo se detuvo antes del final.");
    }
    if dry_run {
        println!("\n--dry-run: no se creó ni escribió nada en disco.");
    }
    Ok(())
}

fn run_ntfs(cli: &Cli, cancel: &AtomicBool) -> io::Result<()> {
    let opts = cli.ntfs_options().map_err(io::Error::other)?;
    // Con --list no se escribe nada, así que la carpeta no hace falta; si se
    // va a extraer, `NtfsJob::open` comprueba la regla 2 antes de abrir el origen.
    let out_dir = match (opts.list, cli.out_dir.as_deref()) {
        (true, _) => None,
        (false, Some(dir)) => Some(dir),
        (false, None) => return Err(io::Error::other("falta la carpeta de salida")),
    };
    let mut job = NtfsJob::open(&cli.source, out_dir)?;
    let boot = job.boot().clone();
    println!("Origen:            {}", job.source().path().display());
    println!(
        "Volumen NTFS:      clúster {} B, sector {} B, registro $MFT {} B, {} registros",
        boot.cluster_size,
        boot.bytes_per_sector,
        boot.mft_record_size,
        job.record_count()
    );
    let scan = job.scan()?;
    let selected: Vec<&DeletedFile> = scan.files.iter().filter(|f| opts.matches(f)).collect();
    println!(
        "Borrados en $MFT:  {} | tras filtros: {} | no extraíbles (comprimidos, cifrados \
         o con $ATTRIBUTE_LIST): {} | registros corruptos: {}",
        scan.files.len(),
        selected.len(),
        scan.unsupported,
        scan.corrupt
    );

    if opts.list {
        print_list(&selected);
        return Ok(());
    }
    let report = job.recover(&selected, &opts, &mut Progress::new(None), cancel)?;

    let total: u64 = report.extracted.iter().map(|e| e.size).sum();
    let verb = if opts.dry_run {
        "Se recuperarían"
    } else {
        "Recuperados"
    };
    println!(
        "\n{verb}: {} ({:.2} MiB) | duplicados: {}",
        report.extracted.len(),
        mib(total),
        report.duplicates
    );
    for e in &report.extracted {
        println!(
            "  {:<11} {:>10} bytes  {}  -> {}",
            e.integrity.label(),
            e.size,
            e.original,
            e.out.display()
        );
    }
    if report.cancelled {
        println!("\nCancelado: la extracción se detuvo antes del final.");
    }
    if opts.dry_run {
        println!("\n--dry-run: no se creó ni escribió nada en disco.");
    }
    Ok(())
}

/// Tabla de `--list`: estado, tamaño, registro y ruta original.
fn print_list(files: &[&DeletedFile]) {
    println!(
        "\n{:<11} {:>12}  {:>8}  Ruta original",
        "Estado", "Bytes", "Registro"
    );
    for f in files {
        println!(
            "{:<11} {:>12}  {:>8}  {}",
            f.integrity.label(),
            f.size,
            f.record,
            f.path
        );
    }
    let total: u64 = files.iter().map(|f| f.size).sum();
    println!(
        "\n{} archivos, {:.2} MiB. --list: no se escribió nada.",
        files.len(),
        mib(total)
    );
}
