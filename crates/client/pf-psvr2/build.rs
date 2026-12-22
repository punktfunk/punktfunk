//! With the `hands` feature, links `libpf_hands.a` from the folder `PF_HANDS_LIB_DIR` names, or
//! from its `out/`, where the library's own build puts it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Every field of every struct in `pf_hands.h`: struct, field, the Rust constant's name.
const FIELDS: &[(&str, &str)] = &[
    ("pf_pose", "position"),
    ("pf_pose", "orientation"),
    ("pf_camera", "fx"),
    ("pf_camera", "fy"),
    ("pf_camera", "cx"),
    ("pf_camera", "cy"),
    ("pf_camera", "kb4"),
    ("pf_camera", "width"),
    ("pf_camera", "height"),
    ("pf_camera", "in_head"),
    ("pf_led", "position"),
    ("pf_led", "normal"),
    ("pf_controller", "leds"),
    ("pf_controller", "imu_turn"),
    ("pf_controller", "imu_place"),
    ("pf_controller", "accel_end"),
    ("pf_controller", "led_visibility"),
    ("pf_controller", "gyro_end"),
    ("pf_light", "x"),
    ("pf_light", "y"),
    ("pf_hand", "position"),
    ("pf_hand", "orientation"),
    ("pf_hand", "velocity"),
    ("pf_hand", "angular_velocity"),
    ("pf_hand", "place_valid"),
    ("pf_hand", "place_tracked"),
    ("pf_hand", "turn_tracked"),
    ("pf_hand", "seen_ns"),
];
const STRUCTS: &[&str] = &[
    "pf_pose",
    "pf_camera",
    "pf_led",
    "pf_controller",
    "pf_light",
    "pf_hand",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for var in ["PF_HANDS_LIB_DIR", "CC", "HOST_CC"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    if std::env::var_os("CARGO_FEATURE_HANDS").is_none() {
        return;
    }
    let Some(dir) = std::env::var_os("PF_HANDS_LIB_DIR") else {
        fail(
            "the hands feature needs PF_HANDS_LIB_DIR, a folder with libpf_hands.a and pf_hands.h",
        );
    };
    let dir = Path::new(&dir);
    let header = dir.join("pf_hands.h");
    let Some(lib) = [dir.to_path_buf(), dir.join("out")]
        .into_iter()
        .find(|d| d.join("libpf_hands.a").is_file())
    else {
        fail(&format!(
            "PF_HANDS_LIB_DIR ({}) holds no libpf_hands.a, nor its out/",
            dir.display()
        ));
    };
    if !header.is_file() {
        fail(&format!(
            "PF_HANDS_LIB_DIR ({}) holds no pf_hands.h",
            dir.display()
        ));
    }
    for file in [&header, &lib.join("libpf_hands.a")] {
        println!("cargo:rerun-if-changed={}", file.display());
    }
    layout(dir);
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=pf_hands");
    // The library is C++ inside.
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos" | "ios" | "tvos" | "visionos") => println!("cargo:rustc-link-lib=c++"),
        Ok("windows") => {}
        _ => println!("cargo:rustc-link-lib=stdc++"),
    }
}

/// Compiles and runs a small C program against the header, which writes every struct's size and
/// every field's offset as Rust constants. `src/hands/sys.rs` checks its declarations against them.
fn layout(dir: &Path) {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let program = out.join("pf_hands_layout.c");
    let name = |s: &str| s.trim_start_matches("pf_").to_uppercase();
    let mut lines = String::new();
    for s in STRUCTS {
        lines += &format!("    S(\"{}\", {s});\n", name(s));
    }
    for (s, f) in FIELDS {
        lines += &format!("    O(\"{}_{}\", {s}, {f});\n", name(s), f.to_uppercase());
    }
    let source = format!(
        "#include <stddef.h>\n#include <stdio.h>\n#include \"pf_hands.h\"\n\
         #define S(n, t) printf(\"pub const %s: usize = %zu;\\n\", n, sizeof(t))\n\
         #define O(n, t, f) printf(\"pub const %s: usize = %zu;\\n\", n, offsetof(t, f))\n\
         int main(void) {{\n{lines}    return 0;\n}}\n"
    );
    std::fs::write(&program, source).expect("write the layout program");
    let compiler = std::env::var("HOST_CC")
        .or_else(|_| std::env::var("CC"))
        .unwrap_or("cc".into());
    let exe = out.join("pf_hands_layout");
    let built = Command::new(&compiler)
        .arg(format!("-I{}", dir.display()))
        .arg(&program)
        .arg("-o")
        .arg(&exe)
        .status();
    if !built.is_ok_and(|s| s.success()) {
        fail(&format!(
            "compile the layout check of pf_hands.h with {compiler}"
        ));
    }
    let Some(printed) = Command::new(&exe)
        .output()
        .ok()
        .filter(|o| o.status.success())
    else {
        fail("run the layout check of pf_hands.h");
    };
    std::fs::write(out.join("pf_hands_layout.rs"), printed.stdout).expect("write the layout");
}

fn fail(line: &str) -> ! {
    eprintln!("{line}");
    std::process::exit(1)
}
