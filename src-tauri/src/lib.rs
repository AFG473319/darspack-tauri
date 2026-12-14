pub mod commands;
pub mod core;
pub mod lan;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(lan::LanShared::default())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::mcp_setup_info,
            commands::open_library,
            commands::list_files,
            commands::open_file,
            commands::update_file_meta,
            commands::seed_sample_library,
            commands::list_trash,
            commands::import_files,
            commands::delete_files,
            commands::restore_trash,
            commands::purge_trash,
            commands::empty_trash,
            commands::export_package,
            commands::verify_package,
            commands::import_package,
            commands::export_backup,
            commands::restore_backup,
            commands::get_library_path,
            commands::set_library_path,
            commands::relocate_library,
            commands::lan_start,
            commands::lan_stop,
            commands::lan_status,
            commands::lan_set_auto_stop,
            commands::get_detect_from_content,
            commands::set_detect_from_content,
            commands::get_stats,
            commands::get_history,
            commands::submit_feedback,
            commands::get_feedback_draft,
            commands::save_feedback_draft,
            commands::clear_feedback_draft,
        ])
        .run(tauri::generate_context!())
        .expect("error while running DarsPack");
}
