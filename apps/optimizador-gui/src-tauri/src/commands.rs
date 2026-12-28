//! Comandos que invoca el frontend.
//!
//! La lista de archivos, la carpeta de salida elegida y las del último lote viven
//! aquí. La ventana no envía rutas nunca: los archivos se eligen con el diálogo
//! del sistema o soltándolos (las dos cosas se atienden en Rust) y después se
//! refiere a ellos por un id que solo vale en esta sesión.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use common_core::CancelToken;
use optimizador_core::{self as core, Entry, Intake, ItemId, Options};
use tauri::async_runtime::spawn_blocking;
use tauri::http::Request;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State, UriSchemeResponder, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, FilePath};
use tauri_plugin_opener::OpenerExt;

use crate::media::{self, Rendered, Target};
use crate::progress::{ChannelProgress, ProgressEvent};
use crate::session::{self, AddView, DestinationChoice, PreviewView, RunView};

/// Estado compartido entre comandos, que Tauri ejecuta desde varios hilos.
#[derive(Default)]
pub struct AppState {
    /// Token de la operación en curso; `None` si no hay.
    running: Mutex<Option<CancelToken>>,
    /// `Arc`: las operaciones largas se llevan su copia y sueltan el `Mutex`.
    intake: Mutex<Arc<Intake>>,
    /// Lo último que se soltó en la ventana.
    dropped: Mutex<Vec<PathBuf>>,
    /// Carpeta de salida elegida con el diálogo.
    output: Mutex<Option<PathBuf>>,
    /// Carpetas donde escribió el último lote: las únicas que se pueden abrir.
    folders: Mutex<Vec<PathBuf>>,
    preview: Mutex<Option<Rendered>>,
    next_preview: AtomicU64,
}

/// Un pánico en otro hilo no deja a medias nada de lo que guardan estos
/// `Mutex` (solo se sustituyen valores enteros), así que se siguen usando.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl AppState {
    pub fn set_dropped(&self, paths: &[PathBuf]) {
        *lock(&self.dropped) = paths.to_vec();
    }

    pub fn is_busy(&self) -> bool {
        lock(&self.running).is_some()
    }

    fn intake(&self) -> Arc<Intake> {
        lock(&self.intake).clone()
    }

    fn set_intake(&self, intake: Intake) {
        *lock(&self.intake) = Arc::new(intake);
        *lock(&self.preview) = None;
    }
}

/// Reserva la app para una operación y la libera al salir de ámbito (`Drop`),
/// también si la operación falla.
struct Busy<'a>(&'a AppState);

impl<'a> Busy<'a> {
    fn acquire(state: &'a AppState, token: CancelToken) -> Result<Self, String> {
        let mut running = lock(&state.running);
        if running.is_some() {
            return Err("ya hay una operación en curso".into());
        }
        *running = Some(token);
        Ok(Self(state))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        *lock(&self.0.running) = None;
    }
}

fn worker_failed(e: tauri::Error) -> String {
    format!("el hilo de trabajo falló: {e}")
}

/// Empieza con la lista vacía, también si la ventana se recarga. Devuelve un
/// texto distinto en cada arranque: los ids se repiten y sin él la ventana
/// podría reutilizar una imagen de otra sesión.
#[tauri::command]
pub fn startup(state: State<'_, AppState>) -> Result<String, String> {
    clear_items(state)?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    Ok(now.as_millis().to_string())
}

/// Añade e inspecciona `paths`. `None` si se canceló: la lista no cambia.
async fn add(
    state: &AppState,
    paths: Vec<PathBuf>,
    subfolders: bool,
    on_progress: Channel<ProgressEvent>,
) -> Result<Option<AddView>, String> {
    let token = CancelToken::new();
    let _busy = Busy::acquire(state, token.clone())?;
    let intake = state.intake();
    let added = spawn_blocking(move || {
        session::add(&intake, &paths, subfolders, &mut ChannelProgress::new(on_progress), &token)
    })
    .await
    .map_err(worker_failed)??;
    Ok(added.map(|(intake, view)| {
        state.set_intake(intake);
        view
    }))
}

fn into_paths(picked: Vec<FilePath>) -> Result<Vec<PathBuf>, String> {
    let paths = picked.into_iter().map(FilePath::into_path).collect::<Result<_, _>>();
    paths.map_err(|e| format!("no se puede usar lo que elegiste: {e}"))
}

/// Pregunta con el diálogo del sistema. `None` si se cancela.
#[tauri::command]
pub async fn pick_files(
    window: WebviewWindow,
    state: State<'_, AppState>,
    on_progress: Channel<ProgressEvent>,
) -> Result<Option<AddView>, String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Archivos que quieres revisar u optimizar")
        .add_filter("Imágenes y PDF", &["jpg", "jpeg", "png", "webp", "pdf"]);
    let picked = spawn_blocking(move || dialog.blocking_pick_files()).await.map_err(worker_failed)?;
    let Some(picked) = picked else { return Ok(None) };
    add(&state, into_paths(picked)?, false, on_progress).await
}

#[tauri::command]
pub async fn pick_folders(
    window: WebviewWindow,
    state: State<'_, AppState>,
    subfolders: bool,
    on_progress: Channel<ProgressEvent>,
) -> Result<Option<AddView>, String> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Carpetas con imágenes o PDF");
    let picked = spawn_blocking(move || dialog.blocking_pick_folders()).await.map_err(worker_failed)?;
    let Some(picked) = picked else { return Ok(None) };
    add(&state, into_paths(picked)?, subfolders, on_progress).await
}

/// Añade lo que se acaba de soltar en la ventana.
#[tauri::command]
pub async fn add_dropped(
    state: State<'_, AppState>,
    subfolders: bool,
    on_progress: Channel<ProgressEvent>,
) -> Result<Option<AddView>, String> {
    let paths = std::mem::take(&mut *lock(&state.dropped));
    add(&state, paths, subfolders, on_progress).await
}

/// Quita un archivo de la lista. En el disco no cambia nada.
#[tauri::command]
pub fn remove_item(state: State<'_, AppState>, id: ItemId) -> Result<(), String> {
    let _busy = Busy::acquire(&state, CancelToken::new())?;
    let mut intake = Intake::clone(&state.intake());
    intake.remove(&[id]);
    state.set_intake(intake);
    Ok(())
}

#[tauri::command]
pub fn clear_items(state: State<'_, AppState>) -> Result<(), String> {
    let _busy = Busy::acquire(&state, CancelToken::new())?;
    state.set_intake(Intake::new());
    lock(&state.folders).clear();
    Ok(())
}

/// Elige la carpeta de salida y la recuerda. Devuelve su ruta solo para
/// mostrarla; `None` si se cancela.
#[tauri::command]
pub async fn pick_output_folder(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let dialog = window.dialog().file().set_parent(&window).set_title("Carpeta de salida");
    let picked = spawn_blocking(move || dialog.blocking_pick_folder()).await.map_err(worker_failed)?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|e| format!("no se puede usar esa carpeta: {e}"))?;
    let folder = spawn_blocking(move || common_fs::check_work_folder(&path)).await.map_err(worker_failed)??;
    let shown = folder.display().to_string();
    *lock(&state.output) = Some(folder);
    Ok(Some(shown))
}

/// Todos los campos y bloques de metadatos de un archivo. Se piden al
/// seleccionarlo: con miles de archivos, enviarlos todos al añadir pesaría
/// demasiado.
#[tauri::command]
pub async fn item_metadata(state: State<'_, AppState>, id: ItemId) -> Result<Vec<Entry>, String> {
    // Al reemplazar, tener el original abierto podría impedir moverlo.
    if state.is_busy() {
        return Err("hay una operación en curso".into());
    }
    let item = state.intake().get(id).cloned().ok_or("el archivo ya no está en la lista")?;
    let entries = spawn_blocking(move || core::list_metadata(&item)).await.map_err(worker_failed)?;
    entries.map_err(|e| e.to_string())
}

/// Procesa un archivo en memoria. La imagen resultante se pide después por el
/// número de la vista previa.
#[tauri::command]
pub async fn preview_item(
    state: State<'_, AppState>,
    id: ItemId,
    options: Options,
) -> Result<PreviewView, String> {
    if state.is_busy() {
        return Err("hay una operación en curso".into());
    }
    let intake = state.intake();
    let preview = spawn_blocking(move || core::preview_item(&intake, id, &options))
        .await
        .map_err(worker_failed)??;
    let preview_id = state.next_preview.fetch_add(1, Ordering::Relaxed) + 1;
    let view = PreviewView::new(preview_id, &preview);
    // Si se quitó de la lista mientras tanto, no hace falta guardarla.
    if state.intake().get(id).is_some() {
        *lock(&state.preview) = Some(Rendered { id: preview_id, data: Arc::new(preview.data) });
    }
    Ok(view)
}

/// Optimiza los archivos `ids`. Los originales solo se tocan con el destino
/// «reemplazar», que los envía a la Papelera.
#[tauri::command]
pub async fn run_batch(
    state: State<'_, AppState>,
    ids: Vec<ItemId>,
    options: Options,
    destination: DestinationChoice,
    on_progress: Channel<ProgressEvent>,
) -> Result<RunView, String> {
    let token = CancelToken::new();
    let _busy = Busy::acquire(&state, token.clone())?;
    let destination = destination.resolve(lock(&state.output).clone())?;
    let intake = state.intake();
    let done = spawn_blocking(move || {
        session::run(&intake, &ids, &options, &destination, &mut ChannelProgress::new(on_progress), &token)
    })
    .await
    .map_err(worker_failed)??;
    if let Some(intake) = done.intake {
        state.set_intake(intake);
    }
    *lock(&state.folders) = done.folders;
    Ok(done.view)
}

/// Pide cancelar la operación en curso. `false` si no había ninguna.
#[tauri::command]
pub fn cancel_operation(state: State<'_, AppState>) -> bool {
    lock(&state.running).as_ref().map(CancelToken::cancel).is_some()
}

/// Abre en el Explorador una carpeta del último lote, por su posición.
#[tauri::command]
pub async fn open_output(app: AppHandle, state: State<'_, AppState>, index: usize) -> Result<(), String> {
    let folder = lock(&state.folders).get(index).cloned();
    let folder = folder.ok_or("esa carpeta ya no está disponible")?;
    if !folder.is_dir() {
        return Err(format!("ya no existe la carpeta {}", folder.display()));
    }
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("no se pudo abrir {}: {e}", folder.display()))
}

/// Atiende el protocolo `optimizador-media`. Nunca en el hilo de la ventana,
/// que es desde donde llega.
pub fn serve_media(app: &AppHandle, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = app.clone();
    spawn_blocking(move || {
        let state = app.state::<AppState>();
        let load = || match media::parse(request.uri().path())? {
            Target::Original(id) => media::original(state.intake().get(id)?),
            Target::Result(id) => {
                let rendered = lock(&state.preview).clone().filter(|r| r.id == id)?;
                Some(rendered.data.to_vec())
            }
        };
        responder.respond(media::respond(&request, load));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_sola_operacion_a_la_vez() {
        let state = AppState::default();
        let busy = Busy::acquire(&state, CancelToken::new()).unwrap();
        assert!(state.is_busy());
        assert!(Busy::acquire(&state, CancelToken::new()).is_err());
        drop(busy);
        assert!(!state.is_busy());
    }

    #[test]
    fn cambiar_la_lista_olvida_la_vista_previa() {
        let state = AppState::default();
        *lock(&state.preview) = Some(Rendered { id: 1, data: Arc::default() });
        state.set_intake(Intake::new());
        assert!(lock(&state.preview).is_none());
    }
}
