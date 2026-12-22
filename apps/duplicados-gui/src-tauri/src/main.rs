// En release no abre una consola junto a la ventana (subsistema "windows").
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod progress;
mod session;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::start_scan,
            commands::cancel_scan,
            commands::auto_select,
            commands::authorize_previews,
            commands::suggest_quarantines,
            commands::check_quarantine,
            commands::remove_files,
            commands::open_quarantine,
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar la ventana de Duplicados");
}
