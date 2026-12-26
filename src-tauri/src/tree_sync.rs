use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::{normalize_drive_key, AppState, CategoryCache};
use crate::fast_scanner::{get_category_and_color, ScanState};
use crate::models::{ExtensionStat, FileNode, ScanSummary};

#[derive(Clone, Debug, Serialize)]
pub struct ScanTreeUpdatedPayload {
    pub drive_key: String,
    pub summary: ScanSummary,
    pub removed_paths: Vec<String>,
}

pub struct SyncTracker {
    pub tracked_paths: Mutex<VecDeque<String>>,
    pub pending_deleted_paths: Mutex<HashMap<String, HashSet<String>>>,
    pub watched_drives: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub is_reconciling: AtomicBool,
}

impl SyncTracker {
    pub fn new() -> Self {
        Self {
            tracked_paths: Mutex::new(VecDeque::with_capacity(512)),
            pending_deleted_paths: Mutex::new(HashMap::new()),
            watched_drives: Mutex::new(HashMap::new()),
            is_reconciling: AtomicBool::new(false),
        }
    }

    pub fn record_path(&self, raw_path: &str) {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(mut q) = self.tracked_paths.lock() else {
            return;
        };

        let mut push_unique = |p: String| {
            let norm = normalize_node_path(&p);
            if norm.is_empty() {
                return;
            }
            if !q.iter().any(|existing| normalize_node_path(existing) == norm) {
                if q.len() >= 500 {
                    q.pop_front();
                }
                q.push_back(p);
            }
        };

        push_unique(trimmed.to_string());
        if let Some(parent) = Path::new(trimmed).parent() {
            if let Some(parent_str) = parent.to_str() {
                // Avoid tracking drive root itself as a removable entity, track subfolders
                if normalize_drive_key(parent_str) != normalize_node_path(parent_str) {
                    push_unique(parent_str.to_string());
                }
            }
        }
    }
}

impl Default for SyncTracker {
    fn default() -> Self {
        Self::new()
    }
}

pub fn normalize_node_path(path: &str) -> String {
    let replaced = path.trim().replace('/', "\\").to_lowercase();
    if replaced.len() <= 3 && replaced.ends_with(":\\") {
        return replaced;
    }
    let trimmed = replaced.trim_end_matches('\\').to_string();
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{}\\", trimmed)
    } else {
        trimmed
    }
}

fn build_summary(state: &ScanState) -> ScanSummary {
    ScanSummary {
        root_id: state.root_id,
        root_path: state.root_path.clone(),
        total_files: state.total_files,
        total_dirs: state.total_dirs,
        total_bytes: state.total_bytes,
        elapsed_ms: state.elapsed_ms,
    }
}

/// Surgically removes `target_paths` (and their subtrees) from `ScanState`,
/// subtracting size, file count, directory count, and extension stats cleanly up to `root_id`.
pub fn prune_paths_from_scan_state(
    state: &mut ScanState,
    category_cache: &CategoryCache,
    target_paths: &[String],
) -> Option<(ScanSummary, Vec<String>)> {
    if state.nodes.is_empty() || target_paths.is_empty() {
        return None;
    }

    let target_set: HashSet<String> = target_paths
        .iter()
        .map(|p| normalize_node_path(p))
        .filter(|p| !p.is_empty())
        .collect();

    if target_set.is_empty() {
        return None;
    }

    let n = state.nodes.len();
    let mut matched_ids: Vec<usize> = Vec::new();
    let mut matched_set: HashSet<usize> = HashSet::new();

    for id in 0..n {
        if id == state.root_id {
            continue;
        }
        let node = &state.nodes[id];
        if node.path.is_empty() {
            continue;
        }
        if target_set.contains(&normalize_node_path(&node.path)) {
            matched_ids.push(id);
            matched_set.insert(id);
        }
    }

    if matched_ids.is_empty() {
        return None;
    }

    // Deduplicate nested matches: skip any node that already has an ancestor in matched_set.
    let top_ids: Vec<usize> = matched_ids
        .into_iter()
        .filter(|&id| {
            let mut cur = state.nodes[id].parent_id;
            while let Some(pid) = cur {
                if matched_set.contains(&pid) {
                    return false;
                }
                if pid >= n || pid == state.root_id {
                    break;
                }
                cur = state.nodes[pid].parent_id;
            }
            true
        })
        .collect();

    let mut ext_deltas: HashMap<String, (u64, usize)> = HashMap::new();
    let mut pruned_paths = Vec::with_capacity(top_ids.len());

    for id in top_ids {
        let is_dir = state.nodes[id].is_dir;
        let removed_bytes = state.nodes[id].size;
        let removed_files = if is_dir {
            state.nodes[id].file_count as u64
        } else {
            1
        };
        let removed_dirs = if is_dir {
            state.nodes[id].dir_count as u64 + 1
        } else {
            0
        };
        let parent_id = state.nodes[id].parent_id;
        pruned_paths.push(state.nodes[id].path.clone());

        // Traverse subtree to record extension stat deductions and tombstone nodes
        let mut stack = vec![id];
        while let Some(curr) = stack.pop() {
            if curr >= n {
                continue;
            }
            if state.nodes[curr].is_dir {
                let children = std::mem::take(&mut state.nodes[curr].children);
                for child_id in children {
                    stack.push(child_id);
                }
            } else if let Some(ref ext) = state.nodes[curr].extension {
                let entry = ext_deltas.entry(ext.clone()).or_insert((0, 0));
                entry.0 += state.nodes[curr].size;
                entry.1 += 1;
            }
            state.nodes[curr].size = 0;
            state.nodes[curr].file_count = 0;
            state.nodes[curr].dir_count = 0;
            state.nodes[curr].children.clear();
            state.nodes[curr].name.clear();
            state.nodes[curr].path.clear();
            state.nodes[curr].extension = None;
        }

        // Unlink from immediate parent's children vec
        if let Some(pid) = parent_id {
            if pid < n {
                state.nodes[pid].children.retain(|&c| c != id);
            }
        }

        // Propagate deltas upward to root_id
        let mut cur_parent = parent_id;
        while let Some(pid) = cur_parent {
            if pid >= n {
                break;
            }
            state.nodes[pid].size = state.nodes[pid].size.saturating_sub(removed_bytes);
            state.nodes[pid].file_count = state.nodes[pid]
                .file_count
                .saturating_sub(removed_files as u32);
            state.nodes[pid].dir_count = state.nodes[pid]
                .dir_count
                .saturating_sub(removed_dirs as u32);
            if pid == state.root_id {
                break;
            }
            cur_parent = state.nodes[pid].parent_id;
        }

        state.total_bytes = state.total_bytes.saturating_sub(removed_bytes);
        state.total_files = state.total_files.saturating_sub(removed_files);
        state.total_dirs = state.total_dirs.saturating_sub(removed_dirs);
    }

    if !ext_deltas.is_empty() {
        for stat in &mut state.extension_stats {
            if let Some((b_sub, c_sub)) = ext_deltas.get(&stat.extension) {
                stat.total_size = stat.total_size.saturating_sub(*b_sub);
                stat.file_count = stat.file_count.saturating_sub(*c_sub);
            }
        }
        state.extension_stats.retain(|s| s.file_count > 0);
        state
            .extension_stats
            .sort_unstable_by_key(|s| std::cmp::Reverse(s.total_size));
    }

    // Recompute extension percentages even when pruned items had no file extension
    let total_f = state.total_bytes.max(1) as f64;
    for stat in &mut state.extension_stats {
        stat.percentage = (stat.total_size as f64 / total_f) * 100.0;
    }

    if let Ok(mut cat_cache) = category_cache.write() {
        cat_cache.clear();
    }

    Some((build_summary(state), pruned_paths))
}

fn unix_modified_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn find_or_create_parent_dir(
    state: &mut ScanState,
    path_to_id: &mut HashMap<String, usize>,
    dir_path: &Path,
) -> Option<usize> {
    let dir_str = dir_path.to_string_lossy().to_string();
    let norm = normalize_node_path(&dir_str);
    if norm.is_empty() {
        return None;
    }

    if let Some(&id) = path_to_id.get(&norm) {
        if id < state.nodes.len() && state.nodes[id].is_dir {
            return Some(id);
        }
        return None;
    }

    let root_norm = normalize_node_path(&state.root_path);
    if norm == root_norm {
        return Some(state.root_id);
    }

    let parent_path = dir_path.parent()?;
    let parent_id = find_or_create_parent_dir(state, path_to_id, parent_path)?;

    let new_id = state.nodes.len();
    let name = dir_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| dir_str.clone());
    let mod_time = std::fs::metadata(dir_path)
        .map(|m| unix_modified_secs(&m))
        .unwrap_or(0);

    state.nodes.push(FileNode {
        id: new_id,
        parent_id: Some(parent_id),
        name,
        path: dir_str,
        size: 0,
        is_dir: true,
        file_count: 0,
        dir_count: 0,
        children: Vec::new(),
        extension: None,
        modified: mod_time,
    });
    state.nodes[parent_id].children.push(new_id);
    path_to_id.insert(norm, new_id);

    // Count newly created intermediate directory in ancestors & total_dirs
    let mut cur = Some(parent_id);
    while let Some(pid) = cur {
        if pid >= state.nodes.len() {
            break;
        }
        state.nodes[pid].dir_count = state.nodes[pid].dir_count.saturating_add(1);
        if pid == state.root_id {
            break;
        }
        cur = state.nodes[pid].parent_id;
    }
    state.total_dirs = state.total_dirs.saturating_add(1);

    Some(new_id)
}

fn insert_disk_subtree(
    state: &mut ScanState,
    path_to_id: &mut HashMap<String, usize>,
    ext_additions: &mut HashMap<String, (u64, usize)>,
    parent_id: usize,
    disk_path: &Path,
) -> (u64, u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(disk_path) else {
        return (0, 0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0, 0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & 0x400) != 0 {
            return (0, 0, 0);
        }
    }

    let full_str = disk_path.to_string_lossy().to_string();
    let norm = normalize_node_path(&full_str);
    let name = disk_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| full_str.clone());
    let modified = unix_modified_secs(&meta);

    if meta.is_dir() {
        let dir_id = state.nodes.len();
        state.nodes.push(FileNode {
            id: dir_id,
            parent_id: Some(parent_id),
            name,
            path: full_str,
            size: 0,
            is_dir: true,
            file_count: 0,
            dir_count: 0,
            children: Vec::new(),
            extension: None,
            modified,
        });
        state.nodes[parent_id].children.push(dir_id);
        path_to_id.insert(norm, dir_id);

        let mut dir_bytes = 0u64;
        let mut dir_files = 0u64;
        let mut desc_dirs = 0u64;

        if let Ok(entries) = std::fs::read_dir(disk_path) {
            for entry in entries.flatten() {
                let child_path = entry.path();
                let (cb, cf, cd) =
                    insert_disk_subtree(state, path_to_id, ext_additions, dir_id, &child_path);
                dir_bytes += cb;
                dir_files += cf;
                desc_dirs += cd;
            }
        }

        state.nodes[dir_id].size = dir_bytes;
        state.nodes[dir_id].file_count = dir_files as u32;
        state.nodes[dir_id].dir_count = desc_dirs as u32;

        let mut dir_children = std::mem::take(&mut state.nodes[dir_id].children);
        dir_children.sort_by(|&a, &b| state.nodes[b].size.cmp(&state.nodes[a].size));
        state.nodes[dir_id].children = dir_children;

        // Caller expects +1 dir for `dir_id` itself
        (dir_bytes, dir_files, desc_dirs + 1)
    } else if meta.is_file() {
        let file_size = meta.len();
        let ext = disk_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .filter(|e| !e.is_empty());

        if let Some(ref e) = ext {
            let entry = ext_additions.entry(e.clone()).or_insert((0, 0));
            entry.0 += file_size;
            entry.1 += 1;
        }

        let file_id = state.nodes.len();
        state.nodes.push(FileNode {
            id: file_id,
            parent_id: Some(parent_id),
            name,
            path: full_str,
            size: file_size,
            is_dir: false,
            file_count: 1,
            dir_count: 0,
            children: Vec::new(),
            extension: ext,
            modified,
        });
        state.nodes[parent_id].children.push(file_id);
        path_to_id.insert(norm, file_id);

        (file_size, 1, 0)
    } else {
        (0, 0, 0)
    }
}

pub fn cache_owns_path(cache_key: &str, path: &str) -> bool {
    let norm_cache = normalize_node_path(cache_key);
    let norm_path = normalize_node_path(path);
    if norm_cache.is_empty() || norm_path.is_empty() {
        return false;
    }
    if norm_path == norm_cache {
        return true;
    }
    if norm_cache.ends_with('\\') {
        norm_path.starts_with(&norm_cache)
    } else {
        norm_path.starts_with(&format!("{}\\", norm_cache))
    }
}

pub fn is_definitely_missing_on_disk(path: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            GetLastError, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        };
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs != INVALID_FILE_ATTRIBUTES {
            return false;
        }
        let err = unsafe { GetLastError() };
        err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND
    }
    #[cfg(not(windows))]
    {
        !Path::new(path).exists()
    }
}

/// Inserts or updates `target_paths` from disk into `ScanState` (replacing any stale entries
/// at those paths), updating parent sizes/counts, extension stats, and `ScanSummary`.
pub fn upsert_paths_into_scan_state(
    state: &mut ScanState,
    category_cache: &CategoryCache,
    target_paths: &[String],
) -> Option<ScanSummary> {
    if state.nodes.is_empty() || target_paths.is_empty() {
        return None;
    }

    // Deduplicate paths and remove nested children when an ancestor is already present
    let mut seen_norm: HashSet<String> = HashSet::new();
    let mut deduped: Vec<(String, String)> = Vec::new();
    for p in target_paths {
        let norm = normalize_node_path(p);
        if !norm.is_empty() && Path::new(p).exists() && seen_norm.insert(norm.clone()) {
            deduped.push((p.clone(), norm));
        }
    }
    // Sort shortest normalized paths first so parent directories precede their descendants
    deduped.sort_by_key(|(_, norm)| norm.len());

    let mut accepted_norms: Vec<String> = Vec::with_capacity(deduped.len());
    let mut existing_targets: Vec<String> = Vec::with_capacity(deduped.len());
    for (raw, norm) in deduped {
        let covered_by_parent = accepted_norms.iter().any(|p| {
            if p.ends_with('\\') {
                norm.starts_with(p)
            } else {
                norm.starts_with(&format!("{}\\", p))
            }
        });
        if !covered_by_parent {
            accepted_norms.push(norm);
            existing_targets.push(raw);
        }
    }

    if existing_targets.is_empty() {
        return None;
    }

    let root_norm = normalize_node_path(&state.root_path);
    if !root_norm.is_empty() && existing_targets.iter().any(|p| normalize_node_path(p) == root_norm) {
        let root_id = state.root_id;
        let root_path_buf = Path::new(&state.root_path).to_path_buf();
        if root_id < state.nodes.len() && root_path_buf.exists() {
            for idx in 0..state.nodes.len() {
                if idx != root_id {
                    state.nodes[idx].size = 0;
                    state.nodes[idx].file_count = 0;
                    state.nodes[idx].dir_count = 0;
                    state.nodes[idx].children.clear();
                    state.nodes[idx].name.clear();
                    state.nodes[idx].path.clear();
                    state.nodes[idx].extension = None;
                }
            }
            state.nodes[root_id].children.clear();
            state.nodes[root_id].size = 0;
            state.nodes[root_id].file_count = 0;
            state.nodes[root_id].dir_count = 0;
            state.total_bytes = 0;
            state.total_files = 0;
            state.total_dirs = 0;
            state.extension_stats.clear();

            let mut path_to_id: HashMap<String, usize> = HashMap::new();
            path_to_id.insert(root_norm, root_id);
            let mut ext_additions: HashMap<String, (u64, usize)> = HashMap::new();

            if let Ok(entries) = std::fs::read_dir(&root_path_buf) {
                for entry in entries.flatten() {
                    let child_path = entry.path();
                    let (cb, cf, cd) = insert_disk_subtree(
                        state,
                        &mut path_to_id,
                        &mut ext_additions,
                        root_id,
                        &child_path,
                    );
                    state.nodes[root_id].size = state.nodes[root_id].size.saturating_add(cb);
                    state.nodes[root_id].file_count =
                        state.nodes[root_id].file_count.saturating_add(cf as u32);
                    state.nodes[root_id].dir_count =
                        state.nodes[root_id].dir_count.saturating_add(cd as u32);
                    state.total_bytes = state.total_bytes.saturating_add(cb);
                    state.total_files = state.total_files.saturating_add(cf);
                    state.total_dirs = state.total_dirs.saturating_add(cd);
                }
            }

            let mut children = std::mem::take(&mut state.nodes[root_id].children);
            children.sort_by(|&a, &b| state.nodes[b].size.cmp(&state.nodes[a].size));
            state.nodes[root_id].children = children;

            let total_f = state.total_bytes.max(1) as f64;
            for (ext, (bytes, count)) in ext_additions {
                let (cat, col) = get_category_and_color(&ext);
                let pct = (bytes as f64 / total_f) * 100.0;
                state.extension_stats.push(ExtensionStat {
                    extension: ext,
                    category: cat.to_string(),
                    color: col.to_string(),
                    total_size: bytes,
                    file_count: count,
                    percentage: pct,
                });
            }
            state
                .extension_stats
                .sort_unstable_by_key(|s| std::cmp::Reverse(s.total_size));

            if let Ok(mut cat_cache) = category_cache.write() {
                cat_cache.clear();
            }
            return Some(build_summary(state));
        }
    }

    let pruned_res = prune_paths_from_scan_state(state, category_cache, &existing_targets);

    let mut path_to_id: HashMap<String, usize> = HashMap::with_capacity(state.nodes.len());
    for node in &state.nodes {
        if !node.path.is_empty() {
            path_to_id.insert(normalize_node_path(&node.path), node.id);
        }
    }

    let mut ext_additions: HashMap<String, (u64, usize)> = HashMap::new();
    let mut added_any = false;
    let mut modified_parents: HashSet<usize> = HashSet::new();

    for raw in existing_targets {
        let p = Path::new(&raw);
        let Some(parent_path) = p.parent() else {
            continue;
        };
        let Some(parent_id) = find_or_create_parent_dir(state, &mut path_to_id, parent_path) else {
            continue;
        };

        let (added_bytes, added_files, added_dirs) =
            insert_disk_subtree(state, &mut path_to_id, &mut ext_additions, parent_id, p);

        if added_bytes == 0 && added_files == 0 && added_dirs == 0 {
            continue;
        }
        added_any = true;
        modified_parents.insert(parent_id);

        let mut cur = Some(parent_id);
        while let Some(pid) = cur {
            if pid >= state.nodes.len() {
                break;
            }
            state.nodes[pid].size = state.nodes[pid].size.saturating_add(added_bytes);
            state.nodes[pid].file_count = state.nodes[pid]
                .file_count
                .saturating_add(added_files as u32);
            state.nodes[pid].dir_count = state.nodes[pid]
                .dir_count
                .saturating_add(added_dirs as u32);
            if pid == state.root_id {
                break;
            }
            cur = state.nodes[pid].parent_id;
        }

        state.total_bytes = state.total_bytes.saturating_add(added_bytes);
        state.total_files = state.total_files.saturating_add(added_files);
        state.total_dirs = state.total_dirs.saturating_add(added_dirs);
    }

    for pid in modified_parents {
        if pid < state.nodes.len() {
            let mut ch = std::mem::take(&mut state.nodes[pid].children);
            ch.sort_by(|&a, &b| state.nodes[b].size.cmp(&state.nodes[a].size));
            state.nodes[pid].children = ch;
        }
    }

    if !added_any {
        return pruned_res.map(|(s, _)| s);
    }

    if !ext_additions.is_empty() {
        for (ext, (bytes, count)) in ext_additions {
            if let Some(stat) = state
                .extension_stats
                .iter_mut()
                .find(|s| s.extension == ext)
            {
                stat.total_size = stat.total_size.saturating_add(bytes);
                stat.file_count = stat.file_count.saturating_add(count);
            } else {
                let (cat, col) = get_category_and_color(&ext);
                state.extension_stats.push(ExtensionStat {
                    extension: ext,
                    category: cat.to_string(),
                    color: col.to_string(),
                    total_size: bytes,
                    file_count: count,
                    percentage: 0.0,
                });
            }
        }
        let total_f = state.total_bytes.max(1) as f64;
        for stat in &mut state.extension_stats {
            stat.percentage = (stat.total_size as f64 / total_f) * 100.0;
        }
        state
            .extension_stats
            .sort_unstable_by_key(|s| std::cmp::Reverse(s.total_size));
    } else {
        let total_f = state.total_bytes.max(1) as f64;
        for stat in &mut state.extension_stats {
            stat.percentage = (stat.total_size as f64 / total_f) * 100.0;
        }
    }

    if let Ok(mut cat_cache) = category_cache.write() {
        cat_cache.clear();
    }

    Some(build_summary(state))
}

/// Applies batched prunes and disk-upserts across cached drives, updating summaries
/// and emitting `scan-tree-updated` + `drives-updated` to the frontend.
pub fn apply_tree_changes_and_emit(
    app: &AppHandle,
    state: &AppState,
    pruned_paths: &[String],
    upserted_paths: &[String],
) -> bool {
    if pruned_paths.is_empty() && upserted_paths.is_empty() {
        return false;
    }

    let mut updated_summaries: Vec<(String, ScanSummary, Vec<String>)> = Vec::new();

    if let Ok(mut caches) = state.drive_caches.write() {
        for (cache_key, cache) in caches.iter_mut() {
            let to_prune: Vec<String> = pruned_paths
                .iter()
                .filter(|p| cache_owns_path(cache_key, p))
                .cloned()
                .collect();
            let to_upsert: Vec<String> = upserted_paths
                .iter()
                .filter(|p| cache_owns_path(cache_key, p))
                .cloned()
                .collect();

            if to_prune.is_empty() && to_upsert.is_empty() {
                continue;
            }

            if let Ok(mut scan_guard) = cache.scan_state.write() {
                let mut drive_changed = false;
                let mut removed_for_drive = Vec::new();
                let mut latest_summary = None;

                if !to_prune.is_empty() {
                    if let Some((sum, pruned)) = prune_paths_from_scan_state(
                        &mut scan_guard,
                        &cache.category_tree_cache,
                        &to_prune,
                    ) {
                        drive_changed = true;
                        removed_for_drive = pruned;
                        latest_summary = Some(sum);
                    }
                }

                if !to_upsert.is_empty() {
                    if let Some(sum) = upsert_paths_into_scan_state(
                        &mut scan_guard,
                        &cache.category_tree_cache,
                        &to_upsert,
                    ) {
                        drive_changed = true;
                        latest_summary = Some(sum);
                    }
                }

                if drive_changed {
                    if let Some(sum) = latest_summary {
                        cache.summary = sum.clone();
                        updated_summaries.push((cache_key.clone(), sum, removed_for_drive));
                    }
                }
            }
        }
    }

    if !updated_summaries.is_empty() {
        for (drive_key, new_summary, removed_paths) in updated_summaries {
            let payload = ScanTreeUpdatedPayload {
                drive_key,
                summary: new_summary,
                removed_paths,
            };
            let _ = app.emit("scan-tree-updated", payload);
        }
        let _ = app.emit("drives-updated", ());
        true
    } else {
        false
    }
}

/// Convenience wrapper for removal-only updates.
pub fn apply_prune_and_emit(app: &AppHandle, state: &AppState, paths: &[String]) -> bool {
    apply_tree_changes_and_emit(app, state, paths, &[])
}

/// Partition `touched_paths` into removed (`!exists()`) and surviving (`exists()`) paths
/// so partial purges (e.g. locked files or excluded metadata) accurately re-sync rather than
/// deleting surviving root directories from `ScanState`.
pub fn sync_touched_paths_and_emit(
    app: &AppHandle,
    state: &AppState,
    touched_paths: &[String],
) -> bool {
    let mut pruned = Vec::new();
    let mut upserted = Vec::new();
    for p in touched_paths {
        if is_definitely_missing_on_disk(p) {
            pruned.push(p.clone());
        } else {
            upserted.push(p.clone());
        }
    }
    apply_tree_changes_and_emit(app, state, &pruned, &upserted)
}

pub fn extract_drive_key(path: &str) -> String {
    let trimmed = path.trim().replace('/', "\\");
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        let drive_char = (trimmed.as_bytes()[0] as char).to_ascii_lowercase();
        return format!("{}:\\", drive_char);
    }
    normalize_drive_key(path)
}

pub fn stop_all_drive_watchers(tracker: &SyncTracker) {
    if let Ok(mut watched) = tracker.watched_drives.lock() {
        for (_, stop_flag) in watched.iter() {
            stop_flag.store(true, Ordering::SeqCst);
        }
        watched.clear();
    }
}

pub fn start_drive_watcher(
    _cache_key: String,
    root_path: String,
    tracker: Arc<SyncTracker>,
) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        const DRIVE_FIXED: u32 = 3;

        let drive_key = extract_drive_key(&root_path);
        if drive_key.is_empty() {
            return;
        }

        // Only hold watchers on fixed local drives so removable USB drives can always safely eject
        let wide_vol: Vec<u16> = std::ffi::OsStr::new(&drive_key)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dtype = unsafe { GetDriveTypeW(wide_vol.as_ptr()) };
        if dtype != DRIVE_FIXED {
            return;
        }

        let watch_root = drive_key.clone();
        let Ok(mut watched) = tracker.watched_drives.lock() else {
            return;
        };
        if let Some(existing_stop) = watched.get(&drive_key) {
            if !existing_stop.load(Ordering::Relaxed) {
                return;
            }
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        watched.insert(drive_key.clone(), Arc::clone(&stop_flag));
        drop(watched);

        let tracker_for_thread = Arc::clone(&tracker);
        std::thread::spawn(move || {
            run_windows_drive_watcher(drive_key, watch_root, tracker_for_thread, stop_flag);
        });
    }
    #[cfg(not(windows))]
    {
        let _ = (_cache_key, root_path, tracker);
    }
}

#[cfg(windows)]
fn run_windows_drive_watcher(
    drive_key: String,
    root_path: String,
    tracker: Arc<SyncTracker>,
    stop_flag: Arc<AtomicBool>,
) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadDirectoryChangesW, FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_OLD_NAME,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let mut clean_root = root_path.trim().replace('/', "\\");
    if !clean_root.ends_with('\\') {
        clean_root.push('\\');
    }
    let wide_root: Vec<u16> = std::ffi::OsStr::new(&clean_root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let handle = unsafe {
        CreateFileW(
            wide_root.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };

    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        stop_flag.store(true, Ordering::Relaxed);
        return;
    }

    let mut buffer = vec![0u32; 16_384]; // 64 KB aligned buffer
    let mut bytes_returned: u32 = 0;

    while !stop_flag.load(Ordering::Relaxed) {
        let ok = unsafe {
            ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr() as *mut core::ffi::c_void,
                (buffer.len() * std::mem::size_of::<u32>()) as u32,
                1, // bWatchSubtree
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                &mut bytes_returned,
                std::ptr::null_mut(),
                None,
            )
        };

        if ok == 0 {
            break;
        }
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if bytes_returned == 0 {
            continue;
        }

        let buf_ptr = buffer.as_ptr() as *const u8;
        let max_bytes = bytes_returned as usize;
        let mut offset = 0usize;
        let mut batch: Vec<String> = Vec::new();
        let header_offset = std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);

        while offset + header_offset <= max_bytes {
            let base_ptr = unsafe { buf_ptr.add(offset) };
            let next_entry_offset = unsafe { std::ptr::read_unaligned(base_ptr as *const u32) };
            let action = unsafe { std::ptr::read_unaligned(base_ptr.add(4) as *const u32) };
            let name_bytes =
                unsafe { std::ptr::read_unaligned(base_ptr.add(8) as *const u32) } as usize;

            if action == FILE_ACTION_REMOVED || action == FILE_ACTION_RENAMED_OLD_NAME {
                if name_bytes > 0 && offset + header_offset + name_bytes <= max_bytes {
                    let u16_len = name_bytes / 2;
                    let fn_ptr = unsafe { base_ptr.add(header_offset) };
                    let mut u16_buf = Vec::with_capacity(u16_len);
                    for i in 0..u16_len {
                        u16_buf.push(unsafe {
                            std::ptr::read_unaligned(fn_ptr.add(i * 2) as *const u16)
                        });
                    }
                    if let Ok(rel) = String::from_utf16(&u16_buf) {
                        let rel_lower = rel.to_lowercase();
                        if !rel_lower.starts_with("$recycle.bin\\")
                            && !rel_lower.starts_with("system volume information\\")
                            && !rel_lower.starts_with("windows\\prefetch\\")
                            && !rel_lower.starts_with("windows\\temp\\")
                        {
                            let mut full = String::with_capacity(clean_root.len() + rel.len());
                            full.push_str(&clean_root);
                            full.push_str(&rel);
                            batch.push(full);
                        }
                    }
                }
            }

            if next_entry_offset == 0 {
                break;
            }
            offset += next_entry_offset as usize;
        }

        if !batch.is_empty() {
            if let Ok(mut pending) = tracker.pending_deleted_paths.lock() {
                let set = pending.entry(drive_key.clone()).or_default();
                for p in batch {
                    // Cap queued pending paths per drive to prevent unbounded growth during huge installs
                    if set.len() < 10_000 {
                        set.insert(p);
                    }
                }
            }
        }
    }

    unsafe {
        CloseHandle(handle);
    }
    stop_flag.store(true, Ordering::Relaxed);
}

/// Checks queued watcher deletions, tracked Explorer/open paths, and top-level root children
/// against actual disk existence, pruning any missing paths from cached ScanStates.
pub fn reconcile_all_scanned_drives(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    if state
        .sync_tracker
        .is_reconciling
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }

    let result = (|| {
        let mut candidates_by_drive: HashMap<String, Vec<String>> = HashMap::new();

        // 1. Drain watcher-reported REMOVED / RENAMED_OLD_NAME paths
        if let Ok(mut pending) = state.sync_tracker.pending_deleted_paths.lock() {
            for (drive_key, paths_set) in pending.drain() {
                let entry = candidates_by_drive.entry(drive_key).or_default();
                for p in paths_set {
                    entry.push(p);
                }
            }
        }

        // 2. Snapshot tracked paths (revealed/opened in Explorer) without clearing them permanently unless gone
        let tracked_snapshot: Vec<String> = state
            .sync_tracker
            .tracked_paths
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();

        for p in &tracked_snapshot {
            let dk = extract_drive_key(p);
            if !dk.is_empty() {
                candidates_by_drive.entry(dk).or_default().push(p.clone());
            }
        }

        // 3. Also spot-check top-level root children (fast, typically < 150 items per drive)
        let cached_keys_and_roots: Vec<(String, String, Arc<std::sync::RwLock<ScanState>>)> = state
            .drive_caches
            .read()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.summary.root_path.clone(), Arc::clone(&v.scan_state)))
                    .collect()
            })
            .unwrap_or_default();

        let mut active_drive_mounts: HashSet<String> = HashSet::new();
        for (cache_key, root_path, scan_arc) in cached_keys_and_roots {
            // Skip unplugged or unavailable drives/roots so disconnected drives aren't wiped
            if !Path::new(&root_path).exists() {
                continue;
            }
            active_drive_mounts.insert(extract_drive_key(&root_path));
            if let Ok(guard) = scan_arc.read() {
                if !guard.nodes.is_empty() && guard.root_id < guard.nodes.len() {
                    let root_children = &guard.nodes[guard.root_id].children;
                    if root_children.len() <= 500 {
                        let entry = candidates_by_drive.entry(cache_key).or_default();
                        for &cid in root_children {
                            if cid < guard.nodes.len() && !guard.nodes[cid].path.is_empty() {
                                entry.push(guard.nodes[cid].path.clone());
                            }
                        }
                    }
                }
            }
        }

        // Verify disk existence using GetFileAttributesW error code (so sharing/access-denied system
        // files like pagefile.sys or System Volume Information are never treated as deleted).
        let mut confirmed_missing: Vec<String> = Vec::new();
        let mut seen_norm: HashSet<String> = HashSet::new();
        for (dk, paths) in candidates_by_drive {
            let vol = extract_drive_key(&dk);
            if vol.is_empty() || !active_drive_mounts.contains(&vol) && !Path::new(&vol).exists() {
                continue;
            }
            for p in paths {
                let norm = normalize_node_path(&p);
                if norm.is_empty() || !seen_norm.insert(norm) {
                    continue;
                }
                if is_definitely_missing_on_disk(&p) {
                    confirmed_missing.push(p);
                }
            }
        }

        if confirmed_missing.is_empty() {
            return false;
        }

        // Remove confirmed-missing paths from tracked_paths so we don't re-stat forever
        if let Ok(mut q) = state.sync_tracker.tracked_paths.lock() {
            let missing_norm: HashSet<String> = confirmed_missing
                .iter()
                .map(|p| normalize_node_path(p))
                .collect();
            q.retain(|p| !missing_norm.contains(&normalize_node_path(p)));
        }

        apply_prune_and_emit(app, &state, &confirmed_missing)
    })();

    state
        .sync_tracker
        .is_reconciling
        .store(false, Ordering::SeqCst);

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ExtensionStat, FileNode};
    use std::sync::RwLock;

    fn make_test_scan_state() -> (ScanState, CategoryCache) {
        // Tree:
        // 0: C:\ (size 1500, files 3, dirs 2)
        // 1: C:\Work (size 1000, files 2, dirs 1)
        // 2: C:\Work\Sub (size 700, files 1, dirs 0)
        // 3: C:\Work\Sub\video.mp4 (700)
        // 4: C:\Work\notes.txt (300)
        // 5: C:\photo.png (500)
        let nodes = vec![
            FileNode {
                id: 0,
                parent_id: None,
                name: "C:\\".into(),
                path: "C:\\".into(),
                size: 1500,
                is_dir: true,
                file_count: 3,
                dir_count: 2,
                children: vec![1, 5],
                extension: None,
                modified: 0,
            },
            FileNode {
                id: 1,
                parent_id: Some(0),
                name: "Work".into(),
                path: "C:\\Work".into(),
                size: 1000,
                is_dir: true,
                file_count: 2,
                dir_count: 1,
                children: vec![2, 4],
                extension: None,
                modified: 0,
            },
            FileNode {
                id: 2,
                parent_id: Some(1),
                name: "Sub".into(),
                path: "C:\\Work\\Sub".into(),
                size: 700,
                is_dir: true,
                file_count: 1,
                dir_count: 0,
                children: vec![3],
                extension: None,
                modified: 0,
            },
            FileNode {
                id: 3,
                parent_id: Some(2),
                name: "video.mp4".into(),
                path: "C:\\Work\\Sub\\video.mp4".into(),
                size: 700,
                is_dir: false,
                file_count: 1,
                dir_count: 0,
                children: vec![],
                extension: Some("mp4".into()),
                modified: 0,
            },
            FileNode {
                id: 4,
                parent_id: Some(1),
                name: "notes.txt".into(),
                path: "C:\\Work\\notes.txt".into(),
                size: 300,
                is_dir: false,
                file_count: 1,
                dir_count: 0,
                children: vec![],
                extension: Some("txt".into()),
                modified: 0,
            },
            FileNode {
                id: 5,
                parent_id: Some(0),
                name: "photo.png".into(),
                path: "C:\\photo.png".into(),
                size: 500,
                is_dir: false,
                file_count: 1,
                dir_count: 0,
                children: vec![],
                extension: Some("png".into()),
                modified: 0,
            },
        ];

        let state = ScanState {
            nodes,
            root_id: 0,
            extension_stats: vec![
                ExtensionStat {
                    extension: "mp4".into(),
                    category: "Video".into(),
                    color: "#000000".into(),
                    total_size: 700,
                    file_count: 1,
                    percentage: 46.6,
                },
                ExtensionStat {
                    extension: "png".into(),
                    category: "Image".into(),
                    color: "#000000".into(),
                    total_size: 500,
                    file_count: 1,
                    percentage: 33.3,
                },
                ExtensionStat {
                    extension: "txt".into(),
                    category: "Document".into(),
                    color: "#000000".into(),
                    total_size: 300,
                    file_count: 1,
                    percentage: 20.0,
                },
            ],
            total_files: 3,
            total_dirs: 2,
            total_bytes: 1500,
            elapsed_ms: 10,
            root_path: "C:\\".into(),
        };

        let cache = Arc::new(RwLock::new(HashMap::new()));
        (state, cache)
    }

    #[test]
    fn prune_single_file_updates_ancestors_and_extension_stats() {
        let (mut state, cache) = make_test_scan_state();
        let (summary, pruned) =
            prune_paths_from_scan_state(&mut state, &cache, &["c:/work/sub/video.mp4".into()])
                .expect("should prune video.mp4");

        assert_eq!(pruned.len(), 1);
        assert_eq!(summary.total_bytes, 800);
        assert_eq!(summary.total_files, 2);
        assert_eq!(summary.total_dirs, 2);
        assert_eq!(state.nodes[2].size, 0);
        assert_eq!(state.nodes[2].file_count, 0);
        assert!(state.nodes[2].children.is_empty());
        assert_eq!(state.nodes[1].size, 300);
        assert_eq!(state.nodes[1].file_count, 1);
        assert_eq!(state.nodes[0].size, 800);
        assert_eq!(state.extension_stats.len(), 2);
        assert!(!state.extension_stats.iter().any(|e| e.extension == "mp4"));
    }

    #[test]
    fn prune_parent_and_nested_child_together_avoids_double_count() {
        let (mut state, cache) = make_test_scan_state();
        let (summary, pruned) = prune_paths_from_scan_state(
            &mut state,
            &cache,
            &["C:\\Work".into(), "C:\\Work\\Sub\\video.mp4".into()],
        )
        .expect("should prune C:\\Work once");

        assert_eq!(pruned, vec!["C:\\Work"]);
        assert_eq!(summary.total_bytes, 500);
        assert_eq!(summary.total_files, 1);
        assert_eq!(summary.total_dirs, 0);
        assert_eq!(state.nodes[0].children, vec![5]);
        assert_eq!(state.extension_stats.len(), 1);
        assert_eq!(state.extension_stats[0].extension, "png");
    }

    #[test]
    fn upsert_subtree_adds_directory_files_and_updates_stats() {
        let temp = std::env::temp_dir().join(format!(
            "spydsk_upsert_test_{}",
            std::process::id()
        ));
        let root_dir = temp.join("Root");
        let work_dir = root_dir.join("Work");
        let pasted_dir = work_dir.join("PastedFolder");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&pasted_dir).unwrap();
        std::fs::write(pasted_dir.join("hello.zip"), vec![0u8; 400]).unwrap();

        let mut state = ScanState {
            nodes: vec![
                FileNode {
                    id: 0,
                    parent_id: None,
                    name: root_dir.to_string_lossy().to_string(),
                    path: root_dir.to_string_lossy().to_string(),
                    size: 100,
                    is_dir: true,
                    file_count: 1,
                    dir_count: 1,
                    children: vec![1],
                    extension: None,
                    modified: 0,
                },
                FileNode {
                    id: 1,
                    parent_id: Some(0),
                    name: "Work".into(),
                    path: work_dir.to_string_lossy().to_string(),
                    size: 100,
                    is_dir: true,
                    file_count: 1,
                    dir_count: 0,
                    children: vec![],
                    extension: None,
                    modified: 0,
                },
            ],
            root_id: 0,
            extension_stats: vec![],
            total_files: 1,
            total_dirs: 1,
            total_bytes: 100,
            elapsed_ms: 5,
            root_path: root_dir.to_string_lossy().to_string(),
        };
        let cache = Arc::new(RwLock::new(HashMap::new()));

        let summary = upsert_paths_into_scan_state(
            &mut state,
            &cache,
            &[pasted_dir.to_string_lossy().to_string()],
        )
        .expect("should upsert PastedFolder");

        assert_eq!(summary.total_bytes, 500);
        assert_eq!(summary.total_files, 2);
        assert_eq!(summary.total_dirs, 2);
        assert_eq!(state.nodes[1].size, 500);
        assert_eq!(state.nodes[1].dir_count, 1);
        assert_eq!(state.extension_stats.len(), 1);
        assert_eq!(state.extension_stats[0].extension, "zip");
        assert_eq!(state.extension_stats[0].total_size, 400);

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn cache_owns_path_matches_drive_roots_and_subfolder_scans() {
        assert!(cache_owns_path("c:\\", "C:\\Work\\file.txt"));
        assert!(cache_owns_path("c:\\work", "c:\\work\\sub\\a.mp4"));
        assert!(!cache_owns_path("c:\\work", "c:\\workplace\\a.mp4"));
        assert!(!cache_owns_path("d:\\", "c:\\work\\a.mp4"));
    }
}
