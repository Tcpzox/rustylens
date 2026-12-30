//! RustyLens — a file inspector for rustyfiles.
//!
//! Started by rustyfiles with `--theme <system|light|dark|black>` and `--lang <code>`, or on its
//! own with a path. It follows `<root>/look.json` (or `RUSTYFILES_LOOK`) while it runs. No
//! network code is linked into this program.

#![windows_subsystem = "windows"]

mod hash;
mod i18n;
mod inspect;
mod look;
mod ui;
mod win;

use std::path::PathBuf;

struct Args {
    theme: String,
    lang: String,
    path: Option<PathBuf>,
    uninstall: bool,
}

fn parse_args<I: IntoIterator<Item = std::ffi::OsString>>(args: I) -> Args {
    let mut out = Args { theme: "system".into(), lang: "system".into(), path: None, uninstall: false };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "--theme" => {
                if let Some(v) = it.next() {
                    out.theme = v.to_string_lossy().into_owned();
                }
            }
            "--lang" => {
                if let Some(v) = it.next() {
                    out.lang = v.to_string_lossy().into_owned();
                }
            }
            "--uninstall" => out.uninstall = true,
            _ if text.starts_with("--theme=") => out.theme = text["--theme=".len()..].to_string(),
            _ if text.starts_with("--lang=") => out.lang = text["--lang=".len()..].to_string(),
            _ if text.starts_with("--") => {}
            _ if !text.is_empty() => {
                if out.path.is_none() {
                    out.path = Some(PathBuf::from(arg));
                }
            }
            _ => {}
        }
    }
    out
}

fn main() {
    let args = parse_args(std::env::args_os().skip(1));
    if args.uninstall {
        // RustyLens registers nothing outside its own data folder, so there is nothing to undo.
        return;
    }
    win::enable_dpi_awareness();
    let code = ui::run(args.theme, args.lang, args.path, ui::data_directory());
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<std::ffi::OsString> {
        args.iter().map(std::ffi::OsString::from).collect()
    }

    #[test]
    fn rustyfiles_arguments_and_a_path_are_understood() {
        let a = parse_args(os(&["--theme", "dark", "--lang", "tr"]));
        assert_eq!(a.theme, "dark");
        assert_eq!(a.lang, "tr");
        assert!(a.path.is_none() && !a.uninstall);
        let b = parse_args(os(&["--theme", "light", "--lang", "en", "--snip"]));
        assert_eq!(b.theme, "light");
        assert!(b.path.is_none(), "unknown arguments are ignored");
        let c = parse_args(os(&[r"C:\temp\a file.txt"]));
        assert_eq!(c.path, Some(PathBuf::from(r"C:\temp\a file.txt")));
        assert_eq!(c.theme, "system");
        let d = parse_args(os(&["--theme=black", "--lang=tr-TR", "--uninstall"]));
        assert_eq!(d.theme, "black");
        assert_eq!(d.lang, "tr-TR");
        assert!(d.uninstall);
    }
}
