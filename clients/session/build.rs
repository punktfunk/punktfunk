//! Stamp the build version, and embed the Windows version-info + icon resources into
//! `punktfunk-session.exe`. The icon drives Explorer, and `pf-presenter`'s
//! `win32::stamp_window_icon` loads it by ordinal 1 onto the SDL window's title bar / taskbar /
//! Alt-Tab (SDL's own window-class icon is the generic default).

fn main() {
    // The version the console shows and its update check compares, as clients/linux/build.rs
    // stamps the shell's: packaging sets PUNKTFUNK_BUILD_VERSION; a plain build uses the crate's.
    // Windows reads its version slot instead (src/version.rs).
    let version = std::env::var("PUNKTFUNK_BUILD_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "unknown".into()));
    println!("cargo:rustc-env=PUNKTFUNK_VERSION={version}");
    println!("cargo:rerun-if-env-changed=PUNKTFUNK_BUILD_VERSION");

    // No Linux leg for resources: this binary carries no toolkit, so it has no gresource to
    // compile. The OS-mark icons belong to the GTK shell (`clients/linux/data`).

    // cfg(windows) is the HOST (skips Linux/macOS builds of this cross-platform binary);
    // CARGO_CFG_WINDOWS is the TARGET (x64 and cross-compiled ARM64 both pass).
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let icon = "../../packaging/windows/branding/punktfunk.ico";
        println!("cargo:rerun-if-changed={icon}");
        winresource::WindowsResource::new()
            // Ordinal 1 — pf-presenter's win32.rs loads it by this id for WM_SETICON.
            .set_icon_with_id(icon, "1")
            // The version-info strings Windows shows for the bare exe (Properties→Details
            // lists FileDescription).
            .set("FileDescription", "Punktfunk Session")
            .set("ProductName", "Punktfunk")
            .set("CompanyName", "unom")
            .compile()
            .expect("embed windows icon resource");
    }
}
