#[cfg(windows)]
use std::sync::atomic::{AtomicIsize, Ordering};
#[cfg(windows)]
use std::time::Duration;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{BOOL, HWND};
#[cfg(windows)]
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_RETURN, VK_TAB,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    SW_SHOWNORMAL,
};

#[cfg(windows)]
static PREVIOUS_FOREGROUND: AtomicIsize = AtomicIsize::new(0);

pub fn capture_previous_focus() {
    #[cfg(windows)]
    unsafe {
        let hwnd = GetForegroundWindow();
        let raw = hwnd.0 as isize;
        if raw != 0 {
            PREVIOUS_FOREGROUND.store(raw, Ordering::SeqCst);
        }
    }
}

pub fn restore_previous_focus() {
    #[cfg(windows)]
    unsafe {
        let previous = PREVIOUS_FOREGROUND.swap(0, Ordering::SeqCst);
        if previous != 0 {
            let hwnd = HWND(previous as *mut core::ffi::c_void);
            try_set_foreground(hwnd);
        }
    }
}

#[cfg(windows)]
unsafe fn try_set_foreground(hwnd: HWND) -> bool {
    if SetForegroundWindow(hwnd).as_bool() {
        return true;
    }
    let target_thread = GetWindowThreadProcessId(hwnd, None);
    let current_thread = GetCurrentThreadId();
    if target_thread != 0 && target_thread != current_thread {
        if AttachThreadInput(current_thread, target_thread, BOOL(1)).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let ok = SetForegroundWindow(hwnd).as_bool();
            let _ = AttachThreadInput(current_thread, target_thread, BOOL(0));
            if ok {
                return true;
            }
        }
    }
    let _ = BringWindowToTop(hwnd);
    SetForegroundWindow(hwnd).as_bool()
}

/// True when `hwnd` is the current foreground window.
pub fn is_probably_foreground(hwnd: isize) -> bool {
    #[cfg(windows)]
    unsafe {
        if hwnd == 0 {
            return false;
        }
        GetForegroundWindow().0 as isize == hwnd
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

pub fn type_text(text: &str) -> Result<(), String> {
    type_text_with_delay(text, 0)
}

/// Types text after waiting `delay_ms` (used after restoring the previous
/// foreground window so the target has time to receive focus).
pub fn type_text_with_delay(text: &str, delay_ms: u64) -> Result<(), String> {
    if text.is_empty() {
        return Err("Nothing to type.".to_string());
    }
    #[cfg(windows)]
    {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        let inputs = build_type_inputs(text);
        if inputs.is_empty() {
            return Err("Nothing to type.".to_string());
        }
        let size = std::mem::size_of::<INPUT>() as i32;
        for chunk in inputs.chunks(64) {
            let sent = unsafe { SendInput(chunk, size) };
            if sent != chunk.len() as u32 {
                let error = std::io::Error::last_os_error();
                return Err(format!("Failed to send keyboard input: {error}"));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (text, delay_ms);
        Err("Typing is only supported on Windows.".to_string())
    }
}

#[cfg(windows)]
fn build_type_inputs(text: &str) -> Vec<INPUT> {
    let mut inputs = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            push_vk_pair(&mut inputs, VK_RETURN);
        } else if ch == '\n' {
            push_vk_pair(&mut inputs, VK_RETURN);
        } else if ch == '\t' {
            push_vk_pair(&mut inputs, VK_TAB);
        } else {
            let mut buffer = [0u16; 2];
            for unit in ch.encode_utf16(&mut buffer) {
                push_unicode_pair(&mut inputs, *unit);
            }
        }
    }
    inputs
}

#[cfg(windows)]
fn key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(windows)]
fn push_vk_pair(inputs: &mut Vec<INPUT>, vk: VIRTUAL_KEY) {
    inputs.push(key_input(vk, 0, KEYBD_EVENT_FLAGS(0)));
    inputs.push(key_input(vk, 0, KEYEVENTF_KEYUP));
}

#[cfg(windows)]
fn push_unicode_pair(inputs: &mut Vec<INPUT>, unit: u16) {
    inputs.push(key_input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
    inputs.push(key_input(
        VIRTUAL_KEY(0),
        unit,
        KEYBD_EVENT_FLAGS(KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0),
    ));
}

pub fn open_external(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_http = (lower.starts_with("http://") && trimmed.len() > "http://".len())
        || (lower.starts_with("https://") && trimmed.len() > "https://".len());
    let is_mailto = lower.starts_with("mailto:") && trimmed.len() > "mailto:".len();
    if !is_http && !is_mailto {
        return Err("Unsupported URL scheme.".to_string());
    }

    #[cfg(windows)]
    {
        let operation: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let target: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        let result = unsafe {
            ShellExecuteW(
                HWND(std::ptr::null_mut()),
                PCWSTR(operation.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR(std::ptr::null()),
                PCWSTR(std::ptr::null()),
                SW_SHOWNORMAL,
            )
        };
        let code = result.0 as usize;
        if code > 32 {
            Ok(())
        } else {
            Err(format!(
                "Failed to open URL (ShellExecuteW returned {code})."
            ))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = trimmed;
        Err("Opening URLs is only supported on Windows.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::open_external;

    #[test]
    fn rejects_non_external_urls() {
        assert!(open_external("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(open_external("javascript:alert(1)").is_err());
        assert!(open_external("").is_err());
        assert!(open_external("https://").is_err());
    }
}
