# RustyLens

RustyLens is a file inspector add-on for [rustyfiles](https://github.com/gelenmedya/rustyfiles). It opens one file or folder and shows what it really is: the type read from its bytes, size and size on disk, links, file ID, attributes and dates, NTFS alternate streams, the Zone.Identifier download mark, the programs holding it open, a peek at its contents and streamed SHA-256 and CRC-32 checksums.

It is a separate 64-bit Windows program written in Rust with the Win32 API. It sends and receives nothing over the network.

![RustyLens showing a text file](assets/screenshot-file.png)

## What it shows

- **File** — real type from magic bytes, including PNG, JPEG, GIF, BMP, WebP, TIFF, ICO, PE, PDF, ZIP/7z/RAR/ISO, audio, video, fonts, UTF-8/UTF-16 text and folders; logical size and size on disk; hard links; NTFS file ID and volume serial; attributes.
- **Dates** — created, modified and last accessed.
- **Checksums** — SHA-256 and CRC-32 in one streamed pass, with progress and Cancel. Copy puts the full digest on the clipboard. The report copies the same values shown in the window.
- **Downloads and alternate streams** — the `Zone.Identifier` mark with zone, host and referrer, and an **Unblock** button that deletes only that stream. The button is the only change RustyLens makes outside its own data folder, and only on a file you chose.
- **Open in** — Restart Manager lists each program holding the file open with its PID and image path.
- **Peek inside** — first lines of text, a bounded hexadecimal view, image dimensions and format, or the first entries of a folder.
- **Recent** — the empty state lists the last six paths you opened; Clear empties the list.

![A PDF carrying the web mark](assets/screenshot-download-mark.png)

## Running it

| Action | How |
| --- | --- |
| Inspect a path | Drop a file or folder on the window, pass it on the command line (`rustylens.exe "C:\path\file"`), or press **Another file** / **Open**. |
| Refresh | **Refresh** or `F5`. |
| Copy the full report | **Copy report** or `Ctrl+C`. |
| Move between controls | `Tab` / `Shift+Tab`; `Enter` or `Space` activates. |
| File picker | `Ctrl+O`. |
| Close | `Esc` or the window close button. |

Windows shows the **Open** / **Another file** label in the current language.

Unknown command-line arguments are ignored. `--theme system|light|dark|black` and `--lang <code>` are accepted from rustyfiles or a shortcut.

## Appearance

RustyLens follows rustyfiles' live appearance file by default:

- `RUSTYFILES_LOOK` when rustyfiles started it, otherwise `look.json` two folders above the installed executable (`<root>\<id>\<version>\rustylens.exe` → `<root>\look.json`).
- It polls while the window is visible and reapplies the whole palette together: theme, theme-folder colours including alpha compositing, accent, font, text size and language. A broken or missing file keeps the last good snapshot.
- The title bar follows light/dark through DWM; the window icon takes the resolved accent.
- With no usable `look.json`, it falls back to `--theme` and `--lang`; `system` resolves through the Windows app theme and display language. Built-in light, dark and black palettes cover missing colours. A missing font goes through the normal GDI font substitution.

![Light theme in Turkish](assets/screenshot-light-turkish.png)

## Network, data and removal

- **Network:** no network code is linked or called. Nothing leaves the machine.
- **Data kept:** `recent.json` in `%APPDATA%\rustylens`, or `%RUSTYFILES_CONFIG_DIR%\rustylens` in a portable or test copy. It holds at most six paths you opened. There are no other settings.
- **Changes outside its folder:** none during normal use. Pressing **Unblock** removes the `Zone.Identifier` alternate data stream from that one file, the same change as Windows' own Unblock box.
- **Uninstall:** `rustylens.exe --uninstall` exits immediately before creating a window. There is no `uninstall` field in the catalogue entry because nothing outside the program folder needs restoring. Remove leaves `recent.json` behind; delete `%APPDATA%\rustylens` to clear it.

## Build

Needs Rust 1.101.0 (x86_64-pc-windows-msvc) on Windows. The program links only `user32`, `gdi32`, `shell32`, `comdlg32`, `advapi32`, `dwmapi`, `ole32`, `rstrtmgr` and the Windows import libraries through `windows-sys`.

```powershell
cargo test --locked
cargo build --release --locked
```

The release executable is about 371 KiB. It is not code-signed.

To produce the store package locally:

```powershell
.\package.ps1 -Repo Tcpzox/rustylens
```

`dist\rustylens-0.1.1-x64.zip` contains `rustylens.exe` at its top level. The script also writes `dist\rustylens-256.png` and `dist\addons-entry.json`, with the finished ZIP's byte count and SHA-256.

## Release

`.github/workflows/release.yml` tests every push and pull request. Pushing a tag `vX.Y.Z` whose version matches `Cargo.toml` builds the x64 package on `windows-latest` and attaches `rustylens-X.Y.Z-x64.zip`, `rustylens-256.png` and `addons-entry.json` to that tag's GitHub release as `github-actions[bot]`. The workflow also prints and attaches `addons-entry.json`; copy that entry's URLs, byte count and SHA-256 into `addons.json`, since the ZIP's digest comes from the CI asset and differs from a local build. When the repository has a `VT_API_KEY` Actions secret (a VirusTotal API key), the release job uploads the finished ZIP to VirusTotal and adds the report link to the release notes and job summary; without the secret that step is skipped.

## Tested

- Windows 11 Home Single Language 26H2, build 26300.10251, x64.
- `cargo test --locked`: 28 passed. Release build with Rust 1.101.0.
- Real window checks: text, PDF with `Zone.Identifier`, PNG, folder, missing path, locked file held by PowerShell (Restart Manager showed the PID), Unblock, Copy report, live `look.json` replacement to black/amber with 112% text, Turkish light palette, empty state with recents.
- SHA-256 and CRC-32 checked against FIPS vectors, Windows `Get-FileHash` on a 700 MB file, and the clipboard report.
- Measurements: 379,904-byte release executable; about 18.8 MB working set, 5.8 MB private bytes and 196 handles while showing a text file; 0.0 ms CPU over 10 idle seconds with the window visible.
- Not tested: ARM64 (no build is published), Windows 10, physical displays above 100% DPI scaling, high-contrast themes, RTL layouts, and installation through rustyfiles' Add-on store against a published release (the local package and entry were tested instead).

## Licence

MIT — see [LICENSE](LICENSE).
