use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::window::{Color, Effect, EffectsBuilder};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

use crate::config::HIDE_ANIMATION_MS;
use crate::platform::{
    capture_previous_focus, configure_overlay_occlusion_bypass, restore_previous_focus,
};
use crate::settings_store::SettingsHandle;

/// Acrylic tint alpha at rest; low enough to dim gently without hiding the desktop.
const BACKDROP_ACRYLIC_ALPHA: u8 = 32;
const BACKDROP_FRAME_MS: u64 = 16;

pub struct OverlayState {
    pub overlay_visible: bool,
    pub notification_mode: bool,
    pub awaiting_response: bool,
    pub renderer_ready: bool,
    pub pending_show: bool,
    pub last_server_notification_text: String,
    pub hotkey_capture_active: bool,
    pub hotkey_capture_target: String,
    pub hotkey_suppress_until: i64,
    /// Plain Escape dismisses the top-right alert while this is set.
    pub escape_dismiss_armed: bool,
    /// Bumped on each show/hide request so stale delayed hides can abort.
    pub visibility_generation: u64,
    /// Current native acrylic backdrop tint alpha.
    pub backdrop_alpha: u8,
    /// Bumped on each backdrop animation so stale frames can abort.
    pub backdrop_generation: u64,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            overlay_visible: false,
            notification_mode: false,
            awaiting_response: false,
            renderer_ready: false,
            pending_show: false,
            last_server_notification_text: String::new(),
            hotkey_capture_active: false,
            hotkey_capture_target: "hotkey".to_string(),
            hotkey_suppress_until: 0,
            escape_dismiss_armed: false,
            visibility_generation: 0,
            backdrop_alpha: 0,
            backdrop_generation: 0,
        }
    }
}

pub struct OverlayHandle {
    inner: Arc<Mutex<OverlayState>>,
}

impl OverlayHandle {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(OverlayState::default())),
        }
    }

    pub fn lock(&self) -> parking_lot::MutexGuard<'_, OverlayState> {
        self.inner.lock()
    }
}

pub fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

fn apply_backdrop_alpha(window: &WebviewWindow, alpha: u8) {
    if alpha == 0 {
        let clear: Option<tauri::utils::config::WindowEffectsConfig> = None;
        let _ = window.set_effects(clear);
    } else {
        let _ = window.set_effects(
            EffectsBuilder::new()
                .effect(Effect::Acrylic)
                .color(Color(0, 0, 0, alpha))
                .build(),
        );
    }
}

fn backdrop_animation_ms(app: &AppHandle) -> u64 {
    if app.state::<SettingsHandle>().get().animationsEnabled {
        HIDE_ANIMATION_MS
    } else {
        0
    }
}

/// Eases the native acrylic backdrop alpha toward `target` so the blur fades
/// in and out with the overlay instead of snapping on and off.
fn animate_backdrop_alpha(app: &AppHandle, target: u8, duration_ms: u64) {
    let Some(window) = main_window(app) else {
        return;
    };
    let (start_alpha, generation) = {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        state.backdrop_generation = state.backdrop_generation.wrapping_add(1);
        (state.backdrop_alpha, state.backdrop_generation)
    };

    if duration_ms == 0 || start_alpha == target {
        {
            let handle = app.state::<OverlayHandle>();
            let mut state = handle.lock();
            if state.backdrop_generation == generation {
                state.backdrop_alpha = target;
            }
        }
        apply_backdrop_alpha(&window, target);
        return;
    }

    let app_handle = app.clone();
    std::thread::spawn(move || {
        let start = Instant::now();
        let duration = Duration::from_millis(duration_ms.max(1));
        loop {
            let t = (start.elapsed().as_secs_f64() / duration.as_secs_f64()).min(1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            let alpha = (start_alpha as f64 + (target as f64 - start_alpha as f64) * eased)
                .round()
                .clamp(0.0, 255.0) as u8;
            let stale = {
                let handle = app_handle.state::<OverlayHandle>();
                let mut state = handle.lock();
                if state.backdrop_generation != generation {
                    true
                } else {
                    state.backdrop_alpha = alpha;
                    false
                }
            };
            if stale {
                return;
            }
            if let Some(window) = main_window(&app_handle) {
                apply_backdrop_alpha(&window, alpha);
            }
            if t >= 1.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(BACKDROP_FRAME_MS));
        }
    });
}

pub fn apply_overlay_bounds(window: &WebviewWindow) -> Result<(), String> {
    let monitor = window
        .cursor_position()
        .ok()
        .and_then(|cursor| {
            window
                .monitor_from_point(cursor.x, cursor.y)
                .ok()
                .flatten()
        })
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten())
        .ok_or_else(|| "No monitor found".to_string())?;
    let size = monitor.size();
    let position = monitor.position();
    window
        .set_size(PhysicalSize::new(size.width, size.height))
        .map_err(|e| e.to_string())?;
    window
        .set_position(PhysicalPosition::new(position.x, position.y))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn enter_notification_standby(app: &AppHandle) -> Result<bool, String> {
    let Some(window) = main_window(app) else {
        return Ok(false);
    };
    {
        let handle = app.state::<OverlayHandle>();
        handle.lock().notification_mode = true;
    }
    apply_overlay_bounds(&window)?;
    let _ = configure_overlay_occlusion_bypass(&window);
    let _ = window.set_always_on_top(true);
    window.show().map_err(|e| e.to_string())?;
    window
        .set_ignore_cursor_events(true)
        .map_err(|e| e.to_string())?;
    Ok(true)
}

pub fn send_show_to_renderer(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.emit("overlay:show", ());
    }
}

pub fn send_hide_intent_to_renderer(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.emit("overlay:hide-intent", ());
    }
}

pub fn overlay_interactive(app: &AppHandle) -> bool {
    let handle = app.state::<OverlayHandle>();
    let state = handle.lock();
    state.overlay_visible && !state.notification_mode
}

pub fn show_overlay(app: &AppHandle) {
    let Some(window) = main_window(app) else {
        return;
    };

    capture_previous_focus();

    {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        state.overlay_visible = true;
        state.notification_mode = false;
        state.visibility_generation = state.visibility_generation.wrapping_add(1);
        if !state.renderer_ready {
            state.pending_show = true;
        }
    }

    let _ = apply_overlay_bounds(&window);
    let _ = configure_overlay_occlusion_bypass(&window);
    let _ = window.set_always_on_top(true);
    let _ = window.show();
    let _ = window.set_focus();
    let _ = window.set_ignore_cursor_events(false);

    animate_backdrop_alpha(app, BACKDROP_ACRYLIC_ALPHA, backdrop_animation_ms(app));
    send_show_to_renderer(app);
}

fn hide_overlay_now_inner(app: &AppHandle, force: bool, expected_generation: Option<u64>) {
    let Some(window) = main_window(app) else {
        return;
    };

    let awaiting = {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        if let Some(generation) = expected_generation {
            if state.visibility_generation != generation || state.overlay_visible {
                return;
            }
        }
        state.overlay_visible = false;
        state.pending_show = false;
        state.backdrop_generation = state.backdrop_generation.wrapping_add(1);
        state.backdrop_alpha = 0;
        if state.awaiting_response && !force {
            true
        } else {
            state.notification_mode = false;
            false
        }
    };
    apply_backdrop_alpha(&window, 0);

    if awaiting {
        let _ = enter_notification_standby(app);
        restore_previous_focus();
        return;
    }

    let _ = window.hide();
    restore_previous_focus();
}

pub fn hide_overlay_now(app: &AppHandle, force: bool) {
    hide_overlay_now_inner(app, force, None);
}

/// Marks the overlay as closing as soon as the renderer starts its hide
/// animation, so a hotkey press during that window re-opens instead of
/// asking an already-hiding overlay to hide again.
pub fn begin_hide_overlay(app: &AppHandle) {
    let was_visible = {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        let was_visible = state.overlay_visible;
        state.overlay_visible = false;
        state.pending_show = false;
        was_visible
    };
    if was_visible {
        animate_backdrop_alpha(app, 0, backdrop_animation_ms(app));
    }
}

pub fn hide_overlay(app: &AppHandle) {
    let generation = {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        state.overlay_visible = false;
        state.pending_show = false;
        state.visibility_generation = state.visibility_generation.wrapping_add(1);
        state.visibility_generation
    };
    let animation_ms = backdrop_animation_ms(app);
    animate_backdrop_alpha(app, 0, animation_ms);
    let _ = send_hide_intent_to_renderer(app);
    let delay_ms = if animation_ms > 0 {
        HIDE_ANIMATION_MS + 40
    } else {
        0
    };
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        hide_overlay_now_inner(&app_handle, false, Some(generation));
    });
}

pub fn toggle_overlay(app: &AppHandle) {
    let visible = {
        let handle = app.state::<OverlayHandle>();
        let visible = handle.lock().overlay_visible;
        visible
    };
    if visible {
        hide_overlay(app);
    } else {
        show_overlay(app);
    }
}

pub fn copy_last_response(app: &AppHandle) -> Result<(), String> {
    let text = {
        let handle = app.state::<OverlayHandle>();
        let text = handle.lock().last_server_notification_text.clone();
        text
    };
    if text.is_empty() {
        return Err("No response to copy.".to_string());
    }
    crate::clipboard::write_text(app, &text)
}

pub fn type_last_response(app: &AppHandle) -> Result<(), String> {
    let text = {
        let handle = app.state::<OverlayHandle>();
        let text = handle.lock().last_server_notification_text.clone();
        text
    };
    if text.is_empty() {
        return Err("No response to type.".to_string());
    }
    crate::platform::type_text(&text)
}

pub fn handle_overlay_message(app: &AppHandle, text: &str) {
    {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        state.last_server_notification_text = text.to_string();
        state.awaiting_response = false;
    }
    let visible = {
        let handle = app.state::<OverlayHandle>();
        let visible = handle.lock().overlay_visible;
        visible
    };
    if !visible {
        let _ = enter_notification_standby(app);
    }
}

pub fn set_awaiting_response(app: &AppHandle, awaiting: bool) {
    let handle = app.state::<OverlayHandle>();
    handle.lock().awaiting_response = awaiting;
}

pub fn notify_ready(app: &AppHandle) {
    let should_show = {
        let handle = app.state::<OverlayHandle>();
        let mut state = handle.lock();
        state.renderer_ready = true;
        let pending = state.pending_show;
        state.pending_show = false;
        pending || state.overlay_visible
    };
    if should_show {
        send_show_to_renderer(app);
    }
}

pub fn should_suppress_hotkey(app: &AppHandle) -> bool {
    let handle = app.state::<OverlayHandle>();
    let state = handle.lock();
    let now = now_ms();
    now < state.hotkey_suppress_until
}

pub fn set_hotkey_suppress(app: &AppHandle, ms: i64) {
    let handle = app.state::<OverlayHandle>();
    handle.lock().hotkey_suppress_until = now_ms() + ms;
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
