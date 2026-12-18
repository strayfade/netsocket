//! Windows toast notifications for the unpackaged overlay.
//!
//! Unpackaged Win32 apps cannot show WinRT toasts without an AppUserModelID
//! backed by a Start Menu shortcut carrying `System.AppUserModel.ID`. We create
//! that shortcut natively through `IShellLinkW` + `IPropertyStore`, register a
//! protocol handler under HKCU so clicks come back to us as
//! `netsocket-overlay://alert/<id>`, and archive each alert so the click can
//! look up the original content.

use crate::store::Store;
use std::time::{SystemTime, UNIX_EPOCH};

pub const APP_ID: &str = "com.netsocket.overlay";
pub const PROTOCOL_SCHEME: &str = "netsocket-overlay";
pub const TOAST_ACTIVATE_FLAG: &str = "--toast-activate";

const SHORTCUT_NAME: &str = "netsocket overlay.lnk";
const SHORTCUT_DESCRIPTION: &str = "netsocket overlay alerts";
const PROTOCOL_KEY: &str = r"Software\Classes\netsocket-overlay";
const PROTOCOL_COMMAND_KEY: &str = r"Software\Classes\netsocket-overlay\shell\open\command";
const STAMP_KEY: &str = r"Software\com.netsocket.overlay";
const STAMP_VALUE: &str = "toastRegistration";
const STAMP_VERSION: &str = "v1";
const ALERT_ARCHIVE_KEY: &str = "alertArchive";
const ALERT_ARCHIVE_MAX: usize = 20;
const PLAIN_TEXT_MAX_CHARS: usize = 900;

/// An alert archived so a toast click can recover its full content.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct StoredAlert {
    pub id: String,
    pub title: String,
    pub body: String,
    pub at: i64,
}

/// Build the protocol URI a toast launch attribute points at.
pub fn protocol_uri(alert_id: &str) -> String {
    format!(
        "{}://alert/{}",
        PROTOCOL_SCHEME,
        percent_encode(alert_id)
    )
}

/// Extract an alert id from a protocol URI, a `?id=` URI, or a raw id.
pub fn parse_activation_arg(arg: &str) -> Option<String> {
    let raw = arg.trim().trim_matches('"').trim();
    if raw.is_empty() {
        return None;
    }
    let scheme_prefix = format!("{}://", PROTOCOL_SCHEME);
    if raw.len() >= scheme_prefix.len()
        && raw[..scheme_prefix.len()].eq_ignore_ascii_case(&scheme_prefix)
    {
        let rest = &raw[scheme_prefix.len()..];
        if rest.len() < 5 || !rest[..5].eq_ignore_ascii_case("alert") {
            return None;
        }
        let tail = &rest[5..];
        let (path, query) = match tail.find('?') {
            Some(idx) => (&tail[..idx], Some(&tail[idx + 1..])),
            None => (tail, None),
        };
        if path.is_empty() || path == "/" {
            return query.and_then(|q| query_param(q, "id"));
        }
        let segment = path.strip_prefix('/')?;
        let segment = segment.split('#').next().unwrap_or(segment);
        let id = percent_decode(segment);
        if id.is_empty() {
            None
        } else {
            Some(id)
        }
    } else {
        let id = percent_decode(raw);
        if id.is_empty() {
            None
        } else {
            Some(id)
        }
    }
}

/// Find an activation id in the process arguments.
pub fn activation_id_from_env() -> Option<String> {
    activation_id_from_args(std::env::args().skip(1))
}

fn activation_id_from_args<I>(args: I) -> Option<String>
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = args.into_iter().collect();
    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        if arg == TOAST_ACTIVATE_FLAG {
            if let Some(next) = args.get(idx + 1) {
                if let Some(id) = parse_activation_arg(next) {
                    return Some(id);
                }
                idx += 2;
                continue;
            }
        } else if let Some(rest) = arg.strip_prefix("--toast-activate=") {
            if let Some(id) = parse_activation_arg(rest) {
                return Some(id);
            }
        } else if arg
            .get(..PROTOCOL_SCHEME.len() + 3)
            .map(|prefix| prefix.eq_ignore_ascii_case(&format!("{}://", PROTOCOL_SCHEME)))
            .unwrap_or(false)
        {
            if let Some(id) = parse_activation_arg(arg) {
                return Some(id);
            }
        }
        idx += 1;
    }
    None
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            let value = percent_decode(v);
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Convert a markdown alert body into a compact plain-text toast body.
pub fn plain_text(markdown: &str) -> String {
    let mut pieces: Vec<String> = Vec::new();
    let mut in_fence = false;
    for raw_line in markdown.lines() {
        let line = raw_line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        let text = if in_fence {
            strip_inline(raw_line)
        } else {
            strip_inline(&strip_line_markers(line))
        };
        let text = collapse_whitespace(&text);
        if !text.is_empty() {
            pieces.push(text);
        }
    }
    let combined = collapse_whitespace(&pieces.join(" "));
    truncate_chars(&combined, PLAIN_TEXT_MAX_CHARS)
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let prefix: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    let mut result = prefix.trim_end().to_string();
    result.push('\u{2026}');
    result
}

fn strip_line_markers(line: &str) -> String {
    let mut text = line.trim_start();
    // Blockquotes.
    while let Some(rest) = text.strip_prefix('>') {
        text = rest.trim_start();
    }
    // Thematic breaks.
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() >= 3 && compact.chars().all(|c| matches!(c, '-' | '*' | '_')) {
        return String::new();
    }
    // ATX headings.
    let hashes = text.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) {
        let rest = &text[hashes..];
        if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
            let mut body = rest.trim_start();
            if let Some(stripped) = body.trim_end_matches('#').strip_suffix(' ') {
                body = stripped.trim_end();
            }
            text = body;
        }
    }
    // Unordered bullets.
    let mut bullet = false;
    for marker in ["- ", "* ", "+ ", "\u{2022} "] {
        if let Some(rest) = text.strip_prefix(marker) {
            text = rest.trim_start();
            bullet = true;
            break;
        }
    }
    if !bullet && matches!(text, "-" | "*" | "+" | "\u{2022}") {
        text = "";
        bullet = true;
    }
    // Ordered list markers such as "1. " or "12) ".
    if !bullet {
        let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && digits <= 3 {
            let rest = &text[digits..];
            if rest.starts_with(". ") || rest.starts_with(") ") {
                text = rest[2..].trim_start();
            }
        }
    }
    text.to_string()
}

fn strip_inline(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '!' && i + 1 < chars.len() && chars[i + 1] == '[' {
            if let Some((label, next)) = parse_link(&chars, i + 1) {
                out.push_str(&strip_inline(&label));
                i = next;
                continue;
            }
        }
        if c == '[' {
            if let Some((label, next)) = parse_link(&chars, i) {
                out.push_str(&strip_inline(&label));
                i = next;
                continue;
            }
        }
        match c {
            '`' | '*' | '~' => {
                i += 1;
                continue;
            }
            '_' => {
                let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
                let next_alnum = i + 1 < chars.len() && chars[i + 1].is_alphanumeric();
                if prev_alnum && next_alnum {
                    out.push('_');
                }
                i += 1;
                continue;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Parse `[label](target)` starting at the `[` at `open`; returns label and the
/// index just past the closing `)`.
fn parse_link(chars: &[char], open: usize) -> Option<(String, usize)> {
    if chars.get(open) != Some(&'[') {
        return None;
    }
    let mut close = open + 1;
    let mut depth = 1usize;
    while close < chars.len() {
        match chars[close] {
            '\\' => close += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        close += 1;
    }
    if close >= chars.len() || chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let label: String = chars[open + 1..close].iter().collect();
    let mut end = close + 2;
    let mut parens = 1usize;
    while end < chars.len() {
        match chars[end] {
            '(' => parens += 1,
            ')' => {
                parens -= 1;
                if parens == 0 {
                    let next = end + 1;
                    return Some((label, next));
                }
            }
            _ => {}
        }
        end += 1;
    }
    None
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 cannot carry most control characters; drop them.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            _ => out.push(c),
        }
    }
    out
}

fn toast_xml(title: &str, body: &str, launch_uri: &str) -> String {
    format!(
        "<toast activationType=\"protocol\" launch=\"{}\"><visual><binding template=\"ToastText02\"><text id=\"1\">{}</text><text id=\"2\">{}</text></binding></visual></toast>",
        xml_escape(launch_uri),
        xml_escape(title),
        xml_escape(body)
    )
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn archive_push(mut list: Vec<StoredAlert>, alert: StoredAlert) -> Vec<StoredAlert> {
    list.retain(|existing| existing.id != alert.id);
    list.insert(0, alert);
    list.truncate(ALERT_ARCHIVE_MAX);
    list
}

/// Archive an alert, keeping the newest 20.
pub fn store_alert(store: &Store, alert: StoredAlert) -> Result<(), String> {
    let existing: Vec<StoredAlert> = store
        .get_value(ALERT_ARCHIVE_KEY)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let next = archive_push(existing, alert);
    let value = serde_json::to_value(next).map_err(|e| e.to_string())?;
    store.set_value(ALERT_ARCHIVE_KEY, value)
}

/// Look up an archived alert by id.
pub fn load_alert(store: &Store, id: &str) -> Option<StoredAlert> {
    let list: Vec<StoredAlert> = store
        .get_value(ALERT_ARCHIVE_KEY)
        .and_then(|value| serde_json::from_value(value).ok())?;
    list.into_iter().find(|alert| alert.id == id)
}

/// Convert, archive, and show a toast for an alert.
pub fn show_alert(
    store: &Store,
    alert_id: &str,
    title: &str,
    markdown_body: &str,
) -> Result<(), String> {
    let id = alert_id.trim();
    if id.is_empty() {
        return Err("alert id is empty".to_string());
    }
    let plain = plain_text(markdown_body);
    let clean_title = plain_text(title);
    let clean_title = if clean_title.is_empty() {
        "netsocket overlay".to_string()
    } else {
        clean_title
    };
    let alert = StoredAlert {
        id: id.to_string(),
        title: clean_title.clone(),
        body: plain.clone(),
        at: now_unix(),
    };
    store_alert(store, alert)?;
    show_toast(&clean_title, &plain, &protocol_uri(id))
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows::core::{
        GUID, HSTRING, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PROPVARIANT,
    };
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager,
    };
    use windows::Win32::Foundation::{BOOL, ERROR_SUCCESS};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, REG_SZ, REG_VALUE_TYPE,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    // IPropertyStore lives in Win32::UI::Shell::PropertiesSystem, whose feature
    // is not enabled in Cargo.toml. The interface is tiny (IUnknown + 5 slots),
    // so declare just the vtable we call instead of adding a feature dependency.
    #[repr(C)]
    struct PropertyKey {
        fmtid: GUID,
        pid: u32,
    }

    #[repr(transparent)]
    #[derive(Clone, PartialEq, Eq)]
    struct IPropertyStore(IUnknown);

    unsafe impl Interface for IPropertyStore {
        type Vtable = IPropertyStoreVtbl;
        const IID: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1d4447ba);
    }

    #[repr(C)]
    struct IPropertyStoreVtbl {
        base__: IUnknown_Vtbl,
        get_count: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32) -> windows::core::HRESULT,
        get_at: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            u32,
            *mut PropertyKey,
        ) -> windows::core::HRESULT,
        get_value: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *const PropertyKey,
            *mut core::ffi::c_void,
        ) -> windows::core::HRESULT,
        set_value: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *const PropertyKey,
            *const PROPVARIANT,
        ) -> windows::core::HRESULT,
        commit: unsafe extern "system" fn(*mut core::ffi::c_void) -> windows::core::HRESULT,
    }

    // PKEY_AppUserModel_ID = {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, 5
    const PKEY_APP_USER_MODEL_ID: PropertyKey = PropertyKey {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };

    struct CoGuard {
        uninit: bool,
    }

    impl Drop for CoGuard {
        fn drop(&mut self) {
            if self.uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn wide_str(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_os(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn shortcut_path() -> Result<PathBuf, String> {
        let appdata = std::env::var("APPDATA").map_err(|_| "APPDATA is not set".to_string())?;
        Ok(PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join(SHORTCUT_NAME))
    }

    unsafe fn reg_get_string(subkey: &str, name: &str) -> Option<String> {
        let sub = wide_str(subkey);
        let mut hkey = HKEY(std::ptr::null_mut());
        let err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        );
        if err != ERROR_SUCCESS {
            return None;
        }
        let value_name = wide_str(name);
        let result = (|| {
            let mut ty: REG_VALUE_TYPE = REG_SZ;
            let mut size = 0u32;
            let err = RegQueryValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut size),
            );
            if err != ERROR_SUCCESS || ty != REG_SZ || size == 0 {
                return None;
            }
            let mut buf = vec![0u8; size as usize];
            let err = RegQueryValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr()),
                Some(&mut size),
            );
            if err != ERROR_SUCCESS {
                return None;
            }
            buf.truncate(size as usize);
            let units: Vec<u16> = buf
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|&unit| unit != 0)
                .collect();
            Some(String::from_utf16_lossy(&units))
        })();
        let _ = RegCloseKey(hkey);
        result
    }

    unsafe fn reg_set_string(subkey: &str, name: &str, value: &str) -> Result<(), String> {
        let sub = wide_str(subkey);
        let mut hkey = HKEY(std::ptr::null_mut());
        // RegCreateKeyW is the ungated variant (RegCreateKeyExW needs the
        // Win32_Security feature for SECURITY_ATTRIBUTES); HKCU needs no ACL.
        let err = RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), &mut hkey);
        if err != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyW({subkey}) failed: {}", err.0));
        }
        let value_name = wide_str(name);
        let data = wide_str(value);
        let bytes: Vec<u8> = data.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        let err = RegSetValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            0,
            REG_SZ,
            Some(&bytes),
        );
        let _ = RegCloseKey(hkey);
        if err != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW({subkey}\\{name}) failed: {}", err.0));
        }
        Ok(())
    }

    unsafe fn reg_ensure_string(subkey: &str, name: &str, value: &str) -> Result<(), String> {
        if reg_get_string(subkey, name).as_deref() == Some(value) {
            return Ok(());
        }
        reg_set_string(subkey, name, value)
    }

    unsafe fn set_app_user_model_id(link: &IShellLinkW, app_id: &str) -> Result<(), String> {
        let store = Interface::cast::<IPropertyStore>(link)
            .map_err(|e| format!("QueryInterface(IPropertyStore): {e}"))?;
        let value = PROPVARIANT::from(app_id);
        let vtbl = Interface::vtable(&store);
        let raw = Interface::as_raw(&store);
        (vtbl.set_value)(raw, &PKEY_APP_USER_MODEL_ID, &value)
            .ok()
            .map_err(|e| format!("IPropertyStore::SetValue(AppUserModel.ID): {e}"))?;
        (vtbl.commit)(raw)
            .ok()
            .map_err(|e| format!("IPropertyStore::Commit: {e}"))?;
        Ok(())
    }

    fn create_shortcut(lnk_path: &Path, exe: &Path, work_dir: &Path) -> Result<(), String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let _co_guard = CoGuard { uninit: hr.0 == 0 };
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None::<&IUnknown>, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance(ShellLink): {e}"))?;
            let exe_w = wide_os(exe.as_os_str());
            let dir_w = wide_os(work_dir.as_os_str());
            let desc_w = wide_str(SHORTCUT_DESCRIPTION);
            link.SetPath(PCWSTR(exe_w.as_ptr()))
                .map_err(|e| format!("IShellLinkW::SetPath: {e}"))?;
            link.SetDescription(PCWSTR(desc_w.as_ptr()))
                .map_err(|e| format!("IShellLinkW::SetDescription: {e}"))?;
            link.SetIconLocation(PCWSTR(exe_w.as_ptr()), 0)
                .map_err(|e| format!("IShellLinkW::SetIconLocation: {e}"))?;
            link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))
                .map_err(|e| format!("IShellLinkW::SetWorkingDirectory: {e}"))?;
            set_app_user_model_id(&link, APP_ID)?;
            let file = Interface::cast::<IPersistFile>(&link)
                .map_err(|e| format!("QueryInterface(IPersistFile): {e}"))?;
            let lnk_w = wide_os(lnk_path.as_os_str());
            file.Save(PCWSTR(lnk_w.as_ptr()), BOOL(1))
                .map_err(|e| format!("IPersistFile::Save: {e}"))?;
            Ok(())
        }
    }

    pub(super) fn ensure_registration() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let exe_str = exe.to_string_lossy().to_string();
        let command = format!("\"{}\" {} \"%1\"", exe_str, TOAST_ACTIVATE_FLAG);
        unsafe {
            reg_ensure_string(PROTOCOL_KEY, "", &format!("URL:{} Protocol", PROTOCOL_SCHEME))?;
            reg_ensure_string(PROTOCOL_KEY, "URL Protocol", "")?;
            reg_ensure_string(PROTOCOL_COMMAND_KEY, "", &command)?;
        }
        let lnk = shortcut_path()?;
        let stamp = format!("{STAMP_VERSION}|{APP_ID}|{exe_str}");
        let current = unsafe {
            reg_get_string(STAMP_KEY, STAMP_VALUE).as_deref() == Some(stamp.as_str())
        };
        if current && lnk.is_file() {
            return Ok(());
        }
        if let Some(parent) = lnk.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create Start Menu folder: {e}"))?;
        }
        let work_dir = exe.parent().unwrap_or_else(|| Path::new(""));
        create_shortcut(&lnk, &exe, work_dir)?;
        unsafe { reg_set_string(STAMP_KEY, STAMP_VALUE, &stamp)? };
        Ok(())
    }

    pub(super) fn show_toast(title: &str, body: &str, launch_uri: &str) -> Result<(), String> {
        let xml = toast_xml(title, body, launch_uri);
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
            .map_err(|e| format!("CreateToastNotifierWithId: {e}"))?;
        if let Ok(setting) = notifier.Setting() {
            if setting.0 != NotificationSetting::Enabled.0 {
                return Err(format!(
                    "Windows notifications are disabled for {APP_ID} ({setting:?})"
                ));
            }
        }
        let doc = XmlDocument::new().map_err(|e| format!("XmlDocument: {e}"))?;
        doc.LoadXml(&HSTRING::from(xml))
            .map_err(|e| format!("XmlDocument::LoadXml: {e}"))?;
        let toast = ToastNotification::CreateToastNotification(&doc)
            .map_err(|e| format!("CreateToastNotification: {e}"))?;
        notifier
            .Show(&toast)
            .map_err(|e| format!("ToastNotifier::Show: {e}"))?;
        Ok(())
    }
}

/// Register the protocol handler and the Start Menu shortcut for toasts.
/// Cheap when everything already matches (only registry reads).
pub fn ensure_registration() -> Result<(), String> {
    #[cfg(windows)]
    {
        win::ensure_registration()
    }
    #[cfg(not(windows))]
    {
        Err("Windows only".to_string())
    }
}

#[cfg(windows)]
fn show_toast(title: &str, body: &str, launch_uri: &str) -> Result<(), String> {
    win::show_toast(title, body, launch_uri)
}

#[cfg(not(windows))]
fn show_toast(_title: &str, _body: &str, _launch_uri: &str) -> Result<(), String> {
    Err("Windows only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_strips_markdown_and_collapses() {
        let md = "# Heading\n\n> quoted **bold** and _italic_ with `code`\n\n- first [link](https://example.com)\n- second item\n\n```\nfn main() {}\n```\n\n1. ordered";
        let text = plain_text(md);
        assert_eq!(
            text,
            "Heading quoted bold and italic with code first link second item fn main() {} ordered"
        );
        assert!(!text.contains('#'));
        assert!(!text.contains('`'));
        assert!(!text.contains("https://"));
    }

    #[test]
    fn plain_text_keeps_snake_case_and_caps_utf8() {
        assert_eq!(plain_text("use snake_case_name here"), "use snake_case_name here");
        let long = "\u{e9}\u{1f600}".repeat(800);
        let text = plain_text(&long);
        assert_eq!(text.chars().count(), PLAIN_TEXT_MAX_CHARS);
        assert!(text.ends_with('\u{2026}'));
        assert!(text.is_char_boundary(text.len() - '\u{2026}'.len_utf8()));
    }

    #[test]
    fn plain_text_handles_images_and_escapes() {
        assert_eq!(
            plain_text("![alt text](https://x/y.png) and \\*literal\\*"),
            "alt text and *literal*"
        );
    }

    #[test]
    fn uri_roundtrips_special_ids() {
        for id in [
            "simple-123",
            "with space",
            "slash/and?query&more",
            "\u{e9}\u{1f600}",
            "100%",
        ] {
            let uri = protocol_uri(id);
            assert!(uri.starts_with("netsocket-overlay://alert/"));
            assert_eq!(parse_activation_arg(&uri).as_deref(), Some(id));
            assert_eq!(parse_activation_arg(&format!("\"{uri}\"")).as_deref(), Some(id));
        }
        assert_eq!(protocol_uri("a b"), "netsocket-overlay://alert/a%20b");
        assert_eq!(protocol_uri("a/b"), "netsocket-overlay://alert/a%2Fb");
    }

    #[test]
    fn parses_query_form_and_raw_ids() {
        assert_eq!(
            parse_activation_arg("netsocket-overlay://alert/?id=abc%20123").as_deref(),
            Some("abc 123")
        );
        assert_eq!(
            parse_activation_arg("NETSOCKET-OVERLAY://ALERT?id=x%2Fy").as_deref(),
            Some("x/y")
        );
        assert_eq!(parse_activation_arg("raw id").as_deref(), Some("raw id"));
        assert_eq!(parse_activation_arg("raw%20id").as_deref(), Some("raw id"));
        assert_eq!(parse_activation_arg(""), None);
        assert_eq!(parse_activation_arg("netsocket-overlay://alert/"), None);
        assert_eq!(parse_activation_arg("netsocket-overlay://other/x"), None);
    }

    #[test]
    fn scans_argument_list() {
        let args = vec![
            "--flag".to_string(),
            "--toast-activate".to_string(),
            "netsocket-overlay://alert/abc%201".to_string(),
        ];
        assert_eq!(activation_id_from_args(args).as_deref(), Some("abc 1"));
        let args = vec!["netsocket-overlay://alert/xyz".to_string()];
        assert_eq!(activation_id_from_args(args).as_deref(), Some("xyz"));
        let args = vec!["--toast-activate".to_string(), "raw-id".to_string()];
        assert_eq!(activation_id_from_args(args).as_deref(), Some("raw-id"));
        let args = vec!["--toast-activate=nope".to_string()];
        assert_eq!(activation_id_from_args(args).as_deref(), Some("nope"));
        assert_eq!(activation_id_from_args(vec!["--other".to_string()]), None);
    }

    #[test]
    fn archive_keeps_newest_twenty_and_dedupes() {
        let make = |n: u32| StoredAlert {
            id: format!("id-{n}"),
            title: format!("title {n}"),
            body: format!("body {n}"),
            at: n as i64,
        };
        let mut list = Vec::new();
        for n in 0..25 {
            list = archive_push(list, make(n));
        }
        assert_eq!(list.len(), ALERT_ARCHIVE_MAX);
        assert_eq!(list.first().unwrap().id, "id-24");
        assert_eq!(list.last().unwrap().id, "id-5");
        assert!(list.iter().all(|a| a.id != "id-4"));
        // Re-storing an existing id moves it to the front without duplicating.
        let list = archive_push(list, make(10));
        assert_eq!(list.len(), ALERT_ARCHIVE_MAX);
        assert_eq!(list.first().unwrap().id, "id-10");
        assert_eq!(list.iter().filter(|a| a.id == "id-10").count(), 1);
    }

    #[test]
    fn toast_xml_has_protocol_activation_and_escapes() {
        let uri = protocol_uri("my alert");
        let xml = toast_xml("A & B", "<tag>", &uri);
        assert!(xml.contains("activationType=\"protocol\""));
        assert!(xml.contains("launch=\"netsocket-overlay://alert/my%20alert\""));
        assert!(xml.contains("ToastText02"));
        assert!(xml.contains("<text id=\"1\">A &amp; B</text>"));
        assert!(xml.contains("<text id=\"2\">&lt;tag&gt;</text>"));
    }
}
