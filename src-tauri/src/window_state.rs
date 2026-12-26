use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, Position, Size, WebviewWindow, Window,
    WindowEvent,
};

const STATE_FILE_NAME: &str = "window_state.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedWindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    pub draggable: bool,
}

impl Default for PersistedWindowState {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 1280,
            height: 840,
            maximized: false,
            draggable: true,
        }
    }
}

pub struct WindowStateManager {
    pub state: Arc<Mutex<PersistedWindowState>>,
    pub last_disk_save: Arc<Mutex<Instant>>,
    pub is_restoring: Arc<AtomicBool>,
    pub has_shown: Arc<AtomicBool>,
}

impl WindowStateManager {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(PersistedWindowState::default())),
            last_disk_save: Arc::new(Mutex::new(
                Instant::now()
                    .checked_sub(Duration::from_secs(10))
                    .unwrap_or_else(Instant::now),
            )),
            is_restoring: Arc::new(AtomicBool::new(false)),
            has_shown: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Default for WindowStateManager {
    fn default() -> Self {
        Self::new()
    }
}

fn state_file_path(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_local_data_dir().ok()?;
    if !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
    }
    Some(dir.join(STATE_FILE_NAME))
}

fn load_state_from_disk(app: &AppHandle) -> Option<PersistedWindowState> {
    let path = state_file_path(app)?;
    let raw = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str::<PersistedWindowState>(&raw).ok()
}

pub fn save_state_to_disk(app: &AppHandle, state: &PersistedWindowState) {
    let Some(path) = state_file_path(app) else {
        return;
    };
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let _ = std::fs::write(&path, json);
    }
}

fn is_rect_visible_on_monitors(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> bool {
    let Ok(monitors) = window.available_monitors() else {
        return true;
    };
    if monitors.is_empty() {
        return true;
    }

    let w = width as i64;
    let h = height as i64;
    let rx1 = x as i64;
    let ry1 = y as i64;
    let rx2 = rx1 + w;
    let ry2 = ry1 + h;

    monitors.iter().any(|m| {
        let mp = m.position();
        let ms = m.size();
        let mx1 = mp.x as i64;
        let my1 = mp.y as i64;
        let mx2 = mx1 + ms.width as i64;
        let my2 = my1 + ms.height as i64;

        let overlap_w = (rx2.min(mx2) - rx1.max(mx1)).max(0);
        let overlap_h = (ry2.min(my2) - ry1.max(my1)).max(0);
        overlap_w >= 120 && overlap_h >= 80
    })
}

#[cfg(windows)]
fn query_hwnd_zoom_state(raw: *mut core::ffi::c_void) -> Option<(bool, bool)> {
    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: *mut core::ffi::c_void) -> i32;
        fn IsIconic(hwnd: *mut core::ffi::c_void) -> i32;
        fn IsZoomed(hwnd: *mut core::ffi::c_void) -> i32;
    }

    if raw.is_null() {
        return None;
    }
    // SAFETY: `IsWindow` validates that `raw` refers to a live Win32 window handle
    // before reading minimized/maximized window flags.
    unsafe {
        if IsWindow(raw) == 0 {
            return None;
        }
        Some((IsIconic(raw) != 0, IsZoomed(raw) != 0))
    }
}

pub fn query_window_zoom_state(window: &Window) -> Option<(bool, bool)> {
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().ok()?;
        return query_hwnd_zoom_state(hwnd.0);
    }
    #[cfg(not(windows))]
    {
        let is_minimized = window.is_minimized().ok()?;
        let is_maximized = window.is_maximized().ok()?;
        Some((is_minimized, is_maximized))
    }
}

pub fn is_window_maximized(window: &Window) -> Option<bool> {
    query_window_zoom_state(window).map(|(_, is_maximized)| is_maximized)
}

pub fn reveal_main_window_now(app: &AppHandle) {
    let manager = app.state::<WindowStateManager>();
    if manager.has_shown.swap(true, Ordering::SeqCst) {
        return;
    }

    let Some(window) = app.get_webview_window("main") else {
        manager.is_restoring.store(false, Ordering::SeqCst);
        return;
    };

    let target_maximized = manager.state.lock().map(|st| st.maximized).unwrap_or(false);
    // Re-assert maximize while still hidden so `show()` presents directly maximized without
    // flashing the unmaximized normal bounds on screen first.
    if target_maximized {
        let _ = window.maximize();
    }

    let _ = window.show();
    if target_maximized {
        #[cfg(windows)]
        let already_maximized = window
            .hwnd()
            .ok()
            .and_then(|h| query_hwnd_zoom_state(h.0))
            .map(|(_, max)| max)
            .unwrap_or_else(|| window.is_maximized().unwrap_or(false));
        #[cfg(not(windows))]
        let already_maximized = window.is_maximized().unwrap_or(false);

        if !already_maximized {
            let _ = window.maximize();
        }
    }
    let _ = window.set_focus();

    let app_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        let handle_for_main = app_handle.clone();
        let _ = app_handle.run_on_main_thread(move || {
            let manager = handle_for_main.state::<WindowStateManager>();
            manager.is_restoring.store(false, Ordering::SeqCst);
        });
    });
}

#[tauri::command]
pub fn reveal_main_window(app: AppHandle) {
    let handle_for_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        reveal_main_window_now(&handle_for_main);
    });
}

pub fn restore_main_window_state(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let manager = app.state::<WindowStateManager>();
    manager.is_restoring.store(true, Ordering::SeqCst);
    manager.has_shown.store(false, Ordering::SeqCst);

    let mut should_maximize = false;

    if let Some(saved) = load_state_from_disk(app) {
        let valid_size = saved.width >= 300 && saved.height >= 200;
        let visible = valid_size
            && is_rect_visible_on_monitors(&window, saved.x, saved.y, saved.width, saved.height);

        if visible {
            let _ = window.set_position(Position::Physical(PhysicalPosition::new(saved.x, saved.y)));
        } else {
            let _ = window.center();
        }
        // Size after positioning so moving a hidden window to a secondary monitor with different DPI
        // does not cause Windows WM_DPICHANGED to rescale the restored physical dimensions.
        if valid_size {
            let _ = window.set_size(Size::Physical(PhysicalSize::new(saved.width, saved.height)));
        }

        if let Ok(mut st) = manager.state.lock() {
            *st = saved.clone();
        }

        should_maximize = saved.maximized;
    } else {
        let _ = window.center();
        if let (Ok(pos), Ok(size)) = (window.outer_position(), window.inner_size()) {
            let initial = PersistedWindowState {
                x: pos.x,
                y: pos.y,
                width: size.width.max(300),
                height: size.height.max(200),
                maximized: false,
                draggable: true,
            };
            if let Ok(mut st) = manager.state.lock() {
                *st = initial.clone();
            }
            save_state_to_disk(app, &initial);
        }
    }

    // Apply `maximize()` while hidden so `tao` stores `WindowFlags::MAXIMIZED` and WebView
    // computes full maximized viewport bounds before `reveal_main_window` makes it visible.
    if should_maximize {
        let _ = window.maximize();
    }

    // Safety fallback so the window still reveals cleanly even if the frontend fails to invoke
    // `reveal_main_window` promptly.
    let app_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(650));
        let handle_for_main = app_handle.clone();
        let _ = app_handle.run_on_main_thread(move || {
            reveal_main_window_now(&handle_for_main);
        });
    });
}

pub fn capture_and_persist_window(window: &Window, force_save: bool) {
    if window.label() != "main" {
        return;
    }

    let app = window.app_handle();
    let manager = app.state::<WindowStateManager>();

    if !force_save && manager.is_restoring.load(Ordering::SeqCst) {
        return;
    }

    let Some((is_minimized, is_maximized)) = query_window_zoom_state(window) else {
        return;
    };

    let (snapshot, state_changed) = {
        let Ok(mut st) = manager.state.lock() else {
            return;
        };
        let prev_maximized = st.maximized;

        if !is_minimized {
            st.maximized = is_maximized;
            if !is_maximized {
                if let Ok(pos) = window.outer_position() {
                    if pos.x > -30_000 && pos.y > -30_000 {
                        st.x = pos.x;
                        st.y = pos.y;
                    }
                }
                if let Ok(size) = window.inner_size() {
                    if size.width >= 300 && size.height >= 200 {
                        st.width = size.width;
                        st.height = size.height;
                    }
                }
            }
        }
        (st.clone(), prev_maximized != st.maximized)
    };

    let should_write = if force_save || state_changed {
        true
    } else if let Ok(mut last) = manager.last_disk_save.lock() {
        if last.elapsed() >= Duration::from_millis(300) {
            *last = Instant::now();
            true
        } else {
            false
        }
    } else {
        true
    };

    if should_write {
        if force_save || state_changed {
            if let Ok(mut last) = manager.last_disk_save.lock() {
                *last = Instant::now();
            }
        }
        save_state_to_disk(app, &snapshot);
    }
}

pub fn handle_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }

    match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
            capture_and_persist_window(window, false);
        }
        WindowEvent::Focused(true) => {
            let app = window.app_handle().clone();
            std::thread::spawn(move || {
                crate::tree_sync::reconcile_all_scanned_drives(&app);
            });
        }
        WindowEvent::Focused(false) | WindowEvent::CloseRequested { .. } => {
            capture_and_persist_window(window, true);
        }
        WindowEvent::Destroyed => {
            let app = window.app_handle();
            let app_state = app.state::<crate::commands::AppState>();
            crate::tree_sync::stop_all_drive_watchers(&app_state.sync_tracker);
        }
        _ => {}
    }
}

#[tauri::command]
pub fn get_window_state_info(app: AppHandle) -> PersistedWindowState {
    let manager = app.state::<WindowStateManager>();
    let snapshot = if let Ok(st) = manager.state.lock() {
        st.clone()
    } else {
        PersistedWindowState::default()
    };
    snapshot
}

#[tauri::command]
pub fn set_window_draggable(app: AppHandle, draggable: bool) -> PersistedWindowState {
    let manager = app.state::<WindowStateManager>();
    let snapshot = if let Ok(mut st) = manager.state.lock() {
        st.draggable = draggable;
        st.clone()
    } else {
        PersistedWindowState {
            draggable,
            ..Default::default()
        }
    };
    save_state_to_disk(&app, &snapshot);
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_window_state_preserves_maximized_roundtrip() {
        let state = PersistedWindowState {
            x: 152,
            y: 222,
            width: 1600,
            height: 887,
            maximized: true,
            draggable: true,
        };
        let json = serde_json::to_string(&state).expect("serialize PersistedWindowState");
        let parsed: PersistedWindowState =
            serde_json::from_str(&json).expect("deserialize PersistedWindowState");
        assert!(parsed.maximized);
        assert_eq!(parsed.x, 152);
        assert_eq!(parsed.y, 222);
        assert_eq!(parsed.width, 1600);
        assert_eq!(parsed.height, 887);
        assert!(parsed.draggable);
    }

    #[cfg(windows)]
    #[test]
    fn invalid_hwnd_zoom_query_returns_none_instead_of_false() {
        assert_eq!(query_hwnd_zoom_state(core::ptr::null_mut()), None);
        assert_eq!(query_hwnd_zoom_state((-1isize) as *mut core::ffi::c_void), None);
    }
}
