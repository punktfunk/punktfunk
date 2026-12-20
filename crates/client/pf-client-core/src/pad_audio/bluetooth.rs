//! The Bluetooth sink: report `0x36` on a raw HID handle beside SDL's, one per block on a local
//! clock. [`pad_bt`](punktfunk_core::audio::pad_bt) decodes the packets, and shapes and times the
//! reports.

use super::haptics_live;
use crate::sc2_capture::Dev;
use anyhow::{anyhow, bail, Context};
use punktfunk_core::audio::pad_bt::{rumble_now, BtFramer, BT_REPORT_PERIOD};
use punktfunk_core::quic::{PadAudioFrame, HID_RAW_OUTPUT};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::Instant;

/// Consecutive refused writes, about half a second, that mean the pad is gone.
const MAX_REFUSED: u32 = 48;

/// `finished()` is pad-gone: the renderer drops it and re-correlates.
pub(super) struct BtOut {
    tx: SyncSender<PadAudioFrame>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BtOut {
    /// `hid_path` is the SDL slot's node; `pad` the wire pad whose rumble the reports carry.
    pub(super) fn open(
        hid_path: &str,
        pad: u8,
        haptics: bool,
        speaker: bool,
    ) -> anyhow::Result<BtOut> {
        let dev = Dev::open(hid_path)
            .ok_or_else(|| anyhow!("open pad hid node {hid_path}: {}", sdl3::get_error()))?;
        let mut framer = BtFramer::new(haptics, speaker).context("pad speaker opus encoder")?;
        // Both kinds for 320 ms.
        let (tx, rx) = std::sync::mpsc::sync_channel::<PadAudioFrame>(96);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let thread = std::thread::Builder::new()
            .name("pf-pad-audio-bt".into())
            .spawn(move || {
                crate::audio_rt::boost_and_log("pf-pad-audio-bt");
                if let Err(e) = write_loop(&dev, &mut framer, pad, &rx, &stop_t) {
                    tracing::warn!(error = %format!("{e:#}"), "pad-audio bluetooth writer ended");
                }
            })
            .context("spawn pad-audio bluetooth writer")?;
        Ok(BtOut {
            tx,
            stop,
            thread: Some(thread),
        })
    }

    pub(super) fn push(&self, frame: PadAudioFrame) {
        let _ = self.tx.try_send(frame); // never block the renderer; drops are concealed
    }

    pub(super) fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for BtOut {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Feed the framer and write each report as it falls due.
fn write_loop(
    dev: &Dev,
    framer: &mut BtFramer,
    pad: u8,
    rx: &Receiver<PadAudioFrame>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut refused = 0u32;
    while !stop.load(Ordering::Relaxed) {
        match framer.due() {
            Some(t) => std::thread::sleep(t.saturating_duration_since(Instant::now())),
            None => match rx.recv_timeout(BT_REPORT_PERIOD) {
                Ok(frame) => {
                    framer.push(&frame, Instant::now());
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            },
        }
        while let Ok(frame) = rx.try_recv() {
            framer.push(&frame, Instant::now());
        }
        let rumble = if haptics_live(pad) {
            None
        } else {
            rumble_now(pad)
        };
        let due = framer.poll(Instant::now(), rumble);
        let Some(report) = due.context("encode pad speaker")? else {
            continue;
        };
        if dev.write(HID_RAW_OUTPUT, &report) < 0 {
            refused += 1;
            if refused >= MAX_REFUSED {
                bail!("pad refused {refused} reports: {}", sdl3::get_error());
            }
        } else {
            refused = 0;
        }
    }
    Ok(())
}
