pub mod commands;
pub mod core;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::open_library,
            commands::list_files,
            commands::update_file_meta,
            commands::seed_sample_library,
            commands::list_trash,
        ])
        .run(tauri::generate_context!())
        .expect("error while running DarsPack");
}
