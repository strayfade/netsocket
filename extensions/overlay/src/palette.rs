use crate::config::Settings;
use crate::store::Store;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RESULT_LIMIT: usize = 8;
const FILE_LIMIT: usize = 4000;
const FILE_DEPTH: usize = 4;
const HISTORY_LIMIT: usize = 50;
const HISTORY_KEY: &str = "paletteHistory";
const REFRESH_INTERVAL: Duration = Duration::from_secs(120);
const WINDOW_REFRESH_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub action: serde_json::Value,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaletteAction {
    Slash { name: String },
    Ask { text: String },
    Notice { text: String },
    Copy { text: String },
    Open { url: String },
    Invoke {
        invoke: String,
        target: String,
        elevated: bool,
    },
}

#[derive(Clone, Debug)]
pub struct PaletteResult {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub category: String,
    pub score: i32,
    pub direct: bool,
    pub confirm: bool,
    pub action: PaletteAction,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub target: String,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileHit {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WindowHit {
    pub hwnd: String,
    pub title: String,
}

struct PaletteCache {
    apps: Vec<AppEntry>,
    files: Vec<FileHit>,
    windows: Vec<WindowHit>,
}

struct Inner {
    cache: Mutex<PaletteCache>,
    started: AtomicBool,
}

#[derive(Clone)]
pub struct PaletteHandle {
    store: Store,
    inner: Arc<Inner>,
}

impl PaletteHandle {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            inner: Arc::new(Inner {
                cache: Mutex::new(PaletteCache {
                    apps: Vec::new(),
                    files: Vec::new(),
                    windows: Vec::new(),
                }),
                started: AtomicBool::new(false),
            }),
        }
    }

    pub fn start_background_refresh(&self) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }

        let apps_inner = self.inner.clone();
        let _ = std::thread::Builder::new()
            .name("palette-index".to_string())
            .spawn(move || loop {
                let apps = collect_apps();
                let files = collect_files();
                {
                    let mut cache = apps_inner.cache.lock();
                    cache.apps = apps;
                    cache.files = files;
                }
                std::thread::sleep(REFRESH_INTERVAL);
            });

        let windows_inner = self.inner.clone();
        let _ = std::thread::Builder::new()
            .name("palette-windows".to_string())
            .spawn(move || loop {
                let windows = collect_windows();
                windows_inner.cache.lock().windows = windows;
                std::thread::sleep(WINDOW_REFRESH_INTERVAL);
            });
    }

    pub fn query(&self, query: &str, settings: &Settings) -> Vec<PaletteResult> {
        let (apps, files, windows) = {
            let cache = self.inner.cache.lock();
            (cache.apps.clone(), cache.files.clone(), cache.windows.clone())
        };
        rank_palette(
            query,
            &settings.searchEngine,
            &apps,
            &windows,
            &files,
            now_millis(),
        )
    }

    pub fn record_history(&self, entry: HistoryEntry) -> Result<(), String> {
        let current = self.history();
        let next = push_history(current, entry);
        let value = serde_json::to_value(&next).map_err(|error| error.to_string())?;
        self.store.set_value(HISTORY_KEY, value)
    }

    pub fn history(&self) -> Vec<HistoryEntry> {
        self.store
            .get_value(HISTORY_KEY)
            .and_then(|value| serde_json::from_value::<Vec<HistoryEntry>>(value).ok())
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Scoring and ranking
// ---------------------------------------------------------------------------

pub fn normalize_query(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn score_text(query: &str, target: &str) -> i32 {
    let q = normalize_query(query);
    let t = normalize_query(target);
    if q.is_empty() || t.is_empty() {
        return 0;
    }
    if t == q {
        return 1000;
    }
    if t.starts_with(&q) {
        return 800;
    }
    if t.contains(&q) {
        return 500;
    }

    let q_chars: Vec<char> = q.chars().collect();
    let mut index = 0usize;
    let mut gaps = 0i32;
    for ch in t.chars() {
        if index < q_chars.len() && ch == q_chars[index] {
            index += 1;
        } else if index > 0 {
            gaps += 1;
        }
        if index >= q_chars.len() {
            break;
        }
    }
    if index == q_chars.len() {
        (200 - gaps).max(1)
    } else {
        0
    }
}

fn ask_result(query: &str) -> PaletteResult {
    let text = query.trim().to_string();
    PaletteResult {
        id: "ask".to_string(),
        title: "Ask netsocket".to_string(),
        subtitle: text.clone(),
        category: "Ask".to_string(),
        score: 160,
        direct: false,
        confirm: false,
        action: PaletteAction::Ask { text },
    }
}

#[derive(Clone, Copy)]
struct SlashCommand {
    name: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
}

const SLASH_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/settings",
        aliases: &["/config", "/prefs"],
        description: "Open overlay settings",
    },
    SlashCommand {
        name: "/otp",
        aliases: &["/auth", "/codes"],
        description: "Show authenticator OTP codes",
    },
    SlashCommand {
        name: "/clear",
        aliases: &["/cls", "/reset"],
        description: "Close all response panels and reset the command position",
    },
    SlashCommand {
        name: "/cancel",
        aliases: &["/stop"],
        description: "Stop the running query",
    },
];

fn command_names(command: &SlashCommand) -> Vec<String> {
    let mut names = vec![command.name.to_lowercase()];
    for alias in command.aliases {
        names.push(alias.to_lowercase());
    }
    names
}

fn match_slash_command(text: &str) -> Option<&'static SlashCommand> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let token = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    SLASH_COMMANDS
        .iter()
        .find(|command| command_names(command).iter().any(|name| *name == token))
}

fn suggest_slash_commands(text: &str) -> Vec<&'static SlashCommand> {
    if !text.starts_with('/') || text.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let token = text.to_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|command| command_names(command).iter().any(|name| name.starts_with(&token)))
        .collect()
}

fn unknown_slash_help() -> String {
    let names = SLASH_COMMANDS
        .iter()
        .map(|command| command.name)
        .collect::<Vec<_>>()
        .join(", ");
    format!("Unknown slash command. Available: {names}")
}

fn slash_results(text: &str) -> Option<Vec<PaletteResult>> {
    if !text.trim().starts_with('/') {
        return None;
    }
    let trimmed = text.trim();
    let suggestions = suggest_slash_commands(trimmed);
    if !suggestions.is_empty() {
        return Some(
            suggestions
                .into_iter()
                .enumerate()
                .map(|(index, command)| PaletteResult {
                    id: format!("slash:{}", command.name),
                    title: command.name.to_string(),
                    subtitle: command.description.to_string(),
                    category: "Command".to_string(),
                    score: 2000 - index as i32,
                    direct: index == 0,
                    confirm: false,
                    action: PaletteAction::Slash {
                        name: command.name.to_string(),
                    },
                })
                .collect(),
        );
    }
    if let Some(matched) = match_slash_command(trimmed) {
        return Some(vec![PaletteResult {
            id: format!("slash:{}", matched.name),
            title: matched.name.to_string(),
            subtitle: matched.description.to_string(),
            category: "Command".to_string(),
            score: 2000,
            direct: true,
            confirm: false,
            action: PaletteAction::Slash {
                name: matched.name.to_string(),
            },
        }]);
    }
    let help = unknown_slash_help();
    Some(vec![PaletteResult {
        id: "slash:unknown".to_string(),
        title: "Unknown command".to_string(),
        subtitle: help.clone(),
        category: "Command".to_string(),
        score: 2000,
        direct: true,
        confirm: false,
        action: PaletteAction::Notice { text: help },
    }])
}

fn shell_results(trimmed: &str) -> Option<Vec<PaletteResult>> {
    if !trimmed.starts_with('>') {
        return None;
    }
    let command = trimmed[1..].trim();
    if command.is_empty() {
        return Some(vec![PaletteResult {
            id: "shell:hint".to_string(),
            title: "Run a command".to_string(),
            subtitle: "Type a command after >".to_string(),
            category: "Shell".to_string(),
            score: 2000,
            direct: false,
            confirm: false,
            action: PaletteAction::Notice {
                text: "Type a command after >".to_string(),
            },
        }]);
    }
    Some(vec![
        PaletteResult {
            id: "shell:run".to_string(),
            title: command.to_string(),
            subtitle: "Run command".to_string(),
            category: "Shell".to_string(),
            score: 2000,
            direct: true,
            confirm: false,
            action: PaletteAction::Invoke {
                invoke: "shell".to_string(),
                target: command.to_string(),
                elevated: false,
            },
        },
        PaletteResult {
            id: "shell:admin".to_string(),
            title: command.to_string(),
            subtitle: "Run as administrator".to_string(),
            category: "Shell".to_string(),
            score: 1900,
            direct: false,
            confirm: false,
            action: PaletteAction::Invoke {
                invoke: "shell".to_string(),
                target: command.to_string(),
                elevated: true,
            },
        },
    ])
}

fn window_results(trimmed: &str, windows: &[WindowHit]) -> Option<Vec<PaletteResult>> {
    if !trimmed.starts_with('<') {
        return None;
    }
    let text = trimmed[1..].trim();
    let mut ranked: Vec<(&WindowHit, i32)> = windows
        .iter()
        .map(|item| {
            let score = if text.is_empty() {
                700
            } else {
                score_text(text, &item.title)
            };
            (item, score)
        })
        .filter(|(_, score)| *score > 0)
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    ranked.truncate(6);
    if ranked.is_empty() {
        return Some(vec![PaletteResult {
            id: "windows:empty".to_string(),
            title: "No matching windows".to_string(),
            subtitle: if text.is_empty() {
                "Nothing is open".to_string()
            } else {
                text.to_string()
            },
            category: "Windows".to_string(),
            score: 2000,
            direct: false,
            confirm: false,
            action: PaletteAction::Notice {
                text: "No matching windows".to_string(),
            },
        }]);
    }
    Some(
        ranked
            .into_iter()
            .enumerate()
            .map(|(index, (item, score))| PaletteResult {
                id: format!("window:{}", item.hwnd),
                title: item.title.clone(),
                subtitle: "Switch to window".to_string(),
                category: "Windows".to_string(),
                score: 1800 + score,
                direct: index == 0,
                confirm: false,
                action: PaletteAction::Invoke {
                    invoke: "focus-window".to_string(),
                    target: item.hwnd.clone(),
                    elevated: false,
                },
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// Settings catalog
// ---------------------------------------------------------------------------

pub const SETTINGS_PAGES: &[(&str, &str)] = &[
    ("Windows Settings", "ms-settings:"),
    ("Display", "ms-settings:display"),
    ("Night light", "ms-settings:nightlight"),
    ("Sound", "ms-settings:sound"),
    ("Notifications", "ms-settings:notifications"),
    ("Focus assist", "ms-settings:quiethours"),
    ("Power and sleep", "ms-settings:powersleep"),
    ("Storage", "ms-settings:storagesense"),
    ("About", "ms-settings:about"),
    ("Bluetooth", "ms-settings:bluetooth"),
    ("Printers and scanners", "ms-settings:printers"),
    ("Mouse", "ms-settings:mousetouchpad"),
    ("Touchpad", "ms-settings:devices-touchpad"),
    ("USB", "ms-settings:usb"),
    ("Wi-Fi", "ms-settings:network-wifi"),
    ("Ethernet", "ms-settings:network-ethernet"),
    ("VPN", "ms-settings:network-vpn"),
    ("Airplane mode", "ms-settings:network-airplanemode"),
    ("Mobile hotspot", "ms-settings:network-mobilehotspot"),
    ("Proxy", "ms-settings:network-proxy"),
    ("Installed apps", "ms-settings:appsfeatures"),
    ("Default apps", "ms-settings:defaultapps"),
    ("Startup apps", "ms-settings:startupapps"),
    ("Optional features", "ms-settings:optionalfeatures"),
    ("Date and time", "ms-settings:dateandtime"),
    ("Language and region", "ms-settings:regionlanguage"),
    ("Windows Update", "ms-settings:windowsupdate"),
    ("Windows Security", "ms-settings:windowsdefender"),
    ("Backup", "ms-settings:backup"),
    ("Recovery", "ms-settings:recovery"),
    ("Activation", "ms-settings:activation"),
    ("For developers", "ms-settings:developers"),
    ("Personalization", "ms-settings:personalization"),
    ("Background", "ms-settings:personalization-background"),
    ("Colors", "ms-settings:colors"),
    ("Lock screen", "ms-settings:lockscreen"),
    ("Themes", "ms-settings:themes"),
    ("Fonts", "ms-settings:fonts"),
    ("Start", "ms-settings:personalization-start"),
    ("Taskbar", "ms-settings:taskbar"),
    ("Your info", "ms-settings:yourinfo"),
    ("Email and accounts", "ms-settings:emailandaccounts"),
    ("Sign-in options", "ms-settings:signinoptions"),
    ("Game bar", "ms-settings:gaming-gamebar"),
    ("Game mode", "ms-settings:gaming-gamemode"),
    ("Accessibility", "ms-settings:easeofaccess"),
    ("Multitasking", "ms-settings:multitasking"),
    ("Clipboard", "ms-settings:clipboard"),
    ("Remote desktop", "ms-settings:remotedesktop"),
    ("Privacy", "ms-settings:privacy"),
    ("Camera privacy", "ms-settings:privacy-webcam"),
    ("Microphone privacy", "ms-settings:privacy-microphone"),
    ("Location privacy", "ms-settings:privacy-location"),
];

const POPULAR_SETTINGS: &[&str] = &[
    "Display",
    "Wi-Fi",
    "Bluetooth",
    "Windows Update",
    "About",
    "Sound",
];

fn settings_page_result(name: &str, uri: &str, score: i32, direct: bool) -> PaletteResult {
    PaletteResult {
        id: format!("settings:{uri}"),
        title: name.to_string(),
        subtitle: "Open settings".to_string(),
        category: "Settings".to_string(),
        score,
        direct,
        confirm: false,
        action: PaletteAction::Invoke {
            invoke: "open-uri".to_string(),
            target: uri.to_string(),
            elevated: false,
        },
    }
}

fn settings_results(query: &str) -> Vec<PaletteResult> {
    let raw = query.trim();
    let prefixed = raw.starts_with('$');
    let text = if prefixed { raw[1..].trim() } else { raw };
    if !prefixed && text.is_empty() {
        return Vec::new();
    }

    if prefixed && text.is_empty() {
        return POPULAR_SETTINGS
            .iter()
            .enumerate()
            .filter_map(|(index, name)| {
                SETTINGS_PAGES
                    .iter()
                    .find(|(page_name, _)| page_name == name)
                    .map(|(page_name, uri)| {
                        settings_page_result(page_name, uri, 900 - index as i32, index == 0)
                    })
            })
            .collect();
    }

    let mut ranked: Vec<(&str, &str, i32)> = SETTINGS_PAGES
        .iter()
        .map(|(name, uri)| (*name, *uri, score_text(text, name)))
        .filter(|(_, _, score)| *score > 0)
        .collect();
    ranked.sort_by(|a, b| b.2.cmp(&a.2));
    ranked.truncate(6);

    let text_len = text.chars().count() as i32;
    ranked
        .iter()
        .enumerate()
        .map(|(index, (name, uri, score))| {
            let direct = if prefixed {
                index == 0
            } else {
                *score >= 1000 || (*score >= 800 && text_len >= 4 && index == 0)
            };
            settings_page_result(name, uri, 1500 + *score, direct && index == 0)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// System actions
// ---------------------------------------------------------------------------

struct SystemAction {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    aliases: &'static [&'static str],
    confirm: bool,
}

const SYSTEM_ACTIONS: &[SystemAction] = &[
    SystemAction {
        id: "lock",
        title: "Lock",
        subtitle: "Lock this PC",
        aliases: &["lock", "lock pc", "lock computer"],
        confirm: false,
    },
    SystemAction {
        id: "sleep",
        title: "Sleep",
        subtitle: "Sleep this PC",
        aliases: &["sleep", "suspend"],
        confirm: false,
    },
    SystemAction {
        id: "hibernate",
        title: "Hibernate",
        subtitle: "Hibernate this PC",
        aliases: &["hibernate"],
        confirm: false,
    },
    SystemAction {
        id: "taskmgr",
        title: "Task Manager",
        subtitle: "Open Task Manager",
        aliases: &["task manager", "taskmgr"],
        confirm: false,
    },
    SystemAction {
        id: "settings",
        title: "Windows Settings",
        subtitle: "Open Settings",
        aliases: &["settings", "windows settings"],
        confirm: false,
    },
    SystemAction {
        id: "shutdown",
        title: "Shut down",
        subtitle: "Press Enter again to shut down",
        aliases: &["shutdown", "shut down", "power off"],
        confirm: true,
    },
    SystemAction {
        id: "restart",
        title: "Restart",
        subtitle: "Press Enter again to restart",
        aliases: &["restart", "reboot"],
        confirm: true,
    },
    SystemAction {
        id: "signout",
        title: "Sign out",
        subtitle: "Press Enter again to sign out",
        aliases: &["sign out", "log off", "logoff", "signout"],
        confirm: true,
    },
    SystemAction {
        id: "recycle",
        title: "Empty Recycle Bin",
        subtitle: "Press Enter again to empty the recycle bin",
        aliases: &["empty recycle bin", "empty trash", "recycle bin"],
        confirm: true,
    },
];

fn system_results(query: &str) -> Vec<PaletteResult> {
    let text = query.trim();
    if text.chars().count() < 2 {
        return Vec::new();
    }
    let text_len = text.chars().count();
    let mut results: Vec<PaletteResult> = SYSTEM_ACTIONS
        .iter()
        .filter_map(|action| {
            let mut labels: Vec<&str> = Vec::with_capacity(action.aliases.len() + 1);
            labels.push(action.title);
            labels.extend_from_slice(action.aliases);
            let score = labels
                .iter()
                .map(|label| score_text(text, label))
                .max()
                .unwrap_or(0);
            let exact = labels.iter().any(|label| score_text(text, label) >= 1000);
            let direct = (exact || (score >= 800 && text_len >= 4)) && score >= 800;
            if score >= 800 {
                Some(PaletteResult {
                    id: format!("system:{}", action.id),
                    title: action.title.to_string(),
                    subtitle: action.subtitle.to_string(),
                    category: "System".to_string(),
                    score: 1600 + score,
                    direct,
                    confirm: action.confirm,
                    action: PaletteAction::Invoke {
                        invoke: "system".to_string(),
                        target: action.id.to_string(),
                        elevated: false,
                    },
                })
            } else {
                None
            }
        })
        .collect();
    results.sort_by(|a, b| b.score.cmp(&a.score));
    results
}

// ---------------------------------------------------------------------------
// Instant results: URL, path, web, calculator, units, time
// ---------------------------------------------------------------------------

fn normalize_search_engine(value: &str) -> &'static str {
    match value.trim().to_lowercase().as_str() {
        "bing" => "bing",
        "duckduckgo" => "duckduckgo",
        _ => "google",
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~' | '!' | '*' | '\'' | '(' | ')') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

pub fn web_search_url(engine: &str, query: &str) -> String {
    let encoded = percent_encode(query.trim());
    match normalize_search_engine(engine) {
        "bing" => format!("https://www.bing.com/search?q={encoded}"),
        "duckduckgo" => format!("https://duckduckgo.com/?q={encoded}"),
        _ => format!("https://www.google.com/search?q={encoded}"),
    }
}

fn url_result(query: &str) -> Option<PaletteResult> {
    let text = query.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = text.to_lowercase();
    let url = if lower.starts_with("http://") || lower.starts_with("https://") {
        text.to_string()
    } else if lower.starts_with("www.") {
        format!("https://{text}")
    } else {
        return None;
    };
    Some(PaletteResult {
        id: "url".to_string(),
        title: text.to_string(),
        subtitle: "Open link".to_string(),
        category: "Web".to_string(),
        score: 2100,
        direct: true,
        confirm: false,
        action: PaletteAction::Open { url },
    })
}

fn path_result(query: &str) -> Option<PaletteResult> {
    let text = query.trim();
    let bytes = text.as_bytes();
    let drive_path = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\';
    if !drive_path && !text.starts_with(r"\\") {
        return None;
    }
    Some(PaletteResult {
        id: "path".to_string(),
        title: text.to_string(),
        subtitle: "Open path".to_string(),
        category: "Files".to_string(),
        score: 2100,
        direct: true,
        confirm: false,
        action: PaletteAction::Invoke {
            invoke: "open-file".to_string(),
            target: text.to_string(),
            elevated: false,
        },
    })
}

fn web_search_result(query: &str, search_engine: &str) -> Option<PaletteResult> {
    let text = query.trim();
    if text.is_empty() {
        return None;
    }
    Some(PaletteResult {
        id: "web".to_string(),
        title: "Search the web".to_string(),
        subtitle: text.to_string(),
        category: "Web".to_string(),
        score: 140,
        direct: false,
        confirm: false,
        action: PaletteAction::Open {
            url: web_search_url(search_engine, text),
        },
    })
}

// --- Calculator -------------------------------------------------------------

fn preprocess_calc(input: &str) -> String {
    let mut replaced = String::with_capacity(input.len());
    for ch in input.trim().chars() {
        match ch {
            'π' => replaced.push_str("pi"),
            '×' => replaced.push('*'),
            '÷' => replaced.push('/'),
            other => replaced.push(other),
        }
    }

    // Replace "N% of " (case-insensitive) with "(N/100)*".
    let chars: Vec<char> = replaced.chars().collect();
    let lower: String = replaced.to_lowercase();
    let lower_chars: Vec<char> = lower.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        // Try to match a number at i.
        let mut j = i;
        if j < chars.len() && lower_chars[j].is_ascii_digit() {
            while j < chars.len() && lower_chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && lower_chars[j] == '.' {
                let mut k = j + 1;
                let mut has_digit = false;
                while k < chars.len() && lower_chars[k].is_ascii_digit() {
                    has_digit = true;
                    k += 1;
                }
                if has_digit {
                    j = k;
                }
            }
            let number_end = j;
            while j < chars.len() && lower_chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && lower_chars[j] == '%' {
                j += 1;
                while j < chars.len() && lower_chars[j].is_whitespace() {
                    j += 1;
                }
                if j + 1 < chars.len() && lower_chars[j] == 'o' && lower_chars[j + 1] == 'f' {
                    let mut k = j + 2;
                    let ws_start = k;
                    while k < chars.len() && lower_chars[k].is_whitespace() {
                        k += 1;
                    }
                    if k > ws_start {
                        let number: String = chars[i..number_end].iter().collect();
                        out.push('(');
                        out.push_str(&number);
                        out.push_str("/100)*");
                        i = k;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn looks_like_math(expression: &str) -> bool {
    if expression.chars().any(|ch| {
        matches!(
            ch,
            '+' | '-' | '*' | '/' | '%' | '^' | '&' | '|' | '~' | '!' | '<' | '>' | '(' | ')'
        )
    }) {
        return true;
    }
    let lower = expression.to_lowercase();
    if lower.contains("0x") || lower.contains("0b") {
        return true;
    }
    if lower == "pi" || lower == "e" {
        return true;
    }
    let chars: Vec<char> = lower.chars().collect();
    for keyword in ["sqrt", "abs", "sin", "cos", "tan", "ln", "log", "pi", "xor"] {
        if let Some(pos) = lower.find(keyword) {
            let before_ok = pos == 0 || !(chars[pos - 1].is_ascii_alphanumeric() || chars[pos - 1] == '_');
            let end = pos + keyword.len();
            let after_ok = end >= chars.len() || !(chars[end].is_ascii_alphanumeric() || chars[end] == '_');
            if before_ok && after_ok {
                return true;
            }
        }
    }
    // Scientific notation like 1e5 or 2.5e-3.
    if let Some(pos) = lower.find('e') {
        let bytes = lower.as_bytes();
        if pos > 0 && bytes[pos - 1].is_ascii_digit() {
            let mut k = pos + 1;
            if k < bytes.len() && (bytes[k] == b'+' || bytes[k] == b'-') {
                k += 1;
            }
            if k < bytes.len() && bytes[k].is_ascii_digit() {
                return true;
            }
        }
    }
    false
}

fn tokenize_calc(expression: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        let lower = ch.to_ascii_lowercase();
        // Hex
        if lower == '0' && i + 1 < chars.len() && matches!(chars[i + 1], 'x' | 'X') {
            let mut j = i + 2;
            while j < chars.len() && chars[j].is_ascii_hexdigit() {
                j += 1;
            }
            if j > i + 2 {
                tokens.push(chars[i..j].iter().collect::<String>().to_lowercase());
                i = j;
                continue;
            }
        }
        // Binary
        if lower == '0' && i + 1 < chars.len() && matches!(chars[i + 1], 'b' | 'B') {
            let mut j = i + 2;
            while j < chars.len() && (chars[j] == '0' || chars[j] == '1') {
                j += 1;
            }
            if j > i + 2 {
                tokens.push(chars[i..j].iter().collect::<String>().to_lowercase());
                i = j;
                continue;
            }
        }
        // Number
        if ch.is_ascii_digit() {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && chars[j] == '.' {
                let mut k = j + 1;
                while k < chars.len() && chars[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j + 1 {
                    j = k;
                }
            }
            if j < chars.len() && matches!(chars[j], 'e' | 'E') {
                let mut k = j + 1;
                if k < chars.len() && matches!(chars[k], '+' | '-') {
                    k += 1;
                }
                let digits_start = k;
                while k < chars.len() && chars[k].is_ascii_digit() {
                    k += 1;
                }
                if k > digits_start {
                    j = k;
                }
            }
            tokens.push(chars[i..j].iter().collect::<String>().to_lowercase());
            i = j;
            continue;
        }
        // Identifier
        if ch.is_ascii_alphabetic() {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_alphabetic() {
                j += 1;
            }
            tokens.push(chars[i..j].iter().collect::<String>().to_lowercase());
            i = j;
            continue;
        }
        // Two-char operators
        if i + 1 < chars.len() {
            let pair: String = chars[i..i + 2].iter().collect();
            if matches!(pair.as_str(), "<<" | ">>" | "**") {
                tokens.push(pair);
                i += 2;
                continue;
            }
        }
        if matches!(ch, '(' | ')' | '+' | '-' | '*' | '/' | '%' | '^' | '&' | '|' | '~' | '!') {
            tokens.push(ch.to_string());
            i += 1;
            continue;
        }
        return None;
    }
    if tokens.is_empty() {
        None
    } else {
        Some(tokens)
    }
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn as_int(value: f64) -> Result<i64, ()> {
    if !value.is_finite() {
        return Err(());
    }
    let truncated = value.trunc();
    if truncated.abs() > MAX_SAFE_INTEGER {
        return Err(());
    }
    Ok(truncated as i64)
}

fn factorial(value: f64) -> Result<f64, ()> {
    let n = as_int(value)?;
    if n < 0 || (value - n as f64).abs() > 1e-9 || n > 170 {
        return Err(());
    }
    let mut acc = 1.0f64;
    for i in 2..=n {
        acc *= i as f64;
    }
    Ok(acc)
}

struct CalcParser {
    tokens: Vec<String>,
    index: usize,
}

impl CalcParser {
    fn new(tokens: Vec<String>) -> Self {
        Self { tokens, index: 0 }
    }

    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.index).map(|s| s.as_str())
    }

    fn peek_at(&self, offset: usize) -> Option<&str> {
        self.tokens.get(self.index + offset).map(|s| s.as_str())
    }

    fn eat(&mut self, expected: &str) -> Result<(), ()> {
        if self.peek() != Some(expected) {
            return Err(());
        }
        self.index += 1;
        Ok(())
    }

    fn parse(&mut self) -> Result<f64, ()> {
        let value = self.parse_or()?;
        if self.peek().is_some() {
            return Err(());
        }
        Ok(value)
    }

    fn parse_or(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_xor()?;
        while self.peek() == Some("|") {
            self.index += 1;
            let right = self.parse_xor()?;
            value = (as_int(value)? | as_int(right)?) as f64;
        }
        Ok(value)
    }

    fn parse_xor(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_and()?;
        while self.peek() == Some("xor") {
            self.index += 1;
            let right = self.parse_and()?;
            value = (as_int(value)? ^ as_int(right)?) as f64;
        }
        Ok(value)
    }

    fn parse_and(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_shift()?;
        while self.peek() == Some("&") {
            self.index += 1;
            let right = self.parse_shift()?;
            value = (as_int(value)? & as_int(right)?) as f64;
        }
        Ok(value)
    }

    fn parse_shift(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_add()?;
        while matches!(self.peek(), Some("<<") | Some(">>")) {
            let op = self.peek().unwrap().to_string();
            self.index += 1;
            let shift = as_int(self.parse_add()?)?;
            if !(0..=63).contains(&shift) {
                return Err(());
            }
            let bits = as_int(value)?;
            value = if op == "<<" {
                ((bits as i128) << shift) as f64
            } else {
                (bits >> shift) as f64
            };
        }
        Ok(value)
    }

    fn parse_add(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_mul()?;
        while matches!(self.peek(), Some("+") | Some("-")) {
            let op = self.peek().unwrap().to_string();
            self.index += 1;
            let right = self.parse_mul()?;
            value = if op == "+" { value + right } else { value - right };
        }
        Ok(value)
    }

    fn parse_mul(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_pow()?;
        while matches!(self.peek(), Some("*") | Some("/") | Some("%")) {
            let op = self.peek().unwrap().to_string();
            if op == "%" {
                let next = self.peek_at(1);
                let break_here = match next {
                    None => true,
                    Some(n) => {
                        n == ")" || n == "xor" || n.chars().all(|c| "+-*/%^&|".contains(c))
                    }
                };
                if break_here {
                    break;
                }
            }
            self.index += 1;
            let right = self.parse_pow()?;
            if op == "*" {
                value *= right;
            } else if op == "/" {
                if right == 0.0 {
                    return Err(());
                }
                value /= right;
            } else {
                if right == 0.0 {
                    return Err(());
                }
                value %= right;
            }
        }
        Ok(value)
    }

    fn parse_pow(&mut self) -> Result<f64, ()> {
        let value = self.parse_unary()?;
        if matches!(self.peek(), Some("^") | Some("**")) {
            self.index += 1;
            return Ok(value.powf(self.parse_pow()?));
        }
        Ok(value)
    }

    fn parse_unary(&mut self) -> Result<f64, ()> {
        if matches!(self.peek(), Some("+") | Some("-") | Some("~")) {
            let op = self.peek().unwrap().to_string();
            self.index += 1;
            let value = self.parse_unary()?;
            return match op.as_str() {
                "+" => Ok(value),
                "-" => Ok(-value),
                _ => Ok((!as_int(value)?) as f64),
            };
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<f64, ()> {
        let mut value = self.parse_primary()?;
        while matches!(self.peek(), Some("!") | Some("%")) {
            if self.peek() == Some("!") {
                self.index += 1;
                value = factorial(value)?;
                continue;
            }
            let starts_value = match self.peek_at(1) {
                None => false,
                Some(next) => {
                    next != ")"
                        && next != "!"
                        && next != "<<"
                        && next != ">>"
                        && next != "**"
                        && next != "xor"
                        && !(next.len() == 1 && "+-*/%^&|".contains(next))
                }
            };
            if starts_value {
                break;
            }
            self.index += 1;
            value /= 100.0;
        }
        Ok(value)
    }

    fn parse_primary(&mut self) -> Result<f64, ()> {
        let token = match self.peek() {
            Some(token) => token.to_string(),
            None => return Err(()),
        };
        if token == "(" {
            self.index += 1;
            let value = self.parse_or()?;
            self.eat(")")?;
            return Ok(value);
        }
        if let Some(hex) = token.strip_prefix("0x") {
            self.index += 1;
            return i64::from_str_radix(hex, 16)
                .map(|v| v as f64)
                .map_err(|_| ());
        }
        if let Some(bin) = token.strip_prefix("0b") {
            self.index += 1;
            return i64::from_str_radix(bin, 2)
                .map(|v| v as f64)
                .map_err(|_| ());
        }
        if token.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            self.index += 1;
            return token.parse::<f64>().map_err(|_| ());
        }
        if token.chars().all(|c| c.is_ascii_alphabetic()) {
            self.index += 1;
            if token == "pi" {
                return Ok(std::f64::consts::PI);
            }
            if token == "e" {
                return Ok(std::f64::consts::E);
            }
            let func: fn(f64) -> f64 = match token.as_str() {
                "sqrt" => f64::sqrt,
                "abs" => f64::abs,
                "sin" => f64::sin,
                "cos" => f64::cos,
                "tan" => f64::tan,
                "ln" => f64::ln,
                "log" => f64::log10,
                _ => return Err(()),
            };
            self.eat("(")?;
            let arg = self.parse_or()?;
            self.eat(")")?;
            let value = func(arg);
            if !value.is_finite() {
                return Err(());
            }
            return Ok(value);
        }
        Err(())
    }
}

fn format_calc_result(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let value = if value == 0.0 { 0.0 } else { value };
    let abs = value.abs();
    if abs != 0.0 && (abs >= 1e15 || abs < 1e-9) {
        let scientific = format!("{:.6e}", value);
        let (mantissa, exponent) = scientific.split_once('e')?;
        let trimmed = mantissa.trim_end_matches('0').trim_end_matches('.');
        let exp_value: i32 = exponent.parse().ok()?;
        let sign = if exp_value >= 0 { "+" } else { "-" };
        return Some(format!("{}e{}{}", trimmed, sign, exp_value.abs()));
    }
    // Mimic Number(value.toPrecision(12)) then String().
    let rounded_text = format!("{:.11e}", value);
    let rounded: f64 = rounded_text.parse().ok()?;
    let text = format!("{}", rounded);
    Some(if text == "-0" { "0".to_string() } else { text })
}

pub fn evaluate_expression(input: &str) -> Option<String> {
    let expression = preprocess_calc(input);
    if expression.is_empty() || !looks_like_math(&expression) {
        return None;
    }
    let tokens = tokenize_calc(&expression)?;
    let mut parser = CalcParser::new(tokens);
    let value = parser.parse().ok()?;
    format_calc_result(value)
}

fn format_percent(value: f64) -> Option<String> {
    let percent = value * 100.0;
    if !percent.is_finite() {
        return None;
    }
    if percent == 0.0 {
        return Some("0".to_string());
    }
    if percent.abs() < 0.01 {
        return format_calc_result(percent);
    }
    let rounded = (percent * 100.0).round() / 100.0;
    let text = format!("{}", rounded);
    Some(if text == "-0" { "0".to_string() } else { text })
}

fn basic_division_percent(expression: &str) -> Option<String> {
    let text = expression.trim();
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() != 2 {
        return None;
    }
    fn parse_number(part: &str) -> Option<f64> {
        let t = part.trim();
        if t.is_empty() {
            return None;
        }
        let bytes = t.as_bytes();
        let mut i = 0;
        if bytes[i] == b'+' || bytes[i] == b'-' {
            i += 1;
        }
        let start_digits = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start_digits {
            return None;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            let frac_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == frac_start {
                return None;
            }
        }
        if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
            i += 1;
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            let exp_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp_start {
                return None;
            }
        }
        if i != bytes.len() {
            return None;
        }
        t.parse::<f64>().ok()
    }
    let numerator = parse_number(parts[0])?;
    let denominator = parse_number(parts[1])?;
    if denominator == 0.0 {
        return None;
    }
    format_percent(numerator / denominator)
}

fn calculator_result(query: &str) -> Option<PaletteResult> {
    let text = query.trim();
    if text.is_empty() || text.contains('\n') {
        return None;
    }
    let value = evaluate_expression(text)?;
    let percent = basic_division_percent(&preprocess_calc(text));
    let title = match percent {
        Some(p) => format!("{value} ({p}%)"),
        None => value.clone(),
    };
    Some(PaletteResult {
        id: "calculator".to_string(),
        title,
        subtitle: "Copy result".to_string(),
        category: "Calculator".to_string(),
        score: 2000,
        direct: true,
        confirm: false,
        action: PaletteAction::Copy { text: value },
    })
}

// --- Units ------------------------------------------------------------------

const LENGTH_UNITS: &[(&str, f64)] = &[
    ("m", 1.0),
    ("meter", 1.0),
    ("meters", 1.0),
    ("metre", 1.0),
    ("metres", 1.0),
    ("km", 1000.0),
    ("kilometer", 1000.0),
    ("kilometers", 1000.0),
    ("kilometre", 1000.0),
    ("kilometres", 1000.0),
    ("cm", 0.01),
    ("centimeter", 0.01),
    ("centimeters", 0.01),
    ("mm", 0.001),
    ("millimeter", 0.001),
    ("millimeters", 0.001),
    ("mi", 1609.344),
    ("mile", 1609.344),
    ("miles", 1609.344),
    ("yd", 0.9144),
    ("yard", 0.9144),
    ("yards", 0.9144),
    ("ft", 0.3048),
    ("foot", 0.3048),
    ("feet", 0.3048),
    ("in", 0.0254),
    ("inch", 0.0254),
    ("inches", 0.0254),
    ("nmi", 1852.0),
    ("nm", 1852.0),
];

const MASS_UNITS: &[(&str, f64)] = &[
    ("g", 1.0),
    ("gram", 1.0),
    ("grams", 1.0),
    ("kg", 1000.0),
    ("kilogram", 1000.0),
    ("kilograms", 1000.0),
    ("mg", 0.001),
    ("milligram", 0.001),
    ("milligrams", 0.001),
    ("lb", 453.59237),
    ("lbs", 453.59237),
    ("pound", 453.59237),
    ("pounds", 453.59237),
    ("oz", 28.349523125),
    ("ounce", 28.349523125),
    ("ounces", 28.349523125),
];

const VOLUME_UNITS: &[(&str, f64)] = &[
    ("l", 1.0),
    ("liter", 1.0),
    ("liters", 1.0),
    ("litre", 1.0),
    ("litres", 1.0),
    ("ml", 0.001),
    ("milliliter", 0.001),
    ("milliliters", 0.001),
    ("gal", 3.785411784),
    ("gallon", 3.785411784),
    ("gallons", 3.785411784),
    ("qt", 0.946352946),
    ("quart", 0.946352946),
    ("quarts", 0.946352946),
    ("pt", 0.473176473),
    ("pint", 0.473176473),
    ("pints", 0.473176473),
    ("cup", 0.2365882365),
    ("cups", 0.2365882365),
    ("floz", 0.0295735295625),
    ("tbsp", 0.01478676478125),
    ("tsp", 0.00492892159375),
];

const AREA_UNITS: &[(&str, f64)] = &[
    ("m2", 1.0),
    ("sqm", 1.0),
    ("km2", 1e6),
    ("cm2", 0.0001),
    ("ft2", 0.09290304),
    ("sqft", 0.09290304),
    ("in2", 0.00064516),
    ("sqin", 0.00064516),
    ("acre", 4046.8564224),
    ("acres", 4046.8564224),
    ("ha", 10000.0),
    ("hectare", 10000.0),
    ("hectares", 10000.0),
];

const SPEED_UNITS: &[(&str, f64)] = &[
    ("m/s", 1.0),
    ("mps", 1.0),
    ("km/h", 1000.0 / 3600.0),
    ("kmh", 1000.0 / 3600.0),
    ("kph", 1000.0 / 3600.0),
    ("mph", 0.44704),
    ("knot", 0.514444),
    ("knots", 0.514444),
    ("kn", 0.514444),
];

const DATA_UNITS: &[(&str, f64)] = &[
    ("b", 1.0),
    ("byte", 1.0),
    ("bytes", 1.0),
    ("kb", 1000.0),
    ("mb", 1e6),
    ("gb", 1e9),
    ("tb", 1e12),
    ("kib", 1024.0),
    ("mib", 1024.0 * 1024.0),
    ("gib", 1024.0 * 1024.0 * 1024.0),
    ("tib", 1024.0 * 1024.0 * 1024.0 * 1024.0),
];

const TIME_UNITS: &[(&str, f64)] = &[
    ("ns", 1e-9),
    ("us", 1e-6),
    ("ms", 0.001),
    ("s", 1.0),
    ("sec", 1.0),
    ("second", 1.0),
    ("seconds", 1.0),
    ("min", 60.0),
    ("minute", 60.0),
    ("minutes", 60.0),
    ("h", 3600.0),
    ("hr", 3600.0),
    ("hour", 3600.0),
    ("hours", 3600.0),
    ("day", 86400.0),
    ("days", 86400.0),
    ("week", 604800.0),
    ("weeks", 604800.0),
];

const UNIT_TABLES: &[(&str, &[(&str, f64)])] = &[
    ("length", LENGTH_UNITS),
    ("mass", MASS_UNITS),
    ("volume", VOLUME_UNITS),
    ("area", AREA_UNITS),
    ("speed", SPEED_UNITS),
    ("data", DATA_UNITS),
    ("time", TIME_UNITS),
];

fn norm_unit(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .replace('°', "")
        .replace('²', "2")
        .replace('³', "3")
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect()
}

fn display_unit(raw: &str) -> String {
    let key = norm_unit(raw);
    let short = match key.as_str() {
        "meter" | "meters" | "metre" | "metres" => "m",
        "kilometer" | "kilometers" | "kilometre" | "kilometres" => "km",
        "centimeter" | "centimeters" => "cm",
        "millimeter" | "millimeters" => "mm",
        "mile" | "miles" => "mi",
        "yard" | "yards" => "yd",
        "foot" | "feet" => "ft",
        "inch" | "inches" => "in",
        "gram" | "grams" => "g",
        "kilogram" | "kilograms" => "kg",
        "milligram" | "milligrams" => "mg",
        "pound" | "pounds" | "lbs" => "lb",
        "ounce" | "ounces" => "oz",
        "liter" | "liters" | "litre" | "litres" => "l",
        "milliliter" | "milliliters" => "ml",
        "gallon" | "gallons" => "gal",
        "quart" | "quarts" => "qt",
        "pint" | "pints" => "pt",
        "cups" => "cup",
        "celsius" => "c",
        "fahrenheit" => "f",
        "kelvin" => "k",
        "second" | "seconds" | "sec" => "s",
        "minute" | "minutes" => "min",
        "hour" | "hours" | "hr" => "h",
        "hectare" | "hectares" => "ha",
        "acres" => "acre",
        "knots" => "kn",
        "byte" | "bytes" => "b",
        _ => return key,
    };
    short.to_string()
}

fn lookup_linear(raw: &str) -> Option<(&'static str, f64)> {
    let key = norm_unit(raw);
    for (dim, units) in UNIT_TABLES {
        for (name, factor) in *units {
            if *name == key {
                return Some((dim, *factor));
            }
        }
    }
    None
}

fn temp_unit(raw: &str) -> Option<&'static str> {
    match norm_unit(raw).as_str() {
        "c" | "celsius" => Some("c"),
        "f" | "fahrenheit" => Some("f"),
        "k" | "kelvin" => Some("k"),
        _ => None,
    }
}

fn parse_quantity(text: &str) -> Option<(f64, String)> {
    let t = text.trim();
    let bytes = t.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0usize;
    if bytes[i] == b'-' {
        i += 1;
    }
    if i >= bytes.len() || !bytes[i].is_ascii_digit() {
        return None;
    }
    let digits_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b',') {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        let mut k = i + 1;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        if k > i + 1 {
            i = k;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut k = i + 1;
        if k < bytes.len() && (bytes[k] == b'+' || bytes[k] == b'-') {
            k += 1;
        }
        let exp_start = k;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        if k > exp_start {
            i = k;
        }
    }
    let number_str = t[digits_start..i].replace(',', "");
    let value: f64 = number_str.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let mut unit_start = i;
    while unit_start < bytes.len() && bytes[unit_start].is_ascii_whitespace() {
        unit_start += 1;
    }
    let unit = t[unit_start..].trim();
    if unit.is_empty() {
        return None;
    }
    // Must consist of whitespace between number and unit (JS \s* then (.+)).
    Some((value, unit.to_string()))
}

fn from_celsius(value: f64, unit: &str) -> f64 {
    match unit {
        "c" => value,
        "f" => value * 9.0 / 5.0 + 32.0,
        _ => value + 273.15,
    }
}

fn to_celsius(value: f64, unit: &str) -> f64 {
    match unit {
        "c" => value,
        "f" => (value - 32.0) * 5.0 / 9.0,
        _ => value - 273.15,
    }
}

fn format_quantity(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let abs = value.abs();
    let digits = if abs >= 100.0 {
        2
    } else if abs >= 1.0 {
        4
    } else {
        6
    };
    let fixed = format!("{:.*}", digits, value);
    let rounded: f64 = fixed.parse().ok()?;
    let text = format!("{}", rounded);
    Some(if text == "-0" { "0".to_string() } else { text })
}

/// Parse "left in|to|into right" the same way the old UNIT_PATTERN did.
fn split_unit_conversion(input: &str) -> Option<(&str, &str)> {
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if !ch.is_whitespace() {
            i += 1;
            continue;
        }
        // Skip run of whitespace.
        let mut j = i;
        while j < chars.len() && chars[j].1.is_whitespace() {
            j += 1;
        }
        if j >= chars.len() {
            break;
        }
        let rest: String = chars[j..].iter().map(|(_, c)| *c).collect();
        let lower = rest.to_lowercase();
        let keyword_len = if lower.starts_with("into") {
            Some(4)
        } else if lower.starts_with("to") {
            Some(2)
        } else if lower.starts_with("in") {
            Some(2)
        } else {
            None
        };
        if let Some(klen) = keyword_len {
            if lower.as_bytes()[..klen].is_ascii() {
                let after_kw = j + klen;
                if after_kw < chars.len() && chars[after_kw].1.is_whitespace() {
                    let left = &input[..byte_idx];
                    let right_start = chars[after_kw].0;
                    let right = input[right_start..].trim();
                    if !left.trim().is_empty() && !right.is_empty() {
                        return Some((left, right));
                    }
                }
            }
        }
        i = j;
    }
    None
}

pub fn convert_expression(input: &str) -> Option<String> {
    let text = input.trim();
    if text.contains('\n') {
        return None;
    }
    let (left_raw, right_raw) = split_unit_conversion(text)?;
    let (left_value, left_unit) = parse_quantity(left_raw)?;
    let from_temp = temp_unit(&left_unit);
    let to_temp = temp_unit(right_raw);
    if from_temp.is_some() || to_temp.is_some() {
        let from = from_temp?;
        let to = to_temp?;
        let value = from_celsius(to_celsius(left_value, from), to);
        let formatted = format_quantity(value)?;
        return Some(format!("{} {}", formatted, display_unit(right_raw)));
    }
    let (from_dim, from_factor) = lookup_linear(&left_unit)?;
    let (to_dim, to_factor) = lookup_linear(right_raw)?;
    if from_dim != to_dim {
        return None;
    }
    let value = left_value * from_factor / to_factor;
    let formatted = format_quantity(value)?;
    Some(format!("{} {}", formatted, display_unit(right_raw)))
}

fn unit_result(query: &str) -> Option<PaletteResult> {
    let text = query.trim();
    let value = convert_expression(text)?;
    Some(PaletteResult {
        id: "units".to_string(),
        title: value.clone(),
        subtitle: "Copy conversion".to_string(),
        category: "Units".to_string(),
        score: 2000,
        direct: true,
        confirm: false,
        action: PaletteAction::Copy { text: value },
    })
}

// --- Time / date ------------------------------------------------------------

#[cfg(windows)]
mod win_time {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct SystemTime {
        pub year: u16,
        pub month: u16,
        pub day_of_week: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
        pub milliseconds: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTime);
        fn FileTimeToLocalFileTime(lp_file_time: *const FileTime, lp_local_file_time: *mut FileTime) -> i32;
        fn FileTimeToSystemTime(lp_file_time: *const FileTime, lp_system_time: *mut SystemTime) -> i32;
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInformation) -> u32;
    }

    pub fn local_now() -> SystemTime {
        let mut st = SystemTime::default();
        unsafe {
            GetLocalTime(&mut st);
        }
        st
    }

    fn local_from_unix_ms(ms: i64) -> Option<SystemTime> {
        let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
        if ticks < 0 {
            return None;
        }
        let file_time = FileTime {
            low: (ticks & 0xFFFF_FFFF) as u32,
            high: ((ticks >> 32) & 0xFFFF_FFFF) as u32,
        };
        let mut local = FileTime::default();
        unsafe {
            if FileTimeToLocalFileTime(&file_time, &mut local) == 0 {
                return None;
            }
        }
        let mut st = SystemTime::default();
        unsafe {
            if FileTimeToSystemTime(&local, &mut st) == 0 {
                return None;
            }
        }
        Some(st)
    }

    pub fn utc_year_from_unix_ms(ms: i64) -> Option<u16> {
        let ticks = ms.checked_add(11_644_473_600_000)?.checked_mul(10_000)?;
        if ticks < 0 {
            return None;
        }
        let file_time = FileTime {
            low: (ticks & 0xFFFF_FFFF) as u32,
            high: ((ticks >> 32) & 0xFFFF_FFFF) as u32,
        };
        let mut st = SystemTime::default();
        unsafe {
            if FileTimeToSystemTime(&file_time, &mut st) == 0 {
                return None;
            }
        }
        Some(st.year)
    }

    pub fn from_unix_ms_local(ms: i64) -> Option<SystemTime> {
        local_from_unix_ms(ms)
    }

    fn wide_to_string(wide: &[u16]) -> String {
        let len = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..len]).trim().to_string()
    }

    fn timezone_name() -> String {
        let mut info = TimeZoneInformation {
            bias: 0,
            standard_name: [0; 32],
            standard_date: SystemTime::default(),
            standard_bias: 0,
            daylight_name: [0; 32],
            daylight_date: SystemTime::default(),
            daylight_bias: 0,
        };
        let result = unsafe { GetTimeZoneInformation(&mut info) };
        let name = if result == 1 {
            wide_to_string(&info.daylight_name)
        } else {
            wide_to_string(&info.standard_name)
        };
        if name.is_empty() {
            "UTC".to_string()
        } else {
            name
        }
    }

    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    pub fn format_when(st: &SystemTime) -> String {
        let weekday = WEEKDAYS
            .get(st.day_of_week as usize % 7)
            .copied()
            .unwrap_or("Sun");
        let month = MONTHS
            .get(st.month.saturating_sub(1) as usize % 12)
            .copied()
            .unwrap_or("Jan");
        let hour24 = st.hour % 24;
        let ampm = if hour24 < 12 { "AM" } else { "PM" };
        let hour12 = match hour24 % 12 {
            0 => 12,
            h => h,
        };
        format!(
            "{}, {} {}, {}, {}:{:02} {} {}",
            weekday,
            month,
            st.day,
            st.year,
            hour12,
            st.minute % 60,
            ampm,
            timezone_name()
        )
    }

    fn is_leap(year: i32) -> bool {
        (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
    }

    fn days_in_month(year: i32, month: i32) -> i32 {
        match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if is_leap(year) {
                    29
                } else {
                    28
                }
            }
            _ => 30,
        }
    }

    // Howard Hinnant's civil date algorithms (days since 1970-01-01).
    fn days_from_civil(y: i32, m: i32, d: i32) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        (era * 146097 + doe - 719468) as i64
    }

    fn civil_from_days(z: i64) -> (i32, i32, i32) {
        let z = z + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        (y as i32, m as i32, d as i32)
    }

    pub fn add_to(st: &SystemTime, sign: i32, amount: i64, unit: &str) -> SystemTime {
        let delta = if sign < 0 { -amount } else { amount };
        let unit = unit.to_lowercase();
        let mut out = *st;
        if unit.starts_with("minute")
            || unit.starts_with("hour")
            || unit.starts_with("day")
            || unit.starts_with("week")
        {
            let seconds_per = match unit.as_str() {
                u if u.starts_with("minute") => 60i64,
                u if u.starts_with("hour") => 3600,
                u if u.starts_with("day") => 86400,
                _ => 604800,
            };
            let days = days_from_civil(st.year as i32, st.month as i32, st.day as i32);
            let second_of_day = (st.hour as i64) * 3600 + (st.minute as i64) * 60 + st.second as i64;
            let total = days * 86400 + second_of_day + delta * seconds_per;
            let new_days = total.div_euclid(86400);
            let mut rem = total.rem_euclid(86400);
            let (y, m, d) = civil_from_days(new_days);
            out.year = y as u16;
            out.month = m as u16;
            out.day = d as u16;
            out.hour = (rem / 3600) as u16;
            rem %= 3600;
            out.minute = (rem / 60) as u16;
            out.second = (rem % 60) as u16;
            out.day_of_week = ((new_days + 4).rem_euclid(7)) as u16;
            out
        } else {
            let months = if unit.starts_with("month") { delta } else { delta * 12 };
            let total_months = (st.year as i64) * 12 + (st.month as i64 - 1) + months;
            let year = total_months.div_euclid(12) as i32;
            let month = (total_months.rem_euclid(12) + 1) as i32;
            let day = (st.day as i32).min(days_in_month(year, month)).max(1);
            out.year = year as u16;
            out.month = month as u16;
            out.day = day as u16;
            let days = days_from_civil(year, month, day);
            out.day_of_week = ((days + 4).rem_euclid(7)) as u16;
            out
        }
    }

    pub fn utc_now() -> SystemTime {
        let mut st = SystemTime::default();
        let ms = now_millis();
        let ticks = (ms + 11_644_473_600_000) * 10_000;
        let file_time = FileTime {
            low: (ticks & 0xFFFF_FFFF) as u32,
            high: ((ticks >> 32) & 0xFFFF_FFFF) as u32,
        };
        unsafe {
            if FileTimeToSystemTime(&file_time, &mut st) == 0 {
                st = local_now();
            }
        }
        st
    }
}

fn time_result(query: &str, now_ms: u64) -> Option<PaletteResult> {
    let text = query.trim();
    let lower = text.to_lowercase();
    let copy_time = |title: String, subtitle: &str| -> PaletteResult {
        PaletteResult {
            id: "time".to_string(),
            title: title.clone(),
            subtitle: subtitle.to_string(),
            category: "Time".to_string(),
            score: 2000,
            direct: true,
            confirm: false,
            action: PaletteAction::Copy { text: title },
        }
    };

    if matches!(lower.as_str(), "time" | "date" | "now" | "today") {
        #[cfg(windows)]
        {
            let now = win_time::local_now();
            let title = win_time::format_when(&now);
            let subtitle = if lower == "date" || lower == "today" {
                "Local date"
            } else {
                "Local time"
            };
            return Some(copy_time(title, subtitle));
        }
        #[cfg(not(windows))]
        {
            let _ = now_ms;
            return None;
        }
    }

    if matches!(lower.as_str(), "unix" | "unix time" | "timestamp" | "epoch") {
        let title = (now_ms / 1000).to_string();
        return Some(copy_time(title, "Unix time"));
    }

    if let Some(rest) = lower.strip_prefix("time in ") {
        let zone = rest.trim();
        if zone == "utc" || zone == "gmt" {
            #[cfg(windows)]
            {
                let utc = win_time::utc_now();
                let title = win_time::format_when(&utc);
                return Some(copy_time(title, "UTC"));
            }
        }
        return None;
    }

    // now +/- N units
    if let Some(rest) = lower.strip_prefix("now") {
        let rest_trim = rest.trim_start();
        if let Some(first) = rest_trim.chars().next() {
            if first == '+' || first == '-' {
                let sign = if first == '-' { -1 } else { 1 };
                let after = rest_trim[1..].trim_start();
                if let Some((amount_str, unit_str)) = after.split_once(char::is_whitespace) {
                    if let Ok(amount) = amount_str.trim().parse::<i64>() {
                        let unit = unit_str.trim().to_lowercase();
                        let valid = matches!(
                            unit.as_str(),
                            "minute"
                                | "minutes"
                                | "hour"
                                | "hours"
                                | "day"
                                | "days"
                                | "week"
                                | "weeks"
                                | "month"
                                | "months"
                                | "year"
                                | "years"
                        );
                        if valid {
                            #[cfg(windows)]
                            {
                                let now = win_time::local_now();
                                let adjusted = win_time::add_to(&now, sign, amount, &unit);
                                let title = win_time::format_when(&adjusted);
                                return Some(copy_time(title, "Adjusted time"));
                            }
                        }
                    }
                }
            }
        }
    }

    if (text.len() == 10 || text.len() == 13) && text.chars().all(|c| c.is_ascii_digit()) {
        let ms: i64 = if text.len() == 13 {
            text.parse::<i64>().ok()?
        } else {
            text.parse::<i64>().ok()?.checked_mul(1000)?
        };
        #[cfg(windows)]
        {
            let year = win_time::utc_year_from_unix_ms(ms)?;
            if !(2000..=2100).contains(&year) {
                return None;
            }
            let st = win_time::from_unix_ms_local(ms)?;
            let title = win_time::format_when(&st);
            return Some(copy_time(title, "From unix time"));
        }
        #[cfg(not(windows))]
        {
            let _ = ms;
            return None;
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Apps, files, and final ranking
// ---------------------------------------------------------------------------

fn app_results(text: &str, apps: &[AppEntry]) -> Vec<PaletteResult> {
    if text.chars().count() < 2 {
        return Vec::new();
    }
    let mut ranked: Vec<(&AppEntry, i32)> = apps
        .iter()
        .map(|app| (app, score_text(text, &app.name)))
        .filter(|(_, score)| *score >= 400)
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    ranked.truncate(5);
    let top = ranked.first().map(|(_, s)| *s);
    let second = ranked.get(1).map(|(_, s)| *s);
    let unique = match top {
        Some(top_score) if top_score >= 800 => match second {
            None => true,
            Some(second_score) => second_score < 800 || top_score - second_score >= 50,
        },
        _ => false,
    };
    ranked
        .iter()
        .enumerate()
        .map(|(index, (app, score))| PaletteResult {
            id: format!(
                "app:{}",
                if app.id.is_empty() {
                    app.target.as_str()
                } else {
                    app.id.as_str()
                }
            ),
            title: app.name.clone(),
            subtitle: if app.kind == "packaged" {
                "Installed app".to_string()
            } else {
                "Application".to_string()
            },
            category: "Apps".to_string(),
            score: 1200 + *score,
            direct: unique && index == 0,
            confirm: false,
            action: PaletteAction::Invoke {
                invoke: "launch-app".to_string(),
                target: app.target.clone(),
                elevated: false,
            },
        })
        .collect()
}

fn file_results(text: &str, files: &[FileHit]) -> Vec<PaletteResult> {
    if text.chars().count() < 2 {
        return Vec::new();
    }
    let mut ranked: Vec<(&FileHit, i32)> = files
        .iter()
        .map(|file| (file, score_text(text, &file.name)))
        .filter(|(_, score)| *score > 0)
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    ranked.truncate(5);
    let exact_count = ranked.iter().filter(|(_, score)| *score >= 1000).count();
    ranked
        .iter()
        .enumerate()
        .map(|(index, (file, score))| PaletteResult {
            id: format!("file:{}", file.path),
            title: file.name.clone(),
            subtitle: file.path.clone(),
            category: "Files".to_string(),
            score: 900 + *score,
            direct: exact_count == 1 && index == 0 && *score >= 1000,
            confirm: false,
            action: PaletteAction::Invoke {
                invoke: "open-file".to_string(),
                target: file.path.clone(),
                elevated: false,
            },
        })
        .collect()
}

fn cap_results(results: Vec<PaletteResult>) -> Vec<PaletteResult> {
    let ask = results
        .iter()
        .find(|result| matches!(result.action, PaletteAction::Ask { .. }))
        .cloned();
    let web = results.iter().find(|result| result.id == "web").cloned();
    let mut reserved = 0usize;
    if web.is_some() {
        reserved += 1;
    }
    if ask.is_some() {
        reserved += 1;
    }
    let mut rest: Vec<PaletteResult> = results
        .into_iter()
        .filter(|result| {
            !matches!(result.action, PaletteAction::Ask { .. }) && result.id != "web"
        })
        .collect();
    rest.sort_by(|a, b| b.score.cmp(&a.score));
    let room = RESULT_LIMIT.saturating_sub(reserved);
    rest.truncate(room);
    if let Some(web) = web {
        rest.push(web);
    }
    if let Some(ask) = ask {
        if rest.iter().any(|result| result.direct) {
            rest.push(ask);
        } else {
            let mut ordered = vec![ask];
            ordered.extend(rest);
            return ordered;
        }
    }
    rest
}

pub fn rank_palette(
    query: &str,
    search_engine: &str,
    apps: &[AppEntry],
    windows: &[WindowHit],
    files: &[FileHit],
    now_ms: u64,
) -> Vec<PaletteResult> {
    let text = query;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.contains('\n') {
        return vec![ask_result(trimmed)];
    }
    if let Some(results) = slash_results(trimmed) {
        return results.into_iter().take(RESULT_LIMIT).collect();
    }
    if let Some(results) = shell_results(trimmed) {
        return results.into_iter().take(RESULT_LIMIT).collect();
    }
    if trimmed.starts_with('<') {
        return window_results(trimmed, windows).unwrap_or_default();
    }
    if trimmed.starts_with('$') {
        let pages = settings_results(trimmed);
        if !pages.is_empty() {
            return pages.into_iter().take(RESULT_LIMIT).collect();
        }
        let subtitle = trimmed[1..].trim();
        return vec![PaletteResult {
            id: "settings:empty".to_string(),
            title: "No matching settings".to_string(),
            subtitle: if subtitle.is_empty() {
                "Settings".to_string()
            } else {
                subtitle.to_string()
            },
            category: "Settings".to_string(),
            score: 2000,
            direct: false,
            confirm: false,
            action: PaletteAction::Notice {
                text: "No matching settings page".to_string(),
            },
        }];
    }

    let mut collected: Vec<PaletteResult> = Vec::new();
    if let Some(r) = url_result(trimmed) {
        collected.push(r);
    }
    if let Some(r) = path_result(trimmed) {
        collected.push(r);
    }
    if let Some(r) = unit_result(trimmed) {
        collected.push(r);
    }
    if let Some(r) = time_result(trimmed, now_ms) {
        collected.push(r);
    }
    if let Some(r) = calculator_result(trimmed) {
        collected.push(r);
    }
    collected.extend(system_results(trimmed));
    collected.extend(settings_results(trimmed));
    collected.extend(app_results(trimmed, apps));
    collected.extend(file_results(trimmed, files));
    if let Some(r) = web_search_result(trimmed, search_engine) {
        collected.push(r);
    }
    collected.push(ask_result(trimmed));
    cap_results(collected)
}

// ---------------------------------------------------------------------------
// History helpers
// ---------------------------------------------------------------------------

fn history_key(entry: &HistoryEntry) -> String {
    let action = &entry.action;
    let invoke = action
        .get("invoke")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let target = action
        .get("target")
        .and_then(|value| value.as_str())
        .or_else(|| action.get("name").and_then(|value| value.as_str()))
        .or_else(|| action.get("url").and_then(|value| value.as_str()))
        .or_else(|| action.get("text").and_then(|value| value.as_str()))
        .unwrap_or("");
    format!(
        "{}|{}|{}|{}",
        entry.category,
        action.get("type").and_then(|v| v.as_str()).unwrap_or(""),
        invoke,
        target
    )
}

pub fn push_history(mut items: Vec<HistoryEntry>, entry: HistoryEntry) -> Vec<HistoryEntry> {
    let key = history_key(&entry);
    items.retain(|item| history_key(item) != key);
    items.insert(0, entry);
    items.truncate(HISTORY_LIMIT);
    items
}

pub fn action_to_json(action: &PaletteAction) -> serde_json::Value {
    match action {
        PaletteAction::Slash { name } => serde_json::json!({ "type": "slash", "name": name }),
        PaletteAction::Ask { text } => serde_json::json!({ "type": "ask", "text": text }),
        PaletteAction::Notice { text } => serde_json::json!({ "type": "notice", "text": text }),
        PaletteAction::Copy { text } => serde_json::json!({ "type": "copy", "text": text }),
        PaletteAction::Open { url } => serde_json::json!({ "type": "open", "url": url }),
        PaletteAction::Invoke {
            invoke,
            target,
            elevated,
        } => {
            if *elevated {
                serde_json::json!({
                    "type": "invoke",
                    "invoke": invoke,
                    "target": target,
                    "elevated": true
                })
            } else {
                serde_json::json!({ "type": "invoke", "invoke": invoke, "target": target })
            }
        }
    }
}

pub fn record_activation(store: &Store, result: &PaletteResult, query: &str) {
    let entry = HistoryEntry {
        title: result.title.clone(),
        subtitle: result.subtitle.clone(),
        category: result.category.clone(),
        action: action_to_json(&result.action),
        confirm: result.confirm,
        query: query.trim().to_string(),
        at: now_millis() as i64,
    };
    let current = store
        .get_value(HISTORY_KEY)
        .and_then(|value| serde_json::from_value::<Vec<HistoryEntry>>(value).ok())
        .unwrap_or_default();
    let next = push_history(current, entry);
    if let Ok(value) = serde_json::to_value(&next) {
        let _ = store.set_value(HISTORY_KEY, value);
    }
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

pub fn requires_confirmation(action: &str) -> bool {
    matches!(action, "shutdown" | "restart" | "signout" | "recycle")
}

pub fn ensure_confirmed(action: &str, confirmed: bool) -> Result<(), String> {
    if requires_confirmation(action) && !confirmed {
        Err("Confirmation required.".to_string())
    } else {
        Ok(())
    }
}

fn is_settings_uri(uri: &str) -> bool {
    let lower = uri.trim().to_ascii_lowercase();
    lower.starts_with("ms-settings:") || lower.starts_with("shell:")
}

pub fn execute_invoke(
    invoke: &str,
    target: &str,
    elevated: bool,
    confirmed: bool,
) -> Result<(), String> {
    match invoke {
        "launch-app" | "open-file" => open_target(target),
        "open-uri" => {
            if !is_settings_uri(target) {
                return Err("Unsupported settings link.".to_string());
            }
            open_target(target)
        }
        "focus-window" => focus_window(target),
        "shell" => run_shell(target, elevated),
        "system" => {
            ensure_confirmed(target, confirmed)?;
            run_system(target)
        }
        _ => Err("Unknown palette action.".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Platform execution helpers
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn wide_string(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn open_target(target: &str) -> Result<(), String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Nothing to open.".to_string());
    }
    let wide = wide_string(trimmed);
    let code = unsafe {
        ShellExecuteW(
            HWND(std::ptr::null_mut()),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (code.0 as isize) <= 32 {
        return Err("Could not open that item.".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_target(_target: &str) -> Result<(), String> {
    Err("Palette actions are only available on Windows.".to_string())
}

#[cfg(windows)]
fn run_shell(command: &str, elevated: bool) -> Result<(), String> {
    use std::process::Command;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Type a command after >.".to_string());
    }
    if elevated {
        let params = wide_string(&format!("/C {trimmed}"));
        let code = unsafe {
            ShellExecuteW(
                HWND(std::ptr::null_mut()),
                w!("runas"),
                w!("cmd.exe"),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (code.0 as isize) <= 32 {
            return Err("Could not run that command.".to_string());
        }
        return Ok(());
    }

    let mut cmd = Command::new("cmd");
    if let Ok(profile) = std::env::var("USERPROFILE") {
        cmd.current_dir(profile);
    }
    cmd.args(["/C", trimmed])
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(not(windows))]
fn run_shell(_command: &str, _elevated: bool) -> Result<(), String> {
    Err("Palette actions are only available on Windows.".to_string())
}

#[cfg(windows)]
fn run_system(action: &str) -> Result<(), String> {
    use std::process::Command;
    use windows::Win32::System::Power::SetSuspendState;
    use windows::Win32::System::Shutdown::LockWorkStation;
    use windows::Win32::UI::Shell::{
        SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    };

    match action {
        "lock" => unsafe {
            LockWorkStation().map_err(|error| error.to_string())?;
        },
        "sleep" => unsafe {
            let suspended = SetSuspendState(false, false, false);
            if suspended.0 == 0 {
                return Err("Could not sleep.".to_string());
            }
        },
        "hibernate" => unsafe {
            let suspended = SetSuspendState(true, false, false);
            if suspended.0 == 0 {
                return Err("Could not hibernate.".to_string());
            }
        },
        "shutdown" => {
            Command::new("shutdown")
                .args(["/s", "/t", "0"])
                .spawn()
                .map_err(|error| error.to_string())?;
        }
        "restart" => {
            Command::new("shutdown")
                .args(["/r", "/t", "0"])
                .spawn()
                .map_err(|error| error.to_string())?;
        }
        "signout" => {
            Command::new("shutdown")
                .args(["/l"])
                .spawn()
                .map_err(|error| error.to_string())?;
        }
        "recycle" => unsafe {
            let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
            SHEmptyRecycleBinW(None, None, flags).map_err(|error| error.to_string())?;
        },
        "taskmgr" => {
            Command::new("taskmgr")
                .spawn()
                .map_err(|error| error.to_string())?;
        }
        "settings" => open_target("ms-settings:")?,
        _ => return Err("Unknown system action.".to_string()),
    }
    Ok(())
}

#[cfg(not(windows))]
fn run_system(action: &str) -> Result<(), String> {
    ensure_confirmed(action, true)?;
    Err("Palette actions are only available on Windows.".to_string())
}

#[cfg(windows)]
fn focus_window(hwnd_text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
    use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_RESTORE};

    let hwnd_value: isize = hwnd_text
        .trim()
        .parse()
        .map_err(|_| "Missing window.".to_string())?;
    if hwnd_value == 0 {
        return Err("Missing window.".to_string());
    }
    let hwnd = HWND(hwnd_value as *mut core::ffi::c_void);
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        keybd_event(VK_MENU.0 as u8, 0, Default::default(), 0);
        let _ = SetForegroundWindow(hwnd);
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
    Ok(())
}

#[cfg(not(windows))]
fn focus_window(_hwnd_text: &str) -> Result<(), String> {
    Err("Palette actions are only available on Windows.".to_string())
}

// ---------------------------------------------------------------------------
// Background collectors
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn collect_apps() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();
    for dir in start_menu_dirs() {
        collect_shortcuts(&dir, &mut apps, &mut seen);
    }
    for app in packaged_apps() {
        let key = app.name.to_lowercase();
        if seen.insert(key) {
            apps.push(app);
        }
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

#[cfg(not(windows))]
fn collect_apps() -> Vec<AppEntry> {
    Vec::new()
}

#[cfg(windows)]
fn collect_files() -> Vec<FileHit> {
    let mut files = Vec::new();
    for dir in user_dirs() {
        walk_files(&dir, 0, &mut files);
        if files.len() >= FILE_LIMIT {
            break;
        }
    }
    files
}

#[cfg(not(windows))]
fn collect_files() -> Vec<FileHit> {
    Vec::new()
}

#[cfg(windows)]
fn collect_windows() -> Vec<WindowHit> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
    };

    unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return BOOL(1);
        }
        let mut buffer = vec![0u16; (length as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut buffer);
        if copied <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buffer[..copied as usize])
            .trim()
            .to_string();
        if title.is_empty() || title.eq_ignore_ascii_case("netsocket overlay") {
            return BOOL(1);
        }
        let list = &mut *(lparam.0 as *mut Vec<WindowHit>);
        list.push(WindowHit {
            hwnd: (hwnd.0 as isize).to_string(),
            title,
        });
        BOOL(1)
    }

    let mut windows: Vec<WindowHit> = Vec::new();
    let pointer = &mut windows as *mut Vec<WindowHit>;
    unsafe {
        let _ = EnumWindows(Some(enum_window), LPARAM(pointer as isize));
    }
    windows
}

#[cfg(not(windows))]
fn collect_windows() -> Vec<WindowHit> {
    Vec::new()
}

#[cfg(windows)]
fn user_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let root = PathBuf::from(profile);
        for name in ["Desktop", "Documents", "Downloads"] {
            let path = root.join(name);
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    dirs
}

#[cfg(windows)]
fn start_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        dirs.push(PathBuf::from(program_data).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    dirs
}

#[cfg(windows)]
fn walk_files(dir: &Path, depth: usize, out: &mut Vec<FileHit>) {
    if depth > FILE_DEPTH || out.len() >= FILE_LIMIT {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if out.len() >= FILE_LIMIT {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || name.eq_ignore_ascii_case("node_modules")
            || name.eq_ignore_ascii_case("$RECYCLE.BIN")
        {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            walk_files(&path, depth + 1, out);
        } else if file_type.is_file() {
            out.push(FileHit {
                name,
                path: path.display().to_string(),
            });
        }
    }
}

#[cfg(windows)]
fn collect_shortcuts(dir: &Path, apps: &mut Vec<AppEntry>, seen: &mut HashSet<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_shortcuts(&path, apps, seen);
            continue;
        }
        let ext = match path.extension().and_then(|value| value.to_str()) {
            Some(ext) => ext,
            None => continue,
        };
        if !ext.eq_ignore_ascii_case("lnk") {
            continue;
        }
        let stem = match path.file_stem().and_then(|value| value.to_str()) {
            Some(stem) => stem,
            None => continue,
        };
        let key = stem.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        apps.push(AppEntry {
            id: path.display().to_string(),
            name: stem.to_string(),
            target: path.display().to_string(),
            kind: "shortcut".to_string(),
        });
    }
}

#[cfg(windows)]
fn packaged_apps() -> Vec<AppEntry> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let output = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-StartApps | Select-Object Name, AppID | ConvertTo-Json -Compress",
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let value: serde_json::Value = match serde_json::from_str(text.trim()) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let items = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(_) => vec![value],
        _ => return Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| {
            let name = item.get("Name").and_then(|value| value.as_str())?.trim();
            let app_id = item.get("AppID").and_then(|value| value.as_str())?.trim();
            if name.is_empty() || app_id.is_empty() {
                return None;
            }
            Some(AppEntry {
                id: app_id.to_string(),
                name: name.to_string(),
                target: format!("shell:AppsFolder\\{app_id}"),
                kind: "packaged".to_string(),
            })
        })
        .collect()
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, target: &str, kind: &str) -> AppEntry {
        AppEntry {
            id: name.to_string(),
            name: name.to_string(),
            target: target.to_string(),
            kind: kind.to_string(),
        }
    }

    #[test]
    fn scoring_levels() {
        assert_eq!(score_text("  Display ", "display"), 1000);
        assert_eq!(score_text("dis", "Display"), 800);
        assert_eq!(score_text("spl", "Display"), 500);
        assert_eq!(score_text("dsp", "Display"), 199);
        assert_eq!(score_text("zzz", "Display"), 0);
        assert_eq!(score_text("", "Display"), 0);
        assert_eq!(score_text("a  b", "a b"), 1000);
    }

    #[test]
    fn multiline_is_ask_only() {
        let results = rank_palette("hello\nworld", "google", &[], &[], &[], 0);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].action, PaletteAction::Ask { text: "hello\nworld".into() });
    }

    #[test]
    fn slash_commands_have_no_history() {
        let suggestions = rank_palette("/s", "google", &[], &[], &[], 0);
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[0].title, "/settings");
        assert_eq!(suggestions[1].title, "/cancel"); // alias /stop
        assert!(suggestions[0].direct);
        assert!(!suggestions[1].direct);
        assert_eq!(suggestions[0].action, PaletteAction::Slash { name: "/settings".into() });

        let alias = rank_palette("/codes", "google", &[], &[], &[], 0);
        assert_eq!(alias[0].action, PaletteAction::Slash { name: "/otp".into() });

        let history = rank_palette("/history", "google", &[], &[], &[], 0);
        assert_eq!(history[0].id, "slash:unknown");
        assert!(history[0].direct);

        let otp = rank_palette("/otp", "google", &[], &[], &[], 0);
        assert_eq!(otp.len(), 1);
        assert_eq!(otp[0].title, "/otp");
    }

    #[test]
    fn shell_mode_first_direct() {
        let results = rank_palette("> ipconfig", "google", &[], &[], &[], 0);
        assert_eq!(results.len(), 2);
        assert!(results[0].direct);
        assert_eq!(results[0].action, PaletteAction::Invoke { invoke: "shell".into(), target: "ipconfig".into(), elevated: false });
        assert_eq!(results[1].action, PaletteAction::Invoke { invoke: "shell".into(), target: "ipconfig".into(), elevated: true });
        let hint = rank_palette(">", "google", &[], &[], &[], 0);
        assert!(!hint[0].direct);
        assert!(matches!(hint[0].action, PaletteAction::Notice { .. }));
    }

    #[test]
    fn window_mode_filters_and_switches() {
        let windows = vec![
            WindowHit { hwnd: "1".into(), title: "Visual Studio Code".into() },
            WindowHit { hwnd: "2".into(), title: "Notepad".into() },
        ];
        let all = rank_palette("<", "google", &[], &windows, &[], 0);
        assert_eq!(all.len(), 2);
        assert!(all[0].direct);
        assert_eq!(all[0].action, PaletteAction::Invoke { invoke: "focus-window".into(), target: "1".into(), elevated: false });
        let note = rank_palette("< note", "google", &[], &windows, &[], 0);
        assert_eq!(note[0].title, "Notepad");
        let none = rank_palette("< zzz", "google", &[], &windows, &[], 0);
        assert_eq!(none[0].id, "windows:empty");
        assert!(!none[0].direct);
    }

    #[test]
    fn settings_catalog_and_popular() {
        let popular = rank_palette("$", "google", &[], &[], &[], 0);
        assert_eq!(popular.len(), 6);
        assert_eq!(popular[0].title, "Display");
        assert!(popular[0].direct);
        assert_eq!(popular[0].action, PaletteAction::Invoke { invoke: "open-uri".into(), target: "ms-settings:display".into(), elevated: false });

        let night = rank_palette("$ night", "google", &[], &[], &[], 0);
        assert_eq!(night[0].title, "Night light");
        assert!(night[0].direct);
        assert_eq!(night[0].action, PaletteAction::Invoke { invoke: "open-uri".into(), target: "ms-settings:nightlight".into(), elevated: false });

        let none = rank_palette("$ zzzzz", "google", &[], &[], &[], 0);
        assert_eq!(none[0].id, "settings:empty");
        assert_eq!(SETTINGS_PAGES.len(), 53);
    }

    #[test]
    fn url_and_path_are_direct() {
        let results = rank_palette("https://example.com/a?b=1", "google", &[], &[], &[], 0);
        assert!(results[0].direct);
        assert_eq!(results[0].action, PaletteAction::Open { url: "https://example.com/a?b=1".into() });
        assert_eq!(results[0].id, "url");

        let www = rank_palette("www.example.com", "bing", &[], &[], &[], 0);
        assert_eq!(www[0].action, PaletteAction::Open { url: "https://www.example.com".into() });

        let path = rank_palette(r"C:\Windows\notepad.exe", "google", &[], &[], &[], 0);
        assert!(path[0].direct);
        assert_eq!(path[0].id, "path");
    }

    #[test]
    fn web_search_reserved_and_uses_engine() {
        let results = rank_palette("rust programming", "duckduckgo", &[], &[], &[], 0);
        let web = results.iter().find(|r| r.id == "web").unwrap();
        assert_eq!(web.action, PaletteAction::Open { url: "https://duckduckgo.com/?q=rust%20programming".into() });
        let ask = results.iter().find(|r| r.id == "ask").unwrap();
        assert_eq!(ask.action, PaletteAction::Ask { text: "rust programming".into() });
        // No direct result -> ask first.
        assert_eq!(results[0].id, "ask");
        assert_eq!(results.len(), 2);

        let bing = rank_palette("hello world", "bing", &[], &[], &[], 0);
        let bing_web = bing.iter().find(|r| r.id == "web").unwrap();
        assert_eq!(bing_web.action, PaletteAction::Open { url: "https://www.bing.com/search?q=hello%20world".into() });
    }

    #[test]
    fn calculator_arithmetic_and_bitwise() {
        assert_eq!(evaluate_expression("2+2").as_deref(), Some("4"));
        assert_eq!(evaluate_expression("0.1 + 0.2").as_deref(), Some("0.3"));
        assert_eq!(evaluate_expression("2^10").as_deref(), Some("1024"));
        assert_eq!(evaluate_expression("sqrt(16)").as_deref(), Some("4"));
        assert_eq!(evaluate_expression("5!").as_deref(), Some("120"));
        assert_eq!(evaluate_expression("0xff & 0x0f").as_deref(), Some("15"));
        assert_eq!(evaluate_expression("1 << 4").as_deref(), Some("16"));
        assert_eq!(evaluate_expression("~0").as_deref(), Some("-1"));
        assert_eq!(evaluate_expression("10 % 3").as_deref(), Some("1"));
        assert_eq!(evaluate_expression("50% of 200").as_deref(), Some("100"));
        assert_eq!(evaluate_expression("pi").is_some(), true);
        assert_eq!(evaluate_expression("1/0"), None);

        let res = rank_palette("1/2", "google", &[], &[], &[], 0);
        assert_eq!(res[0].id, "calculator");
        assert_eq!(res[0].title, "0.5 (50%)");
        assert_eq!(res[0].action, PaletteAction::Copy { text: "0.5".into() });
        assert!(res[0].direct);
    }

    #[test]
    fn unit_conversions() {
        assert_eq!(convert_expression("10 km to mi").as_deref(), Some("6.2137 mi"));
        assert_eq!(convert_expression("1 kg in g").as_deref(), Some("1000 g"));
        assert_eq!(convert_expression("100 c to f").as_deref(), Some("212 f"));
        assert_eq!(convert_expression("1 gb to mb").as_deref(), Some("1000 mb"));
        assert_eq!(convert_expression("60 mph to km/h").is_some(), true);
        assert_eq!(convert_expression("2 hours into minutes").as_deref(), Some("120 min"));
        assert_eq!(convert_expression("1 kg to m"), None);
        let res = rank_palette("10 km to mi", "google", &[], &[], &[], 0);
        assert_eq!(res[0].id, "units");
        assert!(res[0].direct);
    }

    #[test]
    fn system_actions_and_confirmation() {
        let lock = rank_palette("lock", "google", &[], &[], &[], 0);
        let action = lock.iter().find(|r| r.id == "system:lock").unwrap();
        assert!(action.direct);
        assert!(!action.confirm);
        assert!(requires_confirmation("shutdown"));
        assert!(requires_confirmation("restart"));
        assert!(requires_confirmation("signout"));
        assert!(requires_confirmation("recycle"));
        assert!(!requires_confirmation("lock"));
        assert!(execute_invoke("system", "shutdown", false, false).is_err());
        assert!(execute_invoke("system", "restart", false, false).is_err());
        assert!(execute_invoke("system", "signout", false, false).is_err());
        assert!(execute_invoke("system", "recycle", false, false).is_err());
        assert!(execute_invoke("nope", "x", false, false).is_err());
        assert!(execute_invoke("open-uri", "https://evil.example", false, false).is_err());
        let shutdown = rank_palette("shutdown", "google", &[], &[], &[], 0);
        let s = shutdown.iter().find(|r| r.id == "system:shutdown").unwrap();
        assert!(s.confirm);
        assert!(s.direct);
    }

    #[test]
    fn apps_and_files_ranking() {
        let apps = vec![
            entry("Notepad", "notepad.lnk", "shortcut"),
            entry("Notepad++", "npp.lnk", "shortcut"),
            entry("Calculator", "calc.exe", "packaged"),
        ];
        let results = rank_palette("notepad", "google", &apps, &[], &[], 0);
        let notepad = results.iter().find(|r| r.id == "app:Notepad").unwrap();
        assert_eq!(notepad.score, 2200);
        assert!(notepad.direct); // exact beats prefix by >= 50
        let tie = rank_palette("note", "google", &apps, &[], &[], 0);
        assert!(tie.iter().all(|r| !r.direct)); // two prefix matches tie
        let calc_results = rank_palette("calculator", "google", &apps, &[], &[], 0);
        let calc = calc_results
            .iter()
            .find(|r| r.id == "app:Calculator")
            .unwrap();
        assert_eq!(calc.subtitle, "Installed app");
        // Query of length 1 does not return apps.
        let short = rank_palette("n", "google", &apps, &[], &[], 0);
        assert!(short.iter().all(|r| r.category != "Apps"));

        let files = vec![
            FileHit { name: "budget.xlsx".into(), path: r"C:\budget.xlsx".into() },
            FileHit { name: "budget draft.xlsx".into(), path: r"C:\budget draft.xlsx".into() },
        ];
        let f = rank_palette("budget.xlsx", "google", &[], &[], &files, 0);
        let exact = f.iter().find(|r| r.id == "file:C:\\budget.xlsx").unwrap();
        assert!(exact.direct);
        let both = rank_palette("budget", "google", &[], &[], &files, 0);
        assert!(both.iter().all(|r| !r.direct));
    }

    #[test]
    fn single_direct_app_and_cap() {
        let apps = vec![entry("Firefox", "firefox.lnk", "shortcut")];
        let results = rank_palette("firefox", "google", &apps, &[], &[], 0);
        assert!(results[0].direct);
        let ask = results.iter().find(|r| r.id == "ask").unwrap();
        assert_eq!(results.last().unwrap().id, ask.id);
        assert!(results.len() <= RESULT_LIMIT);
    }

    #[test]
    fn history_dedupes_and_caps() {
        let mut items = Vec::new();
        for index in 0..55 {
            items = push_history(
                items,
                HistoryEntry {
                    title: format!("Item {index}"),
                    subtitle: String::new(),
                    category: "Value".into(),
                    action: serde_json::json!({ "type": "copy", "text": format!("{index}") }),
                    confirm: false,
                    query: format!("{index}"),
                    at: index,
                },
            );
        }
        assert_eq!(items.len(), 50);
        assert_eq!(items[0].title, "Item 54");
        items = push_history(
            items,
            HistoryEntry {
                title: "Item 54".into(),
                subtitle: "again".into(),
                category: "Value".into(),
                action: serde_json::json!({ "type": "copy", "text": "54" }),
                confirm: false,
                query: "54".into(),
                at: 99,
            },
        );
        assert_eq!(items.len(), 50);
        assert_eq!(items[0].at, 99);
    }
}
