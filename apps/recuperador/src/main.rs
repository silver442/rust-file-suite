mod cli;
mod progress;

use std::fs::File;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, Mode};
use progress::Progress;
use recuperador_core::carver::Carver;
use recuperador_core::ntfs::{self, DeletedFile, Ntfs};
use recuperador_core::{device, reader};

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
    match cli.mode {
        Mode::Carve => run_carve(cli),
        Mode::Ntfs => run_ntfs(cli),
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// Qué parte del origen recorre el carving. Cada variante es dueña de su
/// lector: el `File` pasa a la variante (o al `Ntfs`) por valor.
enum Scope {
    Whole(File),
    /// Solo los tramos libres `(lcn, cantidad)` según el $Bitmap.
    FreeSpace(Ntfs<File>, Vec<(u64, u64)>),
}

fn run_carve(cli: &Cli) -> io::Result<()> {
    let config = cli.config().map_err(io::Error::other)?;
    let dry_run = config.dry_run;
    // `config()` ya rechazó --list en este modo, así que clap exigió la carpeta.
    let out_dir = cli
        .out_dir
        .as_deref()
        .ok_or_else(|| io::Error::other("falta la carpeta de salida"))?;
    let src = device::parse_source(&cli.source);
    // Regla 2 antes de tocar nada: ni siquiera se abre el origen si el
    // destino está en la misma unidad o disco físico.
    device::validate_output(&src, out_dir)?;
    let (file, len) = device::open_source(&src)?;
    let explain = |e| device::explain(e, &src);

    // Con --free-space-only se valida el volumen NTFS antes de crear la
    // carpeta de salida: si no lo es, se aborta sin tocar nada.
    let scope = if cli.free_space_only {
        let mut ntfs = Ntfs::open(file, len).map_err(explain)?;
        let extents = ntfs.free_extents().map_err(explain)?;
        Scope::FreeSpace(ntfs, extents)
    } else {
        Scope::Whole(file)
    };

    let mut carver = Carver::new(out_dir, config)?;
    let result = match scope {
        Scope::Whole(file) => {
            let mut progress = Progress::new(Some(len));
            // El closure toma prestados `carver` y `progress` de forma mutable
            // (&mut) durante la lectura; un `Err` detiene `read_chunks`.
            let result = reader::read_chunks(file, Some(len), |offset, chunk| {
                carver.process(offset, chunk)?;
                progress.tick(offset + chunk.len() as u64, carver.recovered_count());
                Ok(())
            });
            // Cerrar la línea de progreso también si hubo error, para que el
            // mensaje no quede pegado a ella.
            progress.finish();
            result
        }
        Scope::FreeSpace(mut ntfs, extents) => {
            let clusters: u64 = extents.iter().map(|&(_, n)| n).sum();
            let free = clusters * ntfs.boot.cluster_size;
            println!(
                "Espacio libre:  {} tramos, {:.2} MiB de {:.2} MiB ({:.1}%)",
                extents.len(),
                mib(free),
                mib(len),
                free as f64 * 100.0 / len.max(1) as f64
            );
            // El progreso se mide sobre los bytes libres, no sobre el volumen.
            let mut progress = Progress::new(Some(free));
            let result = ntfs::carve_free_space(&mut ntfs, &extents, &mut carver, |b, n| {
                progress.tick(b, n)
            });
            progress.finish();
            result
        }
    };
    let stats = result.map_err(explain)?;
    let report = carver.finish()?;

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

fn run_ntfs(cli: &Cli) -> io::Result<()> {
    let opts = cli.ntfs_options().map_err(io::Error::other)?;
    let src = device::parse_source(&cli.source);
    // Con --list no se escribe nada, así que la carpeta no hace falta; si se
    // va a extraer, la regla 2 se comprueba antes de abrir el origen.
    let out_dir = match (opts.list, cli.out_dir.as_deref()) {
        (true, _) => None,
        (false, Some(dir)) => {
            device::validate_output(&src, dir)?;
            Some(dir)
        }
        (false, None) => return Err(io::Error::other("falta la carpeta de salida")),
    };
    let (file, len) = device::open_source(&src)?;
    let explain = |e| device::explain(e, &src);

    let mut ntfs = Ntfs::open(file, len).map_err(explain)?;
    let boot = ntfs.boot.clone();
    println!("Origen:            {}", src.path().display());
    println!(
        "Volumen NTFS:      clúster {} B, sector {} B, registro $MFT {} B, {} registros",
        boot.cluster_size,
        boot.bytes_per_sector,
        boot.mft_record_size,
        ntfs.record_count()
    );
    let scan = ntfs.scan().map_err(explain)?;
    let selected: Vec<&DeletedFile> = scan.files.iter().filter(|f| opts.matches(f)).collect();
    println!(
        "Borrados en $MFT:  {} | tras filtros: {} | no extraíbles (comprimidos, cifrados \
         o con $ATTRIBUTE_LIST): {} | registros corruptos: {}",
        scan.files.len(),
        selected.len(),
        scan.unsupported,
        scan.corrupt
    );

    let Some(out_dir) = out_dir else {
        print_list(&selected);
        return Ok(());
    };
    recover_ntfs(&mut ntfs, &selected, out_dir, &opts).map_err(explain)
}

/// Tabla de `--list`: estado, tamaño, registro y ruta original.
fn print_list(files: &[&DeletedFile]) {
    println!("
{:<11} {:>12}  {:>8}  Ruta original", "Estado", "Bytes", "Registro");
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
    println!("
{} archivos, {:.2} MiB. --list: no se escribió nada.", files.len(), mib(total));
}

fn recover_ntfs<R: io::Read + io::Seek>(
    ntfs: &mut Ntfs<R>,
    files: &[&DeletedFile],
    out_dir: &Path,
    opts: &ntfs::Options,
) -> io::Result<()> {
    let total: u64 = files.iter().map(|f| f.size).sum();
    let mut progress = Progress::new(Some(total));
    let result = ntfs::recover(ntfs, files, out_dir, opts, |bytes, done| {
        progress.tick(bytes, done)
    });
    progress.finish();
    let report = result?;

    let total: u64 = report.extracted.iter().map(|e| e.size).sum();
    let verb = if opts.dry_run { "Se recuperarían" } else { "Recuperados" };
    println!(
        "
{verb}: {} ({:.2} MiB) | duplicados: {}",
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
    if opts.dry_run {
        println!("
--dry-run: no se creó ni escribió nada en disco.");
    }
    Ok(())
}
