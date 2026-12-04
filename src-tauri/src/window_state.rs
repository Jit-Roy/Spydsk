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

pub fn restore_main_window_state(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let manager = app.state::<WindowStateManager>();
    manager.is_restoring.store(true, Ordering::SeqCst);

    if let Some(saved) = load_state_from_disk(app) {
        let valid_size = saved.width >= 300 && saved.height >= 200;
        let visible = valid_size
            && is_rect_visible_on_monitors(&window, saved.x, saved.y, saved.width, saved.height);

        if valid_size {
            let _ = window.set_size(Size::Physical(PhysicalSize::new(saved.width, saved.height)));
        }
        if visible {
            let _ = window.set_position(Position::Physical(PhysicalPosition::new(saved.x, saved.y)));
        } else {
            let _ = window.center();
        }

        if let Ok(mut st) = manager.state.lock() {
            *st = saved.clone();
        }

        if saved.maximized {
            let _ = window.maximize();
        }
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

    let _ = window.show();
    let _ = window.set_focus();
    manager.is_restoring.store(false, Ordering::SeqCst);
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

    let is_minimized = window.is_minimized().unwrap_or(false);
    let is_maximized = window.is_maximized().unwrap_or(false);

    let (snapshot, state_changed) = {
        let Ok(mut st) = manager.state.lock() else {
            return;
        };
        let prev_maximized = st.maximized;

        if !is_minimized {
            st.maximized = is_maximized;
            if !is_maximized {
                if let Ok(pos) = window.outer_position() {
                    if pos.x > -10_000 && pos.y > -10_000 {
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
        WindowEvent::Focused(false) | WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => {
            capture_and_persist_window(window, true);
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
