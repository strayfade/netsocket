use crate::config::{ConnectionState, OverlayBroadcast};
use crate::updater::UpdateStatus;
use serde_json::Value;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub const WM_APP_EVENT: u32 = 0x8001;

#[derive(Debug, Clone)]
pub enum AppEvent {
    Connection(ConnectionState),
    Alert(OverlayBroadcast),
    Request { purpose: String, result: Result<Value, String> },
    Update(UpdateStatus),
    ToastActivated { alert_id: String },
    OpenSettings,
}

#[derive(Clone)]
pub struct EventSink {
    tx: Sender<AppEvent>,
    hwnd: Arc<AtomicIsize>,
}

impl EventSink {
    pub fn new(tx: Sender<AppEvent>) -> Self {
        Self {
            tx,
            hwnd: Arc::new(AtomicIsize::new(0)),
        }
    }

    pub fn attach_window(&self, hwnd: isize) {
        self.hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub fn send(&self, event: AppEvent) {
        if self.tx.send(event).is_ok() {
            self.wake();
        }
    }

    pub fn wake(&self) {
        let hwnd = self.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            #[cfg(windows)]
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void),
                    WM_APP_EVENT,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }
}
