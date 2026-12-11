//! Names the three platform gates the modules repeat. `portable` lists the same families as the
//! per-target dependency tables in Cargo.toml that declare punktfunk-core.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    cfg_aliases::cfg_aliases! {
        // The data modules every client links: trust, settings, library, deep links.
        portable: {
            any(
                target_os = "linux",
                windows,
                target_os = "android",
                target_vendor = "apple",
                target_family = "wasm",
                all(target_os = "freebsd", target_vendor = "sie"), target_os = "horizon"
            )
        },
        // The management API over pinned HTTPS and the speed test. Not on wasm: no QUIC there.
        fetch: { all(feature = "fetch", portable, not(target_family = "wasm")) },
        // The desktop half: session pump, decode ladder, audio, gamepads.
        desktop: { all(feature = "desktop", any(target_os = "linux", windows)) },
    }
}
