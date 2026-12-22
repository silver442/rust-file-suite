//! Comandos que invoca el frontend (`invoke("get_volumes")`...).
//!
//! Todo lo que toca disco corre en un hilo de trabajo
//! (`spawn_blocking`): el motor es síncrono y no debe bloquear el hilo de
//! Tauri que atiende la ventana. Los errores viajan como `String`, que es lo
//! que el frontend muestra.

use std::path::PathBuf;
use std::sync::Mutex;

use common_core::CancelToken;
use common_fs::VolumeInfo;
use serde::Serialize;
use tauri::async_runtime::spawn_blocking;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::progress::{ChannelProgress, ProgressEvent};
use crate::recovery::{self, NtfsListing, RecoveryRequest, RecoverySummary};

/// Estado compartido entre comandos. `Mutex` porque Tauri puede ejecutar
/// comandos en paralelo desde varios hilos.
#[derive(Default)]
pub struct AppState {
    /// Token del trabajo en curso; `None` si no hay ninguno.
    running: Mutex<Option<CancelToken>>,
    /// Carpeta de la última recuperación real: lo único que se deja abrir.
    last_output: Mutex<Option<PathBuf>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    pub volumes: Vec<VolumeInfo>,
    pub elevated: bool,
}

/// Convierte el error de un hilo de trabajo y el del propio trabajo en texto.
fn flatten<T>(
    joined: Result<std::io::Result<T>, tauri::Error>,
) -> Result<T, String> {
    match joined {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(e) => Err(format!("el hilo de trabajo falló: {e}")),
    }
}

/// Unidades montadas y si la app corre como Administrador.
#[tauri::command]
pub async fn get_volumes() -> Result<SystemInfo, String> {
    // Una unidad de red lenta puede tardar: también va a un hilo de trabajo.
    let volumes = flatten(spawn_blocking(common_fs::list_volumes).await)?;
    Ok(SystemInfo {
        volumes,
        elevated: common_fs::is_elevated(),
    })
}

/// Relanza la app elevada (UAC) y, si arrancó, cierra esta instancia.
///
/// Síncrono a propósito: Tauri ejecuta los comandos no `async` en el hilo
/// principal, que ya tiene COM inicializado (lo necesita `ShellExecuteW`).
#[tauri::command]
pub fn relaunch_as_admin(app: AppHandle) -> Result<(), String> {
    common_fs::relaunch_elevated().map_err(|e| format!("no se pudo elevar: {e}"))?;
    app.exit(0);
    Ok(())
}

/// Regla 2 sin abrir el origen: `Err` con el motivo si el destino está en la
/// misma unidad o disco físico que el origen.
#[tauri::command]
pub async fn check_destination(source: String, out_dir: PathBuf) -> Result<(), String> {
    flatten(spawn_blocking(move || recovery::check_destination(&source, &out_dir)).await)
}

/// Archivos borrados de la $MFT, sin escribir nada en disco.
#[tauri::command]
pub async fn list_ntfs_deleted(source: String) -> Result<NtfsListing, String> {
    flatten(spawn_blocking(move || recovery::list_ntfs(&source)).await)
}

/// Lanza una recuperación (una a la vez) y devuelve su resumen. El progreso
/// llega por `on_progress`; `cancel_recovery` la detiene de forma ordenada.
///
/// Las imágenes de `summary.previews` se añaden, una por una, al scope del
/// protocolo de assets (vacío al arrancar): la webview puede mostrar esas
/// miniaturas y ningún otro archivo del disco.
#[tauri::command]
pub async fn start_recovery(
    app: AppHandle,
    state: State<'_, AppState>,
    request: RecoveryRequest,
    on_progress: Channel<ProgressEvent>,
) -> Result<RecoverySummary, String> {
    let token = CancelToken::new();
    {
        let mut running = state.running.lock().map_err(|e| e.to_string())?;
        if running.is_some() {
            return Err("ya hay una recuperación en curso".into());
        }
        *running = Some(token.clone());
    }

    // `move` transfiere al hilo la petición, el canal y su clon del token:
    // el hilo es dueño de lo que usa, así que no hay préstamos entre hilos.
    let worker = token.clone();
    let joined = spawn_blocking(move || {
        let mut progress = ChannelProgress::new(on_progress);
        recovery::run(&request, &mut progress, worker.flag())
    })
    .await;

    if let Ok(mut running) = state.running.lock() {
        *running = None;
    }
    let mut summary = flatten(joined)?;
    if !summary.dry_run
        && let Ok(mut last) = state.last_output.lock()
    {
        *last = Some(summary.out_dir.clone());
    }
    // Si alguna no se puede autorizar, se quita de la galería en vez de
    // fallar la recuperación, que ya terminó.
    let scope = app.asset_protocol_scope();
    summary.previews.retain(|p| scope.allow_file(p).is_ok());
    Ok(summary)
}

/// Pide cancelar el trabajo en curso. `false` si no había ninguno.
#[tauri::command]
pub fn cancel_recovery(state: State<'_, AppState>) -> bool {
    match state.running.lock() {
        Ok(running) => running.as_ref().map(CancelToken::cancel).is_some(),
        Err(_) => false,
    }
}

/// Abre en el Explorador la carpeta de la última recuperación. No acepta
/// una ruta del frontend: así la webview no puede abrir rutas arbitrarias.
#[tauri::command]
pub fn open_output_folder(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let dir = state
        .last_output
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or("todavía no hay una carpeta de recuperación")?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("no se pudo abrir {}: {e}", dir.display()))
}
