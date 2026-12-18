# netsocket overlay (native Windows)

A native Windows command overlay for netsocket. It replaces the former Tauri/WebView2/React implementation with Win32, Direct2D, DirectWrite and DirectComposition. It has no browser runtime or network-loaded fonts.

## Build

Requirements: Rust 1.92+ with the `x86_64-pc-windows-msvc` toolchain.

```
cargo build --release
```

The result is `target/release/netsocket-overlay.exe`. It bundles Geist and Geist Mono under `assets/`.

To build the installer (requires NSIS, available in the Tauri tool cache on the dev box):

```
powershell -File installer/build-installer.ps1
```

This writes `installer/netsocket-overlay-setup.exe`. The installer accepts `/S` for silent install and is the artifact served by the host's overlay update manifest.

## Data and migration

Settings live in `%APPDATA%\com.netsocket.overlay\overlay-settings.json`, the same path and shape used by the Tauri overlay. The device ID, identity keypair, pinned server key, profiles, hotkeys, clipboard flags, OTP cache and palette history are preserved on first launch. Writes are atomic.

## Behaviour

- Win32 `RegisterHotKey` handles show/hide, copy-last-response and type-last-response. Text typing uses `SendInput` Unicode events.
- Palette results (apps, files, windows, system actions, settings pages, calculator, units, time, web search) are computed from in-memory indexes on the UI thread.
- Responses open as tiled native panels while the overlay is visible. When hidden, alerts and completed responses become Windows toast notifications registered under the `com.netsocket.overlay` AppUserModelID with protocol activation; there is no custom alert fly-in or history panel.
- The tray icon provides Show, Settings and Quit.
- Automatic updates poll `GET {http-origin}/v1/updates/overlay`, verify the installer and launch it silently.

## Performance

The overlay pre-creates its hidden window and Direct2D/DirectComposition surface at login. Showing the overlay lays out and presents the finished frame before the window is shown. There are no transition animations on the show/hide, input or panel-layout paths.
