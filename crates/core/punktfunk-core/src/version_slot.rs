//! The version a binary reports, kept in a fixed slot of the finished file so packaging can
//! replace it without a rebuild.
//!
//! A per-run version never reaches the compiler, so an unchanged tree stays a cargo no-op. The
//! binary declares the slot with its build's version and reads it back through [`read`]:
//!
//! ```ignore
//! #[used]
//! static SLOT: Slot = slot(env!("CARGO_PKG_VERSION"));
//! ```
//!
//! `packaging/windows/stamp-version.ps1` finds the slot by [`MARKER`] and overwrites the payload.
//! Stamp before signing: it rewrites bytes inside the image.

// Crate-wide deny(unsafe_code) carve-out (lib.rs): one volatile read of a plain byte array.
#![allow(unsafe_code)]

/// The stamper finds the slot by this marker. The payload after it is NUL-padded UTF-8.
pub const MARKER: [u8; 16] = *b"pf-version-slot\0";
pub const CAP: usize = 64;
pub const LEN: usize = MARKER.len() + CAP;

pub type Slot = [u8; LEN];

/// The slot as the build fills it. Fails the build when `version` does not fit [`CAP`].
pub const fn slot(version: &str) -> Slot {
    let v = version.as_bytes();
    assert!(v.len() < CAP, "the version does not fit the version slot");
    let mut out = [0u8; LEN];
    let mut i = 0;
    while i < MARKER.len() {
        out[i] = MARKER[i];
        i += 1;
    }
    let mut j = 0;
    while j < v.len() {
        out[MARKER.len() + j] = v[j];
        j += 1;
    }
    out
}

/// The version in `slot` as it is now, which packaging may have replaced.
pub fn read(slot: &'static Slot) -> String {
    // SAFETY: `slot` is a live static of plain bytes, so the pointer is valid and aligned.
    // Volatile keeps the optimizer from folding in the payload packaging may have replaced.
    let raw = unsafe { std::ptr::read_volatile(slot) };
    let payload = &raw[MARKER.len()..];
    let end = payload.iter().position(|&b| b == 0).unwrap_or(CAP);
    String::from_utf8_lossy(&payload[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    static SLOT: Slot = slot("1.2.3~ci4");

    #[test]
    fn the_slot_reads_back_what_the_build_put_in() {
        assert_eq!(read(&SLOT), "1.2.3~ci4");
    }

    #[test]
    fn the_marker_starts_the_slot_and_the_payload_follows_it() {
        assert_eq!(SLOT[..MARKER.len()], MARKER);
        assert_eq!(&SLOT[MARKER.len()..MARKER.len() + 9], b"1.2.3~ci4");
        assert!(SLOT[MARKER.len() + 9..].iter().all(|&b| b == 0));
    }
}
