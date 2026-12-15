//! `cargo run -p gen-headers`: regenerate `include/punktfunk_core.h` and
//! `include/punktfunk_console.h` from each crate's `cbindgen.toml`. A parse failure
//! exits non-zero and leaves the checked-in header as it was.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// (crate dir, header) pairs, relative to the workspace root.
const HEADERS: [(&str, &str); 2] = [
    ("crates/client/punktfunk-ffi", "include/punktfunk_core.h"),
    ("clients/apple/native", "include/punktfunk_console.h"),
];

/// The workspace root. `cargo run` names this checkout at run time. A target dir shared between
/// checkouts can hand one checkout's build to another, so the compiled-in path is only the fallback.
fn root() -> PathBuf {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR");
    let manifest = manifest
        .as_deref()
        .map_or(Path::new(env!("CARGO_MANIFEST_DIR")), Path::new);
    manifest.join("../..")
}

fn main() -> ExitCode {
    let root = root();
    let mut failed = false;
    for (crate_dir, header) in HEADERS {
        match cbindgen::generate(root.join(crate_dir)) {
            Ok(bindings) => {
                let changed = bindings.write_to_file(root.join(header));
                println!(
                    "{header}: {}",
                    if changed { "written" } else { "unchanged" }
                );
            }
            Err(e) => {
                eprintln!("{header}: cbindgen {crate_dir}: {e}");
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::{root, HEADERS};

    /// FNV-1a over the header's code: comments, blank lines and the version define drop out.
    fn code_hash(header: &str) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for line in header.lines() {
            // Block comments are single-line here; one that spans lines would enter the hash.
            let line = line.split("//").next().unwrap_or("");
            let line = line.split("/*").next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with("#define PUNKTFUNK_ABI_VERSION ") {
                continue;
            }
            for b in line.bytes().chain([b'\n']) {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        hash
    }

    /// The C header as `main` writes it, so a test on it fails before the stale-header gate does.
    fn core_header() -> String {
        let bindings = cbindgen::generate(root().join(HEADERS[0].0)).expect("generate the header");
        let mut header = Vec::new();
        bindings.write(&mut header);
        String::from_utf8(header).expect("header is utf-8")
    }

    /// The header's `#define`s without the `PUNKTFUNK_` prefix. A name leaves this list when it
    /// gains the prefix; no name joins it.
    const UNPREFIXED: [&str; 21] = [
        "ARRIVAL_FLAG_PAD_AUDIO_HAPTICS",
        "ARRIVAL_FLAG_PAD_AUDIO_SPEAKER",
        "ClockResync_ROUNDS",
        "ColorInfo_CP_BT2020",
        "ColorInfo_CP_BT709",
        "ColorInfo_MC_BT2020_NCL",
        "ColorInfo_MC_BT709",
        "ColorInfo_TRC_BT709",
        "ColorInfo_TRC_HLG",
        "ColorInfo_TRC_PQ",
        "LAUNCH_ID_MAX",
        "LAUNCH_PARAMS_MAX",
        "MOTION_ACCEL_LSB_PER_G",
        "MOTION_GYRO_LSB_PER_DEG_S",
        "MOTION_NEUTRAL_ACCEL",
        "PRECISE_PX_PER_DETENT",
        "PRESET_ID_MAX",
        "PRESET_NAME_MAX",
        "REFUSED_PARAMS_MAX",
        "ResyncGuard_MAX_REJECTED_STREAK",
        "SCROLL_FLAG_PRECISE",
    ];

    /// A C embedder's namespace gets no new bare name: every `#define` carries the prefix, but
    /// for [`UNPREFIXED`], and that list holds only names still bare.
    #[test]
    fn every_define_carries_the_prefix() {
        let header = core_header();
        let bare: Vec<&str> = header
            .lines()
            .filter_map(|l| {
                l.trim_start()
                    .strip_prefix("#define ")?
                    .split_whitespace()
                    .next()
            })
            .filter(|name| !name.starts_with("PUNKTFUNK_"))
            .collect();
        for name in &bare {
            assert!(
                UNPREFIXED.contains(name),
                "{name} has no PUNKTFUNK_ prefix: give it a rename row in cbindgen.toml"
            );
        }
        for name in UNPREFIXED {
            assert!(
                bare.contains(&name),
                "{name} is no longer bare: drop it from UNPREFIXED"
            );
        }
    }

    /// The C header and `ABI_VERSION` move together.
    #[test]
    fn abi_header_hash() {
        let got = code_hash(&core_header());
        assert_eq!(
            got,
            punktfunk_core::ABI_HEADER_HASH,
            "the C header changed (hash {got:#018x}). In punktfunk-core/src/lib.rs bump \
             ABI_VERSION and set ABI_HEADER_HASH to this value, then update abi_version_is_pinned \
             in punktfunk-ffi: one change"
        );
    }
}
