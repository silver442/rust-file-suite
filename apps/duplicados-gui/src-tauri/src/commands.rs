//! Comandos que invoca el frontend.
//!
//! Los grupos del último análisis viven aquí y la ventana se refiere a los
//! archivos por id: nunca envía la ruta de un archivo para mover ni para
//! previsualizar, así que solo se puede actuar sobre lo que el análisis
//! encontró. La única ruta que llega de la ventana es la carpeta donde crear la
//! cuarentena, y `common_fs` la valida (misma unidad, fuera del sistema).

use std::path::PathBuf;
use std::sync::Mutex;

use common_core::CancelToken;
use common_fs::is_unchanged;
use duplicados_core::{Group, GroupKind, KeepRule, groups};
use tauri::async_runtime::spawn_blocking;
use tauri::http::{Request, Response};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::media;
use crate::progress::{ChannelProgress, ProgressEvent};
use crate::session::{self, QuarantineChoice, RemovalSummary, ScanRequest, ScanSummary};

/// Estado compartido entre comandos. `Mutex` porque Tauri puede ejecutar
/// comandos en paralelo desde varios hilos.
#[derive(Default)]
pub struct AppState {
    /// Token de la operación en curso (analizar o mover); `None` si no hay.
    running: Mutex<Option<CancelToken>>,
    groups: Mutex<Vec<Group>>,
    /// Carpetas del último análisis, para proponer dónde crear la cuarentena.
    roots: Mutex<Vec<PathBuf>>,
    /// Carpetas de cuarentena de la última operación: lo único que se abre.
    quarantines: Mutex<Vec<PathBuf>>,
}

/// Reserva la app para una operación y la libera al salir de ámbito (`Drop`),
/// también si la operación falla.
struct Busy<'a>(&'a AppState);

impl<'a> Busy<'a> {
    fn acquire(state: &'a AppState, token: CancelToken) -> Result<Self, String> {
        let mut running = state.running.lock().map_err(|e| e.to_string())?;
        if running.is_some() {
            return Err("ya hay una operación en curso".into());
        }
        *running = Some(token);
        Ok(Self(state))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        if let Ok(mut running) = self.0.running.lock() {
            *running = None;
        }
    }
}

fn worker_failed(e: tauri::Error) -> String {
    format!("el hilo de trabajo falló: {e}")
}

/// Analiza las carpetas (una operación a la vez). El progreso llega por
/// `on_progress`; `cancel_scan` lo detiene de forma ordenada.
#[tauri::command]
pub async fn start_scan(
    state: State<'_, AppState>,
    request: ScanRequest,
    on_progress: Channel<ProgressEvent>,
) -> Result<ScanSummary, String> {
    let token = CancelToken::new();
    let _busy = Busy::acquire(&state, token.clone())?;
    let roots = request.roots.clone();
    let (groups, summary) = spawn_blocking(move || {
        session::run_scan(request, &mut ChannelProgress::new(on_progress), &token)
    })
    .await
    .map_err(worker_failed)?
    .map_err(|e| e.to_string())?;
    *state.groups.lock().map_err(|e| e.to_string())? = groups;
    *state.roots.lock().map_err(|e| e.to_string())? = roots;
    Ok(summary)
}

/// Pide cancelar el análisis en curso. `false` si no había ninguno.
#[tauri::command]
pub fn cancel_scan(state: State<'_, AppState>) -> bool {
    match state.running.lock() {
        Ok(running) => running.as_ref().map(CancelToken::cancel).is_some(),
        Err(_) => false,
    }
}

/// Olvida el último análisis: sus ids dejan de valer para todo.
#[tauri::command]
pub fn clear_results(state: State<'_, AppState>) -> Result<(), String> {
    let _busy = Busy::acquire(&state, CancelToken::new())?;
    state.groups.lock().map_err(|e| e.to_string())?.clear();
    state.roots.lock().map_err(|e| e.to_string())?.clear();
    state.quarantines.lock().map_err(|e| e.to_string())?.clear();
    Ok(())
}

/// Ids que sobran al aplicar `rule`; `only` limita el tipo de grupo.
#[tauri::command]
pub fn auto_select(
    state: State<'_, AppState>,
    rule: KeepRule,
    only: Option<GroupKind>,
) -> Result<Vec<u32>, String> {
    let groups = state.groups.lock().map_err(|e| e.to_string())?;
    Ok(groups::auto_select(&groups, rule, only).into_iter().collect())
}

/// Añade al scope del protocolo de assets (vacío al arrancar) las imágenes de
/// un grupo, una por una, y devuelve los ids que la ventana ya puede mostrar.
#[tauri::command]
pub fn authorize_previews(
    app: AppHandle,
    state: State<'_, AppState>,
    group: u32,
) -> Result<Vec<u32>, String> {
    let groups = state.groups.lock().map_err(|e| e.to_string())?;
    let scope = app.asset_protocol_scope();
    Ok(groups
        .iter()
        .filter(|g| g.id == group)
        .flat_map(|g| &g.files)
        .filter(|f| f.kind.is_image() && scope.allow_file(&f.path).is_ok())
        .map(|f| f.id)
        .collect())
}

/// Atiende el protocolo `duplicados-media`: un MP4 o MP3 del último análisis,
/// por id. El `Mutex` se suelta antes de leer del disco.
pub fn serve_media(app: &AppHandle, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let state = app.state::<AppState>();
    let file = media::parse_id(request.uri().path())
        .and_then(|id| media::find(&state.groups.lock().ok()?, id));
    media::respond(request, file)
}

/// Abre un MP4 o MP3 del último análisis con el programa predeterminado, para
/// cuando la ventana no puede reproducirlo.
#[tauri::command]
pub async fn open_media(app: AppHandle, state: State<'_, AppState>, id: u32) -> Result<(), String> {
    let file = media::find(&state.groups.lock().map_err(|e| e.to_string())?, id)
        .ok_or("ese archivo no es un video ni un audio del último análisis")?;
    spawn_blocking(move || {
        if !is_unchanged(&file.path, file.size, file.modified).unwrap_or(false) {
            return Err("el archivo cambió o ya no existe desde el análisis".to_string());
        }
        app.opener()
            .open_path(file.path.to_string_lossy(), None::<&str>)
            .map_err(|e| format!("no se pudo abrir: {e}"))
    })
    .await
    .map_err(worker_failed)?
}

/// Una cuarentena propuesta por cada unidad sin Papelera que haya en `ids`.
#[tauri::command]
pub async fn suggest_quarantines(
    state: State<'_, AppState>,
    ids: Vec<u32>,
) -> Result<Vec<QuarantineChoice>, String> {
    let groups = state.groups.lock().map_err(|e| e.to_string())?.clone();
    let roots = state.roots.lock().map_err(|e| e.to_string())?.clone();
    spawn_blocking(move || session::suggest_quarantines(&groups, &ids, &roots))
        .await
        .map_err(worker_failed)
}

/// Falla, con un mensaje para el usuario, si no se puede crear ahí la
/// cuarentena (nombre, unidad, carpeta protegida o permisos).
#[tauri::command]
pub async fn check_quarantine(
    state: State<'_, AppState>,
    choice: QuarantineChoice,
) -> Result<(), String> {
    let groups = state.groups.lock().map_err(|e| e.to_string())?.clone();
    spawn_blocking(move || session::check_choice(&groups, &choice)).await.map_err(worker_failed)?
}

/// Quita archivos del último análisis: a la Papelera o, si su unidad no tiene,
/// a la cuarentena elegida en `quarantines`. `confirmed_groups`: los grupos que el usuario
/// aceptó dejar sin ningún archivo.
#[tauri::command]
pub async fn remove_files(
    state: State<'_, AppState>,
    ids: Vec<u32>,
    confirmed_groups: Vec<u32>,
    quarantines: Vec<QuarantineChoice>,
) -> Result<RemovalSummary, String> {
    let _busy = Busy::acquire(&state, CancelToken::new())?;
    // Se trabaja sobre una copia: el `Mutex` no queda tomado mientras tanto.
    let mut groups = state.groups.lock().map_err(|e| e.to_string())?.clone();
    let (groups, result) = spawn_blocking(move || {
        let result = session::remove(&mut groups, &ids, &confirmed_groups, |paths| {
            session::dispose(paths, &quarantines)
        });
        (groups, result)
    })
    .await
    .map_err(worker_failed)?;
    *state.groups.lock().map_err(|e| e.to_string())? = groups;
    let summary = result?;
    *state.quarantines.lock().map_err(|e| e.to_string())? =
        summary.quarantines.iter().map(|q| q.folder.clone()).collect();
    Ok(summary)
}

/// Abre en el Explorador la cuarentena número `index` de la última operación.
/// No acepta rutas: la ventana no puede abrir nada más.
#[tauri::command]
pub fn open_quarantine(
    app: AppHandle,
    state: State<'_, AppState>,
    index: usize,
) -> Result<(), String> {
    let quarantines = state.quarantines.lock().map_err(|e| e.to_string())?;
    let folder = quarantines.get(index).ok_or("esa carpeta de cuarentena ya no está disponible")?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("no se pudo abrir {}: {e}", folder.display()))
}
