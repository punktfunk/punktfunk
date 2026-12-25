//! On macOS, compiles the app's USB and HID sources and `swift/Bridge.swift` into one static
//! library for the recorder.

use std::path::PathBuf;
use std::process::Command;

const VR: &str = "../../clients/apple/Sources/PunktfunkKit/VR";
const SOURCES: [&str; 5] = [
    "Psvr2Device.swift",
    "SenseDevice.swift",
    "SenseHands.swift",
    "SenseHid.swift",
    "UsbInterface.swift",
];
/// The app's own lowest macOS (`clients/apple/Package.swift`).
const MACOS: &str = "14.0";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        _ => "x86_64",
    };
    let sources: Vec<String> = SOURCES
        .iter()
        .map(|name| format!("{VR}/{name}"))
        .chain(["swift/Bridge.swift".into()])
        .collect();
    for source in &sources {
        println!("cargo:rerun-if-changed={source}");
    }
    let built = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-O",
            "-wmo",
            "-parse-as-library",
        ])
        .args(["-emit-library", "-static", "-swift-version", "5"])
        .args(["-module-name", "Psvr2Recorder", "-target"])
        .arg(format!("{arch}-apple-macosx{MACOS}"))
        .args(&sources)
        .arg("-o")
        .arg(out.join("libpsvr2_bridge.a"))
        .status()
        .expect("run swiftc");
    assert!(built.success(), "swiftc: {built}");
    let sdk = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .expect("find the macos sdk");
    let sdk = String::from_utf8(sdk.stdout).expect("sdk path");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=psvr2_bridge");
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        sdk.trim()
    );
    println!("cargo:rustc-link-arg-bins=-mmacosx-version-min={MACOS}");
}
