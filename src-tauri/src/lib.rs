pub mod browser_cache;
pub mod commands;
pub mod deep_clean;
pub mod fast_scanner;
pub mod models;
pub mod tree_sync;
pub mod treemap;
pub mod window_state;
pub mod windows_drives;

use browser_cache::*;
use commands::*;
use window_state::*;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .manage(WindowStateManager::new())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            restore_main_window_state(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            handle_window_event(window, event);
        })
        .invoke_handler(tauri::generate_handler![
            get_drives,
            start_scan,
            cancel_scan,
            get_node_children,
            get_treemap_data,
            get_extension_stats,
            get_files_by_filter,
            open_in_explorer,
            open_file,
            show_file_properties,
            paste_file,
            delete_to_trash,
            window_minimize,
            window_maximize,
            window_close,
            quick_clean_scan,
            quick_clean_purge,
            deep_clean_scan,
            deep_clean_purge,
            dev_clean_scan,
            dev_clean_purge,
            duplicate_scan,
            duplicate_purge,
            list_category_children,
            purge_specific_paths,
            space_saver_scan,
            space_saver_compress,
            pick_folder,
            browser_cache_scan,
            browser_cache_purge,
            browser_cache_compress,
            close_browser_gracefully,
            list_quick_clean_browser_cache_children,
            list_deep_clean_children,
            get_window_state_info,
            set_window_draggable,
            reveal_main_window,
            switch_active_drive,
            reconcile_scan_state,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Spydsk application");
}
