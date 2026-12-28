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
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState::default())
        .register_asynchronous_uri_scheme_protocol(media::SCHEME, |ctx, request, responder| {
            commands::serve_media(ctx.app_handle(), request, responder);
        })
        .on_window_event(|window, event| {
            let state = window.state::<commands::AppState>();
            match event {
                // Las rutas se quedan aquí: la ventana solo pide «añade lo soltado».
                WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                    state.set_dropped(paths);
                    let _ = window.emit("files-dropped", ());
                }
                // Cerrar a medias cortaría el lote sin contar qué se guardó.
                WindowEvent::CloseRequested { api, .. } if state.is_busy() => {
                    api.prevent_close();
                    let _ = window.emit("close-blocked", ());
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::startup,
            commands::pick_files,
            commands::pick_folders,
            commands::add_dropped,
            commands::remove_item,
            commands::clear_items,
            commands::pick_output_folder,
            commands::item_metadata,
            commands::preview_item,
            commands::run_batch,
            commands::cancel_operation,
            commands::open_output,
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar la aplicación");
}
