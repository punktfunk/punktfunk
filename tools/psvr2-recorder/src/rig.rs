//! The real headset, controllers and voice: C calls into `swift/Bridge.swift`, and `say`.

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{bail, Result};
use pf_psvr2::recording::Stream;
use pf_psvr2::Side;

use crate::session::{Event, Rig};

type Sink = extern "C" fn(u8, *const u8, usize, u64);

unsafe extern "C" {
    fn psvr2_holder(out: *mut u8, room: usize) -> usize;
    fn psvr2_now() -> u64;
    fn psvr2_start(sink: Sink, out: *mut u8, room: usize) -> usize;
    fn psvr2_camera_mode(packet: *const u8, length: usize, out: *mut u8, room: usize) -> usize;
    fn psvr2_present() -> bool;
    fn psvr2_reopen(out: *mut u8, room: usize) -> usize;
    fn psvr2_send(hand: u8, report: *const u8, length: usize);
    fn psvr2_stop();
}

static EVENTS: OnceLock<Sender<Event>> = OnceLock::new();
static KEEP_PICTURES: AtomicBool = AtomicBool::new(false);
/// Bytes of pictures the writer has not taken yet.
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// Past this a slow disk costs pictures, not the Mac's memory.
const MOST_WAITING: usize = 512 << 20;
const PICTURE_HEADER: usize = 256;

/// Called by the bridge on the thread that read the packet; `data` is valid during the call. It
/// must not panic: a panic across the C call ends the process with the cameras on.
extern "C" fn sink(number: u8, data: *const u8, length: usize, at_ns: u64) {
    let Some(events) = EVENTS.get() else { return };
    let data = match data.is_null() {
        true => &[],
        // SAFETY: the bridge passes the start and the length of one buffer that it keeps
        // unchanged until this function returns.
        false => unsafe { std::slice::from_raw_parts(data, length) },
    };
    let text = || String::from_utf8_lossy(data).into_owned();
    let event = match number {
        200 => Event::Log(text()),
        201 => Event::Ended(text()),
        202 => Event::Gone(Side::Left),
        203 => Event::Gone(Side::Right),
        _ => {
            let Some(stream) = Stream::from_u8(number) else {
                return;
            };
            let mut data = data;
            if stream == Stream::Picture {
                let waiting = WAITING.load(Ordering::Relaxed);
                if !KEEP_PICTURES.load(Ordering::Relaxed) || waiting > MOST_WAITING {
                    data = &data[..data.len().min(PICTURE_HEADER)];
                }
                WAITING.fetch_add(data.len(), Ordering::Relaxed);
            }
            Event::Packet(stream, at_ns, data.to_vec())
        }
    };
    let _ = events.send(event);
}

/// Who holds the headset now, as macOS names it. Sends nothing to the headset.
pub fn holder() -> Option<String> {
    // SAFETY: the bridge writes at most `room` bytes to `out`, as `text` allows.
    text(|out, room| unsafe { psvr2_holder(out, room) })
}

/// Text that a call writes into a buffer; `None` when it writes nothing.
fn text(call: impl FnOnce(*mut u8, usize) -> usize) -> Option<String> {
    let mut out = [0u8; 512];
    let length = call(out.as_mut_ptr(), out.len()).min(out.len());
    (length > 0).then(|| String::from_utf8_lossy(&out[..length]).into_owned())
}

fn worked(refusal: Option<String>) -> Result<()> {
    match refusal {
        Some(why) => bail!("{why}"),
        None => Ok(()),
    }
}

pub struct Headset {
    events: Receiver<Event>,
    silent: bool,
    voice: Option<Child>,
}

impl Headset {
    /// Claims the headset's interfaces and takes both controllers, now or when they connect.
    pub fn open(silent: bool) -> Result<Headset> {
        let (to, events) = channel();
        if EVENTS.set(to).is_err() {
            bail!("open the headset: opened before");
        }
        // SAFETY: `sink` lives as long as the process, and the buffer is as in `holder`.
        worked(text(|out, room| unsafe { psvr2_start(sink, out, room) }))?;
        Ok(Headset {
            events,
            silent,
            voice: None,
        })
    }
}

impl Rig for Headset {
    fn now(&self) -> u64 {
        // SAFETY: reads a clock.
        unsafe { psvr2_now() }
    }

    fn next(&mut self, wait: Duration) -> Option<Event> {
        let event = self.events.recv_timeout(wait).ok()?;
        if let Event::Packet(Stream::Picture, _, data) = &event {
            WAITING.fetch_sub(data.len(), Ordering::Relaxed);
        }
        Some(event)
    }

    fn camera_mode(&mut self, packet: &[u8]) -> Result<()> {
        // SAFETY: the bridge copies `packet` before it returns, and the buffer is as in `holder`.
        worked(text(|out, room| unsafe {
            psvr2_camera_mode(packet.as_ptr(), packet.len(), out, room)
        }))
    }

    fn reopen(&mut self) -> Result<bool> {
        // SAFETY: reads macOS's registry.
        if !unsafe { psvr2_present() } {
            return Ok(false);
        }
        // SAFETY: the buffer is as in `holder`.
        worked(text(|out, room| unsafe { psvr2_reopen(out, room) }))?;
        Ok(true)
    }

    fn keep_pictures(&mut self, keep: bool) {
        KEEP_PICTURES.store(keep, Ordering::Relaxed);
    }

    fn send(&mut self, side: Side, report: &[u8]) {
        // SAFETY: the bridge copies the report before it returns.
        unsafe { psvr2_send(side as u8, report.as_ptr(), report.len()) }
    }

    fn say(&mut self, text: &str) {
        if self.silent {
            return;
        }
        // An English voice: the sentences are English, whatever the Mac speaks.
        self.voice = Command::new("say")
            .args(["-v", "Samantha", text])
            .stdin(Stdio::null())
            .spawn()
            .ok();
    }

    fn speaking(&mut self) -> bool {
        self.voice
            .as_mut()
            .is_some_and(|v| matches!(v.try_wait(), Ok(None)))
    }

    fn warn(&mut self, text: &str) {
        eprintln!("{text}");
    }

    fn release(&mut self) {
        if let Some(voice) = &mut self.voice {
            let _ = voice.kill();
            let _ = voice.wait();
        }
        // SAFETY: `psvr2_start` succeeded, and a session releases once.
        unsafe { psvr2_stop() }
    }
}
