// En release no abre una consola junto a la ventana (subsistema "windows").
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod media;
mod progress;
mod session;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState::default())
        .register_asynchronous_uri_scheme_protocol(media::SCHEME, |ctx, request, responder| {
            // Leer del disco en otro hilo: este es el de la ventana.
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(commands::serve_media(&app, &request));
            });
        })
        .invoke_handler(tauri::generate_handler![
            commands::start_scan,
            commands::cancel_scan,
            commands::clear_results,
            commands::auto_select,
            commands::authorize_previews,
            commands::suggest_quarantines,
            commands::check_quarantine,
            commands::remove_files,
            commands::open_quarantine,
            commands::open_media,
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar la ventana de Duplicados");
}
