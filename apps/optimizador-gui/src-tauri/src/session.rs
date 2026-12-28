//! Lo que la ventana ve y pide, sin nada de Tauri.
//!
//! Las rutas que aparecen aquí son solo para mostrarlas: la ventana nunca las
//! devuelve. Cada archivo se identifica por su [`ItemId`] y la carpeta de salida
//! elegida se queda en el backend.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use common_core::{CancelToken, NoProgress, ProgressSink};
use common_fs::PathError;
use optimizador_core::{
    self as core, BatchSummary, Destination, Intake, ItemId, ItemResult, MetaKind, Notice, Options,
    PixelChange, Report, Status,
};
use serde::{Deserialize, Serialize};

/// Un archivo de la lista con su informe de metadatos.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    #[serde(flatten)]
    report: Report,
    name: String,
    folder: String,
    /// Extensión equivocada: el nombre dice un formato y el contenido es otro.
    mismatch: bool,
    /// Su unidad tiene Papelera, así que se puede reemplazar.
    recyclable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    path: String,
    message: String,
}

impl From<PathError> for Problem {
    fn from(e: PathError) -> Self {
        Self { path: e.path.display().to_string(), message: e.message }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddView {
    items: Vec<ItemView>,
    duplicates: usize,
    unsupported: usize,
    links_skipped: usize,
    cloud_only: usize,
    errors: Vec<Problem>,
}

/// Añade `paths` a una copia de la lista e inspecciona lo nuevo. `None` si se
/// canceló: quien llama se queda con la lista que tenía.
pub fn add(
    intake: &Intake,
    paths: &[PathBuf],
    subfolders: bool,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<Option<(Intake, AddView)>, String> {
    // Recorrer una carpeta grande tarda: la ventana ya puede ofrecer cancelar.
    sink.begin(None);
    let mut next = intake.clone();
    let report = next.add(paths, subfolders, cancel);
    if report.cancelled {
        return Ok(None);
    }
    let items = views(&next, &report.added, sink, cancel)?;
    // `inspect` omite lo que no llegó a leer.
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let view = AddView {
        items,
        duplicates: report.duplicates,
        unsupported: report.unsupported,
        links_skipped: report.links_skipped,
        cloud_only: report.cloud_only,
        errors: report.errors.into_iter().map(Problem::from).collect(),
    };
    Ok(Some((next, view)))
}

fn views(
    intake: &Intake,
    ids: &[ItemId],
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<Vec<ItemView>, String> {
    let reports = core::inspect(intake, ids, sink, cancel).map_err(|e| e.to_string())?;
    // Se pregunta una vez por carpeta, no por archivo.
    let mut recyclable: HashMap<PathBuf, bool> = HashMap::new();
    let view = |report: Report| {
        let item = intake.get(report.id)?;
        let folder = item.path.parent().unwrap_or(&item.path).to_path_buf();
        Some(ItemView {
            name: item.name(),
            folder: folder.display().to_string(),
            mismatch: report.kind != item.kind,
            recyclable: *recyclable
                .entry(folder)
                .or_insert_with(|| common_fs::supports_recycle_bin(&item.path)),
            report,
        })
    };
    Ok(reports.into_iter().filter_map(view).collect())
}

/// Destino que elige la ventana. La carpeta de `Custom` no viaja: es la última
/// que se eligió con el diálogo del sistema.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DestinationChoice {
    /// Subcarpeta junto a cada original.
    Subfolder { name: String },
    Custom,
    Beside { suffix: String },
    Replace { allow_extension_change: bool },
}

impl DestinationChoice {
    pub fn resolve(self, custom: Option<PathBuf>) -> Result<Destination, String> {
        Ok(match self {
            Self::Subfolder { name } => Destination::CarpetaSalida { folder: None, subfolder: name },
            Self::Custom => Destination::CarpetaSalida {
                folder: Some(custom.ok_or("elige primero la carpeta de salida")?),
                subfolder: String::new(),
            },
            Self::Beside { suffix } => Destination::JuntoAlOriginal { suffix },
            Self::Replace { allow_extension_change } => {
                Destination::ReemplazarSeguro { allow_extension_change }
            }
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeView {
    /// `tipo` sirve para agrupar los iguales: `orientationKept`...
    #[serde(flatten)]
    notice: Notice,
    message: String,
}

fn notices(notices: &[Notice]) -> Vec<NoticeView> {
    notices.iter().map(|&notice| NoticeView { notice, message: notice.message() }).collect()
}

/// Resultado de un archivo, o de su vista previa.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewView {
    /// Número con que se pide la imagen resultante.
    preview_id: u64,
    status: Status,
    original_size: u64,
    size: u64,
    kind: core::FileKind,
    pixels: PixelChange,
    removed: Vec<MetaKind>,
    notices: Vec<NoticeView>,
}

impl PreviewView {
    pub fn new(preview_id: u64, preview: &core::Preview) -> Self {
        Self {
            preview_id,
            status: preview.status,
            original_size: preview.original_size,
            size: preview.size,
            kind: preview.kind,
            pixels: preview.pixels,
            removed: preview.removed.clone(),
            notices: notices(&preview.notices),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultView {
    id: ItemId,
    name: String,
    status: Status,
    original_size: u64,
    final_size: u64,
    pixels: PixelChange,
    removed: Vec<MetaKind>,
    notices: Vec<NoticeView>,
    /// Nombre del archivo escrito, sin su carpeta.
    output: Option<String>,
    error: Option<String>,
}

impl From<&ItemResult> for ResultView {
    fn from(r: &ItemResult) -> Self {
        let name = |path: &PathBuf| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Self {
            id: r.id,
            name: r.name.clone(),
            status: r.status,
            original_size: r.original_size,
            final_size: r.final_size,
            pixels: r.pixels,
            removed: r.removed.clone(),
            notices: notices(&r.notices),
            output: r.output.as_ref().map(name),
            error: r.error.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    results: Vec<ResultView>,
    cancelled: bool,
    /// Carpetas donde se escribió algo; se abren por su posición.
    folders: Vec<String>,
    /// Al reemplazar, el archivo que ocupa el sitio de cada original, con un id
    /// nuevo. `None` si no se pudo volver a leer.
    replaced: Vec<(ItemId, Option<ItemView>)>,
}

/// Lo que queda tras un lote.
pub struct Finished {
    pub view: RunView,
    /// Las carpetas de `view.folders`.
    pub folders: Vec<PathBuf>,
    /// La lista cambia al reemplazar: los originales ya no están.
    pub intake: Option<Intake>,
}

pub fn run(
    intake: &Intake,
    ids: &[ItemId],
    options: &Options,
    destination: &Destination,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<Finished, String> {
    let summary = core::execute_batch(intake, ids, options, destination, sink, cancel)
        .map_err(|e| e.to_string())?;
    let folders = output_folders(&summary);
    let (replaced, next) = match destination {
        Destination::ReemplazarSeguro { .. } => {
            let (replaced, next) = reload(intake, &summary);
            (replaced, Some(next))
        }
        _ => (Vec::new(), None),
    };
    let view = RunView {
        results: summary.results.iter().map(ResultView::from).collect(),
        cancelled: summary.cancelled,
        folders: folders.iter().map(|f| f.display().to_string()).collect(),
        replaced,
    };
    Ok(Finished { view, folders, intake: next })
}

fn output_folders(summary: &BatchSummary) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let outputs = summary.results.iter().filter_map(|r| r.output.as_deref()?.parent());
    outputs.filter(|f| seen.insert(*f)).map(Path::to_path_buf).collect()
}

/// Cambia en la lista cada original reemplazado por el archivo nuevo.
fn reload(intake: &Intake, summary: &BatchSummary) -> (Vec<(ItemId, Option<ItemView>)>, Intake) {
    let done: Vec<(ItemId, &PathBuf)> =
        summary.results.iter().filter_map(|r| Some((r.id, r.output.as_ref()?))).collect();
    let mut next = intake.clone();
    next.remove(&done.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    let never = CancelToken::new();
    let added: Vec<(ItemId, Option<ItemId>)> = done
        .into_iter()
        .map(|(old, path)| {
            (old, next.add(std::slice::from_ref(path), false, &never).added.first().copied())
        })
        .collect();
    let ids: Vec<ItemId> = added.iter().filter_map(|(_, new)| *new).collect();
    let views = views(&next, &ids, &mut NoProgress, &never).unwrap_or_default();
    let mut views: HashMap<ItemId, ItemView> = views.into_iter().map(|v| (v.report.id, v)).collect();
    let replaced =
        added.into_iter().map(|(old, new)| (old, new.and_then(|id| views.remove(&id)))).collect();
    (replaced, next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizador_core::{ImageOptions, Mode};
    use std::fs;

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        // Se guarda sin comprimir apenas: siempre hay algo que ahorrar.
        image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([x as u8, y as u8, 0]))
            .save(dir.path().join("a.png"))
            .unwrap();
        fs::write(dir.path().join("b.txt"), "x").unwrap();
        fs::write(dir.path().join("c.jpg"), "no es una imagen").unwrap();
        dir
    }

    fn load(dir: &Path) -> (Intake, AddView) {
        let paths = [dir.to_path_buf()];
        add(&Intake::new(), &paths, false, &mut NoProgress, &CancelToken::new()).unwrap().unwrap()
    }

    fn json(value: &impl Serialize) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    #[test]
    fn la_ventana_recibe_lo_que_espera() {
        let dir = folder();
        let (_, view) = load(dir.path());
        let view = json(&view);
        assert_eq!(view["unsupported"], 1);
        let find = |name: &str| {
            view["items"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap().clone()
        };
        let png = find("a.png");
        assert_eq!((&png["kind"], &png["content"]["Ok"]["image"]["width"]), (&"png".into(), &64.into()));
        assert!(png["id"].is_u64() && png["recyclable"].is_boolean() && png["badges"].is_array());
        assert!(find("c.jpg")["content"]["Err"].is_string());
    }

    #[test]
    fn los_metadatos_llegan_con_lo_que_quita_cada_perfil() {
        let dir = tempfile::tempdir().unwrap();
        let mut encoder = image::codecs::png::PngEncoder::new(fs::File::create(dir.path().join("a.png")).unwrap());
        image::ImageEncoder::set_icc_profile(&mut encoder, vec![1; 200]).unwrap();
        image::ImageEncoder::write_image(encoder, &[0; 3], 1, 1, image::ExtendedColorType::Rgb8).unwrap();
        let (intake, _) = load(dir.path());
        let entries = json(&core::list_metadata(&intake.items()[0]).unwrap());
        let icc = entries.as_array().unwrap().iter().find(|e| e["id"] == "icc").unwrap();
        assert_eq!((&icc["section"], &icc["source"]), (&"blocks".into(), &"iCCP".into()));
        assert!(icc["bytes"].as_u64() > Some(12) && icc["removedBy"].is_array() && icc["lost"].is_array());
    }

    #[test]
    fn cancelar_al_anadir_no_cambia_la_lista() {
        let dir = folder();
        let cancel = CancelToken::new();
        cancel.cancel();
        let paths = [dir.path().to_path_buf()];
        assert!(add(&Intake::new(), &paths, true, &mut NoProgress, &cancel).unwrap().is_none());
    }

    #[test]
    fn la_ventana_no_puede_enviar_una_carpeta() {
        let parse = |text: &str| serde_json::from_str::<DestinationChoice>(text).unwrap();
        let custom = parse(r#"{"kind":"custom","folder":"C:\\Windows"}"#);
        assert!(custom.clone().resolve(None).is_err());
        let chosen = PathBuf::from("D:\\salida");
        assert!(matches!(custom.resolve(Some(chosen.clone())).unwrap(),
            Destination::CarpetaSalida { folder: Some(f), .. } if f == chosen));

        // Un nombre con ruta no sale de la carpeta del original: se rechaza.
        let dir = folder();
        let (intake, _) = load(dir.path());
        let ids: Vec<_> = intake.items().iter().map(|i| i.id).collect();
        for name in ["..", "..\\\\fuera", "C:\\\\x", ""] {
            let choice = parse(&format!(r#"{{"kind":"subfolder","name":"{name}"}}"#));
            let to = choice.resolve(None).unwrap();
            let result = run(&intake, &ids, &Options::default(), &to, &mut NoProgress, &CancelToken::new());
            assert!(result.is_err(), "{name}");
        }
    }

    #[test]
    fn el_resumen_dice_donde_quedo_cada_resultado() {
        let dir = folder();
        let (intake, _) = load(dir.path());
        let ids: Vec<_> = intake.items().iter().map(|i| i.id).collect();
        let image = ImageOptions { to_webp: true, ..Default::default() };
        let options = Options { mode: Mode::WebLigero, image, ..Default::default() };
        let done = run(&intake, &ids, &options, &Destination::default(), &mut NoProgress, &CancelToken::new())
            .unwrap();
        assert!(done.intake.is_none(), "la lista no cambia");
        assert_eq!(done.folders.len(), 1);
        assert!(done.folders[0].join("a.webp").exists() && dir.path().join("a.png").exists());
        let view = json(&done.view);
        let status = |name: &str| {
            let results = view["results"].as_array().unwrap();
            results.iter().find(|r| r["name"] == name).unwrap()["status"].clone()
        };
        assert_eq!((status("a.png"), status("c.jpg")), ("optimizado".into(), "error".into()));
    }

    #[test]
    fn tras_reemplazar_la_lista_apunta_a_los_archivos_nuevos() {
        let dir = folder();
        let (intake, _) = load(dir.path());
        let old = intake.items().iter().find(|i| i.name() == "a.png").unwrap().id;
        // Como si el lote hubiera cambiado `a.png` por `a.webp`.
        let ids = [old];
        let mut summary = core::execute_batch(&intake, &ids, &Options::default(),
            &Destination::JuntoAlOriginal { suffix: "_x".into() }, &mut NoProgress, &CancelToken::new())
            .unwrap();
        fs::rename(summary.results[0].output.take().unwrap(), dir.path().join("a2.png")).unwrap();
        summary.results[0].output = Some(dir.path().join("a2.png"));

        let (replaced, next) = reload(&intake, &summary);
        let (from, to) = &replaced[0];
        let to = to.as_ref().unwrap();
        assert_eq!((*from, to.name.as_str()), (old, "a2.png"));
        assert!(next.get(old).is_none() && next.get(to.report.id).is_some());
        assert_eq!(next.items().len(), 2, "el resto sigue");
    }

    #[test]
    fn los_avisos_se_agrupan_por_tipo() {
        let list = notices(&[Notice::OrientationKept, Notice::TrailingDataRemoved(5)]);
        let list = json(&list);
        let kinds: Vec<_> = list.as_array().unwrap().iter().map(|n| n["tipo"].clone()).collect();
        assert_eq!(kinds, ["orientationKept", "trailingDataRemoved"]);
    }
}
