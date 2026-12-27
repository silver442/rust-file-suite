// En release no abre una consola junto a la ventana (subsistema "windows").
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod commands;
mod media;
mod progress;
mod session;

use tauri::{DragDropEvent, Emitter, Manager, WindowEvent};

fn main() {
    tauri::Builder::default()
        // El primero: una segunda copia termina antes de iniciar nada más.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(commands::AppState::default())
        .register_asynchronous_uri_scheme_protocol(media::SCHEME, |ctx, request, responder| {
            commands::serve_media(ctx.app_handle(), request, responder);
        })
        .on_window_event(|window, event| {
            let state = window.state::<commands::AppState>();
            match event {
                // La ruta se queda aquí: la ventana solo pide «abre lo soltado».
                WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                    state.set_dropped(paths);
                    let _ = window.emit("folder-dropped", ());
                }
                // Cerrar a medias dejaría el lote interrumpido.
                WindowEvent::CloseRequested { api, .. } if state.is_busy() => {
                    api.prevent_close();
                    let _ = window.emit("close-blocked", ());
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::startup,
            commands::pick_folder,
            commands::open_dropped,
            commands::reload_folder,
            commands::close_folder,
            commands::load_metadata,
            commands::preview_names,
            commands::apply_plan,
            commands::undo_batch,
            commands::resume_batch,
            commands::cancel_operation,
            commands::batch_detail,
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar la ventana del Renombrador");
}
