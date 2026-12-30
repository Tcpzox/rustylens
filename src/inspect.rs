//! Everything RustyLens knows about a path: what it is, how big, when it changed, its NTFS
//! streams and download mark, which programs Windows says are holding it open, and the first
//! bytes or lines. Read-only except for `unblock`, which the user has to press for.

use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, FILETIME, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE, SYSTEMTIME,
};
use windows_sys::Win32::Storage::FileSystem::{
    DeleteFileW, FindClose, FindFirstStreamW, FindNextStreamW, GetCompressedFileSizeW,
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, WIN32_FIND_STREAM_DATA,
};
use windows_sys::Win32::System::RestartManager::{
    RmEndSession, RmGetList, RmRegisterResources, RmStartSession, RM_PROCESS_INFO,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::hash::Digest;
use crate::i18n::Strings;
use crate::look::Look;
use crate::win::{absolute_path, extended_wide, from_wide, to_wide};

pub const HEAD_BYTES: usize = 64 * 1024;
const PREVIEW_LINES: usize = 8;
const PREVIEW_LINE_CHARS: usize = 104;
const HEX_ROWS: usize = 8;
const MAX_LOCKERS: usize = 5;
pub const MAX_STREAM_ROWS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attr {
    ReadOnly,
    Hidden,
    System,
    Archive,
    Compressed,
    Encrypted,
    Sparse,
    Reparse,
    Offline,
    NotIndexed,
    Temp,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Image { format: &'static str, dims: Option<(u32, u32)> },
    Executable { format: &'static str, dll: bool },
    Pdf { version: String },
    Archive { format: &'static str },
    Audio { format: &'static str },
    Video { format: &'static str },
    Document { format: &'static str },
    Database { format: &'static str },
    Text { encoding: &'static str },
    Font { format: &'static str },
    Shortcut,
    Folder,
    Empty,
    Unknown,
}

impl Kind {
    pub fn label(&self, s: &Strings) -> &'static str {
        match self {
            Kind::Image { .. } => s.kind_image,
            Kind::Executable { .. } => s.kind_executable,
            Kind::Pdf { .. } => s.kind_pdf,
            Kind::Archive { .. } => s.kind_archive,
            Kind::Audio { .. } => s.kind_audio,
            Kind::Video { .. } => s.kind_video,
            Kind::Document { .. } => s.kind_document,
            Kind::Database { .. } => s.kind_database,
            Kind::Text { .. } => s.kind_text,
            Kind::Font { .. } => s.kind_font,
            Kind::Shortcut => s.kind_shortcut,
            Kind::Folder => s.kind_folder,
            Kind::Empty => s.kind_empty,
            Kind::Unknown => s.kind_unknown,
        }
    }

    /// The technical half of the kind badge, in a form that reads the same in every language.
    pub fn detail(&self) -> String {
        match self {
            Kind::Image { format, dims } => match dims {
                Some((w, h)) => format!("{format} · {w} × {h} px"),
                None => (*format).to_string(),
            },
            Kind::Executable { format, dll } => {
                if *dll {
                    format!("{format} · DLL")
                } else {
                    (*format).to_string()
                }
            }
            Kind::Pdf { version } => format!("PDF {version}"),
            Kind::Archive { format }
            | Kind::Audio { format }
            | Kind::Video { format }
            | Kind::Document { format }
            | Kind::Database { format }
            | Kind::Font { format } => (*format).to_string(),
            Kind::Text { encoding } => (*encoding).to_string(),
            Kind::Shortcut => "Windows shell link".into(),
            Kind::Folder => String::new(),
            Kind::Empty => "0 bytes".into(),
            Kind::Unknown => "No known signature".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    /// Stream name without the surrounding `:name:$DATA`, e.g. `Zone.Identifier`.
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ZoneInfo {
    pub zone_id: Option<u32>,
    pub host: Option<String>,
    pub referrer: Option<String>,
    pub stream_size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Locker {
    pub name: String,
    pub pid: u32,
    pub image: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lockers {
    NotChecked,
    Free,
    Held(Vec<Locker>),
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HexRow {
    pub offset: u32,
    pub hex: String,
    pub ascii: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Preview {
    Text(Vec<String>),
    Hex(Vec<HexRow>),
    Image { detail: String },
    Folder { entries: Vec<String>, more: usize },
    Empty,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Inspection {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub kind: Kind,
    pub size: u64,
    pub size_on_disk: Option<u64>,
    pub attributes: Vec<Attr>,
    pub created: Option<String>,
    pub modified: Option<String>,
    pub accessed: Option<String>,
    pub links: Option<u32>,
    pub file_index: Option<u64>,
    pub volume_serial: Option<u32>,
    pub streams: Vec<StreamInfo>,
    pub zone: Option<ZoneInfo>,
    pub lockers: Lockers,
    pub preview: Preview,
    /// Set when the head could not be read (for example, no read permission).
    pub read_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectError {
    NotFound,
    Denied,
    Other(String),
}

impl InspectError {
    pub fn message(&self, s: &Strings) -> String {
        match self {
            InspectError::NotFound => s.err_not_found.to_string(),
            InspectError::Denied => s.err_denied.to_string(),
            InspectError::Other(e) => format!("{} ({e})", s.err_generic),
        }
    }
}

fn map_io_error(e: &std::io::Error) -> InspectError {
    match e.kind() {
        std::io::ErrorKind::NotFound => InspectError::NotFound,
        std::io::ErrorKind::PermissionDenied => InspectError::Denied,
        _ => InspectError::Other(e.to_string()),
    }
}

/// Reads a path and describes it. Only metadata and up to 64 KiB of content are read; folders
/// are listed a bounded amount and never walked recursively.
pub fn inspect(path: &Path) -> Result<Inspection, InspectError> {
    let abs = absolute_path(path);
    let meta = std::fs::metadata(&abs).map_err(|e| map_io_error(&e))?;
    let is_dir = meta.is_dir();
    let size = if is_dir { 0 } else { meta.len() };
    let name = abs
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| abs.display().to_string());

    let attributes = attributes_of(meta.file_attributes());
    let created = format_time(meta.created().ok());
    let modified = format_time(meta.modified().ok());
    let accessed = format_time(meta.accessed().ok());

    let size_on_disk = if is_dir { None } else { size_on_disk_of(&abs) };

    let (links, file_index, volume_serial) = file_identity(&abs, is_dir);

    let mut streams = Vec::new();
    let mut zone = None;
    if !is_dir {
        streams = list_streams(&abs);
        if let Some(z) = &streams.iter().find(|s| s.name.eq_ignore_ascii_case("Zone.Identifier")) {
            let raw = read_stream(&abs, "Zone.Identifier");
            zone = Some(parse_zone_text(raw.as_deref().unwrap_or(""), z.size));
        }
    }

    let lockers = if is_dir { Lockers::NotChecked } else { list_lockers(&abs) };

    let mut read_error = None;
    let mut kind = Kind::Folder;
    let preview;
    if is_dir {
        preview = list_folder(&abs);
    } else if size == 0 {
        kind = Kind::Empty;
        preview = Preview::Empty;
    } else {
        let mut head = Vec::new();
        let mut read_ok = true;
        match File::open(&abs) {
            Ok(mut f) => {
                let mut buf = vec![0u8; HEAD_BYTES];
                loop {
                    match f.read(&mut buf[head.len()..]) {
                        Ok(0) => break,
                        Ok(n) => {
                            head.extend_from_slice(&buf[head.len()..head.len() + n]);
                            if head.len() >= HEAD_BYTES {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            read_ok = false;
                            read_error = Some(e.to_string());
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                read_ok = false;
                read_error = Some(e.to_string());
            }
        }
        if read_ok && !head.is_empty() {
            kind = classify(&head, size, &abs);
        } else {
            // Still name the file by its extension when the bytes cannot be read.
            kind = classify(&[], size, &abs);
            if matches!(kind, Kind::Unknown) {
                kind = Kind::Unknown;
            }
        }
        preview = match &kind {
            Kind::Text { .. } => {
                let lines = text_lines(&head);
                if lines.is_empty() {
                    Preview::Empty
                } else {
                    Preview::Text(lines)
                }
            }
            Kind::Image { .. } => Preview::Image { detail: kind.detail() },
            _ if head.is_empty() => Preview::Empty,
            _ => Preview::Hex(hex_rows(&head)),
        };
    }

    Ok(Inspection {
        path: abs,
        name,
        is_dir,
        kind,
        size,
        size_on_disk,
        attributes,
        created,
        modified,
        accessed,
        links,
        file_index,
        volume_serial,
        streams,
        zone,
        lockers,
        preview,
        read_error,
    })
}

fn attributes_of(bits: u32) -> Vec<Attr> {
    let mut out = Vec::new();
    let mut add = |flag: u32, attr: Attr| {
        if bits & flag != 0 {
            out.push(attr);
        }
    };
    add(0x1, Attr::ReadOnly);
    add(0x2, Attr::Hidden);
    add(0x4, Attr::System);
    add(0x20, Attr::Archive);
    add(0x100, Attr::Temp);
    add(0x200, Attr::Sparse);
    add(0x400, Attr::Reparse);
    add(0x800, Attr::Compressed);
    add(0x1000, Attr::Offline);
    add(0x2000, Attr::NotIndexed);
    add(0x4000, Attr::Encrypted);
    out
}

fn size_on_disk_of(path: &Path) -> Option<u64> {
    let wide = extended_wide(path);
    let mut high = 0u32;
    unsafe {
        // A stale error from an earlier call must not make a valid 0xFFFFFFFF size look failed.
        windows_sys::Win32::Foundation::SetLastError(0);
        let low = GetCompressedFileSizeW(wide.as_ptr(), &mut high);
        if low == u32::MAX && GetLastError() != 0 {
            return None;
        }
        Some(((high as u64) << 32) | low as u64)
    }
}

fn file_identity(path: &Path, is_dir: bool) -> (Option<u32>, Option<u64>, Option<u32>) {
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let wide = extended_wide(path);
    let flags = if is_dir { FILE_FLAG_BACKUP_SEMANTICS } else { 0 };
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return (None, None, None);
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return (None, None, None);
    }
    let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    (Some(info.nNumberOfLinks), Some(index), Some(info.dwVolumeSerialNumber))
}

/// `:$DATA` is the unnamed main stream. Other stream names arrive as `:name:$DATA`.
pub fn stream_display_name(raw: &str) -> Option<String> {
    let name = raw.strip_prefix(':')?;
    let upper = name.to_ascii_uppercase();
    let stem = upper.strip_suffix(":$DATA")?;
    let original = &name[..stem.len()];
    if original.is_empty() {
        None
    } else {
        Some(original.to_string())
    }
}

fn list_streams(path: &Path) -> Vec<StreamInfo> {
    let wide = extended_wide(path);
    let mut data = WIN32_FIND_STREAM_DATA::default();
    let mut out = Vec::new();
    unsafe {
        let handle = FindFirstStreamW(
            wide.as_ptr(),
            0,
            &mut data as *mut WIN32_FIND_STREAM_DATA as *mut c_void,
            0,
        );
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return out;
        }
        loop {
            let raw = from_wide(&data.cStreamName);
            if let Some(name) = stream_display_name(&raw) {
                out.push(StreamInfo { name, size: data.StreamSize.max(0) as u64 });
            }
            if FindNextStreamW(handle, &mut data as *mut WIN32_FIND_STREAM_DATA as *mut c_void) == 0 {
                break;
            }
            if out.len() >= 32 {
                break;
            }
        }
        FindClose(handle);
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

fn read_stream(path: &Path, name: &str) -> Option<String> {
    let wide = extended_wide(path);
    let mut with_stream: Vec<u16> = wide[..wide.len() - 1].to_vec();
    with_stream.extend(format!(":{name}").encode_utf16());
    with_stream.push(0);
    let mut file = unsafe { open_read_only(&with_stream) }?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() >= 64 * 1024 {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

unsafe fn open_read_only(wide: &[u16]) -> Option<File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let handle = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        std::ptr::null(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        None
    } else {
        Some(File::from_raw_handle(handle as _))
    }
}

/// Parses the `[ZoneTransfer]` text of a Zone.Identifier stream. Unknown keys and lines are
/// ignored so a newer Windows can add fields without breaking the card.
pub fn parse_zone_text(text: &str, stream_size: u64) -> ZoneInfo {
    let mut zone = ZoneInfo { zone_id: None, host: None, referrer: None, stream_size };
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("ZoneId") {
            zone.zone_id = value.parse::<u32>().ok();
        } else if key.eq_ignore_ascii_case("HostUrl") {
            zone.host = Some(value.to_string());
        } else if key.eq_ignore_ascii_case("RefererUrl") {
            zone.referrer = Some(value.to_string());
        }
    }
    zone
}

/// Deletes only the Zone.Identifier stream of `path`, the same change as the Unblock box in
/// Windows' file properties. Returns Ok(true) when the stream is gone afterwards, Ok(false)
/// when the file had no mark, and Err with the Win32 error otherwise.
pub fn unblock(path: &Path) -> Result<bool, String> {
    let wide = extended_wide(path);
    let mut target: Vec<u16> = wide[..wide.len() - 1].to_vec();
    target.extend(":Zone.Identifier".encode_utf16());
    target.push(0);
    let ok = unsafe { DeleteFileW(target.as_ptr()) };
    if ok != 0 {
        return Ok(true);
    }
    let err = unsafe { GetLastError() };
    // ERROR_FILE_NOT_FOUND (2) or ERROR_NOT_FOUND (1168): nothing to remove.
    if err == 2 || err == 1168 {
        Ok(false)
    } else {
        Err(format!("Win32 error {err}"))
    }
}

fn list_lockers(path: &Path) -> Lockers {
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    let wide = to_wide(&path.to_string_lossy());
    let mut session: u32 = 0;
    let mut key = [0u16; 33];
    unsafe {
        if RmStartSession(&mut session, 0, key.as_mut_ptr()) != ERROR_SUCCESS {
            return Lockers::Failed;
        }
    }
    let files = [wide.as_ptr()];
    let mut result = Lockers::Failed;
    unsafe {
        let reg = RmRegisterResources(session, 1, files.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null());
        if reg == ERROR_SUCCESS {
            let mut needed: u32 = 0;
            let mut count: u32 = 0;
            let mut reasons: u32 = 0;
            let mut status = RmGetList(session, &mut needed, &mut count, std::ptr::null_mut(), &mut reasons);
            if status == ERROR_SUCCESS && needed == 0 {
                result = Lockers::Free;
            } else if status == ERROR_MORE_DATA && needed > 0 {
                for _ in 0..3 {
                    let mut infos = vec![RM_PROCESS_INFO::default(); needed as usize];
                    count = needed;
                    status = RmGetList(session, &mut needed, &mut count, infos.as_mut_ptr(), &mut reasons);
                    if status == ERROR_SUCCESS {
                        let mut list: Vec<Locker> = Vec::new();
                        for info in infos.iter().take(count as usize) {
                            let pid = info.Process.dwProcessId;
                            if pid == 0 || list.iter().any(|l| l.pid == pid) {
                                continue;
                            }
                            let image = process_image(pid);
                            let app = from_wide(&info.strAppName);
                            let name = if !app.trim().is_empty() {
                                app
                            } else {
                                image
                                    .as_deref()
                                    .and_then(|p| Path::new(p).file_name())
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| format!("PID {pid}"))
                            };
                            list.push(Locker { name, pid, image });
                            if list.len() >= MAX_LOCKERS {
                                break;
                            }
                        }
                        result = if list.is_empty() { Lockers::Free } else { Lockers::Held(list) };
                        break;
                    } else if status != ERROR_MORE_DATA {
                        break;
                    }
                }
            }
        }
        RmEndSession(session);
    }
    result
}

fn process_image(pid: u32) -> Option<String> {
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 || len == 0 {
            None
        } else {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }
    }
}

fn list_folder(path: &Path) -> Preview {
    let mut names: Vec<String> = Vec::new();
    let mut total: usize = 0;
    if let Ok(rd) = std::fs::read_dir(path) {
        for entry in rd.flatten() {
            total += 1;
            if names.len() < 64 {
                let mut n = entry.file_name().to_string_lossy().into_owned();
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    n.push('\\');
                }
                names.push(n);
            }
            if total >= 4096 {
                break;
            }
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    let entries: Vec<String> = names.into_iter().take(10).collect();
    let more = total.saturating_sub(entries.len());
    Preview::Folder { entries, more }
}

fn format_time(time: Option<SystemTime>) -> Option<String> {
    let time = time?;
    let (secs, nanos) = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i128, d.subsec_nanos() as i128),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i128), -(d.subsec_nanos() as i128))
        }
    };
    let ticks = secs * 10_000_000 + nanos / 100 + 116_444_736_000_000_000i128;
    if ticks < 0 {
        return None;
    }
    let ticks = ticks as u64;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0 {
            return None;
        }
        let mut local: SYSTEMTIME = std::mem::zeroed();
        let ok = SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local);
        let t = if ok != 0 { local } else { utc };
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// Classification

fn be16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]))
}
fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]))
}
fn le16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]))
}
fn le32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]))
}
fn le24(b: &[u8], i: usize) -> Option<u32> {
    Some(le16(b, i)? as u32 | ((*b.get(i + 2)? as u32) << 16))
}

fn png_dims(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) && b.get(12..16)? == b"IHDR" {
        Some((be32(b, 16)?, be32(b, 20)?))
    } else {
        None
    }
}

fn gif_dims(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some((le16(b, 6)? as u32, le16(b, 8)? as u32))
    } else {
        None
    }
}

fn bmp_dims(b: &[u8]) -> Option<(u32, u32)> {
    if !b.starts_with(b"BM") || b.len() < 26 {
        return None;
    }
    let w = le32(b, 18)? as i32;
    let h = (le32(b, 22)? as i32).unsigned_abs();
    (w > 0 && h > 0).then_some((w as u32, h))
}

fn webp_dims(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 30 || &b[0..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return None;
    }
    match &b[12..16] {
        b"VP8X" => Some((1 + le24(b, 24)?, 1 + le24(b, 27)?)),
        b"VP8 " => {
            if b[23] == 0x9D && b[24] == 0x01 && b[25] == 0x2A {
                let w = (le16(b, 26)? & 0x3FFF) as u32;
                let h = (le16(b, 28)? & 0x3FFF) as u32;
                (w > 0 && h > 0).then_some((w, h))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn jpeg_dims(b: &[u8]) -> Option<(u32, u32)> {
    if !b.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2usize;
    while i + 3 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let mut marker = b[i + 1];
        while marker == 0xFF && i + 2 < b.len() {
            i += 1;
            marker = b[i + 1];
        }
        match marker {
            0xD8 | 0x01 | 0xD0..=0xD7 => {
                i += 2;
                continue;
            }
            0xD9 | 0xDA => break,
            _ => {}
        }
        let len = be16(b, i + 2)? as usize;
        if len < 2 {
            break;
        }
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof && i + 9 <= b.len() {
            let h = be16(b, i + 5)? as u32;
            let w = be16(b, i + 7)? as u32;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        i += 2 + len;
    }
    None
}

/// Recognises the common formats by their own bytes, never by the extension alone (except for
/// formats that have no signature worth checking, like .lnk). `head` may be empty when the file
/// could not be opened.
pub fn classify(head: &[u8], size: u64, path: &Path) -> Kind {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if size == 0 {
        return Kind::Empty;
    }
    if !head.is_empty() {
        if let Some(pe) = describe_pe(head) {
            return pe;
        }
        if head.starts_with(&[0x89, b'P', b'N', b'G']) {
            return Kind::Image { format: "PNG", dims: png_dims(head) };
        }
        if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Kind::Image { format: "JPEG", dims: jpeg_dims(head) };
        }
        if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
            return Kind::Image { format: "GIF", dims: gif_dims(head) };
        }
        if head.starts_with(b"BM") && bmp_dims(head).is_some() {
            return Kind::Image { format: "BMP", dims: bmp_dims(head) };
        }
        if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
            return Kind::Image { format: "WebP", dims: webp_dims(head) };
        }
        if head.len() >= 4 && (&head[0..4] == b"II*\0" || &head[0..4] == b"MM\0*") {
            return Kind::Image { format: "TIFF", dims: None };
        }
        if head.len() >= 6 && &head[0..4] == &[0, 0, 1, 0] && le16(head, 4) == Some(1) {
            return Kind::Image { format: "ICO", dims: None };
        }
        if head.starts_with(b"%PDF-") {
            let v: String = head[5..head.len().min(8)].iter().map(|&c| c as char).collect();
            let version = v.trim().trim_end_matches('%').to_string();
            return Kind::Pdf { version: if version.is_empty() { "1.x".into() } else { version } };
        }
        if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08") {
            return match ext.as_str() {
                "docx" | "xlsx" | "pptx" => Kind::Document { format: "Office Open XML" },
                "odt" | "ods" | "odp" | "epub" => Kind::Document { format: "OpenDocument / EPUB" },
                "apk" => Kind::Archive { format: "Android package (ZIP)" },
                "jar" => Kind::Archive { format: "Java archive (ZIP)" },
                _ => Kind::Archive { format: "ZIP" },
            };
        }
        if head.starts_with(b"7z\xBC\xAF\x27\x1C") {
            return Kind::Archive { format: "7-Zip" };
        }
        if head.starts_with(b"Rar!\x1A\x07") {
            return Kind::Archive { format: "RAR" };
        }
        if head.starts_with(&[0x1F, 0x8B]) {
            return Kind::Archive { format: "gzip" };
        }
        if head.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
            return Kind::Archive { format: "xz" };
        }
        if head.starts_with(b"BZh") && head.get(3).is_some_and(|c| (b'1'..=b'9').contains(c)) {
            return Kind::Archive { format: "bzip2" };
        }
        if head.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
            return Kind::Archive { format: "zstd" };
        }
        if head.starts_with(b"MSCF") {
            return Kind::Archive { format: "CAB" };
        }
        if head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
            return Kind::Document { format: "OLE compound document (Office, MSI)" };
        }
        if head.starts_with(b"{\\rtf") {
            return Kind::Document { format: "RTF" };
        }
        if head.starts_with(b"SQLite format 3\0") {
            return Kind::Database { format: "SQLite 3" };
        }
        if head.starts_with(b"fLaC") {
            return Kind::Audio { format: "FLAC" };
        }
        if head.starts_with(b"OggS") {
            return Kind::Audio { format: "Ogg" };
        }
        if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
            return Kind::Audio { format: "WAV" };
        }
        if head.starts_with(b"ID3") || (head[0] == 0xFF && head.get(1).is_some_and(|m| m & 0xE0 == 0xE0)) {
            return Kind::Audio { format: "MP3" };
        }
        if head.len() >= 12 && &head[4..8] == b"ftyp" {
            let brand = &head[8..12];
            return if brand == b"qt  " {
                Kind::Video { format: "QuickTime (MOV)" }
            } else if brand.starts_with(b"M4A") || brand.starts_with(b"M4B") {
                Kind::Audio { format: "MP4 audio (M4A)" }
            } else {
                Kind::Video { format: "MP4" }
            };
        }
        if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            return Kind::Video { format: "Matroska / WebM" };
        }
        if head.starts_with(b"wOFF") {
            return Kind::Font { format: "WOFF" };
        }
        if head.starts_with(b"wOF2") {
            return Kind::Font { format: "WOFF2" };
        }
        if head.starts_with(&[0x00, 0x01, 0x00, 0x00, 0x00]) {
            return Kind::Font { format: "TrueType" };
        }
        if head.starts_with(b"OTTO") {
            return Kind::Font { format: "OpenType" };
        }
        if head.starts_with(b"\x7FELF") {
            return Kind::Executable { format: "ELF binary", dll: false };
        }
        if head.starts_with(b"#!") {
            return Kind::Text { encoding: "Script" };
        }
        if let Some(encoding) = text_encoding(head) {
            return Kind::Text { encoding };
        }
    }
    if ext == "lnk" {
        return Kind::Shortcut;
    }
    Kind::Unknown
}

fn describe_pe(head: &[u8]) -> Option<Kind> {
    let pe_off = le32(head, 0x3C)? as usize;
    if pe_off + 24 > head.len() || &head[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    let machine = le16(head, pe_off + 4)?;
    let characteristics = le16(head, pe_off + 22)?;
    let opt_magic = le16(head, pe_off + 24)?;
    let subsystem = le16(head, pe_off + 24 + 68)?;
    let bits = if opt_magic == 0x20B { "PE32+" } else { "PE32" };
    let cpu: &'static str = match machine {
        0x8664 => "x64",
        0xAA64 => "ARM64",
        0x14C => "x86",
        0x1C0 | 0x1C4 => "ARM",
        0x200 => "Itanium",
        _ => "unknown CPU",
    };
    let sub: &'static str = match subsystem {
        1 => "native",
        2 => "Windows GUI",
        3 => "console",
        9 => "Windows CE",
        10 => "EFI",
        _ => "other subsystem",
    };
    let dll = characteristics & 0x2000 != 0;
    let format: &'static str = match (bits, cpu, sub) {
        ("PE32+", "x64", "Windows GUI") => "PE32+ · x64 · Windows GUI",
        ("PE32+", "x64", "console") => "PE32+ · x64 · console",
        ("PE32+", "ARM64", "Windows GUI") => "PE32+ · ARM64 · Windows GUI",
        ("PE32+", "ARM64", "console") => "PE32+ · ARM64 · console",
        ("PE32", "x86", "Windows GUI") => "PE32 · x86 · Windows GUI",
        ("PE32", "x86", "console") => "PE32 · x86 · console",
        _ => "Windows PE",
    };
    Some(Kind::Executable { format, dll })
}

fn looks_like_text(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut control = 0usize;
    let mut total = 0usize;
    for ch in s.chars() {
        total += 1;
        if total > 8192 {
            break;
        }
        let c = ch as u32;
        if (c < 0x20 && !matches!(ch, '\t' | '\n' | '\r' | '\x0C')) || c == 0x7F {
            control += 1;
        }
    }
    control * 100 <= total.max(1)
}

fn decode_utf16(bytes: &[u8], little: bool) -> Option<String> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| if little { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
        .collect();
    let units = &units[..units.len().min(8192)];
    String::from_utf16(units).ok()
}

/// Some encoding name when the head is plausible text, None for binary bytes.
pub fn text_encoding(head: &[u8]) -> Option<&'static str> {
    if head.is_empty() {
        return None;
    }
    if let Some(rest) = head.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let s = std::str::from_utf8(rest).ok()?;
        return looks_like_text(s).then_some("UTF-8 with BOM");
    }
    if let Some(rest) = head.strip_prefix(&[0xFF, 0xFE]) {
        let s = decode_utf16(rest, true)?;
        return looks_like_text(&s).then_some("UTF-16 LE");
    }
    if let Some(rest) = head.strip_prefix(&[0xFE, 0xFF]) {
        let s = decode_utf16(rest, false)?;
        return looks_like_text(&s).then_some("UTF-16 BE");
    }
    let sample = &head[..head.len().min(16 * 1024)];
    // The sample may cut a multi-byte character at the end; try up to three bytes shorter.
    for cut in 0..4usize {
        if sample.len() <= cut {
            break;
        }
        if let Ok(s) = std::str::from_utf8(&sample[..sample.len() - cut]) {
            if looks_like_text(s) {
                return Some(if s.is_ascii() { "ASCII" } else { "UTF-8" });
            }
            return None;
        }
    }
    None
}

fn decode_head(head: &[u8]) -> String {
    if let Some(rest) = head.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = head.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true).unwrap_or_default();
    }
    if let Some(rest) = head.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false).unwrap_or_default();
    }
    String::from_utf8_lossy(head).into_owned()
}

fn clean_line(line: &str) -> String {
    let mut out = String::new();
    for ch in line.chars() {
        if out.chars().count() >= PREVIEW_LINE_CHARS {
            out.push('…');
            break;
        }
        match ch {
            '\t' => out.push_str("    "),
            c if (c as u32) < 0x20 || c as u32 == 0x7F => out.push(' '),
            c => out.push(c),
        }
    }
    out.trim_end().to_string()
}

/// The first lines of a text file for the peek card.
pub fn text_lines(head: &[u8]) -> Vec<String> {
    let text = decode_head(head);
    let mut lines: Vec<String> = text
        .split('\n')
        .take(PREVIEW_LINES)
        .map(|l| clean_line(l.strip_suffix('\r').unwrap_or(l)))
        .collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// First bytes as hex rows with an ASCII gutter.
pub fn hex_rows(head: &[u8]) -> Vec<HexRow> {
    head[..head.len().min(HEX_ROWS * 16)]
        .chunks(16)
        .enumerate()
        .map(|(row, chunk)| {
            // 16 bytes, 16 separators and the extra gap after the eighth byte = 48 columns.
            let mut hex = String::new();
            for (i, b) in chunk.iter().enumerate() {
                if i > 0 {
                    hex.push(' ');
                    if i == 8 {
                        hex.push(' ');
                    }
                }
                hex.push_str(&format!("{b:02X}"));
            }
            while hex.len() < 48 {
                hex.push(' ');
            }
            let mut ascii = String::new();
            for &b in chunk {
                ascii.push(if (0x20..=0x7E).contains(&b) { b as char } else { '.' });
            }
            while ascii.len() < 16 {
                ascii.push(' ');
            }
            HexRow { offset: (row * 16) as u32, hex, ascii }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Plain-text report

pub fn build_report(
    i: &Inspection,
    digest: Option<&Digest>,
    hash_note: Option<&str>,
    look: &Look,
    s: &Strings,
) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "{}", s.report_title);
    let _ = writeln!(out, "{}", "=".repeat(s.report_title.len()));
    let _ = writeln!(out, "{}: {}", "Path", i.path.display());
    let detail = i.kind.detail();
    let _ = writeln!(
        out,
        "{}: {}{}",
        s.card_file,
        i.kind.label(s),
        if detail.is_empty() { String::new() } else { format!(" — {detail}") }
    );
    let _ = writeln!(out, "{}: {}", s.size, size_line(i, s));
    let attrs: Vec<&str> = i.attributes.iter().map(|a| s.attribute(*a)).collect();
    let _ = writeln!(out, "{}: {}", s.attributes, if attrs.is_empty() { s.none.to_string() } else { attrs.join(", ") });
    if let Some(n) = i.links {
        let _ = writeln!(out, "{}: {n}", s.links);
    }
    if let Some(id) = i.file_index {
        let _ = writeln!(out, "{}: 0x{id:016X}", s.file_id);
    }
    if let Some(serial) = i.volume_serial {
        let _ = writeln!(out, "{}: 0x{serial:08X}", s.volume);
    }
    for (label, value) in [(s.created, &i.created), (s.modified, &i.modified), (s.accessed, &i.accessed)] {
        if let Some(v) = value {
            let _ = writeln!(out, "{label}: {v}");
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "[{}]", s.card_hash);
    match digest {
        Some(d) => {
            let _ = writeln!(out, "{}: {}", s.sha256, d.sha256);
            let _ = writeln!(out, "{}: {:08x}", s.crc32, d.crc32);
        }
        None => {
            let note = hash_note.unwrap_or(if i.is_dir { s.hash_folder_na } else { "" });
            if note.is_empty() {
                let _ = writeln!(out, "{}: {}", s.sha256, "-");
            } else {
                let _ = writeln!(out, "{}: {note}", s.sha256);
            }
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "[{}]", s.card_streams);
    match &i.zone {
        Some(z) => {
            let _ = writeln!(out, "{}: {} ({:?})", s.zone, s.zone(z.zone_id), z.zone_id);
            if let Some(h) = &z.host {
                let _ = writeln!(out, "{}: {h}", s.host_url);
            }
            if let Some(r) = &z.referrer {
                let _ = writeln!(out, "{}: {r}", s.referrer);
            }
        }
        None => {
            let _ = writeln!(out, "{}", s.motw_none);
        }
    }
    if !i.is_dir {
        if i.streams.is_empty() {
            let _ = writeln!(out, "{}: {}", s.streams, s.streams_none);
        } else {
            let list: Vec<String> = i.streams.iter().map(|st| format!(":{} ({} {})", st.name, st.size, s.bytes)).collect();
            let _ = writeln!(out, "{}: {}", s.streams, list.join(", "));
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "[{}]", s.card_locks);
    match &i.lockers {
        Lockers::NotChecked => {
            let _ = writeln!(out, "{}", s.locks_folder_na);
        }
        Lockers::Free => {
            let _ = writeln!(out, "{}", s.locks_none);
        }
        Lockers::Failed => {
            let _ = writeln!(out, "{}", s.locks_failed);
        }
        Lockers::Held(list) => {
            for l in list {
                let _ = match &l.image {
                    Some(img) => writeln!(out, "{} ({} {}) — {img}", l.name, s.pid, l.pid),
                    None => writeln!(out, "{} ({} {})", l.name, s.pid, l.pid),
                };
            }
        }
    }
    let _ = writeln!(out);
    match &i.preview {
        Preview::Text(lines) if !lines.is_empty() => {
            let _ = writeln!(out, "[{}]", s.peek_text);
            for l in lines {
                let _ = writeln!(out, "{l}");
            }
        }
        Preview::Hex(rows) if !rows.is_empty() => {
            let _ = writeln!(out, "[{}]", s.peek_hex);
            for r in rows {
                let _ = writeln!(out, "{:08X}  {}  |{}|", r.offset, r.hex, r.ascii);
            }
        }
        Preview::Image { detail } => {
            let _ = writeln!(out, "[{}] {detail}", s.peek_image);
        }
        Preview::Folder { entries, more } => {
            let _ = writeln!(out, "[{}] {} {}", s.peek_folder, entries.len() + more, s.items);
            for e in entries {
                let _ = writeln!(out, "  {e}");
            }
            if *more > 0 {
                let _ = writeln!(out, "  … +{more} {}", s.more_items);
            }
        }
        _ => {}
    }
    let _ = writeln!(out, "RustyLens · {}", crate::look::look_label(look));
    out
}

pub fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// "1.4 MB" with binary units, or "512 B" below a kilobyte.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

fn size_line(i: &Inspection, s: &Strings) -> String {
    if i.is_dir {
        return "-".into();
    }
    let mut line = format!("{} ({} {})", human_size(i.size), group_digits(i.size), s.bytes);
    if let Some(disk) = i.size_on_disk {
        if disk != i.size {
            line.push_str(&format!(" · {} {}", human_size(disk), s.on_disk));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{strings, Lang};
    use crate::look::builtin;

    #[test]
    fn stream_names_drop_the_default_data_stream() {
        assert_eq!(stream_display_name(":$DATA"), None);
        assert_eq!(stream_display_name(":Zone.Identifier:$DATA"), Some("Zone.Identifier".into()));
        assert_eq!(stream_display_name(":encryptable:$DATA"), Some("encryptable".into()));
        assert_eq!(stream_display_name(":foo:$INDEX_ALLOCATION"), None);
        assert_eq!(stream_display_name("junk"), None);
    }

    #[test]
    fn zone_text_parses_the_documented_keys() {
        let z = parse_zone_text("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/a.zip\r\nRefererUrl=https://example.com/\r\n", 178);
        assert_eq!(z.zone_id, Some(3));
        assert_eq!(z.host.as_deref(), Some("https://example.com/a.zip"));
        assert_eq!(z.referrer.as_deref(), Some("https://example.com/"));
        assert_eq!(z.stream_size, 178);
        let empty = parse_zone_text("", 0);
        assert_eq!(empty.zone_id, None);
        assert_eq!(empty.host, None);
        let weird = parse_zone_text("ZoneId=notanumber\nHostUrl=\n", 12);
        assert_eq!(weird.zone_id, None);
        assert_eq!(weird.host, None);
    }

    #[test]
    fn png_and_gif_dimensions_come_from_the_header() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        assert_eq!(png_dims(&png), Some((640, 480)));
        let kind = classify(&png, 2000, Path::new("x.bin"));
        assert_eq!(kind, Kind::Image { format: "PNG", dims: Some((640, 480)) });
        assert_eq!(classify(b"GIF89a\x20\x00\x10\x00rest", 20, Path::new("a.gif")), Kind::Image { format: "GIF", dims: Some((32, 16)) });
    }

    #[test]
    fn jpeg_scanning_skips_segments_until_the_frame_header() {
        let mut jpg = vec![0xFF, 0xD8];
        jpg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]); // APP0, 16 bytes
        jpg.extend_from_slice(&[0u8; 14]);
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        jpg.extend_from_slice(&300u16.to_be_bytes());
        jpg.extend_from_slice(&400u16.to_be_bytes());
        jpg.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        assert_eq!(jpeg_dims(&jpg), Some((400, 300)));
        let truncated = &jpg[..6];
        assert_eq!(jpeg_dims(truncated), None);
    }

    #[test]
    fn pe_headers_name_bits_cpu_subsystem_and_dll() {
        let mut pe = vec![0u8; 0x200];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        pe[0x80 + 22..0x80 + 24].copy_from_slice(&0x2022u16.to_le_bytes()); // DLL | executable
        pe[0x80 + 24..0x80 + 26].copy_from_slice(&0x20B_u16.to_le_bytes()); // optional magic
        pe[0x80 + 24 + 68..0x80 + 24 + 70].copy_from_slice(&2u16.to_le_bytes()); // GUI
        assert_eq!(
            describe_pe(&pe),
            Some(Kind::Executable { format: "PE32+ · x64 · Windows GUI", dll: true })
        );
        assert!(describe_pe(b"MZ").is_none());
    }

    #[test]
    fn text_detection_accepts_utf8_and_utf16_and_refuses_binaries() {
        assert_eq!(text_encoding(b"hello world\n"), Some("ASCII"));
        assert_eq!(text_encoding("merhaba dünya\n".as_bytes()), Some("UTF-8"));
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice("içerik".as_bytes());
        assert_eq!(text_encoding(&bom), Some("UTF-8 with BOM"));
        let mut utf16 = vec![0xFF, 0xFE];
        for u in "hello".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(text_encoding(&utf16), Some("UTF-16 LE"));
        assert_eq!(text_encoding(&[0, 1, 2, 3, 0, 0, 0xFF, 0x80]), None);
        assert_eq!(classify(b"hello world\n", 12, Path::new("a.txt")), Kind::Text { encoding: "ASCII" });
        assert_eq!(classify(&[0u8, 1, 2, 3, 250, 251, 252], 7, Path::new("a.bin")), Kind::Unknown);
    }

    #[test]
    fn text_preview_keeps_the_first_lines_clean_and_short() {
        let text = "first\tline\r\nsecond line\r\n\r\nlast";
        let lines = text_lines(text.as_bytes());
        assert_eq!(lines, ["first    line", "second line", "", "last"]);
        let long = "x".repeat(300);
        let lines = text_lines(long.as_bytes());
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].chars().count(), PREVIEW_LINE_CHARS + 1);
        assert!(lines[0].ends_with('…'));
        let many = (0..50).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        assert_eq!(text_lines(many.as_bytes()).len(), PREVIEW_LINES);
    }

    #[test]
    fn hex_rows_show_offsets_bytes_and_ascii() {
        let rows = hex_rows(b"Hello, world!\x00\x01");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].offset, 0);
        assert_eq!(rows[0].hex.len(), 48, "the ASCII column lines up on every row");
        assert_eq!(rows[0].hex.trim_end(), "48 65 6C 6C 6F 2C 20 77  6F 72 6C 64 21 00 01");
        assert_eq!(rows[0].ascii, "Hello, world!.. ");
        let rows = hex_rows(&[0xAAu8; 200]);
        assert_eq!(rows.len(), HEX_ROWS);
        assert_eq!(rows[7].offset, 112);
    }

    #[test]
    fn sizes_are_human_readable_and_exact() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1024), "1.00 KB");
        assert_eq!(human_size(1536), "1.50 KB");
        assert_eq!(human_size(10 * 1024), "10.0 KB");
        assert_eq!(human_size(150 * 1024), "150 KB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.00 GB");
        assert_eq!(group_digits(1_489_213), "1 489 213");
        assert_eq!(group_digits(999), "999");
    }

    #[test]
    fn inspecting_a_real_text_file_finds_streams_attrs_and_preview() {
        let dir = std::env::temp_dir().join(format!("rustylens-inspect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "hello from the bench\nsecond line\n").unwrap();
        let info = inspect(&file).unwrap();
        assert_eq!(info.kind, Kind::Text { encoding: "ASCII" });
        assert_eq!(info.size, 33);
        assert!(info.name == "note.txt" && !info.is_dir);
        assert!(info.links.unwrap_or(0) >= 1);
        assert!(info.file_index.is_some());
        assert!(info.created.is_some() && info.modified.is_some());
        assert!(matches!(info.preview, Preview::Text(ref l) if l.len() == 2 && l[0] == "hello from the bench"));
        assert!(matches!(info.lockers, Lockers::Free | Lockers::Held(_)), "Restart Manager answers");
        assert!(info.streams.is_empty(), "a fresh text file has no alternate streams");
        assert_eq!(info.zone, None);
        // and a folder
        let folder = inspect(&dir).unwrap();
        assert!(folder.is_dir && folder.kind == Kind::Folder);
        assert!(matches!(folder.preview, Preview::Folder { .. }));
        assert_eq!(folder.lockers, Lockers::NotChecked);
        assert_eq!(inspect(&dir.join("nope")).unwrap_err(), InspectError::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_zone_identifier_stream_is_found_parsed_and_removed_by_unblock() {
        let dir = std::env::temp_dir().join(format!("rustylens-zone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("downloaded.txt");
        std::fs::write(&file, "downloaded bytes").unwrap();
        // Writing an alternate stream through std's path API works on NTFS.
        let ads = PathBuf::from(format!("{}:Zone.Identifier", file.display()));
        let written = std::fs::write(&ads, "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/x\r\n");
        if written.is_ok() {
            let info = inspect(&file).unwrap();
            assert!(info.streams.iter().any(|s| s.name == "Zone.Identifier"));
            let zone = info.zone.expect("zone parsed");
            assert_eq!(zone.zone_id, Some(3));
            assert_eq!(zone.host.as_deref(), Some("https://example.com/x"));
            assert_eq!(unblock(&file), Ok(true));
            assert_eq!(unblock(&file), Ok(false), "a second cleanup is harmless");
            let info = inspect(&file).unwrap();
            assert_eq!(info.zone, None);
            assert!(info.streams.is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_report_names_the_file_its_digest_and_its_look() {
        let dir = std::env::temp_dir().join(format!("rustylens-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("r.txt");
        std::fs::write(&file, "abc").unwrap();
        let info = inspect(&file).unwrap();
        let digest = Digest { sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(), crc32: 0x3524_41c2, size: 3 };
        let look = builtin("dark", "en");
        let report = build_report(&info, Some(&digest), None, &look, strings(Lang::En));
        assert!(report.contains("RustyLens report"));
        assert!(report.contains("r.txt"));
        assert!(report.contains("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        assert!(report.contains("352441c2"));
        assert!(report.contains("No download mark"));
        assert!(report.contains("RustyLens · dark · built-in colours"));
        let tr = build_report(&info, None, Some("Özet hesaplanıyor…"), &look, strings(Lang::Tr));
        assert!(tr.contains("RustyLens raporu"));
        assert!(tr.contains("Özet hesaplanıyor…"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
