// En release no abre una consola junto a la ventana (subsistema "windows").
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod progress;
mod recovery;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(commands::AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::get_volumes,
            commands::relaunch_as_admin,
            commands::check_destination,
            commands::list_ntfs_deleted,
            commands::start_recovery,
            commands::cancel_recovery,
            commands::open_output_folder,
        ])
        .run(tauri::generate_context!())
        .expect("no se pudo iniciar la ventana del Recuperador");
}
