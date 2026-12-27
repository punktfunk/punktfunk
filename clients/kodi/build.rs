//! Deflates the third-party notices for the Licences screen and stamps the build version.

use std::path::Path;

fn main() {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let notices = Path::new(&var("CARGO_MANIFEST_DIR")).join("THIRD-PARTY-NOTICES.txt");
    println!("cargo:rerun-if-changed={}", notices.display());
    let text = std::fs::read(&notices).expect("read THIRD-PARTY-NOTICES.txt");
    let packed = miniz_oxide::deflate::compress_to_vec(&text, 9);
    std::fs::write(Path::new(&var("OUT_DIR")).join("notices.deflate"), packed)
        .expect("write notices.deflate");

    // Packaging sets the full package version; a plain `cargo build` uses the crate's.
    println!("cargo:rerun-if-env-changed=PUNKTFUNK_BUILD_VERSION");
    let version = match var("PUNKTFUNK_BUILD_VERSION") {
        v if v.trim().is_empty() => var("CARGO_PKG_VERSION"),
        v => v,
    };
    println!("cargo:rustc-env=PUNKTFUNK_VERSION={version}");
}
