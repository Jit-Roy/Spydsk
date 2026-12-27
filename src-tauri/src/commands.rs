use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use rayon::prelude::*;
use tauri::{AppHandle, State};

#[cfg(windows)]
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindFirstFileExW, FindNextFileW, FindExInfoBasic,
    FindExSearchNameMatch, FIND_FIRST_EX_LARGE_FETCH,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
};

use crate::fast_scanner::{get_category_and_color, perform_scan, ScanState};
use crate::models::{CleanCategoryItem, DriveInfo, ExtensionStat, FileNode, FileNodeDto, QuickCleanResult, ScanSummary, TreemapRect};
use crate::treemap::generate_treemap;
use crate::windows_drives::list_drives;

pub type CategoryCache = Arc<RwLock<std::collections::HashMap<String, (Vec<u64>, Vec<u32>)>>>;

pub fn normalize_drive_key(path: &str) -> String {
    let trimmed = path
        .trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{}\\", trimmed)
    } else {
        trimmed
    }
}

#[derive(Clone)]
pub struct DriveScanCache {
    pub scan_state: Arc<RwLock<ScanState>>,
    pub summary: ScanSummary,
    pub category_tree_cache: CategoryCache,
}

pub struct AppState {
    pub drive_caches: Arc<RwLock<std::collections::HashMap<String, DriveScanCache>>>,
    pub active_drive: Arc<RwLock<String>>,
    pub deep_clean_cache: crate::deep_clean::DeepCleanCache,
    pub cancel_flag: Arc<AtomicBool>,
    pub is_scanning: Arc<AtomicBool>,
    pub sync_tracker: Arc<crate::tree_sync::SyncTracker>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            drive_caches: Arc::new(RwLock::new(std::collections::HashMap::new())),
            active_drive: Arc::new(RwLock::new("c:\\".to_string())),
            deep_clean_cache: Arc::new(RwLock::new(std::collections::HashMap::new())),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            is_scanning: Arc::new(AtomicBool::new(false)),
            sync_tracker: Arc::new(crate::tree_sync::SyncTracker::new()),
        }
    }

    pub fn active_cache(&self) -> Result<Option<DriveScanCache>, String> {
        let active_key = self
            .active_drive
            .read()
            .map(|k| k.clone())
            .map_err(|e| e.to_string())?;
        let caches = self.drive_caches.read().map_err(|e| e.to_string())?;
        Ok(caches.get(&active_key).cloned())
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

#[tauri::command]
pub fn get_drives() -> Vec<DriveInfo> {
    list_drives()
}

#[tauri::command]
pub fn switch_active_drive(
    state: State<'_, AppState>,
    drive: String,
) -> Result<Option<ScanSummary>, String> {
    let key = normalize_drive_key(&drive);
    if let Ok(mut active) = state.active_drive.write() {
        *active = key.clone();
    }
    let caches = state.drive_caches.read().map_err(|e| e.to_string())?;
    Ok(caches.get(&key).map(|c| c.summary.clone()))
}

#[tauri::command]
pub async fn start_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    options: Option<crate::fast_scanner::ScanOptions>,
) -> Result<ScanSummary, String> {
    if state.is_scanning.swap(true, Ordering::SeqCst) {
        return Err("A scan is already in progress".to_string());
    }

    state.cancel_flag.store(false, Ordering::SeqCst);
    let cancel_flag = Arc::clone(&state.cancel_flag);
    let is_scanning = Arc::clone(&state.is_scanning);
    let drive_caches = Arc::clone(&state.drive_caches);
    let active_drive = Arc::clone(&state.active_drive);
    let sync_tracker = Arc::clone(&state.sync_tracker);
    let scan_key = normalize_drive_key(&path);
    if !scan_key.is_empty() {
        if let Ok(mut active) = state.active_drive.write() {
            *active = scan_key.clone();
        }
    }

    let res = tauri::async_runtime::spawn_blocking(move || {
        let outcome = perform_scan(&app, path, cancel_flag, options);
        is_scanning.store(false, Ordering::SeqCst);

        match outcome {
            Ok(new_scan_state) => {
                let summary = ScanSummary {
                    root_id: new_scan_state.root_id,
                    total_files: new_scan_state.total_files,
                    total_dirs: new_scan_state.total_dirs,
                    total_bytes: new_scan_state.total_bytes,
                    elapsed_ms: new_scan_state.elapsed_ms,
                    root_path: new_scan_state.root_path.clone(),
                };

                let key = if scan_key.is_empty() {
                    normalize_drive_key(&summary.root_path)
                } else {
                    scan_key
                };

                let entry = DriveScanCache {
                    scan_state: Arc::new(RwLock::new(new_scan_state)),
                    summary: summary.clone(),
                    category_tree_cache: Arc::new(RwLock::new(std::collections::HashMap::new())),
                };

                if let Ok(mut caches) = drive_caches.write() {
                    caches.insert(key.clone(), entry);
                }
                // Only set active_drive if still unset (never clobber an explicit drive switch made while scanning)
                if let Ok(mut active) = active_drive.write() {
                    if active.is_empty() {
                        *active = key.clone();
                    }
                }

                // Clear stale queued deletions for this drive since scan is now fresh, then ensure watcher runs.
                if let Ok(mut pending) = sync_tracker.pending_deleted_paths.lock() {
                    pending.remove(&key);
                }
                crate::tree_sync::start_drive_watcher(key, summary.root_path.clone(), sync_tracker);

                Ok(summary)
            }
            Err(e) => Err(e),
        }
    })
    .await;

    match res {
        Ok(inner_res) => inner_res,
        Err(e) => {
            state.is_scanning.store(false, Ordering::SeqCst);
            Err(format!("Task execution failed: {}", e))
        }
    }
}

#[tauri::command]
pub fn cancel_scan(state: State<'_, AppState>) -> Result<(), String> {
    state.cancel_flag.store(true, Ordering::SeqCst);
    Ok(())
}

fn matches_category(extension: Option<&str>, cat_filter: &str) -> bool {
    let ext = extension.unwrap_or("");
    let (cat, _) = get_category_and_color(ext);
    let cat_lower = cat.to_lowercase();
    let filter_lower = cat_filter.to_lowercase();

    match filter_lower.as_str() {
        "all" => true,
        "image" | "images" => cat_lower == "image",
        "video" | "videos" => cat_lower == "video",
        "document" | "documents" => cat_lower == "document",
        "zip" | "archive" | "archives" => cat_lower == "archive",
        "other" | "others" => {
            cat_lower != "image"
                && cat_lower != "video"
                && cat_lower != "document"
                && cat_lower != "archive"
        }
        _ => cat_lower == filter_lower,
    }
}

pub fn compute_filtered_tree_stats(
    nodes: &[FileNode],
    category_filter: &str,
    min_size_bytes: u64,
) -> (Vec<u64>, Vec<u32>) {
    let n = nodes.len();
    let mut filtered_sizes = vec![0u64; n];
    let mut filtered_counts = vec![0u32; n];

    // 1. Direct match for leaf files (must be >= min_size_bytes AND match category)
    for i in 0..n {
        if !nodes[i].is_dir {
            if nodes[i].size >= min_size_bytes && matches_category(nodes[i].extension.as_deref(), category_filter) {
                filtered_sizes[i] = nodes[i].size;
                filtered_counts[i] = 1;
            }
        }
    }

    // 2. Direct files contribution to directories
    for i in 0..n {
        if nodes[i].is_dir {
            let mut d_size = 0u64;
            let mut d_count = 0u32;
            for &child_id in &nodes[i].children {
                if child_id < n && !nodes[child_id].is_dir {
                    d_size += filtered_sizes[child_id];
                    d_count += filtered_counts[child_id];
                }
            }
            filtered_sizes[i] = d_size;
            filtered_counts[i] = d_count;
        }
    }

    // 3. Rollup directories bottom-up in reverse order
    for d in (1..n).rev() {
        if nodes[d].is_dir {
            let d_size = filtered_sizes[d];
            let d_count = filtered_counts[d];
            if d_count > 0 {
                if let Some(parent_id) = nodes[d].parent_id {
                    if parent_id < n && nodes[parent_id].is_dir {
                        filtered_sizes[parent_id] += d_size;
                        filtered_counts[parent_id] += d_count;
                    }
                }
            }
        }
    }

    (filtered_sizes, filtered_counts)
}

#[tauri::command]
pub fn get_node_children(
    state: State<'_, AppState>,
    parent_id: Option<usize>,
    category: Option<String>,
    min_size_bytes: Option<u64>,
) -> Result<Vec<FileNodeDto>, String> {
    let Some(cache) = state.active_cache()? else {
        return Ok(Vec::new());
    };
    let guard = cache.scan_state.read().map_err(|e| e.to_string())?;
    if guard.nodes.is_empty() {
        return Ok(Vec::new());
    }

    let target_id = parent_id.unwrap_or(guard.root_id);
    if target_id >= guard.nodes.len() {
        return Err("Node index out of bounds".to_string());
    }

    let parent_node = &guard.nodes[target_id];
    let min_size = min_size_bytes.unwrap_or(0);
    let cat_param = category.as_deref().unwrap_or("all");
    let is_cat_filtered = !cat_param.eq_ignore_ascii_case("all") && !cat_param.is_empty();
    let is_filtered = is_cat_filtered || min_size > 0;

    if !is_filtered {
        let parent_size = parent_node.size.max(1);
        let mut dtos = Vec::with_capacity(parent_node.children.len());
        for &child_id in &parent_node.children {
            if child_id < guard.nodes.len() {
                let child = &guard.nodes[child_id];
                let percentage = (child.size as f64 / parent_size as f64) * 100.0;
                dtos.push(FileNodeDto {
                    id: child.id,
                    parent_id: child.parent_id,
                    name: child.name.clone(),
                    path: child.path.clone(),
                    size: child.size,
                    is_dir: child.is_dir,
                    file_count: child.file_count,
                    dir_count: child.dir_count,
                    has_children: child.is_dir && !child.children.is_empty(),
                    extension: child.extension.clone(),
                    percentage_of_parent: percentage,
                    modified: child.modified,
                });
            }
        }
        return Ok(dtos);
    }

    // Filtered tree by category or file size
    let cat_key = format!("{}:{}", cat_param.to_lowercase(), min_size);

    let (filtered_sizes, filtered_counts) = {
        let read_cache = cache.category_tree_cache.read().map_err(|e| e.to_string())?;
        if let Some(cached) = read_cache.get(&cat_key) {
            cached.clone()
        } else {
            drop(read_cache);
            let computed = compute_filtered_tree_stats(&guard.nodes, cat_param, min_size);
            if let Ok(mut write_cache) = cache.category_tree_cache.write() {
                write_cache.insert(cat_key, computed.clone());
            }
            computed
        }
    };

    let parent_size = filtered_sizes[target_id].max(1);
    let mut dtos = Vec::new();

    for &child_id in &parent_node.children {
        if child_id < guard.nodes.len() {
            let child = &guard.nodes[child_id];
            if child.is_dir {
                // Only include directories that have matching files in their subtree!
                let count = filtered_counts[child_id];
                if count > 0 {
                    let size = filtered_sizes[child_id];
                    let percentage = (size as f64 / parent_size as f64) * 100.0;
                    dtos.push(FileNodeDto {
                        id: child.id,
                        parent_id: child.parent_id,
                        name: child.name.clone(),
                        path: child.path.clone(),
                        size,
                        is_dir: true,
                        file_count: count,
                        dir_count: child.dir_count,
                        has_children: count > 0,
                        extension: None,
                        percentage_of_parent: percentage,
                        modified: child.modified,
                    });
                }
            } else {
                // Direct file: only include if size >= min_size and matches category
                if child.size >= min_size && filtered_counts[child_id] > 0 {
                    let percentage = (child.size as f64 / parent_size as f64) * 100.0;
                    dtos.push(FileNodeDto {
                        id: child.id,
                        parent_id: child.parent_id,
                        name: child.name.clone(),
                        path: child.path.clone(),
                        size: child.size,
                        is_dir: false,
                        file_count: 0,
                        dir_count: 0,
                        has_children: false,
                        extension: child.extension.clone(),
                        percentage_of_parent: percentage,
                        modified: child.modified,
                    });
                }
            }
        }
    }

    dtos.sort_unstable_by_key(|a| std::cmp::Reverse(a.size));
    Ok(dtos)
}

#[tauri::command]
pub fn get_treemap_data(
    state: State<'_, AppState>,
    root_id: Option<usize>,
    width: f64,
    height: f64,
    max_depth: usize,
) -> Result<Vec<TreemapRect>, String> {
    let Some(cache) = state.active_cache()? else {
        return Ok(Vec::new());
    };
    let guard = cache.scan_state.read().map_err(|e| e.to_string())?;
    if guard.nodes.is_empty() {
        return Ok(Vec::new());
    }

    let target_id = root_id.unwrap_or(guard.root_id);
    let rects = generate_treemap(&guard.nodes, target_id, width, height, max_depth.max(1));
    Ok(rects)
}

#[tauri::command]
pub fn get_extension_stats(state: State<'_, AppState>) -> Result<Vec<ExtensionStat>, String> {
    let Some(cache) = state.active_cache()? else {
        return Ok(Vec::new());
    };
    let guard = cache.scan_state.read().map_err(|e| e.to_string())?;
    Ok(guard.extension_stats.clone())
}

pub fn filter_nodes_for_view(
    nodes: &[FileNode],
    root_id: usize,
    total_bytes: u64,
    extension: Option<String>,
    category: Option<String>,
    min_size_bytes: Option<u64>,
    search: Option<String>,
    include_dirs: Option<bool>,
    limit: Option<usize>,
) -> Vec<FileNodeDto> {
    if nodes.is_empty() {
        return Vec::new();
    }

    let ext_target = extension
        .as_deref()
        .map(|e| e.trim_start_matches('.').to_lowercase())
        .filter(|e| !e.is_empty() && e != "all");
    let cat_target = category
        .as_deref()
        .map(|c| c.to_lowercase())
        .filter(|c| !c.is_empty() && c != "all");
    let min_size = min_size_bytes.unwrap_or(0);
    let search_query = search
        .as_deref()
        .map(|s| s.trim().replace('/', "\\").to_lowercase())
        .filter(|s| !s.is_empty());
    let match_full_path = search_query
        .as_deref()
        .map(|s| s.contains('\\'))
        .unwrap_or(false);
    let allow_dirs = include_dirs.unwrap_or(false);

    let need_filtered_tree = allow_dirs && ext_target.is_none() && (cat_target.is_some() || min_size > 0);
    let filtered_stats = if need_filtered_tree {
        Some(compute_filtered_tree_stats(
            nodes,
            cat_target.as_deref().unwrap_or("all"),
            min_size,
        ))
    } else {
        None
    };

    let mut matches: Vec<(usize, u64, u32)> = Vec::new();

    for node in nodes {
        if node.id == root_id || node.path.is_empty() {
            continue;
        }
        if node.is_dir {
            if !allow_dirs || ext_target.is_some() {
                continue;
            }
        }

        if let Some(ref q) = search_query {
            let haystack = if match_full_path {
                node.path.to_lowercase()
            } else {
                node.name.to_lowercase()
            };
            if !haystack.contains(q.as_str()) {
                continue;
            }
        }

        let (eff_size, eff_count) = if let Some((ref f_sizes, ref f_counts)) = filtered_stats {
            if node.is_dir {
                let cnt = f_counts.get(node.id).copied().unwrap_or(0);
                if cnt == 0 {
                    continue;
                }
                (f_sizes.get(node.id).copied().unwrap_or(0), cnt)
            } else {
                let cnt = f_counts.get(node.id).copied().unwrap_or(0);
                if cnt == 0 || node.size < min_size {
                    continue;
                }
                (node.size, 0)
            }
        } else {
            if !node.is_dir {
                if min_size > 0 && node.size < min_size {
                    continue;
                }
                if let Some(ref ext) = ext_target {
                    let node_ext = node.extension.as_deref().unwrap_or("").to_lowercase();
                    if &node_ext != ext {
                        continue;
                    }
                }
                if let Some(ref cat) = cat_target {
                    if !matches_category(node.extension.as_deref(), cat) {
                        continue;
                    }
                }
                (node.size, 0)
            } else {
                (node.size, node.file_count)
            }
        };

        matches.push((node.id, eff_size, eff_count));
    }

    // Sort by effective size descending (largest items first)
    matches.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));

    let max_count = limit.unwrap_or(2000).min(matches.len());
    let total_scanned_size = total_bytes.max(1) as f64;

    matches[..max_count]
        .iter()
        .map(|&(id, eff_size, eff_count)| {
            let node = &nodes[id];
            let pct = (eff_size as f64 / total_scanned_size) * 100.0;
            FileNodeDto {
                id: node.id,
                parent_id: node.parent_id,
                name: node.name.clone(),
                path: node.path.clone(),
                size: eff_size,
                is_dir: node.is_dir,
                file_count: eff_count,
                dir_count: node.dir_count,
                has_children: node.is_dir && !node.children.is_empty(),
                extension: node.extension.clone(),
                percentage_of_parent: pct,
                modified: node.modified,
            }
        })
        .collect()
}

#[tauri::command]
pub fn get_files_by_filter(
    state: State<'_, AppState>,
    extension: Option<String>,
    category: Option<String>,
    min_size_bytes: Option<u64>,
    search: Option<String>,
    include_dirs: Option<bool>,
    limit: Option<usize>,
) -> Result<Vec<FileNodeDto>, String> {
    let Some(cache) = state.active_cache()? else {
        return Ok(Vec::new());
    };
    let guard = cache.scan_state.read().map_err(|e| e.to_string())?;
    Ok(filter_nodes_for_view(
        &guard.nodes,
        guard.root_id,
        guard.total_bytes,
        extension,
        category,
        min_size_bytes,
        search,
        include_dirs,
        limit,
    ))
}

#[tauri::command]
pub fn open_in_explorer(state: State<'_, AppState>, path: String) -> Result<(), String> {
    state.sync_tracker.record_path(&path);
    #[cfg(windows)]
    {
        use std::process::Command;
        // If file, select it in explorer (/select,path)
        let p = std::path::Path::new(&path);
        if p.is_file() {
            Command::new("explorer")
                .args(["/select,", &path])
                .spawn()
                .map_err(|e| e.to_string())?;
        } else {
            Command::new("explorer")
                .arg(&path)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

fn remove_reparse_link(path: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                let _ = std::fs::remove_dir(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if std::fs::remove_file(path).is_err() {
            let _ = std::fs::remove_dir(path);
        }
    }
}

fn is_reparse_or_symlink(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    }
    #[cfg(not(windows))]
    false
}

fn move_path_to_trash(path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FO_DELETE, SHFILEOPSTRUCTW,
        };

        let replaced = path.trim().replace('/', "\\");
        let trimmed = replaced.trim_end_matches('\\');
        if trimmed.is_empty() || (trimmed.len() == 2 && trimmed.ends_with(':')) {
            return Err("Refusing to delete a drive root or empty path".to_string());
        }
        let normalized = trimmed.to_string();
        let _com = crate::deep_clean::ComApartmentGuard::init();
        let mut wide_path: Vec<u16> = std::ffi::OsStr::new(&normalized).encode_wide().collect();
        // SHFileOperation requires double null termination
        wide_path.push(0);
        wide_path.push(0);

        let mut file_op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: wide_path.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };

        let result = unsafe { SHFileOperationW(&mut file_op) };
        if result == 0 && file_op.fAnyOperationsAborted == 0 {
            Ok(())
        } else {
            Err(format!("Failed to recycle file: error code {}", result))
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub fn delete_to_trash(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<(), String> {
    move_path_to_trash(&path)?;
    crate::tree_sync::apply_prune_and_emit(&app, &state, &[path]);
    Ok(())
}

#[tauri::command]
pub fn open_file(state: State<'_, AppState>, path: String) -> Result<(), String> {
    state.sync_tracker.record_path(&path);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut core::ffi::c_void,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }

        if !std::path::Path::new(&path).exists() {
            return Err(format!("Path does not exist: {}", path));
        }

        let wide_op: Vec<u16> = std::ffi::OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let wide_path: Vec<u16> = std::ffi::OsStr::new(&path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // Launch directly through Windows Shell so files open in their default app
        // without spawning an intermediate cmd.exe / Windows Terminal window.
        let res = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                wide_op.as_ptr(),
                wide_path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            )
        };
        if res <= 32 {
            return Err(format!("Failed to open path (ShellExecuteW code {})", res));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

#[tauri::command]
pub fn show_file_properties(window: tauri::Window, path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW};

        if !std::path::Path::new(&path).exists() {
            return Err(format!("Path does not exist: {}", path));
        }

        let hwnd_ptr: usize = window.hwnd().map(|h| h.0 as usize).unwrap_or(0);
        let path_clone = path.clone();

        let (tx, rx) = std::sync::mpsc::channel();
        window
            .run_on_main_thread(move || {
                let wide_verb: Vec<u16> = std::ffi::OsStr::new("properties")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let wide_path: Vec<u16> = std::ffi::OsStr::new(&path_clone)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();

                let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
                info.fMask = SEE_MASK_INVOKEIDLIST;
                info.hwnd = hwnd_ptr as _;
                info.lpVerb = wide_verb.as_ptr();
                info.lpFile = wide_path.as_ptr();
                info.nShow = 1; // SW_SHOWNORMAL

                let ok = unsafe { ShellExecuteExW(&mut info) };
                let _ = tx.send(ok != 0);
            })
            .map_err(|e| e.to_string())?;

        let ok = rx.recv().map_err(|e| e.to_string())?;
        if ok {
            Ok(())
        } else {
            Err("Failed to open Windows Properties dialog".to_string())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, path);
        Ok(())
    }
}

fn dir_contains_symlinks(src: &std::path::Path) -> Result<bool, String> {
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        if is_reparse_or_symlink(&p) {
            return Ok(true);
        }
        if let Ok(ft) = entry.file_type() {
            if ft.is_dir() && dir_contains_symlinks(&p)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    if is_reparse_or_symlink(src) {
        return Err("Copying symlink or junction folders is not supported".to_string());
    }
    if !dst.exists() {
        std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    }
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let entry_path = entry.path();
        if is_reparse_or_symlink(&entry_path) {
            continue;
        }
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry_path, &target)?;
        } else if file_type.is_file() {
            std::fs::copy(&entry_path, &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn resolve_unique_copy_path(
    target_dir: &std::path::Path,
    filename: &std::ffi::OsStr,
    is_dir: bool,
) -> std::path::PathBuf {
    let initial = target_dir.join(filename);
    if !initial.exists() {
        return initial;
    }

    let name_path = std::path::Path::new(filename);
    let (stem, ext) = if is_dir {
        (filename.to_string_lossy().to_string(), None)
    } else {
        (
            name_path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| filename.to_string_lossy().to_string()),
            name_path
                .extension()
                .map(|e| e.to_string_lossy().to_string()),
        )
    };

    for idx in 1..10_000 {
        let candidate_name = match (&ext, idx) {
            (Some(e), 1) => format!("{} - Copy.{}", stem, e),
            (Some(e), n) => format!("{} - Copy ({}).{}", stem, n, e),
            (None, 1) => format!("{} - Copy", stem),
            (None, n) => format!("{} - Copy ({})", stem, n),
        };
        let candidate = target_dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }

    target_dir.join(filename)
}

fn clear_readonly_recursive(path: &std::path::Path) {
    if is_reparse_or_symlink(path) {
        return;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    clear_readonly_recursive(&entry.path());
                }
            }
        }
    }
}

#[tauri::command]
pub fn paste_file(
    app: AppHandle,
    state: State<'_, AppState>,
    source: String,
    destination_folder: String,
    is_cut: bool,
) -> Result<(), String> {
    let src = std::path::Path::new(&source);
    let dest_dir = std::path::Path::new(&destination_folder);
    if !src.exists() {
        return Err("Source file or folder does not exist".to_string());
    }
    let target_dir = if dest_dir.is_dir() {
        dest_dir.to_path_buf()
    } else {
        dest_dir.parent().unwrap_or(dest_dir).to_path_buf()
    };

    if src.is_dir() {
        if let (Ok(canon_src), Ok(canon_dest)) = (src.canonicalize(), target_dir.canonicalize()) {
            if canon_dest.starts_with(&canon_src) {
                return Err("Cannot copy or move a folder into itself".to_string());
            }
        }
    }

    let filename = src.file_name().ok_or("Invalid filename")?;
    let is_dir = src.is_dir();

    if is_cut {
        let target_path = target_dir.join(filename);
        if crate::tree_sync::normalize_node_path(&source)
            == crate::tree_sync::normalize_node_path(&target_path.to_string_lossy())
        {
            return Ok(());
        }
        if target_path.exists() {
            return Err("An item with the same name already exists in the destination folder.".to_string());
        }
        if std::fs::rename(src, &target_path).is_err() {
            // Cross-drive fallback: refuse if folder contains symlinks/junctions so links are never lost
            if is_dir {
                if is_reparse_or_symlink(src) || dir_contains_symlinks(src)? {
                    return Err("Cannot move folders containing symlinks or junctions across drives".to_string());
                }
                copy_dir_recursive(src, &target_path)?;
                clear_readonly_recursive(src);
                if let Err(e) = std::fs::remove_dir_all(src) {
                    clear_readonly_recursive(&target_path);
                    let _ = std::fs::remove_dir_all(&target_path);
                    return Err(format!("Failed to remove source folder after move: {}", e));
                }
            } else {
                std::fs::copy(src, &target_path).map_err(|e| e.to_string())?;
                clear_readonly_recursive(src);
                if let Err(e) = std::fs::remove_file(src) {
                    clear_readonly_recursive(&target_path);
                    let _ = std::fs::remove_file(&target_path);
                    return Err(format!("Failed to remove source file after move: {}", e));
                }
            }
        }
        let target_str = target_path.to_string_lossy().to_string();
        crate::tree_sync::apply_tree_changes_and_emit(&app, &state, &[source], &[target_str]);
    } else {
        let target_path = resolve_unique_copy_path(&target_dir, filename, is_dir);
        if is_dir {
            copy_dir_recursive(src, &target_path)?;
        } else {
            std::fs::copy(src, &target_path).map_err(|e| e.to_string())?;
        }
        let target_str = target_path.to_string_lossy().to_string();
        crate::tree_sync::apply_tree_changes_and_emit(&app, &state, &[], &[target_str]);
    }
    Ok(())
}

#[tauri::command]
pub async fn reconcile_scan_state(app: AppHandle) -> Result<bool, String> {
    let res = tauri::async_runtime::spawn_blocking(move || {
        crate::tree_sync::reconcile_all_scanned_drives(&app)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(res)
}

#[tauri::command]
pub fn window_minimize(window: tauri::Window) {
    let _ = window.minimize();
}

#[tauri::command]
pub fn window_maximize(window: tauri::Window) {
    let win = window.clone();
    let _ = window.run_on_main_thread(move || {
        let is_max = crate::window_state::is_window_maximized(&win)
            .unwrap_or_else(|| win.is_maximized().unwrap_or(false));
        if is_max {
            let _ = win.unmaximize();
        } else {
            let _ = win.maximize();
        }
        crate::window_state::capture_and_persist_window(&win, true);
    });
}

#[tauri::command]
pub fn window_close(window: tauri::Window) {
    crate::window_state::capture_and_persist_window(&window, true);
    let _ = window.close();
}

#[cfg(windows)]
fn fast_win32_scan_dir(dir_path: &str, max_depth: usize, current_depth: usize) -> (u64, usize) {
    if current_depth > max_depth {
        return (0, 0);
    }

    let mut search_pattern = String::with_capacity(dir_path.len() + 3);
    search_pattern.push_str(dir_path);
    if !dir_path.ends_with('\\') && !dir_path.ends_with('/') {
        search_pattern.push('\\');
    }
    search_pattern.push('*');

    let mut wide: Vec<u16> = search_pattern.encode_utf16().collect();
    wide.push(0);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };

    let handle = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut find_data as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        return (0, 0);
    }

    let mut total_size = 0u64;
    let mut total_files = 0usize;
    let mut subdirs = Vec::new();

    loop {
        let name_len = find_data.cFileName.iter().position(|&c| c == 0).unwrap_or(find_data.cFileName.len());
        let is_dot = name_len == 1 && find_data.cFileName[0] == b'.' as u16;
        let is_dotdot = name_len == 2 && find_data.cFileName[0] == b'.' as u16 && find_data.cFileName[1] == b'.' as u16;

        if !is_dot && !is_dotdot && name_len > 0 {
            let attrs = find_data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

            if is_dir {
                if !is_reparse && current_depth < max_depth {
                    if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                        let mut sub_path = String::with_capacity(dir_path.len() + 1 + name.len());
                        sub_path.push_str(dir_path);
                        if !dir_path.ends_with('\\') && !dir_path.ends_with('/') {
                            sub_path.push('\\');
                        }
                        sub_path.push_str(&name);
                        subdirs.push(sub_path);
                    }
                }
            } else if !is_reparse {
                let size = ((find_data.nFileSizeHigh as u64) << 32) | (find_data.nFileSizeLow as u64);
                total_size += size;
                total_files += 1;
            }
        }

        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }

    for sub in subdirs {
        let (s, f) = fast_win32_scan_dir(&sub, max_depth, current_depth + 1);
        total_size += s;
        total_files += f;
    }

    (total_size, total_files)
}

#[cfg(not(windows))]
fn fast_win32_scan_dir(dir_path: &str, max_depth: usize, current_depth: usize) -> (u64, usize) {
    if current_depth > max_depth {
        return (0, 0);
    }
    let p = std::path::Path::new(dir_path);
    if !p.exists() {
        return (0, 0);
    }
    let mut total_size = 0u64;
    let mut total_files = 0usize;
    if let Ok(entries) = std::fs::read_dir(p) {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    total_size += meta.len();
                    total_files += 1;
                } else if meta.is_dir() {
                    let (s, f) = fast_win32_scan_dir(&entry.path().to_string_lossy(), max_depth, current_depth + 1);
                    total_size += s;
                    total_files += f;
                }
            }
        }
    }
    (total_size, total_files)
}

fn purge_dir_contents_filtered(
    path: &std::path::Path,
    excluded_lower: &std::collections::HashSet<String>,
    protected_lower: &[String],
) -> (u64, usize) {
    if !path.exists() || is_reparse_or_symlink(path) {
        return (0, 0);
    }
    let path_str = path.to_string_lossy().to_string();
    let path_norm = crate::deep_clean::normalize_path_lower(&path_str);
    if excluded_lower.contains(&path_norm)
        || crate::deep_clean::path_matches_protected(&path_str, protected_lower)
    {
        return (0, 0);
    }

    let mut freed_bytes = 0u64;
    let mut removed_files = 0usize;

    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            let p_str = p.to_string_lossy().to_string();
            let p_norm = crate::deep_clean::normalize_path_lower(&p_str);
            if excluded_lower.contains(&p_norm)
                || crate::deep_clean::path_matches_protected(&p_str, protected_lower)
            {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if is_reparse_or_symlink(&p) {
                // Remove only the link/junction entry itself, never traverse its target
                remove_reparse_link(&p);
                continue;
            }
            if meta.is_file() {
                let len = meta.len();
                if std::fs::remove_file(&p).is_ok() {
                    freed_bytes += len;
                    removed_files += 1;
                }
            } else if meta.is_dir() {
                let (sub_freed, sub_count) =
                    purge_dir_contents_filtered(&p, excluded_lower, protected_lower);
                freed_bytes += sub_freed;
                removed_files += sub_count;
                let _ = std::fs::remove_dir(&p);
            }
        }
    }
    (freed_bytes, removed_files)
}

struct CategorySpec {
    id: String,
    name: String,
    description: String,
    paths: Vec<std::path::PathBuf>,
    max_depth: usize,
    is_selected: bool,
    is_safe: bool,
}

impl CategorySpec {
    fn new(
        id: &str,
        name: impl Into<String>,
        description: impl Into<String>,
        paths: Vec<std::path::PathBuf>,
        max_depth: usize,
        is_selected: bool,
        is_safe: bool,
    ) -> Self {
        Self {
            id: id.to_string(),
            name: name.into(),
            description: description.into(),
            paths,
            max_depth,
            is_selected,
            is_safe,
        }
    }
}

#[tauri::command]
pub async fn quick_clean_scan(
    drive: String,
    protected_paths: Option<Vec<String>>,
) -> Result<QuickCleanResult, String> {
    let prot = crate::deep_clean::normalize_protected_rules(protected_paths);
    tauri::async_runtime::spawn_blocking(move || quick_clean_scan_blocking(&drive, &prot))
        .await
        .map_err(|e| format!("Quick clean scan failed: {}", e))?
}

fn quick_clean_scan_blocking(
    drive: &str,
    protected_lower: &[String],
) -> Result<QuickCleanResult, String> {
    let start_time = std::time::Instant::now();
    let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();

    let local_appdata = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Users\\Default\\AppData\\Local".to_string());
    let program_data = std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());

    let specs: Vec<CategorySpec> = if drive_letter == 'C' {
        vec![
            CategorySpec::new(
                "user_temp",
                "User Temporary Files",
                "Temporary application caches, installer scraps and session files",
                vec![std::path::PathBuf::from(&local_appdata).join("Temp")],
                4,
                true,
                true,
            ),
            CategorySpec::new(
                "system_temp",
                "Windows System Temp",
                "Temporary files created by Windows system services",
                vec![std::path::PathBuf::from(&windir).join("Temp")],
                4,
                true,
                true,
            ),
            CategorySpec::new(
                "update_cache",
                "Windows Update Cache",
                "Downloaded patch packages already installed on your system",
                vec![std::path::PathBuf::from(&windir).join("SoftwareDistribution").join("Download")],
                4,
                true,
                true,
            ),
            CategorySpec::new(
                "crash_dumps",
                "Crash Dumps & Error Logs",
                "Memory dumps generated when programs crash",
                vec![
                    std::path::PathBuf::from(&local_appdata).join("CrashDumps"),
                    std::path::PathBuf::from(&windir).join("Minidump"),
                ],
                3,
                true,
                true,
            ),
            CategorySpec::new(
                "wer_reports",
                "Windows Error Reporting",
                "Archived telemetry reports generated during system faults",
                vec![
                    std::path::PathBuf::from(&program_data).join("Microsoft").join("Windows").join("WER").join("ReportArchive"),
                    std::path::PathBuf::from(&program_data).join("Microsoft").join("Windows").join("WER").join("ReportQueue"),
                ],
                3,
                true,
                true,
            ),
            CategorySpec::new(
                "system_logs",
                "System Log Files",
                "Historical service and diagnostic log files",
                vec![
                    std::path::PathBuf::from(&windir).join("System32").join("LogFiles"),
                    std::path::PathBuf::from(&windir).join("Logs"),
                ],
                3,
                true,
                true,
            ),
            CategorySpec::new(
                "browser_cache",
                "Web Browser Caches",
                "Multi-profile web caches, V8 code caches, Service Worker & GPU caches (Chrome, Edge, Brave)",
                vec![],
                0,
                true,
                true,
            ),
            CategorySpec::new(
                "recycle_bin",
                "Recycle Bin (C:)",
                "Files currently sitting in the Windows Recycle Bin",
                vec![std::path::PathBuf::from("C:\\$Recycle.Bin")],
                4,
                false,
                true,
            ),
        ]
    } else {
        let root = format!("{}:\\", drive_letter);
        vec![
            CategorySpec::new(
                "recycle_bin",
                format!("Recycle Bin ({}:)", drive_letter),
                "Files currently stored in the Recycle Bin on this drive",
                vec![std::path::PathBuf::from(&root).join("$Recycle.Bin")],
                4,
                false,
                true,
            ),
            CategorySpec::new(
                "drive_temp",
                format!("Temporary Folder ({}:\\Temp)", drive_letter),
                "Temporary files stored on this drive",
                vec![std::path::PathBuf::from(&root).join("Temp")],
                3,
                true,
                true,
            ),
        ]
    };

    // Parallel multi-threaded category discovery via Rayon + Win32 kernel batching
    let categories: Vec<CleanCategoryItem> = specs
        .into_par_iter()
        .map(|spec| {
            if spec.id == "browser_cache" {
                let (cat_size, cat_files, display_path) =
                    crate::browser_cache::scan_quick_clean_browser_caches(protected_lower);
                return CleanCategoryItem {
                    id: spec.id.to_string(),
                    name: spec.name.to_string(),
                    description: spec.description.to_string(),
                    path: display_path.clone(),
                    paths: if display_path.is_empty() {
                        Vec::new()
                    } else {
                        vec![display_path]
                    },
                    size_bytes: cat_size,
                    file_count: cat_files,
                    is_selected: spec.is_selected && cat_size > 0,
                    is_safe: spec.is_safe,
                };
            }

            if spec.id == "recycle_bin" {
                let rb_path = spec
                    .paths
                    .first()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| format!("{}:\\$Recycle.Bin", drive_letter));
                let is_prot = crate::deep_clean::path_matches_protected(&rb_path, protected_lower);
                let empty_excl = std::collections::HashSet::new();
                let rb_buf = std::path::PathBuf::from(&rb_path);
                let (sz, cnt) = if is_prot {
                    (0, 0)
                } else if crate::deep_clean::recycle_bin_exclusion_active(
                    &rb_buf,
                    &empty_excl,
                    protected_lower,
                ) {
                    let (f_sz, f_cnt, _) =
                        crate::deep_clean::scan_recycle_bin_filtered(&rb_buf, protected_lower);
                    (f_sz, f_cnt)
                } else {
                    crate::deep_clean::query_recycle_bin_drive(drive_letter)
                };
                return CleanCategoryItem {
                    id: spec.id.to_string(),
                    name: spec.name.to_string(),
                    description: spec.description.to_string(),
                    path: rb_path.clone(),
                    paths: if is_prot { Vec::new() } else { vec![rb_path] },
                    size_bytes: sz,
                    file_count: cnt,
                    is_selected: spec.is_selected && !is_prot && sz > 0,
                    is_safe: spec.is_safe,
                };
            }

            let mut cat_size = 0u64;
            let mut cat_files = 0usize;
            let mut active_paths = Vec::new();

            for p in &spec.paths {
                let path_str = p.to_string_lossy().to_string();
                if crate::deep_clean::path_matches_protected(&path_str, protected_lower) {
                    continue;
                }
                if p.exists() {
                    active_paths.push(path_str.clone());
                    let (sz, cnt) = fast_win32_scan_dir(&path_str, spec.max_depth, 0);
                    cat_size += sz;
                    cat_files += cnt;
                }
            }

            let display_path = active_paths
                .first()
                .cloned()
                .or_else(|| spec.paths.first().map(|p| p.to_string_lossy().to_string()))
                .unwrap_or_default();

            CleanCategoryItem {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                description: spec.description.to_string(),
                path: display_path,
                paths: active_paths,
                size_bytes: cat_size,
                file_count: cat_files,
                is_selected: spec.is_selected,
                is_safe: spec.is_safe,
            }
        })
        .collect();

    let total_size_bytes = categories.iter().map(|c| c.size_bytes).sum();
    let total_files = categories.iter().map(|c| c.file_count).sum();
    let elapsed_ms = start_time.elapsed().as_millis() as u64;

    Ok(QuickCleanResult {
        total_size_bytes,
        total_files,
        categories,
        elapsed_ms,
    })
}

#[tauri::command]
pub async fn quick_clean_purge(
    app: AppHandle,
    state: State<'_, AppState>,
    drive: String,
    category_ids: Vec<String>,
    excluded_paths: Option<Vec<String>>,
    protected_paths: Option<Vec<String>>,
) -> Result<(u64, usize), String> {
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    let excl_set: std::collections::HashSet<String> = excluded_paths
        .unwrap_or_default()
        .into_iter()
        .map(|p| crate::deep_clean::normalize_path_lower(&p))
        .filter(|p| !p.is_empty())
        .collect();

    let (total_freed, total_removed, purged_roots) = tauri::async_runtime::spawn_blocking(move || {
        let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
        let mut total_freed = 0u64;
        let mut total_removed = 0usize;
        let mut purged_roots: Vec<String> = Vec::new();

        let local_appdata = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Users\\Default\\AppData\\Local".to_string());
        let program_data = std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());

        for cat_id in category_ids {
            match cat_id.as_str() {
                "user_temp" => {
                    let p = std::path::PathBuf::from(&local_appdata).join("Temp");
                    let (f, c) = purge_dir_contents_filtered(&p, &excl_set, &prot_lower);
                    if c > 0 { purged_roots.push(p.to_string_lossy().to_string()); }
                    total_freed += f;
                    total_removed += c;
                }
                "system_temp" => {
                    let p = std::path::PathBuf::from(&windir).join("Temp");
                    let (f, c) = purge_dir_contents_filtered(&p, &excl_set, &prot_lower);
                    if c > 0 { purged_roots.push(p.to_string_lossy().to_string()); }
                    total_freed += f;
                    total_removed += c;
                }
                "update_cache" => {
                    let p = std::path::PathBuf::from(&windir).join("SoftwareDistribution").join("Download");
                    let (f, c) = purge_dir_contents_filtered(&p, &excl_set, &prot_lower);
                    if c > 0 { purged_roots.push(p.to_string_lossy().to_string()); }
                    total_freed += f;
                    total_removed += c;
                }
                "crash_dumps" => {
                    let p1 = std::path::PathBuf::from(&local_appdata).join("CrashDumps");
                    let p2 = std::path::PathBuf::from(&windir).join("Minidump");
                    let (f1, c1) = purge_dir_contents_filtered(&p1, &excl_set, &prot_lower);
                    let (f2, c2) = purge_dir_contents_filtered(&p2, &excl_set, &prot_lower);
                    if c1 > 0 { purged_roots.push(p1.to_string_lossy().to_string()); }
                    if c2 > 0 { purged_roots.push(p2.to_string_lossy().to_string()); }
                    total_freed += f1 + f2;
                    total_removed += c1 + c2;
                }
                "wer_reports" => {
                    let p1 = std::path::PathBuf::from(&program_data).join("Microsoft").join("Windows").join("WER").join("ReportArchive");
                    let p2 = std::path::PathBuf::from(&program_data).join("Microsoft").join("Windows").join("WER").join("ReportQueue");
                    let (f1, c1) = purge_dir_contents_filtered(&p1, &excl_set, &prot_lower);
                    let (f2, c2) = purge_dir_contents_filtered(&p2, &excl_set, &prot_lower);
                    if c1 > 0 { purged_roots.push(p1.to_string_lossy().to_string()); }
                    if c2 > 0 { purged_roots.push(p2.to_string_lossy().to_string()); }
                    total_freed += f1 + f2;
                    total_removed += c1 + c2;
                }
                "system_logs" => {
                    let p1 = std::path::PathBuf::from(&windir).join("System32").join("LogFiles");
                    let p2 = std::path::PathBuf::from(&windir).join("Logs");
                    let (f1, c1) = purge_dir_contents_filtered(&p1, &excl_set, &prot_lower);
                    let (f2, c2) = purge_dir_contents_filtered(&p2, &excl_set, &prot_lower);
                    if c1 > 0 { purged_roots.push(p1.to_string_lossy().to_string()); }
                    if c2 > 0 { purged_roots.push(p2.to_string_lossy().to_string()); }
                    total_freed += f1 + f2;
                    total_removed += c1 + c2;
                }
                "browser_cache" => {
                    let (f, c, touched) = crate::browser_cache::purge_quick_clean_browser_caches(
                        &excl_set,
                        &prot_lower,
                    );
                    purged_roots.extend(touched);
                    total_freed += f;
                    total_removed += c;
                }
                "recycle_bin" => {
                    let root = format!("{}:\\$Recycle.Bin", drive_letter);
                    let root_norm = crate::deep_clean::normalize_path_lower(&root);
                    let root_path = std::path::PathBuf::from(&root);
                    if !crate::deep_clean::path_matches_protected(&root, &prot_lower)
                        && !excl_set.contains(&root_norm)
                    {
                        if crate::deep_clean::recycle_bin_exclusion_active(
                            &root_path,
                            &excl_set,
                            &prot_lower,
                        ) {
                            let (f, c) = crate::deep_clean::purge_recycle_bin_filtered(
                                &root_path,
                                &excl_set,
                                &prot_lower,
                                &purge_dir_contents_filtered,
                            );
                            if c > 0 {
                                purged_roots.push(root);
                            }
                            total_freed += f;
                            total_removed += c;
                        } else {
                            let (before_sz, before_cnt) =
                                crate::deep_clean::query_recycle_bin_drive(drive_letter);
                            if before_cnt > 0
                                && crate::deep_clean::empty_recycle_bin_drive(drive_letter)
                            {
                                let (after_sz, after_cnt) =
                                    crate::deep_clean::query_recycle_bin_drive(drive_letter);
                                purged_roots.push(root);
                                total_freed += before_sz.saturating_sub(after_sz);
                                total_removed += before_cnt.saturating_sub(after_cnt);
                            }
                        }
                    }
                }
                "drive_temp" => {
                    let root = format!("{}:\\Temp", drive_letter);
                    let p = std::path::PathBuf::from(&root);
                    let (f, c) = purge_dir_contents_filtered(&p, &excl_set, &prot_lower);
                    if c > 0 { purged_roots.push(root); }
                    total_freed += f;
                    total_removed += c;
                }
                _ => {}
            }
        }

        (total_freed, total_removed, purged_roots)
    })
    .await
    .map_err(|e| format!("Quick clean purge failed: {}", e))?;

    if !purged_roots.is_empty() {
        crate::tree_sync::sync_touched_paths_and_emit(&app, &state, &purged_roots);
    }

    Ok((total_freed, total_removed))
}


// ==========================================================================
// Deep Clean Engine (Reverse-engineered from Microsoft PC Manager)
// ==========================================================================

#[tauri::command]
pub async fn deep_clean_scan(
    state: State<'_, AppState>,
    drive: String,
    protected_paths: Option<Vec<String>>,
) -> Result<QuickCleanResult, String> {
    let deep_cache = Arc::clone(&state.deep_clean_cache);
    let prot = protected_paths.unwrap_or_default();

    tauri::async_runtime::spawn_blocking(move || {
        crate::deep_clean::run_deep_clean_scan(&drive, &prot, &deep_cache)
    })
    .await
    .map_err(|e| format!("Deep clean scan failed: {}", e))
}

#[tauri::command]
pub fn list_deep_clean_children(
    state: State<'_, AppState>,
    drive: String,
    category_id: String,
) -> Vec<crate::models::CategoryChildItem> {
    crate::deep_clean::get_deep_clean_children(&drive, &category_id, &state.deep_clean_cache)
}

#[tauri::command]
pub async fn deep_clean_purge(
    app: AppHandle,
    state: State<'_, AppState>,
    drive: String,
    category_ids: Vec<String>,
    excluded_paths: Option<Vec<String>>,
    protected_paths: Option<Vec<String>>,
) -> Result<(u64, usize), String> {
    let deep_cache = Arc::clone(&state.deep_clean_cache);
    let excl = excluded_paths.unwrap_or_default();
    let prot = protected_paths.unwrap_or_default();
    let (freed, removed, purged_paths) = tauri::async_runtime::spawn_blocking(move || {
        crate::deep_clean::purge_deep_clean_categories(
            &drive,
            category_ids,
            &excl,
            &prot,
            &deep_cache,
            purge_dir_contents_filtered,
        )
    })
    .await
    .map_err(|e| format!("Deep clean purge failed: {}", e))?;

    if !purged_paths.is_empty() {
        crate::tree_sync::sync_touched_paths_and_emit(&app, &state, &purged_paths);
    }

    Ok((freed, removed))
}


// ==========================================================================
// Dev Cleaner Engine (Pruned Project Artifact Scanner)
// ==========================================================================

fn has_project_marker(dir: &std::path::Path) -> bool {
    const MARKERS: &[&str] = &[
        "package.json",
        "Cargo.toml",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "pyproject.toml",
        "setup.py",
        "CMakeLists.txt",
        "Makefile",
        "tsconfig.json",
        "vite.config.ts",
        "vite.config.js",
        "pubspec.yaml",
        ".git",
    ];
    MARKERS.iter().any(|m| dir.join(m).exists())
}

#[cfg(windows)]
fn collect_dev_artifact_candidates(
    current_path: &std::path::Path,
    max_depth: usize,
    current_depth: usize,
    protected_lower: &[String],
) -> Vec<(String, String, String, bool)> {
    if current_depth > max_depth {
        return Vec::new();
    }
    if !protected_lower.is_empty()
        && crate::deep_clean::path_matches_protected(&current_path.to_string_lossy(), protected_lower)
    {
        return Vec::new();
    }

    let search_pattern = format!("{}\\*", current_path.to_string_lossy().trim_end_matches(['\\', '/']));
    let mut wide: Vec<u16> = search_pattern.encode_utf16().collect();
    wide.push(0);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut find_data as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        return Vec::new();
    }

    let has_prot = !protected_lower.is_empty();
    let mut marker_cached: Option<bool> = None;
    let mut candidates = Vec::new();
    let mut subdirs_to_recurse = Vec::new();
    let parent_name = current_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Project".to_string());

    loop {
        let name_len = find_data.cFileName.iter().position(|&c| c == 0).unwrap_or(find_data.cFileName.len());
        let is_dot = name_len == 1 && find_data.cFileName[0] == b'.' as u16;
        let is_dotdot = name_len == 2 && find_data.cFileName[0] == b'.' as u16 && find_data.cFileName[1] == b'.' as u16;

        if !is_dot && !is_dotdot && name_len > 0 {
            let attrs = find_data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

            if is_dir && !is_reparse {
                if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                    let sub_path = current_path.join(&name);
                    let sub_str = sub_path.to_string_lossy().to_string();
                    if has_prot && crate::deep_clean::path_matches_protected(&sub_str, protected_lower) {
                        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
                            break;
                        }
                        continue;
                    }
                    let name_lower = name.to_lowercase();

                    let is_unmistakable_artifact = matches!(
                        name_lower.as_str(),
                        "node_modules" | ".venv" | "venv" | "__pycache__" | ".next" | ".nuxt" | ".gradle" | ".dart_tool"
                    );
                    let is_generic_build_dir =
                        !is_unmistakable_artifact && matches!(name_lower.as_str(), "target" | "dist" | "build");
                    let is_dev_artifact = is_unmistakable_artifact
                        || (is_generic_build_dir
                            && *marker_cached.get_or_insert_with(|| has_project_marker(current_path)));

                    if is_dev_artifact {
                        candidates.push((sub_str, parent_name.clone(), name, is_unmistakable_artifact));
                    } else if current_depth < max_depth
                        && !name_lower.starts_with('.')
                        && name_lower != "$recycle.bin"
                        && name_lower != "system volume information"
                        && name_lower != "windows"
                        && name_lower != "program files"
                        && name_lower != "program files (x86)"
                        && name_lower != "programdata"
                        && name_lower != "appdata"
                    {
                        subdirs_to_recurse.push(sub_path);
                    }
                }
            }
        }

        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }

    if current_depth <= 3 && subdirs_to_recurse.len() > 1 {
        let par_found: Vec<(String, String, String, bool)> = subdirs_to_recurse
            .into_par_iter()
            .flat_map(|sub| {
                collect_dev_artifact_candidates(&sub, max_depth, current_depth + 1, protected_lower)
            })
            .collect();
        candidates.extend(par_found);
    } else {
        for sub in subdirs_to_recurse {
            candidates.extend(collect_dev_artifact_candidates(
                &sub,
                max_depth,
                current_depth + 1,
                protected_lower,
            ));
        }
    }

    candidates
}

#[cfg(windows)]
fn find_dev_artifacts(
    current_path: &std::path::Path,
    max_depth: usize,
    current_depth: usize,
    protected_lower: &[String],
    results: &mut Vec<crate::models::DevCleanItem>,
) {
    let candidates =
        collect_dev_artifact_candidates(current_path, max_depth, current_depth, protected_lower);
    let measured: Vec<crate::models::DevCleanItem> = candidates
        .into_par_iter()
        .filter_map(|(sub_str, parent_name, name, is_unmistakable_artifact)| {
            let (size, count) = fast_win32_scan_dir(&sub_str, 10, 0);
            if size == 0 {
                return None;
            }
            Some(crate::models::DevCleanItem {
                id: sub_str.clone(),
                project_name: parent_name,
                artifact_type: name,
                path: sub_str,
                size_bytes: size,
                file_count: count,
                is_selected: is_unmistakable_artifact,
            })
        })
        .collect();
    results.extend(measured);
}

#[cfg(not(windows))]
fn find_dev_artifacts(
    _current_path: &std::path::Path,
    _max_depth: usize,
    _current_depth: usize,
    _protected_lower: &[String],
    _results: &mut Vec<crate::models::DevCleanItem>,
) {}

#[tauri::command]
pub async fn dev_clean_scan(
    drive: String,
    protected_paths: Option<Vec<String>>,
) -> Result<crate::models::DevCleanResult, String> {
    let prot = crate::deep_clean::normalize_protected_rules(protected_paths);
    tauri::async_runtime::spawn_blocking(move || {
        let start_time = std::time::Instant::now();
        let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();

        let mut scan_roots = Vec::new();
        if drive_letter == 'C' {
            let user_profile = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\Default".to_string());
            let up = std::path::PathBuf::from(&user_profile);
            for candidate in ["Personal Projects", "Projects", "Documents", "source", "dev", "workspace", "Desktop"] {
                let p = up.join(candidate);
                if p.exists() {
                    scan_roots.push(p);
                }
            }
            if scan_roots.is_empty() {
                scan_roots.push(up);
            }
        } else {
            scan_roots.push(std::path::PathBuf::from(format!("{}:\\", drive_letter)));
        }

        let mut all_items: Vec<crate::models::DevCleanItem> = scan_roots
            .into_par_iter()
            .flat_map(|root| {
                let scoped =
                    crate::deep_clean::scope_protected_rules(&prot, &root.to_string_lossy());
                let mut root_items = Vec::new();
                find_dev_artifacts(&root, 6, 0, &scoped, &mut root_items);
                root_items
            })
            .collect();

        all_items.sort_by_key(|a| std::cmp::Reverse(a.size_bytes));

        let total_size_bytes = all_items.iter().map(|i| i.size_bytes).sum();
        let total_artifacts = all_items.len();
        let elapsed_ms = start_time.elapsed().as_millis() as u64;

        Ok(crate::models::DevCleanResult {
            total_size_bytes,
            total_artifacts,
            items: all_items,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| format!("Dev clean scan failed: {}", e))?
}

#[tauri::command]
pub async fn dev_clean_purge(
    app: AppHandle,
    state: State<'_, AppState>,
    item_paths: Vec<String>,
    excluded_paths: Option<Vec<String>>,
    protected_paths: Option<Vec<String>>,
) -> Result<(u64, usize), String> {
    let paths_copy = item_paths.clone();
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    let excl_set: std::collections::HashSet<String> = excluded_paths
        .unwrap_or_default()
        .into_iter()
        .map(|p| crate::deep_clean::normalize_path_lower(&p))
        .filter(|p| !p.is_empty())
        .collect();

    let (total_freed, total_removed, purged_paths) = tauri::async_runtime::spawn_blocking(move || {
        let mut total_freed = 0u64;
        let mut total_removed = 0usize;
        let mut purged_paths = Vec::new();

        for path_str in paths_copy {
            let p_norm = crate::deep_clean::normalize_path_lower(&path_str);
            if excl_set.contains(&p_norm)
                || crate::deep_clean::path_matches_protected(&path_str, &prot_lower)
            {
                continue;
            }
            let p = std::path::PathBuf::from(&path_str);
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if is_reparse_or_symlink(&p) {
                continue;
            }
            if meta.is_dir() {
                let (freed, count) = purge_dir_contents_filtered(&p, &excl_set, &prot_lower);
                let _ = std::fs::remove_dir(&p);
                total_freed += freed;
                total_removed += count;
                if count > 0 || !p.exists() {
                    purged_paths.push(path_str);
                }
            }
        }

        (total_freed, total_removed, purged_paths)
    })
    .await
    .map_err(|e| format!("Dev clean purge failed: {}", e))?;

    if !purged_paths.is_empty() {
        crate::tree_sync::sync_touched_paths_and_emit(&app, &state, &purged_paths);
    }

    Ok((total_freed, total_removed))
}


// ==========================================================================
// Duplicate Finder Engine (Fast 3-Tier Hash & Cluster Matcher)
// ==========================================================================

#[inline]
#[cfg(windows)]
fn open_seq_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)
}

#[inline]
#[cfg(not(windows))]
fn open_seq_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

#[inline]
fn read_up_to<R: std::io::Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

#[inline]
fn hash_bytes_256_step(state: &mut [u64; 4], data: &[u8]) {
    const K0: u64 = 0x517cc1b727220a95;
    const K1: u64 = 0x9e3779b97f4a7c15;
    const K2: u64 = 0xbf58476d1ce4e5b9;
    const K3: u64 = 0x94d049bb133111eb;

    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let v = u64::from_le_bytes(chunk.try_into().unwrap());
        state[0] = (state[0].rotate_left(5) ^ v).wrapping_mul(K0);
        state[1] = (state[1].rotate_left(13) ^ v.wrapping_add(K1)).wrapping_mul(K1);
        state[2] = (state[2].rotate_left(23) ^ (v ^ state[0])).wrapping_mul(K2);
        state[3] = (state[3].rotate_left(31) ^ v.rotate_left(17)).wrapping_mul(K3);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 8];
        tail[..rem.len()].copy_from_slice(rem);
        let v = u64::from_le_bytes(tail);
        state[0] = (state[0].rotate_left(5) ^ v).wrapping_mul(K0);
        state[1] = (state[1].rotate_left(13) ^ v.wrapping_add(K1)).wrapping_mul(K1);
        state[2] = (state[2].rotate_left(23) ^ (v ^ state[0])).wrapping_mul(K2);
        state[3] = (state[3].rotate_left(31) ^ v.rotate_left(17)).wrapping_mul(K3);
    }
}

fn fast_partial_hash(path: &std::path::Path, file_size: u64) -> Option<[u64; 4]> {
    use std::io::{Read, Seek, SeekFrom};
    // Plain open (without FILE_FLAG_SEQUENTIAL_SCAN) avoids OS read-ahead waste on 4 KB samples
    let mut file = std::fs::File::open(path).ok()?;
    let mut state = [
        0xcbf29ce484222325u64 ^ file_size,
        0x9e3779b97f4a7c15u64.wrapping_add(file_size),
        0xbf58476d1ce4e5b9u64 ^ file_size.rotate_left(19),
        0x94d049bb133111ebu64 ^ file_size.rotate_right(11),
    ];

    if file_size <= 16_384 {
        let mut buffer = [0u8; 16_384];
        let read_total = read_up_to(&mut file, &mut buffer).ok()?;
        if read_total == 0 {
            return None;
        }
        hash_bytes_256_step(&mut state, &buffer[..read_total]);
        return Some(state);
    }

    // Zero-seek single 4 KB head read for all files < 1 MB
    let mut buffer = [0u8; 4096];
    let n_head = file.read(&mut buffer).ok()?;
    if n_head == 0 {
        return None;
    }
    hash_bytes_256_step(&mut state, &buffer[..n_head]);

    if file_size >= 1_048_576 {
        // Tail sample only on >= 1 MB files to avoid reading entire large containers with matching headers
        let tail_off = file_size.saturating_sub(4096);
        if file.seek(SeekFrom::Start(tail_off)).is_ok() {
            if let Ok(n_tail) = file.read(&mut buffer) {
                hash_bytes_256_step(&mut state, &buffer[..n_tail]);
            }
        }
    }

    Some(state)
}

fn fast_full_hash_256(path: &std::path::Path, file_size: u64) -> Option<[u64; 4]> {
    use std::io::Read;
    let mut file = open_seq_file(path).ok()?;
    let mut buffer = [0u8; 65_536];
    let mut state = [
        0xcbf29ce484222325u64 ^ file_size,
        0x9e3779b97f4a7c15u64.wrapping_add(file_size),
        0xbf58476d1ce4e5b9u64 ^ file_size.rotate_left(19),
        0x94d049bb133111ebu64 ^ file_size.rotate_right(11),
    ];

    loop {
        let bytes_read = file.read(&mut buffer).ok()?;
        if bytes_read == 0 {
            break;
        }
        hash_bytes_256_step(&mut state, &buffer[..bytes_read]);
    }
    Some(state)
}

#[cfg(windows)]
fn file_volume_and_index(path: &std::path::Path) -> Option<(u32, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return None;
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    let fid = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    Some((info.dwVolumeSerialNumber, fid))
}

#[cfg(windows)]
#[inline]
fn is_dup_skipped_dir(name_lower: &str) -> bool {
    name_lower.starts_with('.')
        || matches!(
            name_lower,
            "$recycle.bin"
                | "system volume information"
                | "windows"
                | "appdata"
                | "recovery"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "windowsapps"
                | "wpsystem"
                | "node_modules"
                | "__pycache__"
                | "venv"
                | "target"
                | "site-packages"
                | "pkgs"
                | "conda-meta"
        )
}

#[cfg(windows)]
#[inline]
fn is_dup_skipped_ext(name: &str) -> bool {
    let Some(ext) = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
    else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "dll"
            | "pyd"
            | "sys"
            | "ocx"
            | "drv"
            | "so"
            | "dylib"
            | "rlib"
            | "lib"
            | "a"
            | "obj"
            | "o"
            | "pdb"
            | "pyc"
            | "pyo"
            | "class"
    )
}

#[cfg(windows)]
fn collect_candidate_files(
    current_path: &std::path::Path,
    max_depth: usize,
    current_depth: usize,
    protected_lower: &[String],
    files_out: &mut Vec<(String, u64)>,
) {
    if current_depth > max_depth {
        return;
    }
    let has_prot = !protected_lower.is_empty();
    if has_prot
        && crate::deep_clean::path_matches_protected(&current_path.to_string_lossy(), protected_lower)
    {
        return;
    }

    let search_pattern = format!("{}\\*", current_path.to_string_lossy().trim_end_matches(['\\', '/']));
    let mut wide: Vec<u16> = search_pattern.encode_utf16().collect();
    wide.push(0);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut find_data as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        return;
    }

    let mut subdirs = Vec::new();

    loop {
        let name_len = find_data.cFileName.iter().position(|&c| c == 0).unwrap_or(find_data.cFileName.len());
        let is_dot = name_len == 1 && find_data.cFileName[0] == b'.' as u16;
        let is_dotdot = name_len == 2 && find_data.cFileName[0] == b'.' as u16 && find_data.cFileName[1] == b'.' as u16;

        if !is_dot && !is_dotdot && name_len > 0 {
            let attrs = find_data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

            if is_dir {
                if !is_reparse && current_depth < max_depth {
                    if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                        let name_lower = name.to_lowercase();
                        if !is_dup_skipped_dir(&name_lower) {
                            let sub_p = current_path.join(name);
                            if !has_prot
                                || !crate::deep_clean::path_matches_protected(
                                    &sub_p.to_string_lossy(),
                                    protected_lower,
                                )
                            {
                                subdirs.push(sub_p);
                            }
                        }
                    }
                }
            } else if !is_reparse {
                let size = ((find_data.nFileSizeHigh as u64) << 32) | (find_data.nFileSizeLow as u64);
                if size >= 64 * 1024 {
                    if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                        if !is_dup_skipped_ext(&name) {
                            let file_path = current_path.join(name);
                            let file_str = file_path.to_string_lossy().to_string();
                            if !has_prot
                                || !crate::deep_clean::path_matches_protected(&file_str, protected_lower)
                            {
                                files_out.push((file_str, size));
                            }
                        }
                    }
                }
            }
        }

        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }

    if current_depth <= 2 && subdirs.len() > 1 {
        let sub_files: Vec<(String, u64)> = subdirs
            .into_par_iter()
            .flat_map(|sub| {
                let mut local = Vec::new();
                collect_candidate_files(&sub, max_depth, current_depth + 1, protected_lower, &mut local);
                local
            })
            .collect();
        files_out.extend(sub_files);
    } else {
        for sub in subdirs {
            collect_candidate_files(&sub, max_depth, current_depth + 1, protected_lower, files_out);
        }
    }
}

#[cfg(not(windows))]
fn collect_candidate_files(
    _current_path: &std::path::Path,
    _max_depth: usize,
    _current_depth: usize,
    _protected_lower: &[String],
    _files_out: &mut Vec<(String, u64)>,
) {}

#[tauri::command]
pub async fn duplicate_scan(
    drive: String,
    protected_paths: Option<Vec<String>>,
) -> Result<crate::models::DuplicateFinderResult, String> {
    let prot = crate::deep_clean::normalize_protected_rules(protected_paths);
    tauri::async_runtime::spawn_blocking(move || duplicate_scan_blocking(&drive, &prot))
        .await
        .map_err(|e| format!("Duplicate scan failed: {}", e))?
}

fn duplicate_scan_blocking(
    drive: &str,
    protected_lower: &[String],
) -> Result<crate::models::DuplicateFinderResult, String> {
    let start_time = std::time::Instant::now();
    let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();

    let mut scan_roots = Vec::new();
    if drive_letter == 'C' {
        let user_profile = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\Default".to_string());
        let up = std::path::PathBuf::from(&user_profile);
        for sub in ["Downloads", "Documents", "Desktop", "Pictures", "Videos", "Music"] {
            let p = up.join(sub);
            if p.exists() {
                scan_roots.push(p);
            }
        }
    } else {
        scan_roots.push(std::path::PathBuf::from(format!("{}:\\", drive_letter)));
    }

    let all_files: Vec<(String, u64)> = scan_roots
        .into_par_iter()
        .flat_map(|root| {
            let scoped = crate::deep_clean::scope_protected_rules(protected_lower, &root.to_string_lossy());
            let mut local = Vec::new();
            collect_candidate_files(&root, 5, 0, &scoped, &mut local);
            local
        })
        .collect();

    let mut size_map: std::collections::HashMap<u64, Vec<String>> = std::collections::HashMap::new();
    for (path, size) in all_files {
        size_map.entry(size).or_default().push(path);
    }

    let flat_candidates: Vec<(u64, String)> = size_map
        .into_iter()
        .filter(|(_, paths)| paths.len() >= 2)
        .flat_map(|(size, paths)| paths.into_iter().map(move |p| (size, p)))
        .collect();

    // Stage 1: Flat-parallel partial hash across all same-size candidates
    let partial_results: Vec<((u64, [u64; 4]), String)> = flat_candidates
        .into_par_iter()
        .filter_map(|(size, p)| {
            fast_partial_hash(std::path::Path::new(&p), size).map(|h| ((size, h), p))
        })
        .collect();

    let mut partial_map: std::collections::HashMap<(u64, [u64; 4]), Vec<String>> =
        std::collections::HashMap::new();
    for (key, p) in partial_results {
        partial_map.entry(key).or_default().push(p);
    }

    // Stage 2: Filter out NTFS hardlinks per matching bucket
    let inode_buckets: Vec<(u64, [u64; 4], Vec<String>)> = partial_map
        .into_par_iter()
        .filter(|(_, p_paths)| p_paths.len() >= 2)
        .filter_map(|((size, part_h), p_paths)| {
            #[cfg(windows)]
            let unique_inode_paths: Vec<String> = {
                let mut seen_ids = std::collections::HashSet::new();
                let mut filtered = Vec::with_capacity(p_paths.len());
                for p in p_paths {
                    if let Some(id) = file_volume_and_index(std::path::Path::new(&p)) {
                        if seen_ids.insert(id) {
                            filtered.push(p);
                        }
                    } else {
                        filtered.push(p);
                    }
                }
                filtered
            };
            #[cfg(not(windows))]
            let unique_inode_paths = p_paths;

            if unique_inode_paths.len() >= 2 {
                Some((size, part_h, unique_inode_paths))
            } else {
                None
            }
        })
        .collect();

    // Stage 3: Flat-parallel 256-bit full hash (skip <=16 KB since Stage 1 already hashed 100% of bytes)
    let mut verified_buckets: Vec<(u64, [u64; 4], Vec<String>)> = Vec::new();
    let mut large_inputs: Vec<(u64, String)> = Vec::new();
    for (size, part_h, paths) in inode_buckets {
        if size <= 16_384 {
            verified_buckets.push((size, part_h, paths));
        } else {
            for p in paths {
                large_inputs.push((size, p));
            }
        }
    }

    if !large_inputs.is_empty() {
        let full_results: Vec<((u64, [u64; 4]), String)> = large_inputs
            .into_par_iter()
            .filter_map(|(size, p)| {
                fast_full_hash_256(std::path::Path::new(&p), size).map(|fh| ((size, fh), p))
            })
            .collect();

        let mut full_map: std::collections::HashMap<(u64, [u64; 4]), Vec<String>> =
            std::collections::HashMap::new();
        for (key, p) in full_results {
            full_map.entry(key).or_default().push(p);
        }
        for ((size, fh), matched_paths) in full_map {
            if matched_paths.len() >= 2 {
                verified_buckets.push((size, fh, matched_paths));
            }
        }
    }

    let duplicate_groups: Vec<crate::models::DuplicateGroup> = verified_buckets
        .into_iter()
        .enumerate()
        .map(|(idx, (size, fh, verified_paths))| {
            let file_name = std::path::Path::new(&verified_paths[0])
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Duplicate".to_string());

            let wasted = (verified_paths.len() - 1) as u64 * size;
            let files = verified_paths
                .iter()
                .enumerate()
                .map(|(i, path)| crate::models::DuplicateFileItem {
                    path: path.clone(),
                    size_bytes: size,
                    is_selected: i > 0,
                })
                .collect();

            crate::models::DuplicateGroup {
                id: format!("{}_{:x}_{}", file_name, fh[0], idx),
                file_name,
                size_bytes: size,
                wasted_bytes: wasted,
                files,
            }
        })
        .collect();

    let mut sorted_groups = duplicate_groups;
    sorted_groups.sort_by_key(|a| std::cmp::Reverse(a.wasted_bytes));

    let total_wasted_bytes = sorted_groups.iter().map(|g| g.wasted_bytes).sum();
    let total_duplicate_files = sorted_groups.iter().map(|g| g.files.len() - 1).sum();
    let elapsed_ms = start_time.elapsed().as_millis() as u64;

    Ok(crate::models::DuplicateFinderResult {
        total_wasted_bytes,
        total_duplicate_files,
        groups: sorted_groups,
        elapsed_ms,
    })
}

#[tauri::command]
pub async fn duplicate_purge(
    app: AppHandle,
    state: State<'_, AppState>,
    file_paths: Vec<String>,
) -> Result<(u64, usize), String> {
    let paths_copy = file_paths.clone();
    let (total_freed, total_removed, purged_paths) = tauri::async_runtime::spawn_blocking(move || {
        let mut total_freed = 0u64;
        let mut total_removed = 0usize;
        let mut purged_paths = Vec::new();

        for path_str in paths_copy {
            let p = std::path::PathBuf::from(&path_str);
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if is_reparse_or_symlink(&p) || !meta.is_file() {
                continue;
            }
            let sz = meta.len();
            if move_path_to_trash(&path_str).is_ok() {
                total_freed += sz;
                total_removed += 1;
                purged_paths.push(path_str);
            }
        }

        (total_freed, total_removed, purged_paths)
    })
    .await
    .map_err(|e| format!("Duplicate purge failed: {}", e))?;

    if !purged_paths.is_empty() {
        crate::tree_sync::apply_prune_and_emit(&app, &state, &purged_paths);
    }

    Ok((total_freed, total_removed))
}

fn get_dir_size_and_count_recursive(path: &std::path::Path) -> (u64, usize) {
    get_dir_size_and_count_shallow(path, usize::MAX)
}

fn resolve_unique_zip_path(parent: &std::path::Path, base_name: &str) -> std::path::PathBuf {
    let direct = parent.join(format!("{}.zip", base_name));
    if !direct.exists() {
        return direct;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ts_candidate = parent.join(format!("{}_{}.zip", base_name, ts));
    if !ts_candidate.exists() {
        return ts_candidate;
    }
    for idx in 1..10_000 {
        let numbered = parent.join(format!("{}_{}_{}.zip", base_name, ts, idx));
        if !numbered.exists() {
            return numbered;
        }
    }
    ts_candidate
}

fn get_dir_size_and_count_shallow(path: &std::path::Path, max_depth: usize) -> (u64, usize) {
    if !path.exists() || is_reparse_or_symlink(path) {
        return (0, 0);
    }
    let mut total_size = 0u64;
    let mut total_count = 0usize;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let ep = entry.path();
            if is_reparse_or_symlink(&ep) {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&ep) {
                if meta.is_file() {
                    total_size += meta.len();
                    total_count += 1;
                } else if meta.is_dir() && max_depth > 0 {
                    let (s, c) = get_dir_size_and_count_shallow(&ep, max_depth - 1);
                    total_size += s;
                    total_count += c;
                }
            }
        }
    }
    (total_size, total_count)
}

#[tauri::command]
pub fn list_category_children(
    path: String,
    paths: Option<Vec<String>>,
    protected_paths: Option<Vec<String>>,
) -> Result<Vec<crate::models::CategoryChildItem>, String> {
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    let roots: Vec<String> = match paths {
        Some(list) if !list.is_empty() => list,
        _ => vec![path],
    };
    let mut items = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();

    for root_str in roots {
        if crate::deep_clean::path_matches_protected(&root_str, &prot_lower) {
            continue;
        }
        let p = std::path::Path::new(&root_str);
        if !p.exists() || is_reparse_or_symlink(p) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(p) {
            for entry in entries.flatten() {
                let entry_path = entry.path();
                if is_reparse_or_symlink(&entry_path) {
                    continue;
                }
                let entry_str = entry_path.to_string_lossy().to_string();
                if crate::deep_clean::path_matches_protected(&entry_str, &prot_lower) {
                    continue;
                }
                let entry_key = crate::deep_clean::normalize_path_lower(&entry_str);
                if !seen_paths.insert(entry_key) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let mut is_dir = false;
                let mut size = 0u64;
                let mut count = 1;
                if let Ok(meta) = std::fs::symlink_metadata(&entry_path) {
                    is_dir = meta.is_dir();
                    if is_dir {
                        let (s, c, _) = measure_dir_for_space_saver(&entry_path, 2, &prot_lower);
                        size = s;
                        count = c;
                    } else {
                        size = meta.len();
                    }
                }
                items.push(crate::models::CategoryChildItem {
                    name,
                    path: entry_str,
                    is_dir,
                    size_bytes: size,
                    file_count: count,
                });
            }
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.size_bytes));
    if items.len() > 60 {
        items.truncate(60);
    }
    Ok(items)
}

#[tauri::command]
pub async fn purge_specific_paths(
    app: AppHandle,
    state: State<'_, AppState>,
    paths: Vec<String>,
    protected_paths: Option<Vec<String>>,
) -> Result<(u64, usize), String> {
    let paths_copy = paths.clone();
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    let empty_excl = std::collections::HashSet::new();
    let (freed, count, purged_paths) = tauri::async_runtime::spawn_blocking(move || {
        let mut freed = 0u64;
        let mut count = 0usize;
        let mut purged_paths = Vec::new();
        for p_str in paths_copy {
            if crate::deep_clean::path_matches_protected(&p_str, &prot_lower) {
                continue;
            }
            let p = std::path::PathBuf::from(&p_str);
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if is_reparse_or_symlink(&p) {
                remove_reparse_link(&p);
                continue;
            }
            if meta.is_dir() {
                let (f, c) = purge_dir_contents_filtered(&p, &empty_excl, &prot_lower);
                if !crate::browser_cache::is_protected_browser_cache_root(&p) {
                    let _ = std::fs::remove_dir(&p);
                }
                freed += f;
                count += c;
                if c > 0 || !p.exists() {
                    purged_paths.push(p_str);
                }
            } else if meta.is_file() {
                let len = meta.len();
                if std::fs::remove_file(&p).is_ok() {
                    freed += len;
                    count += 1;
                    purged_paths.push(p_str);
                }
            }
        }
        (freed, count, purged_paths)
    })
    .await
    .map_err(|e| format!("Purge paths failed: {}", e))?;

    if !purged_paths.is_empty() {
        crate::tree_sync::sync_touched_paths_and_emit(&app, &state, &purged_paths);
    }

    Ok((freed, count))
}

#[cfg(windows)]
fn measure_dir_for_space_saver(
    path: &std::path::Path,
    max_depth: usize,
    protected_lower: &[String],
) -> (u64, usize, bool) {
    let dir_str = path.to_string_lossy();
    if !protected_lower.is_empty()
        && crate::deep_clean::path_matches_protected(&dir_str, protected_lower)
    {
        return (0, 0, true);
    }

    let mut search_pattern = String::with_capacity(dir_str.len() + 3);
    search_pattern.push_str(&dir_str);
    if !dir_str.ends_with('\\') && !dir_str.ends_with('/') {
        search_pattern.push('\\');
    }
    search_pattern.push('*');

    let mut wide: Vec<u16> = search_pattern.encode_utf16().collect();
    wide.push(0);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut find_data as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return (0, 0, false);
    }

    let mut total_size = 0u64;
    let mut total_count = 0usize;
    let mut has_protected = false;
    let mut subdirs: Vec<std::path::PathBuf> = Vec::new();

    loop {
        let name_len = find_data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(find_data.cFileName.len());
        let is_dot = name_len == 1 && find_data.cFileName[0] == b'.' as u16;
        let is_dotdot = name_len == 2
            && find_data.cFileName[0] == b'.' as u16
            && find_data.cFileName[1] == b'.' as u16;

        if !is_dot && !is_dotdot && name_len > 0 {
            let attrs = find_data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

            if !is_reparse {
                if !protected_lower.is_empty() {
                    if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                        let ep = path.join(name);
                        if crate::deep_clean::path_matches_protected(
                            &ep.to_string_lossy(),
                            protected_lower,
                        ) {
                            has_protected = true;
                        } else if is_dir {
                            if max_depth > 0 {
                                subdirs.push(ep);
                            }
                        } else {
                            total_size += ((find_data.nFileSizeHigh as u64) << 32)
                                | (find_data.nFileSizeLow as u64);
                            total_count += 1;
                        }
                    }
                } else if is_dir {
                    if max_depth > 0 {
                        if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                            subdirs.push(path.join(name));
                        }
                    }
                } else {
                    total_size += ((find_data.nFileSizeHigh as u64) << 32)
                        | (find_data.nFileSizeLow as u64);
                    total_count += 1;
                }
            }
        }

        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }

    if max_depth >= 7 && subdirs.len() > 1 {
        let par_res: Vec<(u64, usize, bool)> = subdirs
            .into_par_iter()
            .map(|sub| measure_dir_for_space_saver(&sub, max_depth - 1, protected_lower))
            .collect();
        for (s, c, child_prot) in par_res {
            total_size += s;
            total_count += c;
            if child_prot {
                has_protected = true;
            }
        }
    } else {
        for sub in subdirs {
            let (s, c, child_prot) = measure_dir_for_space_saver(&sub, max_depth - 1, protected_lower);
            total_size += s;
            total_count += c;
            if child_prot {
                has_protected = true;
            }
        }
    }

    (total_size, total_count, has_protected)
}

#[cfg(not(windows))]
fn measure_dir_for_space_saver(
    path: &std::path::Path,
    max_depth: usize,
    protected_lower: &[String],
) -> (u64, usize, bool) {
    if !path.exists() || is_reparse_or_symlink(path) {
        return (0, 0, false);
    }
    if !protected_lower.is_empty()
        && crate::deep_clean::path_matches_protected(&path.to_string_lossy(), protected_lower)
    {
        return (0, 0, true);
    }
    let mut total_size = 0u64;
    let mut total_count = 0usize;
    let mut has_protected = false;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let ep = entry.path();
            if is_reparse_or_symlink(&ep) {
                continue;
            }
            if !protected_lower.is_empty()
                && crate::deep_clean::path_matches_protected(&ep.to_string_lossy(), protected_lower)
            {
                has_protected = true;
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&ep) {
                if meta.is_file() {
                    total_size += meta.len();
                    total_count += 1;
                } else if meta.is_dir() && max_depth > 0 {
                    let (s, c, child_prot) =
                        measure_dir_for_space_saver(&ep, max_depth - 1, protected_lower);
                    total_size += s;
                    total_count += c;
                    if child_prot {
                        has_protected = true;
                    }
                }
            }
        }
    }
    (total_size, total_count, has_protected)
}

fn dir_contains_protected(
    path: &std::path::Path,
    max_depth: usize,
    protected_lower: &[String],
) -> bool {
    if protected_lower.is_empty() || max_depth == 0 {
        return false;
    }
    if crate::deep_clean::path_matches_protected(&path.to_string_lossy(), protected_lower) {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    for entry in entries.flatten() {
        let ep = entry.path();
        if is_reparse_or_symlink(&ep) {
            continue;
        }
        if crate::deep_clean::path_matches_protected(&ep.to_string_lossy(), protected_lower) {
            return true;
        }
        if ep.is_dir() && dir_contains_protected(&ep, max_depth - 1, protected_lower) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn find_space_saver_candidates(
    root: &std::path::Path,
    min_folder_depth: usize,
    max_depth: usize,
    current_depth: usize,
    protected_lower: &[String],
    results: &mut Vec<crate::models::SpaceSaverItem>,
) {
    if current_depth > max_depth {
        return;
    }
    let has_prot = !protected_lower.is_empty();
    if has_prot
        && crate::deep_clean::path_matches_protected(&root.to_string_lossy(), protected_lower)
    {
        return;
    }

    let search_pattern = format!("{}\\*", root.to_string_lossy().trim_end_matches(['\\', '/']));
    let mut wide: Vec<u16> = search_pattern.encode_utf16().collect();
    wide.push(0);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut find_data as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return;
    }

    let mut subdirs_to_scan: Vec<(std::path::PathBuf, String, String)> = Vec::new();

    loop {
        let name_len = find_data.cFileName.iter().position(|&c| c == 0).unwrap_or(find_data.cFileName.len());
        let is_dot = name_len == 1 && find_data.cFileName[0] == b'.' as u16;
        let is_dotdot = name_len == 2 && find_data.cFileName[0] == b'.' as u16 && find_data.cFileName[1] == b'.' as u16;

        if !is_dot && !is_dotdot && name_len > 0 {
            let attrs = find_data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

            if !is_reparse {
                if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                    let name_lower = name.to_lowercase();
                    let skip_dir = is_dir
                        && (name.starts_with('$')
                            || matches!(
                                name_lower.as_str(),
                                "system volume information"
                                    | "windows"
                                    | "programdata"
                                    | "program files"
                                    | "program files (x86)"
                                    | "recovery"
                                    | "appdata"
                                    | "node_modules"
                                    | ".git"
                            ));

                    if !skip_dir {
                        let path = root.join(&name);
                        let path_str = path.to_string_lossy().to_string();
                        if !has_prot
                            || !crate::deep_clean::path_matches_protected(&path_str, protected_lower)
                        {
                            if is_dir {
                                subdirs_to_scan.push((path, path_str, name));
                            } else {
                                let file_size = ((find_data.nFileSizeHigh as u64) << 32)
                                    | (find_data.nFileSizeLow as u64);
                                if file_size >= 15 * 1024 * 1024 {
                                    let ext = std::path::Path::new(&name)
                                        .extension()
                                        .and_then(|e| e.to_str())
                                        .map(|s| s.to_ascii_lowercase())
                                        .unwrap_or_default();

                                    let (is_candidate, ratio_pct, category) = match ext.as_str() {
                                        "log" | "txt" | "json" | "xml" | "yaml" | "yml" => (true, 75u32, "Log / Text"),
                                        "csv" | "sql" | "dump" | "bak" | "dat" | "db" => (true, 65u32, "Database / Dataset"),
                                        "bmp" | "wav" | "raw" | "tga" | "psd" => (true, 60u32, "Uncompressed Media"),
                                        "iso" | "vmdk" | "vdi" | "qcow2" | "img" => (true, 40u32, "Disk Image / VM"),
                                        "tar" => (true, 50u32, "Uncompressed Archive"),
                                        "exe" | "dll" | "pdb" | "bin" => (true, 45u32, "Binary / Executable"),
                                        _ => {
                                            if file_size >= 50 * 1024 * 1024
                                                && !matches!(
                                                    ext.as_str(),
                                                    "zip" | "7z" | "rar" | "gz" | "xz" | "bz2" | "mp4" | "mkv" | "jpg" | "jpeg" | "png" | "webp" | "mp3" | "aac"
                                                )
                                            {
                                                (true, 40u32, "Large File")
                                            } else {
                                                (false, 0u32, "")
                                            }
                                        }
                                    };

                                    if is_candidate {
                                        let savings = (file_size * ratio_pct as u64) / 100;
                                        results.push(crate::models::SpaceSaverItem {
                                            id: format!("file_{}", path_str),
                                            name,
                                            path: path_str,
                                            is_dir: false,
                                            original_size_bytes: file_size,
                                            estimated_compressed_bytes: file_size - savings,
                                            estimated_savings_bytes: savings,
                                            compression_ratio_pct: ratio_pct,
                                            category: category.to_string(),
                                            file_count: 1,
                                            is_selected: true,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }

    let evaluate_dir = |(path, path_str, name): (std::path::PathBuf, String, String)| -> Vec<crate::models::SpaceSaverItem> {
        let mut local = Vec::new();
        if current_depth >= min_folder_depth && current_depth <= 3 {
            let (dir_size, dir_files, has_protected) =
                measure_dir_for_space_saver(&path, 8, protected_lower);
            if dir_size >= 40 * 1024 * 1024 && dir_files > 3 && !has_protected {
                let ratio_pct = 50u32;
                let savings = (dir_size * ratio_pct as u64) / 100;
                local.push(crate::models::SpaceSaverItem {
                    id: format!("dir_{}", path_str),
                    name,
                    path: path_str,
                    is_dir: true,
                    original_size_bytes: dir_size,
                    estimated_compressed_bytes: dir_size - savings,
                    estimated_savings_bytes: savings,
                    compression_ratio_pct: ratio_pct,
                    category: "Bulky Folder".to_string(),
                    file_count: dir_files,
                    is_selected: true,
                });
                return local;
            }
            if dir_size < 15 * 1024 * 1024 {
                return local;
            }
        }
        find_space_saver_candidates(
            &path,
            min_folder_depth,
            max_depth,
            current_depth + 1,
            protected_lower,
            &mut local,
        );
        local
    };

    if current_depth <= 2 && subdirs_to_scan.len() > 1 {
        let par_items: Vec<crate::models::SpaceSaverItem> = subdirs_to_scan
            .into_par_iter()
            .flat_map(evaluate_dir)
            .collect();
        results.extend(par_items);
    } else {
        for sub in subdirs_to_scan {
            results.extend(evaluate_dir(sub));
        }
    }
}

#[cfg(not(windows))]
fn find_space_saver_candidates(
    root: &std::path::Path,
    min_folder_depth: usize,
    max_depth: usize,
    current_depth: usize,
    protected_lower: &[String],
    results: &mut Vec<crate::models::SpaceSaverItem>,
) {
    if current_depth > max_depth {
        return;
    }
    if !protected_lower.is_empty()
        && crate::deep_clean::path_matches_protected(&root.to_string_lossy(), protected_lower)
    {
        return;
    }

    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => return,
    };

    let mut subdirs_to_scan: Vec<(std::path::PathBuf, String, String)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let name_lower = name.to_lowercase();

        if name.starts_with('$')
            || name_lower == "system volume information"
            || name_lower == "windows"
            || name_lower == "programdata"
            || name_lower == "program files"
            || name_lower == "program files (x86)"
            || name_lower == "recovery"
            || name_lower == "appdata"
            || name_lower == "node_modules"
            || name_lower == ".git"
        {
            continue;
        }

        let path_str = path.to_string_lossy().to_string();
        if !protected_lower.is_empty()
            && crate::deep_clean::path_matches_protected(&path_str, protected_lower)
        {
            continue;
        }

        if meta.is_dir() {
            subdirs_to_scan.push((path, path_str, name));
        } else {
            let file_size = meta.len();
            if file_size >= 15 * 1024 * 1024 {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();

                let (is_candidate, ratio_pct, category) = match ext.as_str() {
                    "log" | "txt" | "json" | "xml" | "yaml" | "yml" => (true, 75u32, "Log / Text"),
                    "csv" | "sql" | "dump" | "bak" | "dat" | "db" => (true, 65u32, "Database / Dataset"),
                    "bmp" | "wav" | "raw" | "tga" | "psd" => (true, 60u32, "Uncompressed Media"),
                    "iso" | "vmdk" | "vdi" | "qcow2" | "img" => (true, 40u32, "Disk Image / VM"),
                    "tar" => (true, 50u32, "Uncompressed Archive"),
                    "exe" | "dll" | "pdb" | "bin" => (true, 45u32, "Binary / Executable"),
                    _ => {
                        if file_size >= 50 * 1024 * 1024
                            && !matches!(
                                ext.as_str(),
                                "zip" | "7z" | "rar" | "gz" | "xz" | "bz2" | "mp4" | "mkv" | "jpg" | "jpeg" | "png" | "webp" | "mp3" | "aac"
                            )
                        {
                            (true, 40u32, "Large File")
                        } else {
                            (false, 0u32, "")
                        }
                    }
                };

                if is_candidate {
                    let savings = (file_size * ratio_pct as u64) / 100;
                    results.push(crate::models::SpaceSaverItem {
                        id: format!("file_{}", path_str),
                        name,
                        path: path_str,
                        is_dir: false,
                        original_size_bytes: file_size,
                        estimated_compressed_bytes: file_size - savings,
                        estimated_savings_bytes: savings,
                        compression_ratio_pct: ratio_pct,
                        category: category.to_string(),
                        file_count: 1,
                        is_selected: true,
                    });
                }
            }
        }
    }

    let evaluate_dir = |(path, path_str, name): (std::path::PathBuf, String, String)| -> Vec<crate::models::SpaceSaverItem> {
        let mut local = Vec::new();
        if current_depth >= min_folder_depth && current_depth <= 3 {
            let (dir_size, dir_files, has_protected) =
                measure_dir_for_space_saver(&path, 8, protected_lower);
            if dir_size >= 40 * 1024 * 1024 && dir_files > 3 && !has_protected {
                let ratio_pct = 50u32;
                let savings = (dir_size * ratio_pct as u64) / 100;
                local.push(crate::models::SpaceSaverItem {
                    id: format!("dir_{}", path_str),
                    name,
                    path: path_str,
                    is_dir: true,
                    original_size_bytes: dir_size,
                    estimated_compressed_bytes: dir_size - savings,
                    estimated_savings_bytes: savings,
                    compression_ratio_pct: ratio_pct,
                    category: "Bulky Folder".to_string(),
                    file_count: dir_files,
                    is_selected: true,
                });
                return local;
            }
            if dir_size < 15 * 1024 * 1024 {
                return local;
            }
        }
        find_space_saver_candidates(
            &path,
            min_folder_depth,
            max_depth,
            current_depth + 1,
            protected_lower,
            &mut local,
        );
        local
    };

    if current_depth <= 1 && subdirs_to_scan.len() > 1 {
        let par_items: Vec<crate::models::SpaceSaverItem> = subdirs_to_scan
            .into_par_iter()
            .flat_map(evaluate_dir)
            .collect();
        results.extend(par_items);
    } else {
        for sub in subdirs_to_scan {
            results.extend(evaluate_dir(sub));
        }
    }
}

#[tauri::command]
pub async fn space_saver_scan(
    drive: String,
    protected_paths: Option<Vec<String>>,
) -> Result<crate::models::SpaceSaverResult, String> {
    let prot = crate::deep_clean::normalize_protected_rules(protected_paths);
    tauri::async_runtime::spawn_blocking(move || {
        let start_time = std::time::Instant::now();
        let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();

        let mut scan_roots: Vec<(std::path::PathBuf, usize, usize)> = Vec::new();
        if drive_letter == 'C' {
            let user_profile = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\Users\\Default".to_string());
            let up = std::path::PathBuf::from(&user_profile);
            for candidate in ["Downloads", "Documents", "Desktop", "Saved Games", "Videos", "Projects", "Personal Projects", "source", "dev"] {
                let p = up.join(candidate);
                if p.exists() {
                    scan_roots.push((p, 0, 4));
                }
            }
            let crash_dumps = std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\Users\\Default\\AppData\\Local".to_string())).join("CrashDumps");
            if crash_dumps.exists() {
                scan_roots.push((crash_dumps, 0, 2));
            }
        } else {
            scan_roots.push((std::path::PathBuf::from(format!("{}:\\", drive_letter)), 1, 3));
        }

        let mut all_items: Vec<crate::models::SpaceSaverItem> = scan_roots
            .into_par_iter()
            .flat_map(|(root, min_fd, max_d)| {
                let scoped = crate::deep_clean::scope_protected_rules(&prot, &root.to_string_lossy());
                let mut root_items = Vec::new();
                find_space_saver_candidates(&root, min_fd, max_d, 0, &scoped, &mut root_items);
                root_items
            })
            .collect();

        all_items.sort_by_key(|a| std::cmp::Reverse(a.estimated_savings_bytes));
        if all_items.len() > 100 {
            all_items.truncate(100);
        }

        let total_original_bytes = all_items.iter().map(|i| i.original_size_bytes).sum();
        let total_estimated_compressed_bytes = all_items.iter().map(|i| i.estimated_compressed_bytes).sum();
        let total_estimated_savings_bytes = all_items.iter().map(|i| i.estimated_savings_bytes).sum();
        let total_items = all_items.len();
        let elapsed_ms = start_time.elapsed().as_millis() as u64;

        Ok(crate::models::SpaceSaverResult {
            total_original_bytes,
            total_estimated_compressed_bytes,
            total_estimated_savings_bytes,
            total_items,
            items: all_items,
            elapsed_ms,
        })
    })
    .await
    .map_err(|e| format!("Space saver scan failed: {}", e))?
}

fn add_dir_to_zip<W: std::io::Write + std::io::Seek>(
    writer: &mut zip::ZipWriter<W>,
    base_prefix: &str,
    dir: &std::path::Path,
    options: zip::write::SimpleFileOptions,
) -> Result<(), String> {
    writer
        .add_directory(format!("{}/", base_prefix), options)
        .map_err(|e| e.to_string())?;

    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let ep = entry.path();
        if is_reparse_or_symlink(&ep) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let entry_name = format!("{}/{}", base_prefix, name);
        let Ok(meta) = std::fs::symlink_metadata(&ep) else {
            continue;
        };
        if meta.is_dir() {
            add_dir_to_zip(writer, &entry_name, &ep, options)?;
        } else if meta.is_file() {
            writer
                .start_file(&entry_name, options)
                .map_err(|e| e.to_string())?;
            let mut src_file = std::fs::File::open(&ep).map_err(|e| e.to_string())?;
            std::io::copy(&mut src_file, writer).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn create_zip_archive(src: &std::path::Path, zip_dest: &std::path::Path) -> Result<(), String> {
    let out_file = std::fs::File::create(zip_dest).map_err(|e| e.to_string())?;
    let buf = std::io::BufWriter::new(out_file);
    let mut writer = zip::ZipWriter::new(buf);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);

    let root_name = src
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive");

    let write_res = if src.is_dir() {
        add_dir_to_zip(&mut writer, root_name, src, options)
    } else {
        writer
            .start_file(root_name, options)
            .map_err(|e| e.to_string())
            .and_then(|_| {
                let mut src_file = std::fs::File::open(src).map_err(|e| e.to_string())?;
                std::io::copy(&mut src_file, &mut writer)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
    };

    if let Err(err) = write_res {
        drop(writer);
        let _ = std::fs::remove_file(zip_dest);
        return Err(err);
    }

    if let Err(err) = writer.finish() {
        let _ = std::fs::remove_file(zip_dest);
        return Err(err.to_string());
    }

    Ok(())
}

#[tauri::command]
pub async fn space_saver_compress(
    app: AppHandle,
    state: State<'_, AppState>,
    options: crate::models::SpaceSaverCompressOptions,
) -> Result<crate::models::SpaceSaverCompressResult, String> {
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;

            let prot_lower = crate::deep_clean::normalize_protected_rules(
                if options.protected_paths.is_empty() {
                    None
                } else {
                    Some(options.protected_paths.clone())
                },
            );
            let mut processed_count = 0usize;
            let mut original_bytes = 0u64;
            let mut final_bytes = 0u64;
            let mut freed_bytes = 0u64;
            let mut recycled_paths: Vec<String> = Vec::new();
            let mut created_zip_paths: Vec<String> = Vec::new();

            for path_str in &options.paths {
                let p = std::path::Path::new(path_str);
                let Ok(meta) = std::fs::symlink_metadata(p) else {
                    continue;
                };
                if is_reparse_or_symlink(p)
                    || crate::deep_clean::path_matches_protected(path_str, &prot_lower)
                {
                    continue;
                }

                let is_dir = meta.is_dir();
                if is_dir && dir_contains_protected(p, 32, &prot_lower) {
                    continue;
                }
                let orig_sz = if is_dir {
                    let (sz, _) = get_dir_size_and_count_recursive(p);
                    sz
                } else {
                    meta.len()
                };

                if options.mode == "zip" {
                    let parent = p.parent().unwrap_or(std::path::Path::new("."));
                    // Preserve dots inside folder names (e.g. v1.2.3 -> v1.2.3.zip), only strip extension on files
                    let base_name = if is_dir {
                        p.file_name().and_then(|s| s.to_str()).unwrap_or("archive")
                    } else {
                        p.file_stem().and_then(|s| s.to_str()).unwrap_or("archive")
                    };
                    let zip_dest = resolve_unique_zip_path(parent, base_name);

                    let zip_str = zip_dest.to_string_lossy().to_string();
                    let success = create_zip_archive(p, &zip_dest).is_ok() && zip_dest.exists();

                    if success {
                        let zip_len = zip_dest.metadata().map(|m| m.len()).unwrap_or(0);
                        original_bytes += orig_sz;
                        final_bytes += zip_len;
                        processed_count += 1;
                        created_zip_paths.push(zip_str);

                        if options.remove_original {
                            if move_path_to_trash(path_str).is_ok() {
                                recycled_paths.push(path_str.clone());
                                freed_bytes += orig_sz.saturating_sub(zip_len);
                            }
                        }
                    }
                } else if options.mode == "compact" {
                    let mut cmd = std::process::Command::new("compact.exe");
                    cmd.creation_flags(CREATE_NO_WINDOW);
                    if is_dir {
                        cmd.current_dir(p).args(["/C", "/S", "/I", "/EXE:LZX", "*"]);
                    } else {
                        cmd.args(["/C", "/EXE:LZX", path_str]);
                    }

                    if let Ok(st) = cmd.status() {
                        if st.success() {
                            processed_count += 1;
                            original_bytes += orig_sz;
                            let estimated_compressed = (orig_sz * 55) / 100;
                            final_bytes += estimated_compressed;
                            freed_bytes += orig_sz.saturating_sub(estimated_compressed);
                        }
                    }
                }
            }

            let mode_label = if options.mode == "zip" { "ZIP Archive" } else { "NTFS LZX Compression" };
            let message = if processed_count == 0 {
                format!("No items could be compressed using {}. Check folder permissions or if files are in use.", mode_label)
            } else if options.remove_original && options.mode == "zip" {
                if recycled_paths.len() == processed_count {
                    format!("Successfully created {} {} archive(s) and moved originals to Recycle Bin.", processed_count, mode_label)
                } else if recycled_paths.is_empty() {
                    format!("Created {} {} archive(s), but original files could not be moved to Recycle Bin (in use or locked).", processed_count, mode_label)
                } else {
                    format!("Created {} {} archive(s); moved {} original(s) to Recycle Bin ({} locked/kept).", processed_count, mode_label, recycled_paths.len(), processed_count - recycled_paths.len())
                }
            } else {
                format!("Successfully processed {} item(s) using {}.", processed_count, mode_label)
            };

            let res = crate::models::SpaceSaverCompressResult {
                success: processed_count > 0,
                processed_count,
                original_bytes,
                final_bytes,
                freed_bytes,
                message,
            };
            (res, recycled_paths, created_zip_paths)
        }
        #[cfg(not(windows))]
        {
            let _ = options;
            let res = crate::models::SpaceSaverCompressResult {
                success: false,
                processed_count: 0,
                original_bytes: 0,
                final_bytes: 0,
                freed_bytes: 0,
                message: "Compression is only supported on Windows.".to_string(),
            };
            (res, Vec::new(), Vec::new())
        }
    })
    .await
    .map_err(|e| format!("Space saver compress failed: {}", e))?;

    let (res, recycled_paths, created_zip_paths) = outcome;

    if !recycled_paths.is_empty() || !created_zip_paths.is_empty() {
        crate::tree_sync::apply_tree_changes_and_emit(
            &app,
            &state,
            &recycled_paths,
            &created_zip_paths,
        );
    } else if res.processed_count > 0 {
        let _ = tauri::Emitter::emit(&app, "drives-updated", ());
    }

    Ok(res)
}

#[tauri::command]
pub async fn pick_folder(window: tauri::Window) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || {
            use std::ffi::OsString;
            use std::os::windows::ffi::{OsStrExt, OsStringExt};
            use windows_sys::Win32::UI::Shell::{
                SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_NONEWFOLDERBUTTON,
                BIF_RETURNONLYFSDIRS, BROWSEINFOW,
            };
            #[link(name = "ole32")]
            extern "system" {
                fn CoTaskMemFree(pv: *const core::ffi::c_void);
            }

            let hwnd_ptr: usize = window.hwnd().map(|h| h.0 as usize).unwrap_or(0);
            let (tx, rx) = std::sync::mpsc::channel();

            window
                .run_on_main_thread(move || {
                    let title: Vec<u16> = std::ffi::OsStr::new("Select a folder to protect in Spydsk")
                        .encode_wide()
                        .chain(std::iter::once(0))
                        .collect();
                    let mut display_buf = [0u16; 260];

                    let mut bi: BROWSEINFOW = unsafe { std::mem::zeroed() };
                    bi.hwndOwner = hwnd_ptr as _;
                    bi.pszDisplayName = display_buf.as_mut_ptr();
                    bi.lpszTitle = title.as_ptr();
                    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_NONEWFOLDERBUTTON;

                    let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
                    if pidl.is_null() {
                        let _ = tx.send(None);
                        return;
                    }

                    let mut path_buf = [0u16; 1024];
                    let ok = unsafe { SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) };
                    unsafe {
                        CoTaskMemFree(pidl as *const core::ffi::c_void);
                    }
                    if ok != 0 {
                        let len = path_buf.iter().position(|&c| c == 0).unwrap_or(0);
                        let selected = OsString::from_wide(&path_buf[..len])
                            .to_string_lossy()
                            .to_string();
                        let _ = tx.send(if selected.is_empty() { None } else { Some(selected) });
                    } else {
                        let _ = tx.send(None);
                    }
                })
                .map_err(|e| e.to_string())?;

            rx.recv().map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("Folder picker failed: {}", e))?
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_nodes_search_finds_nested_small_files_and_dirs() {
        let mut nodes = vec![FileNode {
            id: 0,
            parent_id: None,
            name: "C:\\".into(),
            path: "C:\\".into(),
            size: 100_000,
            is_dir: true,
            file_count: 3,
            dir_count: 1,
            children: vec![1, 2],
            extension: None,
            modified: 0,
        }];
        nodes.push(FileNode {
            id: 1,
            parent_id: Some(0),
            name: "Projects".into(),
            path: "C:\\Projects".into(),
            size: 10_000,
            is_dir: true,
            file_count: 2,
            dir_count: 0,
            children: vec![3],
            extension: None,
            modified: 0,
        });
        nodes.push(FileNode {
            id: 2,
            parent_id: Some(0),
            name: "huge_movie.mkv".into(),
            path: "C:\\huge_movie.mkv".into(),
            size: 90_000,
            is_dir: false,
            file_count: 1,
            dir_count: 0,
            children: vec![],
            extension: Some("mkv".into()),
            modified: 0,
        });
        nodes.push(FileNode {
            id: 3,
            parent_id: Some(1),
            name: "annual_report.pdf".into(),
            path: "C:\\Projects\\annual_report.pdf".into(),
            size: 1_500,
            is_dir: false,
            file_count: 1,
            dir_count: 0,
            children: vec![],
            extension: Some("pdf".into()),
            modified: 0,
        });

        // Search files only, limit = 1 (still finds annual_report.pdf below huge_movie.mkv!)
        let files_only = filter_nodes_for_view(
            &nodes,
            0,
            100_000,
            None,
            None,
            None,
            Some("report".into()),
            Some(false),
            Some(1),
        );
        assert_eq!(files_only.len(), 1);
        assert_eq!(files_only[0].name, "annual_report.pdf");

        // Search with include_dirs = true finds folder "Projects"
        let with_dirs = filter_nodes_for_view(
            &nodes,
            0,
            100_000,
            None,
            None,
            None,
            Some("proj".into()),
            Some(true),
            Some(50),
        );
        assert_eq!(with_dirs.len(), 1);
        assert!(with_dirs[0].is_dir);
        assert_eq!(with_dirs[0].path, "C:\\Projects");
    }

    #[test]
    fn resolve_unique_copy_and_folder_copy_work_without_overwrite() {
        let temp = std::env::temp_dir().join(format!("spydsk_copy_test_{}", std::process::id()));
        let src_dir = temp.join("FolderA");
        let dest_dir = temp.join("Dest");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dest_dir).unwrap();
        std::fs::write(src_dir.join("note.txt"), b"hello").unwrap();

        // First copy target is FolderA; simulate collision by creating FolderA then resolving copy
        let first = dest_dir.join("FolderA");
        copy_dir_recursive(&src_dir, &first).unwrap();
        assert!(first.join("note.txt").exists());

        let second = resolve_unique_copy_path(&dest_dir, std::ffi::OsStr::new("FolderA"), true);
        assert_eq!(second.file_name().unwrap().to_str().unwrap(), "FolderA - Copy");
        copy_dir_recursive(&src_dir, &second).unwrap();
        assert!(second.join("note.txt").exists());

        // File copy naming with extension
        let file_dest = temp.join("Files");
        std::fs::create_dir_all(&file_dest).unwrap();
        std::fs::write(file_dest.join("doc.pdf"), b"1").unwrap();
        let next_file = resolve_unique_copy_path(&file_dest, std::ffi::OsStr::new("doc.pdf"), false);
        assert_eq!(next_file.file_name().unwrap().to_str().unwrap(), "doc - Copy.pdf");

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn create_zip_archive_bundles_folder_pure_rust() {
        let temp = std::env::temp_dir().join(format!("spydsk_zip_test_{}", std::process::id()));
        let folder = temp.join("v1.2.3");
        let sub = folder.join("nested");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("data.txt"), b"hello spydsk zip world").unwrap();

        let out_zip = temp.join("v1.2.3.zip");
        create_zip_archive(&folder, &out_zip).expect("create_zip_archive should succeed");
        assert!(out_zip.exists());

        let file = std::fs::File::open(&out_zip).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut entry = archive.by_name("v1.2.3/nested/data.txt").unwrap();
        let mut content = String::new();
        std::io::Read::read_to_string(&mut entry, &mut content).unwrap();
        assert_eq!(content, "hello spydsk zip world");

        drop(entry);
        drop(archive);
        let _ = std::fs::remove_dir_all(&temp);
    }
}
