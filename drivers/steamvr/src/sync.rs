//! SteamVR's per-texture timeline semaphore: the GPU signal that ends a write into a texture.
//!
//! None of this is in `openvr_driver.h`; ALVR documents it (PR #3425). Each shared resource has a 0x48-byte
//! state in POSIX shared memory, `/u<uid>-Shm_<crc>`, where `<crc>` is the zlib CRC-32 of
//! `VR_CompositorResourceState_<handle hex>_0_<vrserver pid>`. An image's state holds its
//! semaphore's handle at +0x40, zero until SteamVR associates one. A semaphore's state holds, at
//! +0, the timeline value the last submitted write signals. The driver only reads these files.

use rustix::fs::{Mode, OFlags};
use rustix::mm::{MapFlags, ProtFlags};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The size of a resource state.
pub const STATE_LEN: usize = 0x48;
/// Where an image's state holds its semaphore's handle.
const SEMAPHORE_AT: usize = 0x40;

/// The zlib CRC-32 SteamVR names its shared memory with.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// The file behind the state of resource `handle`, `shm_open`'s name under `/dev/shm`.
pub fn state_path(handle: u64, pid: u32, uid: u32) -> PathBuf {
    let name = format!("VR_CompositorResourceState_{handle:x}_0_{pid}");
    PathBuf::from(format!("/dev/shm/u{uid}-Shm_{:x}", crc32(name.as_bytes())))
}

/// A resource state, mapped read-only. Its words are read with atomic loads: SteamVR stores them
/// whole, and a byte copy could see half of a new value.
pub struct State {
    map: *const AtomicU64,
}

// SAFETY: the mapping is read-only, read only through atomics, and lives as long as the value.
unsafe impl Send for State {}
// SAFETY: as above; shared reads of atomics need no exclusion.
unsafe impl Sync for State {}

impl State {
    /// The state of `handle` in this process (vrserver), or `None` until SteamVR has made it.
    pub fn open(handle: u64) -> Option<State> {
        State::at(&state_path(
            handle,
            rustix::process::getpid().as_raw_nonzero().get() as u32,
            rustix::process::getuid().as_raw(),
        ))
    }

    fn at(path: &Path) -> Option<State> {
        let fd = rustix::fs::open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).ok()?;
        if rustix::fs::fstat(&fd).ok()?.st_size < STATE_LEN as i64 {
            return None;
        }
        // SAFETY: a fresh read-only shared mapping of a file at least STATE_LEN long; nothing
        // else in this process holds or unmaps it.
        let map = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                STATE_LEN,
                ProtFlags::READ,
                MapFlags::SHARED,
                &fd,
                0,
            )
        }
        .ok()?;
        Some(State { map: map.cast() })
    }

    fn word(&self, at: usize) -> u64 {
        // SAFETY: `at` is one of this module's 8-aligned offsets below STATE_LEN; the mapping is
        // page-aligned and lives as long as `self`.
        unsafe { &*self.map.add(at / 8) }.load(Ordering::Acquire)
    }

    /// An image's semaphore handle, 0 when there is none yet.
    pub fn semaphore(&self) -> u64 {
        self.word(SEMAPHORE_AT)
    }

    /// A semaphore's value that the last submitted write signals.
    pub fn value(&self) -> u64 {
        self.word(0)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `open`, unmapped once.
        let _ = unsafe { rustix::mm::munmap(self.map.cast_mut().cast(), STATE_LEN) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An image's state and its semaphore's state, byte for byte as vrserver writes them: the
    /// image's state names semaphore 0x3d0007ed67, and the semaphore's state holds value 0x15d.
    const IMAGE: &str = "d007f80761000000feffffff0100000001000000010000000000000000000000\
                         000000000000000000000000170000000000f40101000000010100005d010000\
                         67ed07003d000000";
    const SEMAPHORE: &str = "5d01000000000000000000000000000000000000000000000000000000000000\
                             0000000000000000000000000000000008000000000000000000000000000000\
                             0000000000000000";

    fn state_of(hex: &str) -> State {
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(bytes.len(), STATE_LEN);
        let path =
            std::env::temp_dir().join(format!("pf-vr-state-{}-{}", std::process::id(), &hex[..8]));
        std::fs::write(&path, bytes).unwrap();
        let state = State::at(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        state
    }

    #[test]
    fn a_captured_state_names_its_semaphore_and_value() {
        assert_eq!(
            state_path(0x3c_0007_ed67, 519_453, 1000),
            Path::new("/dev/shm/u1000-Shm_3beb7665")
        );
        assert_eq!(
            state_path(0x3d_0007_ed67, 519_453, 1000),
            Path::new("/dev/shm/u1000-Shm_dac57c01")
        );
        assert_eq!(state_of(IMAGE).semaphore(), 0x3d_0007_ed67);
        assert_eq!(state_of(SEMAPHORE).value(), 0x15d);
    }

    #[test]
    fn the_crc_is_zlibs() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
