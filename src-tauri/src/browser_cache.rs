use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};

use crate::models::{
    BrowserCachePurgeResult, BrowserCacheScanResult, BrowserCacheTarget, BrowserInstanceInfo,
    BrowserOriginHog, BrowserProcessActionResult, BrowserProfileSummary, CategoryChildItem,
};

const WINDOWS_EPOCH_DIFF_SECS: u64 = 11_644_473_600;
const STALE_PROFILE_AGE_SECS: u64 = 90 * 86_400;

#[derive(Clone, Copy)]
struct ChromiumBrowserDef {
    id: &'static str,
    name: &'static str,
    exe_name: &'static str,
    exe_path_marker: &'static str,
    rel_user_data: &'static [&'static str],
}

const CHROMIUM_BROWSERS: &[ChromiumBrowserDef] = &[
    ChromiumBrowserDef {
        id: "chrome",
        name: "Google Chrome",
        exe_name: "chrome.exe",
        exe_path_marker: "\\google\\chrome\\application\\",
        rel_user_data: &["Google", "Chrome", "User Data"],
    },
    ChromiumBrowserDef {
        id: "edge",
        name: "Microsoft Edge",
        exe_name: "msedge.exe",
        exe_path_marker: "\\microsoft\\edge\\application\\",
        rel_user_data: &["Microsoft", "Edge", "User Data"],
    },
    ChromiumBrowserDef {
        id: "brave",
        name: "Brave Browser",
        exe_name: "brave.exe",
        exe_path_marker: "\\bravesoftware\\brave-browser\\application\\",
        rel_user_data: &["BraveSoftware", "Brave-Browser", "User Data"],
    },
    ChromiumBrowserDef {
        id: "chrome_beta",
        name: "Google Chrome Beta",
        exe_name: "chrome.exe",
        exe_path_marker: "\\google\\chrome beta\\application\\",
        rel_user_data: &["Google", "Chrome Beta", "User Data"],
    },
];

struct LocalProfileMeta {
    display_name: String,
    account_hint: String,
    last_active_unix: u64,
}

#[derive(Default, Clone, Copy)]
struct ScanMetrics {
    total_bytes: u64,
    total_files: usize,
    eligible_bytes: u64,
    eligible_files: usize,
}

impl ScanMetrics {
    fn merge(&mut self, other: ScanMetrics) {
        self.total_bytes += other.total_bytes;
        self.total_files += other.total_files;
        self.eligible_bytes += other.eligible_bytes;
        self.eligible_files += other.eligible_files;
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn retention_cutoff_filetime(retention_days: u32) -> Option<u64> {
    if retention_days == 0 {
        return None;
    }
    let cutoff_unix = now_unix_secs().saturating_sub(retention_days as u64 * 86_400);
    Some((cutoff_unix + WINDOWS_EPOCH_DIFF_SECS) * 10_000_000)
}

fn local_appdata_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| "C:\\Users\\Default\\AppData\\Local".to_string()),
    )
}

fn resolve_user_data_dir(def: &ChromiumBrowserDef) -> PathBuf {
    let mut p = local_appdata_dir();
    for seg in def.rel_user_data {
        p.push(seg);
    }
    p
}

#[cfg(windows)]
fn scan_dir_with_retention_filtered(
    dir: &Path,
    cutoff_ft: Option<u64>,
    skip_metadata_json: bool,
    protected_lower: &[String],
) -> ScanMetrics {
    if !dir.exists() {
        return ScanMetrics::default();
    }
    let dir_str = dir.to_string_lossy();
    if crate::deep_clean::path_matches_protected(&dir_str, protected_lower) {
        return ScanMetrics::default();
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
        return ScanMetrics::default();
    }

    let mut metrics = ScanMetrics::default();
    let mut subdirs: Vec<PathBuf> = Vec::new();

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

            if let Ok(name) = String::from_utf16(&find_data.cFileName[..name_len]) {
                let entry_path = if protected_lower.is_empty() {
                    if is_dir {
                        dir.join(&name)
                    } else {
                        PathBuf::new()
                    }
                } else {
                    let ep = dir.join(&name);
                    if crate::deep_clean::path_matches_protected(&ep.to_string_lossy(), protected_lower) {
                        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
                            break;
                        }
                        continue;
                    }
                    ep
                };
                if is_dir {
                    if !is_reparse {
                        subdirs.push(entry_path);
                    }
                } else {
                    if skip_metadata_json && name.eq_ignore_ascii_case("metadata.json") {
                        // Preserve CRX manifest metadata when scanning component_crx_cache
                    } else {
                        let size = ((find_data.nFileSizeHigh as u64) << 32)
                            | (find_data.nFileSizeLow as u64);
                        let ft = ((find_data.ftLastWriteTime.dwHighDateTime as u64) << 32)
                            | (find_data.ftLastWriteTime.dwLowDateTime as u64);
                        metrics.total_bytes += size;
                        metrics.total_files += 1;

                        let is_eligible = match cutoff_ft {
                            Some(cut) => ft <= cut,
                            None => true,
                        };
                        if is_eligible {
                            metrics.eligible_bytes += size;
                            metrics.eligible_files += 1;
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

    for sub in subdirs {
        metrics.merge(scan_dir_with_retention_filtered(
            &sub,
            cutoff_ft,
            false,
            protected_lower,
        ));
    }

    metrics
}

#[cfg(not(windows))]
fn scan_dir_with_retention_filtered(
    dir: &Path,
    _cutoff_ft: Option<u64>,
    skip_metadata_json: bool,
    protected_lower: &[String],
) -> ScanMetrics {
    if !dir.exists()
        || crate::deep_clean::path_matches_protected(&dir.to_string_lossy(), protected_lower)
    {
        return ScanMetrics::default();
    }
    let mut metrics = ScanMetrics::default();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if crate::deep_clean::path_matches_protected(&p.to_string_lossy(), protected_lower) {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() {
                    metrics.merge(scan_dir_with_retention_filtered(&p, None, false, protected_lower));
                } else {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if skip_metadata_json && name.eq_ignore_ascii_case("metadata.json") {
                        continue;
                    }
                    let sz = meta.len();
                    metrics.total_bytes += sz;
                    metrics.total_files += 1;
                    metrics.eligible_bytes += sz;
                    metrics.eligible_files += 1;
                }
            }
        }
    }
    metrics
}

fn scan_dir_with_retention(dir: &Path, cutoff_ft: Option<u64>, skip_metadata_json: bool) -> ScanMetrics {
    scan_dir_with_retention_filtered(dir, cutoff_ft, skip_metadata_json, &[])
}

#[cfg(windows)]
fn scan_file_with_retention(
    file_path: &Path,
    cutoff_ft: Option<u64>,
    protected_lower: &[String],
) -> ScanMetrics {
    if !file_path.exists() || !file_path.is_file() {
        return ScanMetrics::default();
    }
    let path_str = file_path.to_string_lossy();
    if crate::deep_clean::path_matches_protected(&path_str, protected_lower) {
        return ScanMetrics::default();
    }
    let mut wide: Vec<u16> = path_str.encode_utf16().collect();
    wide.push(0);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut find_data as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return ScanMetrics::default();
    }
    unsafe {
        FindClose(handle);
    }

    let size = ((find_data.nFileSizeHigh as u64) << 32) | (find_data.nFileSizeLow as u64);
    let ft = ((find_data.ftLastWriteTime.dwHighDateTime as u64) << 32)
        | (find_data.ftLastWriteTime.dwLowDateTime as u64);
    let is_eligible = match cutoff_ft {
        Some(cut) => ft <= cut,
        None => true,
    };

    ScanMetrics {
        total_bytes: size,
        total_files: 1,
        eligible_bytes: if is_eligible { size } else { 0 },
        eligible_files: if is_eligible { 1 } else { 0 },
    }
}

#[cfg(not(windows))]
fn scan_file_with_retention(
    file_path: &Path,
    _cutoff_ft: Option<u64>,
    protected_lower: &[String],
) -> ScanMetrics {
    if crate::deep_clean::path_matches_protected(&file_path.to_string_lossy(), protected_lower) {
        return ScanMetrics::default();
    }
    if let Ok(meta) = file_path.metadata() {
        if meta.is_file() {
            let sz = meta.len();
            return ScanMetrics {
                total_bytes: sz,
                total_files: 1,
                eligible_bytes: sz,
                eligible_files: 1,
            };
        }
    }
    ScanMetrics::default()
}

fn scan_paths_combined(
    paths: &[PathBuf],
    cutoff_ft: Option<u64>,
    skip_metadata_json: bool,
    protected_lower: &[String],
) -> ScanMetrics {
    let mut combined = ScanMetrics::default();
    for p in paths {
        if !p.exists()
            || crate::deep_clean::path_matches_protected(&p.to_string_lossy(), protected_lower)
        {
            continue;
        }
        if p.is_dir() {
            combined.merge(scan_dir_with_retention_filtered(
                p,
                cutoff_ft,
                skip_metadata_json,
                protected_lower,
            ));
        } else {
            combined.merge(scan_file_with_retention(p, cutoff_ft, protected_lower));
        }
    }
    combined
}

fn parse_local_state_profiles(user_data: &Path) -> HashMap<String, LocalProfileMeta> {
    let mut map = HashMap::new();
    let local_state = user_data.join("Local State");
    let Ok(raw) = std::fs::read_to_string(&local_state) else {
        return map;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return map;
    };
    let Some(info_cache) = json
        .get("profile")
        .and_then(|p| p.get("info_cache"))
        .and_then(|c| c.as_object())
    else {
        return map;
    };

    for (dir_name, entry) in info_cache {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                entry
                    .get("gaia_name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(dir_name.as_str())
            .to_string();

        let account_hint = entry
            .get("user_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();

        let last_active_unix = entry
            .get("active_time")
            .and_then(|v| v.as_f64())
            .map(|f| if f > 0.0 { f as u64 } else { 0 })
            .unwrap_or(0);

        map.insert(
            dir_name.clone(),
            LocalProfileMeta {
                display_name: name,
                account_hint,
                last_active_unix,
            },
        );
    }

    map
}

fn is_profile_dir_name(name: &str) -> bool {
    name == "Default"
        || name.starts_with("Profile ")
        || name == "Guest Profile"
        || name == "System Profile"
}

fn list_profile_dirs(user_data: &Path) -> Vec<String> {
    let mut dirs = Vec::new();
    if let Ok(entries) = std::fs::read_dir(user_data) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                if is_profile_dir_name(&name) {
                    dirs.push(name);
                }
            }
        }
    }
    dirs.sort_by(|a, b| {
        if a == "Default" {
            std::cmp::Ordering::Less
        } else if b == "Default" {
            std::cmp::Ordering::Greater
        } else {
            a.cmp(b)
        }
    });
    dirs
}

fn extract_origin_from_cache_storage_index(origin_dir: &Path) -> String {
    let index_path = origin_dir.join("index.txt");
    if let Ok(bytes) = std::fs::read(&index_path) {
        let slice = if bytes.len() > 2048 { &bytes[..2048] } else { &bytes[..] };
        let text = String::from_utf8_lossy(slice);
        for prefix in ["https://", "http://"] {
            if let Some(start) = text.find(prefix) {
                let tail = &text[start..];
                let end = tail
                    .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-' | ':' | '/'))
                    .unwrap_or(tail.len());
                let candidate = tail[..end].trim_end_matches('/');
                if candidate.len() > prefix.len() {
                    return candidate.to_string();
                }
            }
        }
    }
    let fallback = origin_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("origin");
    if fallback.len() > 14 {
        format!("Origin {}…", &fallback[..12])
    } else {
        fallback.to_string()
    }
}

fn parse_indexeddb_origin_name(folder_name: &str) -> String {
    let trimmed = folder_name
        .strip_suffix(".indexeddb.leveldb")
        .or_else(|| folder_name.strip_suffix(".indexeddb.blob"))
        .unwrap_or(folder_name);

    if let Some((scheme, rest)) = trimmed.split_once('_') {
        if scheme == "https" || scheme == "http" {
            let host = rest
                .rsplit_once('_')
                .map(|(h, port)| {
                    if port == "0" {
                        h.to_string()
                    } else {
                        format!("{}:{}", h, port)
                    }
                })
                .unwrap_or_else(|| rest.to_string());
            return format!("{}://{}", scheme, host);
        }
        if scheme == "chrome-extension" {
            let ext_id = rest.split('_').next().unwrap_or(rest);
            return format!("chrome-extension://{}", ext_id);
        }
    }
    trimmed.to_string()
}

#[cfg(windows)]
fn query_process_image_path_lower(pid: u32) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(handle) };
    if ok == 0 || len == 0 {
        return None;
    }
    Some(
        OsString::from_wide(&buf[..len as usize])
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase(),
    )
}

#[cfg(windows)]
fn find_process_pids(exe_name: &str, exe_path_marker: Option<&str>) -> Vec<u32> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return Vec::new();
    }

    let target_lower = exe_name.to_ascii_lowercase();
    let mut pids = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = OsString::from_wide(&entry.szExeFile[..len])
                .to_string_lossy()
                .to_ascii_lowercase();
            if name == target_lower {
                let mut matched = true;
                if let Some(marker) = exe_path_marker {
                    if let Some(img_path) = query_process_image_path_lower(entry.th32ProcessID) {
                        matched = img_path.contains(marker);
                    } else if marker.contains("beta") {
                        // Do not misattribute unreadable Chrome Stable PIDs to Chrome Beta
                        matched = false;
                    }
                }
                if matched {
                    pids.push(entry.th32ProcessID);
                }
            }
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }

    unsafe {
        CloseHandle(snap);
    }
    pids
}

#[cfg(windows)]
unsafe extern "system" fn enum_windows_close_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::BOOL {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };
    let target_pids = &*(lparam as *const HashSet<u32>);
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != 0 && target_pids.contains(&pid) {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
    1
}

pub fn count_running_processes(exe_name: &str, exe_path_marker: Option<&str>) -> usize {
    #[cfg(windows)]
    {
        find_process_pids(exe_name, exe_path_marker).len()
    }
    #[cfg(not(windows))]
    {
        let _ = (exe_name, exe_path_marker);
        0
    }
}

fn push_target_if_nonempty(
    targets: &mut Vec<BrowserCacheTarget>,
    browser: &ChromiumBrowserDef,
    profile_dir: &str,
    profile_name: &str,
    category_key: &str,
    name: &str,
    description: &str,
    paths: Vec<PathBuf>,
    tier: &str,
    cutoff_ft: Option<u64>,
    is_selected: bool,
    can_delete: bool,
    can_compress: bool,
    is_stale_crx_only: bool,
    protected_lower: &[String],
) {
    let existing: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| {
            p.exists()
                && !crate::deep_clean::path_matches_protected(&p.to_string_lossy(), protected_lower)
        })
        .collect();
    if existing.is_empty() {
        return;
    }

    let metrics = scan_paths_combined(&existing, cutoff_ft, is_stale_crx_only, protected_lower);
    if metrics.total_bytes == 0 && metrics.total_files == 0 {
        return;
    }

    let primary_path = existing
        .first()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let path_strings: Vec<String> = existing
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    targets.push(BrowserCacheTarget {
        id: format!("{}_{}_{}", browser.id, profile_dir, category_key),
        browser_id: browser.id.to_string(),
        profile_dir: profile_dir.to_string(),
        profile_name: profile_name.to_string(),
        category_key: category_key.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        path: primary_path,
        paths: path_strings,
        tier: tier.to_string(),
        size_bytes: metrics.total_bytes,
        eligible_size_bytes: metrics.eligible_bytes,
        file_count: metrics.total_files,
        eligible_file_count: metrics.eligible_files,
        is_selected,
        can_delete,
        can_compress,
        is_stale_crx_only,
    });
}

fn collect_profile_origin_hogs(
    browser: &ChromiumBrowserDef,
    profile_dir: &str,
    profile_name: &str,
    profile_path: &Path,
    protected_lower: &[String],
) -> Vec<BrowserOriginHog> {
    let mut hogs = Vec::new();
    const MIN_HOG_BYTES: u64 = 512 * 1024;

    // 1. Service Worker CacheStorage (safe to clear per-origin)
    let cs_dir = profile_path.join("Service Worker").join("CacheStorage");
    if cs_dir.exists()
        && !crate::deep_clean::path_matches_protected(&cs_dir.to_string_lossy(), protected_lower)
    {
        if let Ok(entries) = std::fs::read_dir(&cs_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir()
                    && !crate::deep_clean::path_matches_protected(
                        &p.to_string_lossy(),
                        protected_lower,
                    )
                {
                    let m = scan_dir_with_retention_filtered(&p, None, false, protected_lower);
                    if m.total_bytes >= MIN_HOG_BYTES {
                        let origin = extract_origin_from_cache_storage_index(&p);
                        hogs.push(BrowserOriginHog {
                            id: format!("hog_sw_{}_{}_{}", browser.id, profile_dir, entry.file_name().to_string_lossy()),
                            browser_id: browser.id.to_string(),
                            profile_dir: profile_dir.to_string(),
                            profile_name: profile_name.to_string(),
                            origin,
                            storage_type: "Service Worker CacheStorage".to_string(),
                            path: p.to_string_lossy().to_string(),
                            size_bytes: m.total_bytes,
                            file_count: m.total_files,
                            is_safe_cache: true,
                        });
                    }
                }
            }
        }
    }

    // 2. IndexedDB (site database — protected unless manually cleared)
    let idb_dir = profile_path.join("IndexedDB");
    if idb_dir.exists()
        && !crate::deep_clean::path_matches_protected(&idb_dir.to_string_lossy(), protected_lower)
    {
        if let Ok(entries) = std::fs::read_dir(&idb_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir()
                    && !crate::deep_clean::path_matches_protected(
                        &p.to_string_lossy(),
                        protected_lower,
                    )
                {
                    let folder = entry.file_name().to_string_lossy().to_string();
                    if folder.ends_with(".indexeddb.leveldb") || folder.ends_with(".indexeddb.blob") {
                        let m = scan_dir_with_retention_filtered(&p, None, false, protected_lower);
                        if m.total_bytes >= MIN_HOG_BYTES {
                            let origin = parse_indexeddb_origin_name(&folder);
                            hogs.push(BrowserOriginHog {
                                id: format!("hog_idb_{}_{}_{}", browser.id, profile_dir, folder),
                                browser_id: browser.id.to_string(),
                                profile_dir: profile_dir.to_string(),
                                profile_name: profile_name.to_string(),
                                origin,
                                storage_type: "IndexedDB".to_string(),
                                path: p.to_string_lossy().to_string(),
                                size_bytes: m.total_bytes,
                                file_count: m.total_files,
                                is_safe_cache: false,
                            });
                        }
                    }
                }
            }
        }
    }

    hogs
}

fn scan_browser_instance(
    browser: ChromiumBrowserDef,
    cutoff_ft: Option<u64>,
    now_unix: u64,
    protected_lower: &[String],
) -> Option<(
    BrowserInstanceInfo,
    Vec<BrowserCacheTarget>,
    Vec<BrowserOriginHog>,
)> {
    let user_data = resolve_user_data_dir(&browser);
    if !user_data.exists() || !user_data.is_dir() {
        return None;
    }
    let scoped_prot =
        crate::deep_clean::scope_protected_rules(protected_lower, &user_data.to_string_lossy());
    if crate::deep_clean::path_matches_protected(&user_data.to_string_lossy(), &scoped_prot) {
        return None;
    }
    let protected_lower = &scoped_prot;

    let running_process_count =
        count_running_processes(browser.exe_name, Some(browser.exe_path_marker));
    let info_cache = parse_local_state_profiles(&user_data);
    let profile_dirs = list_profile_dirs(&user_data);

    let root_metrics = scan_dir_with_retention(&user_data, None, false);
    let mut targets: Vec<BrowserCacheTarget> = Vec::new();
    let mut origin_hogs: Vec<BrowserOriginHog> = Vec::new();

    // Scan each profile in parallel
    let profile_results: Vec<(
        BrowserProfileSummary,
        Vec<BrowserCacheTarget>,
        Vec<BrowserOriginHog>,
    )> = profile_dirs
        .into_par_iter()
        .map(|prof_dir| {
            let prof_path = user_data.join(&prof_dir);
            let prof_total = scan_dir_with_retention(&prof_path, None, false);
            let meta = info_cache.get(&prof_dir);

            let display_name = meta
                .map(|m| m.display_name.clone())
                .unwrap_or_else(|| prof_dir.clone());
            let account_hint = meta.map(|m| m.account_hint.clone()).unwrap_or_default();
            let last_active_unix = meta.map(|m| m.last_active_unix).unwrap_or(0);
            let is_orphaned = !info_cache.contains_key(&prof_dir) && prof_dir != "System Profile";
            let is_stale = last_active_unix > 0
                && now_unix.saturating_sub(last_active_unix) > STALE_PROFILE_AGE_SECS;

            let mut p_targets = Vec::new();

            if !crate::deep_clean::path_matches_protected(
                &prof_path.to_string_lossy(),
                protected_lower,
            ) {
                // Tier 1: Safe Caches
                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "http_cache",
                    "HTTP Disk & Media Cache",
                    "Temporary cached web images, scripts, and pages; regenerated automatically",
                    vec![prof_path.join("Cache"), prof_path.join("Media Cache")],
                    "safe",
                    cutoff_ft,
                    true,
                    true,
                    false,
                    false,
                    protected_lower,
                );

                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "code_cache",
                    "V8 JavaScript & WASM Code Cache",
                    "Compiled V8 bytecode caches for faster repeat page loads; 100% safe to clear",
                    vec![prof_path.join("Code Cache")],
                    "safe",
                    cutoff_ft,
                    true,
                    true,
                    false,
                    false,
                    protected_lower,
                );

                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "service_worker",
                    "Service Worker Asset & Script Cache",
                    "Cached PWA assets & scripts (CacheStorage + ScriptCache); preserves SW registrations",
                    vec![
                        prof_path.join("Service Worker").join("CacheStorage"),
                        prof_path.join("Service Worker").join("ScriptCache"),
                    ],
                    "safe",
                    cutoff_ft,
                    true,
                    true,
                    false,
                    false,
                    protected_lower,
                );

                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "gpu_cache",
                    "GPU & WebGPU Shader Cache",
                    "Compiled graphics and WebGPU/Dawn shader binaries for this profile",
                    vec![
                        prof_path.join("GPUCache"),
                        prof_path.join("DawnWebGPUCache"),
                        prof_path.join("DawnGraphiteCache"),
                        prof_path.join("GrShaderCache"),
                        prof_path.join("GraphiteDawnCache"),
                    ],
                    "safe",
                    cutoff_ft,
                    true,
                    true,
                    false,
                    false,
                    protected_lower,
                );

                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "shared_dict",
                    "Shared Compression Dictionaries",
                    "HTTP Brotli/Zstd shared compression dictionaries cached from websites",
                    vec![prof_path.join("Shared Dictionary")],
                    "safe",
                    cutoff_ft,
                    true,
                    true,
                    false,
                    false,
                    protected_lower,
                );

                // Tier 3: Protected Site Data & Extensions (never auto-selected)
                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "indexeddb",
                    "Site IndexedDB Databases",
                    "Offline web-app databases (e.g., Docs, Notion, Discord, YouTube); clearing may reset app state",
                    vec![prof_path.join("IndexedDB")],
                    "site_data",
                    cutoff_ft,
                    false,
                    true,
                    true,
                    false,
                    protected_lower,
                );

                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "file_system",
                    "Web File System Sandbox",
                    "Origin-private file system storage used by web downloads/editors (e.g., Mega, Figma)",
                    vec![prof_path.join("File System")],
                    "site_data",
                    cutoff_ft,
                    false,
                    true,
                    true,
                    false,
                    protected_lower,
                );

                push_target_if_nonempty(
                    &mut p_targets,
                    &browser,
                    &prof_dir,
                    &display_name,
                    "extensions",
                    "Installed Extensions Payload",
                    "Installed Chrome extensions code (read-only inspection; supports NTFS LZX compression)",
                    vec![prof_path.join("Extensions")],
                    "site_data",
                    None,
                    false,
                    false,
                    true,
                    false,
                    protected_lower,
                );
            }

            let safe_cache_bytes: u64 = p_targets
                .iter()
                .filter(|t| t.tier == "safe")
                .map(|t| t.size_bytes)
                .sum();
            let caution_bytes: u64 = p_targets
                .iter()
                .filter(|t| t.tier == "caution")
                .map(|t| t.size_bytes)
                .sum();
            let site_data_bytes: u64 = p_targets
                .iter()
                .filter(|t| t.tier == "site_data")
                .map(|t| t.size_bytes)
                .sum();

            let hogs = collect_profile_origin_hogs(
                &browser,
                &prof_dir,
                &display_name,
                &prof_path,
                protected_lower,
            );

            let summary = BrowserProfileSummary {
                browser_id: browser.id.to_string(),
                profile_dir: prof_dir,
                display_name,
                account_hint,
                last_active_unix,
                is_orphaned,
                is_stale,
                total_bytes: prof_total.total_bytes,
                safe_cache_bytes,
                caution_bytes,
                site_data_bytes,
            };

            (summary, p_targets, hogs)
        })
        .collect();

    let mut profiles = Vec::new();
    for (summary, p_targets, hogs) in profile_results {
        profiles.push(summary);
        targets.extend(p_targets);
        origin_hogs.extend(hogs);
    }

    // Global / Shared caches at User Data root
    push_target_if_nonempty(
        &mut targets,
        &browser,
        "_global",
        "Shared / Global",
        "global_gpu_shader",
        "Global GPU & Shader Cache",
        "Shared Chromium GPU persistent shader caches at User Data root",
        vec![
            user_data.join("GPUPersistentCache"),
            user_data.join("ShaderCache"),
            user_data.join("GrShaderCache"),
            user_data.join("GraphiteDawnCache"),
        ],
        "safe",
        cutoff_ft,
        true,
        true,
        false,
        false,
        protected_lower,
    );

    push_target_if_nonempty(
        &mut targets,
        &browser,
        "_global",
        "Shared / Global",
        "metrics_crash",
        "Browser Metrics, Crashpad & Extension CRX Cache",
        "Diagnostic telemetry rings (.pma), crash reports, and cached extension installer archives",
        vec![
            user_data.join("BrowserMetrics"),
            user_data.join("BrowserMetrics-spare.pma"),
            user_data.join("CrashpadMetrics-active.pma"),
            user_data.join("Crashpad").join("reports"),
            user_data.join("extensions_crx_cache"),
        ],
        "safe",
        cutoff_ft,
        true,
        true,
        false,
        false,
        protected_lower,
    );

    // Tier 2: Caution / Re-downloadable Components & Models
    push_target_if_nonempty(
        &mut targets,
        &browser,
        "_global",
        "Shared / Global",
        "component_crx_cache",
        "Component Update CRX Cache",
        "Cached component installer packages (SODA, Screen AI, etc.); Chrome re-downloads if needed (preserves metadata.json)",
        vec![user_data.join("component_crx_cache")],
        "caution",
        cutoff_ft,
        false,
        true,
        true,
        true,
        protected_lower,
    );

    push_target_if_nonempty(
        &mut targets,
        &browser,
        "_global",
        "Shared / Global",
        "ai_speech_models",
        "On-Device AI, Speech & OCR Models",
        "Optional offline packs (SODALanguagePacks, screen_ai, SODA, WasmTtsEngine, Optimization Guide); re-downloaded when features are used",
        vec![
            user_data.join("SODALanguagePacks"),
            user_data.join("screen_ai"),
            user_data.join("SODA"),
            user_data.join("WasmTtsEngine"),
            user_data.join("optimization_guide_model_store"),
        ],
        "caution",
        cutoff_ft,
        false,
        true,
        true,
        false,
        protected_lower,
    );

    profiles.sort_by_key(|p| std::cmp::Reverse(p.total_bytes));

    let safe_cache_bytes: u64 = targets
        .iter()
        .filter(|t| t.tier == "safe")
        .map(|t| t.size_bytes)
        .sum();
    let caution_bytes: u64 = targets
        .iter()
        .filter(|t| t.tier == "caution")
        .map(|t| t.size_bytes)
        .sum();
    let site_data_bytes: u64 = targets
        .iter()
        .filter(|t| t.tier == "site_data")
        .map(|t| t.size_bytes)
        .sum();

    let instance = BrowserInstanceInfo {
        browser_id: browser.id.to_string(),
        browser_name: browser.name.to_string(),
        user_data_path: user_data.to_string_lossy().to_string(),
        total_bytes: root_metrics.total_bytes,
        safe_cache_bytes,
        caution_bytes,
        site_data_bytes,
        total_files: root_metrics.total_files,
        running_process_count,
        profiles,
    };

    Some((instance, targets, origin_hogs))
}

#[tauri::command]
pub async fn browser_cache_scan(
    retention_days: Option<u32>,
    protected_paths: Option<Vec<String>>,
) -> Result<BrowserCacheScanResult, String> {
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    tauri::async_runtime::spawn_blocking(move || {
        let start = std::time::Instant::now();
        let ret_days = retention_days.unwrap_or(0);
        let cutoff_ft = retention_cutoff_filetime(ret_days);
        let now_unix = now_unix_secs();

        let scanned: Vec<(
            BrowserInstanceInfo,
            Vec<BrowserCacheTarget>,
            Vec<BrowserOriginHog>,
        )> = CHROMIUM_BROWSERS
            .par_iter()
            .filter_map(|&def| scan_browser_instance(def, cutoff_ft, now_unix, &prot_lower))
            .collect();

        let mut browsers = Vec::new();
        let mut targets = Vec::new();
        let mut origin_hogs = Vec::new();

        for (inst, t_list, h_list) in scanned {
            browsers.push(inst);
            targets.extend(t_list);
            origin_hogs.extend(h_list);
        }

        // Keep Chrome first, then sort others by total size descending
        browsers.sort_by(|a, b| {
            if a.browser_id == "chrome" {
                std::cmp::Ordering::Less
            } else if b.browser_id == "chrome" {
                std::cmp::Ordering::Greater
            } else {
                b.total_bytes.cmp(&a.total_bytes)
            }
        });

        targets.sort_by_key(|t| std::cmp::Reverse(t.size_bytes));
        origin_hogs.sort_by_key(|h| std::cmp::Reverse(h.size_bytes));
        if origin_hogs.len() > 60 {
            origin_hogs.truncate(60);
        }

        let total_user_data_bytes: u64 = browsers.iter().map(|b| b.total_bytes).sum();
        let total_safe_cache_bytes: u64 = targets
            .iter()
            .filter(|t| t.tier == "safe")
            .map(|t| t.size_bytes)
            .sum();
        let total_eligible_safe_bytes: u64 = targets
            .iter()
            .filter(|t| t.tier == "safe")
            .map(|t| t.eligible_size_bytes)
            .sum();
        let total_caution_bytes: u64 = targets
            .iter()
            .filter(|t| t.tier == "caution")
            .map(|t| t.size_bytes)
            .sum();
        let total_site_data_bytes: u64 = targets
            .iter()
            .filter(|t| t.tier == "site_data")
            .map(|t| t.size_bytes)
            .sum();

        Ok(BrowserCacheScanResult {
            browsers,
            targets,
            origin_hogs,
            total_user_data_bytes,
            total_safe_cache_bytes,
            total_eligible_safe_bytes,
            total_caution_bytes,
            total_site_data_bytes,
            retention_days: ret_days,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    })
    .await
    .map_err(|e| format!("Browser cache scan failed: {}", e))?
}

fn is_allowed_chromium_cleanup_path(path: &Path, for_compression: bool) -> bool {
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let norm = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    let local_app = local_appdata_dir()
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");

    if !norm.starts_with(&local_app) {
        return false;
    }

    let in_known_browser = CHROMIUM_BROWSERS.iter().any(|b| {
        let root = resolve_user_data_dir(b)
            .to_string_lossy()
            .to_ascii_lowercase()
            .replace('/', "\\");
        norm.starts_with(&(root + "\\"))
    });
    if !in_known_browser {
        return false;
    }

    // Hard-block sensitive user data files & folders (extensions cannot be deleted, only compressed)
    let forbidden = [
        "\\cookies",
        "\\login data",
        "\\web data",
        "\\history",
        "\\bookmarks",
        "\\preferences",
        "\\secure preferences",
        "\\sessions",
        "\\session storage",
        "\\local storage",
        "\\local state",
        "\\service worker\\database",
    ];
    if forbidden
        .iter()
        .any(|f| norm.ends_with(f) || norm.contains(&(f.to_string() + "\\")))
    {
        return false;
    }
    if !for_compression && (norm.ends_with("\\extensions") || norm.contains("\\extensions\\")) {
        return false;
    }

    let allowed_markers = [
        "\\cache",
        "\\media cache",
        "\\code cache",
        "\\service worker\\cachestorage",
        "\\service worker\\scriptcache",
        "\\gpucache",
        "\\dawnwebgpucache",
        "\\dawngraphitecache",
        "\\grshadercache",
        "\\graphitedawncache",
        "\\shadercache",
        "\\gpupersistentcache",
        "\\shared dictionary",
        "\\browsermetrics",
        "\\browsermetrics-spare.pma",
        "\\crashpadmetrics-active.pma",
        "\\crashpad\\reports",
        "\\extensions_crx_cache",
        "\\component_crx_cache",
        "\\sodalanguagepacks",
        "\\screen_ai",
        "\\soda",
        "\\wasmttsengine",
        "\\optimization_guide_model_store",
        "\\indexeddb",
        "\\file system",
    ];

    let matches_allowed = allowed_markers
        .iter()
        .any(|m| norm.ends_with(m) || norm.contains(&(m.to_string() + "\\")));
    matches_allowed || (for_compression && (norm.ends_with("\\extensions") || norm.contains("\\extensions\\")))
}

#[derive(Default)]
struct PurgeStats {
    freed_bytes: u64,
    removed_files: usize,
    skipped_locked_files: usize,
    skipped_locked_bytes: u64,
}

impl PurgeStats {
    fn merge(&mut self, other: PurgeStats) {
        self.freed_bytes += other.freed_bytes;
        self.removed_files += other.removed_files;
        self.skipped_locked_files += other.skipped_locked_files;
        self.skipped_locked_bytes += other.skipped_locked_bytes;
    }
}

#[cfg(windows)]
fn file_matches_cutoff(meta: &std::fs::Metadata, cutoff_ft: Option<u64>) -> bool {
    let Some(cut) = cutoff_ft else {
        return true;
    };
    use std::os::windows::fs::MetadataExt;
    meta.last_write_time() <= cut
}

#[cfg(not(windows))]
fn file_matches_cutoff(_meta: &std::fs::Metadata, _cutoff_ft: Option<u64>) -> bool {
    true
}

fn is_excluded_exact_or_ancestor(path_str: &str, excluded_lower: &HashSet<String>) -> bool {
    if excluded_lower.is_empty() {
        return false;
    }
    let norm = crate::deep_clean::normalize_path_lower(path_str);
    if excluded_lower.contains(&norm) {
        return true;
    }
    for anc in Path::new(path_str).ancestors() {
        let a_norm = crate::deep_clean::normalize_path_lower(&anc.to_string_lossy());
        if !a_norm.is_empty() && excluded_lower.contains(&a_norm) {
            return true;
        }
    }
    false
}

fn dir_contains_protected(path: &Path, max_depth: usize, protected_lower: &[String]) -> bool {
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
        if crate::deep_clean::path_matches_protected(&ep.to_string_lossy(), protected_lower) {
            return true;
        }
        if ep.is_dir() && dir_contains_protected(&ep, max_depth - 1, protected_lower) {
            return true;
        }
    }
    false
}

fn purge_dir_contents_safe(
    dir: &Path,
    cutoff_ft: Option<u64>,
    skip_metadata_json: bool,
    remove_empty_subdirs: bool,
    excluded_lower: &HashSet<String>,
    protected_lower: &[String],
) -> PurgeStats {
    if !dir.exists() || !dir.is_dir() {
        return PurgeStats::default();
    }
    let dir_str = dir.to_string_lossy().to_string();
    if is_excluded_exact_or_ancestor(&dir_str, excluded_lower)
        || crate::deep_clean::path_matches_protected(&dir_str, protected_lower)
    {
        return PurgeStats::default();
    }
    let mut stats = PurgeStats::default();

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let p_str = p.to_string_lossy().to_string();
            if is_excluded_exact_or_ancestor(&p_str, excluded_lower)
                || crate::deep_clean::path_matches_protected(&p_str, protected_lower)
            {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if skip_metadata_json && name.eq_ignore_ascii_case("metadata.json") {
                continue;
            }

            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }

            if meta.is_dir() {
                let sub = purge_dir_contents_safe(
                    &p,
                    cutoff_ft,
                    false,
                    true,
                    excluded_lower,
                    protected_lower,
                );
                stats.merge(sub);
                if remove_empty_subdirs {
                    let _ = std::fs::remove_dir(&p);
                }
            } else if file_matches_cutoff(&meta, cutoff_ft) {
                let sz = meta.len();
                if std::fs::remove_file(&p).is_ok() {
                    stats.freed_bytes += sz;
                    stats.removed_files += 1;
                } else {
                    stats.skipped_locked_files += 1;
                    stats.skipped_locked_bytes += sz;
                }
            }
        }
    }

    stats
}

fn purge_single_target_path(
    path: &Path,
    cutoff_ft: Option<u64>,
    remove_root_dir: bool,
    excluded_lower: &HashSet<String>,
    protected_lower: &[String],
) -> PurgeStats {
    let p_str = path.to_string_lossy().to_string();
    if is_excluded_exact_or_ancestor(&p_str, excluded_lower)
        || crate::deep_clean::path_matches_protected(&p_str, protected_lower)
    {
        return PurgeStats::default();
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return PurgeStats::default();
    };
    if meta.file_type().is_symlink() || !is_allowed_chromium_cleanup_path(path, false) {
        return PurgeStats::default();
    }

    let norm = p_str
        .to_ascii_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    let skip_meta = norm.ends_with("component_crx_cache");

    if meta.is_dir() {
        let stats = purge_dir_contents_safe(
            path,
            cutoff_ft,
            skip_meta,
            true,
            excluded_lower,
            protected_lower,
        );
        if remove_root_dir {
            let _ = std::fs::remove_dir(path);
        }
        stats
    } else if file_matches_cutoff(&meta, cutoff_ft) {
        let sz = meta.len();
        if std::fs::remove_file(path).is_ok() {
            PurgeStats {
                freed_bytes: sz,
                removed_files: 1,
                ..Default::default()
            }
        } else {
            PurgeStats {
                skipped_locked_files: 1,
                skipped_locked_bytes: sz,
                ..Default::default()
            }
        }
    } else {
        PurgeStats::default()
    }
}

#[tauri::command]
pub async fn browser_cache_purge(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::commands::AppState>,
    paths: Vec<String>,
    retention_days: Option<u32>,
    remove_origin_dirs: Option<bool>,
    protected_paths: Option<Vec<String>>,
) -> Result<BrowserCachePurgeResult, String> {
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    let empty_excl = HashSet::new();
    let unique_paths: Vec<String> = paths
        .into_iter()
        .collect::<HashSet<String>>()
        .into_iter()
        .collect();
    let paths_for_task = unique_paths.clone();

    let res = tauri::async_runtime::spawn_blocking(move || {
        let cutoff_ft = retention_cutoff_filetime(retention_days.unwrap_or(0));
        let remove_root = remove_origin_dirs.unwrap_or(false);

        let total_stats: PurgeStats = paths_for_task
            .into_par_iter()
            .map(|p_str| {
                purge_single_target_path(
                    Path::new(&p_str),
                    cutoff_ft,
                    remove_root,
                    &empty_excl,
                    &prot_lower,
                )
            })
            .reduce(PurgeStats::default, |mut acc, s| {
                acc.merge(s);
                acc
            });

        let running_chrome =
            count_running_processes("chrome.exe", Some("\\google\\chrome\\application\\"));
        let running_chrome_beta =
            count_running_processes("chrome.exe", Some("\\google\\chrome beta\\application\\"));
        let running_edge =
            count_running_processes("msedge.exe", Some("\\microsoft\\edge\\application\\"));
        let running_brave = count_running_processes(
            "brave.exe",
            Some("\\bravesoftware\\brave-browser\\application\\"),
        );
        let running_process_count =
            running_chrome + running_chrome_beta + running_edge + running_brave;

        let message = if total_stats.skipped_locked_files > 0 {
            format!(
                "Cleaned {} files; skipped {} locked files (close the browser to release locked handles).",
                total_stats.removed_files, total_stats.skipped_locked_files
            )
        } else {
            format!(
                "Successfully cleaned {} browser cache files.",
                total_stats.removed_files
            )
        };

        Ok::<BrowserCachePurgeResult, String>(BrowserCachePurgeResult {
            freed_bytes: total_stats.freed_bytes,
            removed_files: total_stats.removed_files,
            skipped_locked_files: total_stats.skipped_locked_files,
            skipped_locked_bytes: total_stats.skipped_locked_bytes,
            running_process_count,
            message,
        })
    })
    .await
    .map_err(|e| format!("Browser cache purge failed: {}", e))??;

    if res.removed_files > 0 {
        crate::tree_sync::sync_touched_paths_and_emit(&app, &state, &unique_paths);
    }

    Ok(res)
}

#[tauri::command]
pub async fn browser_cache_compress(
    paths: Vec<String>,
    protected_paths: Option<Vec<String>>,
) -> Result<(usize, u64, String), String> {
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;

            let mut processed = 0usize;
            let mut original_bytes = 0u64;

            for p_str in paths {
                if crate::deep_clean::path_matches_protected(&p_str, &prot_lower) {
                    continue;
                }
                let p = Path::new(&p_str);
                let Ok(meta) = std::fs::symlink_metadata(p) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !is_allowed_chromium_cleanup_path(p, true) {
                    continue;
                }
                if meta.is_dir() && dir_contains_protected(p, 24, &prot_lower) {
                    continue;
                }

                let m = if meta.is_dir() {
                    scan_dir_with_retention_filtered(p, None, false, &prot_lower)
                } else {
                    scan_file_with_retention(p, None, &prot_lower)
                };

                let mut cmd = std::process::Command::new("compact.exe");
                cmd.creation_flags(CREATE_NO_WINDOW);
                if meta.is_dir() {
                    cmd.current_dir(p).args(["/C", "/S", "/I", "/EXE:LZX", "*"]);
                } else {
                    cmd.args(["/C", "/EXE:LZX", &p_str]);
                }

                if let Ok(st) = cmd.status() {
                    if st.success() {
                        processed += 1;
                        original_bytes += m.total_bytes;
                    }
                }
            }

            let est_saved = (original_bytes * 40) / 100;
            let msg = format!(
                "Applied NTFS LZX compression to {} browser folder(s), saving roughly {}.",
                processed,
                if est_saved >= 1024 * 1024 {
                    format!("{:.1} MB", est_saved as f64 / (1024.0 * 1024.0))
                } else {
                    format!("{:.1} KB", est_saved as f64 / 1024.0)
                }
            );
            Ok((processed, est_saved, msg))
        }
        #[cfg(not(windows))]
        {
            let _ = paths;
            Ok((0, 0, "NTFS compression is only supported on Windows.".to_string()))
        }
    })
    .await
    .map_err(|e| format!("Browser cache compress failed: {}", e))?
}

#[tauri::command]
pub async fn close_browser_gracefully(browser_id: String) -> Result<BrowserProcessActionResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows;

            let Some(def) = CHROMIUM_BROWSERS.iter().find(|b| b.id == browser_id).copied() else {
                return Err(format!("Unsupported browser identifier: {}", browser_id));
            };
            let exe_name = def.exe_name;
            let marker = Some(def.exe_path_marker);

            let pids: HashSet<u32> = find_process_pids(exe_name, marker).into_iter().collect();
            if pids.is_empty() {
                return Ok(BrowserProcessActionResult {
                    closed: true,
                    remaining_processes: 0,
                    message: format!("{} is not running.", def.name),
                });
            }

            // Send graceful WM_CLOSE directly via Win32 EnumWindows + PostMessageW
            unsafe {
                EnumWindows(
                    Some(enum_windows_close_proc),
                    &pids as *const HashSet<u32> as windows_sys::Win32::Foundation::LPARAM,
                );
            }

            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let remaining = count_running_processes(exe_name, marker);
                if remaining == 0 {
                    return Ok(BrowserProcessActionResult {
                        closed: true,
                        remaining_processes: 0,
                        message: format!("Closed {} cleanly. Locked cache handles are released.", def.name),
                    });
                }
            }

            let remaining = count_running_processes(exe_name, marker);
            Ok(BrowserProcessActionResult {
                closed: remaining == 0,
                remaining_processes: remaining,
                message: format!(
                    "{} still has {} background process(es) active (check open prompts or system tray).",
                    def.name, remaining
                ),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = browser_id;
            Ok(BrowserProcessActionResult {
                closed: false,
                remaining_processes: 0,
                message: "Unsupported platform.".to_string(),
            })
        }
    })
    .await
    .map_err(|e| format!("Close browser failed: {}", e))?
}

// ==========================================================================
// Quick Clean Integration Helpers (Multi-Profile, Full-Depth Tier 1 Caches)
// ==========================================================================

fn collect_quick_clean_tier1_entries() -> Vec<(String, PathBuf)> {
    let mut entries = Vec::new();
    for &def in CHROMIUM_BROWSERS {
        let user_data = resolve_user_data_dir(&def);
        if !user_data.exists() {
            continue;
        }
        let info_cache = parse_local_state_profiles(&user_data);

        for prof_dir in list_profile_dirs(&user_data) {
            let prof_path = user_data.join(&prof_dir);
            let prof_label = info_cache
                .get(&prof_dir)
                .map(|m| m.display_name.clone())
                .unwrap_or_else(|| prof_dir.clone());

            let safe_dirs = [
                ("HTTP Cache", prof_path.join("Cache")),
                ("Media Cache", prof_path.join("Media Cache")),
                ("Code Cache", prof_path.join("Code Cache")),
                ("Service Worker CacheStorage", prof_path.join("Service Worker").join("CacheStorage")),
                ("Service Worker ScriptCache", prof_path.join("Service Worker").join("ScriptCache")),
                ("GPU Cache", prof_path.join("GPUCache")),
                ("Dawn WebGPU Cache", prof_path.join("DawnWebGPUCache")),
                ("Dawn Graphite Cache", prof_path.join("DawnGraphiteCache")),
                ("Shader Cache", prof_path.join("GrShaderCache")),
                ("Shared Dictionary", prof_path.join("Shared Dictionary")),
            ];

            for (label, p) in safe_dirs {
                if p.exists() {
                    entries.push((format!("{} [{}] — {}", def.name, prof_label, label), p));
                }
            }
        }

        let global_safe = [
            ("Global GPU Cache", user_data.join("GPUPersistentCache")),
            ("Global Shader Cache", user_data.join("ShaderCache")),
            ("Browser Metrics", user_data.join("BrowserMetrics")),
            ("Extension CRX Cache", user_data.join("extensions_crx_cache")),
        ];
        for (label, p) in global_safe {
            if p.exists() {
                entries.push((format!("{} — {}", def.name, label), p));
            }
        }
    }
    entries
}

pub fn scan_quick_clean_browser_caches(protected_lower: &[String]) -> (u64, usize, String) {
    let entries: Vec<(String, PathBuf)> = collect_quick_clean_tier1_entries()
        .into_iter()
        .filter(|(_, p)| {
            !crate::deep_clean::path_matches_protected(&p.to_string_lossy(), protected_lower)
        })
        .collect();
    let totals: (u64, usize) = entries
        .par_iter()
        .map(|(_, p)| {
            let scoped =
                crate::deep_clean::scope_protected_rules(protected_lower, &p.to_string_lossy());
            let m = if p.is_dir() {
                scan_dir_with_retention_filtered(p, None, false, &scoped)
            } else {
                scan_file_with_retention(p, None, &scoped)
            };
            (m.total_bytes, m.total_files)
        })
        .reduce(|| (0u64, 0usize), |a, b| (a.0 + b.0, a.1 + b.1));

    let display_path = entries
        .first()
        .map(|(_, p)| p.to_string_lossy().to_string())
        .unwrap_or_default();

    (totals.0, totals.1, display_path)
}

pub fn purge_quick_clean_browser_caches(
    excluded_lower: &HashSet<String>,
    protected_lower: &[String],
) -> (u64, usize, Vec<String>) {
    let entries: Vec<(String, PathBuf)> = collect_quick_clean_tier1_entries()
        .into_iter()
        .filter(|(_, p)| {
            let p_str = p.to_string_lossy().to_string();
            !is_excluded_exact_or_ancestor(&p_str, excluded_lower)
                && !crate::deep_clean::path_matches_protected(&p_str, protected_lower)
        })
        .collect();
    let results: Vec<(u64, usize, Option<String>)> = entries
        .into_par_iter()
        .map(|(_, p)| {
            let s = purge_single_target_path(&p, None, false, excluded_lower, protected_lower);
            let touched = if s.removed_files > 0 {
                Some(p.to_string_lossy().to_string())
            } else {
                None
            };
            (s.freed_bytes, s.removed_files, touched)
        })
        .collect();

    let mut total_freed = 0u64;
    let mut total_removed = 0usize;
    let mut touched_paths = Vec::new();
    for (f, r, tp) in results {
        total_freed += f;
        total_removed += r;
        if let Some(p) = tp {
            touched_paths.push(p);
        }
    }
    (total_freed, total_removed, touched_paths)
}

#[tauri::command]
pub fn list_quick_clean_browser_cache_children(
    protected_paths: Option<Vec<String>>,
) -> Result<Vec<CategoryChildItem>, String> {
    let prot_lower = crate::deep_clean::normalize_protected_rules(protected_paths);
    let entries: Vec<(String, PathBuf)> = collect_quick_clean_tier1_entries()
        .into_iter()
        .filter(|(_, p)| {
            !crate::deep_clean::path_matches_protected(&p.to_string_lossy(), &prot_lower)
        })
        .collect();
    let mut items: Vec<CategoryChildItem> = entries
        .into_par_iter()
        .filter_map(|(name, p)| {
            let scoped =
                crate::deep_clean::scope_protected_rules(&prot_lower, &p.to_string_lossy());
            let m = if p.is_dir() {
                scan_dir_with_retention_filtered(&p, None, false, &scoped)
            } else {
                scan_file_with_retention(&p, None, &scoped)
            };
            if m.total_bytes == 0 {
                return None;
            }
            Some(CategoryChildItem {
                name,
                path: p.to_string_lossy().to_string(),
                is_dir: p.is_dir(),
                size_bytes: m.total_bytes,
                file_count: m.total_files,
            })
        })
        .collect();

    items.sort_by_key(|a| std::cmp::Reverse(a.size_bytes));
    if items.len() > 60 {
        items.truncate(60);
    }
    Ok(items)
}

pub fn is_protected_browser_cache_root(path: &Path) -> bool {
    let norm = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    // Only match actual Chromium browser User Data folders, not arbitrary folders named "Cache"
    let is_chromium_user_data = norm.contains("\\user data\\")
        && (norm.contains("\\google\\chrome")
            || norm.contains("\\microsoft\\edge")
            || norm.contains("\\bravesoftware\\brave-browser"));
    if !is_chromium_user_data {
        return false;
    }
    let cache_roots = [
        "\\cache",
        "\\media cache",
        "\\code cache",
        "\\service worker\\cachestorage",
        "\\service worker\\scriptcache",
        "\\gpucache",
        "\\dawnwebgpucache",
        "\\dawngraphitecache",
        "\\grshadercache",
        "\\graphitedawncache",
        "\\shadercache",
        "\\gpupersistentcache",
        "\\shared dictionary",
        "\\browsermetrics",
        "\\extensions_crx_cache",
        "\\component_crx_cache",
    ];
    cache_roots.iter().any(|r| norm.ends_with(r))
}
