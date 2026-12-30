//! Thin Win32 helpers that are not about layout: paths, the clipboard, the file picker,
//! Explorer's "show in folder", DWM window attributes and the app icon.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, CreateCompatibleDC, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OPENFILENAMEW};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, ICONINFO, SW_SHOWNORMAL,
};

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Absolute path without the `\\?\` prefix, for showing and for Restart Manager.
pub fn absolute_path(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        abs
    }
}

/// `\\?\`-prefixed UTF-16 for Win32 file APIs, so long paths and streams work.
pub fn extended_wide(p: &Path) -> Vec<u16> {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy().replace('/', "\\");
    let ext = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\?\UNC\{rest}")
    } else if s.starts_with(r"\\?\") {
        s
    } else if let Some(rest) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{rest}")
    } else {
        format!(r"\\?\{s}")
    };
    to_wide(&ext)
}

/// Makes the process per-monitor DPI aware before any window exists.
pub fn enable_dpi_awareness() {
    unsafe {
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
        let ctx: *mut c_void = -4isize as *mut c_void;
        if SetProcessDpiAwarenessContext(ctx) == 0 {
            windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
        }
    }
}

pub fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        let system = unsafe { GetDpiForSystem() };
        if system == 0 { 96 } else { system }
    } else {
        dpi
    }
}

/// Puts text on the clipboard as CF_UNICODETEXT. The clipboard is opened with retries because
/// another program may be holding it for a few milliseconds.
pub fn set_clipboard_text(owner: HWND, text: &str) -> bool {
    unsafe {
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(handle);
        if dst.is_null() {
            GlobalUnlock(handle);
            GlobalFree(handle);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dst as *mut u8, bytes);
        GlobalUnlock(handle);
        const CF_UNICODETEXT: u32 = 13;
        if SetClipboardData(CF_UNICODETEXT, handle) == std::ptr::null_mut() {
            GlobalFree(handle);
            CloseClipboard();
            return false;
        }
        // After SetClipboardData succeeds the system owns the memory.
        CloseClipboard();
        true
    }
}

/// The classic Open dialog. `filters` is a list of (label, pattern); "All files" is appended.
pub fn open_file_dialog(owner: HWND, title: &str) -> Option<PathBuf> {
    let mut filter_wide: Vec<u16> = Vec::new();
    for (label, pattern) in [("All files", "*.*")] {
        filter_wide.extend(label.encode_utf16());
        filter_wide.push(0);
        filter_wide.extend(pattern.encode_utf16());
        filter_wide.push(0);
    }
    filter_wide.push(0);
    let mut file_buf = vec![0u16; 32768];
    let title_w = to_wide(title);
    let mut ofn = OPENFILENAMEW::default();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter_wide.as_ptr();
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title_w.as_ptr();
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_HIDEREADONLY: u32 = 0x0000_0004;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let path = from_wide(&file_buf);
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// Opens Explorer with the file selected. This is the only shell call in the program and it
/// only runs when the user presses "Show in folder".
pub fn show_in_folder(path: &Path) {
    let verb = to_wide("open");
    let file = to_wide("explorer.exe");
    let params = to_wide(&format!("/select,\"{}\"", path.display()));
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Tells DWM to draw a dark title bar with rounded corners. Ignored on older Windows builds.
pub fn apply_window_chrome(hwnd: HWND, dark: bool, border: Option<u32>) {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    unsafe {
        let value: i32 = if dark { 1 } else { 0 };
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        let round: i32 = 2; // DWMWCP_ROUND
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        if let Some(bgr) = border {
            const DWMWA_BORDER_COLOR: u32 = 34;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &bgr as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

pub fn caption_color(rgb: crate::look::Rgb) -> u32 {
    (rgb.r as u32) | ((rgb.g as u32) << 8) | ((rgb.b as u32) << 16)
}

// ---------------------------------------------------------------------------------------------
// Icon: drawn by hand into a 32-bit DIB so the exe needs no resource compiler.

fn rounded_rect_alpha(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + r).max(x.min(x1 - r));
    let cy = (y0 + r).max(y.min(y1 - r));
    let dx = x - cx;
    let dy = y - cy;
    let dist = (dx * dx + dy * dy).sqrt();
    if x >= x0 && x <= x1 && y >= y0 && y <= y1 {
        // inside the bounding box: only the corner regions can be outside the rounded shape
        if (x < x0 + r || x > x1 - r) && (y < y0 + r || y > y1 - r) {
            (r - dist + 0.5).clamp(0.0, 1.0)
        } else {
            1.0
        }
    } else {
        0.0
    }
}

fn over(dst: &mut [f32; 4], src: [f32; 4], coverage: f32) {
    let sa = (src[3] * coverage).clamp(0.0, 1.0);
    let da = dst[3];
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }
    for i in 0..3 {
        dst[i] = (src[i] * sa + dst[i] * da * (1.0 - sa)) / out_a;
    }
    dst[3] = out_a;
}

/// RustyLens mark: a dark tile, a page, and the lens ring in the accent colour.
pub fn make_app_icon(accent: crate::look::Rgb, dark: bool) -> isize {
    let size = 32u32;
    let mut pixels = vec![0u32; (size * size) as usize];
    let accent_f = [accent.r as f32 / 255.0, accent.g as f32 / 255.0, accent.b as f32 / 255.0, 1.0];
    let tile = if dark { [0.075, 0.09, 0.11, 1.0] } else { [0.10, 0.12, 0.145, 1.0] };
    let page = [0.95, 0.96, 0.97, 1.0];
    let fold = [0.70, 0.75, 0.79, 1.0];
    let ink = [0.42, 0.48, 0.54, 1.0];
    for py in 0..size {
        for px in 0..size {
            let mut c = [0.0f32; 4];
            let samples = 4;
            let mut acc = [0.0f32; 4];
            for sy in 0..samples {
                for sx in 0..samples {
                    let x = px as f32 + (sx as f32 + 0.5) / samples as f32;
                    let y = py as f32 + (sy as f32 + 0.5) / samples as f32;
                    let mut s = [0.0f32; 4];
                    // tile
                    let cov = rounded_rect_alpha(x, y, 1.5, 1.5, 30.5, 30.5, 7.0);
                    over(&mut s, tile, cov);
                    // page with a folded top-right corner
                    let on_page = x >= 8.5 && x <= 21.5 && y >= 6.0 && y <= 21.0;
                    let fold_cut = (x - 16.5) + (y - 11.0) > 5.0 && x > 16.5 && y < 11.0;
                    if on_page && !fold_cut {
                        over(&mut s, page, 1.0);
                    }
                    if x >= 16.5 && x <= 21.5 && y >= 6.0 && y <= 11.0 && (x - 16.5) + (y - 11.0) <= 5.0 {
                        over(&mut s, fold, 1.0);
                    }
                    // text lines
                    for ly in [12.0f32, 15.0, 18.0] {
                        if y >= ly && y < ly + 1.3 && x >= 11.0 && x <= if ly > 17.0 { 16.0 } else { 18.5 } {
                            over(&mut s, ink, 1.0);
                        }
                    }
                    // lens ring + handle
                    let dx = x - 19.5;
                    let dy = y - 19.5;
                    let dist = (dx * dx + dy * dy).sqrt();
                    if (dist - 5.6).abs() <= 1.7 {
                        over(&mut s, accent_f, 1.0);
                    } else if dist < 3.9 {
                        // the glass inside the ring stays dark so the lens reads at 16 px too
                        over(&mut s, tile, 1.0);
                    }
                    // handle: thick segment from (23.6,23.6) to (28.2,28.2)
                    let hx = x - 23.6;
                    let hy = y - 23.6;
                    let t = (hx + hy) / 2.0;
                    let perp = (hx - hy).abs() / 2.0f32.sqrt();
                    if t >= -0.4 && t <= 6.6 && perp <= 1.65 {
                        over(&mut s, accent_f, 1.0);
                    }
                    for i in 0..4 {
                        acc[i] += s[i];
                    }
                }
            }
            for i in 0..4 {
                c[i] = acc[i] / (samples * samples) as f32;
            }
            let a = c[3];
            let to_b = |v: f32| (v * a * 255.0).round().clamp(0.0, 255.0) as u32;
            pixels[(py * size + px) as usize] =
                to_b(c[2]) | (to_b(c[1]) << 8) | (to_b(c[0]) << 16) | ((a * 255.0).round().clamp(0.0, 255.0) as u32) << 24;
        }
    }
    unsafe {
        let dc: HDC = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return 0;
        }
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            },
            ..std::mem::zeroed()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let color: HBITMAP = CreateDIBSection(
            dc,
            &mut bi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if color.is_null() || bits.is_null() {
            DeleteDC(dc);
            return 0;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
        let old: HGDIOBJ = SelectObject(dc, color as HGDIOBJ);
        // 1 bpp, 32-bit aligned rows: 4 bytes a row, all zero so the AND mask keeps every pixel.
        let mask_bits = [0u8; 4 * 32];
        let mask: HBITMAP = CreateBitmap(size as i32, size as i32, 1, 1, mask_bits.as_ptr() as *const c_void);
        SelectObject(dc, old);
        DeleteDC(dc);
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color as HGDIOBJ);
        DeleteObject(mask as HGDIOBJ);
        if icon.is_null() {
            0
        } else {
            icon as isize
        }
    }
}

pub fn destroy_icon(icon: isize) {
    if icon != 0 {
        unsafe {
            DestroyIcon(icon as _);
        }
    }
}
