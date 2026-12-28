//! Vista previa de un archivo y ejecución por lotes: dónde se guarda cada
//! resultado y cuándo se descarta.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use common_core::{CancelToken, ProgressSink};
use common_fs::rename_no_replace;
use serde::{Deserialize, Serialize};

use crate::container;
use crate::image_opt::{self, Output};
use crate::inspector::{read, unknown_format};
use crate::intake::{FileKind, Intake, IntakeItem, ItemId};
use crate::metadata::{MetaKind, Profile};
use crate::options::{Mode, Notice, Options, PixelChange};
use crate::parallel;
use crate::pdf_opt::{self, PdfOutcome};

/// Dónde se guardan los resultados. Nunca se sobrescribe un archivo: si el
/// nombre está ocupado, se usa `foto (2).jpg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Destination {
    CarpetaSalida {
        /// Carpeta elegida. Con `None`, cada resultado va a una subcarpeta
        /// `subfolder` junto a su original.
        folder: Option<PathBuf>,
        subfolder: String,
    },
    /// En la carpeta del original: `foto.webp` si cambia la extensión, o
    /// `foto<suffix>.jpg` si no.
    JuntoAlOriginal { suffix: String },
    /// Ocupa el sitio del original, que va a la Papelera.
    ReemplazarSeguro {
        /// Hace falta si algún archivo va a cambiar de extensión.
        allow_extension_change: bool,
    },
}

impl Default for Destination {
    fn default() -> Self {
        Self::CarpetaSalida { folder: None, subfolder: "optimizados".into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Optimizado,
    /// El resultado no pesaba menos: se descartó y no se escribió nada.
    YaOptimizado,
    /// PDF con firma digital: modificarlo la invalidaría.
    OmitidoFirmado,
    OmitidoCifrado,
    /// Solo está en la nube: leerlo lo descargaría.
    OmitidoNube,
    Cancelado,
    Error,
}

/// Resultado de un archivo.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemResult {
    pub id: ItemId,
    pub name: String,
    pub status: Status,
    pub original_size: u64,
    /// Igual a `original_size` si no se guardó nada.
    pub final_size: u64,
    pub pixels: PixelChange,
    pub removed: Vec<MetaKind>,
    pub notices: Vec<Notice>,
    /// Archivo escrito.
    pub output: Option<PathBuf>,
    /// Mensaje para el usuario.
    pub error: Option<String>,
}

impl ItemResult {
    fn new(item: &IntakeItem, status: Status) -> Self {
        Self {
            id: item.id,
            name: item.name(),
            status,
            original_size: item.size,
            final_size: item.size,
            pixels: PixelChange::Untouched,
            removed: Vec::new(),
            notices: Vec::new(),
            output: None,
            error: None,
        }
    }

    /// Bytes ahorrados; negativo si el resultado pesa más.
    pub fn saved(&self) -> i64 {
        self.original_size as i64 - self.final_size as i64
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
    /// En el orden en que se pidieron.
    pub results: Vec<ItemResult>,
    pub original_bytes: u64,
    pub final_bytes: u64,
    pub cancelled: bool,
}

impl BatchSummary {
    pub fn saved(&self) -> i64 {
        self.original_bytes as i64 - self.final_bytes as i64
    }

    pub fn count(&self, status: Status) -> usize {
        self.results.iter().filter(|r| r.status == status).count()
    }
}

/// Lo que verá la interfaz al comparar antes y después.
#[derive(Debug, Clone)]
pub struct Preview {
    pub status: Status,
    pub original_size: u64,
    pub size: u64,
    pub kind: FileKind,
    /// El archivo que se escribiría. Si no compensa optimizar o se omite, es
    /// el original.
    pub data: Vec<u8>,
    pub pixels: PixelChange,
    pub removed: Vec<MetaKind>,
    pub notices: Vec<Notice>,
}

impl Preview {
    /// Bytes ahorrados; negativo si el resultado pesa más.
    pub fn saved(&self) -> i64 {
        self.original_size as i64 - self.size as i64
    }

    pub fn saved_percent(&self) -> f64 {
        self.saved() as f64 * 100.0 / self.original_size.max(1) as f64
    }
}

/// Por qué no se empezó el lote. No se ha tocado nada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchError {
    UnknownItem(ItemId),
    /// Reemplazar cambiaría la extensión de estos archivos y no se confirmó.
    ExtensionChange(Vec<ItemId>),
    /// Opciones o carpeta de destino no válidas.
    Invalid(String),
}

impl fmt::Display for BatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownItem(_) => f.write_str("un archivo ya no está en la lista"),
            Self::ExtensionChange(ids) => {
                write!(f, "hay que confirmar el cambio de extensión de {} archivos", ids.len())
            }
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for BatchError {}

/// Resultado en memoria, antes de decidir dónde se guarda.
struct Processed {
    status: Status,
    original: Vec<u8>,
    original_kind: FileKind,
    /// Solo con [`Status::Optimizado`].
    output: Option<Output>,
    notices: Vec<Notice>,
}

fn process(item: &IntakeItem, options: &Options, cancel: &CancelToken) -> io::Result<Processed> {
    unchanged(item)?;
    let original = read(item)?;
    let kind = container::sniff(&original).ok_or_else(unknown_format)?;
    let mut notices = Vec::new();
    if kind != item.kind {
        notices.push(Notice::ExtensionMismatch);
    }
    let skipped = |status, original, notices| Processed { status, original, original_kind: kind, output: None, notices };
    let mut output = match kind {
        FileKind::Pdf => match pdf_opt::optimize(&original, options, cancel)? {
            PdfOutcome::Done(output) => output,
            PdfOutcome::Signed => return Ok(skipped(Status::OmitidoFirmado, original, notices)),
            PdfOutcome::Encrypted => return Ok(skipped(Status::OmitidoCifrado, original, notices)),
        },
        _ => image_opt::optimize(kind, &original, options, cancel)?,
    };
    if output.data.len() >= original.len() && !was_requested(&output, options) {
        return Ok(skipped(Status::YaOptimizado, original, notices));
    }
    notices.append(&mut output.notices);
    Ok(Processed { status: Status::Optimizado, original, original_kind: kind, output: Some(output), notices })
}

/// El usuario pidió algo más que ahorrar espacio, así que el resultado vale
/// aunque no pese menos: otro formato, otro tamaño o quitar metadatos.
fn was_requested(output: &Output, options: &Options) -> bool {
    let cleaned = !output.removed.is_empty();
    let on_purpose =
        options.mode == Mode::SoloMetadatos || options.profile != Profile::ConservarUtiles;
    output.transformed || (cleaned && on_purpose)
}

fn unchanged(item: &IntakeItem) -> io::Result<()> {
    if common_fs::is_unchanged(&item.path, item.size, item.modified)? {
        Ok(())
    } else {
        Err(io::Error::other("el archivo cambió desde que se añadió a la lista: quítalo y vuelve a añadirlo"))
    }
}

/// Procesa un solo archivo en memoria, sin escribir nada en el disco.
pub fn preview_item(intake: &Intake, id: ItemId, options: &Options) -> Result<Preview, String> {
    options.check()?;
    let item = intake.get(id).ok_or("el archivo ya no está en la lista")?;
    if item.is_cloud_only() {
        return Err("el archivo solo está en la nube y leerlo lo descargaría".into());
    }
    let done = process(item, options, &CancelToken::new()).map_err(|e| e.to_string())?;
    let original_size = done.original.len() as u64;
    let (kind, data, pixels, removed) = match done.output {
        Some(output) => (output.kind, output.data, output.pixels, output.removed),
        None => (done.original_kind, done.original, PixelChange::Untouched, Vec::new()),
    };
    Ok(Preview {
        status: done.status,
        original_size,
        size: data.len() as u64,
        kind,
        data,
        pixels,
        removed,
        notices: done.notices,
    })
}

/// Procesa los archivos en paralelo. Un fallo no detiene el resto y, al
/// cancelar, los que faltan quedan como [`Status::Cancelado`]; lo ya guardado
/// se queda.
///
/// Tras [`Destination::ReemplazarSeguro`] hay que volver a cargar los
/// archivos: los de la lista ya no son los mismos.
pub fn execute_batch(
    intake: &Intake,
    ids: &[ItemId],
    options: &Options,
    destination: &Destination,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<BatchSummary, BatchError> {
    let trash = |path: &Path| {
        if !common_fs::supports_recycle_bin(path) {
            return Err("esta unidad no tiene Papelera: elige otro destino".to_owned());
        }
        match common_fs::move_to_trash(&[path.to_path_buf()]).errors.pop() {
            Some(error) => Err(error.message),
            None => Ok(()),
        }
    };
    execute_with(intake, ids, options, destination, sink, cancel, &trash)
}

/// Aparta un original: en la aplicación, a la Papelera.
type Discard<'a> = &'a (dyn Fn(&Path) -> Result<(), String> + Sync);

fn execute_with(
    intake: &Intake,
    ids: &[ItemId],
    options: &Options,
    destination: &Destination,
    sink: &mut dyn ProgressSink,
    cancel: &CancelToken,
    discard: Discard,
) -> Result<BatchSummary, BatchError> {
    let mut seen = HashSet::new();
    let items = ids
        .iter()
        .filter(|id| seen.insert(**id))
        .map(|&id| intake.get(id).ok_or(BatchError::UnknownItem(id)))
        .collect::<Result<Vec<_>, _>>()?;
    options.check().map_err(BatchError::Invalid)?;
    let destination = check_destination(&items, options, destination)?;

    // El shell de Windows recicla de uno en uno.
    let turn = Mutex::new(());
    let discard = |path: &Path| {
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        discard(path)
    };
    let work = |item: &&IntakeItem| {
        run_item(item, options, &destination, cancel, &discard).unwrap_or_else(|e| {
            let mut result = ItemResult::new(item, Status::Error);
            if cancel.is_cancelled() {
                result.status = Status::Cancelado;
            } else {
                result.error = Some(e.to_string());
            }
            result
        })
    };
    let results = parallel::run("optimize", &items, |i| i.size, sink, cancel, work)
        .map_err(|e| BatchError::Invalid(e.to_string()))?;
    let results: Vec<ItemResult> = results
        .into_iter()
        .zip(&items)
        .map(|(result, item)| result.unwrap_or_else(|| ItemResult::new(item, Status::Cancelado)))
        .collect();
    Ok(BatchSummary {
        original_bytes: results.iter().map(|r| r.original_size).sum(),
        final_bytes: results.iter().map(|r| r.final_size).sum(),
        cancelled: results.iter().any(|r| r.status == Status::Cancelado),
        results,
    })
}

/// Valida el destino antes de procesar nada y resuelve la carpeta elegida.
fn check_destination(
    items: &[&IntakeItem],
    options: &Options,
    destination: &Destination,
) -> Result<Destination, BatchError> {
    let mut destination = destination.clone();
    match &mut destination {
        Destination::CarpetaSalida { folder: Some(folder), .. } => {
            *folder = common_fs::check_work_folder(folder).map_err(BatchError::Invalid)?;
        }
        Destination::CarpetaSalida { folder: None, subfolder } => {
            common_fs::check_folder_name(subfolder).map_err(BatchError::Invalid)?;
        }
        Destination::JuntoAlOriginal { suffix } => {
            // Con una letra delante para que el sufijo pueda empezar por espacio.
            if suffix.is_empty() || common_fs::check_folder_name(&format!("x{suffix}")).is_err() {
                return Err(BatchError::Invalid(format!("el sufijo «{suffix}» no es válido")));
            }
        }
        Destination::ReemplazarSeguro { allow_extension_change } => {
            let changing: Vec<ItemId> = items
                .iter()
                .filter(|i| options.converts_to_webp() && matches!(i.kind, FileKind::Jpeg | FileKind::Png))
                .map(|i| i.id)
                .collect();
            if !*allow_extension_change && !changing.is_empty() {
                return Err(BatchError::ExtensionChange(changing));
            }
        }
    }
    Ok(destination)
}

fn run_item(
    item: &IntakeItem,
    options: &Options,
    destination: &Destination,
    cancel: &CancelToken,
    discard: Discard,
) -> io::Result<ItemResult> {
    if item.is_cloud_only() {
        return Ok(ItemResult::new(item, Status::OmitidoNube));
    }
    let done = process(item, options, cancel)?;
    let mut result = ItemResult::new(item, done.status);
    result.notices = done.notices;
    let Some(output) = done.output else { return Ok(result) };
    if output.kind.is_image() {
        image_opt::verify(done.original_kind, &done.original, &output)?;
    }
    // Último punto en que se puede cancelar: a partir de aquí se escribe.
    image_opt::check(cancel)?;

    let is_webp = item.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("webp"));
    let new_extension = (output.kind != done.original_kind && !is_webp).then_some("webp");
    // Un archivo con la extensión equivocada no se detecta hasta abrirlo.
    if new_extension.is_some()
        && matches!(destination, Destination::ReemplazarSeguro { allow_extension_change: false })
    {
        return Err(io::Error::other("hay que confirmar el cambio de extensión"));
    }
    let path = save(item, &output.data, new_extension, destination, discard)?;
    result.final_size = output.data.len() as u64;
    result.pixels = output.pixels;
    result.removed = output.removed;
    result.output = Some(path);
    Ok(result)
}

fn save(
    item: &IntakeItem,
    data: &[u8],
    new_extension: Option<&str>,
    destination: &Destination,
    discard: Discard,
) -> io::Result<PathBuf> {
    let parent = item.path.parent().ok_or_else(|| io::Error::other("el archivo no tiene carpeta"))?;
    let stem = item.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let old_extension = item.path.extension().unwrap_or_default().to_string_lossy().into_owned();
    let extension = new_extension.unwrap_or(&old_extension);
    match destination {
        Destination::CarpetaSalida { folder, subfolder } => {
            let folder = match folder {
                Some(folder) => folder.clone(),
                None => {
                    let folder = parent.join(subfolder);
                    match fs::create_dir(&folder) {
                        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                        _ => common_fs::check_work_folder(&folder).map_err(io::Error::other)?,
                    }
                }
            };
            let temp = TempFile::write(&folder, data, item)?;
            temp.place(&folder, &stem, extension).map_err(|(_, e)| e)
        }
        Destination::JuntoAlOriginal { suffix } => {
            let stem = if new_extension.is_some() { stem } else { stem + suffix };
            let temp = TempFile::write(parent, data, item)?;
            temp.place(parent, &stem, extension).map_err(|(_, e)| e)
        }
        Destination::ReemplazarSeguro { .. } => {
            let temp = TempFile::write(parent, data, item)?;
            // Lo escrito en el disco tiene que ser lo que se validó en memoria.
            if fs::read(&temp.path)? != data {
                return Err(io::Error::other("el archivo temporal no se escribió bien"));
            }
            unchanged(item)?;
            if new_extension.is_some() {
                // Los nombres no chocan: primero se coloca el nuevo, y así en
                // ningún momento falta la imagen.
                let path = temp.place(parent, &stem, extension).map_err(|(_, e)| e)?;
                return match discard(&item.path) {
                    Ok(()) => Ok(path),
                    Err(message) => {
                        fs::remove_file(&path)?; // lo acaba de crear esta función
                        Err(io::Error::other(message))
                    }
                };
            }
            discard(&item.path).map_err(io::Error::other)?;
            // Si otro programa ocupó el nombre entre medias, no se pisa.
            let kept = temp.path.clone();
            temp.place(parent, &stem, extension).map_err(|(mut temp, e)| {
                // El original ya no está en su sitio: el resultado no se borra.
                temp.placed = true;
                io::Error::other(format!(
                    "el original está en la Papelera, pero no se pudo colocar el resultado, que \
                     quedó en {}: {e}",
                    kept.display()
                ))
            })
        }
    }
}

/// Archivo temporal propio, en la misma carpeta que el definitivo para que
/// colocarlo sea un simple renombrado. Se borra solo si no llega a colocarse.
struct TempFile {
    path: PathBuf,
    placed: bool,
}

impl TempFile {
    fn write(folder: &Path, data: &[u8], item: &IntakeItem) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name =
            format!(".optimizador-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = folder.join(name);
        // `create_new` falla si ya existe: nunca abre un archivo ajeno.
        let mut file = OpenOptions::new().write(true).create_new(true).open(&path)?;
        let temp = Self { path, placed: false };
        file.write_all(data)?;
        // La fecha del original, para que las fotos sigan ordenadas. No es
        // esencial: hay unidades de red que no la admiten.
        if let Some(modified) = item.modified {
            let _ = file.set_modified(modified);
        }
        file.sync_all()?;
        Ok(temp)
    }

    /// Le da el nombre definitivo, o `nombre (2)`, `(3)`... si está ocupado. Si
    /// falla devuelve también el temporal, para que quien llama decida.
    fn place(mut self, folder: &Path, stem: &str, extension: &str) -> Result<PathBuf, (Self, io::Error)> {
        for n in 1..10_000 {
            let name = match n {
                1 => format!("{stem}.{extension}"),
                n => format!("{stem} ({n}).{extension}"),
            };
            let path = folder.join(name);
            match rename_no_replace(&self.path, &path) {
                Ok(()) => {
                    self.placed = true;
                    return Ok(path);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err((self, e)),
            }
        }
        Err((self, io::Error::other("no queda ningún nombre libre")))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::options::ImageOptions;
    use common_core::NoProgress;

    /// Un PNG sin comprimir y su lista de trabajo.
    fn setup() -> (tempfile::TempDir, Intake, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([x as u8, y as u8, 0])).save(&path).unwrap();
        let mut intake = Intake::new();
        intake.add(std::slice::from_ref(&path), false, &CancelToken::new());
        (dir, intake, path)
    }

    fn to_webp() -> Options {
        let image = ImageOptions { to_webp: true, ..Default::default() };
        Options { mode: Mode::WebLigero, image, ..Default::default() }
    }

    fn replace(intake: &Intake, options: &Options, allow: bool, discard: Discard) -> Result<BatchSummary, BatchError> {
        let ids: Vec<_> = intake.items().iter().map(|i| i.id).collect();
        let to = Destination::ReemplazarSeguro { allow_extension_change: allow };
        execute_with(intake, &ids, options, &to, &mut NoProgress, &CancelToken::new(), discard)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn si_la_papelera_falla_el_original_sigue_en_su_sitio() {
        let (dir, intake, path) = setup();
        let before = fs::read(&path).unwrap();
        let broken = |_: &Path| Err("sin Papelera".to_owned());
        for (options, allow) in [(Options::default(), false), (to_webp(), true)] {
            let summary = replace(&intake, &options, allow, &broken).unwrap();
            assert_eq!(summary.results[0].status, Status::Error);
            assert_eq!(summary.results[0].error.as_deref(), Some("sin Papelera"));
            assert_eq!(names(dir.path()), ["a.png"], "sin temporales ni resultados sueltos");
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    #[test]
    fn cambiar_la_extension_exige_confirmarlo() {
        let (dir, intake, path) = setup();
        let bin = tempfile::tempdir().unwrap();
        let discard = |p: &Path| {
            rename_no_replace(p, &bin.path().join(p.file_name().unwrap())).map_err(|e| e.to_string())
        };
        let error = replace(&intake, &to_webp(), false, &discard).unwrap_err();
        assert_eq!(error, BatchError::ExtensionChange(vec![intake.items()[0].id]));
        assert!(path.exists());

        let summary = replace(&intake, &to_webp(), true, &discard).unwrap();
        assert_eq!(summary.results[0].status, Status::Optimizado, "{summary:?}");
        assert_eq!((names(dir.path()), names(bin.path())), (vec!["a.webp".into()], vec!["a.png".into()]));
    }

    #[test]
    fn no_pisa_un_archivo_que_ocupe_el_nombre_entre_medias() {
        let (dir, intake, path) = setup();
        let bin = tempfile::tempdir().unwrap();
        // Otro programa crea `a.png` justo después de retirar el original.
        let discard = |p: &Path| {
            rename_no_replace(p, &bin.path().join("a.png")).map_err(|e| e.to_string())?;
            fs::write(p, "ajeno").map_err(|e| e.to_string())
        };
        replace(&intake, &Options::default(), false, &discard).unwrap();
        assert_eq!(names(dir.path()), ["a (2).png", "a.png"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "ajeno");
    }
}
