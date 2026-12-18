use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MonitorFromPoint, ScreenToClient, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, PAINTSTRUCT,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT,
    VK_UP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::PCWSTR;

use crate::clipboard;
use crate::config::{ConnectionState, OverlayBroadcast, Settings};
use crate::events::{AppEvent, EventSink};
use crate::gfx::{self, Gfx};
use crate::hotkeys;
use crate::otp::{self, OtpAccount};
use crate::palette::{self, PaletteHandle, PaletteResult};
use crate::platform;
use crate::store::Store;
use crate::toast;
use crate::updater::{self, UpdateStatus, UpdaterHandle};
use crate::websocket::WsRuntime;

mod draw;

pub const WM_APP_EVENT: u32 = crate::events::WM_APP_EVENT;
pub const WM_APP_TRAY: u32 = 0x8002;
const TIMER_TICK: usize = 1;
const MIN_TIMEOUT: u32 = 5;
const MAX_TIMEOUT: u32 = 300;
const DOCK_MAX_WIDTH: f32 = 680.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, (self.w - dx * 2.0).max(0.0), (self.h - dy * 2.0).max(0.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldId {
    Query,
    WsUrl,
    DeviceName,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleField {
    OpenAtLogin,
    Animations,
    AutoUpdate,
    SendClipboard,
    ReceiveClipboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyField {
    Show,
    CopyLast,
    TypeLast,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HitAction {
    Noop,
    Dismiss,
    Suggestion(usize),
    ClosePanel(u64),
    FocusPanel(u64),
    FocusQuery,
    FocusField(FieldId),
    Toggle(ToggleField),
    Hotkey(HotkeyField),
    CycleSearchEngine,
    CheckUpdates,
    CopyOtp(usize),
    CopyText(String),
    Link(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Arrow,
    Hand,
    IBeam,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub rect: RectF,
    pub action: HitAction,
    pub cursor: CursorKind,
}

#[derive(Clone, Debug, Default)]
pub struct TextEdit {
    pub chars: Vec<char>,
    pub caret: usize,
    pub anchor: Option<usize>,
}

impl TextEdit {
    pub fn from_text(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let caret = chars.len();
        Self {
            chars,
            caret,
            anchor: None,
        }
    }
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }
    pub fn set_text(&mut self, text: &str) {
        self.chars = text.chars().collect();
        self.caret = self.chars.len();
        self.anchor = None;
    }
    pub fn clear(&mut self) {
        self.chars.clear();
        self.caret = 0;
        self.anchor = None;
    }
    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.caret {
            return None;
        }
        Some((anchor.min(self.caret), anchor.max(self.caret)))
    }
    fn delete_selection(&mut self) -> bool {
        if let Some((start, end)) = self.selection() {
            self.chars.drain(start..end);
            self.caret = start;
            self.anchor = None;
            true
        } else {
            false
        }
    }
    pub fn insert_str(&mut self, text: &str) {
        self.delete_selection();
        let inserted: Vec<char> = text.chars().filter(|c| *c != '\r').collect();
        let idx = self.caret.min(self.chars.len());
        let len = inserted.len();
        self.chars.splice(idx..idx, inserted);
        self.caret = idx + len;
        self.anchor = None;
    }
    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.caret > 0 {
            self.caret -= 1;
            self.chars.remove(self.caret);
        }
    }
    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.caret < self.chars.len() {
            self.chars.remove(self.caret);
        }
    }
    pub fn move_left(&mut self, shift: bool, word: bool) {
        let mut pos = self.selection().map(|(s, _)| s).unwrap_or(self.caret);
        if !shift {
            if let Some((s, _)) = self.selection() {
                self.caret = s;
                self.anchor = None;
                return;
            }
        }
        if word {
            while pos > 0 && self.chars[pos - 1].is_whitespace() {
                pos -= 1;
            }
            while pos > 0 && !self.chars[pos - 1].is_whitespace() {
                pos -= 1;
            }
        } else if pos > 0 {
            pos -= 1;
        }
        self.set_caret(pos, shift);
    }
    pub fn move_right(&mut self, shift: bool, word: bool) {
        let mut pos = self.selection().map(|(_, e)| e).unwrap_or(self.caret);
        if !shift {
            if let Some((_, e)) = self.selection() {
                self.caret = e;
                self.anchor = None;
                return;
            }
        }
        if word {
            while pos < self.chars.len() && self.chars[pos].is_whitespace() {
                pos += 1;
            }
            while pos < self.chars.len() && !self.chars[pos].is_whitespace() {
                pos += 1;
            }
        } else if pos < self.chars.len() {
            pos += 1;
        }
        self.set_caret(pos, shift);
    }
    pub fn move_home(&mut self, shift: bool) {
        self.set_caret(0, shift);
    }
    pub fn move_end(&mut self, shift: bool) {
        self.set_caret(self.chars.len(), shift);
    }
    pub fn set_caret(&mut self, pos: usize, shift: bool) {
        let pos = pos.min(self.chars.len());
        if shift {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
            }
        } else {
            self.anchor = None;
        }
        self.caret = pos;
    }
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.chars.len();
    }
    pub fn selected_text(&self) -> Option<String> {
        self.selection().map(|(s, e)| self.chars[s..e].iter().collect())
    }
    pub fn cut(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        self.delete_selection();
        Some(text)
    }
    pub fn copy(&self) -> Option<String> {
        self.selected_text()
    }
}

pub enum PanelKind {
    Response {
        text: String,
        conversation_id: Option<String>,
        scroll: Cell<f32>,
        max_scroll: Cell<f32>,
    },
    Settings {
        scroll: Cell<f32>,
        max_scroll: Cell<f32>,
    },
    Otp {
        accounts: Vec<OtpAccount>,
        loading: bool,
        message: String,
        scroll: Cell<f32>,
        max_scroll: Cell<f32>,
    },
}

pub struct Panel {
    pub id: u64,
    pub kind: PanelKind,
    pub title: String,
    pub preferred_width: f32,
    pub preferred_height: f32,
}

impl Panel {
    fn scroll(&self) -> f32 {
        match &self.kind {
            PanelKind::Response { scroll, .. } => scroll.get(),
            PanelKind::Settings { scroll, .. } => scroll.get(),
            PanelKind::Otp { scroll, .. } => scroll.get(),
        }
    }
    fn set_scroll(&self, value: f32) {
        let (scroll, max) = match &self.kind {
            PanelKind::Response {
                scroll, max_scroll, ..
            } => (scroll, max_scroll),
            PanelKind::Settings {
                scroll, max_scroll, ..
            } => (scroll, max_scroll),
            PanelKind::Otp {
                scroll, max_scroll, ..
            } => (scroll, max_scroll),
        };
        scroll.set(value.clamp(0.0, max.get().max(0.0)));
    }
    fn max_scroll(&self) -> f32 {
        match &self.kind {
            PanelKind::Response { max_scroll, .. } => max_scroll.get(),
            PanelKind::Settings { max_scroll, .. } => max_scroll.get(),
            PanelKind::Otp { max_scroll, .. } => max_scroll.get(),
        }
    }
}

pub struct App {
    pub hwnd: HWND,
    pub store: Store,
    pub ws: WsRuntime,
    pub events: EventSink,
    pub receiver: Receiver<AppEvent>,
    pub palette: PaletteHandle,
    pub updater: UpdaterHandle,
    pub gfx: Gfx,
    pub settings: Settings,
    pub connection: ConnectionState,
    pub update_status: UpdateStatus,
    pub visible: bool,
    pub monitor: (i32, i32, i32, i32),
    pub scale: f32,
    pub width: f32,
    pub height: f32,
    pub query: TextEdit,
    pub field_edit: Option<(FieldId, TextEdit)>,
    pub focus: FieldId,
    pub results: Vec<PaletteResult>,
    pub selected: usize,
    pub suggestions_suppressed: bool,
    pub confirm_id: Option<String>,
    pub panels: Vec<Panel>,
    pub focused_panel: Option<u64>,
    pub next_panel_id: u64,
    pub loading: bool,
    pub pending_conversation: Option<String>,
    pub pending_deadline: Option<Instant>,
    pub cancelled_conversations: Vec<String>,
    pub last_server_text: String,
    pub notice: String,
    pub notice_error: bool,
    pub notice_until: Option<Instant>,
    pub hotkey_capture: Option<HotkeyField>,
    pub hits: RefCell<Vec<Hit>>,
    pub hover_action: Option<HitAction>,
    pub hover_cursor: CursorKind,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub slider_rect: Cell<RectF>,
    pub slider_drag: bool,
    pub tray_added: bool,
    pub quit_requested: bool,
    pub pending_high_surrogate: Option<u16>,
    pub opened_at: Option<Instant>,
    pub started_at: Instant,
    pub last_otp_bucket: u64,
    pub last_auto_update: Option<Instant>,
    pub last_tick: Instant,
    pub save_notice_tick: Option<Instant>,
    pub otp_press: Option<(usize, f32, f32)>,
    pub otp_dragging: bool,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hwnd: HWND,
        store: Store,
        ws: WsRuntime,
        events: EventSink,
        receiver: Receiver<AppEvent>,
        palette: PaletteHandle,
        updater: UpdaterHandle,
        gfx: Gfx,
        width: u32,
        height: u32,
    ) -> Self {
        let settings = store.settings();
        let connection = ws.connection.lock().clone();
        let update_status = updater.get();
        Self {
            hwnd,
            store,
            ws,
            events,
            receiver,
            palette,
            updater,
            gfx,
            settings,
            connection,
            update_status,
            visible: false,
            monitor: (0, 0, width as i32, height as i32),
            scale: 1.0,
            width: width as f32,
            height: height as f32,
            query: TextEdit::default(),
            field_edit: None,
            focus: FieldId::Query,
            results: Vec::new(),
            selected: 0,
            suggestions_suppressed: false,
            confirm_id: None,
            panels: Vec::new(),
            focused_panel: None,
            next_panel_id: 1,
            loading: false,
            pending_conversation: None,
            pending_deadline: None,
            cancelled_conversations: Vec::new(),
            last_server_text: String::new(),
            notice: String::new(),
            notice_error: false,
            notice_until: None,
            hotkey_capture: None,
            hits: RefCell::new(Vec::new()),
            hover_action: None,
            hover_cursor: CursorKind::Arrow,
            mouse_x: -1.0,
            mouse_y: -1.0,
            slider_rect: Cell::new(RectF::default()),
            slider_drag: false,
            tray_added: false,
            quit_requested: false,
            pending_high_surrogate: None,
            opened_at: None,
            started_at: Instant::now(),
            last_otp_bucket: otp::period_bucket(now_ms()),
            last_auto_update: None,
            last_tick: Instant::now(),
            save_notice_tick: None,
            otp_press: None,
            otp_dragging: false,
        }
    }

    pub fn s(&self, value: f32) -> f32 {
        value * self.scale
    }

    pub fn now_ms(&self) -> u64 {
        now_ms()
    }

    pub fn set_notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = text.into();
        self.notice_error = error;
        self.notice_until = Some(Instant::now() + Duration::from_millis(1800));
    }

    pub fn start(&mut self) {
        let hwnd = self.hwnd;
        unsafe {
            SetTimer(hwnd, TIMER_TICK, 250, None);
        }
        self.add_tray();
        if let Err(error) = hotkeys::register_hotkeys(hwnd.0 as isize, &self.settings) {
            log::warn!("hotkey registration failed: {error}");
        }
        let _ = hotkeys::apply_autostart(self.settings.openAtLogin);
        let _ = toast::ensure_registration();
    }

    fn add_tray(&mut self) {
        unsafe {
            let mut data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_APP_TRAY,
                hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                ..Default::default()
            };
            let tip: Vec<u16> = "netsocket overlay\0".encode_utf16().collect();
            data.szTip[..tip.len()].copy_from_slice(&tip);
            if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                self.tray_added = true;
            }
        }
    }

    fn remove_tray(&mut self) {
        if !self.tray_added {
            return;
        }
        unsafe {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
        self.tray_added = false;
    }

    pub fn show_overlay(&mut self) {
        if self.visible {
            return;
        }
        platform::capture_previous_focus();
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut info).as_bool() {
                let r: RECT = info.rcMonitor;
                self.monitor = (r.left, r.top, r.right - r.left, r.bottom - r.top);
            }
        }
        let (x, y, w, h) = self.monitor;
        self.width = w.max(1) as f32;
        self.height = h.max(1) as f32;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            let dpi = GetDpiForWindow(self.hwnd);
            self.scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        }
        let _ = self.gfx.resize(w.max(1) as u32, h.max(1) as u32);
        self.visible = true;
        self.focus = FieldId::Query;
        self.field_edit = None;
        self.suggestions_suppressed = false;
        self.confirm_id = None;
        self.selected = self.default_selected();
        self.opened_at = Some(Instant::now());
        self.connection = self.ws.connection.lock().clone();
        self.refresh_results();
        // Paint the finished first frame before showing the window.
        self.render_now();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.hwnd);
        }
    }

    pub fn hide_overlay(&mut self) {
        if !self.visible {
            return;
        }
        self.commit_field_edit();
        self.visible = false;
        self.field_edit = None;
        self.hotkey_capture = None;
        self.slider_drag = false;
        self.otp_press = None;
        self.otp_dragging = false;
        self.panels.clear();
        self.focused_panel = None;
        self.notice.clear();
        self.notice_until = None;
        self.query.clear();
        self.results.clear();
        self.selected = 0;
        self.suggestions_suppressed = false;
        self.loading = false;
        self.pending_conversation = None;
        self.pending_deadline = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = hotkeys::register_hotkeys(self.hwnd.0 as isize, &self.settings);
        }
        platform::restore_previous_focus();
    }

    fn has_otp_panel(&self) -> bool {
        self.panels
            .iter()
            .any(|panel| matches!(panel.kind, PanelKind::Otp { .. }))
    }

    pub fn toggle_overlay(&mut self) {
        if self.visible {
            self.hide_overlay();
        } else {
            self.show_overlay();
        }
    }

    pub fn default_selected(&self) -> usize {
        if let Some(index) = self.results.iter().position(|r| r.direct) {
            return index;
        }
        if let Some(index) = self.results.iter().position(|r| matches!(r.action, palette::PaletteAction::Ask { .. })) {
            return index;
        }
        0
    }

    pub fn refresh_results(&mut self) {
        if self.suggestions_suppressed || self.query.chars.is_empty() {
            self.results.clear();
            self.selected = 0;
            return;
        }
        let query = self.query.text();
        self.results = self.palette.query(&query, &self.settings);
        self.selected = self.default_selected();
    }

    pub fn commit_field_edit(&mut self) {
        let Some((field, edit)) = self.field_edit.take() else {
            return;
        };
        let mut next = self.settings.clone();
        match field {
            FieldId::WsUrl => {
                let profile = if next.activeProfile == "development" {
                    "development"
                } else {
                    "production"
                };
                if let Some(cfg) = next.profiles.get_mut(profile) {
                    cfg.url = edit.text().trim().to_string();
                }
            }
            FieldId::DeviceName => {
                next.deviceName = edit.text();
            }
            FieldId::Query => {}
        }
        self.apply_settings(next, true);
        self.focus = FieldId::Query;
    }

    pub fn begin_field_edit(&mut self, field: FieldId) {
        if self.focus == FieldId::Query {
            // Query stays in its own editor.
        }
        self.commit_field_edit();
        let value = match field {
            FieldId::WsUrl => {
                let profile = if self.settings.activeProfile == "development" {
                    "development"
                } else {
                    "production"
                };
                self.settings
                    .profiles
                    .get(profile)
                    .map(|p| p.url.clone())
                    .unwrap_or_default()
            }
            FieldId::DeviceName => self.settings.deviceName.clone(),
            FieldId::Query => self.query.text(),
        };
        self.field_edit = Some((field, TextEdit::from_text(&value)));
        self.focus = field;
    }

    pub fn apply_settings(&mut self, next: Settings, reconnect_if_needed: bool) {
        let old = self.settings.clone();
        let saved = match self.store.set_settings_keep_identity(next) {
            Ok(saved) => saved,
            Err(error) => {
                self.set_notice(format!("Could not save settings: {error}"), true);
                return;
            }
        };
        self.settings = saved;
        self.updater.set_enabled(self.settings.autoUpdateEnabled);
        let _ = hotkeys::apply_autostart(self.settings.openAtLogin);
        let old_conn = (old.activeProfile.clone(), old.profiles.get(&old.activeProfile).map(|p| p.url.clone()), old.profiles.get(&old.activeProfile).map(|p| p.secret.clone()));
        let new_conn = (self.settings.activeProfile.clone(), self.settings.profiles.get(&self.settings.activeProfile).map(|p| p.url.clone()), self.settings.profiles.get(&self.settings.activeProfile).map(|p| p.secret.clone()));
        if reconnect_if_needed && old_conn != new_conn {
            self.ws.reconnect();
        }
        self.set_notice("Saved", false);
    }

    pub fn toggle(&mut self, field: ToggleField) {
        let mut next = self.settings.clone();
        match field {
            ToggleField::OpenAtLogin => next.openAtLogin = !next.openAtLogin,
            ToggleField::Animations => next.animationsEnabled = !next.animationsEnabled,
            ToggleField::AutoUpdate => next.autoUpdateEnabled = !next.autoUpdateEnabled,
            ToggleField::SendClipboard => next.sendClipboard = !next.sendClipboard,
            ToggleField::ReceiveClipboard => next.receiveClipboard = !next.receiveClipboard,
        }
        self.apply_settings(next, false);
    }

    pub fn cycle_search_engine(&mut self) {
        let mut next = self.settings.clone();
        next.searchEngine = match next.searchEngine.as_str() {
            "google" => "bing".to_string(),
            "bing" => "duckduckgo".to_string(),
            _ => "google".to_string(),
        };
        self.apply_settings(next, false);
        self.refresh_results();
    }

    pub fn open_settings_panel(&mut self) {
        if let Some(panel) = self.panels.iter().find(|p| matches!(p.kind, PanelKind::Settings { .. })) {
            self.focused_panel = Some(panel.id);
            return;
        }
        let id = self.next_panel_id;
        self.next_panel_id += 1;
        self.panels.push(Panel {
            id,
            kind: PanelKind::Settings {
                scroll: Cell::new(0.0),
                max_scroll: Cell::new(0.0),
            },
            title: "Settings".to_string(),
            preferred_width: 640.0,
            preferred_height: 580.0,
        });
        self.focused_panel = Some(id);
    }

    pub fn open_otp_panel(&mut self) {
        if let Some(panel) = self.panels.iter().find(|p| matches!(p.kind, PanelKind::Otp { .. })) {
            self.focused_panel = Some(panel.id);
            self.refresh_otp_from_host();
            return;
        }
        let accounts = otp::load_accounts(&self.store);
        let loading = accounts.is_empty() && self.connection.connected;
        let message = if accounts.is_empty() {
            if self.connection.connected {
                String::new()
            } else {
                "Connect to the host to load OTP accounts.".to_string()
            }
        } else {
            String::new()
        };
        let id = self.next_panel_id;
        self.next_panel_id += 1;
        self.panels.push(Panel {
            id,
            kind: PanelKind::Otp {
                accounts,
                loading,
                message,
                scroll: Cell::new(0.0),
                max_scroll: Cell::new(0.0),
            },
            title: "Authenticator".to_string(),
            preferred_width: 520.0,
            preferred_height: 460.0,
        });
        self.focused_panel = Some(id);
        self.refresh_otp_from_host();
    }

    pub fn refresh_otp_from_host(&mut self) {
        let events = self.events.clone();
        self.ws
            .request_async("getOtpAccounts".to_string(), None, Some(10_000), events);
    }

    pub fn close_panel(&mut self, id: u64) {
        if self.focused_panel == Some(id) {
            if let Some((field, _)) = self.field_edit {
                if self.panels.len() <= 1 {
                    self.commit_field_edit();
                } else {
                    let _ = field;
                }
            }
        }
        self.panels.retain(|panel| panel.id != id);
        if !self.panels.iter().any(|p| p.id == id) && self.focused_panel == Some(id) {
            self.focused_panel = self.panels.last().map(|p| p.id);
        }
        if self.focused_panel.is_none() && !self.panels.is_empty() {
            self.focused_panel = self.panels.last().map(|p| p.id);
        }
    }

    pub fn add_response_panel(&mut self, text: String, conversation_id: Option<String>, title: Option<String>) {
        if let Some(conversation_id) = conversation_id.as_deref() {
            if let Some(panel) = self.panels.iter_mut().find(|panel| {
                matches!(&panel.kind, PanelKind::Response { conversation_id: Some(id), .. } if id == conversation_id)
            }) {
                if let PanelKind::Response { text: body, .. } = &mut panel.kind {
                    *body = text;
                }
                self.focused_panel = Some(panel.id);
                return;
            }
        }
        let id = self.next_panel_id;
        self.next_panel_id += 1;
        self.panels.push(Panel {
            id,
            kind: PanelKind::Response {
                text,
                conversation_id,
                scroll: Cell::new(0.0),
                max_scroll: Cell::new(0.0),
            },
            title: title.unwrap_or_else(|| "Response".to_string()),
            preferred_width: 560.0,
            preferred_height: 380.0,
        });
        self.focused_panel = Some(id);
    }

    pub fn activate_selected(&mut self) {
        if self.selected < self.results.len() && !self.suggestions_suppressed {
            let result = self.results[self.selected].clone();
            self.activate_result(result);
        } else {
            self.submit_query();
        }
    }

    pub fn activate_result(&mut self, result: PaletteResult) {
        if result.confirm && self.confirm_id.as_deref() != Some(result.id.as_str()) {
            self.confirm_id = Some(result.id.clone());
            self.set_notice(result.subtitle.clone(), false);
            return;
        }
        self.confirm_id = None;
        let query_text = self.query.text();
        match result.action.clone() {
            palette::PaletteAction::Slash { name } => {
                self.handle_slash(&name);
                self.query.clear();
                self.refresh_results();
            }
            palette::PaletteAction::Ask { text } => {
                self.submit_text(&text);
            }
            palette::PaletteAction::Notice { text } => {
                self.set_notice(text, false);
            }
            palette::PaletteAction::Copy { text } => {
                if let Err(error) = clipboard::write_text(&text) {
                    self.set_notice(error, true);
                } else {
                    self.hide_overlay();
                }
            }
            palette::PaletteAction::Open { url } => {
                self.hide_overlay();
                let _ = platform::open_external(&url);
            }
            palette::PaletteAction::Invoke {
                invoke,
                target,
                elevated,
            } => {
                let confirmed = result.confirm;
                match palette::execute_invoke(&invoke, &target, elevated, confirmed) {
                    Ok(()) => {
                        let _ = palette::record_activation(&self.store, &result, &query_text);
                        self.hide_overlay();
                    }
                    Err(error) => self.set_notice(error, true),
                }
            }
        }
    }

    pub fn handle_slash(&mut self, name: &str) {
        match name {
            "/settings" | "/config" | "/prefs" => self.open_settings_panel(),
            "/otp" | "/auth" | "/codes" => self.open_otp_panel(),
            "/clear" | "/cls" | "/reset" => {
                self.panels.clear();
                self.focused_panel = None;
            }
            "/cancel" | "/stop" => {
                if let Some(id) = self.pending_conversation.take() {
                    self.cancelled_conversations.push(id);
                }
                self.pending_deadline = None;
                self.loading = false;
                self.set_notice("Cancelled", false);
            }
            _ => self.set_notice("Unknown command", true),
        }
    }

    pub fn submit_query(&mut self) {
        let text = self.query.text().trim().to_string();
        if text.is_empty() {
            self.hide_overlay();
            return;
        }
        if text.starts_with('/') {
            let token = text.split_whitespace().next().unwrap_or("");
            match token.to_lowercase().as_str() {
                "/settings" | "/config" | "/prefs" => {
                    self.handle_slash("/settings");
                    self.query.clear();
                    self.refresh_results();
                    return;
                }
                "/otp" | "/auth" | "/codes" => {
                    self.handle_slash("/otp");
                    self.query.clear();
                    self.refresh_results();
                    return;
                }
                "/clear" | "/cls" | "/reset" => {
                    self.handle_slash("/clear");
                    self.query.clear();
                    self.refresh_results();
                    return;
                }
                "/cancel" | "/stop" => {
                    self.handle_slash("/cancel");
                    self.query.clear();
                    self.refresh_results();
                    return;
                }
                _ => {
                    self.set_notice("Unknown slash command. Try /settings, /otp, /clear, /cancel.", true);
                    return;
                }
            }
        }
        self.submit_text(&text);
    }

    pub fn submit_text(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let id = uuid::Uuid::new_v4().to_string();
        if let Some(previous) = self.pending_conversation.take() {
            if previous != id {
                self.cancelled_conversations.push(previous);
                if self.cancelled_conversations.len() > 32 {
                    self.cancelled_conversations.remove(0);
                }
            }
        }
        self.pending_conversation = Some(id.clone());
        self.pending_deadline = Some(
            Instant::now()
                + Duration::from_millis(self.settings.responseTimeoutSeconds.clamp(MIN_TIMEOUT, MAX_TIMEOUT) as u64 * 1000),
        );
        self.loading = true;
        match self.ws.send_command(text, Some(id), Some(self.settings.deviceId.clone())) {
            Ok(()) => {
                self.query.clear();
                self.results.clear();
                self.selected = 0;
                self.confirm_id = None;
                self.suggestions_suppressed = false;
            }
            Err(error) => {
                self.pending_conversation = None;
                self.pending_deadline = None;
                self.loading = false;
                self.set_notice(error, true);
            }
        }
    }

    pub fn handle_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::Connection(state) => {
                self.connection = state;
                if self.visible {
                    self.render_now();
                }
            }
            AppEvent::Alert(broadcast) => self.handle_alert(broadcast),
            AppEvent::Request { purpose, result } => {
                if purpose == "getOtpAccounts" {
                    let panel_idx = self.panels.iter().position(|p| matches!(p.kind, PanelKind::Otp { .. }));
                    match result {
                        Ok(data) => {
                            let mut accounts = otp::parse_accounts(&data);
                            otp::with_fresh_codes(&mut accounts, now_ms());
                            let _ = otp::save_accounts(&self.store, &accounts);
                            if let Some(index) = panel_idx {
                                if let PanelKind::Otp { accounts: pane, loading, message, .. } = &mut self.panels[index].kind {
                                    *pane = accounts;
                                    *loading = false;
                                    *message = String::new();
                                }
                            }
                        }
                        Err(error) => {
                            if let Some(index) = panel_idx {
                                if let PanelKind::Otp { accounts: pane, loading, message, .. } = &mut self.panels[index].kind {
                                    *loading = false;
                                    if pane.is_empty() {
                                        *message = error;
                                    }
                                }
                            }
                        }
                    }
                    if self.visible {
                        self.render_now();
                    }
                } else if purpose == "reorderOtpAccounts" {
                    if let Err(error) = result {
                        self.set_notice(error, true);
                    }
                }
            }
            AppEvent::Update(status) => {
                let final_state = status.state.clone();
                let message = status.message.clone();
                self.update_status = status.clone();
                if self.visible {
                    if final_state == "error" {
                        self.set_notice(message.unwrap_or_else(|| "Update failed".to_string()), true);
                    } else if final_state == "up-to-date" {
                        self.set_notice(message.unwrap_or_else(|| "Up to date".to_string()), false);
                    }
                    self.render_now();
                }
            }
            AppEvent::ToastActivated { alert_id } => {
                if let Some(alert) = toast::load_alert(&self.store, &alert_id) {
                    self.show_overlay();
                    self.add_response_panel(alert.body, None, Some(alert.title));
                    self.render_now();
                }
            }
            AppEvent::OpenSettings => {
                self.show_overlay();
                self.open_settings_panel();
                self.render_now();
            }
        }
    }

    fn handle_alert(&mut self, broadcast: OverlayBroadcast) {
        let text = broadcast.text;
        if text.is_empty() {
            return;
        }
        if let Some(id) = broadcast.conversation_id.as_deref() {
            if let Some(pos) = self.cancelled_conversations.iter().position(|c| c == id) {
                self.cancelled_conversations.remove(pos);
                return;
            }
        }
        let pending = self.pending_conversation.clone();
        let is_pending_reply = broadcast
            .conversation_id
            .as_deref()
            .zip(pending.as_deref())
            .map(|(a, b)| a == b)
            .unwrap_or(false);
        if !is_pending_reply
            && !crate::config::alert_targets_device(
                &self.settings.deviceId,
                broadcast.device_id.as_deref(),
                broadcast.exclude_device,
            )
        {
            return;
        }
        if let Some(cid) = broadcast.conversation_id.as_deref() {
            if let Some(pending_id) = pending.as_deref() {
                if cid != pending_id {
                    return;
                }
            }
        }
        self.last_server_text = text.clone();
        if let Some(cid) = broadcast.conversation_id.as_deref() {
            if pending.as_deref() == Some(cid) {
                self.pending_conversation = None;
                self.pending_deadline = None;
                self.loading = false;
            }
        }
        if self.visible {
            self.add_response_panel(text, broadcast.conversation_id, None);
            self.render_now();
        } else {
            let alert_id = uuid::Uuid::new_v4().to_string();
            let title = if broadcast.conversation_id.is_some() {
                "netsocket response"
            } else {
                "netsocket alert"
            };
            if let Err(error) = toast::show_alert(&self.store, &alert_id, title, &text) {
                log::warn!("toast failed: {error}");
            }
        }
    }

    pub fn copy_last_response(&mut self) {
        if self.last_server_text.is_empty() {
            return;
        }
        let _ = clipboard::write_text(&self.last_server_text);
    }

    pub fn type_last_response(&mut self) {
        let text = self.last_server_text.clone();
        if text.is_empty() {
            return;
        }
        let was_visible = self.visible;
        if was_visible {
            self.hide_overlay();
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(if was_visible { 45 } else { 15 }));
            let _ = platform::type_text(&text);
        });
    }

    pub fn on_hotkey(&mut self, id: i32) {
        if self.hotkey_capture.is_some() {
            return;
        }
        match id {
            1 => self.toggle_overlay(),
            2 => self.copy_last_response(),
            3 => self.type_last_response(),
            _ => {}
        }
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        self.last_tick = now;
        let mut dirty = false;
        if let Some(until) = self.notice_until {
            if now >= until && !self.notice.is_empty() {
                self.notice.clear();
                self.notice_until = None;
                dirty = true;
            }
        }
        if let Some(deadline) = self.pending_deadline {
            if now >= deadline {
                self.pending_conversation = None;
                self.pending_deadline = None;
                self.loading = false;
                self.set_notice("Timed out waiting for a response.", true);
                dirty = true;
            }
        }
        let bucket = otp::period_bucket(now_ms());
        if bucket != self.last_otp_bucket {
            self.last_otp_bucket = bucket;
            for panel in &mut self.panels {
                if let PanelKind::Otp { accounts, .. } = &mut panel.kind {
                    otp::with_fresh_codes(accounts, now_ms());
                }
            }
        }
        if self.visible && self.has_otp_panel() {
            dirty = true;
        }
        // Auto-update only while hidden and idle in the 01:00-05:00 window.
        let update_due = self
            .last_auto_update
            .map(|at| at.elapsed() >= Duration::from_secs(1800))
            .unwrap_or_else(|| self.started_at.elapsed() >= Duration::from_secs(60));
        if self.settings.autoUpdateEnabled
            && !self.visible
            && self.pending_conversation.is_none()
            && update_due
        {
            let local = unsafe { GetLocalTime() };
            if (1..5).contains(&local.wHour) {
                self.last_auto_update = Some(now);
                updater::spawn_check(self.store.clone(), self.updater.clone(), true, self.events.clone());
            }
        }
        if dirty && self.visible {
            self.render_now();
        }
    }

    pub fn on_tray(&mut self, lparam: LPARAM) {
        let event = (lparam.0 & 0xFFFF) as u32;
        match event {
            WM_LBUTTONDBLCLK => self.show_overlay(),
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe {
                let menu = CreatePopupMenu().unwrap_or_default();
                let _ = AppendMenuW(menu, MF_STRING, 100, PCWSTR(wide("Show overlay").as_ptr()));
                let _ = AppendMenuW(menu, MF_STRING, 101, PCWSTR(wide("Settings").as_ptr()));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, 102, PCWSTR(wide("Quit").as_ptr()));
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(self.hwnd);
                let _ = TrackPopupMenu(
                    menu,
                    TPM_RIGHTBUTTON,
                    pt.x,
                    pt.y,
                    0,
                    self.hwnd,
                    None,
                );
                let _ = DestroyMenu(menu);
            },
            _ => {}
        }
    }

    pub fn on_tray_command(&mut self, id: u32) {
        match id {
            100 => self.show_overlay(),
            101 => {
                self.show_overlay();
                self.open_settings_panel();
                self.render_now();
            }
            102 => {
                self.remove_tray();
                self.quit_requested = true;
                unsafe {
                    PostQuitMessage(0);
                }
            }
            _ => {}
        }
    }

    pub fn on_copy_data(&mut self, data: &[u16]) {
        // Protocol activation arrives either as a URI or an alert id.
        let text = String::from_utf16_lossy(data);
        let trimmed = text.trim_matches('\0').trim();
        if trimmed.eq_ignore_ascii_case("show") {
            self.show_overlay();
            self.render_now();
            return;
        }
        if trimmed.eq_ignore_ascii_case("settings") {
            self.show_overlay();
            self.open_settings_panel();
            self.render_now();
            return;
        }
        let alert_id = toast::parse_activation_arg(trimmed).unwrap_or_else(|| trimmed.to_string());
        if !alert_id.is_empty() {
            self.handle_event(AppEvent::ToastActivated { alert_id });
        }
    }

    pub fn push_hit(&self, rect: RectF, action: HitAction, cursor: CursorKind) {
        self.hits.borrow_mut().push(Hit {
            rect,
            action,
            cursor,
        });
    }

    pub fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .borrow()
            .iter()
            .rev()
            .find(|hit| hit.rect.contains(x, y))
            .cloned()
    }

    fn update_hover(&mut self, x: f32, y: f32) {
        self.mouse_x = x;
        self.mouse_y = y;
        let hit = self.hit_at(x, y);
        let action = hit.as_ref().map(|h| h.action.clone());
        let cursor = hit.as_ref().map(|h| h.cursor).unwrap_or(CursorKind::Arrow);
        if action != self.hover_action || cursor != self.hover_cursor {
            self.hover_action = action;
            self.hover_cursor = cursor;
            let cursor_id = match cursor {
                CursorKind::Hand => IDC_HAND,
                CursorKind::IBeam => IDC_IBEAM,
                CursorKind::Arrow => IDC_ARROW,
            };
            unsafe {
                SetCursor(LoadCursorW(None, cursor_id).unwrap_or_default());
            }
            if self.visible {
                self.render_now();
            }
        }
    }

    fn on_mouse_down(&mut self, x: f32, y: f32) {
        self.update_hover(x, y);
        let Some(hit) = self.hit_at(x, y) else {
            return;
        };
        if self.focus != FieldId::Query && !matches!(hit.action, HitAction::FocusField(_)) {
            self.commit_field_edit();
        }
        match hit.action.clone() {
            HitAction::Noop | HitAction::FocusPanel(_) => {}
            HitAction::Dismiss => self.hide_overlay(),
            HitAction::Suggestion(index) => {
                if index < self.results.len() {
                    let result = self.results[index].clone();
                    self.activate_result(result);
                }
            }
            HitAction::ClosePanel(id) => self.close_panel(id),
            HitAction::FocusPanel(id) => {
                self.focused_panel = Some(id);
            }
            HitAction::FocusQuery => {
                self.focus = FieldId::Query;
                self.suggestions_suppressed = false;
            }
            HitAction::FocusField(field) => self.begin_field_edit(field),
            HitAction::Toggle(toggle) => self.toggle(toggle),
            HitAction::Hotkey(field) => {
                self.hotkey_capture = Some(field);
                unsafe {
                    hotkeys::unregister_hotkeys(self.hwnd.0 as isize);
                }
            }
            HitAction::CycleSearchEngine => self.cycle_search_engine(),
            HitAction::CheckUpdates => {
                updater::spawn_check(self.store.clone(), self.updater.clone(), false, self.events.clone());
                self.set_notice("Checking for updates…", false);
            }
            HitAction::CopyOtp(index) => {
                self.otp_press = Some((index, x, y));
                self.otp_dragging = false;
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            HitAction::CopyText(text) => {
                if let Err(error) = clipboard::write_text(&text) {
                    self.set_notice(error, true);
                } else {
                    self.set_notice("Copied", false);
                }
            }
            HitAction::Link(url) => {
                self.hide_overlay();
                let _ = platform::open_external(&url);
            }
        }
        if matches!(hit.action, HitAction::FocusPanel(_)) {
            // Slider drag start if the click landed inside the slider row.
            let sr = self.slider_rect.get();
            if sr.w > 0.0 && sr.contains(x, y) {
                self.slider_drag = true;
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.update_slider(x);
            }
        }
        if self.visible {
            self.render_now();
        }
    }

    fn reorder_otp(&mut self, from: usize, to: usize) {
        let keys: Vec<String> = if let Some(panel) = self
            .panels
            .iter_mut()
            .find(|p| matches!(p.kind, PanelKind::Otp { .. }))
        {
            if let PanelKind::Otp { accounts, .. } = &mut panel.kind {
                if from < accounts.len() && to < accounts.len() && from != to {
                    let item = accounts.remove(from);
                    accounts.insert(to, item);
                    let _ = otp::save_accounts(&self.store, accounts);
                }
                accounts.iter().map(|a| a.key.clone()).collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if !keys.is_empty() && self.connection.connected {
            self.ws.request_async(
                "reorderOtpAccounts".to_string(),
                Some(serde_json::json!({ "keys": keys })),
                Some(8_000),
                self.events.clone(),
            );
        }
    }

    fn on_mouse_up(&mut self, x: f32, y: f32) {
        if self.slider_drag {
            self.finish_slider();
            return;
        }
        if let Some((from, _, _)) = self.otp_press.take() {
            let dragging = self.otp_dragging;
            self.otp_dragging = false;
            unsafe {
                let _ = ReleaseCapture();
            }
            if dragging {
                let target = self.hit_at(x, y).and_then(|hit| match hit.action {
                    HitAction::CopyOtp(index) => Some(index),
                    _ => None,
                });
                if let Some(to) = target {
                    self.reorder_otp(from, to);
                }
            } else {
                self.copy_otp(from);
            }
            if self.visible {
                self.render_now();
            }
        }
    }

    fn copy_otp(&mut self, index: usize) {
        let code = self.panels.iter().find_map(|panel| match &panel.kind {
            PanelKind::Otp { accounts, .. } => accounts
                .get(index)
                .map(|account| account.code.clone().unwrap_or_default().replace(' ', "")),
            _ => None,
        });
        if let Some(code) = code {
            if !code.is_empty() && code != "------" {
                if let Err(error) = clipboard::write_text(&code) {
                    self.set_notice(error, true);
                } else {
                    self.set_notice("Copied", false);
                }
            }
        }
    }

    fn update_slider(&mut self, x: f32) {
        let sr = self.slider_rect.get();
        if sr.w <= 0.0 {
            return;
        }
        let t = ((x - sr.x) / sr.w).clamp(0.0, 1.0);
        let value = (MIN_TIMEOUT as f32 + t * (MAX_TIMEOUT - MIN_TIMEOUT) as f32).round() as u32;
        if value != self.settings.responseTimeoutSeconds {
            self.settings.responseTimeoutSeconds = value;
            if !self.slider_drag {
                let next = self.settings.clone();
                self.apply_settings(next, false);
            }
        }
    }

    fn finish_slider(&mut self) {
        if !self.slider_drag {
            return;
        }
        self.slider_drag = false;
        unsafe {
            let _ = ReleaseCapture();
        }
        let next = self.settings.clone();
        self.apply_settings(next, false);
    }

    fn on_mouse_wheel(&mut self, x: f32, y: f32, delta: i16) {
        let panel = self
            .panels
            .iter()
            .find(|panel| {
                let rects = self.panel_rects();
                rects
                    .iter()
                    .find(|(id, _)| *id == panel.id)
                    .map(|(_, r)| r.contains(x, y))
                    .unwrap_or(false)
            });
        if let Some(panel) = panel {
            let step = self.s(56.0) * (delta as f32 / 120.0);
            panel.set_scroll(panel.scroll() - step);
            if self.visible {
                self.render_now();
            }
        }
    }

    fn on_key_down(&mut self, vk: u32, ctrl: bool, alt: bool, shift: bool, win: bool) {
        // Hotkey capture swallows the next chord.
        if let Some(field) = self.hotkey_capture {
            if vk == VK_ESCAPE.0 as u32 {
                self.hotkey_capture = None;
                let _ = hotkeys::register_hotkeys(self.hwnd.0 as isize, &self.settings);
                self.render_now();
                return;
            }
            if let Some(accel) = hotkeys::accelerator_from_key_events(vk, ctrl, alt, shift, win) {
                let mut next = self.settings.clone();
                match field {
                    HotkeyField::Show => next.hotkey = accel.clone(),
                    HotkeyField::CopyLast => next.copyLastResponseHotkey = accel.clone(),
                    HotkeyField::TypeLast => next.typeLastResponseHotkey = accel.clone(),
                }
                self.hotkey_capture = None;
                self.apply_settings(next, false);
                match hotkeys::register_hotkeys(self.hwnd.0 as isize, &self.settings) {
                    Ok(()) => self.set_notice(format!("Hotkey set to {accel}"), false),
                    Err(error) => {
                        let _ = hotkeys::register_hotkeys(self.hwnd.0 as isize, &self.settings);
                        self.set_notice(error, true);
                    }
                }
                self.render_now();
            }
            return;
        }

        if self.focus != FieldId::Query {
            let commit = vk == VK_RETURN.0 as u32;
            let cancel = vk == VK_ESCAPE.0 as u32;
            if let Some((_, edit)) = self.field_edit.as_mut() {
                match vk {
                    vk if vk == VK_BACK.0 as u32 => edit.backspace(),
                    vk if vk == VK_DELETE.0 as u32 => edit.delete(),
                    vk if vk == VK_LEFT.0 as u32 => edit.move_left(shift, ctrl),
                    vk if vk == VK_RIGHT.0 as u32 => edit.move_right(shift, ctrl),
                    vk if vk == VK_HOME.0 as u32 => edit.move_home(shift),
                    vk if vk == VK_END.0 as u32 => edit.move_end(shift),
                    vk if vk == 'A' as u32 && ctrl => edit.select_all(),
                    vk if vk == 'C' as u32 && ctrl => {
                        if let Some(text) = edit.copy() {
                            let _ = clipboard::write_text(&text);
                        }
                    }
                    vk if vk == 'X' as u32 && ctrl => {
                        if let Some(text) = edit.cut() {
                            let _ = clipboard::write_text(&text);
                        }
                    }
                    vk if vk == 'V' as u32 && ctrl => {
                        if let Some(text) = clipboard::read_content() {
                            if !text.starts_with("data:") {
                                edit.insert_str(&text);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if commit {
                self.commit_field_edit();
            } else if cancel {
                self.field_edit = None;
                self.focus = FieldId::Query;
            }
            self.render_now();
            return;
        }

        // Query editor navigation first.
        match vk {
            vk if vk == VK_ESCAPE.0 as u32 => {
                if !self.results.is_empty() && !self.suggestions_suppressed {
                    self.suggestions_suppressed = true;
                    self.selected = 0;
                } else if !self.query.chars.is_empty() {
                    self.query.clear();
                    self.suggestions_suppressed = false;
                    self.refresh_results();
                } else if !self.panels.is_empty() {
                    self.panels.clear();
                    self.focused_panel = None;
                } else {
                    self.hide_overlay();
                    return;
                }
            }
            vk if vk == VK_UP.0 as u32 => {
                if !self.results.is_empty() && !self.suggestions_suppressed {
                    if self.selected > 0 {
                        self.selected -= 1;
                    }
                }
            }
            vk if vk == VK_DOWN.0 as u32 => {
                if !self.results.is_empty() && !self.suggestions_suppressed {
                    if self.selected + 1 < self.results.len() {
                        self.selected += 1;
                    }
                }
            }
            vk if vk == VK_RETURN.0 as u32 => {
                self.activate_selected();
            }
            vk if vk == VK_BACK.0 as u32 => {
                self.query.backspace();
                self.on_query_edited();
            }
            vk if vk == VK_DELETE.0 as u32 => {
                self.query.delete();
                self.on_query_edited();
            }
            vk if vk == VK_LEFT.0 as u32 => self.query.move_left(shift, ctrl),
            vk if vk == VK_RIGHT.0 as u32 => self.query.move_right(shift, ctrl),
            vk if vk == VK_HOME.0 as u32 => self.query.move_home(shift),
            vk if vk == VK_END.0 as u32 => self.query.move_end(shift),
            vk if vk == 'A' as u32 && ctrl => self.query.select_all(),
            vk if vk == 'C' as u32 && ctrl => {
                if let Some(text) = self.query.copy() {
                    let _ = clipboard::write_text(&text);
                } else if self.focused_panel.is_some() {
                    if let Some(panel) = self.panels.iter().find(|p| Some(p.id) == self.focused_panel) {
                        if let PanelKind::Response { text, .. } = &panel.kind {
                            let _ = clipboard::write_text(text);
                        }
                    }
                }
            }
            vk if vk == 'X' as u32 && ctrl => {
                if let Some(text) = self.query.cut() {
                    let _ = clipboard::write_text(&text);
                    self.on_query_edited();
                }
            }
            vk if vk == 'V' as u32 && ctrl => {
                if let Some(text) = clipboard::read_content() {
                    if !text.starts_with("data:") {
                        self.query.insert_str(&text);
                        self.on_query_edited();
                    }
                }
            }
            vk if vk == 'L' as u32 && ctrl => {
                self.query.clear();
                self.on_query_edited();
            }
            _ => {}
        }
        self.render_now();
    }

    fn on_char(&mut self, unit: u16) {
        if self.hotkey_capture.is_some() {
            return;
        }
        let ch = if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high_surrogate = Some(unit);
            return;
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            let high = self.pending_high_surrogate.take().unwrap_or(0);
            let code = 0x10000 + (((high as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
            char::from_u32(code)
        } else {
            char::from_u32(unit as u32)
        };
        let Some(ch) = ch else {
            return;
        };
        if ch == '\r' || ch == '\u{8}' || ch == '\u{7f}' || (ch < ' ' && ch != '\n' && ch != '\t') {
            return;
        }
        let text = ch.to_string();
        if self.focus == FieldId::Query {
            self.query.insert_str(&text);
            self.on_query_edited();
        } else {
            if let Some((field, edit)) = self.field_edit.as_mut() {
                if matches!(field, FieldId::WsUrl) && (ch == '\n' || ch == '\t') {
                    return;
                }
                if matches!(field, FieldId::DeviceName) && (ch == '\n' || ch == '\t') {
                    return;
                }
                edit.insert_str(&text);
            }
        }
        if self.visible {
            self.render_now();
        }
    }

    fn on_query_edited(&mut self) {
        self.suggestions_suppressed = false;
        self.confirm_id = None;
        self.refresh_results();
    }

    pub fn handle_message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_APP_EVENT => {
                while let Ok(event) = self.receiver.try_recv() {
                    self.handle_event(event);
                }
                LRESULT(0)
            }
            WM_HOTKEY => {
                self.on_hotkey(wparam.0 as i32);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_TICK => {
                self.tick();
                LRESULT(0)
            }
            WM_PAINT => {
                unsafe {
                    let mut ps = PAINTSTRUCT::default();
                    let _ = BeginPaint(self.hwnd, &mut ps);
                    let _ = EndPaint(self.hwnd, &ps);
                }
                if self.visible {
                    self.render_now();
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_SIZE => {
                let w = (lparam.0 & 0xFFFF) as u32;
                let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                if w > 0 && h > 0 {
                    self.width = w as f32;
                    self.height = h as f32;
                    let _ = self.gfx.resize(w, h);
                    if self.visible {
                        self.render_now();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let x = ((lparam.0 & 0xFFFF) as i16) as f32;
                let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
                if self.slider_drag {
                    self.update_slider(x);
                    self.render_now();
                } else if let Some((_, sx, sy)) = self.otp_press {
                    if !self.otp_dragging
                        && (x - sx).abs() + (y - sy).abs() > 6.0 * self.scale
                    {
                        self.otp_dragging = true;
                    }
                    self.update_hover(x, y);
                    if self.otp_dragging {
                        self.render_now();
                    }
                } else {
                    self.update_hover(x, y);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let x = ((lparam.0 & 0xFFFF) as i16) as f32;
                let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
                self.on_mouse_down(x, y);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let x = ((lparam.0 & 0xFFFF) as i16) as f32;
                let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
                self.on_mouse_up(x, y);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                let sx = ((lparam.0 & 0xFFFF) as i16) as i32;
                let sy = (((lparam.0 >> 16) & 0xFFFF) as i16) as i32;
                let mut pt = POINT { x: sx, y: sy };
                unsafe {
                    let _ = ScreenToClient(self.hwnd, &mut pt);
                }
                self.on_mouse_wheel(pt.x as f32, pt.y as f32, delta);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let cursor_id = match self.hover_cursor {
                    CursorKind::Hand => IDC_HAND,
                    CursorKind::IBeam => IDC_IBEAM,
                    CursorKind::Arrow => IDC_ARROW,
                };
                unsafe {
                    SetCursor(LoadCursorW(None, cursor_id).unwrap_or_default());
                }
                LRESULT(1)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wparam.0 as u32;
                let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;
                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                let win = unsafe {
                    GetKeyState(VK_LWIN.0 as i32) < 0 || GetKeyState(VK_RWIN.0 as i32) < 0
                };
                self.on_key_down(vk, ctrl, alt, shift, win);
                LRESULT(0)
            }
            WM_CHAR => {
                self.on_char(wparam.0 as u16);
                LRESULT(0)
            }
            WM_SYSCHAR => LRESULT(0),
            WM_APP_TRAY => {
                self.on_tray(lparam);
                LRESULT(0)
            }
            WM_COMMAND => {
                self.on_tray_command(wparam.0 as u32);
                LRESULT(0)
            }
            WM_COPYDATA => {
                let cds = lparam.0 as *const COPYDATASTRUCT;
                if !cds.is_null() {
                    let cds = unsafe { &*cds };
                    if cds.cbData >= 2 && !cds.lpData.is_null() {
                        let slice = unsafe {
                            std::slice::from_raw_parts(
                                cds.lpData as *const u16,
                                (cds.cbData / 2) as usize,
                            )
                        };
                        self.on_copy_data(slice);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                self.hide_overlay();
                LRESULT(0)
            }
            WM_DESTROY => {
                self.remove_tray();
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_TICK);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(self.hwnd, msg, wparam, lparam) },
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

// Keep a couple of unused imports referenced in non-Windows-friendly editor builds.
#[allow(dead_code)]
fn _type_anchors(_: PathBuf, _: HashMap<String, String>, _: Option<HWND>) {}
