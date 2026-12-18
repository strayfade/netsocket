use crate::config::Settings;

pub const HOTKEY_ID_SHOW: i32 = 1;
pub const HOTKEY_ID_COPY: i32 = 2;
pub const HOTKEY_ID_TYPE: i32 = 3;

const MOD_ALT_BIT: u32 = 0x0001;
const MOD_CONTROL_BIT: u32 = 0x0002;
const MOD_SHIFT_BIT: u32 = 0x0004;
const MOD_WIN_BIT: u32 = 0x0008;

pub fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut modifiers: u32 = 0;
    let mut key: Option<u32> = None;
    for part in trimmed
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" | "commandorcontrol" | "cmdorctrl" | "command" | "cmd" => {
                modifiers |= MOD_CONTROL_BIT;
            }
            "alt" | "option" => {
                modifiers |= MOD_ALT_BIT;
            }
            "shift" => {
                modifiers |= MOD_SHIFT_BIT;
            }
            "win" | "meta" | "super" | "windows" => {
                modifiers |= MOD_WIN_BIT;
            }
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(parse_key(&lower)?);
            }
        }
    }
    let key = key?;
    Some((modifiers, key))
}

fn parse_key(name: &str) -> Option<u32> {
    match name {
        "space" | "spacebar" => return Some(0x20),
        "tab" => return Some(0x09),
        "enter" | "return" => return Some(0x0D),
        "escape" | "esc" => return Some(0x1B),
        "backspace" | "back" => return Some(0x08),
        "delete" | "del" => return Some(0x2E),
        "insert" | "ins" => return Some(0x2D),
        "home" => return Some(0x24),
        "end" => return Some(0x23),
        "pageup" | "pgup" | "prior" => return Some(0x21),
        "pagedown" | "pgdn" | "next" => return Some(0x22),
        "up" | "arrowup" => return Some(0x26),
        "down" | "arrowdown" => return Some(0x28),
        "left" | "arrowleft" => return Some(0x25),
        "right" | "arrowright" => return Some(0x27),
        "capslock" => return Some(0x14),
        "pause" => return Some(0x13),
        "printscreen" | "snapshot" => return Some(0x2C),
        "semicolon" | ";" => return Some(0xBA),
        "plus" | "equals" | "=" => return Some(0xBB),
        "comma" | "," => return Some(0xBC),
        "minus" | "-" => return Some(0xBD),
        "period" | "." => return Some(0xBE),
        "slash" | "/" => return Some(0xBF),
        "backquote" | "grave" | "`" => return Some(0xC0),
        "bracketleft" | "[" => return Some(0xDB),
        "backslash" | "\\" => return Some(0xDC),
        "bracketright" | "]" => return Some(0xDD),
        "quote" | "apostrophe" | "'" => return Some(0xDE),
        _ => {}
    }

    if let Some(rest) = name.strip_prefix("numpad") {
        return match rest {
            "multiply" | "*" => Some(0x6A),
            "add" | "plus" | "+" => Some(0x6B),
            "subtract" | "minus" | "-" => Some(0x6D),
            "decimal" | "." => Some(0x6E),
            "divide" | "/" => Some(0x6F),
            _ => rest
                .parse::<u32>()
                .ok()
                .filter(|n| *n <= 9)
                .map(|n| 0x60 + n),
        };
    }

    let bytes = name.as_bytes();
    if bytes.len() == 1 {
        let b = bytes[0];
        if b.is_ascii_lowercase() {
            return Some((b - b'a' + b'A') as u32);
        }
        if b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(111 + n);
            }
        }
    }
    None
}

fn key_name_from_vk(vk: u32) -> Option<String> {
    let name = match vk {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x13 => "Pause",
        0x14 => "Capslock",
        0x1B => "Escape",
        0x20 => "Space",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "ArrowLeft",
        0x26 => "ArrowUp",
        0x27 => "ArrowRight",
        0x28 => "ArrowDown",
        0x2C => "PrintScreen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x30..=0x39 | 0x41..=0x5A => return Some(char::from(vk as u8).to_string()),
        0x60..=0x69 => return Some(format!("Numpad{}", vk - 0x60)),
        0x6A => "NumpadMultiply",
        0x6B => "NumpadAdd",
        0x6D => "NumpadSubtract",
        0x6E => "NumpadDecimal",
        0x6F => "NumpadDivide",
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return None,
    };
    Some(name.to_string())
}

pub fn accelerator_from_key_events(
    vk: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
) -> Option<String> {
    let key = key_name_from_vk(vk)?;
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if ctrl {
        parts.push("Control".to_string());
    }
    if alt {
        parts.push("Alt".to_string());
    }
    if shift {
        parts.push("Shift".to_string());
    }
    if win {
        parts.push("CommandOrControl".to_string());
    }
    parts.push(key);
    Some(parts.join("+"))
}

pub fn register_hotkeys(hwnd: isize, settings: &Settings) -> Result<(), String> {
    unregister_hotkeys(hwnd);
    let entries = [
        (HOTKEY_ID_SHOW, settings.hotkey.as_str(), true),
        (HOTKEY_ID_COPY, settings.copyLastResponseHotkey.as_str(), false),
        (HOTKEY_ID_TYPE, settings.typeLastResponseHotkey.as_str(), false),
    ];

    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
        };

        let handle = HWND(hwnd as *mut core::ffi::c_void);
        for (id, spec, is_show) in entries {
            let trimmed = spec.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_show {
                crate::config::is_valid_overlay_hotkey(trimmed)?;
            }
            let Some((modifiers, vk)) = parse_hotkey(trimmed) else {
                return Err(format!("Invalid hotkey: {trimmed}"));
            };
            let modifiers = HOT_KEY_MODIFIERS(modifiers | MOD_NOREPEAT.0);
            if let Err(error) = unsafe { RegisterHotKey(handle, id, modifiers, vk) } {
                unregister_hotkeys(hwnd);
                return Err(format!("Could not register hotkey \"{trimmed}\": {error}"));
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = entries;
        Err("Global hotkeys are only supported on Windows.".to_string())
    }
}

pub fn unregister_hotkeys(hwnd: isize) {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;

        let handle = HWND(hwnd as *mut core::ffi::c_void);
        for id in [HOTKEY_ID_SHOW, HOTKEY_ID_COPY, HOTKEY_ID_TYPE] {
            let _ = UnregisterHotKey(handle, id);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
    }
}

#[cfg(windows)]
pub fn apply_autostart(enabled: bool) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "netsocket-overlay";

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let subkey = wide(RUN_KEY);
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("failed to resolve current executable: {e}"))?;
            let command = format!("\"{}\" --autostart", exe.display());
            let value_name = wide(VALUE_NAME);
            let command_wide: Vec<u16> = command
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut key = HKEY(std::ptr::null_mut());
            let code = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                PCWSTR(std::ptr::null()),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            );
            if code != ERROR_SUCCESS {
                return Err(format!(
                    "failed to open startup registry key (win32 error {})",
                    code.0
                ));
            }
            let data = std::slice::from_raw_parts(
                command_wide.as_ptr() as *const u8,
                command_wide.len() * 2,
            );
            let set_code = RegSetValueExW(key, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(data));
            let _ = RegCloseKey(key);
            if set_code != ERROR_SUCCESS {
                return Err(format!(
                    "failed to write startup entry (win32 error {})",
                    set_code.0
                ));
            }
            Ok(())
        } else {
            let value_name = wide(VALUE_NAME);
            let mut key = HKEY(std::ptr::null_mut());
            let code = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut key,
            );
            if code == ERROR_FILE_NOT_FOUND || code.0 == 2 {
                return Ok(());
            }
            if code != ERROR_SUCCESS {
                return Err(format!(
                    "failed to open startup registry key (win32 error {})",
                    code.0
                ));
            }
            let delete_code = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
            let _ = RegCloseKey(key);
            if delete_code == ERROR_SUCCESS
                || delete_code == ERROR_FILE_NOT_FOUND
                || delete_code.0 == 2
            {
                Ok(())
            } else {
                Err(format!(
                    "failed to remove startup entry (win32 error {})",
                    delete_code.0
                ))
            }
        }
    }
}

#[cfg(not(windows))]
pub fn apply_autostart(enabled: bool) -> Result<(), String> {
    let _ = enabled;
    Err("Autostart is only supported on Windows.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{is_valid_overlay_hotkey, DEFAULT_HOTKEY};

    #[test]
    fn parses_modifiers_and_keys() {
        assert_eq!(
            parse_hotkey("Ctrl+Shift+Space"),
            Some((MOD_CONTROL_BIT | MOD_SHIFT_BIT, 0x20))
        );
        assert_eq!(
            parse_hotkey("alt+shift+c"),
            Some((MOD_ALT_BIT | MOD_SHIFT_BIT, 0x43))
        );
        assert_eq!(
            parse_hotkey("Control+Alt+Delete"),
            Some((MOD_CONTROL_BIT | MOD_ALT_BIT, 0x2E))
        );
        assert_eq!(
            parse_hotkey("Win+ArrowDown"),
            Some((MOD_WIN_BIT, 0x28))
        );
        assert_eq!(parse_hotkey("F12"), Some((0, 0x7B)));
        assert_eq!(parse_hotkey("F24"), Some((0, 0x87)));
        assert_eq!(
            parse_hotkey("Ctrl+;"),
            Some((MOD_CONTROL_BIT, 0xBA))
        );
    }

    #[test]
    fn rejects_invalid_specs() {
        assert_eq!(parse_hotkey(""), None);
        assert_eq!(parse_hotkey("Ctrl+"), None);
        assert_eq!(parse_hotkey("Ctrl+Space+A"), None);
        assert_eq!(parse_hotkey("Ctrl+NotAKey"), None);
        assert_eq!(parse_hotkey("F25"), None);
    }

    #[test]
    fn default_hotkey_parses_and_validates() {
        assert!(is_valid_overlay_hotkey(DEFAULT_HOTKEY).is_ok());
        assert_eq!(
            parse_hotkey(DEFAULT_HOTKEY),
            Some((MOD_CONTROL_BIT | MOD_SHIFT_BIT, 0x20))
        );
        assert!(is_valid_overlay_hotkey("Alt+Space").is_err());
        assert!(is_valid_overlay_hotkey("Alt+Shift+Space").is_ok());
    }

    #[test]
    fn accelerator_capture_normalizes_names() {
        assert_eq!(
            accelerator_from_key_events(0x20, true, false, true, false).as_deref(),
            Some("Control+Shift+Space")
        );
        assert_eq!(
            accelerator_from_key_events(0x43, false, true, true, false).as_deref(),
            Some("Alt+Shift+C")
        );
        assert_eq!(
            accelerator_from_key_events(0x7B, false, false, false, false).as_deref(),
            Some("F12")
        );
        assert_eq!(
            accelerator_from_key_events(0x28, true, false, false, true).as_deref(),
            Some("Control+CommandOrControl+ArrowDown")
        );
    }

    #[test]
    fn accelerator_capture_ignores_modifier_keys() {
        for vk in [0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5] {
            assert_eq!(accelerator_from_key_events(vk, false, false, false, false), None);
        }
    }
}
