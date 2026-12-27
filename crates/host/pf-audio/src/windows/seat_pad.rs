//! A seat host's pad audio: the slot's ring that `pf_seat_audio.dll` fills from audiodg.
//!
//! A seat session lists no local audio endpoint, so the seat listener's enumerator gives it one
//! per pad slot (`pf_driver_proto::seat_audio`). Creating a [`SeatPadSource`] makes the slot's
//! endpoint appear in this session; dropping it takes the endpoint away.

use crate::AudioCapturer;
use anyhow::{bail, Context, Result};
use pf_driver_proto::seat_audio::{self as proto, RingHeader, FRAME_BYTES, RATE};
use pf_paths_win::SecurityAttributes;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSQuerySessionInformationW, WTSWinStationName, WTS_CURRENT_SERVER_HANDLE,
    WTS_CURRENT_SESSION,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// The ring: SYSTEM, and audiodg (LocalService) writing.
const RING_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GRGW;;;LS)";
/// The wake event: SYSTEM, and audiodg (LocalService) signalling it (`EVENT_MODIFY_STATE`).
const WAKE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;0x2;;;LS)";
/// The longest wait on the wake event. A write nobody signals waits at most this long, well
/// inside the ring's 170 ms.
const WAKE_CAP: Duration = Duration::from_millis(100);
/// The presence section: SYSTEM writes it, anyone signed in reads it, which is all a presence
/// check does.
const PRESENCE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GR;;;AU)";
/// Frames per chunk handed to the pad framer: 20 ms.
const CHUNK_FRAMES: u64 = 960;
/// An unbounded read reports idle after this long without frames.
const IDLE: Duration = Duration::from_secs(5);

/// Whether this session came in through the seat listener, whose enumerator serves pad
/// endpoints. A seat on plain `RDP-Tcp` has Remote Audio only.
pub fn available() -> bool {
    let mut name = PWSTR::null();
    let mut bytes = 0;
    // SAFETY: queries this session's WinStation name into a buffer WTS allocates.
    let queried = unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            WTS_CURRENT_SESSION,
            WTSWinStationName,
            &mut name,
            &mut bytes,
        )
    };
    if queried.is_err() || name.is_null() {
        return false;
    }
    // SAFETY: WTS returned a nul-terminated string, freed right after.
    let station = unsafe { name.to_string() }.unwrap_or_default();
    // SAFETY: the buffer came from WTSQuerySessionInformationW.
    unsafe { WTSFreeMemory(name.0.cast()) };
    station
        .to_ascii_lowercase()
        .starts_with(&proto::LISTENER.to_ascii_lowercase())
}

/// This seat's claim on one pad slot: its presence, the ring section and its wake event.
pub struct SeatPadSource {
    presence: Option<Arc<Presence>>,
    mapping: HANDLE,
    view: NonNull<u8>,
    /// Without it the reader polls.
    wake: Option<HANDLE>,
}

/// One slot's presence section, mapped for writing. It holds [`proto::PRESENT_MAGIC`] while one
/// lives, and the last one of the slot zeroes it.
struct Presence {
    slot: u8,
    mapping: HANDLE,
    magic: NonNull<u32>,
}

// SAFETY: the handle is process-wide; the view is shared memory written through an atomic only.
unsafe impl Send for Presence {}
// SAFETY: as above.
unsafe impl Sync for Presence {}

/// Each slot's presence while a source of this process holds it. A streamer restarted on its
/// slot opens before the last one has wound down, and shares that one's presence.
static PRESENT: Mutex<[Weak<Presence>; proto::SLOTS as usize]> =
    Mutex::new([const { Weak::new() }; proto::SLOTS as usize]);

fn held() -> MutexGuard<'static, [Weak<Presence>; proto::SLOTS as usize]> {
    PRESENT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps `handle` only when SYSTEM or Administrators own the object behind it.
fn adopt(handle: HANDLE, name: &str) -> Result<HANDLE> {
    if pf_paths_win::object_is_admin_owned(handle) {
        return Ok(handle);
    }
    // SAFETY: the caller hands over `handle` and does not use it after a refusal.
    let _ = unsafe { CloseHandle(handle) };
    bail!("adopt {name}: SYSTEM or Administrators do not own it")
}

/// The slot's presence, shared with a live source of this process, else published here. An
/// existing section is kept only from SYSTEM or Administrators; a reader that holds an old one
/// open keeps it zeroed, not present.
fn claim(session: u32, slot: u8) -> Result<Arc<Presence>> {
    let mut held = held();
    if let Some(presence) = held[usize::from(slot)].upgrade() {
        return Ok(presence);
    }
    let sa = SecurityAttributes::new(PRESENCE_SDDL)
        .context("build a pad presence security descriptor")?;
    let name = proto::presence_name(session, slot);
    let size = u32::try_from(proto::PRESENCE_BYTES).context("size the pad presence")?;
    // SAFETY: a pagefile-backed section, named and scoped by `sa`.
    let mapping = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            Some(sa.as_ptr()),
            PAGE_READWRITE,
            0,
            size,
            &HSTRING::from(name.as_str()),
        )
    }
    .with_context(|| format!("create {name}"))?;
    let mapping = adopt(mapping, &name)?;
    // SAFETY: maps the section's first PRESENCE_BYTES, which it holds whoever created it.
    let view = unsafe {
        MapViewOfFile(
            mapping,
            FILE_MAP_READ | FILE_MAP_WRITE,
            0,
            0,
            proto::PRESENCE_BYTES,
        )
    };
    let Some(magic) = NonNull::new(view.Value.cast::<u32>()) else {
        // SAFETY: the handle was created above and is not used again.
        let _ = unsafe { CloseHandle(mapping) };
        bail!("map {name}");
    };
    let presence = Arc::new(Presence {
        slot,
        mapping,
        magic,
    });
    presence.store(proto::PRESENT_MAGIC);
    held[usize::from(slot)] = Arc::downgrade(&presence);
    Ok(presence)
}

impl Presence {
    fn store(&self, magic: u32) {
        // SAFETY: the view is page-aligned and mapped for writing until `drop` unmaps it.
        unsafe { AtomicU32::from_ptr(self.magic.as_ptr()) }.store(magic, Ordering::Release);
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        // A newer claim on the slot has written the magic again; it stays.
        let held = held();
        if held[usize::from(self.slot)].upgrade().is_none() {
            self.store(0);
        }
        drop(held);
        // SAFETY: the view and the mapping were created in `claim` and are released once.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.magic.as_ptr().cast(),
            });
            let _ = CloseHandle(self.mapping);
        }
    }
}

// SAFETY: the handles are process-wide; the view is shared memory read through atomics and
// raw pointers only.
unsafe impl Send for SeatPadSource {}
// SAFETY: as above.
unsafe impl Sync for SeatPadSource {}

impl SeatPadSource {
    /// Claim `slot` for this session. The ring and its wake event exist before the endpoint is
    /// announced ([`claim`]).
    pub fn create(slot: u8) -> Result<Arc<Self>> {
        if slot >= proto::SLOTS {
            bail!("pad slot {slot} is past the seat audio table");
        }
        let session = pf_win_display::own_session_id().context("read this host's session")?;
        Self::open(session, slot)
    }

    fn open(session: u32, slot: u8) -> Result<Arc<Self>> {
        let ring_sa =
            SecurityAttributes::new(RING_SDDL).context("build a pad ring security descriptor")?;
        let name = HSTRING::from(proto::ring_name(session, slot));
        let size = u32::try_from(proto::SECTION_BYTES).context("size the pad ring")?;
        // audiodg holds a restarted host's ring open; it is kept when SYSTEM or Administrators
        // own it.
        // SAFETY: a pagefile-backed section, named and scoped by `ring_sa`.
        let mapping = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                Some(ring_sa.as_ptr()),
                PAGE_READWRITE,
                0,
                size,
                &name,
            )
        }
        .with_context(|| format!("create {}", proto::ring_name(session, slot)))?;
        let mapping = adopt(mapping, &proto::ring_name(session, slot))?;
        // SAFETY: maps the whole section just created.
        let view = unsafe {
            MapViewOfFile(
                mapping,
                FILE_MAP_READ | FILE_MAP_WRITE,
                0,
                0,
                proto::SECTION_BYTES,
            )
        };
        let Some(view) = NonNull::new(view.Value.cast::<u8>()) else {
            // SAFETY: the handle was created above and is not used again.
            let _ = unsafe { CloseHandle(mapping) };
            bail!("map {}", proto::ring_name(session, slot));
        };
        let wake = wake_event(session, slot)
            .inspect_err(|e| {
                tracing::warn!(slot, error = %format!("{e:#}"), "seat pad wake event did not open — the reader polls");
            })
            .ok();
        let mut source = Self {
            presence: None,
            mapping,
            view,
            wake,
        };
        source.publish(RingHeader::new(session, slot));
        source.presence = Some(claim(session, slot)?);
        Ok(Arc::new(source))
    }

    /// A reader starting at the newest frame.
    pub fn capturer(self: &Arc<Self>) -> SeatPadCapturer {
        SeatPadCapturer {
            read: self.write_pos(),
            source: self.clone(),
        }
    }

    /// Header fields first, the magic last with Release.
    fn publish(&mut self, header: RingHeader) {
        let field = |offset: usize| {
            // SAFETY: header fields are aligned u32s inside the mapped view.
            unsafe { AtomicU32::from_ptr(self.view.as_ptr().add(offset).cast()) }
        };
        field(4).store(header.version, Ordering::Relaxed);
        field(8).store(header.session, Ordering::Relaxed);
        field(12).store(header.slot, Ordering::Relaxed);
        field(16).store(header.ring_frames, Ordering::Relaxed);
        field(0).store(header.magic, Ordering::Release);
    }

    fn write_pos(&self) -> u64 {
        // SAFETY: `write_pos` is an aligned u64 inside the mapped view, shared as an atomic.
        unsafe { AtomicU64::from_ptr(self.view.as_ptr().add(proto::WRITE_POS_OFFSET).cast()) }
            .load(Ordering::Acquire)
    }

    /// Waits for an endpoint's next write: on the wake event while the ring's endpoints signal
    /// it, until `deadline` or [`WAKE_CAP`]. An endpoint that does not signal is polled each ms.
    fn wait(&self, deadline: Instant) {
        // SAFETY: `wakes` is an aligned u32 inside the mapped view, shared as an atomic.
        let wakes =
            unsafe { AtomicU32::from_ptr(self.view.as_ptr().add(proto::WAKES_OFFSET).cast()) }
                .load(Ordering::Acquire);
        let Some(wake) = self.wake.filter(|_| wakes == proto::WAKES) else {
            std::thread::sleep(Duration::from_millis(1));
            return;
        };
        let left = deadline
            .saturating_duration_since(Instant::now())
            .min(WAKE_CAP);
        let ms = u32::try_from(left.as_micros().div_ceil(1000)).unwrap_or(0);
        // SAFETY: the event was created in `open` and is closed in `drop`.
        let _ = unsafe { WaitForSingleObject(wake, ms) };
    }

    /// Frame `pos` as four floats, FL FR BL BR.
    fn frame(&self, pos: u64, out: &mut Vec<f32>) {
        let at = proto::RING_OFFSET + proto::ring_index(pos) * FRAME_BYTES;
        let mut bytes = [0_u8; FRAME_BYTES];
        // SAFETY: one frame inside the ring. The endpoint may be writing elsewhere; a lapped
        // read is caught by `readable` before the next chunk.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.view.as_ptr().add(at),
                bytes.as_mut_ptr(),
                FRAME_BYTES,
            );
        }
        out.extend(
            bytes
                .chunks_exact(2)
                .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0),
        );
    }
}

impl Drop for SeatPadSource {
    fn drop(&mut self) {
        // The endpoint leaves before its ring.
        drop(self.presence.take());
        // SAFETY: the view and the mapping were created in `create` and are released once.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr().cast(),
            });
            let _ = CloseHandle(self.mapping);
            if let Some(wake) = self.wake {
                let _ = CloseHandle(wake);
            }
        }
    }
}

/// The slot's auto-reset wake event: created, or opened while an endpoint holds it. It is kept
/// only from SYSTEM or Administrators.
fn wake_event(session: u32, slot: u8) -> Result<HANDLE> {
    let sa = SecurityAttributes::new(WAKE_SDDL).context("build a pad wake security descriptor")?;
    let name = proto::wake_name(session, slot);
    // SAFETY: an unsignalled auto-reset event, named and scoped by `sa`.
    let event = unsafe {
        CreateEventW(
            Some(sa.as_ptr()),
            false,
            false,
            &HSTRING::from(name.as_str()),
        )
    }
    .with_context(|| format!("create {name}"))?;
    adopt(event, &name)
}

/// Reads the slot's ring as interleaved 4-channel float.
pub struct SeatPadCapturer {
    source: Arc<SeatPadSource>,
    read: u64,
}

impl AudioCapturer for SeatPadCapturer {
    fn next_chunk(&mut self) -> Result<Vec<f32>> {
        self.next_chunk_within(IDLE)
    }

    fn next_chunk_within(&mut self, budget: Duration) -> Result<Vec<f32>> {
        let deadline = Instant::now() + budget;
        loop {
            let (from, count) = proto::readable(self.source.write_pos(), self.read);
            if count > 0 {
                let take = count.min(CHUNK_FRAMES);
                let mut chunk = Vec::with_capacity(take as usize * proto::CHANNELS);
                for pos in from..from + take {
                    self.source.frame(pos, &mut chunk);
                }
                self.read = from + take;
                return Ok(chunk);
            }
            self.read = from;
            if Instant::now() >= deadline {
                return Ok(Vec::new());
            }
            self.source.wait(deadline);
        }
    }

    fn channels(&self) -> u32 {
        proto::CHANNELS as u32
    }

    fn sample_rate(&self) -> u32 {
        RATE
    }

    fn drain(&mut self) {
        self.read = self.source.write_pos();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slot is present while a source of this process holds it, and a restarted streamer shares
    /// that. A reader holding the section open, as another session's user may, keeps it absent
    /// once the last source goes, and the next claim takes the section back: SYSTEM's alone, as
    /// the section's DACL gives nobody else write access.
    #[test]
    fn a_slot_is_present_only_while_a_source_holds_it() {
        use windows::Win32::System::Memory::OpenFileMappingW;
        // A session no seat has, on the last slot.
        let (session, slot) = (u32::MAX, proto::SLOTS - 1);
        let Ok(first) = claim(session, slot) else {
            eprintln!("skipped: a Global section needs SeCreateGlobalPrivilege");
            return;
        };
        let again = claim(session, slot).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        let name = HSTRING::from(proto::presence_name(session, slot));
        // SAFETY: opens the section claimed above for reading; closed below.
        let reader = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &name) }.unwrap();
        // SAFETY: maps the section's first PRESENCE_BYTES read-only; unmapped below.
        let view = unsafe { MapViewOfFile(reader, FILE_MAP_READ, 0, 0, proto::PRESENCE_BYTES) };
        assert!(!view.Value.is_null());
        // SAFETY: the view is page-aligned and stays mapped until the end of the test.
        let magic = || unsafe { AtomicU32::from_ptr(view.Value.cast()) }.load(Ordering::Acquire);
        assert_eq!(magic(), proto::PRESENT_MAGIC);
        drop((first, again));
        assert_eq!(magic(), 0, "a reader's handle keeps nothing present");
        let user = std::process::Command::new("whoami").arg("/user").output();
        if String::from_utf8_lossy(&user.unwrap().stdout).contains("S-1-5-18") {
            let back = claim(session, slot).unwrap();
            assert_eq!(magic(), proto::PRESENT_MAGIC);
            drop(back);
            assert_eq!(magic(), 0);
        } else {
            eprintln!("skipped the claim over a reader: not SYSTEM");
        }
        // SAFETY: the view and the handle were opened above and are released once.
        unsafe {
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(reader);
        }
    }

    /// An endpoint's write after the reader started waiting, as `signal`led or not.
    fn write_after(source: Arc<SeatPadSource>, frames: u64, signal: bool) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            // SAFETY: as in `SeatPadSource::write_pos`.
            unsafe {
                AtomicU64::from_ptr(source.view.as_ptr().add(proto::WRITE_POS_OFFSET).cast())
            }
            .fetch_add(frames, Ordering::Release);
            if signal {
                // SAFETY: the event lives as long as `source`.
                unsafe { windows::Win32::System::Threading::SetEvent(source.wake.unwrap()) }
                    .unwrap();
            }
        });
    }

    /// While the ring's endpoints signal, the reader sleeps on the wake event: a signalled write
    /// ends the wait, and one nobody signals waits for [`WAKE_CAP`].
    #[test]
    fn a_signalled_write_wakes_the_reader() {
        let Ok(source) = SeatPadSource::open(u32::MAX, proto::SLOTS - 2) else {
            eprintln!("skipped: a Global section needs SeCreateGlobalPrivilege");
            return;
        };
        assert!(source.wake.is_some(), "the wake event opens with the ring");
        // SAFETY: as in `SeatPadSource::wait`.
        unsafe { AtomicU32::from_ptr(source.view.as_ptr().add(proto::WAKES_OFFSET).cast()) }
            .store(proto::WAKES, Ordering::Release);
        let mut reader = source.capturer();
        let chunk = proto::CHANNELS * 480;

        write_after(source.clone(), 480, true);
        let begun = Instant::now();
        assert_eq!(reader.next_chunk_within(IDLE).unwrap().len(), chunk);
        assert!(begun.elapsed() < WAKE_CAP, "the signal ends the wait");

        write_after(source.clone(), 480, false);
        let begun = Instant::now();
        assert_eq!(reader.next_chunk_within(IDLE).unwrap().len(), chunk);
        assert!(
            begun.elapsed() >= WAKE_CAP / 2,
            "an unsignalled write waits for the cap"
        );
    }

    /// A wake event made first by another account is refused; one made by SYSTEM or
    /// Administrators, as a restarted host's is, is kept. This token's default owner decides
    /// which: a file this process creates carries the same owner.
    #[test]
    fn a_wake_event_an_unprivileged_account_made_is_refused() {
        let (session, slot) = (u32::MAX, proto::SLOTS - 3);
        let name = HSTRING::from(proto::wake_name(session, slot));
        // SAFETY: an event with this token's default owner and DACL; closed below.
        let squat = unsafe { CreateEventW(None, false, false, &name) }.unwrap();
        let probe = std::env::temp_dir().join(format!("pf-wake-owner-{}", std::process::id()));
        std::fs::write(&probe, b"").unwrap();
        let admin_owned = pf_paths_win::is_admin_owned(&probe) == Some(true);
        std::fs::remove_file(&probe).unwrap();
        let kept = wake_event(session, slot);
        assert_eq!(kept.is_ok(), admin_owned);
        // SAFETY: both handles were opened above and are released once.
        unsafe {
            if let Ok(event) = kept {
                let _ = CloseHandle(event);
            }
            let _ = CloseHandle(squat);
        }
    }
}
