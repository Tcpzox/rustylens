//! The window: one custom-drawn page (no child controls), a deterministic layout, GDI
//! double-buffered painting, keyboard focus and hit regions built during paint.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, GetStockObject, GetTextExtentPoint32W,
    IntersectClipRect, InvalidateRect, RestoreDC, RoundRect, SaveDC, SelectObject, SetBkMode,
    SetTextColor, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_EDITCONTROL,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FF_MODERN, FF_SWISS, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC, HFONT,
    HGDIOBJ, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_ESCAPE, VK_F5, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MINMAXINFO, MSG, SW_SHOWNORMAL, WM_APP, WM_CLOSE,
    WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SETICON, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::hash::{self, Digest, HashOutcome};
use crate::i18n::{strings, Lang};
use crate::inspect::{
    self, human_size, Inspection, Lockers, Preview, MAX_STREAM_ROWS,
};
use crate::look::{self, Look, LookWatcher, Palette, Rgb};
use crate::win;

pub const WM_APP_HASH_PROGRESS: u32 = WM_APP + 1;
pub const WM_APP_HASH_DONE: u32 = WM_APP + 2;
const TIMER_POLL: usize = 1;
const TIMER_TOAST: usize = 2;
const POLL_MS: u32 = 650;
const RECENT_MAX: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ChooseFile,
    CopyReport,
    Refresh,
    ShowInFolder,
    Unblock,
    CopyHash,
    RetryHash,
    ClearRecent,
    OpenRecent(usize),
}

#[derive(Clone, Debug)]
pub enum HashState {
    Idle,
    Running { percent: u32 },
    Done(Digest),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub name: String,
}

// ---------------------------------------------------------------------------------------------
// GDI resources owned by the app

pub struct Fonts {
    pub h1: HFONT,
    pub h2: HFONT,
    pub body: HFONT,
    pub body_bold: HFONT,
    pub small: HFONT,
    pub small_bold: HFONT,
    pub tiny: HFONT,
    pub mono: HFONT,
    pub mono_small: HFONT,
    pub button: HFONT,
    pub logo: HFONT,
}

fn make_font(face: &str, px: f32, weight: i32, family: u32) -> HFONT {
    let wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        CreateFontW(
            -px.round().max(6.0) as i32,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            family,
            wide.as_ptr(),
        )
    }
}

impl Fonts {
    fn new(face: &str, k: f32) -> Fonts {
        let f = |px: f32, weight: u32, family: u8, name: &str| make_font(name, px * k, weight as i32, family as u32);
        let mono = "Cascadia Mono";
        Fonts {
            h1: f(21.0, FW_SEMIBOLD, FF_SWISS, face),
            h2: f(15.0, FW_SEMIBOLD, FF_SWISS, face),
            body: f(13.5, FW_NORMAL, FF_SWISS, face),
            body_bold: f(13.5, FW_SEMIBOLD, FF_SWISS, face),
            small: f(12.0, FW_NORMAL, FF_SWISS, face),
            small_bold: f(12.0, FW_SEMIBOLD, FF_SWISS, face),
            tiny: f(11.0, FW_NORMAL, FF_SWISS, face),
            mono: f(12.4, FW_NORMAL, FF_MODERN, mono),
            mono_small: f(11.0, FW_NORMAL, FF_MODERN, mono),
            button: f(13.0, FW_SEMIBOLD, FF_SWISS, face),
            logo: f(25.0, FW_SEMIBOLD, FF_SWISS, face),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [
            self.h1, self.h2, self.body, self.body_bold, self.small, self.small_bold, self.tiny,
            self.mono, self.mono_small, self.button, self.logo,
        ] {
            if !f.is_null() {
                unsafe { DeleteObject(f as HGDIOBJ) };
            }
        }
    }
}

struct BackBuffer {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl BackBuffer {
    fn new(w: i32, h: i32) -> Option<BackBuffer> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                },
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp as HGDIOBJ);
            Some(BackBuffer { dc, bmp, old, w, h })
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp as HGDIOBJ);
            DeleteDC(self.dc);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Application state

struct App {
    pub hwnd: HWND,
    pub look: Look,
    pub palette: Palette,
    pub lang: Lang,
    pub watcher: LookWatcher,
    pub file: Option<Inspection>,
    pub error: Option<String>,
    pub hash: HashState,
    pub hash_job: u64,
    pub cancel: Option<Arc<AtomicBool>>,
    pub recent: Vec<RecentEntry>,
    pub hover: Option<Action>,
    pub pressed: Option<Action>,
    pub focus: Option<Action>,
    pub hot: Vec<(RECT, Action)>,
    pub toast: Option<(String, Instant)>,
    pub toast_timer: bool,
    pub dpi: u32,
    pub scale: f32,
    pub width: i32,
    pub height: i32,
    pub scroll: i32,
    pub content_top: i32,
    pub content_height: i32,
    pub view_height: i32,
    pub fonts: Fonts,
    pub back: Option<BackBuffer>,
    pub icon: isize,
    pub icon_accent: Option<Rgb>,
    pub tracking: bool,
    pub poll_timer: bool,
    pub data_dir: Option<PathBuf>,
    pub cursor_arrow: isize,
    pub cursor_hand: isize,
}

impl App {
    fn ui_scale(&self) -> f32 {
        let dpi = if self.dpi == 0 { 96 } else { self.dpi };
        (dpi as f32 / 96.0) * (self.look.text_percent / 100.0)
    }

    fn rebuild_fonts(&mut self) {
        self.scale = self.ui_scale();
        self.fonts = Fonts::new(&self.look.font, self.scale);
    }

    fn refresh_icon(&mut self) {
        let accent = self.palette.accent;
        if self.icon_accent == Some(accent) && self.icon != 0 {
            return;
        }
        let new_icon = win::make_app_icon(accent, self.palette.dark);
        if new_icon != 0 {
            if self.icon != 0 {
                win::destroy_icon(self.icon);
            }
            self.icon = new_icon;
            self.icon_accent = Some(accent);
            if !self.hwnd.is_null() {
                unsafe {
                    SendMessageW(self.hwnd, WM_SETICON, ICON_BIG as WPARAM, new_icon as LPARAM);
                    SendMessageW(self.hwnd, WM_SETICON, ICON_SMALL as WPARAM, new_icon as LPARAM);
                }
            }
        }
    }

    fn apply_look(&mut self, look: Look) {
        self.lang = Lang::from_code(&look.language);
        self.palette = look.palette();
        self.look = look;
        self.rebuild_fonts();
        self.refresh_icon();
        if !self.hwnd.is_null() {
            win::apply_window_chrome(self.hwnd, self.palette.dark, Some(win::caption_color(self.palette.bg)));
        }
    }

    fn update_title(&self) {
        let title = match &self.file {
            Some(f) => format!("RustyLens — {}", f.name),
            None => "RustyLens".to_string(),
        };
        let wide = win::to_wide(&title);
        unsafe {
            SetWindowTextW(self.hwnd, wide.as_ptr());
        }
    }

    fn clear_interaction(&mut self) {
        self.hover = None;
        self.pressed = None;
        self.focus = None;
        self.scroll = 0;
    }

    fn show_toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(self.hwnd, TIMER_TOAST, 1900, None);
            }
            self.toast_timer = true;
        }
        self.invalidate();
    }

    fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }

    fn cancel_hash(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.hash_job += 1;
    }

    fn start_hash(&mut self) {
        self.cancel_hash();
        self.hash = HashState::Idle;
        let Some(info) = &self.file else { return };
        if info.is_dir {
            return;
        }
        let path = info.path.clone();
        let total = info.size;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let generation = self.hash_job;
        self.hash = HashState::Running { percent: 0 };
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let outcome = hash::hash_file(&path, &cancel, &|done, _total| {
                let pct = if total > 0 { ((done.min(total) * 100) / total) as u32 } else { 100 };
                unsafe {
                    PostMessageW(hwnd as HWND, WM_APP_HASH_PROGRESS, generation as WPARAM, pct as LPARAM);
                }
            });
            let boxed = Box::into_raw(Box::new(outcome)) as isize;
            let posted = unsafe { PostMessageW(hwnd as HWND, WM_APP_HASH_DONE, generation as WPARAM, boxed) };
            if posted == 0 {
                // The window is gone; reclaim the box so nothing leaks before process exit.
                unsafe {
                    drop(Box::from_raw(boxed as *mut HashOutcome));
                }
            }
        });
    }

    fn remember_recent(&mut self, path: PathBuf, name: String) {
        // Windows paths compare without case; the key is only the spelling of the same path.
        let key = path.to_string_lossy().to_lowercase();
        self.recent.retain(|r| r.path.to_string_lossy().to_lowercase() != key);
        self.recent.insert(0, RecentEntry { path, name });
        self.recent.truncate(RECENT_MAX);
        save_recent(self.data_dir.as_deref(), &self.recent);
    }

    /// Inspects `path` and starts hashing. An error replaces the page with a readable message.
    pub fn open_path(&mut self, path: &Path) {
        self.clear_interaction();
        self.cancel_hash();
        self.hash = HashState::Idle;
        match inspect::inspect(path) {
            Ok(info) => {
                self.error = None;
                let path = info.path.clone();
                let name = info.name.clone();
                let is_dir = info.is_dir;
                self.file = Some(info);
                self.update_title();
                self.remember_recent(path, name);
                if !is_dir {
                    self.start_hash();
                }
            }
            Err(e) => {
                self.file = None;
                self.error = Some(e.message(strings(self.lang)));
                self.update_title();
            }
        }
        self.invalidate();
    }

    /// Re-reads the current file without disturbing the running hash when nothing about the
    /// content changed (used after Unblock and Refresh).
    fn reinspect(&mut self) {
        let Some(path) = self.file.as_ref().map(|f| f.path.clone()) else { return };
        match inspect::inspect(&path) {
            Ok(info) => {
                self.error = None;
                self.file = Some(info);
            }
            Err(e) => {
                self.file = None;
                self.error = Some(e.message(strings(self.lang)));
            }
        }
        self.invalidate();
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::ChooseFile => {
                let title = strings(self.lang).dialog_title.to_string();
                if let Some(path) = win::open_file_dialog(self.hwnd, &title) {
                    self.open_path(&path);
                }
            }
            Action::CopyReport => {
                if let Some(info) = &self.file {
                    let s = strings(self.lang);
                    let digest = match &self.hash {
                        HashState::Done(d) => Some(d),
                        _ => None,
                    };
                    let note = match &self.hash {
                        HashState::Running { .. } => Some(s.hashing),
                        HashState::Failed(_) => Some(s.hash_failed),
                        _ => None,
                    };
                    let report = inspect::build_report(info, digest, note, &self.look, s);
                    if win::set_clipboard_text(self.hwnd, &report) {
                        self.show_toast(s.copied);
                    }
                }
            }
            Action::Refresh => {
                self.cancel_hash();
                self.hash = HashState::Idle;
                self.reinspect();
                if self.file.as_ref().is_some_and(|f| !f.is_dir) {
                    self.start_hash();
                }
            }
            Action::ShowInFolder => {
                if let Some(info) = &self.file {
                    win::show_in_folder(&info.path);
                }
            }
            Action::Unblock => {
                let Some(path) = self.file.as_ref().map(|f| f.path.clone()) else { return };
                let s = strings(self.lang);
                match inspect::unblock(&path) {
                    Ok(_) => {
                        self.reinspect();
                        self.show_toast(s.unblock_done);
                    }
                    Err(_) => self.show_toast(s.unblock_failed),
                }
            }
            Action::CopyHash => {
                if let HashState::Done(d) = &self.hash {
                    let sha = d.sha256.clone();
                    let s = strings(self.lang);
                    if win::set_clipboard_text(self.hwnd, &sha) {
                        self.show_toast(s.copied_hash);
                    }
                }
            }
            Action::RetryHash => {
                if self.file.is_some() {
                    self.start_hash();
                    self.invalidate();
                }
            }
            Action::ClearRecent => {
                self.recent.clear();
                save_recent(self.data_dir.as_deref(), &self.recent);
                self.focus = None;
                self.hover = None;
                self.invalidate();
            }
            Action::OpenRecent(index) => {
                let Some(entry) = self.recent.get(index).cloned() else { return };
                if entry.path.exists() {
                    self.open_path(&entry.path);
                } else {
                    self.recent.retain(|r| r.path != entry.path);
                    save_recent(self.data_dir.as_deref(), &self.recent);
                    self.show_toast(strings(self.lang).err_not_found);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Recent list on disk: only paths the user opened, nothing else.

pub fn load_recent(data_dir: Option<&Path>) -> Vec<RecentEntry> {
    let Some(dir) = data_dir else { return Vec::new() };
    let Ok(text) = std::fs::read_to_string(dir.join("recent.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(items) = v.get("recent").and_then(|r| r.as_array()) {
        for item in items {
            let Some(s) = item.as_str() else { continue };
            let path = PathBuf::from(s);
            if path.is_file() {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| s.to_string());
                if !out.iter().any(|r: &RecentEntry| r.path == path) {
                    out.push(RecentEntry { path, name });
                }
            }
            if out.len() >= RECENT_MAX {
                break;
            }
        }
    }
    out
}

pub fn save_recent(data_dir: Option<&Path>, recent: &[RecentEntry]) {
    let Some(dir) = data_dir else { return };
    let _ = std::fs::create_dir_all(dir);
    let list: Vec<String> = recent.iter().map(|r| r.path.to_string_lossy().into_owned()).collect();
    let value = serde_json::json!({ "version": 1, "recent": list });
    if let Ok(text) = serde_json::to_string_pretty(&value) {
        let tmp = dir.join("recent.json.tmp");
        if std::fs::write(&tmp, text.as_bytes()).is_ok() {
            if std::fs::rename(&tmp, dir.join("recent.json")).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

/// `%APPDATA%\rustylens`, or `<RUSTYFILES_CONFIG_DIR>\rustylens` in a test or portable copy.
pub fn data_directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("rustylens"));
    }
    std::env::var_os("APPDATA").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("rustylens"))
}

// ---------------------------------------------------------------------------------------------
// Small geometry type

#[derive(Clone, Copy, Debug)]
struct R {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl R {
    fn rect(self) -> RECT {
        RECT { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    fn intersect(self, other: R) -> Option<R> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        (x1 > x0 && y1 > y0).then_some(R { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

fn colorref(c: Rgb) -> u32 {
    (c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16)
}

// ---------------------------------------------------------------------------------------------
// Painter: immediate-mode GDI helpers over the back buffer

struct Painter<'a> {
    hdc: HDC,
    k: f32,
    pal: Palette,
    fonts: &'a Fonts,
    hover: Option<Action>,
    pressed: Option<Action>,
    focus: Option<Action>,
    clip: Option<R>,
    hot: Vec<(RECT, Action)>,
}

impl<'a> Painter<'a> {
    fn s(&self, v: f32) -> i32 {
        (v * self.k).round() as i32
    }

    fn fill(&self, r: R, color: Rgb) {
        unsafe {
            let brush = CreateSolidBrush(colorref(color));
            let old = SelectObject(self.hdc, brush as HGDIOBJ);
            let rc = r.rect();
            windows_sys::Win32::Graphics::Gdi::FillRect(self.hdc, &rc, brush);
            SelectObject(self.hdc, old);
            DeleteObject(brush as HGDIOBJ);
        }
    }

    fn round_box(&self, r: R, rad: i32, fill: Rgb, border: Option<(Rgb, i32)>) {
        if r.w <= 0 || r.h <= 0 {
            return;
        }
        unsafe {
            let brush = CreateSolidBrush(colorref(fill));
            let (pen, delete_pen) = match border {
                Some((c, width)) => (CreatePen(PS_SOLID, width, colorref(c)), true),
                None => (GetStockObject(NULL_PEN), false),
            };
            let old_brush = SelectObject(self.hdc, brush as HGDIOBJ);
            let old_pen = SelectObject(self.hdc, pen as HGDIOBJ);
            RoundRect(self.hdc, r.x, r.y, r.x + r.w, r.y + r.h, rad * 2, rad * 2);
            SelectObject(self.hdc, old_pen);
            SelectObject(self.hdc, old_brush);
            DeleteObject(brush as HGDIOBJ);
            if delete_pen {
                DeleteObject(pen as HGDIOBJ);
            }
        }
    }

    fn line(&self, x1: i32, y1: i32, x2: i32, y2: i32, color: Rgb) {
        self.thick_line(x1, y1, x2, y2, 1, color);
    }

    fn thick_line(&self, x1: i32, y1: i32, x2: i32, y2: i32, width: i32, color: Rgb) {
        unsafe {
            let pen = CreatePen(PS_SOLID, width.max(1), colorref(color));
            let old = SelectObject(self.hdc, pen as HGDIOBJ);
            windows_sys::Win32::Graphics::Gdi::MoveToEx(self.hdc, x1, y1, std::ptr::null_mut());
            windows_sys::Win32::Graphics::Gdi::LineTo(self.hdc, x2, y2);
            SelectObject(self.hdc, old);
            DeleteObject(pen as HGDIOBJ);
        }
    }

    fn text(&self, font: HFONT, color: Rgb, text: &str, r: R, flags: u32) {
        if text.is_empty() || r.w <= 0 || r.h <= 0 {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = r.rect();
        unsafe {
            let old = SelectObject(self.hdc, font as HGDIOBJ);
            SetBkMode(self.hdc, TRANSPARENT as i32);
            SetTextColor(self.hdc, colorref(color));
            DrawTextW(self.hdc, wide.as_ptr(), wide.len() as i32, &mut rc, flags | DT_NOPREFIX);
            SelectObject(self.hdc, old);
        }
    }

    fn text_width(&self, font: HFONT, text: &str) -> i32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
        unsafe {
            let old = SelectObject(self.hdc, font as HGDIOBJ);
            GetTextExtentPoint32W(self.hdc, wide.as_ptr(), wide.len() as i32, &mut size);
            SelectObject(self.hdc, old);
        }
        size.cx
    }

    fn register_hot(&mut self, r: R, action: Action) {
        let clipped = match self.clip {
            Some(c) => r.intersect(c),
            None => Some(r),
        };
        if let Some(c) = clipped {
            self.hot.push((c.rect(), action));
        }
    }

    fn button(&mut self, action: Action, r: R, label: &str, kind: Btn) {
        let pal = self.pal;
        let hovered = self.hover == Some(action);
        let pressed = self.pressed == Some(action) && hovered;
        let lift = if pal.dark { Rgb::new(255, 255, 255) } else { Rgb::new(0, 0, 0) };
        let (fill, border, fg, rad) = match kind {
            Btn::Primary => {
                let f = if pressed {
                    pal.accent.mix(lift, 0.22)
                } else if hovered {
                    pal.accent.mix(lift, 0.12)
                } else {
                    pal.accent
                };
                (f, None, pal.accent_text, self.s(8.0))
            }
            Btn::Secondary => {
                let f = if pressed { pal.pressed } else if hovered { pal.hover } else { pal.card };
                (f, Some((pal.border, 1)), pal.text, self.s(8.0))
            }
            Btn::Danger => {
                let f = if pressed { pal.pressed } else if hovered { pal.hover } else { pal.card };
                (f, Some((pal.border, 1)), pal.danger, self.s(8.0))
            }
            Btn::Ghost => {
                let f = if pressed { pal.pressed } else if hovered { pal.hover } else { pal.card };
                (f, None, pal.text_secondary, self.s(7.0))
            }
        };
        self.round_box(r, rad, fill, border);
        self.text(self.fonts.button, fg, label, r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        if self.focus == Some(action) {
            let pad = self.s(3.0);
            let focus_r = R { x: r.x - pad, y: r.y - pad, w: r.w + pad * 2, h: r.h + pad * 2 };
            self.round_box(focus_r, rad + pad, fill, Some((pal.accent, self.s(2.0).max(1))));
            self.round_box(r, rad, fill, border);
            self.text(self.fonts.button, fg, label, r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        self.register_hot(r, action);
    }

    fn button_width(&self, label: &str, pad: f32) -> i32 {
        self.text_width(self.fonts.button, label) + self.s(pad) * 2
    }
}

/// RustyLens mark drawn with GDI: accent ring and handle over a card, page beside it.
fn logo_mark(p: &Painter, x: i32, y: i32, size: i32) {
    let pal = p.pal;
    let tile = if pal.dark { pal.card.mix(pal.accent, 0.10) } else { pal.bg };
    p.round_box(R { x, y, w: size, h: size }, (size as f32 * 0.26) as i32, tile, Some((pal.border, 1)));
    // page
    let pw = (size as f32 * 0.34) as i32;
    let ph = (size as f32 * 0.46) as i32;
    let px = x + (size as f32 * 0.24) as i32;
    let py = y + (size as f32 * 0.20) as i32;
    p.round_box(R { x: px, y: py, w: pw, h: ph }, (size as f32 * 0.05) as i32, pal.text, None);
    for i in 0..3 {
        let lw = if i == 2 { (pw as f32 * 0.5) as i32 } else { (pw as f32 * 0.62) as i32 };
        let ly = py + (ph as f32 * (0.30 + 0.20 * i as f32)) as i32;
        p.round_box(R { x: px + (pw as f32 * 0.2) as i32, y: ly, w: lw, h: (size as f32 * 0.045).max(1.0) as i32 }, 1, pal.accent.mix(pal.card, 0.55), None);
    }
    // lens ring
    let cx = x + (size as f32 * 0.62) as i32;
    let cy = y + (size as f32 * 0.62) as i32;
    let outer = (size as f32 * 0.21) as i32;
    let thick = (size as f32 * 0.075).max(1.5) as i32;
    p.round_box(R { x: cx - outer, y: cy - outer, w: outer * 2, h: outer * 2 }, outer, pal.accent, None);
    let inner = outer - thick;
    p.round_box(R { x: cx - inner, y: cy - inner, w: inner * 2, h: inner * 2 }, inner, tile, None);
    // handle: a thick diagonal stroke leaving the ring at 45 degrees
    let hx = cx + (outer as f32 * 0.70) as i32;
    let hy = cy + (outer as f32 * 0.70) as i32;
    let len = (size as f32 * 0.20) as i32;
    let hw = (size as f32 * 0.085).max(2.0) as i32;
    p.thick_line(hx, hy, hx + len, hy + len, hw, pal.accent);
}

// ---------------------------------------------------------------------------------------------
// Paint

fn paint(app: &App, hdc: HDC, w: i32, h: i32) -> (Vec<(RECT, Action)>, i32, i32, i32) {
    let pal = app.palette.clone();
    let s = strings(app.lang);
    let f = &app.fonts;
    let mut p = Painter {
        hdc,
        k: app.scale,
        pal: pal.clone(),
        fonts: f,
        hover: app.hover,
        pressed: app.pressed,
        focus: app.focus,
        clip: None,
        hot: Vec::new(),
    };
    p.fill(R { x: 0, y: 0, w, h }, pal.bg);

    let m = p.s(24.0);
    let top = p.s(18.0);
    let mark = p.s(28.0);
    logo_mark(&p, m, top, mark);
    let name_x = m + mark + p.s(11.0);
    let name_w = p.text_width(f.h2, "RustyLens");
    p.text(f.h2, pal.text, "RustyLens", R { x: name_x, y: top - p.s(1.0), w: name_w + p.s(8.0), h: mark + p.s(2.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    p.text(f.tiny, pal.text_tertiary, s.tagline, R { x: name_x + name_w + p.s(10.0), y: top - p.s(1.0), w: w - (name_x + name_w + p.s(10.0)) - m, h: mark + p.s(2.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

    let mut content_height = 0i32;
    let mut content_top_out = 0i32;
    let mut view_height_out = 0i32;

    match (&app.file, &app.error) {
        (Some(info), _) => {
            // header buttons, right to left
            let bh = p.s(30.0);
            let by = top + (mark - bh) / 2;
            let labels = [s.choose_another, s.copy_report, s.refresh, s.show_in_folder];
            let actions = [Action::ChooseFile, Action::CopyReport, Action::Refresh, Action::ShowInFolder];
            let kinds = [Btn::Primary, Btn::Secondary, Btn::Secondary, Btn::Secondary];
            let gap = p.s(8.0);
            let widths: Vec<i32> = labels.iter().map(|l| p.button_width(l, 13.0)).collect();
            let total: i32 = widths.iter().sum::<i32>() + gap * (labels.len() as i32 - 1);
            let mut bx = w - m - total;
            for i in 0..labels.len() {
                let r = R { x: bx, y: by, w: widths[i], h: bh };
                p.button(actions[i], r, labels[i], kinds[i]);
                bx += widths[i] + gap;
            }

            // file header
            let hy = top + mark + p.s(14.0);
            let badge_text = if info.is_dir {
                s.kind_folder.to_string()
            } else {
                let d = info.kind.detail();
                if d.is_empty() {
                    info.kind.label(s).to_string()
                } else {
                    format!("{} · {}", info.kind.label(s), d)
                }
            };
            let badge_w = (p.text_width(f.small_bold, &badge_text) + p.s(34.0)).min((w as f32 * 0.46) as i32);
            let badge_h = p.s(26.0);
            let badge = R { x: w - m - badge_w, y: hy + p.s(1.0), w: badge_w, h: badge_h };
            p.round_box(badge, badge_h / 2, pal.accent.mix(pal.card, 0.88), Some((pal.border, 1)));
            let dot = p.s(6.0);
            p.round_box(R { x: badge.x + p.s(11.0), y: badge.y + (badge_h - dot) / 2, w: dot, h: dot }, dot / 2, pal.accent, None);
            p.text(f.small_bold, pal.text, &badge_text, R { x: badge.x + p.s(23.0), y: badge.y, w: badge.w - p.s(32.0), h: badge.h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

            let name_r = R { x: m, y: hy, w: w - 2 * m - badge_w - p.s(14.0), h: p.s(28.0) };
            p.text(f.h1, pal.text, &info.name, name_r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            let path_text = info.path.display().to_string();
            p.text(f.small, pal.text_secondary, &path_text, R { x: m, y: hy + p.s(29.0), w: w - 2 * m, h: p.s(19.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS);
            if let Some(err) = &info.read_error {
                p.text(f.tiny, pal.danger, err, R { x: m, y: hy + p.s(47.0), w: w - 2 * m, h: p.s(16.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            }

            let content_top = hy + p.s(56.0);
            let gap_x = p.s(16.0);
            let inner_w = w - 2 * m;
            let left_w = ((inner_w - gap_x) as f32 * 0.41) as i32;
            let right_w = inner_w - gap_x - left_w;
            let lx = m;
            let rx = lx + left_w + gap_x;

            // scroll: clip content below the header, shift by the scroll offset
            let saved = unsafe { SaveDC(hdc) };
            unsafe {
                IntersectClipRect(hdc, 0, content_top, w, h);
            }
            p.clip = Some(R { x: 0, y: content_top, w, h: h - content_top });
            let oy = content_top - app.scroll;

            let l_end = paint_left(&mut p, app, info, lx, oy, left_w);
            let r_end = paint_right(&mut p, app, info, rx, oy, right_w);
            p.clip = None;
            unsafe {
                RestoreDC(hdc, saved);
            }
            let bottom = l_end.max(r_end) - oy;
            content_height = bottom + m;
            content_top_out = content_top;
            view_height_out = (h - content_top).max(0);
        }
        (None, Some(err)) => {
            // error page: a card centered in the window with the message and a way forward
            let cw = (w - 2 * m).min(p.s(560.0));
            let ch = p.s(196.0);
            let cx = (w - cw) / 2;
            let cy = ((h - ch) / 2).max(p.s(90.0));
            p.round_box(R { x: cx, y: cy, w: cw, h: ch }, p.s(14.0), pal.card, Some((pal.border, 1)));
            let dot = p.s(10.0);
            p.round_box(R { x: cx + p.s(24.0), y: cy + p.s(26.0), w: dot, h: dot }, dot / 2, pal.danger, None);
            p.text(f.body_bold, pal.text, err, R { x: cx + p.s(44.0), y: cy + p.s(20.0), w: cw - p.s(68.0), h: p.s(24.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            p.text(f.small, pal.text_secondary, s.drop_hint, R { x: cx + p.s(24.0), y: cy + p.s(54.0), w: cw - p.s(48.0), h: p.s(44.0) }, DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL);
            let bw = p.button_width(s.choose, 16.0);
            p.button(Action::ChooseFile, R { x: cx + p.s(24.0), y: cy + ch - p.s(24.0) - p.s(34.0), w: bw, h: p.s(34.0) }, s.choose, Btn::Primary);
        }
        (None, None) => {
            paint_empty(&mut p, app, w, h, m);
        }
    }

    // toast
    if let Some((msg, at)) = &app.toast {
        if at.elapsed() < Duration::from_millis(1900) {
            let tw = p.text_width(f.small_bold, msg) + p.s(34.0);
            let th = p.s(34.0);
            let tr = R { x: (w - tw) / 2, y: h - p.s(22.0) - th, w: tw, h: th };
            p.round_box(tr, th / 2, pal.accent, None);
            p.text(f.small_bold, pal.accent_text, msg, tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
    }

    (p.hot, content_height, content_top_out, view_height_out)
}

fn paint_empty(p: &mut Painter, app: &App, w: i32, h: i32, m: i32) {
    let pal = p.pal;
    let s = strings(app.lang);
    let f = p.fonts;
    let col_w = (w - 2 * m).min(p.s(680.0));
    let col_x = (w - col_w) / 2;

    // measure the drop card bottom-up so its height fits its wrapped hint
    let hint_w = col_w - p.s(96.0);
    let hint_h = p.s(40.0);
    let card_h = p.s(26.0 + 52.0 + 14.0 + 30.0 + 8.0 + 40.0 + 18.0 + 36.0 + 24.0);
    let card_y = ((h as f32 * 0.16) as i32).max(p.s(76.0));
    let card = R { x: col_x, y: card_y, w: col_w, h: card_h };
    p.round_box(card, p.s(16.0), pal.card, Some((pal.border, 1)));

    let logo = p.s(52.0);
    let mut cy = card_y + p.s(26.0);
    logo_mark(p, col_x + (col_w - logo) / 2, cy, logo);
    cy += logo + p.s(14.0);
    p.text(f.h1, pal.text, s.drop_title, R { x: col_x + p.s(24.0), y: cy, w: col_w - p.s(48.0), h: p.s(30.0) }, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    cy += p.s(30.0) + p.s(6.0);
    p.text(f.small, pal.text_secondary, s.drop_hint, R { x: col_x + (col_w - hint_w) / 2, y: cy, w: hint_w, h: hint_h }, DT_CENTER | DT_WORDBREAK | DT_EDITCONTROL);
    cy += hint_h + p.s(18.0);
    let bw = p.button_width(s.choose, 22.0).max(p.s(176.0));
    let bh = p.s(36.0);
    p.button(Action::ChooseFile, R { x: col_x + (col_w - bw) / 2, y: cy, w: bw, h: bh }, s.choose, Btn::Primary);
    cy += bh + p.s(24.0);

    // recent list
    let mut y = cy + p.s(10.0);
    if !app.recent.is_empty() && y + p.s(60.0) < h {
        p.text(f.small_bold, pal.text_secondary, s.recent, R { x: col_x + p.s(4.0), y, w: col_w / 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let clear_w = p.text_width(f.button, s.clear) + p.s(22.0);
        p.button(Action::ClearRecent, R { x: col_x + col_w - clear_w, y, w: clear_w, h: p.s(24.0) }, s.clear, Btn::Ghost);
        y += p.s(28.0);
        let row_h = p.s(46.0);
        let row_gap = p.s(4.0);
        for (i, entry) in app.recent.iter().enumerate() {
            if y + row_h > h - p.s(8.0) {
                break;
            }
            let row = R { x: col_x, y, w: col_w, h: row_h };
            let hovered = p.hover == Some(Action::OpenRecent(i));
            if hovered {
                p.round_box(row, p.s(10.0), pal.hover, Some((pal.border, 1)));
            } else {
                p.round_box(row, p.s(10.0), pal.card, Some((pal.border, 1)));
            }
            let dot = p.s(7.0);
            p.round_box(R { x: row.x + p.s(14.0), y: row.y + (row_h - dot) / 2, w: dot, h: dot }, dot / 2, pal.accent, None);
            p.text(f.body_bold, pal.text, &entry.name, R { x: row.x + p.s(32.0), y: row.y + p.s(5.0), w: row.w - p.s(46.0), h: p.s(20.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            let parent = entry.path.parent().map(|x| x.display().to_string()).unwrap_or_default();
            p.text(f.tiny, pal.text_tertiary, &parent, R { x: row.x + p.s(32.0), y: row.y + p.s(23.0), w: row.w - p.s(46.0), h: p.s(17.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS);
            p.register_hot(row, Action::OpenRecent(i));
            y += row_h + row_gap;
        }
    }
}

const CARD_TITLE_H: f32 = 42.0;
const CARD_BOTTOM: f32 = 14.0;

fn card_frame(p: &Painter, x: i32, y: i32, w: i32, h: i32) {
    p.round_box(R { x, y, w, h }, p.s(12.0), p.pal.card, Some((p.pal.border, 1)));
}

fn card_title(p: &Painter, x: i32, y: i32, w: i32, title: &str, right: Option<&str>) {
    let pal = p.pal;
    let cp = p.s(16.0);
    let dot = p.s(6.0);
    p.round_box(R { x: x + cp, y: y + p.s(18.0), w: dot, h: dot }, dot / 2, pal.accent, None);
    let right_w = right.map(|r| p.text_width(p.fonts.tiny, r) + p.s(8.0)).unwrap_or(0);
    p.text(p.fonts.small_bold, pal.text_secondary, title, R { x: x + cp + dot + p.s(8.0), y: y + p.s(10.0), w: w - cp * 2 - dot - p.s(8.0) - right_w, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    if let Some(r) = right {
        p.text(p.fonts.tiny, pal.text_tertiary, r, R { x: x + cp, y: y + p.s(11.0), w: w - cp * 2, h: p.s(20.0) }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
    }
}

fn label_value(p: &Painter, x: i32, y: i32, w: i32, label: &str, value: &str, label_w: i32, mono: bool) {
    let pal = p.pal;
    let cp = p.s(16.0);
    let row_h = p.s(23.0);
    p.text(p.fonts.small, pal.text_secondary, label, R { x: x + cp, y, w: label_w, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    let vx = x + cp + label_w;
    let font = if mono { p.fonts.mono_small } else { p.fonts.body };
    p.text(font, pal.text, value, R { x: vx, y, w: x + w - cp - vx, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
}

// ---------------------------------------------------------------------------------------------
// Left column: File, Dates, Checksums

fn paint_left(p: &mut Painter, app: &App, info: &Inspection, x: i32, y: i32, w: i32) -> i32 {
    let pal = p.pal;
    let s = strings(app.lang);
    let f = p.fonts;
    let cp = p.s(16.0);
    let gap = p.s(14.0);
    let row_h = p.s(23.0);
    let mut cy = y;

    // ---- File card
    let mut rows: Vec<(String, String, bool)> = Vec::new();
    if !info.is_dir {
        rows.push((s.size.to_string(), format!("{} ({} {})", human_size(info.size), inspect::group_digits(info.size), s.bytes), false));
        if let Some(disk) = info.size_on_disk {
            if disk != info.size {
                rows.push((s.on_disk.to_string(), human_size(disk), false));
            }
        }
    } else {
        let detail = folder_count(info, s);
        rows.push((s.card_peek.to_string(), detail, false));
    }
    if let Some(n) = info.links {
        rows.push((s.links.to_string(), n.to_string(), false));
    }
    if let Some(id) = info.file_index {
        rows.push((s.file_id.to_string(), format!("0x{id:016X}"), true));
    }
    if let Some(serial) = info.volume_serial {
        rows.push((s.volume.to_string(), format!("0x{serial:08X}"), true));
    }
    let attrs: Vec<&str> = info.attributes.iter().map(|a| s.attribute(*a)).collect();
    rows.push((
        s.attributes.to_string(),
        if attrs.is_empty() { s.none.to_string() } else { attrs.join(", ") },
        false,
    ));
    let h = p.s(CARD_TITLE_H + 4.0) + row_h * rows.len() as i32 + p.s(CARD_BOTTOM);
    card_frame(p, x, cy, w, h);
    card_title(p, x, cy, w, s.card_file, None);
    let mut ty = cy + p.s(CARD_TITLE_H) + p.s(2.0);
    for (label, value, mono) in &rows {
        label_value(p, x, ty, w, label, value, p.s(112.0), *mono);
        ty += row_h;
    }
    cy += h + gap;

    // ---- Dates card
    let dates = [(s.created, &info.created), (s.modified, &info.modified), (s.accessed, &info.accessed)];
    let h = p.s(CARD_TITLE_H + 4.0) + row_h * dates.len() as i32 + p.s(CARD_BOTTOM);
    card_frame(p, x, cy, w, h);
    card_title(p, x, cy, w, s.card_dates, None);
    let mut ty = cy + p.s(CARD_TITLE_H) + p.s(2.0);
    for (label, value) in dates {
        label_value(p, x, ty, w, label, value.as_deref().unwrap_or("—"), p.s(88.0), false);
        ty += row_h;
    }
    cy += h + gap;

    // ---- Checksums card
    enum HashView<'a> {
        Folder,
        Running(u32),
        Done(&'a Digest),
        Failed(&'a str),
        Idle,
    }
    let view = if info.is_dir {
        HashView::Folder
    } else {
        match &app.hash {
            HashState::Idle => HashView::Idle,
            HashState::Running { percent } => HashView::Running(*percent),
            HashState::Done(d) => HashView::Done(d),
            HashState::Failed(e) => HashView::Failed(e),
        }
    };
    let content_h = match &view {
        HashView::Folder | HashView::Idle => p.s(24.0),
        HashView::Running(_) => p.s(44.0),
        HashView::Done(_) => p.s(106.0),
        HashView::Failed(_) => p.s(58.0),
    };
    let h = p.s(CARD_TITLE_H) + content_h + p.s(CARD_BOTTOM);
    card_frame(p, x, cy, w, h);
    card_title(p, x, cy, w, s.card_hash, None);
    let mut ty = cy + p.s(CARD_TITLE_H) + p.s(2.0);
    match view {
        HashView::Folder => {
            p.text(f.small, pal.text_secondary, s.hash_folder_na, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
        HashView::Idle => {
            p.text(f.small, pal.text_secondary, "—", R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        }
        HashView::Running(percent) => {
            let label = format!("{} {percent}%", s.hashing);
            p.text(f.small, pal.text_secondary, &label, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            let track = R { x: x + cp, y: ty + p.s(26.0), w: w - cp * 2, h: p.s(6.0) };
            p.round_box(track, track.h / 2, pal.divider, None);
            let fill_w = ((track.w as f32) * (percent.min(100) as f32 / 100.0)) as i32;
            if fill_w > 0 {
                p.round_box(R { x: track.x, y: track.y, w: fill_w.max(track.h), h: track.h }, track.h / 2, pal.accent, None);
            }
        }
        HashView::Done(d) => {
            // SHA-256 label + copy button
            p.text(f.small, pal.text_secondary, s.sha256, R { x: x + cp, y: ty, w: p.s(100.0), h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            let cw = p.button_width(s.copy, 9.0);
            p.button(Action::CopyHash, R { x: x + w - cp - cw, y: ty - p.s(2.0), w: cw, h: p.s(25.0) }, s.copy, Btn::Ghost);
            ty += p.s(24.0);
            let (a, b) = d.sha256.split_at(32);
            p.text(f.mono, pal.text, a, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(18.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            ty += p.s(18.0);
            p.text(f.mono, pal.text, b, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(18.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            ty += p.s(20.0);
            p.line(x + cp, ty + p.s(3.0), x + w - cp, ty + p.s(3.0), pal.divider);
            ty += p.s(9.0);
            p.text(f.small, pal.text_secondary, s.crc32, R { x: x + cp, y: ty, w: p.s(100.0), h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            p.text(f.mono, pal.text, &format!("{:08x}", d.crc32), R { x: x + cp + p.s(88.0), y: ty, w: w - cp * 2 - p.s(88.0), h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        }
        HashView::Failed(e) => {
            p.text(f.small, pal.danger, s.hash_failed, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            let _ = e;
            let bw = p.button_width(s.hash_retry, 11.0);
            p.button(Action::RetryHash, R { x: x + cp, y: ty + p.s(24.0), w: bw, h: p.s(28.0) }, s.hash_retry, Btn::Secondary);
        }
    }
    cy += h;

    cy
}

fn folder_count(info: &Inspection, s: &crate::i18n::Strings) -> String {
    if let Preview::Folder { entries, more } = &info.preview {
        let total = entries.len() + more;
        format!("{total}{} {}", if *more >= 4096 { "+" } else { "" }, s.items)
    } else {
        s.none.to_string()
    }
}

// ---------------------------------------------------------------------------------------------
// Right column: downloads & streams, open in, peek inside

fn paint_right(p: &mut Painter, app: &App, info: &Inspection, x: i32, y: i32, w: i32) -> i32 {
    let pal = p.pal;
    let s = strings(app.lang);
    let f = p.fonts;
    let cp = p.s(16.0);
    let gap = p.s(14.0);
    let row_h = p.s(22.0);
    let mut cy = y;

    // ---- Downloads & alternate streams (files only)
    if !info.is_dir {
        let label_w = p.s(74.0);
        let zone = info.zone.as_ref();
        let mut rows: Vec<(&str, String)> = Vec::new();
        if let Some(z) = zone {
            rows.push((s.zone, format!("{} ({})", s.zone(z.zone_id), z.zone_id.map(|i| i.to_string()).unwrap_or_else(|| "?".into()))));
            if let Some(h) = &z.host {
                rows.push((s.host_url, h.clone()));
            }
            if let Some(r) = &z.referrer {
                rows.push((s.referrer, r.clone()));
            }
        }
        let zone_block = match zone {
            Some(_) => p.s(24.0) + row_h * rows.len() as i32 + p.s(8.0) + p.s(32.0),
            None => p.s(24.0),
        };
        let streams_h = row_h + match info.streams.len() {
            0 => row_h,
            n => row_h * n.min(MAX_STREAM_ROWS) as i32,
        };
        let h = p.s(CARD_TITLE_H) + zone_block + p.s(8.0) + p.s(1.0) + p.s(8.0) + streams_h + p.s(CARD_BOTTOM);
        card_frame(p, x, cy, w, h);
        card_title(p, x, cy, w, s.card_streams, None);
        let mut ty = cy + p.s(CARD_TITLE_H) + p.s(2.0);
        match zone {
            Some(_) => {
                let dot = p.s(7.0);
                p.round_box(R { x: x + cp, y: ty + (row_h - dot) / 2, w: dot, h: dot }, dot / 2, pal.accent, None);
                p.text(f.body_bold, pal.text, s.motw_found, R { x: x + cp + dot + p.s(9.0), y: ty, w: w - cp * 2 - dot - p.s(9.0), h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                ty += row_h;
                for (label, value) in &rows {
                    p.text(f.small, pal.text_secondary, label, R { x: x + cp, y: ty, w: label_w, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                    p.text(f.small, pal.text, value, R { x: x + cp + label_w, y: ty, w: w - cp * 2 - label_w, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                    ty += row_h;
                }
                ty += p.s(6.0);
                let bw = p.button_width(s.unblock, 14.0);
                p.button(Action::Unblock, R { x: x + cp, y: ty, w: bw, h: p.s(32.0) }, s.unblock, Btn::Danger);
                let hx = x + cp + bw + p.s(12.0);
                p.text(f.tiny, pal.text_tertiary, s.unblock_hint, R { x: hx, y: ty - p.s(2.0), w: x + w - cp - hx, h: p.s(36.0) }, DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS);
                ty += p.s(32.0);
            }
            None => {
                p.text(f.small, pal.text_secondary, s.motw_none, R { x: x + cp, y: ty, w: w - cp * 2, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                ty += row_h;
            }
        }
        ty += p.s(4.0);
        p.line(x + cp, ty, x + w - cp, ty, pal.divider);
        ty += p.s(8.0);
        p.text(f.small, pal.text_secondary, s.streams, R { x: x + cp, y: ty, w: w - cp * 2, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        ty += row_h;
        if info.streams.is_empty() {
            p.text(f.small, pal.text_tertiary, s.streams_none, R { x: x + cp, y: ty, w: w - cp * 2, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        } else {
            for st in info.streams.iter().take(MAX_STREAM_ROWS) {
                let name = format!(":{}", st.name);
                let size = format!("{} ({} {})", human_size(st.size), inspect::group_digits(st.size), s.bytes);
                let size_w = p.text_width(f.tiny, &size) + p.s(6.0);
                p.text(f.mono_small, pal.text, &name, R { x: x + cp, y: ty, w: w - cp * 2 - size_w, h: row_h }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                p.text(f.tiny, pal.text_tertiary, &size, R { x: x + cp, y: ty, w: w - cp * 2, h: row_h }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                ty += row_h;
            }
            if info.streams.len() > MAX_STREAM_ROWS {
                // the card height only reserved MAX_STREAM_ROWS rows; the rest are named in the report
                let _ = ty;
            }
        }
        cy += h + gap;
    }

    // ---- Open in (Restart Manager)
    let lock_rows: Vec<(String, String, Option<String>)> = match &info.lockers {
        Lockers::Held(list) => list.iter().map(|l| (l.name.clone(), format!("{} {}", s.pid, l.pid), l.image.clone())).collect(),
        _ => Vec::new(),
    };
    let content_h = match &info.lockers {
        Lockers::Held(_) => lock_rows.iter().map(|r| if r.2.is_some() { p.s(38.0) } else { p.s(24.0) }).sum::<i32>() + p.s(2.0),
        _ => p.s(24.0),
    };
    let h = p.s(CARD_TITLE_H) + content_h + p.s(CARD_BOTTOM);
    card_frame(p, x, cy, w, h);
    card_title(p, x, cy, w, s.card_locks, None);
    let mut ty = cy + p.s(CARD_TITLE_H) + p.s(2.0);
    match &info.lockers {
        Lockers::NotChecked => {
            p.text(f.small, pal.text_secondary, s.locks_folder_na, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
        Lockers::Free => {
            let dot = p.s(7.0);
            p.round_box(R { x: x + cp, y: ty + p.s(8.0), w: dot, h: dot }, dot / 2, pal.accent, None);
            p.text(f.small, pal.text_secondary, s.locks_none, R { x: x + cp + dot + p.s(9.0), y: ty, w: w - cp * 2 - dot - p.s(9.0), h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
        Lockers::Failed => {
            p.text(f.small, pal.danger, s.locks_failed, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
        Lockers::Held(_) => {
            for (name, pid, image) in &lock_rows {
                let rh = if image.is_some() { p.s(38.0) } else { p.s(24.0) };
                let pid_w = p.text_width(f.small, pid) + p.s(6.0);
                p.text(f.body_bold, pal.text, name, R { x: x + cp, y: ty, w: w - cp * 2 - pid_w, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                p.text(f.small, pal.text_tertiary, pid, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                if let Some(img) = image {
                    p.text(f.tiny, pal.text_tertiary, img, R { x: x + cp, y: ty + p.s(20.0), w: w - cp * 2, h: p.s(16.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS);
                }
                ty += rh;
            }
        }
    }
    cy += h + gap;

    // ---- Peek inside
    let (caption, content_h): (&str, i32) = match &info.preview {
        Preview::Text(lines) => (s.peek_text, p.s(18.0) * lines.len().max(1) as i32 + p.s(2.0)),
        Preview::Hex(rows) => (s.peek_hex, p.s(17.0) * rows.len().max(1) as i32 + p.s(2.0)),
        Preview::Image { .. } => (s.peek_image, p.s(52.0)),
        Preview::Folder { entries, more } => (s.peek_folder, p.s(20.0) * (entries.len() + usize::from(*more > 0)).max(1) as i32 + p.s(2.0)),
        Preview::Empty => (s.peek_empty, p.s(24.0)),
    };
    let h = p.s(CARD_TITLE_H) + content_h.min(p.s(430.0)) + p.s(CARD_BOTTOM);
    card_frame(p, x, cy, w, h);
    card_title(p, x, cy, w, s.card_peek, Some(caption));
    let mut ty = cy + p.s(CARD_TITLE_H) + p.s(2.0);
    match &info.preview {
        Preview::Text(lines) => {
            if lines.is_empty() {
                p.text(f.small, pal.text_tertiary, s.peek_empty, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
            for line in lines.iter().take(9) {
                if ty + p.s(18.0) > cy + h - p.s(6.0) {
                    break;
                }
                let shown = if line.is_empty() { " " } else { line.as_str() };
                p.text(f.mono_small, if line.is_empty() { pal.text_tertiary } else { pal.text }, shown, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(18.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                ty += p.s(18.0);
            }
        }
        Preview::Hex(rows) => {
            let ch = p.text_width(f.mono_small, "0").max(1);
            for r in rows {
                if ty + p.s(17.0) > cy + h - p.s(6.0) {
                    break;
                }
                let off = format!("{:08X}", r.offset);
                let hex = r.hex.as_str();
                let ascii = r.ascii.as_str();
                let ox = x + cp;
                p.text(f.mono_small, pal.text_tertiary, &off, R { x: ox, y: ty, w: ch * 9, h: p.s(17.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                let hx = ox + ch * 10;
                p.text(f.mono_small, pal.text, hex, R { x: hx, y: ty, w: ch * 51, h: p.s(17.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                let ax = hx + ch * 50;
                p.text(f.mono_small, pal.text_secondary, ascii, R { x: ax, y: ty, w: x + w - cp - ax, h: p.s(17.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                ty += p.s(17.0);
            }
        }
        Preview::Image { detail } => {
            p.text(f.h2, pal.text, detail, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(28.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
        Preview::Folder { entries, more } => {
            if entries.is_empty() && *more == 0 {
                p.text(f.small, pal.text_tertiary, s.peek_empty, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
            for name in entries.iter().take(12) {
                if ty + p.s(20.0) > cy + h - p.s(6.0) {
                    break;
                }
                let is_dir = name.ends_with('\\');
                let color = if is_dir { pal.accent } else { pal.text };
                p.text(f.small, color, name, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(20.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                ty += p.s(20.0);
            }
            if *more > 0 && ty + p.s(18.0) <= cy + h - p.s(4.0) {
                p.text(f.tiny, pal.text_tertiary, &format!("… +{more} {}", s.more_items), R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(18.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
        }
        Preview::Empty => {
            p.text(f.small, pal.text_tertiary, s.peek_empty, R { x: x + cp, y: ty, w: w - cp * 2, h: p.s(22.0) }, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        }
    }
    cy += h;

    cy
}

// ---------------------------------------------------------------------------------------------
// Hit testing and input

fn hit_test(app: &App, x: i32, y: i32) -> Option<Action> {
    app.hot.iter().rev().find(|(r, _)| {
        x >= r.left && y >= r.top && x < r.right && y < r.bottom
    }).map(|(_, a)| *a)
}

fn focus_order(app: &App) -> Vec<Action> {
    let mut seen: Vec<Action> = Vec::new();
    for (_, a) in &app.hot {
        if !seen.contains(a) {
            seen.push(*a);
        }
    }
    seen
}

fn move_focus(app: &mut App, forward: bool) {
    let order = focus_order(app);
    if order.is_empty() {
        app.focus = None;
        return;
    }
    let current = app.focus.and_then(|f| order.iter().position(|a| *a == f));
    let next = match (current, forward) {
        (Some(i), true) => (i + 1) % order.len(),
        (Some(i), false) => (i + order.len() - 1) % order.len(),
        (None, true) => 0,
        (None, false) => order.len() - 1,
    };
    app.focus = Some(order[next]);
}

fn activate_focused(app: &mut App) {
    if let Some(action) = app.focus {
        app.perform(action);
    }
}

fn point_from_lparam(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

// ---------------------------------------------------------------------------------------------
// Window procedure

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam as *const CREATESTRUCTW;
        if !cs.is_null() {
            let ptr = (*cs).lpCreateParams;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            if !ptr.is_null() {
                (*(ptr as *mut App)).hwnd = hwnd;
            }
        }
        return 1;
    }
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if raw.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *raw;
    match msg {
        WM_CREATE => {
            app.hwnd = hwnd;
            let dpi = win::window_dpi(hwnd);
            app.dpi = dpi;
            app.rebuild_fonts();
            app.refresh_icon();
            win::apply_window_chrome(hwnd, app.palette.dark, Some(win::caption_color(app.palette.bg)));
            DragAcceptFiles(hwnd, 1);
            let _ = SetTimer(hwnd, TIMER_POLL, POLL_MS, None);
            app.poll_timer = true;
            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(hwnd, &mut rc);
            app.width = rc.right - rc.left;
            app.height = rc.bottom - rc.top;
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as u16 as i32;
            let h = ((lparam >> 16) & 0xFFFF) as u16 as i32;
            app.width = w;
            app.height = h;
            let minimized = wparam as u32 == 1; // SIZE_MINIMIZED
            if minimized {
                if app.poll_timer {
                    KillTimer(hwnd, TIMER_POLL);
                    app.poll_timer = false;
                }
            } else {
                if !app.poll_timer {
                    SetTimer(hwnd, TIMER_POLL, POLL_MS, None);
                    app.poll_timer = true;
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_GETMINMAXINFO => {
            let mmi = lparam as *mut MINMAXINFO;
            if !mmi.is_null() {
                let dpi_u = if app.dpi == 0 { 96 } else { app.dpi };
                let scale = dpi_u as f32 / 96.0;
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: (980.0 * scale) as i32,
                    bottom: (640.0 * scale) as i32,
                };
                AdjustWindowRectExForDpi(&mut rc, WS_OVERLAPPEDWINDOW, 0, 0, dpi_u);
                (*mmi).ptMinTrackSize.x = rc.right - rc.left;
                (*mmi).ptMinTrackSize.y = rc.bottom - rc.top;
            }
            0
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam >> 16) & 0xFFFF) as u32;
            if new_dpi != 0 {
                app.dpi = new_dpi;
                app.rebuild_fonts();
            }
            let suggested = lparam as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
            let hdc = BeginPaint(hwnd, &mut ps);
            let w = (ps.rcPaint.right - ps.rcPaint.left).max(app.width);
            let h = (ps.rcPaint.bottom - ps.rcPaint.top).max(app.height);
            let need_new = match &app.back {
                Some(b) => b.w != w || b.h != h,
                None => true,
            };
            if need_new {
                app.back = BackBuffer::new(w, h);
            }
            if let Some(back) = &app.back {
                let (hot, content_height, content_top, view_height) = paint(app, back.dc, w, h);
                app.hot = hot;
                app.content_height = content_height;
                app.content_top = content_top;
                app.view_height = view_height;
                let max_scroll = (content_height - view_height).max(0);
                let mut clamped = false;
                if app.scroll > max_scroll {
                    app.scroll = max_scroll;
                    clamped = content_height > 0;
                }
                BitBlt(hdc, 0, 0, w, h, back.dc, 0, 0, SRCCOPY);
                if clamped {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = point_from_lparam(lparam);
            let hit = hit_test(app, x, y);
            if hit != app.hover {
                app.hover = hit;
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            if !app.tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                app.tracking = true;
            }
            0
        }
        WM_MOUSELEAVE => {
            app.tracking = false;
            if app.hover.is_some() {
                app.hover = None;
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_SETCURSOR => {
            if (lparam & 0xFFFF) as u32 == 1 {
                // HTCLIENT
                let cursor = if app.hover.is_some() { app.cursor_hand } else { app.cursor_arrow };
                SetCursor(cursor as _);
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point_from_lparam(lparam);
            if let Some(a) = hit_test(app, x, y) {
                app.pressed = Some(a);
                app.focus = Some(a);
                SetCapture(hwnd);
                SetCursor(app.cursor_hand as _);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = point_from_lparam(lparam);
            let pressed = app.pressed.take();
            ReleaseCapture();
            if let Some(a) = pressed {
                if hit_test(app, x, y) == Some(a) {
                    app.perform(a);
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let max_scroll = (app.content_height - app.view_height).max(0);
            if max_scroll > 0 {
                let step = (app.scale * 64.0) as i32;
                let new_scroll = (app.scroll - delta / 120 * step).clamp(0, max_scroll);
                if new_scroll != app.scroll {
                    app.scroll = new_scroll;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_KEYDOWN => {
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            match wparam as u16 {
                k if k == VK_TAB => {
                    move_focus(app, !shift);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                k if k == VK_RETURN || k == VK_SPACE => {
                    if app.focus.is_some() {
                        activate_focused(app);
                    }
                }
                k if k == VK_ESCAPE => {
                    DestroyWindow(hwnd);
                }
                k if k == VK_F5 => app.perform(Action::Refresh),
                _ => {
                    if ctrl {
                        let key = wparam as u16;
                        if key == 'O' as u16 {
                            app.perform(Action::ChooseFile);
                        } else if key == 'C' as u16 {
                            app.perform(Action::CopyReport);
                        }
                    }
                }
            }
            0
        }
        WM_KILLFOCUS => {
            app.pressed = None;
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as windows_sys::Win32::UI::Shell::HDROP;
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            if count > 0 {
                let len = DragQueryFileW(hdrop, 0, std::ptr::null_mut(), 0) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), (len + 1) as u32);
                let path = PathBuf::from(win::from_wide(&buf));
                DragFinish(hdrop);
                app.open_path(&path);
            } else {
                DragFinish(hdrop);
            }
            0
        }
        WM_TIMER => {
            let id = wparam as usize;
            if id == TIMER_POLL {
                if let Some(new_look) = app.watcher.poll() {
                    app.apply_look(new_look);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                if let Some((_, at)) = &app.toast {
                    if at.elapsed() >= Duration::from_millis(1900) {
                        app.toast = None;
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
            } else if id == TIMER_TOAST {
                KillTimer(hwnd, TIMER_TOAST);
                app.toast_timer = false;
                if app.toast.as_ref().is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(1800)) {
                    app.toast = None;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_APP_HASH_PROGRESS => {
            let gen = wparam as u64;
            if gen == app.hash_job {
                if let HashState::Running { .. } = app.hash {
                    let percent = (lparam as u32).min(100);
                    app.hash = HashState::Running { percent };
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_APP_HASH_DONE => {
            let gen = wparam as u64;
            let boxed = lparam as *mut HashOutcome;
            if !boxed.is_null() {
                let outcome = *Box::from_raw(boxed);
                if gen == app.hash_job {
                    app.cancel = None;
                    app.hash = match outcome {
                        HashOutcome::Done(d) => HashState::Done(d),
                        HashOutcome::Failed(e) => HashState::Failed(e),
                        HashOutcome::Cancelled => HashState::Idle,
                    };
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            app.cancel_hash();
            KillTimer(hwnd, TIMER_POLL);
            KillTimer(hwnd, TIMER_TOAST);
            app.poll_timer = false;
            app.toast_timer = false;
            if app.icon != 0 {
                win::destroy_icon(app.icon);
                app.icon = 0;
                app.icon_accent = None;
            }
            PostQuitMessage(0);
            0
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = Box::from_raw(raw);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------------------------
// Entry

pub fn run(theme_pref: String, lang_pref: String, initial_path: Option<PathBuf>, data_dir: Option<PathBuf>) -> i32 {
    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let cursor_arrow = LoadCursorW(std::ptr::null_mut(), IDC_ARROW) as isize;
        let cursor_hand = LoadCursorW(std::ptr::null_mut(), IDC_HAND) as isize;

        let mut watcher = LookWatcher::new(look::discover_look_path());
        let look = watcher.poll().unwrap_or_else(|| look::builtin(&theme_pref, &lang_pref));
        let palette = look.palette();
        let lang = Lang::from_code(&look.language);
        let dpi = {
            let d = GetDpiForSystem();
            if d == 0 { 96 } else { d }
        };
        let scale = (dpi as f32 / 96.0) * (look.text_percent / 100.0);
        let icon = win::make_app_icon(palette.accent, palette.dark);
        let recent = load_recent(data_dir.as_deref());

        let app = Box::new(App {
            hwnd: std::ptr::null_mut(),
            palette: palette.clone(),
            fonts: Fonts::new(&look.font, scale),
            lang,
            look,
            watcher,
            file: None,
            error: None,
            hash: HashState::Idle,
            hash_job: 1,
            cancel: None,
            recent,
            hover: None,
            pressed: None,
            focus: None,
            hot: Vec::new(),
            toast: None,
            toast_timer: false,
            dpi,
            scale,
            width: 1060,
            height: 720,
            scroll: 0,
            content_top: 0,
            content_height: 0,
            view_height: 0,
            back: None,
            icon,
            icon_accent: Some(palette.accent),
            tracking: false,
            poll_timer: false,
            data_dir,
            cursor_arrow,
            cursor_hand,
        });
        let ptr = Box::into_raw(app);

        let class_name = win::to_wide("RustyLensWindow");
        let window_title = win::to_wide("RustyLens");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon as _,
            hCursor: cursor_arrow as _,
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: icon as _,
        };
        RegisterClassExW(&wc);

        let mut rc = RECT {
            left: 0,
            top: 0,
            right: (1060.0 * dpi as f32 / 96.0) as i32,
            bottom: (720.0 * dpi as f32 / 96.0) as i32,
        };
        AdjustWindowRectExForDpi(&mut rc, WS_OVERLAPPEDWINDOW, 0, 0, dpi);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            0x8000,
            0x8000,
            rc.right - rc.left,
            rc.bottom - rc.top,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            ptr as *const c_void,
        );
        if hwnd.is_null() {
            let _ = Box::from_raw(ptr);
            return 1;
        }

        // WM_NCCREATE set the hwnd; the app is ours again for the initial file.
        let app = &mut *ptr;
        if let Some(path) = initial_path {
            app.open_path(&path);
        }
        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);

        let mut msg = std::mem::zeroed::<MSG>();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = app;
        msg.wParam as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_paths_survive_a_round_trip_and_grow_no_further_than_six() {
        let dir = std::env::temp_dir().join(format!("rustylens-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut entries = Vec::new();
        for i in 0..8 {
            let f = dir.join(format!("f{i}.txt"));
            std::fs::write(&f, "x").unwrap();
            entries.push(RecentEntry { path: f.clone(), name: format!("f{i}.txt") });
        }
        entries.truncate(RECENT_MAX);
        save_recent(Some(&dir), &entries);
        let loaded = load_recent(Some(&dir));
        assert_eq!(loaded.len(), RECENT_MAX);
        assert_eq!(loaded[0].name, "f0.txt");
        std::fs::remove_file(dir.join("f0.txt")).unwrap();
        let loaded = load_recent(Some(&dir));
        assert_eq!(loaded.len(), RECENT_MAX - 1, "a path that is gone is dropped");
        assert!(loaded.iter().all(|r| r.name != "f0.txt"));
        save_recent(Some(&dir), &[]);
        assert!(load_recent(Some(&dir)).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(load_recent(None).is_empty());
    }
}
