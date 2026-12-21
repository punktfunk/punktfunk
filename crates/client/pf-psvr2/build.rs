//! With the `hands` feature, links `libpf_hands.a` from the folder `PF_HANDS_LIB_DIR` names.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PF_HANDS_LIB_DIR");
    if std::env::var_os("CARGO_FEATURE_HANDS").is_none() {
        return;
    }
    let Some(dir) = std::env::var_os("PF_HANDS_LIB_DIR") else {
        fail(
            "the hands feature needs PF_HANDS_LIB_DIR, a folder with libpf_hands.a and pf_hands.h",
        );
    };
    let dir = Path::new(&dir);
    for file in ["libpf_hands.a", "pf_hands.h"] {
        if !dir.join(file).is_file() {
            fail(&format!(
                "PF_HANDS_LIB_DIR ({}) holds no {file}",
                dir.display()
            ));
        }
        println!("cargo:rerun-if-changed={}", dir.join(file).display());
    }
    layout(dir);
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rustc-link-lib=static=pf_hands");
    // The library is C++ inside.
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos" | "ios" | "tvos") => println!("cargo:rustc-link-lib=c++"),
        Ok("windows") => {}
        _ => println!("cargo:rustc-link-lib=stdc++"),
    }
}

/// Compiles and runs a small C program against the header, which writes the structs' sizes and
/// offsets as Rust constants. `src/hands/sys.rs` checks its own declarations against them.
fn layout(dir: &Path) {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let program = out.join("pf_hands_layout.c");
    let source = r#"#include <stddef.h>
#include <stdio.h>
#include "pf_hands.h"
#define S(name, t) printf("pub const %s: usize = %zu;\n", name, sizeof(t))
#define O(name, t, f) printf("pub const %s: usize = %zu;\n", name, offsetof(t, f))
int main(void) {
    S("POSE", pf_pose); S("CAMERA", pf_camera); S("LED", pf_led); S("CONTROLLER", pf_controller);
    S("LIGHT", pf_light); S("HAND", pf_hand); O("CAMERA_IN_HEAD", pf_camera, in_head);
    O("CONTROLLER_IMU_TURN", pf_controller, imu_turn); O("HAND_PLACE_VALID", pf_hand, place_valid);
    O("HAND_SEEN_NS", pf_hand, seen_ns);
    return 0;
}
"#;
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
