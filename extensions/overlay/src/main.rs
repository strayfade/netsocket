#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod config;
mod device_crypto;
mod events;
mod gfx;
mod hotkeys;
mod markdown;
mod otp;
mod palette;
mod platform;
mod store;
mod toast;
mod updater;
mod websocket;

use std::sync::mpsc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, WPARAM, ERROR_ALREADY_EXISTS,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use app::App;
use events::{AppEvent, EventSink};
use gfx::Gfx;
use palette::PaletteHandle;
use store::Store;
use updater::UpdaterHandle;
use websocket::{WsCommand, WsRuntime};

const WINDOW_CLASS: PCWSTR = w!("NetsocketOverlayNativeWindow");

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if !ptr.is_null() {
        return (*ptr).handle_message(msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn send_copy_data(hwnd: HWND, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let cds = COPYDATASTRUCT {
        dwData: 1,
        cbData: (wide.len() * 2) as u32,
        lpData: wide.as_ptr() as *mut core::ffi::c_void,
    };
    let mut result = usize::MAX;
    let _ = SendMessageTimeoutW(
        hwnd,
        WM_COPYDATA,
        WPARAM(0),
        LPARAM(&cds as *const COPYDATASTRUCT as isize),
        SMTO_NORMAL,
        1000,
        Some(&mut result),
    );
}

fn activation_argument() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    for (index, arg) in args.iter().enumerate() {
        if arg == "--toast-activate" {
            if let Some(value) = args.get(index + 1) {
                return Some(value.clone());
            }
        }
        if arg.starts_with("netsocket-overlay://") {
            return Some(arg.clone());
        }
        if arg == "--settings" {
            return Some("settings".to_string());
        }
        if arg == "--show" {
            return Some("show".to_string());
        }
    }
    None
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let activation = activation_argument();
    let mutex_name = windows::core::HSTRING::from("Local\\netsocket-overlay-native");
    let _mutex = unsafe { CreateMutexW(None, true, &mutex_name) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let payload = activation.unwrap_or_else(|| "show".to_string());
        unsafe {
            if let Ok(hwnd) = FindWindowW(WINDOW_CLASS, PCWSTR::null()) {
                send_copy_data(hwnd, &payload);
            }
        }
        return;
    }

    let store = Store::load();
    let settings = store.settings();
    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class_wide: Vec<u16> = "NetsocketOverlayNativeWindow\0".encode_utf16().collect();
    let wndclass = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
        lpszClassName: PCWSTR(class_wide.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wndclass);
    }

    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(640);
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(480);
    let ex_style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            WINDOW_CLASS,
            w!("netsocket overlay"),
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            hinstance,
            None,
        )
        .expect("create overlay window")
    };

    let (tx, rx) = mpsc::channel::<AppEvent>();
    let event_sink = EventSink::new(tx);
    event_sink.attach_window(hwnd.0 as isize);

    let palette = PaletteHandle::new(store.clone());
    palette.start_background_refresh();
    let updater = UpdaterHandle::new(settings.autoUpdateEnabled);
    let ws = WsRuntime::spawn(store.clone(), event_sink.clone());
    {
        let store = store.clone();
        let connection = ws.connection.clone();
        let command_tx = ws.command_tx.clone();
        clipboard::start_watcher(store, connection, move |content| {
            let _ = command_tx.send(WsCommand::Clipboard { content });
        });
    }

    let gfx = match Gfx::new(hwnd, width as u32, height as u32) {
        Ok(gfx) => gfx,
        Err(error) => {
            eprintln!("netsocket overlay: failed to initialize graphics: {error}");
            unsafe {
                let text = windows::core::HSTRING::from(format!("Could not start graphics: {error}"));
                let _ = MessageBoxW(
                    hwnd,
                    &text,
                    w!("netsocket overlay"),
                    MB_OK | MB_ICONERROR,
                );
            }
            return;
        }
    };

    let mut app = Box::new(App::new(
        hwnd,
        store,
        ws,
        event_sink.clone(),
        rx,
        palette,
        updater,
        gfx,
        width as u32,
        height as u32,
    ));
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *app as *mut App as isize);
    }
    app.start();

    if let Some(argument) = activation {
        let wide: Vec<u16> = argument.encode_utf16().collect();
        app.on_copy_data(&wide);
    }
    unsafe {
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = DestroyWindow(hwnd);
    }
}
