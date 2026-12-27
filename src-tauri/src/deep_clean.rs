use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime};
use rayon::prelude::*;

#[cfg(windows)]
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};

use crate::models::{CategoryChildItem, CleanCategoryItem, QuickCleanResult};

const MAX_CHILDREN_DISPLAY: usize = 150;
const MIN_LOG_FILE_BYTES: u64 = 1024 * 1024; // 1 MB threshold for drive-wide .log clutter
const C_INSTALLER_MIN_AGE_SECS: u64 = 30 * 24 * 60 * 60; // 30 days

#[derive(Clone, Default)]
pub struct CachedDeepCategory {
    pub children: Vec<CategoryChildItem>,
    pub purge_targets: Vec<PathBuf>,
}

pub type DeepCleanCache = Arc<RwLock<HashMap<String, HashMap<String, CachedDeepCategory>>>>;

#[derive(Clone)]
struct FixedCategorySpec {
    id: &'static str,
    name: String,
    description: &'static str,
    paths: Vec<PathBuf>,
    max_depth: usize,
    is_selected: bool,
    is_safe: bool,
    thumbcache_only: bool,
}

fn is_reparse_or_symlink(path: &Path) -> bool {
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

fn remove_reparse_link(path: &Path) {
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

#[cfg(windows)]
pub struct ComApartmentGuard(bool);

#[cfg(windows)]
impl ComApartmentGuard {
    pub fn init() -> Self {
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        let hr = unsafe {
            CoInitializeEx(
                std::ptr::null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        // S_OK (0) or S_FALSE (1) require matching CoUninitialize; RPC_E_CHANGED_MODE (<0) does not.
        Self(hr == 0 || hr == 1)
    }
}

#[cfg(windows)]
impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() };
        }
    }
}

pub fn query_recycle_bin_drive(drive_letter: char) -> (u64, usize) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
        let _com = ComApartmentGuard::init();
        let root = format!("{}:\\", drive_letter);
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut info = SHQUERYRBINFO {
            cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
            i64Size: 0,
            i64NumItems: 0,
        };
        let hr = unsafe { SHQueryRecycleBinW(wide.as_ptr(), &mut info) };
        if hr == 0 {
            (
                info.i64Size.max(0) as u64,
                info.i64NumItems.max(0) as usize,
            )
        } else {
            (0, 0)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = drive_letter;
        (0, 0)
    }
}

pub fn empty_recycle_bin_drive(drive_letter: char) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
        };
        let _com = ComApartmentGuard::init();
        let root = format!("{}:\\", drive_letter);
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let hr = unsafe {
            SHEmptyRecycleBinW(
                std::ptr::null_mut(),
                wide.as_ptr(),
                SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
            )
        };
        hr == 0
    }
    #[cfg(not(windows))]
    {
        let _ = drive_letter;
        false
    }
}

pub fn normalize_path_lower(p: &str) -> String {
    let trimmed = p.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{}\\", trimmed)
    } else {
        trimmed
    }
}

pub fn normalize_protected_rules(rules: Option<Vec<String>>) -> Vec<String> {
    rules
        .unwrap_or_default()
        .into_iter()
        .map(|p| normalize_path_lower(&p))
        .filter(|p| !p.is_empty())
        .collect()
}

pub fn scope_protected_rules(rules: &[String], root_path: &str) -> Vec<String> {
    if rules.is_empty() {
        return Vec::new();
    }
    let root_norm = normalize_path_lower(root_path);
    if root_norm.is_empty() {
        return rules.to_vec();
    }
    let root_slash = if root_norm.ends_with('\\') {
        root_norm.clone()
    } else {
        format!("{}\\", root_norm)
    };
    rules
        .iter()
        .filter(|pr| {
            if !pr.contains('\\') && !pr.contains(':') {
                // Bare name rule can match under any root
                return true;
            }
            if pr.ends_with('\\') {
                // Drive root rule overlaps if root is inside this drive or rule equals root
                return root_norm == **pr || root_norm.starts_with(pr.as_str());
            }
            // Path rule overlaps if it starts under root OR covers root itself
            pr.starts_with(&root_slash)
                || root_norm == **pr
                || root_norm.starts_with(&format!("{}\\", pr))
        })
        .cloned()
        .collect()
}

pub fn path_matches_protected(path: &str, protected_lower: &[String]) -> bool {
    if protected_lower.is_empty() {
        return false;
    }
    let path_lower = normalize_path_lower(path);
    if path_lower.is_empty() {
        return false;
    }
    let p_bytes = path_lower.as_bytes();
    protected_lower.iter().any(|prot| {
        if prot.is_empty() {
            return false;
        }
        if prot.ends_with('\\') {
            path_lower == *prot || path_lower.starts_with(prot.as_str())
        } else if prot.contains('\\') || prot.contains(':') {
            path_lower.starts_with(prot.as_str())
                && (p_bytes.len() == prot.len() || p_bytes.get(prot.len()) == Some(&b'\\'))
        } else {
            path_lower.split('\\').any(|seg| seg == prot)
        }
    })
}

fn has_matching_descendant(
    path: &Path,
    max_depth: usize,
    excluded_set: &HashSet<String>,
    protected_lower: &[String],
) -> bool {
    let p_str = path.to_string_lossy().to_string();
    let p_norm = normalize_path_lower(&p_str);
    if excluded_set.contains(&p_norm) || path_matches_protected(&p_str, protected_lower) {
        return true;
    }
    if max_depth == 0 {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    for entry in entries.flatten() {
        let ep = entry.path();
        if is_reparse_or_symlink(&ep) {
            continue;
        }
        let ep_str = ep.to_string_lossy().to_string();
        let ep_norm = normalize_path_lower(&ep_str);
        if excluded_set.contains(&ep_norm) || path_matches_protected(&ep_str, protected_lower) {
            return true;
        }
        if ep.is_dir()
            && has_matching_descendant(&ep, max_depth - 1, excluded_set, protected_lower)
        {
            return true;
        }
    }
    false
}

pub fn recycle_bin_exclusion_active(
    bin_path: &Path,
    excluded_set: &HashSet<String>,
    protected_lower: &[String],
) -> bool {
    if excluded_set.is_empty() && protected_lower.is_empty() {
        return false;
    }
    let bin_norm = normalize_path_lower(&bin_path.to_string_lossy());
    let bin_prefix = format!("{}\\", bin_norm);
    if excluded_set
        .iter()
        .any(|e| e == &bin_norm || e.starts_with(&bin_prefix))
        || protected_lower
            .iter()
            .any(|pr| pr == &bin_norm || pr.starts_with(&bin_prefix))
    {
        return true;
    }
    // Only walk $Recycle.Bin on disk if a bare-name protected rule exists (path rules for other folders cannot match inside $Recycle.Bin)
    let has_bare_rule = protected_lower
        .iter()
        .any(|pr| !pr.contains('\\') && !pr.contains(':'));
    has_bare_rule && bin_path.exists() && has_matching_descendant(bin_path, 8, excluded_set, protected_lower)
}

fn collect_protected_recycle_pair_ids(
    sid_dir: &Path,
    excluded_set: &HashSet<String>,
    protected_lower: &[String],
) -> HashSet<String> {
    let mut protected_ids = HashSet::new();
    let Ok(entries) = std::fs::read_dir(sid_dir) else {
        return protected_ids;
    };
    for entry in entries.flatten() {
        let ep = entry.path();
        let fname = entry.file_name().to_string_lossy().to_string();
        let fname_lower = fname.to_ascii_lowercase();
        if fname_lower == "desktop.ini" {
            continue;
        }
        if has_matching_descendant(&ep, 10, excluded_set, protected_lower) {
            if fname_lower.starts_with("$i") || fname_lower.starts_with("$r") {
                if fname_lower.len() > 2 {
                    protected_ids.insert(fname_lower[2..].to_string());
                }
            }
            protected_ids.insert(fname_lower);
        }
    }
    protected_ids
}

fn measure_recycle_entry(path: &Path, max_depth: usize) -> (u64, usize) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if is_reparse_or_symlink(path) {
        return (0, 0);
    }
    if meta.is_file() {
        return (meta.len(), 1);
    }
    if !meta.is_dir() || max_depth == 0 {
        return (0, 0);
    }
    let mut sz = 0u64;
    let mut cnt = 0usize;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let (cs, cc) = measure_recycle_entry(&entry.path(), max_depth - 1);
            sz += cs;
            cnt += cc;
        }
    }
    (sz, cnt)
}

pub fn scan_recycle_bin_filtered(
    bin_path: &Path,
    protected_lower: &[String],
) -> (u64, usize, Vec<CategoryChildItem>) {
    let empty_excl = HashSet::new();
    let mut total_size = 0u64;
    let mut total_files = 0usize;
    let mut children = Vec::new();
    if !bin_path.exists() {
        return (0, 0, children);
    }
    let Ok(sid_entries) = std::fs::read_dir(bin_path) else {
        return (0, 0, children);
    };
    for sid_entry in sid_entries.flatten() {
        let sid_path = sid_entry.path();
        if is_reparse_or_symlink(&sid_path) {
            continue;
        }
        let sid_str = sid_path.to_string_lossy().to_string();
        if path_matches_protected(&sid_str, protected_lower) {
            continue;
        }
        let Ok(sid_meta) = std::fs::symlink_metadata(&sid_path) else {
            continue;
        };
        if sid_meta.is_dir() {
            let protected_ids =
                collect_protected_recycle_pair_ids(&sid_path, &empty_excl, protected_lower);
            let mut sid_sz = 0u64;
            let mut sid_cnt = 0usize;
            if let Ok(items) = std::fs::read_dir(&sid_path) {
                for item in items.flatten() {
                    let fname_lower = item.file_name().to_string_lossy().to_ascii_lowercase();
                    if fname_lower == "desktop.ini" {
                        continue;
                    }
                    let pair_id = if fname_lower.starts_with("$i") || fname_lower.starts_with("$r") {
                        &fname_lower[2..]
                    } else {
                        fname_lower.as_str()
                    };
                    if protected_ids.contains(pair_id) || protected_ids.contains(&fname_lower) {
                        continue;
                    }
                    let (esz, ecnt) = measure_recycle_entry(&item.path(), 16);
                    sid_sz += esz;
                    sid_cnt += ecnt;
                }
            }
            if sid_sz > 0 || sid_cnt > 0 {
                total_size += sid_sz;
                total_files += sid_cnt;
                children.push(CategoryChildItem {
                    name: sid_entry.file_name().to_string_lossy().to_string(),
                    path: sid_str,
                    is_dir: true,
                    size_bytes: sid_sz,
                    file_count: sid_cnt,
                });
            }
        }
    }
    (total_size, total_files, children)
}

pub fn purge_recycle_bin_filtered<F>(
    bin_path: &Path,
    excluded_set: &HashSet<String>,
    protected_lower: &[String],
    purge_dir_contents_filtered_fn: &F,
) -> (u64, usize)
where
    F: Fn(&Path, &HashSet<String>, &[String]) -> (u64, usize),
{
    let mut total_freed = 0u64;
    let mut total_removed = 0usize;
    let Ok(sid_entries) = std::fs::read_dir(bin_path) else {
        return (0, 0);
    };
    let empty_excl = HashSet::new();
    for sid_entry in sid_entries.flatten() {
        let sid_path = sid_entry.path();
        if is_reparse_or_symlink(&sid_path) {
            continue;
        }
        let sid_str = sid_path.to_string_lossy().to_string();
        let sid_norm = normalize_path_lower(&sid_str);
        if excluded_set.contains(&sid_norm) || path_matches_protected(&sid_str, protected_lower) {
            continue;
        }
        let Ok(sid_meta) = std::fs::symlink_metadata(&sid_path) else {
            continue;
        };
        if !sid_meta.is_dir() {
            continue;
        }
        let protected_ids =
            collect_protected_recycle_pair_ids(&sid_path, excluded_set, protected_lower);
        let Ok(items) = std::fs::read_dir(&sid_path) else {
            continue;
        };
        for item in items.flatten() {
            let ip = item.path();
            let fname_lower = item.file_name().to_string_lossy().to_ascii_lowercase();
            // Always preserve Windows Recycle Bin desktop.ini so Shell integrity remains intact
            if fname_lower == "desktop.ini" {
                continue;
            }
            let pair_id = if fname_lower.starts_with("$i") || fname_lower.starts_with("$r") {
                &fname_lower[2..]
            } else {
                fname_lower.as_str()
            };
            if protected_ids.contains(pair_id) || protected_ids.contains(&fname_lower) {
                continue;
            }
            if is_reparse_or_symlink(&ip) {
                remove_reparse_link(&ip);
                continue;
            }
            if let Ok(im) = std::fs::symlink_metadata(&ip) {
                if im.is_dir() {
                    let (f, c) = purge_dir_contents_filtered_fn(&ip, &empty_excl, &[]);
                    let _ = std::fs::remove_dir(&ip);
                    total_freed += f;
                    total_removed += c;
                } else if im.is_file() {
                    let len = im.len();
                    if std::fs::remove_file(&ip).is_ok() {
                        total_freed += len;
                        total_removed += 1;
                    }
                }
            }
        }
    }
    (total_freed, total_removed)
}

fn is_protected_path(path_lower: &str, protected_lower: &[String]) -> bool {
    if path_lower.ends_with("\\$recycle.bin")
        || path_lower.contains("\\$recycle.bin\\")
        || path_lower.ends_with("\\system volume information")
        || path_lower.contains("\\system volume information\\")
        || path_lower == "c:\\windows\\winsxs"
        || path_lower.starts_with("c:\\windows\\winsxs\\")
        || path_lower == "c:\\windows\\system32"
        || path_lower.starts_with("c:\\windows\\system32\\")
        || path_lower == "c:\\windows\\syswow64"
        || path_lower.starts_with("c:\\windows\\syswow64\\")
        || path_lower == "c:\\program files"
        || path_lower.starts_with("c:\\program files\\")
        || path_lower == "c:\\program files (x86)"
        || path_lower.starts_with("c:\\program files (x86)\\")
    {
        return true;
    }

    path_matches_protected(path_lower, protected_lower)
}

fn is_dev_or_vcs_dir(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "node_modules" | ".git" | ".hg" | ".svn" | "target" | ".venv" | "venv" | "__pycache__"
    )
}

#[cfg(windows)]
fn fast_scan_entry(path: &Path, max_depth: usize, current_depth: usize) -> (u64, usize) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.is_file() {
            return (meta.len(), 1);
        }
        if !meta.is_dir() {
            return (0, 0);
        }
    } else {
        return (0, 0);
    }

    if current_depth > max_depth {
        return (0, 0);
    }

    let dir_str = path.to_string_lossy();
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
        return (0, 0);
    }

    let mut total_size = 0u64;
    let mut total_files = 0usize;
    let mut subdirs = Vec::new();

    loop {
        let name_len = find_data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(find_data.cFileName.len());
        let is_dot = name_len == 1 && find_data.cFileName[0] == b'.' as u16;
        let is_dotdot =
            name_len == 2 && find_data.cFileName[0] == b'.' as u16 && find_data.cFileName[1] == b'.' as u16;

        if !is_dot && !is_dotdot && name_len > 0 {
            let attrs = find_data.dwFileAttributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

            if is_dir {
                if !is_reparse && current_depth < max_depth {
                    if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                        subdirs.push(path.join(name));
                    }
                }
            } else {
                let sz = ((find_data.nFileSizeHigh as u64) << 32) | (find_data.nFileSizeLow as u64);
                total_size += sz;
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
        let (s, f) = fast_scan_entry(&sub, max_depth, current_depth + 1);
        total_size += s;
        total_files += f;
    }

    (total_size, total_files)
}

#[cfg(not(windows))]
fn fast_scan_entry(path: &Path, max_depth: usize, current_depth: usize) -> (u64, usize) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.is_file() {
        return (meta.len(), 1);
    }
    if !meta.is_dir() || current_depth > max_depth {
        return (0, 0);
    }
    let mut total_size = 0u64;
    let mut total_files = 0usize;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let (s, f) = fast_scan_entry(&entry.path(), max_depth, current_depth + 1);
            total_size += s;
            total_files += f;
        }
    }
    (total_size, total_files)
}

fn collect_direct_children(
    root: &Path,
    max_sub_depth: usize,
    thumbcache_only: bool,
    protected_lower: &[String],
) -> Vec<CategoryChildItem> {
    let mut out = Vec::new();
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return out;
    };

    let root_str = root.to_string_lossy().to_string();
    if path_matches_protected(&root_str, protected_lower) {
        return out;
    }

    if meta.is_file() {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| root_str.clone());
        out.push(CategoryChildItem {
            name,
            path: root_str,
            is_dir: false,
            size_bytes: meta.len(),
            file_count: 1,
        });
        return out;
    }

    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if is_reparse_or_symlink(&entry_path) {
                continue;
            }
            let entry_str = entry_path.to_string_lossy().to_string();
            if path_matches_protected(&entry_str, protected_lower) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if thumbcache_only {
                let lower = name.to_lowercase();
                if !(lower.starts_with("thumbcache_") && lower.ends_with(".db")) {
                    continue;
                }
            }
            if let Ok(em) = std::fs::symlink_metadata(&entry_path) {
                if em.is_dir() {
                    let (sz, cnt) = fast_scan_entry(&entry_path, max_sub_depth, 0);
                    if sz > 0 || cnt > 0 {
                        out.push(CategoryChildItem {
                            name,
                            path: entry_str,
                            is_dir: true,
                            size_bytes: sz,
                            file_count: cnt,
                        });
                    }
                } else if em.is_file() {
                    out.push(CategoryChildItem {
                        name,
                        path: entry_str,
                        is_dir: false,
                        size_bytes: em.len(),
                        file_count: 1,
                    });
                }
            }
        }
    }

    out
}

fn scan_fixed_category(
    spec: FixedCategorySpec,
    protected_lower: &[String],
) -> (CleanCategoryItem, CachedDeepCategory) {
    let mut total_size = 0u64;
    let mut total_files = 0usize;
    let mut children = Vec::new();
    let mut seen_paths = HashSet::new();
    let mut active_path_strings = Vec::new();

    for p in &spec.paths {
        let p_str = p.to_string_lossy().to_string();
        if path_matches_protected(&p_str, protected_lower) {
            continue;
        }
        if !p.exists() {
            continue;
        }
        let key = normalize_path_lower(&p_str);
        if !seen_paths.insert(key.clone()) {
            continue;
        }
        active_path_strings.push(p_str.clone());

        if spec.id == "recycle_bin" {
            let dl = p_str.chars().next().unwrap_or('C').to_ascii_uppercase();
            let empty_excl = HashSet::new();
            if recycle_bin_exclusion_active(p, &empty_excl, protected_lower) {
                let (sz, cnt, direct) = scan_recycle_bin_filtered(p, protected_lower);
                total_size += sz;
                total_files += cnt;
                children.extend(direct);
            } else {
                let (sz, cnt) = query_recycle_bin_drive(dl);
                total_size += sz;
                total_files += cnt;
                if sz > 0 || cnt > 0 {
                    children.extend(collect_direct_children(p, 2, false, protected_lower));
                }
            }
        } else if spec.thumbcache_only {
            let direct = collect_direct_children(p, 1, true, protected_lower);
            for item in direct {
                total_size += item.size_bytes;
                total_files += item.file_count;
                children.push(item);
            }
        } else {
            let (sz, cnt) = fast_scan_entry(p, spec.max_depth, 0);
            total_size += sz;
            total_files += cnt;
            if sz > 0 || cnt > 0 {
                children.extend(collect_direct_children(p, 2, false, protected_lower));
            }
        }
    }

    children.sort_by_key(|c| std::cmp::Reverse(c.size_bytes));
    if children.len() > MAX_CHILDREN_DISPLAY {
        children.truncate(MAX_CHILDREN_DISPLAY);
    }

    let first_existing = spec
        .paths
        .iter()
        .find(|p| p.exists() && !path_matches_protected(&p.to_string_lossy(), protected_lower))
        .or_else(|| spec.paths.first())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let display_path = if spec.paths.len() > 1 {
        format!("{} (+{} locations)", first_existing, spec.paths.len() - 1)
    } else {
        first_existing
    };

    let item = CleanCategoryItem {
        id: spec.id.to_string(),
        name: spec.name,
        description: spec.description.to_string(),
        path: display_path,
        paths: active_path_strings,
        size_bytes: total_size,
        file_count: total_files,
        is_selected: spec.is_selected && total_size > 0,
        is_safe: spec.is_safe,
    };

    let cache = CachedDeepCategory {
        children,
        purge_targets: Vec::new(),
    };

    (item, cache)
}

fn is_cache_folder_name(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "temp"
            | "tmp"
            | ".cache"
            | "crashdumps"
            | "logs"
            | "media cache"
            | "media cache files"
            | "deriveddatacache"
            | "shadercache"
    )
}

fn is_installer_file_with_now(
    name_lower: &str,
    path_lower: &str,
    modified_unix: u64,
    min_age_secs: Option<u64>,
    now_unix: u64,
) -> bool {
    let is_ext_match = name_lower.ends_with(".iso")
        || name_lower.ends_with(".img")
        || name_lower.ends_with(".msi")
        || name_lower.ends_with(".msp")
        || (name_lower.ends_with(".exe")
            && (name_lower.contains("setup")
                || name_lower.contains("installer")
                || name_lower.contains("vcredist")
                || name_lower.contains("redist")
                || name_lower.starts_with("ndp")
                || path_lower.contains("\\downloads\\")));

    if !is_ext_match {
        return false;
    }

    if let Some(required_age) = min_age_secs {
        if modified_unix == 0 || now_unix.saturating_sub(modified_unix) < required_age {
            return false;
        }
    }

    true
}

#[derive(Default)]
struct SweepBuckets {
    cache_folders: Vec<(PathBuf, u64, usize)>,
    game_caches: Vec<(PathBuf, u64, usize)>,
    temp_partial: Vec<(PathBuf, u64)>,
    dumps_logs: Vec<(PathBuf, u64)>,
    backups: Vec<(PathBuf, u64)>,
    installers: Vec<(PathBuf, u64)>,
}

impl SweepBuckets {
    fn merge(&mut self, other: SweepBuckets) {
        self.cache_folders.extend(other.cache_folders);
        self.game_caches.extend(other.game_caches);
        self.temp_partial.extend(other.temp_partial);
        self.dumps_logs.extend(other.dumps_logs);
        self.backups.extend(other.backups);
        self.installers.extend(other.installers);
    }
}

fn classify_file_into_buckets(
    path: PathBuf,
    name_lower: &str,
    path_lower: &str,
    size: u64,
    modified_unix: u64,
    is_c_drive: bool,
    now_unix: u64,
    buckets: &mut SweepBuckets,
) {
    if size == 0 {
        return;
    }

    if name_lower.ends_with(".tmp")
        || name_lower.ends_with(".part")
        || name_lower.ends_with(".crdownload")
        || name_lower.starts_with("~$")
    {
        buckets.temp_partial.push((path, size));
    } else if name_lower.ends_with(".dmp")
        || name_lower.ends_with(".mdmp")
        || (name_lower.ends_with(".log") && size >= MIN_LOG_FILE_BYTES)
    {
        buckets.dumps_logs.push((path, size));
    } else if name_lower.ends_with(".bak")
        || name_lower.ends_with(".old")
        || name_lower.ends_with(".orig")
    {
        buckets.backups.push((path, size));
    } else {
        let age_req = if is_c_drive { Some(C_INSTALLER_MIN_AGE_SECS) } else { None };
        let allow_installer_loc = !is_c_drive
            || path_lower.contains("\\downloads\\")
            || path_lower.contains("\\desktop\\")
            || path_lower.matches('\\').count() <= 1;

        if allow_installer_loc
            && is_installer_file_with_now(name_lower, path_lower, modified_unix, age_req, now_unix)
        {
            buckets.installers.push((path, size));
        }
    }
}

#[inline]
#[cfg(windows)]
fn filetime_to_unix_secs(low: u32, high: u32) -> u64 {
    let ft = ((high as u64) << 32) | (low as u64);
    (ft / 10_000_000).saturating_sub(11_644_473_600)
}

fn sweep_dir_parallel(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    is_c_drive: bool,
    protected_lower: &[String],
) -> SweepBuckets {
    let dir_lower = normalize_path_lower(&dir.to_string_lossy());
    if depth > 0 && !protected_lower.is_empty() && is_protected_path(&dir_lower, protected_lower) {
        return SweepBuckets::default();
    }
    let now_unix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    sweep_dir_parallel_win32(dir, &dir_lower, depth, max_depth, is_c_drive, now_unix, protected_lower)
}

#[cfg(windows)]
fn sweep_dir_parallel_win32(
    dir: &Path,
    dir_lower: &str,
    depth: usize,
    max_depth: usize,
    is_c_drive: bool,
    now_unix: u64,
    protected_lower: &[String],
) -> SweepBuckets {
    let mut buckets = SweepBuckets::default();
    if depth > max_depth {
        return buckets;
    }

    let dir_str = dir.to_string_lossy();
    let mut search_pattern = String::with_capacity(dir_str.len() + 3);
    search_pattern.push_str(dir_str.trim_end_matches(['\\', '/']));
    search_pattern.push_str("\\*");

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
        return buckets;
    }

    let mut subdirs: Vec<(PathBuf, String)> = Vec::new();
    let has_prot = !protected_lower.is_empty();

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
                if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                    let name_lower = name.to_lowercase();
                    let mut path_lower =
                        String::with_capacity(dir_lower.len() + 1 + name_lower.len());
                    path_lower.push_str(dir_lower);
                    if !dir_lower.ends_with('\\') {
                        path_lower.push('\\');
                    }
                    path_lower.push_str(&name_lower);

                    if !has_prot || !is_protected_path(&path_lower, protected_lower) {
                        if is_dir {
                            let skip_sys = is_c_drive
                                && depth == 0
                                && matches!(
                                    name_lower.as_str(),
                                    "windows"
                                        | "programdata"
                                        | "recovery"
                                        | "program files"
                                        | "program files (x86)"
                                );

                            if !skip_sys && !is_dev_or_vcs_dir(&name_lower) {
                                let entry_path = dir.join(&name);
                                if !is_c_drive
                                    && (path_lower.ends_with("\\steamapps\\downloading")
                                        || path_lower.ends_with("\\steamapps\\shadercache")
                                        || name_lower == ".egstore")
                                {
                                    let (sz, cnt) = fast_scan_entry(&entry_path, 4, 0);
                                    if sz > 0 {
                                        buckets.game_caches.push((entry_path, sz, cnt));
                                    }
                                } else if !is_c_drive && is_cache_folder_name(&name_lower) {
                                    let (sz, cnt) = fast_scan_entry(&entry_path, 4, 0);
                                    if sz > 0 {
                                        buckets.cache_folders.push((entry_path, sz, cnt));
                                    }
                                } else if depth < max_depth {
                                    subdirs.push((entry_path, path_lower));
                                }
                            }
                        } else {
                            let size = ((find_data.nFileSizeHigh as u64) << 32)
                                | (find_data.nFileSizeLow as u64);
                            if size > 0 {
                                let modified_unix = filetime_to_unix_secs(
                                    find_data.ftLastWriteTime.dwLowDateTime,
                                    find_data.ftLastWriteTime.dwHighDateTime,
                                );
                                let entry_path = dir.join(&name);
                                classify_file_into_buckets(
                                    entry_path,
                                    &name_lower,
                                    &path_lower,
                                    size,
                                    modified_unix,
                                    is_c_drive,
                                    now_unix,
                                    &mut buckets,
                                );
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

    if subdirs.len() > 1 && depth <= 4 {
        let child_buckets: Vec<SweepBuckets> = subdirs
            .into_par_iter()
            .map(|(sub, sub_lower)| {
                sweep_dir_parallel_win32(
                    &sub,
                    &sub_lower,
                    depth + 1,
                    max_depth,
                    is_c_drive,
                    now_unix,
                    protected_lower,
                )
            })
            .collect();
        for cb in child_buckets {
            buckets.merge(cb);
        }
    } else {
        for (sub, sub_lower) in subdirs {
            let cb = sweep_dir_parallel_win32(
                &sub,
                &sub_lower,
                depth + 1,
                max_depth,
                is_c_drive,
                now_unix,
                protected_lower,
            );
            buckets.merge(cb);
        }
    }

    buckets
}

#[cfg(not(windows))]
fn sweep_dir_parallel(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    is_c_drive: bool,
    protected_lower: &[String],
) -> SweepBuckets {
    let mut buckets = SweepBuckets::default();
    if depth > max_depth || !dir.exists() {
        return buckets;
    }

    let now_unix = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let dir_lower = normalize_path_lower(&dir.to_string_lossy());
    if depth > 0 && is_protected_path(&dir_lower, protected_lower) {
        return buckets;
    }

    let mut subdirs = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return buckets;
    };

    for entry in entries.flatten() {
        let entry_path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }

        let name = entry.file_name().to_string_lossy().to_string();
        let name_lower = name.to_lowercase();
        let path_lower = normalize_path_lower(&entry_path.to_string_lossy());

        if is_protected_path(&path_lower, protected_lower) {
            continue;
        }

        if meta.is_dir() {
            if is_dev_or_vcs_dir(&name_lower) {
                continue;
            }

            if is_c_drive && depth == 0 {
                if name_lower == "windows"
                    || name_lower == "programdata"
                    || name_lower == "recovery"
                    || name_lower == "program files"
                    || name_lower == "program files (x86)"
                {
                    continue;
                }
            }

            if !is_c_drive {
                if path_lower.ends_with("\\steamapps\\downloading")
                    || path_lower.ends_with("\\steamapps\\shadercache")
                    || name_lower == ".egstore"
                {
                    let (sz, cnt) = fast_scan_entry(&entry_path, 4, 0);
                    if sz > 0 {
                        buckets.game_caches.push((entry_path, sz, cnt));
                    }
                    continue;
                }

                if is_cache_folder_name(&name_lower) {
                    let (sz, cnt) = fast_scan_entry(&entry_path, 4, 0);
                    if sz > 0 {
                        buckets.cache_folders.push((entry_path, sz, cnt));
                    }
                    continue;
                }
            }

            subdirs.push(entry_path);
        } else if meta.is_file() {
            let modified_unix = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            classify_file_into_buckets(
                entry_path,
                &name_lower,
                &path_lower,
                meta.len(),
                modified_unix,
                is_c_drive,
                now_unix,
                &mut buckets,
            );
        }
    }

    if subdirs.len() > 2 && depth <= 2 {
        let child_buckets: Vec<SweepBuckets> = subdirs
            .into_par_iter()
            .map(|sub| sweep_dir_parallel(&sub, depth + 1, max_depth, is_c_drive, protected_lower))
            .collect();
        for cb in child_buckets {
            buckets.merge(cb);
        }
    } else {
        for sub in subdirs {
            let cb = sweep_dir_parallel(&sub, depth + 1, max_depth, is_c_drive, protected_lower);
            buckets.merge(cb);
        }
    }

    buckets
}

fn build_file_bucket_category(
    id: &str,
    name: &str,
    description: &str,
    root_display: &str,
    mut files: Vec<(PathBuf, u64)>,
    is_selected: bool,
    is_safe: bool,
) -> (CleanCategoryItem, CachedDeepCategory) {
    files.sort_by_key(|(_, sz)| std::cmp::Reverse(*sz));
    let total_size: u64 = files.iter().map(|(_, s)| *s).sum();
    let total_files = files.len();

    let children: Vec<CategoryChildItem> = files
        .iter()
        .take(MAX_CHILDREN_DISPLAY)
        .map(|(p, sz)| CategoryChildItem {
            name: p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.to_string_lossy().to_string()),
            path: p.to_string_lossy().to_string(),
            is_dir: false,
            size_bytes: *sz,
            file_count: 1,
        })
        .collect();

    let purge_targets: Vec<PathBuf> = files.into_iter().map(|(p, _)| p).collect();

    let item = CleanCategoryItem {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        path: root_display.to_string(),
        paths: Vec::new(),
        size_bytes: total_size,
        file_count: total_files,
        is_selected: is_selected && total_size > 0,
        is_safe,
    };

    let cache = CachedDeepCategory {
        children,
        purge_targets,
    };

    (item, cache)
}

fn build_dir_bucket_category(
    id: &str,
    name: &str,
    description: &str,
    root_display: &str,
    mut dirs: Vec<(PathBuf, u64, usize)>,
    is_selected: bool,
    is_safe: bool,
) -> (CleanCategoryItem, CachedDeepCategory) {
    dirs.sort_by_key(|(_, sz, _)| std::cmp::Reverse(*sz));
    let total_size: u64 = dirs.iter().map(|(_, s, _)| *s).sum();
    let total_files: usize = dirs.iter().map(|(_, _, c)| *c).sum();

    let children: Vec<CategoryChildItem> = dirs
        .iter()
        .take(MAX_CHILDREN_DISPLAY)
        .map(|(p, sz, cnt)| CategoryChildItem {
            name: p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.to_string_lossy().to_string()),
            path: p.to_string_lossy().to_string(),
            is_dir: true,
            size_bytes: *sz,
            file_count: *cnt,
        })
        .collect();

    let purge_targets: Vec<PathBuf> = dirs.into_iter().map(|(p, _, _)| p).collect();

    let item = CleanCategoryItem {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        path: root_display.to_string(),
        paths: Vec::new(),
        size_bytes: total_size,
        file_count: total_files,
        is_selected: is_selected && total_size > 0,
        is_safe,
    };

    let cache = CachedDeepCategory {
        children,
        purge_targets,
    };

    (item, cache)
}

fn gather_c_drive_fixed_specs() -> Vec<FixedCategorySpec> {
    let local_appdata = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| "C:\\Users\\Default\\AppData\\Local".to_string());
    let appdata =
        std::env::var("APPDATA").unwrap_or_else(|_| "C:\\Users\\Default\\AppData\\Roaming".to_string());
    let local_low = PathBuf::from(&local_appdata)
        .parent()
        .map(|p| p.join("LocalLow"))
        .unwrap_or_else(|| PathBuf::from("C:\\Users\\Default\\AppData\\LocalLow"));
    let program_data =
        std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    let pf_x86 =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());

    let mut gpu_paths = vec![
        PathBuf::from(&local_appdata).join("D3DSCache"),
        PathBuf::from(&local_appdata).join("NVIDIA").join("DXCache"),
        PathBuf::from(&local_appdata).join("NVIDIA").join("GLCache"),
        PathBuf::from(&local_appdata).join("NVIDIA").join("OptixCache"),
        local_low.join("NVIDIA").join("PerDriverVersion").join("DXCache"),
        PathBuf::from(&program_data).join("NVIDIA Corporation").join("NV_Cache"),
        PathBuf::from(&local_appdata).join("AMD").join("DxCache"),
        local_low.join("AMD").join("DxCache"),
        PathBuf::from(&local_appdata).join("Intel").join("ShaderCache"),
        local_low.join("Intel").join("ShaderCache"),
        PathBuf::from(&local_appdata).join("UnrealEngine"),
        PathBuf::from(&pf_x86).join("Steam").join("steamapps").join("shadercache"),
    ];
    gpu_paths.retain(|p| p.exists());
    if gpu_paths.is_empty() {
        gpu_paths.push(PathBuf::from(&local_appdata).join("D3DSCache"));
    }

    vec![
        FixedCategorySpec {
            id: "windows_old",
            name: "Previous Windows Installations".to_string(),
            description: "Backup of old Windows installations (Windows.old) retained after upgrades",
            paths: vec![PathBuf::from("C:\\Windows.old")],
            max_depth: 5,
            is_selected: false,
            is_safe: false,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "gpu_shader_caches",
            name: "GPU & Engine Shader Caches".to_string(),
            description: "DirectX, NVIDIA DX/GL/Optix, AMD, Intel, Unreal & Steam shader caches",
            paths: gpu_paths,
            max_depth: 4,
            is_selected: true,
            is_safe: true,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "app_updater_caches",
            name: "App Updater & Staging Caches".to_string(),
            description: "Squirrel, EdgeUpdate & Google Update download staging caches",
            paths: vec![
                PathBuf::from(&local_appdata).join("SquirrelTemp"),
                PathBuf::from(&local_appdata).join("Microsoft").join("EdgeUpdate").join("Download"),
                PathBuf::from(&pf_x86).join("Google").join("Update").join("Download"),
            ],
            max_depth: 4,
            is_selected: true,
            is_safe: true,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "package_cache",
            name: "Windows Package Install Caches".to_string(),
            description: "Cached MSI/EXE installers kept for uninstall or repair",
            paths: vec![
                PathBuf::from(&program_data).join("Package Cache"),
                PathBuf::from(&local_appdata).join("Package Cache"),
            ],
            max_depth: 4,
            is_selected: false,
            is_safe: false,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "delivery_opt",
            name: "Delivery Optimization & Driver Temp".to_string(),
            description: "Peer-to-peer Windows Update cache and temporary DriverStore staging files",
            paths: vec![
                PathBuf::from(&windir)
                    .join("SoftwareDistribution")
                    .join("DeliveryOptimization")
                    .join("Cache"),
                PathBuf::from(&program_data).join("Microsoft").join("Network").join("Downloader"),
                PathBuf::from(&windir).join("System32").join("DriverStore").join("Temp"),
            ],
            max_depth: 4,
            is_selected: true,
            is_safe: true,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "crash_dumps_kernel",
            name: "Crash Dumps & Kernel Reports".to_string(),
            description: "MEMORY.DMP, LiveKernelReports, Minidump & application CrashDumps",
            paths: vec![
                PathBuf::from(&windir).join("MEMORY.DMP"),
                PathBuf::from(&windir).join("LiveKernelReports"),
                PathBuf::from(&windir).join("Minidump"),
                PathBuf::from(&local_appdata).join("CrashDumps"),
            ],
            max_depth: 3,
            is_selected: true,
            is_safe: true,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "media_app_caches",
            name: "Creative & Sync App Caches".to_string(),
            description: "Adobe Media Cache, CapCut cache & OneDrive diagnostic logs",
            paths: vec![
                PathBuf::from(&appdata).join("Adobe").join("Common").join("Media Cache"),
                PathBuf::from(&appdata).join("Adobe").join("Common").join("Media Cache Files"),
                PathBuf::from(&local_appdata).join("CapCut").join("User Data").join("Cache"),
                PathBuf::from(&local_appdata).join("OneDrive").join("logs"),
            ],
            max_depth: 4,
            is_selected: true,
            is_safe: true,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "prefetch",
            name: "Windows Prefetch Data".to_string(),
            description: "Historical application launch optimization traces",
            paths: vec![PathBuf::from(&windir).join("Prefetch")],
            max_depth: 2,
            is_selected: false,
            is_safe: false,
            thumbcache_only: false,
        },
        FixedCategorySpec {
            id: "thumb_cache",
            name: "File Explorer Thumbnail Cache".to_string(),
            description: "Cached thumbcache_*.db image and video preview databases",
            paths: vec![PathBuf::from(&local_appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Explorer")],
            max_depth: 1,
            is_selected: false,
            is_safe: true,
            thumbcache_only: true,
        },
        FixedCategorySpec {
            id: "recycle_bin",
            name: "Complete Recycle Bin (C:)".to_string(),
            description: "Permanently erase all deleted files sitting in the C: Recycle Bin",
            paths: vec![PathBuf::from("C:\\$Recycle.Bin")],
            max_depth: 5,
            is_selected: false,
            is_safe: false,
            thumbcache_only: false,
        },
    ]
}

pub fn run_deep_clean_scan(
    drive: &str,
    protected_paths: &[String],
    deep_cache: &DeepCleanCache,
) -> QuickCleanResult {
    let start_time = Instant::now();
    let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    let drive_key = format!("{}:\\", drive_letter).to_lowercase();
    let root_path = PathBuf::from(format!("{}:\\", drive_letter));

    let protected_lower: Vec<String> = protected_paths
        .iter()
        .map(|p| normalize_path_lower(p))
        .filter(|p| !p.is_empty())
        .collect();

    let mut categories = Vec::new();
    let mut cache_map: HashMap<String, CachedDeepCategory> = HashMap::new();

    if drive_letter == 'C' {
        let fixed_specs = gather_c_drive_fixed_specs();
        let mut sweep_exclusions = protected_lower.to_vec();
        for spec in &fixed_specs {
            for p in &spec.paths {
                let norm = normalize_path_lower(&p.to_string_lossy());
                if norm.starts_with("c:\\users\\") && !sweep_exclusions.contains(&norm) {
                    sweep_exclusions.push(norm);
                }
            }
        }

        let fixed_results: Vec<(CleanCategoryItem, CachedDeepCategory)> = fixed_specs
            .into_par_iter()
            .map(|spec| scan_fixed_category(spec, &protected_lower))
            .collect();

        for (item, cached) in fixed_results {
            cache_map.insert(item.id.clone(), cached);
            categories.push(item);
        }

        let sweep = sweep_dir_parallel(&root_path, 0, 6, true, &sweep_exclusions);

        let mut temp_and_dumps = sweep.temp_partial;
        temp_and_dumps.extend(sweep.dumps_logs);
        let (item_junk, cache_junk) = build_file_bucket_category(
            "forgotten_temp_dumps",
            "Orphaned Temp, Logs & Dumps (C:)",
            "Temporary files, partial downloads, crash dumps & large logs across user folders",
            "C:\\Users (and non-system folders)",
            temp_and_dumps,
            true,
            true,
        );
        cache_map.insert(item_junk.id.clone(), cache_junk);
        categories.push(item_junk);

        let (item_bak, cache_bak) = build_file_bucket_category(
            "old_backups_c",
            "Old Backups (.bak / .old) (C:)",
            "Leftover backup and .old/.orig files across user folders",
            "C:\\Users",
            sweep.backups,
            false,
            false,
        );
        cache_map.insert(item_bak.id.clone(), cache_bak);
        categories.push(item_bak);

        let (item_inst, cache_inst) = build_file_bucket_category(
            "old_installers_c",
            "Old Setup Installers & ISOs (30d+)",
            "Forgotten .msi, .iso, .img & setup installers older than 30 days in Downloads/Desktop",
            "C:\\Users\\*\\Downloads & Desktop",
            sweep.installers,
            false,
            false,
        );
        cache_map.insert(item_inst.id.clone(), cache_inst);
        categories.push(item_inst);
    } else {
        let recycle_spec = FixedCategorySpec {
            id: "recycle_bin",
            name: format!("Recycle Bin ({}:)", drive_letter),
            description: "Permanently erase all deleted files sitting in the Recycle Bin on this drive",
            paths: vec![root_path.join("$Recycle.Bin")],
            max_depth: 5,
            is_selected: false,
            is_safe: false,
            thumbcache_only: false,
        };
        let (recycle_item, recycle_cache) = scan_fixed_category(recycle_spec, &protected_lower);
        cache_map.insert(recycle_item.id.clone(), recycle_cache);
        categories.push(recycle_item);

        let sweep = sweep_dir_parallel(&root_path, 0, 7, false, &protected_lower);

        let root_str = root_path.to_string_lossy().to_string();

        let (item_caches, cache_caches) = build_dir_bucket_category(
            "drive_cache_folders",
            &format!("Cache, Temp & Scratch Folders ({}:)", drive_letter),
            "Temp, tmp, .cache, Logs, CrashDumps & Media/Shader Cache folders across this drive",
            &root_str,
            sweep.cache_folders,
            true,
            true,
        );
        cache_map.insert(item_caches.id.clone(), cache_caches);
        categories.push(item_caches);

        let (item_games, cache_games) = build_dir_bucket_category(
            "game_launcher_caches",
            &format!("Game & Launcher Caches ({}:)", drive_letter),
            "Aborted Steam downloading staging, Steam shader caches & Epic .egstore caches",
            &root_str,
            sweep.game_caches,
            true,
            true,
        );
        cache_map.insert(item_games.id.clone(), cache_games);
        categories.push(item_games);

        let (item_tmp, cache_tmp) = build_file_bucket_category(
            "temp_partial_files",
            &format!("Temp & Partial Downloads ({}:)", drive_letter),
            "Orphaned .tmp, .part, .crdownload & stale Office lock (~$) files",
            &root_str,
            sweep.temp_partial,
            true,
            true,
        );
        cache_map.insert(item_tmp.id.clone(), cache_tmp);
        categories.push(item_tmp);

        let (item_logs, cache_logs) = build_file_bucket_category(
            "dumps_large_logs",
            &format!("Crash Dumps & Large Logs ({}:)", drive_letter),
            "Crash dumps (.dmp, .mdmp) and oversized log files (>= 1 MB)",
            &root_str,
            sweep.dumps_logs,
            true,
            true,
        );
        cache_map.insert(item_logs.id.clone(), cache_logs);
        categories.push(item_logs);

        let (item_bak, cache_bak) = build_file_bucket_category(
            "old_backups",
            &format!("Old Backups & Leftovers ({}:)", drive_letter),
            "Backup files (.bak, .old, .orig) found on this drive",
            &root_str,
            sweep.backups,
            false,
            false,
        );
        cache_map.insert(item_bak.id.clone(), cache_bak);
        categories.push(item_bak);

        let (item_inst, cache_inst) = build_file_bucket_category(
            "installers_isos",
            &format!("Installers & ISO Disk Images ({}:)", drive_letter),
            "Forgotten .iso, .img, .msi, .msp & setup installer executables",
            &root_str,
            sweep.installers,
            false,
            false,
        );
        cache_map.insert(item_inst.id.clone(), cache_inst);
        categories.push(item_inst);
    }

    // Sort non-empty high-yield categories first so the user sees actionable items immediately
    categories.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));

    if let Ok(mut guard) = deep_cache.write() {
        guard.insert(drive_key, cache_map);
    }

    let total_size_bytes = categories.iter().map(|c| c.size_bytes).sum();
    let total_files = categories.iter().map(|c| c.file_count).sum();
    let elapsed_ms = start_time.elapsed().as_millis() as u64;

    QuickCleanResult {
        total_size_bytes,
        total_files,
        categories,
        elapsed_ms,
    }
}

pub fn get_deep_clean_children(
    drive: &str,
    category_id: &str,
    deep_cache: &DeepCleanCache,
) -> Vec<CategoryChildItem> {
    let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    let drive_key = format!("{}:\\", drive_letter).to_lowercase();

    if let Ok(guard) = deep_cache.read() {
        if let Some(drive_map) = guard.get(&drive_key) {
            if let Some(cat) = drive_map.get(category_id) {
                return cat.children.clone();
            }
        }
    }
    Vec::new()
}

pub fn purge_deep_clean_categories<F>(
    drive: &str,
    category_ids: Vec<String>,
    excluded_paths: &[String],
    protected_paths: &[String],
    deep_cache: &DeepCleanCache,
    purge_dir_contents_filtered_fn: F,
) -> (u64, usize, Vec<String>)
where
    F: Fn(&Path, &HashSet<String>, &[String]) -> (u64, usize),
{
    let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    let drive_key = format!("{}:\\", drive_letter).to_lowercase();
    let mut total_freed = 0u64;
    let mut total_removed = 0usize;
    let mut purged_paths = Vec::new();

    let protected_lower = normalize_protected_rules(Some(protected_paths.to_vec()));
    let excluded_set: HashSet<String> = excluded_paths
        .iter()
        .map(|p| normalize_path_lower(p))
        .filter(|p| !p.is_empty())
        .collect();

    let cached_targets: HashMap<String, Vec<PathBuf>> = deep_cache
        .read()
        .ok()
        .and_then(|g| {
            g.get(&drive_key).map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.purge_targets.clone()))
                    .collect()
            })
        })
        .unwrap_or_default();

    let fixed_specs = if drive_letter == 'C' {
        gather_c_drive_fixed_specs()
    } else {
        vec![FixedCategorySpec {
            id: "recycle_bin",
            name: String::new(),
            description: "",
            paths: vec![PathBuf::from(format!("{}:\\$Recycle.Bin", drive_letter))],
            max_depth: 5,
            is_selected: false,
            is_safe: false,
            thumbcache_only: false,
        }]
    };

    for cat_id in &category_ids {
        if cat_id == "recycle_bin" {
            let bin_path = PathBuf::from(format!("{}:\\$Recycle.Bin", drive_letter));
            let bin_str = bin_path.to_string_lossy().to_string();
            let bin_norm = normalize_path_lower(&bin_str);
            if path_matches_protected(&bin_str, &protected_lower)
                || excluded_set.contains(&bin_norm)
            {
                continue;
            }
            if recycle_bin_exclusion_active(&bin_path, &excluded_set, &protected_lower) {
                // Do not call SHEmptyRecycleBinW when Recycle Bin items/rules are excluded or protected
                let (f, c) = purge_recycle_bin_filtered(
                    &bin_path,
                    &excluded_set,
                    &protected_lower,
                    &purge_dir_contents_filtered_fn,
                );
                total_freed += f;
                total_removed += c;
                if c > 0 {
                    purged_paths.push(bin_str);
                }
            } else {
                let (before_sz, before_cnt) = query_recycle_bin_drive(drive_letter);
                if before_cnt > 0 && empty_recycle_bin_drive(drive_letter) {
                    let (after_sz, after_cnt) = query_recycle_bin_drive(drive_letter);
                    total_freed += before_sz.saturating_sub(after_sz);
                    total_removed += before_cnt.saturating_sub(after_cnt);
                    purged_paths.push(bin_str);
                }
            }
            continue;
        }

        if let Some(targets) = cached_targets.get(cat_id) {
            if !targets.is_empty() {
                for target in targets {
                    let Ok(meta) = std::fs::symlink_metadata(target) else {
                        continue;
                    };
                    let t_str = target.to_string_lossy().to_string();
                    let t_norm = normalize_path_lower(&t_str);
                    if path_matches_protected(&t_str, &protected_lower)
                        || excluded_set.contains(&t_norm)
                    {
                        continue;
                    }
                    if is_reparse_or_symlink(target) {
                        // Never follow a junction or symlink target during purge; unlink only the link
                        remove_reparse_link(target);
                        continue;
                    }
                    if meta.is_dir() {
                        let (f, c) =
                            purge_dir_contents_filtered_fn(target, &excluded_set, &protected_lower);
                        if excluded_set.is_empty() && protected_lower.is_empty() {
                            let _ = std::fs::remove_dir(target);
                        } else {
                            let _ = std::fs::remove_dir(target); // succeeds only if empty
                        }
                        total_freed += f;
                        total_removed += c;
                        if c > 0 || !target.exists() {
                            purged_paths.push(t_str);
                        }
                    } else if meta.is_file() {
                        let len = meta.len();
                        if std::fs::remove_file(target).is_ok() {
                            total_freed += len;
                            total_removed += 1;
                            purged_paths.push(t_str);
                        }
                    }
                }
                continue;
            }
        }

        if let Some(spec) = fixed_specs.iter().find(|s| s.id == cat_id.as_str()) {
            for p in &spec.paths {
                let p_str = p.to_string_lossy().to_string();
                let p_norm = normalize_path_lower(&p_str);
                if path_matches_protected(&p_str, &protected_lower)
                    || excluded_set.contains(&p_norm)
                {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(p) else {
                    continue;
                };
                if is_reparse_or_symlink(p) {
                    continue;
                }
                if spec.thumbcache_only {
                    if let Ok(entries) = std::fs::read_dir(p) {
                        for entry in entries.flatten() {
                            let ep = entry.path();
                            if is_reparse_or_symlink(&ep) {
                                continue;
                            }
                            let ep_str = ep.to_string_lossy().to_string();
                            let ep_norm = normalize_path_lower(&ep_str);
                            if path_matches_protected(&ep_str, &protected_lower)
                                || excluded_set.contains(&ep_norm)
                            {
                                continue;
                            }
                            let lower = entry.file_name().to_string_lossy().to_lowercase();
                            if lower.starts_with("thumbcache_") && lower.ends_with(".db") {
                                if let Ok(em) = std::fs::symlink_metadata(&ep) {
                                    if em.is_file() {
                                        let len = em.len();
                                        if std::fs::remove_file(&ep).is_ok() {
                                            total_freed += len;
                                            total_removed += 1;
                                            purged_paths.push(ep_str);
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if meta.is_file() {
                    let len = meta.len();
                    if std::fs::remove_file(p).is_ok() {
                        total_freed += len;
                        total_removed += 1;
                        purged_paths.push(p_str);
                    }
                } else if meta.is_dir() {
                    let (f, c) =
                        purge_dir_contents_filtered_fn(p, &excluded_set, &protected_lower);
                    total_freed += f;
                    total_removed += c;
                    if c > 0 {
                        purged_paths.push(p_str);
                    }
                }
            }
        }
    }

    if let Ok(mut guard) = deep_cache.write() {
        if let Some(drive_map) = guard.get_mut(&drive_key) {
            for cat_id in &category_ids {
                drive_map.remove(cat_id);
            }
        }
    }

    (total_freed, total_removed, purged_paths)
}
