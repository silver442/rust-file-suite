//! Traducción entre la GUI y el motor: peticiones y resúmenes serializables
//! (DTO) y las funciones que llaman a `recuperador_core::engine`.
//!
//! No sabe nada de Tauri: recibe un `&mut dyn ProgressSink` y un
//! `&AtomicBool`, así que se prueba con una imagen en un directorio temporal.
//! La lógica (regla 2, solo lectura, extracción) sigue siendo la del motor;
//! aquí solo se arma `Config`/`Options` y se aplanan los informes.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use common_core::ProgressSink;
use recuperador_core::carver::Config;
use recuperador_core::device;
use recuperador_core::engine::{CarveJob, NtfsJob};
use recuperador_core::ntfs::{DeletedFile, Integrity, Options};
use recuperador_core::signatures::{Signature, find_signature};
use serde::{Deserialize, Serialize};

/// Los tres modos que ofrece la interfaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Lee la $MFT: nombres y rutas originales (`--mode ntfs`).
    Ntfs,
    /// Carving solo de los clústeres libres (`--free-space-only`).
    CarveFree,
    /// Carving de todo el origen (`--mode carve`).
    CarveFull,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryRequest {
    /// `"F:"`, `"\\\\.\\PhysicalDrive2"` o la ruta de una imagen.
    pub source: String,
    pub out_dir: PathBuf,
    pub mode: Mode,
    /// Extensiones (`jpg`, `png`...). Vacío = todos los formatos (en NTFS,
    /// cualquier extensión).
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default)]
    pub min_size: u64,
    #[serde(default)]
    pub dry_run: bool,
    /// Solo NTFS: subcadena de la ruta original (filtro de la tabla).
    #[serde(default)]
    pub path_filter: Option<String>,
    /// Solo NTFS: solo archivos con todos sus clústeres libres.
    #[serde(default)]
    pub only_intact: bool,
    /// Solo NTFS: registros marcados en la tabla. Si viene, se extraen
    /// exactamente esos y se ignoran los demás filtros: la elección explícita
    /// del usuario manda.
    #[serde(default)]
    pub selected_records: Option<Vec<u64>>,
}

/// Un archivo recuperado (o que se recuperaría, en simulacro).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveredItem {
    /// Ruta del archivo escrito (en simulacro, la que tendría).
    pub path: PathBuf,
    /// `JPEG`, `PNG`... en carving; `intacto`/`parcial`/`sobrescrito` en NTFS.
    pub kind: String,
    pub size: u64,
    /// Offset en el origen (carving) o ruta original (NTFS).
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoverySummary {
    pub mode: Mode,
    pub out_dir: PathBuf,
    pub dry_run: bool,
    pub cancelled: bool,
    /// Bytes leídos del origen (carving) o extraídos (NTFS).
    pub bytes_processed: u64,
    pub items: Vec<RecoveredItem>,
    pub recovered_bytes: u64,
    pub duplicates: usize,
    /// Solo carving: empezados pero sin final válido.
    pub discarded: usize,
    /// Solo carving: headers rechazados por la validación estructural.
    pub rejected: usize,
    /// Solo carving: completos pero bajo el tamaño mínimo.
    pub too_small: usize,
    /// Imágenes (JPG/PNG) escritas, para la galería; como mucho
    /// [`MAX_PREVIEWS`]. Vacío en simulacro: ahí no se escribió nada.
    pub previews: Vec<PathBuf>,
    /// Cuántas imágenes se escribieron en total (puede superar `previews`).
    pub preview_total: usize,
}

/// Tope de miniaturas por recuperación: la webview decodifica cada imagen a
/// tamaño completo, así que no se le ofrecen miles.
pub const MAX_PREVIEWS: usize = 200;

/// ¿Se puede mostrar como miniatura? Por extensión: `foto.JPG` sí.
fn is_previewable(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png"))
}

/// `(previews, preview_total)` de los archivos escritos.
fn previews(items: &[RecoveredItem], dry_run: bool) -> (Vec<PathBuf>, usize) {
    if dry_run {
        return (Vec::new(), 0);
    }
    let images: Vec<&PathBuf> = items.iter().map(|i| &i.path).filter(|p| is_previewable(p)).collect();
    let shown = images.iter().take(MAX_PREVIEWS).map(|p| p.to_path_buf()).collect();
    (shown, images.len())
}

/// Fila de la tabla del listado NTFS.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedEntry {
    pub record: u64,
    pub path: String,
    pub name: String,
    pub size: u64,
    /// `intact`, `partial` u `overwritten`, para filtrar en la UI.
    pub integrity: &'static str,
    /// Texto para mostrar: `intacto`, `parcial`, `sobrescrito`.
    pub integrity_label: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NtfsListing {
    pub cluster_size: u64,
    pub record_count: u64,
    pub files: Vec<DeletedEntry>,
    /// Comprimidos, cifrados o con $ATTRIBUTE_LIST: no extraíbles.
    pub unsupported: usize,
    pub corrupt: usize,
}

fn integrity_key(i: Integrity) -> &'static str {
    match i {
        Integrity::Intact => "intact",
        Integrity::Partial => "partial",
        Integrity::Overwritten => "overwritten",
    }
}

impl From<&DeletedFile> for DeletedEntry {
    fn from(f: &DeletedFile) -> Self {
        Self {
            record: f.record,
            path: f.path.clone(),
            name: f.name.clone(),
            size: f.size,
            integrity: integrity_key(f.integrity),
            integrity_label: f.integrity.label(),
        }
    }
}

/// `["jpg", "PNG"]` -> firmas, con el mismo `find_signature` que el CLI.
fn parse_types(types: &[String]) -> io::Result<Vec<&'static Signature>> {
    types
        .iter()
        .map(|t| {
            find_signature(t.trim())
                .ok_or_else(|| io::Error::other(format!("formato desconocido '{t}'")))
        })
        .collect()
}

/// Regla 2 sin abrir el origen ni crear nada: la misma comprobación que
/// hacen `CarveJob::prepare` y `NtfsJob::open`. La UI la usa para bloquear el
/// botón Iniciar; el backend la vuelve a aplicar al empezar.
pub fn check_destination(source: &str, out_dir: &Path) -> io::Result<()> {
    device::validate_output(&device::parse_source(source), out_dir)
}

/// Listado de borrados de la $MFT. No escribe nada (equivale a `--list`).
pub fn list_ntfs(source: &str) -> io::Result<NtfsListing> {
    let mut job = NtfsJob::open(source, None)?;
    let scan = job.scan()?;
    Ok(NtfsListing {
        cluster_size: job.boot().cluster_size,
        record_count: job.record_count(),
        files: scan.files.iter().map(DeletedEntry::from).collect(),
        unsupported: scan.unsupported,
        corrupt: scan.corrupt,
    })
}

/// Ejecuta la recuperación pedida. Bloquea hasta terminar o cancelarse:
/// hay que llamarla desde un hilo de trabajo.
pub fn run(
    req: &RecoveryRequest,
    progress: &mut dyn ProgressSink,
    cancel: &AtomicBool,
) -> io::Result<RecoverySummary> {
    let types = parse_types(&req.types)?;
    match req.mode {
        Mode::CarveFree | Mode::CarveFull => {
            let mut config = Config {
                min_size: req.min_size,
                dry_run: req.dry_run,
                ..Config::default()
            };
            if !types.is_empty() {
                config.types = types;
            }
            let free_only = req.mode == Mode::CarveFree;
            let outcome = CarveJob::prepare(&req.source, &req.out_dir, config, free_only)?
                .run(progress, cancel)?;
            let report = outcome.report;
            let items: Vec<RecoveredItem> = report
                .recovered
                .iter()
                .map(|r| RecoveredItem {
                    path: r.path.clone(),
                    kind: r.kind.to_string(),
                    size: r.size,
                    detail: format!("offset 0x{:08x}", r.offset),
                })
                .collect();
            let (previews, preview_total) = previews(&items, req.dry_run);
            Ok(RecoverySummary {
                mode: req.mode,
                out_dir: req.out_dir.clone(),
                dry_run: req.dry_run,
                cancelled: outcome.stats.cancelled,
                bytes_processed: outcome.stats.bytes,
                recovered_bytes: items.iter().map(|i| i.size).sum(),
                items,
                duplicates: report.duplicates,
                discarded: report.discarded,
                rejected: report.rejected,
                too_small: report.too_small,
                previews,
                preview_total,
            })
        }
        Mode::Ntfs => {
            let opts = match &req.selected_records {
                // `collect` convierte el `Vec` en un `HashSet` (búsqueda O(1)).
                Some(records) => Options {
                    selected_records: Some(records.iter().copied().collect::<HashSet<u64>>()),
                    dry_run: req.dry_run,
                    dedup: true,
                    ..Options::default()
                },
                None => Options {
                    types: (!types.is_empty()).then_some(types),
                    min_size: req.min_size,
                    path_filter: req.path_filter.clone().filter(|f| !f.trim().is_empty()),
                    only_intact: req.only_intact,
                    dry_run: req.dry_run,
                    dedup: true,
                    ..Options::default()
                },
            };
            let mut job = NtfsJob::open(&req.source, Some(&req.out_dir))?;
            let scan = job.scan()?;
            let selected = scan.matching(&opts);
            let report = job.recover(&selected, &opts, progress, cancel)?;
            let items: Vec<RecoveredItem> = report
                .extracted
                .iter()
                .map(|e| RecoveredItem {
                    path: e.out.clone(),
                    kind: e.integrity.label().to_string(),
                    size: e.size,
                    detail: e.original.clone(),
                })
                .collect();
            let recovered_bytes = items.iter().map(|i| i.size).sum();
            let (previews, preview_total) = previews(&items, req.dry_run);
            Ok(RecoverySummary {
                mode: req.mode,
                out_dir: req.out_dir.clone(),
                dry_run: req.dry_run,
                cancelled: report.cancelled,
                bytes_processed: recovered_bytes,
                items,
                recovered_bytes,
                duplicates: report.duplicates,
                discarded: 0,
                rejected: 0,
                too_small: 0,
                previews,
                preview_total,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_core::NoProgress;
    use std::fs;

    const PNG_HEAD: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    const PNG_FOOT: &[u8] = &[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];

    /// Imagen de 2 MiB con un PNG pequeño y otro grande; devuelve (imagen, base).
    fn setup(name: &str) -> (PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("recuperador_gui_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut img = vec![0u8; 2 << 20];
        let small = [PNG_HEAD, b"chico", PNG_FOOT].concat();
        let big = [PNG_HEAD, &[7u8; 4096][..], PNG_FOOT].concat();
        img[4096..4096 + small.len()].copy_from_slice(&small);
        img[(1 << 20)..(1 << 20) + big.len()].copy_from_slice(&big);
        let path = base.join("test.img");
        fs::write(&path, &img).unwrap();
        (path, base)
    }

    fn request(img: &Path, out: PathBuf) -> RecoveryRequest {
        RecoveryRequest {
            source: img.to_string_lossy().into_owned(),
            out_dir: out,
            mode: Mode::CarveFull,
            types: vec!["png".into()],
            min_size: 0,
            dry_run: false,
            path_filter: None,
            only_intact: false,
            selected_records: None,
        }
    }

    #[test]
    fn carving_completo_con_tamano_minimo() {
        let (img, base) = setup("carving");
        let mut req = request(&img, base.join("out"));
        req.min_size = 1024;
        let s = run(&req, &mut NoProgress, &AtomicBool::new(false)).unwrap();
        assert_eq!(s.bytes_processed, 2 << 20);
        assert_eq!(s.items.len(), 1, "el PNG chico queda bajo el mínimo");
        assert_eq!(s.too_small, 1);
        assert_eq!(s.items[0].kind, "PNG");
        assert_eq!(s.items[0].detail, "offset 0x00100000");
        assert!(s.items[0].path.exists());
        assert_eq!(s.previews, [s.items[0].path.clone()]);
        assert_eq!(s.preview_total, 1);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn simulacro_no_crea_la_carpeta() {
        let (img, base) = setup("simulacro");
        let mut req = request(&img, base.join("out"));
        req.dry_run = true;
        let s = run(&req, &mut NoProgress, &AtomicBool::new(false)).unwrap();
        assert_eq!(s.items.len(), 2);
        assert!(s.previews.is_empty() && s.preview_total == 0, "no se escribió nada");
        assert!(!base.join("out").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn rechaza_formatos_desconocidos_y_lo_que_no_es_ntfs() {
        let (img, base) = setup("errores");
        let mut req = request(&img, base.join("out"));
        req.types = vec!["docx".into()];
        let err = run(&req, &mut NoProgress, &AtomicBool::new(false)).unwrap_err();
        assert!(err.to_string().contains("docx"), "{err}");

        req.types.clear();
        req.mode = Mode::CarveFree;
        assert!(run(&req, &mut NoProgress, &AtomicBool::new(false)).is_err());
        assert!(list_ntfs(&req.source).is_err());
        assert!(!base.join("out").exists(), "nunca se creó la salida");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn una_imagen_no_tiene_unidad_que_proteger() {
        // Con un archivo de imagen como origen, la regla 2 no aplica.
        assert!(check_destination("imagen.img", Path::new("C:\\salida")).is_ok());
    }

    #[test]
    fn la_peticion_se_lee_en_camel_case() {
        let req: RecoveryRequest = serde_json::from_str(
            r#"{"source":"F:","outDir":"D:\\rec","mode":"carveFree","types":["jpg"],"minSize":51200,"dryRun":true}"#,
        )
        .unwrap();
        assert_eq!(req.mode, Mode::CarveFree);
        assert_eq!(req.min_size, 51200);
        assert!(req.dry_run && !req.only_intact && req.path_filter.is_none());
        assert!(req.selected_records.is_none());

        let req: RecoveryRequest = serde_json::from_str(
            r#"{"source":"F:","outDir":"D:\\rec","mode":"ntfs","selectedRecords":[40,7]}"#,
        )
        .unwrap();
        assert_eq!(req.selected_records, Some(vec![40, 7]));
    }

    #[test]
    fn solo_se_previsualizan_jpg_y_png() {
        let item = |p: &str| RecoveredItem {
            path: PathBuf::from(p),
            kind: String::new(),
            size: 0,
            detail: String::new(),
        };
        let items: Vec<RecoveredItem> = ["a.JPG", "b.pdf", "c.png", "d.jpeg", "sin_ext", "e.mp4"]
            .into_iter()
            .map(item)
            .collect();
        let (shown, total) = previews(&items, false);
        assert_eq!(shown, [PathBuf::from("a.JPG"), "c.png".into(), "d.jpeg".into()]);
        assert_eq!(total, 3);
        assert_eq!(previews(&items, true), (vec![], 0));

        let many: Vec<RecoveredItem> =
            (0..MAX_PREVIEWS + 5).map(|i| item(&format!("{i}.png"))).collect();
        let (shown, total) = previews(&many, false);
        assert_eq!((shown.len(), total), (MAX_PREVIEWS, MAX_PREVIEWS + 5));
    }
}
