//! Comandos que invoca el frontend.
//!
//! La carpeta abierta y el plan de la última vista previa viven aquí. La
//! ventana no envía rutas nunca: elige la carpeta con el diálogo del sistema o
//! soltándola (las dos cosas se atienden en Rust), se refiere a los archivos
//! por un id que solo vale en esta sesión y aplica un plan por su número.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use common_core::CancelToken;
use renombrador_core::{self as core, BatchReport, Date, ExecError, Folder, Plan, Recipe, Selection};
use serde::Serialize;
use tauri::async_runtime::spawn_blocking;
use tauri::http::Request;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State, UriSchemeResponder, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::media::{self, Target, Thumbnails};
use crate::progress::{ChannelProgress, ProgressEvent};
use crate::session::{
    self, BatchView, FolderView, MetaView, OpenFolder, Outcome, PlanView, Presets, PreviewOptions,
};

/// Estado compartido entre comandos, que Tauri ejecuta desde varios hilos.
#[derive(Default)]
pub struct AppState {
    /// Token de la operación en curso; `None` si no hay.
    running: Mutex<Option<CancelToken>>,
    /// `Arc`: las operaciones largas se llevan su copia y sueltan el `Mutex`.
    folder: Mutex<Option<Arc<Folder>>>,
    /// El plan de la última vista previa, con su número.
    plan: Mutex<Option<(u64, Arc<Plan>)>>,
    next_plan: AtomicU64,
    /// Lo último que se soltó en la ventana.
    dropped: Mutex<Vec<PathBuf>>,
    thumbnails: Thumbnails,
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

    fn folder(&self) -> Result<Arc<Folder>, String> {
        lock(&self.folder).clone().ok_or_else(|| "no hay ninguna carpeta abierta".into())
    }

    /// Cambia la carpeta abierta. Los ids y el plan anteriores dejan de valer.
    fn set_folder(&self, folder: Option<Arc<Folder>>) {
        *lock(&self.folder) = folder;
        *lock(&self.plan) = None;
        self.thumbnails.clear();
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

fn today() -> Result<Date, String> {
    Date::from_system(SystemTime::now()).ok_or_else(|| "no se conoce la fecha de hoy".into())
}

/// Carpeta de los diarios, que sobrevive a cerrar la aplicación.
fn journal_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app.path().app_local_data_dir();
    data.map(|dir| dir.join("historial")).map_err(|e| format!("no hay carpeta de datos: {e}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Startup {
    presets: Presets,
    history: Vec<BatchView>,
    /// Distinto en cada arranque: los ids se repiten y sin él la ventana
    /// podría reutilizar una vista previa de otra sesión.
    session: String,
}

#[tauri::command]
pub async fn startup(app: AppHandle, state: State<'_, AppState>) -> Result<Startup, String> {
    let dir = journal_dir(&app)?;
    // Si la ventana se recarga, el backend sigue con la carpeta anterior.
    let _busy = Busy::acquire(&state, CancelToken::new())?;
    state.set_folder(None);
    let history = spawn_blocking(move || session::history(&dir)).await.map_err(worker_failed)?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    Ok(Startup {
        presets: Presets::new(),
        history: history.map_err(|e| format!("no se pudo leer el historial: {e}"))?,
        session: now.as_millis().to_string(),
    })
}

/// Abre `path` y la deja como carpeta actual. Si falla, sigue la anterior.
async fn open(state: &AppState, path: PathBuf) -> Result<FolderView, String> {
    let _busy = Busy::acquire(state, CancelToken::new())?;
    let today = today()?;
    let (folder, view) = spawn_blocking(move || {
        let folder = Folder::scan(&path)?;
        let view = session::folder_view(&folder, today);
        Ok::<_, String>((folder, view))
    })
    .await
    .map_err(worker_failed)??;
    state.set_folder(Some(Arc::new(folder)));
    Ok(view)
}

/// Pregunta con el diálogo del sistema. `None` si se cancela.
#[tauri::command]
pub async fn pick_folder(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<FolderView>, String> {
    let dialog = window.dialog().file().set_parent(&window).set_title("Carpeta a renombrar");
    let picked = spawn_blocking(move || dialog.blocking_pick_folder()).await.map_err(worker_failed)?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|e| format!("no se puede usar esa carpeta: {e}"))?;
    open(&state, path).await.map(Some)
}

/// Abre lo que se acaba de soltar en la ventana, que tiene que ser una carpeta.
#[tauri::command]
pub async fn open_dropped(state: State<'_, AppState>) -> Result<FolderView, String> {
    let paths = std::mem::take(&mut *lock(&state.dropped));
    let path = dropped_folder(paths)?;
    open(&state, path).await
}

fn dropped_folder(mut paths: Vec<PathBuf>) -> Result<PathBuf, String> {
    match (paths.pop(), paths.is_empty()) {
        (Some(path), true) if path.is_dir() => Ok(path),
        (Some(_), true) => Err("Eso no es una carpeta. Suelta la carpeta que contiene los archivos.".into()),
        (Some(_), false) => Err("Suelta una sola carpeta: se trabaja con una cada vez.".into()),
        (None, _) => Err("No se recibió ninguna carpeta.".into()),
    }
}

/// Vuelve a leer la carpeta abierta; los archivos reciben ids nuevos.
#[tauri::command]
pub async fn reload_folder(state: State<'_, AppState>) -> Result<FolderView, String> {
    let path = state.folder()?.path().to_owned();
    open(&state, path).await
}

#[tauri::command]
pub fn close_folder(state: State<'_, AppState>) -> Result<(), String> {
    let _busy = Busy::acquire(&state, CancelToken::new())?;
    state.set_folder(None);
    Ok(())
}

/// Orientación y fecha de cada archivo. Abre las imágenes, así que la ventana
/// solo lo pide si la plantilla o el orden lo necesitan.
#[tauri::command]
pub async fn load_metadata(
    state: State<'_, AppState>,
    on_progress: Channel<ProgressEvent>,
) -> Result<Vec<MetaView>, String> {
    let folder = state.folder()?;
    spawn_blocking(move || session::metadata(&folder, &mut ChannelProgress::new(on_progress)))
        .await
        .map_err(worker_failed)
}

#[tauri::command]
pub async fn preview_names(
    state: State<'_, AppState>,
    selection: Vec<Selection>,
    recipe: Recipe,
    options: PreviewOptions,
) -> Result<PlanView, String> {
    let folder = state.folder()?;
    let today = today()?;
    let plan = {
        let folder = folder.clone();
        spawn_blocking(move || session::preview(&folder, &selection, &recipe, options, today))
            .await
            .map_err(worker_failed)??
    };
    let plan_id = state.next_plan.fetch_add(1, Ordering::Relaxed) + 1;
    let view = session::plan_view(plan_id, &plan);
    // La carpeta pudo cambiar mientras tanto: ese plan ya no serviría.
    let current = lock(&state.folder);
    if !current.as_ref().is_some_and(|f| Arc::ptr_eq(f, &folder)) {
        return Err("la carpeta cambió durante el cálculo".into());
    }
    *lock(&state.plan) = Some((plan_id, Arc::new(plan)));
    Ok(view)
}

/// Renombra según el plan `plan_id`, que tiene que ser el de la última vista
/// previa: no se puede aplicar nada que el usuario no haya visto.
#[tauri::command]
pub async fn apply_plan(
    app: AppHandle,
    state: State<'_, AppState>,
    plan_id: u64,
    on_progress: Channel<ProgressEvent>,
) -> Result<Outcome, String> {
    let token = CancelToken::new();
    let _busy = Busy::acquire(&state, token.clone())?;
    let plan = match &*lock(&state.plan) {
        Some((id, plan)) if *id == plan_id => plan.clone(),
        _ => return Err("la vista previa cambió; revísala y vuelve a aplicar".into()),
    };
    let dir = journal_dir(&app)?;
    run(&state, dir, move |dir| {
        core::execute(&plan, dir, &mut ChannelProgress::new(on_progress), &token)
    })
    .await
}

#[tauri::command]
pub async fn undo_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    batch_id: String,
    on_progress: Channel<ProgressEvent>,
) -> Result<Outcome, String> {
    let token = CancelToken::new();
    let _busy = Busy::acquire(&state, token.clone())?;
    run(&state, journal_dir(&app)?, move |dir| {
        core::undo_batch(dir, &batch_id, &mut ChannelProgress::new(on_progress), &token)
    })
    .await
}

/// Termina un lote que quedó a medias. `Busy` y la instancia única garantizan
/// que no lo está ejecutando nadie.
#[tauri::command]
pub async fn resume_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    batch_id: String,
    on_progress: Channel<ProgressEvent>,
) -> Result<Outcome, String> {
    let token = CancelToken::new();
    let _busy = Busy::acquire(&state, token.clone())?;
    run(&state, journal_dir(&app)?, move |dir| {
        core::resume_batch(dir, &batch_id, &mut ChannelProgress::new(on_progress), &token)
    })
    .await
}

/// Ejecuta `action` y vuelve a leer la carpeta abierta: pueden haber cambiado
/// sus nombres, y con ellos los ids.
async fn run(
    state: &AppState,
    dir: PathBuf,
    action: impl FnOnce(&Path) -> Result<BatchReport, ExecError> + Send + 'static,
) -> Result<Outcome, String> {
    let open = lock(&state.folder).clone();
    let (outcome, folder) = spawn_blocking(move || {
        let result = action(&dir);
        let (view, folder) = match open.map(|f| rescan(f.path())) {
            None => (OpenFolder::Unchanged, None),
            Some(Some((folder, view))) => (OpenFolder::Updated(Box::new(view)), Some(folder)),
            Some(None) => (OpenFolder::Closed, None),
        };
        let history = session::history(&dir).unwrap_or_default();
        (session::outcome(result, view, history), folder)
    })
    .await
    .map_err(worker_failed)?;
    state.set_folder(folder.map(Arc::new));
    Ok(outcome)
}

fn rescan(path: &Path) -> Option<(Folder, FolderView)> {
    let folder = Folder::scan(path).ok()?;
    let view = session::folder_view(&folder, today().ok()?);
    Some((folder, view))
}

/// Pide cancelar la operación en curso. `false` si no había ninguna.
#[tauri::command]
pub fn cancel_operation(state: State<'_, AppState>) -> bool {
    lock(&state.running).as_ref().map(CancelToken::cancel).is_some()
}

/// Nombre anterior y nuevo de los archivos de un lote del historial.
#[tauri::command]
pub async fn batch_detail(app: AppHandle, batch_id: String) -> Result<Vec<(String, String)>, String> {
    let dir = journal_dir(&app)?;
    spawn_blocking(move || core::batch_files(&dir, &batch_id))
        .await
        .map_err(worker_failed)?
        .map_err(|e| format!("no se pudo leer ese lote: {e}"))
}

/// Atiende el protocolo `renombrador-media`: un archivo de la carpeta abierta,
/// por id. Nunca en el hilo de la ventana, que es desde donde llega.
pub fn serve_media(app: &AppHandle, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = app.clone();
    let target = media::parse(request.uri().path());
    let folder = lock(&app.state::<AppState>().folder).clone();
    match (target, folder) {
        (Some(Target::Thumbnail(id)), Some(folder)) => {
            // Decodificar ocupa mucha memoria: lo limita el grupo de hilos.
            media::POOL.spawn_fifo(move || {
                responder.respond(app.state::<AppState>().thumbnails.respond(&folder, id));
            });
        }
        (Some(Target::Media(id)), Some(folder)) => {
            spawn_blocking(move || responder.respond(media::respond(&request, media::find(&folder, id))));
        }
        _ => responder.respond(media::respond(&request, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_se_acepta_una_carpeta_soltada() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let folder = dir.path().to_owned();
        assert_eq!(dropped_folder(vec![folder.clone()]), Ok(folder.clone()));
        for paths in [vec![], vec![file], vec![folder.clone(), folder]] {
            assert!(dropped_folder(paths.clone()).is_err(), "{paths:?}");
        }
    }

    #[test]
    fn una_sola_operacion_a_la_vez() {
        let state = AppState::default();
        let busy = Busy::acquire(&state, CancelToken::new()).unwrap();
        assert!(state.is_busy());
        assert!(Busy::acquire(&state, CancelToken::new()).is_err());
        drop(busy);
        assert!(!state.is_busy());
    }
}
