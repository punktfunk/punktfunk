//! The pose plane's memory: a sealed memfd the host creates and maps writable, and the driver
//! maps read-only from the descriptor the welcome carries. The memfd is sealed against
//! shrinking, so neither mapping can fault past its end, and against any write but through the
//! host's own mapping, so a driver can't change what the next driver reads.

use crate::pose::{Plane, PoseSample, PLANE_BYTES, PLANE_WORDS};
use rustix::fs::{MemfdFlags, SealFlags};
use rustix::mm::{MapFlags, ProtFlags};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::AtomicU64;

/// A shared mapping of the plane's first [`PLANE_BYTES`], unmapped on drop.
struct Mapping {
    ptr: std::ptr::NonNull<std::ffi::c_void>,
}

// SAFETY: the mapping is plain shared memory that every thread reaches only through the
// `AtomicU64` words `words` hands out; no thread-bound state hangs off the pointer.
unsafe impl Send for Mapping {}
// SAFETY: as above; a shared reference only loads and stores atomics.
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(fd: BorrowedFd<'_>, prot: ProtFlags) -> io::Result<Mapping> {
        // SAFETY: a null address lets the kernel place a fresh shared mapping of the memfd's
        // first `PLANE_BYTES`, which aliases no Rust object. The memfd is at least that long
        // and sealed against shrinking (both checked by every caller first).
        let ptr = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                PLANE_BYTES,
                prot,
                MapFlags::SHARED,
                fd,
                0,
            )?
        };
        let ptr = std::ptr::NonNull::new(ptr).ok_or_else(|| io::Error::other("mmap gave null"))?;
        Ok(Mapping { ptr })
    }

    fn words(&self) -> &[AtomicU64; PLANE_WORDS] {
        // SAFETY: the mapping is page-aligned and `PLANE_BYTES` long, which holds
        // `PLANE_WORDS` u64s, and lives until `drop`, which the borrow of `self` outlasts.
        // `AtomicU64` has u64's layout. The other process touches these words only through
        // 64-bit atomics too. On the driver's read-only mapping the plane only loads, and
        // relaxed loads of at most 64 bits are sound on read-only memory on 64-bit targets.
        unsafe { &*self.ptr.as_ptr().cast::<[AtomicU64; PLANE_WORDS]>() }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: `ptr` is the `PLANE_BYTES` mapping `new` made, owned here and unmapped once;
        // no borrow of `words` outlives `self`.
        unsafe {
            let _ = rustix::mm::munmap(self.ptr.as_ptr(), PLANE_BYTES);
        }
    }
}

/// What the pose plane's memfd is sealed against.
const PLANE_SEALS: SealFlags = SealFlags::SHRINK
    .union(SealFlags::GROW)
    .union(SealFlags::FUTURE_WRITE);

/// The host's end: it creates the plane, shares its descriptor and writes every sample.
pub struct PoseWriter {
    fd: OwnedFd,
    map: Mapping,
}

impl PoseWriter {
    pub fn create() -> io::Result<PoseWriter> {
        let fd = rustix::fs::memfd_create(
            "punktfunk-vr-poses",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        rustix::fs::ftruncate(&fd, PLANE_BYTES as u64)?;
        let map = Mapping::new(fd.as_fd(), ProtFlags::READ | ProtFlags::WRITE)?;
        Plane::new(map.words()).init();
        // FUTURE_WRITE keeps this mapping writable and refuses every later write or writable map.
        rustix::fs::fcntl_add_seals(&fd, PLANE_SEALS | SealFlags::SEAL)?;
        Ok(PoseWriter { fd, map })
    }

    /// What the welcome carries.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Publish `sample`. `&mut` keeps the plane at one writer.
    pub fn write(&mut self, sample: &PoseSample) {
        Plane::new(self.map.words()).write(sample);
    }
}

/// The driver's end: a read-only view of the host's plane.
pub struct PoseReader {
    map: Mapping,
}

impl PoseReader {
    /// Map the plane the welcome carried. Refuses a memfd that is short, could shrink, could be
    /// written by anyone but the host's mapping, or holds another layout.
    pub fn map(fd: BorrowedFd<'_>) -> io::Result<PoseReader> {
        // Seals first: once SHRINK is on, the size read after it can't fall.
        let seals = rustix::fs::fcntl_get_seals(fd)?;
        let size = rustix::fs::fstat(fd)?.st_size;
        if !seals.contains(PLANE_SEALS) || size < PLANE_BYTES as i64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pose plane is short or unsealed",
            ));
        }
        let map = Mapping::new(fd, ProtFlags::READ)?;
        if !Plane::new(map.words()).is_ours() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pose plane holds another layout",
            ));
        }
        Ok(PoseReader { map })
    }

    /// The newest whole sample, or `None` while the host never finishes a write.
    pub fn read(&self) -> Option<PoseSample> {
        Plane::new(self.map.words()).read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pose::tests::{sample_for, StopOnDrop};

    /// Two mappings of one memfd, a writer thread on one and reads on the other: each read is
    /// one whole sample, as the driver's would be.
    #[test]
    fn a_read_across_mappings_never_tears() {
        let mut writer = PoseWriter::create().unwrap();
        let reader = PoseReader::map(writer.fd()).unwrap();
        assert_eq!(reader.read(), Some(PoseSample::default()));
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut whole = 0u64;
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut n = 1;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    writer.write(&sample_for(n));
                    n += 1;
                }
            });
            let _stop = StopOnDrop(&done);
            for _ in 0..200_000 {
                if let Some(got) = reader.read()
                    && got.sample_ns != 0
                {
                    assert_eq!(got, sample_for(got.sample_ns));
                    whole += 1;
                }
            }
        });
        assert!(whole > 0);
    }

    #[test]
    fn an_unsealed_or_foreign_memfd_is_refused() {
        let fd = rustix::fs::memfd_create("x", MemfdFlags::CLOEXEC).unwrap();
        rustix::fs::ftruncate(&fd, PLANE_BYTES as u64).unwrap();
        assert!(PoseReader::map(fd.as_fd()).is_err(), "unsealed");
        let fd =
            rustix::fs::memfd_create("x", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).unwrap();
        rustix::fs::ftruncate(&fd, PLANE_BYTES as u64).unwrap();
        rustix::fs::fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW).unwrap();
        assert!(PoseReader::map(fd.as_fd()).is_err(), "writable");
        rustix::fs::fcntl_add_seals(&fd, SealFlags::FUTURE_WRITE).unwrap();
        assert!(PoseReader::map(fd.as_fd()).is_err(), "no header");
    }

    /// The descriptor the driver gets takes no write and no writable mapping; the host's own
    /// mapping still writes.
    #[test]
    fn only_the_host_mapping_writes_the_plane() {
        let mut writer = PoseWriter::create().unwrap();
        assert!(rustix::io::pwrite(writer.fd(), &[0xAA; 8], 0).is_err());
        // SAFETY: a fresh shared mapping at a kernel-chosen address, unmapped below if made.
        let mapped = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                PLANE_BYTES,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                writer.fd(),
                0,
            )
        };
        if let Ok(ptr) = mapped {
            // SAFETY: `ptr` is the mapping just made, of `PLANE_BYTES`, used by nothing else.
            unsafe { rustix::mm::munmap(ptr, PLANE_BYTES).unwrap() };
            panic!("the plane took a writable mapping");
        }
        writer.write(&sample_for(9));
        let reader = PoseReader::map(writer.fd()).unwrap();
        assert_eq!(reader.read(), Some(sample_for(9)));
    }
}
