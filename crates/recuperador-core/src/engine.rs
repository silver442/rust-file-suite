//! Orquestación de alto nivel: la secuencia segura para abrir un origen y
//! recuperar, compartida por el CLI y una futura GUI.
//!
//! El orden importa y por eso vive aquí y no en cada app: la regla 2 (destino
//! en otra unidad) se comprueba ANTES de abrir el origen, y el volumen NTFS se
//! valida ANTES de crear la carpeta de salida. El progreso sale por
//! `ProgressSink` y la cancelación entra por `&AtomicBool`, así que el motor
//! no imprime nada.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use common_core::ProgressSink;

use crate::carver::{Carver, Config, Report};
use crate::device::{self, Source};
use crate::ntfs::{self, Boot, DeletedFile, Ntfs, Options, Recovery, Scan};
use crate::reader::{self, ReadStats};

/// Qué parte del origen recorre el carving. Cada variante es dueña de su
/// lector: el `File` pasa a la variante (o al `Ntfs`) por valor.
enum Scope {
    Whole(File),
    /// Solo los tramos libres `(lcn, cantidad)` según el $Bitmap.
    FreeSpace(Ntfs<File>, Vec<(u64, u64)>),
}

/// Resumen del espacio libre que recorrerá `--free-space-only`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeSpace {
    /// Número de tramos libres.
    pub extents: usize,
    pub free_bytes: u64,
    pub volume_len: u64,
}

/// Resultado de un carving completo (o cancelado: `stats.cancelled`).
#[derive(Debug)]
pub struct CarveOutcome {
    pub stats: ReadStats,
    pub report: Report,
}

/// Un carving listo para ejecutarse: origen abierto y validado.
pub struct CarveJob {
    src: Source,
    out_dir: PathBuf,
    config: Config,
    len: u64,
    scope: Scope,
}

impl CarveJob {
    /// Valida el destino (regla 2), abre el origen en solo lectura y, con
    /// `free_space_only`, valida el volumen NTFS y calcula los tramos libres.
    /// No crea nada en disco.
    pub fn prepare(
        source: &str,
        out_dir: &Path,
        config: Config,
        free_space_only: bool,
    ) -> io::Result<Self> {
        let src = device::parse_source(source);
        // Regla 2 antes de tocar nada: ni siquiera se abre el origen si el
        // destino está en la misma unidad o disco físico.
        device::validate_output(&src, out_dir)?;
        let (file, len) = device::open_source(&src)?;
        let scope = if free_space_only {
            let explain = |e| device::explain(e, &src);
            let mut ntfs = Ntfs::open(file, len).map_err(explain)?;
            let extents = ntfs.free_extents().map_err(explain)?;
            Scope::FreeSpace(ntfs, extents)
        } else {
            Scope::Whole(file)
        };
        Ok(Self {
            src,
            out_dir: out_dir.to_path_buf(),
            config,
            len,
            scope,
        })
    }

    pub fn source(&self) -> &Source {
        &self.src
    }

    /// `Some` solo con `free_space_only`.
    pub fn free_space(&self) -> Option<FreeSpace> {
        match &self.scope {
            Scope::Whole(_) => None,
            Scope::FreeSpace(ntfs, extents) => {
                let clusters: u64 = extents.iter().map(|&(_, n)| n).sum();
                Some(FreeSpace {
                    extents: extents.len(),
                    free_bytes: clusters * ntfs.boot.cluster_size,
                    volume_len: self.len,
                })
            }
        }
    }

    /// Crea la carpeta de salida (salvo en `dry_run`) y recorre el origen.
    /// El progreso se mide sobre el origen completo o, con `free_space_only`,
    /// sobre los bytes libres. `progress.end()` se llama también si hay error.
    ///
    /// `self` se recibe por valor: el trabajo se consume al ejecutarse, así
    /// que el compilador impide ejecutarlo dos veces.
    pub fn run(
        self,
        progress: &mut dyn ProgressSink,
        cancel: &AtomicBool,
    ) -> io::Result<CarveOutcome> {
        let total = self.free_space().map_or(self.len, |f| f.free_bytes);
        let src = self.src;
        let explain = |e| device::explain(e, &src);
        let mut carver = Carver::new(&self.out_dir, self.config)?;

        progress.begin(Some(total));
        let result = match self.scope {
            // El closure toma prestados `carver` y `progress` de forma mutable
            // (&mut) durante la lectura; un `Err` detiene `read_chunks`.
            Scope::Whole(file) => {
                reader::read_chunks(file, Some(self.len), cancel, |offset, chunk| {
                    carver.process(offset, chunk)?;
                    progress.update(offset + chunk.len() as u64, carver.recovered_count());
                    Ok(())
                })
            }
            Scope::FreeSpace(mut ntfs, extents) => {
                ntfs::carve_free_space(&mut ntfs, &extents, &mut carver, cancel, |b, n| {
                    progress.update(b, n)
                })
            }
        };
        // Cerrar el progreso también si hubo error, para que el mensaje no
        // quede pegado a la línea de progreso.
        progress.end();
        let stats = result.map_err(explain)?;
        // Si se canceló, `finish` cierra igual que en un EOF: descarta el
        // archivo a medias y su `.part`.
        let report = carver.finish()?;
        Ok(CarveOutcome { stats, report })
    }
}

/// Un volumen NTFS abierto para listar o extraer sus archivos borrados.
pub struct NtfsJob {
    src: Source,
    out_dir: Option<PathBuf>,
    ntfs: Ntfs<File>,
}

impl NtfsJob {
    /// Con `out_dir` (se va a extraer), aplica la regla 2 antes de abrir el
    /// origen; sin él (solo listar) no se escribirá nada. Valida el volumen.
    pub fn open(source: &str, out_dir: Option<&Path>) -> io::Result<Self> {
        let src = device::parse_source(source);
        if let Some(dir) = out_dir {
            device::validate_output(&src, dir)?;
        }
        let (file, len) = device::open_source(&src)?;
        let ntfs = Ntfs::open(file, len).map_err(|e| device::explain(e, &src))?;
        Ok(Self {
            src,
            out_dir: out_dir.map(Path::to_path_buf),
            ntfs,
        })
    }

    pub fn source(&self) -> &Source {
        &self.src
    }

    pub fn boot(&self) -> &Boot {
        &self.ntfs.boot
    }

    pub fn record_count(&self) -> u64 {
        self.ntfs.record_count()
    }

    /// Recorre toda la $MFT buscando archivos borrados.
    pub fn scan(&mut self) -> io::Result<Scan> {
        self.ntfs.scan().map_err(|e| device::explain(e, &self.src))
    }

    /// Extrae `files` a la carpeta indicada en `open`. El progreso se mide
    /// sobre la suma de sus tamaños.
    pub fn recover(
        &mut self,
        files: &[&DeletedFile],
        opts: &Options,
        progress: &mut dyn ProgressSink,
        cancel: &AtomicBool,
    ) -> io::Result<Recovery> {
        let out_dir = self
            .out_dir
            .as_deref()
            .ok_or_else(|| io::Error::other("falta la carpeta de salida"))?;
        progress.begin(Some(files.iter().map(|f| f.size).sum()));
        let result = ntfs::recover(
            &mut self.ntfs,
            files,
            out_dir,
            opts,
            cancel,
            |bytes, done| progress.update(bytes, done),
        );
        progress.end();
        result.map_err(|e| device::explain(e, &self.src))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::fs;
    use std::sync::atomic::Ordering;

    const PNG_HEAD: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    const PNG_FOOT: &[u8] = &[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];

    /// Imagen de 3 MiB con un PNG distinto en cada MiB; devuelve (imagen, salida).
    fn setup(name: &str) -> (PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("recuperador_engine_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut img = vec![0u8; 3 * reader::CHUNK_SIZE];
        for i in 0..3 {
            let png = [PNG_HEAD, format!("cuerpo-del-png-{i}").as_bytes(), PNG_FOOT].concat();
            let at = i * reader::CHUNK_SIZE + 4096;
            img[at..at + png.len()].copy_from_slice(&png);
        }
        let path = base.join("test.img");
        fs::write(&path, &img).unwrap();
        (path, base.join("out"))
    }

    #[derive(Default)]
    struct Log {
        total: Option<u64>,
        last: (u64, usize),
        ended: bool,
    }

    impl ProgressSink for Log {
        fn begin(&mut self, total: Option<u64>) {
            self.total = total;
        }
        fn update(&mut self, done: u64, items: usize) {
            self.last = (done, items);
        }
        fn end(&mut self) {
            self.ended = true;
        }
    }

    #[test]
    fn carving_completo_informa_progreso() {
        let (img, out) = setup("completo");
        let job = CarveJob::prepare(img.to_str().unwrap(), &out, Config::default(), false).unwrap();
        assert_eq!(job.free_space(), None);
        let mut log = Log::default();
        let outcome = job.run(&mut log, &AtomicBool::new(false)).unwrap();

        let len = 3 * reader::CHUNK_SIZE as u64;
        assert_eq!(outcome.stats.bytes, len);
        assert!(!outcome.stats.cancelled);
        assert_eq!(outcome.report.recovered.len(), 3);
        assert_eq!(
            (log.total, log.last, log.ended),
            (Some(len), (len, 3), true)
        );
        assert_eq!(fs::read_dir(&out).unwrap().count(), 3);
        fs::remove_dir_all(img.parent().unwrap()).unwrap();
    }

    #[test]
    fn cancelar_tras_el_primer_chunk_no_deja_part() {
        let (img, out) = setup("cancelado");
        let job = CarveJob::prepare(img.to_str().unwrap(), &out, Config::default(), false).unwrap();

        /// Pide cancelar en cuanto llega el primer avance.
        struct CancelAtFirst<'a>(&'a AtomicBool);
        impl ProgressSink for CancelAtFirst<'_> {
            fn update(&mut self, _: u64, _: usize) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let cancel = AtomicBool::new(false);
        let outcome = job.run(&mut CancelAtFirst(&cancel), &cancel).unwrap();

        assert!(outcome.stats.cancelled);
        assert_eq!(outcome.stats.bytes, reader::CHUNK_SIZE as u64);
        assert_eq!(outcome.report.recovered.len(), 1);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "quedaron .part");
        fs::remove_dir_all(img.parent().unwrap()).unwrap();
    }

    #[test]
    fn free_space_only_rechaza_lo_que_no_es_ntfs_sin_crear_la_salida() {
        let (img, out) = setup("no_ntfs");
        let err = CarveJob::prepare(img.to_str().unwrap(), &out, Config::default(), true)
            .err()
            .expect("debía fallar");
        assert!(err.to_string().contains("NTFS"), "{err}");
        assert!(!out.exists());
        fs::remove_dir_all(img.parent().unwrap()).unwrap();
    }

    #[test]
    fn ntfs_job_extrae_solo_los_registros_elegidos() {
        let base =
            std::env::temp_dir().join(format!("recuperador_engine_{}_elegidos", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let img = base.join("ntfs.img");
        fs::write(&img, crate::ntfs::tests::test_volume()).unwrap();
        let out = base.join("out");

        let mut job = NtfsJob::open(img.to_str().unwrap(), Some(&out)).unwrap();
        let scan = job.scan().unwrap();
        let by_name = |name: &str| scan.files.iter().find(|f| f.name == name).unwrap().record;
        let opts = Options {
            selected_records: Some(HashSet::from([by_name("nota.pdf"), by_name("viejo.png")])),
            dedup: true,
            ..Options::default()
        };
        let files = scan.matching(&opts);
        let mut log = Log::default();
        let report = job.recover(&files, &opts, &mut log, &AtomicBool::new(false)).unwrap();

        let mut originals: Vec<&str> = report.extracted.iter().map(|e| e.original.as_str()).collect();
        originals.sort();
        assert_eq!(originals, [r"\Fotos\nota.pdf", r"\viejo.png"]);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
        // El progreso se mide solo sobre lo elegido.
        let expected: u64 = files.iter().map(|f| f.size).sum();
        assert_eq!((log.total, log.ended), (Some(expected), true));

        // Sin selección (como el CLI), se extrae todo lo que pasa los filtros.
        let todos = Options::default();
        assert_eq!(scan.matching(&todos).len(), scan.files.len());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn ntfs_job_rechaza_lo_que_no_es_ntfs() {
        let (img, _) = setup("ntfs_job");
        assert!(NtfsJob::open(img.to_str().unwrap(), None).is_err());
        fs::remove_dir_all(img.parent().unwrap()).unwrap();
    }
}
