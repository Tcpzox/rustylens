//! Embeds the application icon and version strings so Explorer, shortcuts and the Start menu
//! show the same mark the window draws.

fn main() {
    println!("cargo:rerun-if-changed=assets/rustylens.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rustylens.ico");
        res.set("ProductName", "RustyLens");
        res.set("FileDescription", "RustyLens file inspector");
        res.set("OriginalFilename", "rustylens.exe");
        res.set("LegalCopyright", "Copyright (c) 2026 Zox (Tcpzox). MIT Licence.");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed icon resources: {e}");
        }
    }
}
