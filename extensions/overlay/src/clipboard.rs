use crate::config::ConnectionState;
use crate::store::Store;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use parking_lot::Mutex;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
#[cfg(windows)]
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
#[cfg(windows)]
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

pub const MAX_ENCODED_CHARS: usize = 8 * 1024 * 1024;

/// Standard clipboard formats that live in Win32_System_Ole, which is not
/// enabled as a windows-crate feature. The numeric values are fixed by Windows.
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_DIBV5: u32 = 17;

static WRITE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static HAS_SUPPRESSED_SEQUENCE: AtomicBool = AtomicBool::new(false);
static SUPPRESSED_SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// Polls the Windows clipboard sequence number and reports user copies.
/// Sequence changes caused by [write_text] / [write_content] are ignored.
pub fn start_watcher(
    store: Store,
    connection: Arc<Mutex<ConnectionState>>,
    on_change: impl Fn(String) + Send + 'static,
) {
    #[cfg(windows)]
    {
        std::thread::Builder::new()
            .name("clipboard-watch".into())
            .spawn(move || watch_loop(store, connection, on_change))
            .ok();
    }
    #[cfg(not(windows))]
    {
        let _ = (store, connection, on_change);
    }
}

pub fn write_text(text: &str) -> Result<(), String> {
    begin_write();
    let result = write_text_platform(text);
    finish_write();
    result
}

/// Reads clipboard text, or a clipboard image as a PNG data URL.
pub fn read_content() -> Option<String> {
    #[cfg(windows)]
    {
        read_encoded()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Writes plain text, or an image when `content` is a `data:image/...;base64,` URL.
pub fn write_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_ENCODED_CHARS {
        return Err("Clipboard content exceeds size limit.".to_string());
    }
    match decode_image_data_url(content)? {
        Some(bytes) => write_image_bytes(&bytes),
        None => write_text(content),
    }
}

#[cfg(windows)]
fn watch_loop(
    store: Store,
    connection: Arc<Mutex<ConnectionState>>,
    on_change: impl Fn(String),
) {
    let mut last_seq = current_sequence();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        if WRITE_IN_PROGRESS.load(Ordering::SeqCst) {
            continue;
        }
        let seq = current_sequence();
        if seq == last_seq {
            continue;
        }
        if is_suppressed(seq) {
            last_seq = seq;
            continue;
        }
        let settings = store.settings();
        if !settings.sendClipboard || connection.lock().authStatus != "approved" {
            last_seq = seq;
            continue;
        }
        let content = read_encoded();
        if WRITE_IN_PROGRESS.load(Ordering::SeqCst) {
            continue;
        }
        let seq_after = current_sequence();
        if seq_after != seq || is_suppressed(seq_after) {
            if is_suppressed(seq_after) {
                last_seq = seq_after;
            }
            continue;
        }
        last_seq = seq;
        let Some(content) = content else {
            continue;
        };
        on_change(content);
    }
}

#[cfg(windows)]
fn read_encoded() -> Option<String> {
    unsafe {
        open_clipboard()?;
        let result = (|| {
            if let Some(text) = read_text_locked() {
                if !text.is_empty() {
                    return limit(text);
                }
            }
            let png_format = registered_format("PNG");
            if png_format != 0 && IsClipboardFormatAvailable(png_format).is_ok() {
                if let Some(bytes) = clipboard_format_bytes(png_format) {
                    if let Ok(decoded) = image::load_from_memory(&bytes) {
                        return encode_rgba_png_data_url(decoded.to_rgba8());
                    }
                }
            }
            for format in [CF_DIB, CF_DIBV5] {
                if IsClipboardFormatAvailable(format).is_ok() {
                    if let Some(bytes) = clipboard_format_bytes(format) {
                        if let Some(rgba) = decode_dib_to_rgba(&bytes) {
                            return encode_rgba_png_data_url(rgba);
                        }
                    }
                }
            }
            None
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(windows)]
unsafe fn open_clipboard() -> Option<()> {
    for attempt in 0..6 {
        if OpenClipboard(HWND(std::ptr::null_mut())).is_ok() {
            return Some(());
        }
        if attempt < 5 {
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    None
}

#[cfg(windows)]
unsafe fn registered_format(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    RegisterClipboardFormatW(PCWSTR(wide.as_ptr()))
}

#[cfg(windows)]
unsafe fn read_text_locked() -> Option<String> {
    let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
    let hglobal = HGLOBAL(handle.0);
    let ptr = GlobalLock(hglobal) as *const u16;
    if ptr.is_null() {
        return None;
    }
    let size = GlobalSize(hglobal);
    let units = size / 2;
    let slice: &[u16] = if units > 0 {
        std::slice::from_raw_parts(ptr, units)
    } else {
        &[]
    };
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..len]);
    let _ = GlobalUnlock(hglobal);
    Some(text)
}

#[cfg(windows)]
unsafe fn clipboard_format_bytes(format: u32) -> Option<Vec<u8>> {
    let handle = GetClipboardData(format).ok()?;
    let hglobal = HGLOBAL(handle.0);
    let ptr = GlobalLock(hglobal) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let size = GlobalSize(hglobal);
    let bytes = if size > 0 {
        Some(std::slice::from_raw_parts(ptr, size).to_vec())
    } else {
        None
    };
    let _ = GlobalUnlock(hglobal);
    bytes
}

#[cfg(windows)]
fn write_text_platform(text: &str) -> Result<(), String> {
    unsafe {
        if open_clipboard().is_none() {
            return Err("Failed to open clipboard.".to_string());
        }
        let result = (|| {
            EmptyClipboard().map_err(|e| e.to_string())?;
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes =
                std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            set_clipboard_bytes_locked(CF_UNICODETEXT, bytes)
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(windows)]
fn write_image_platform(dib: &[u8], png: &[u8]) -> Result<(), String> {
    unsafe {
        if open_clipboard().is_none() {
            return Err("Failed to open clipboard.".to_string());
        }
        let result = (|| {
            EmptyClipboard().map_err(|e| e.to_string())?;
            let mut wrote_any = false;
            let mut last_error = String::new();
            match set_clipboard_bytes_locked(CF_DIB, dib) {
                Ok(()) => wrote_any = true,
                Err(error) => last_error = error,
            }
            let png_format = registered_format("PNG");
            if png_format != 0 {
                match set_clipboard_bytes_locked(png_format, png) {
                    Ok(()) => wrote_any = true,
                    Err(error) => {
                        if last_error.is_empty() {
                            last_error = error;
                        }
                    }
                }
            }
            if wrote_any {
                Ok(())
            } else if last_error.is_empty() {
                Err("Failed to write clipboard image.".to_string())
            } else {
                Err(last_error)
            }
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(windows)]
unsafe fn set_clipboard_bytes_locked(format: u32, bytes: &[u8]) -> Result<(), String> {
    let size = bytes.len().max(1);
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, size).map_err(|e| e.to_string())?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        let _ = GlobalFree(hglobal);
        return Err("Failed to lock clipboard memory.".to_string());
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
    let _ = GlobalUnlock(hglobal);
    if let Err(error) = SetClipboardData(format, HANDLE(hglobal.0)) {
        let _ = GlobalFree(hglobal);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_text_platform(_text: &str) -> Result<(), String> {
    Err("Clipboard is only supported on Windows.".to_string())
}

#[cfg(not(windows))]
fn write_image_platform(_dib: &[u8], _png: &[u8]) -> Result<(), String> {
    Err("Clipboard is only supported on Windows.".to_string())
}

fn write_image_bytes(bytes: &[u8]) -> Result<(), String> {
    let decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("Clipboard image is empty.".to_string());
    }
    let dib = build_dib_from_rgba(&rgba);
    let png = encode_png_bytes(&rgba)
        .ok_or_else(|| "Failed to encode clipboard image.".to_string())?;
    begin_write();
    let result = write_image_platform(&dib, &png);
    finish_write();
    result
}

fn encode_png_bytes(rgba: &image::RgbaImage) -> Option<Vec<u8>> {
    let dynamic = image::DynamicImage::ImageRgba8(rgba.clone());
    let mut cursor = Cursor::new(Vec::new());
    dynamic
        .write_to(&mut cursor, image::ImageFormat::Png)
        .ok()?;
    Some(cursor.into_inner())
}

fn encode_rgba_png_data_url(rgba: image::RgbaImage) -> Option<String> {
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = encode_png_bytes(&rgba)?;
    let encoded = B64.encode(bytes);
    limit(format!("data:image/png;base64,{encoded}"))
}

fn build_dib_from_rgba(rgba: &image::RgbaImage) -> Vec<u8> {
    let (width, height) = rgba.dimensions();
    let row_bytes = width as usize * 4;
    let image_size = row_bytes * height as usize;
    let mut dib = Vec::with_capacity(40 + image_size);
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&(image_size as u32).to_le_bytes());
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..height).rev() {
        for x in 0..width {
            let pixel = rgba.get_pixel(x, y).0;
            dib.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    dib
}

fn read_u16_le(data: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = data.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = data.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(data: &[u8], offset: usize) -> Option<i32> {
    read_u32_le(data, offset).map(|value| value as i32)
}

fn extract_mask(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = (mask >> shift) as u64;
    if max == 0 {
        return 0;
    }
    let value = ((pixel & mask) >> shift) as u64;
    ((value * 255 + max / 2) / max) as u8
}

fn palette_rgb(
    dib: &[u8],
    palette_start: usize,
    index: usize,
    entry_size: usize,
    entries: usize,
) -> Option<(u8, u8, u8)> {
    if index >= entries {
        return None;
    }
    let start = palette_start.checked_add(index.checked_mul(entry_size)?)?;
    let entry = dib.get(start..start.checked_add(entry_size)?)?;
    if entry_size == 3 {
        Some((entry[0], entry[1], entry[2]))
    } else {
        Some((entry[2], entry[1], entry[0]))
    }
}

/// Decodes a clipboard CF_DIB / CF_DIBV5 payload (a packed DIB without the
/// 14-byte BMP file header) into RGBA. Supports common uncompressed and
/// bitfield layouts produced by browsers and Windows screenshot tools.
fn decode_dib_to_rgba(dib: &[u8]) -> Option<image::RgbaImage> {
    let header_size = read_u32_le(dib, 0)? as usize;
    if header_size < 12 || header_size > dib.len() {
        return None;
    }

    let (width, height, top_down, bit_count, compression, clr_used, palette_entry_size, mut offset, mut masks, alpha_implicit) =
        if header_size == 12 {
            let width = read_u16_le(dib, 4)? as i32;
            let height = read_u16_le(dib, 6)? as i32;
            let bits = read_u16_le(dib, 10)?;
            (
                width,
                height,
                false,
                bits,
                0u32,
                0u32,
                3usize,
                header_size,
                (0u32, 0u32, 0u32, 0u32),
                false,
            )
        } else if header_size >= 40 {
            let width = read_i32_le(dib, 4)?;
            let raw_height = read_i32_le(dib, 8)?;
            let bits = read_u16_le(dib, 14)?;
            let comp = read_u32_le(dib, 16)?;
            let used = read_u32_le(dib, 32)?;
            let top_down = raw_height < 0;
            let height = raw_height.checked_abs()?;
            if matches!(comp, 4 | 5) {
                let encoded = dib.get(header_size..)?;
                let decoded = image::load_from_memory(encoded).ok()?.to_rgba8();
                return Some(decoded);
            }
            let mut offset = header_size;
            let mut alpha_implicit = false;
            let masks = match comp {
                3 | 6 => {
                    if header_size >= 52 {
                        let r = read_u32_le(dib, 40)?;
                        let g = read_u32_le(dib, 44)?;
                        let b = read_u32_le(dib, 48)?;
                        let a = if header_size >= 56 {
                            read_u32_le(dib, 52).unwrap_or(0)
                        } else {
                            0
                        };
                        (r, g, b, a)
                    } else {
                        let r = read_u32_le(dib, 40)?;
                        let g = read_u32_le(dib, 44)?;
                        let b = read_u32_le(dib, 48)?;
                        let has_alpha = comp == 6;
                        let a = if has_alpha {
                            read_u32_le(dib, 52).unwrap_or(0)
                        } else {
                            0
                        };
                        offset = offset.checked_add(if has_alpha { 16 } else { 12 })?;
                        (r, g, b, a)
                    }
                }
                0 => match bits {
                    32 => {
                        alpha_implicit = true;
                        (0x00FF0000, 0x0000FF00, 0x000000FF, 0xFF000000)
                    }
                    16 => (0x7C00, 0x03E0, 0x001F, 0),
                    _ => (0, 0, 0, 0),
                },
                _ => return None,
            };
            (
                width,
                height,
                top_down,
                bits,
                comp,
                used,
                4usize,
                offset,
                masks,
                alpha_implicit,
            )
        } else {
            return None;
        };

    if width <= 0 || height <= 0 || width > 32768 || height > 32768 {
        return None;
    }
    if !matches!(bit_count, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    if matches!(bit_count, 16 | 32) && compression == 0 && masks.0 == 0 {
        masks = (0x7C00, 0x03E0, 0x001F, 0);
    }

    let width_usize = width as usize;
    let height_usize = height as usize;
    let bit_count_usize = bit_count as usize;

    let palette_start = offset;
    let palette_entries = if bit_count_usize <= 8 {
        let entries = if clr_used > 0 {
            clr_used as usize
        } else {
            1usize << bit_count_usize
        };
        if entries > 256 {
            return None;
        }
        let palette_bytes = entries.checked_mul(palette_entry_size)?;
        if palette_start.checked_add(palette_bytes)? > dib.len() {
            return None;
        }
        offset = palette_start + palette_bytes;
        entries
    } else {
        0
    };

    let row_bytes = width_usize
        .checked_mul(bit_count_usize)?
        .checked_add(31)?
        / 32
        * 4;
    let total_pixels = width_usize.checked_mul(height_usize)?;
    let mut rgba = Vec::with_capacity(total_pixels.checked_mul(4)?);
    let mut any_explicit_alpha = false;

    for y in 0..height_usize {
        let source_row = if top_down { y } else { height_usize - 1 - y };
        let row_start = offset.checked_add(source_row.checked_mul(row_bytes)?)?;
        let row = dib.get(row_start..row_start.checked_add(row_bytes)?)?;
        for x in 0..width_usize {
            let (r, g, b, mut a) = match bit_count_usize {
                32 => {
                    let pixel = read_u32_le(row, x.checked_mul(4)?)?;
                    let alpha = if masks.3 != 0 {
                        extract_mask(pixel, masks.3)
                    } else {
                        255
                    };
                    if alpha != 0 {
                        any_explicit_alpha = true;
                    }
                    (
                        extract_mask(pixel, masks.0),
                        extract_mask(pixel, masks.1),
                        extract_mask(pixel, masks.2),
                        alpha,
                    )
                }
                24 => {
                    let base = x.checked_mul(3)?;
                    let pixel = row.get(base..base + 3)?;
                    (pixel[2], pixel[1], pixel[0], 255)
                }
                16 => {
                    let pixel = read_u16_le(row, x.checked_mul(2)?)? as u32;
                    let alpha = if masks.3 != 0 {
                        extract_mask(pixel, masks.3)
                    } else {
                        255
                    };
                    if alpha != 0 {
                        any_explicit_alpha = true;
                    }
                    (
                        extract_mask(pixel, masks.0),
                        extract_mask(pixel, masks.1),
                        extract_mask(pixel, masks.2),
                        alpha,
                    )
                }
                8 => {
                    let index = *row.get(x)? as usize;
                    let (r, g, b) = palette_rgb(
                        dib,
                        palette_start,
                        index,
                        palette_entry_size,
                        palette_entries,
                    )?;
                    (r, g, b, 255)
                }
                4 => {
                    let byte = *row.get(x / 2)?;
                    let index = (if x % 2 == 0 { byte >> 4 } else { byte & 0x0F }) as usize;
                    let (r, g, b) = palette_rgb(
                        dib,
                        palette_start,
                        index,
                        palette_entry_size,
                        palette_entries,
                    )?;
                    (r, g, b, 255)
                }
                1 => {
                    let byte = *row.get(x / 8)?;
                    let index = ((byte >> (7 - (x % 8))) & 1) as usize;
                    let (r, g, b) = palette_rgb(
                        dib,
                        palette_start,
                        index,
                        palette_entry_size,
                        palette_entries,
                    )?;
                    (r, g, b, 255)
                }
                _ => return None,
            };
            if alpha_implicit && a == 0 {
                a = 255;
            }
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }

    if alpha_implicit && !any_explicit_alpha {
        // Old 32bpp BI_RGB DIBs often leave the alpha byte zeroed; treat them
        // as opaque rather than transparent.
        for chunk in rgba.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
    }

    image::RgbaImage::from_raw(width as u32, height as u32, rgba)
}

fn decode_image_data_url(content: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(rest) = content.strip_prefix("data:image/") else {
        return Ok(None);
    };
    let Some((subtype, payload)) = rest.split_once(";base64,") else {
        return Ok(None);
    };
    let subtype = subtype.to_ascii_lowercase();
    if !matches!(subtype.as_str(), "png" | "jpeg" | "jpg" | "webp") {
        return Ok(None);
    }
    B64.decode(payload.trim())
        .map(Some)
        .map_err(|e| format!("Clipboard image was not valid base64: {e}"))
}

fn limit(value: String) -> Option<String> {
    if value.len() > MAX_ENCODED_CHARS {
        None
    } else {
        Some(value)
    }
}

fn begin_write() {
    WRITE_IN_PROGRESS.store(true, Ordering::SeqCst);
}

fn finish_write() {
    let seq = current_sequence();
    SUPPRESSED_SEQUENCE.store(seq, Ordering::SeqCst);
    HAS_SUPPRESSED_SEQUENCE.store(true, Ordering::SeqCst);
    WRITE_IN_PROGRESS.store(false, Ordering::SeqCst);
}

fn is_suppressed(seq: u32) -> bool {
    HAS_SUPPRESSED_SEQUENCE.load(Ordering::SeqCst)
        && SUPPRESSED_SEQUENCE.load(Ordering::SeqCst) == seq
}

#[cfg(windows)]
fn current_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(not(windows))]
fn current_sequence() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::decode_dib_to_rgba;
    use super::decode_image_data_url;
    use super::build_dib_from_rgba;

    #[test]
    fn plain_text_is_not_an_image() {
        assert!(decode_image_data_url("hello").unwrap().is_none());
    }

    #[test]
    fn decodes_png_data_url() {
        let bytes = decode_image_data_url("data:image/png;base64,aGk=").unwrap();
        assert_eq!(bytes.unwrap(), b"hi");
    }

    #[test]
    fn dib_round_trip_preserves_pixels() {
        let mut image = image::RgbaImage::new(2, 1);
        image.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
        image.put_pixel(1, 0, image::Rgba([40, 50, 60, 255]));
        let dib = build_dib_from_rgba(&image);
        let decoded = decode_dib_to_rgba(&dib).expect("decoded");
        assert_eq!(decoded.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(decoded.get_pixel(1, 0).0, [40, 50, 60, 255]);
    }
}
