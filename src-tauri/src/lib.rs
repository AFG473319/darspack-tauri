pub mod commands;
pub mod core;
pub mod lan;

/// The configured library root when its feedback queue file is
/// already on disk. A missing queue (including a first run, where
/// the library folder may not exist yet) yields nothing, so the
/// startup replay below never creates a fresh library.
fn startup_pending_root() -> Option<std::path::PathBuf> {
    let config_dir = core::settings::platform_config_dir();
    let root = core::library::Library::configured(&config_dir)
        .root()
        .to_path_buf();
    root.join("feedback_pending.json")
        .is_file()
        .then_some(root)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let pending_root = startup_pending_root();
    tauri::Builder::default()
        .setup(move |_app| {
            if let Some(root) = pending_root.clone() {
                let _flush = tauri::async_runtime::spawn(async move {
                    let _ = core::feedback::flush_pending_feedback(&root, None).await;
                });
            }
            Ok(())
        })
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
