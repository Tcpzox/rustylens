//! live look: reads rustyfiles' look.json and turns it into solid colours for GDI.
//!
//! Colours with alpha are composited the same way a window would show them (over the theme's
//! base, then cards over the window), so what is drawn is the palette rustyfiles resolved,
//! including a theme folder's colours, with an opaque fill that needs no glass attached.

use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }
    /// Blends `self` toward `other`; t = 0 keeps self, t = 1 gives other.
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8;
        Rgb::new(f(self.r, other.r), f(self.g, other.g), f(self.b, other.b))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn opaque(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }
    /// `#RRGGBB` is opaque, `#RRGGBBAA` has the alpha last. A missing `#` is tolerated.
    pub fn parse(text: &str) -> Option<Rgba> {
        let h = text.trim().trim_start_matches('#');
        if h.len() != 6 && h.len() != 8 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        Some(Rgba {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
            a: if h.len() == 8 { byte(6)? } else { 255 },
        })
    }
    /// Source-over composite onto an opaque background.
    pub fn over(self, base: Rgb) -> Rgb {
        let a = self.a as u32;
        let ch = |fg: u8, bg: u8| ((fg as u32 * a + bg as u32 * (255 - a) + 127) / 255) as u8;
        Rgb::new(ch(self.r, base.r), ch(self.g, base.g), ch(self.b, base.b))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RawColors {
    pub window: Rgba,
    pub sidebar: Rgba,
    pub content: Rgba,
    pub card: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    pub border: Rgba,
    pub divider: Rgba,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    pub selection: Rgba,
    pub danger: Rgba,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub from_file: bool,
    pub theme: String,
    pub language: String,
    pub font: String,
    pub text_percent: f32,
    pub material: String,
    pub colors: RawColors,
}

/// Solid colours GDI can draw, already composited from the look's palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub base: Rgb,
    pub bg: Rgb,
    pub card: Rgb,
    pub text: Rgb,
    pub text_secondary: Rgb,
    pub text_tertiary: Rgb,
    pub border: Rgb,
    pub divider: Rgb,
    pub accent: Rgb,
    pub accent_text: Rgb,
    pub hover: Rgb,
    pub pressed: Rgb,
    pub selection: Rgb,
    pub danger: Rgb,
    pub dark: bool,
}

fn dark_colors() -> RawColors {
    RawColors {
        window: Rgba { r: 0x20, g: 0x20, b: 0x20, a: 0x66 },
        sidebar: Rgba { r: 0, g: 0, b: 0, a: 0 },
        content: Rgba { r: 0x14, g: 0x14, b: 0x14, a: 0x73 },
        card: Rgba::opaque(0x2C, 0x2C, 0x2C),
        text: Rgba { r: 255, g: 255, b: 255, a: 0xF0 },
        text_secondary: Rgba { r: 255, g: 255, b: 255, a: 0xB3 },
        text_tertiary: Rgba { r: 255, g: 255, b: 255, a: 0x75 },
        border: Rgba { r: 255, g: 255, b: 255, a: 0x14 },
        divider: Rgba { r: 255, g: 255, b: 255, a: 0x12 },
        accent: Rgba::opaque(0x29, 0xF7, 0xFF),
        accent_text: Rgba { r: 0, g: 0, b: 0, a: 0xE6 },
        hover: Rgba { r: 255, g: 255, b: 255, a: 0x0F },
        pressed: Rgba { r: 255, g: 255, b: 255, a: 0x1A },
        selection: Rgba { r: 255, g: 255, b: 255, a: 0x16 },
        danger: Rgba::opaque(0xFF, 0x99, 0xA4),
    }
}

fn light_colors() -> RawColors {
    RawColors {
        window: Rgba::opaque(0xF3, 0xF3, 0xF3),
        sidebar: Rgba { r: 0, g: 0, b: 0, a: 0 },
        content: Rgba::opaque(0xF9, 0xF9, 0xF9),
        card: Rgba::opaque(0xFF, 0xFF, 0xFF),
        text: Rgba::opaque(0x1A, 0x1A, 0x1A),
        text_secondary: Rgba::opaque(0x5F, 0x5F, 0x5F),
        text_tertiary: Rgba::opaque(0x8A, 0x8A, 0x8A),
        border: Rgba { r: 0, g: 0, b: 0, a: 0x1C },
        divider: Rgba { r: 0, g: 0, b: 0, a: 0x14 },
        accent: Rgba::opaque(0x00, 0x67, 0xC0),
        accent_text: Rgba::opaque(0xFF, 0xFF, 0xFF),
        hover: Rgba { r: 0, g: 0, b: 0, a: 0x0C },
        pressed: Rgba { r: 0, g: 0, b: 0, a: 0x18 },
        selection: Rgba { r: 0, g: 0, b: 0, a: 0x12 },
        danger: Rgba::opaque(0xC4, 0x2B, 0x1C),
    }
}

fn black_colors() -> RawColors {
    RawColors {
        window: Rgba::opaque(0, 0, 0),
        sidebar: Rgba::opaque(0, 0, 0),
        content: Rgba::opaque(0x0A, 0x0A, 0x0A),
        card: Rgba::opaque(0x14, 0x14, 0x14),
        text: Rgba::opaque(0xFF, 0xFF, 0xFF),
        text_secondary: Rgba::opaque(0xB0, 0xB0, 0xB0),
        text_tertiary: Rgba::opaque(0x78, 0x78, 0x78),
        border: Rgba { r: 255, g: 255, b: 255, a: 0x1A },
        divider: Rgba { r: 255, g: 255, b: 255, a: 0x12 },
        accent: Rgba::opaque(0x29, 0xF7, 0xFF),
        accent_text: Rgba::opaque(0, 0, 0),
        hover: Rgba { r: 255, g: 255, b: 255, a: 0x0F },
        pressed: Rgba { r: 255, g: 255, b: 255, a: 0x1F },
        selection: Rgba { r: 255, g: 255, b: 255, a: 0x18 },
        danger: Rgba::opaque(0xFF, 0x99, 0xA4),
    }
}

/// Whether Windows' app theme is light, read the same way every other native app does.
pub fn system_is_light() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
    let name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut std::ffi::c_void,
            &mut size,
        )
    };
    status != 0 || value != 0
}

/// The Windows display language, as far as RustyLens speaks it: Turkish when the user's UI
/// language is Turkish, English otherwise.
pub fn system_language() -> String {
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    let primary = id & 0x03FF;
    if primary == 0x1F {
        "tr".into()
    } else {
        "en".into()
    }
}

/// Resolves a `--theme` preference to `light`, `dark` or `black`.
pub fn resolve_theme(preference: &str) -> String {
    match preference.to_ascii_lowercase().as_str() {
        "light" => "light".into(),
        "dark" => "dark".into(),
        "black" => "black".into(),
        _ => {
            if system_is_light() {
                "light".into()
            } else {
                "dark".into()
            }
        }
    }
}

fn builtin_colors(theme: &str) -> RawColors {
    match theme {
        "light" => light_colors(),
        "black" => black_colors(),
        _ => dark_colors(),
    }
}

/// The palette used when there is no usable look.json: `--theme` (or Windows) and the defaults
/// above.
pub fn builtin(theme_pref: &str, lang_pref: &str) -> Look {
    let theme = resolve_theme(theme_pref);
    let language = match lang_pref.to_ascii_lowercase().as_str() {
        "system" | "" => system_language(),
        other => other.to_string(),
    };
    Look {
        from_file: false,
        colors: builtin_colors(&theme),
        theme,
        language,
        font: "Segoe UI Variable Text".into(),
        text_percent: 100.0,
        material: "solid".into(),
    }
}

fn color_or(v: &serde_json::Value, key: &str, fallback: Rgba) -> Rgba {
    v.get(key).and_then(|x| x.as_str()).and_then(Rgba::parse).unwrap_or(fallback)
}

/// Parses look.json. Unknown keys and unknown `version` values are ignored; missing colours
/// fall back to the built-in palette of the named theme, so a partial file still draws.
pub fn parse(text: &str) -> Option<Look> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if !v.is_object() {
        return None;
    }
    let theme = match v.get("theme").and_then(|t| t.as_str()) {
        Some("light") => "light",
        Some("dark") => "dark",
        Some("black") => "black",
        _ => match v.get("theme_setting").and_then(|t| t.as_str()) {
            Some("light") => "light",
            Some("dark") => "dark",
            Some("black") => "black",
            _ => return None,
        },
    };
    let d = builtin_colors(theme);
    let c = v.get("colors").cloned().unwrap_or(serde_json::Value::Null);
    let colors = RawColors {
        window: color_or(&c, "window", d.window),
        sidebar: color_or(&c, "sidebar", d.sidebar),
        content: color_or(&c, "content", d.content),
        card: color_or(&c, "card", d.card),
        text: color_or(&c, "text", d.text),
        text_secondary: color_or(&c, "text_secondary", d.text_secondary),
        text_tertiary: color_or(&c, "text_tertiary", d.text_tertiary),
        border: color_or(&c, "border", d.border),
        divider: color_or(&c, "divider", d.divider),
        accent: color_or(&c, "accent", color_or(&v, "accent", d.accent)),
        accent_text: color_or(&c, "accent_text", d.accent_text),
        hover: color_or(&c, "hover", d.hover),
        pressed: color_or(&c, "pressed", d.pressed),
        selection: color_or(&c, "selection", d.selection),
        danger: color_or(&c, "danger", d.danger),
    };
    let font = v
        .get("font")
        .and_then(|f| f.as_str())
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or("Segoe UI Variable Text")
        .to_string();
    let text_percent = v
        .get("text_percent")
        .and_then(|p| p.as_f64())
        .filter(|p| p.is_finite())
        .map(|p| (p as f32).clamp(60.0, 200.0))
        .unwrap_or(100.0);
    let language = v.get("language").and_then(|l| l.as_str()).unwrap_or("en").to_string();
    let material = v.get("material").and_then(|m| m.as_str()).unwrap_or("solid").to_string();
    Some(Look { from_file: true, theme: theme.into(), language, font, text_percent, material, colors })
}

impl Look {
    pub fn palette(&self) -> Palette {
        let base = match self.theme.as_str() {
            "light" => Rgb::new(0xF3, 0xF3, 0xF3),
            "black" => Rgb::new(0, 0, 0),
            _ => Rgb::new(0x20, 0x20, 0x20),
        };
        let c = &self.colors;
        let bg = c.window.over(base);
        let card = c.card.over(bg);
        let accent = c.accent.over(bg);
        Palette {
            base,
            bg,
            card,
            text: c.text.over(card),
            text_secondary: c.text_secondary.over(card),
            text_tertiary: c.text_tertiary.over(card),
            border: c.border.over(card),
            divider: c.divider.over(card),
            accent,
            accent_text: c.accent_text.over(accent),
            hover: c.hover.over(card),
            pressed: c.pressed.over(card),
            selection: c.selection.over(card),
            danger: c.danger.over(card),
            dark: self.theme != "light",
        }
    }
}

/// Where look.json is: `RUSTYFILES_LOOK` when rustyfiles started us, otherwise two folders up
/// from `<root>/<id>/<version>/<id>.exe`, which is `<root>/look.json` for a direct start.
pub fn discover_look_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUSTYFILES_LOOK").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    Some(exe.ancestors().nth(3)?.join("look.json"))
}

/// Polls look.json about twice a second while the window is visible. The main process writes
/// through a temporary file and a rename, so a change is noticed by the file's stamp; an
/// unreadable or broken file keeps the last good look.
pub struct LookWatcher {
    pub path: Option<PathBuf>,
    stamp: Option<(Option<SystemTime>, u64)>,
}

impl LookWatcher {
    pub fn new(path: Option<PathBuf>) -> Self {
        LookWatcher { path, stamp: None }
    }

    /// Some(look) when the file has changed since the last call and parses.
    pub fn poll(&mut self) -> Option<Look> {
        let path = self.path.as_ref()?;
        let meta = std::fs::metadata(path).ok()?;
        let stamp = (meta.modified().ok(), meta.len());
        if self.stamp.as_ref() == Some(&stamp) {
            return None;
        }
        self.stamp = Some(stamp);
        let text = std::fs::read_to_string(path).ok()?;
        parse(&text)
    }
}

/// Writes look.json's path for tests and messages.
pub fn look_label(look: &Look) -> String {
    if look.from_file {
        format!("{} · {} · {}", look.theme, look.material, look.font)
    } else {
        format!("{} · built-in colours", look.theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
      "version": 1, "theme": "dark", "theme_setting": "system", "language": "tr", "accent": "#29F7FF",
      "font": "Segoe UI Variable Text", "text_percent": 112, "material": "glass",
      "glass": { "frost": 52, "tint": 50, "refraction": 67, "saturation": 62, "surface": 50 },
      "colors": {
        "window": "#20202066", "sidebar": "#00000000", "content": "#14141473", "card": "#2C2C2C",
        "text": "#FFFFFFF0", "text_secondary": "#FFFFFFB3", "text_tertiary": "#FFFFFF75",
        "border": "#FFFFFF14", "divider": "#FFFFFF12", "accent": "#29F7FF",
        "accent_text": "#000000E6", "hover": "#FFFFFF0F", "pressed": "#FFFFFF1A",
        "selection": "#FFFFFF16", "danger": "#FF99A4"
      }
    }"##;

    #[test]
    fn colours_parse_with_and_without_alpha() {
        assert_eq!(Rgba::parse("#29F7FF"), Some(Rgba { r: 0x29, g: 0xF7, b: 0xFF, a: 255 }));
        assert_eq!(Rgba::parse("#20202066"), Some(Rgba { r: 0x20, g: 0x20, b: 0x20, a: 0x66 }));
        assert_eq!(Rgba::parse("29f7ff"), Some(Rgba::opaque(0x29, 0xF7, 0xFF)));
        for bad in ["#12345", "#GGGGGG", "", "#1234567", "red"] {
            assert_eq!(Rgba::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn alpha_is_composited_over_the_background() {
        let half = Rgba { r: 255, g: 255, b: 255, a: 128 };
        let out = half.over(Rgb::new(0, 0, 0));
        assert!((127..=128).contains(&out.r) && out.r == out.g && out.g == out.b);
        let opaque = Rgba::opaque(10, 20, 30).over(Rgb::new(200, 200, 200));
        assert_eq!(opaque, Rgb::new(10, 20, 30));
    }

    #[test]
    fn the_documented_look_file_parses_and_gives_readable_contrast() {
        let look = parse(SAMPLE).unwrap();
        assert!(look.from_file);
        assert_eq!(look.theme, "dark");
        assert_eq!(look.language, "tr");
        assert_eq!(look.material, "glass");
        assert_eq!(look.text_percent, 112.0);
        let p = look.palette();
        assert_eq!(p.bg, Rgb::new(0x20, 0x20, 0x20));
        assert_eq!(p.card, Rgb::new(0x2C, 0x2C, 0x2C));
        assert_eq!(p.accent, Rgb::new(0x29, 0xF7, 0xFF));
        assert!(p.text.r > 200, "text stays bright on the dark card");
        assert!(p.text_secondary.r < p.text.r && p.text_tertiary.r < p.text_secondary.r);
        assert!(p.dark);
    }

    #[test]
    fn a_theme_folder_palette_is_taken_from_the_file() {
        let text = SAMPLE.replace("#29F7FF", "#FF5500").replace("\"theme\": \"dark\"", "\"theme\": \"light\"");
        let look = parse(&text).unwrap();
        let p = look.palette();
        assert_eq!(p.accent, Rgb::new(0xFF, 0x55, 0x00));
        assert!(!p.dark);
        // the same translucent window colour now composites over the light base
        assert_eq!(p.bg, Rgba::parse("#20202066").unwrap().over(Rgb::new(0xF3, 0xF3, 0xF3)));
        assert_eq!(p.card, Rgb::new(0x2C, 0x2C, 0x2C));
    }

    #[test]
    fn a_broken_or_foreign_file_is_refused_and_keeps_the_caller_s_fallback() {
        assert!(parse("not json").is_none());
        assert!(parse("[]").is_none());
        assert!(parse(r#"{"version": 2}"#).is_none());
        let minimal = parse(r##"{"version":1,"theme":"black","colors":{"card":"#101010"}}"##).unwrap();
        assert_eq!(minimal.palette().card, Rgb::new(0x10, 0x10, 0x10));
        assert_eq!(minimal.text_percent, 100.0);
        assert_eq!(minimal.material, "solid");
    }

    #[test]
    fn the_builtin_palettes_cover_all_three_themes() {
        for theme in ["light", "dark", "black"] {
            let look = builtin(theme, "en");
            assert_eq!(look.theme, theme);
            let p = look.palette();
            let contrast = |a: Rgb, b: Rgb| {
                let la = 0.2126 * a.r as f32 + 0.7152 * a.g as f32 + 0.0722 * a.b as f32;
                let lb = 0.2126 * b.r as f32 + 0.7152 * b.g as f32 + 0.0722 * b.b as f32;
                (la - lb).abs()
            };
            assert!(contrast(p.text, p.card) > 100.0, "{theme}: text on card");
            assert!(contrast(p.accent_text, p.accent) > 80.0, "{theme}: accent text on accent");
            assert_eq!(p.dark, theme != "light");
        }
    }

    #[test]
    fn the_watcher_notices_a_replaced_file_and_keeps_the_last_good_look() {
        let dir = std::env::temp_dir().join(format!("rustylens-look-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("look.json");
        let mut w = LookWatcher::new(Some(file.clone()));
        assert!(w.poll().is_none(), "missing file: no look yet");
        std::fs::write(&file, SAMPLE).unwrap();
        let first = w.poll().expect("first look");
        assert_eq!(first.theme, "dark");
        assert!(w.poll().is_none(), "unchanged file is not read twice");
        std::fs::write(&file, "{ broken").unwrap();
        assert!(w.poll().is_none(), "broken file is ignored");
        let light = SAMPLE.replace("\"theme\": \"dark\"", "\"theme\": \"light\"");
        let tmp = dir.join("look.json.tmp");
        std::fs::write(&tmp, &light).unwrap();
        std::fs::rename(&tmp, &file).unwrap();
        let second = w.poll().expect("replaced atomically");
        assert_eq!(second.theme, "light");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
