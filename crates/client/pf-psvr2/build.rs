//! With the `hands` feature, compiles the solver that places the controllers, `hands/pf_hands.cpp`,
//! the learner of the cameras' places, `hands/pf_hands_learn.cpp`, and the pieces of Monado and
//! Eigen under `vendor/`. Without it, nothing.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Every field of every struct in `pf_hands.h` and `pf_hands_learn.h`: struct and field.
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
    ("pf_counts", "poses"),
    ("pf_counts", "matched"),
    ("pf_counts", "searches"),
    ("pf_counts", "found"),
    ("pf_counts", "out_of_budget"),
    ("pf_counts", "no_candidate"),
    ("pf_counts", "bad_fit"),
    ("pf_counts", "low_coverage"),
    ("pf_counts", "rival"),
    ("pf_counts", "unconfirmed"),
    ("pf_counts", "filter_refused"),
    ("pf_counts", "slip"),
    ("pf_hands_learned", "cameras"),
    ("pf_hands_learned", "version"),
    ("pf_hands_learned", "learned"),
    ("pf_hands_learned", "stale"),
    ("pf_hands_learned", "done"),
    ("pf_hands_learned", "refused"),
    ("pf_hands_learned", "fits"),
    ("pf_hands_learned", "starts"),
    ("pf_hands_learned", "poses"),
    ("pf_hands_learned", "cells"),
    ("pf_hands_learned", "lights"),
    ("pf_hands_learned", "faced"),
    ("pf_hands_learned", "explained"),
    ("pf_hands_learned", "left_px"),
    ("pf_hands_learned", "halves_px"),
    ("pf_hands_learned", "unseen_px"),
    ("pf_hands_learned", "turned_deg"),
    ("pf_hands_learned", "moved_mm"),
    ("pf_hands_learned", "size"),
];
const STRUCTS: &[&str] = &[
    "pf_pose",
    "pf_camera",
    "pf_led",
    "pf_controller",
    "pf_light",
    "pf_hand",
    "pf_counts",
    "pf_hands_learned",
];

/// Where the pieces of Monado keep their sources and headers.
#[cfg(feature = "hands")]
const MONADO: &str = "vendor/monado/src/xrt";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_HANDS").is_none() {
        return;
    }
    for path in ["hands", "vendor"] {
        println!("cargo:rerun-if-changed={path}");
    }
    for var in ["CC", "HOST_CC"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    layout(Path::new("hands"));
    #[cfg(feature = "hands")]
    solver();
}

/// Compiles the solver with the learner. The `cc` crate is there with the feature alone.
#[cfg(feature = "hands")]
fn solver() {
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        // The searches are too slow for a stream without it, in a debug build too.
        .opt_level(2)
        // An assert would end the app through the C calls.
        .define("NDEBUG", None)
        .define("EIGEN_MPL2_ONLY", None)
        .file("hands/pf_hands.cpp")
        .file("hands/pf_hands_learn.cpp")
        .include("hands");
    // System includes: the copied headers stay as upstream wrote them, warnings and all.
    build.flag("-isystem").flag("vendor/eigen");
    for dir in ["include", "auxiliary", "tracking", "tracking/constellation"] {
        build.flag("-isystem").flag(format!("{MONADO}/{dir}"));
    }
    for source in [
        "auxiliary/math/m_base",
        "auxiliary/tracking/t_camera_models",
        "tracking/constellation/joint_pose_solver",
        "tracking/constellation/oriented_bootstrap",
        "tracking/constellation/stereo_bootstrap",
        "tracking/constellation/t_constellation_tracker_joint",
        "tracking/constellation/t_imu_optical_filter",
    ] {
        build.file(format!("{MONADO}/{source}.cpp"));
    }
    build.compile("pf_hands");
}

/// Compiles and runs a small C program against the headers, which writes every struct's size and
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
        "#include <stddef.h>\n#include <stdio.h>\n#include \"pf_hands_learn.h\"\n\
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
            "compile the layout check of the pf_hands headers with {compiler}"
        ));
    }
    let Some(printed) = Command::new(&exe)
        .output()
        .ok()
        .filter(|o| o.status.success())
    else {
        fail("run the layout check of the pf_hands headers");
    };
    std::fs::write(out.join("pf_hands_layout.rs"), printed.stdout).expect("write the layout");
}

fn fail(line: &str) -> ! {
    eprintln!("{line}");
    std::process::exit(1)
}
