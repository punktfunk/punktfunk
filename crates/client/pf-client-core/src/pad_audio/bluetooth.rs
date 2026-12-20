//! The Bluetooth sink: report `0x36` on a raw HID handle beside SDL's, one per block on a local
//! clock. [`pad_bt`](punktfunk_core::audio::pad_bt) shapes and times the reports.

use super::haptics_live;
use crate::sc2_capture::Dev;
use anyhow::{anyhow, bail, Context};
use punktfunk_core::audio::pad_bt::{rumble_now, BtFramer, BT_REPORT_PERIOD};
use punktfunk_core::quic::HID_RAW_OUTPUT;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::Instant;

/// Consecutive refused writes, about half a second, that mean the pad is gone.
const MAX_REFUSED: u32 = 48;

/// `finished()` is pad-gone: the renderer drops it and re-correlates.
pub(super) struct BtOut {
    pcm_tx: SyncSender<Vec<f32>>,
    recycle_rx: Receiver<Vec<f32>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BtOut {
    /// `hid_path` is the SDL slot's node; `pad` the wire pad whose rumble the reports carry.
    pub(super) fn open(hid_path: &str, pad: u8) -> anyhow::Result<BtOut> {
        let dev = Dev::open(hid_path)
            .ok_or_else(|| anyhow!("open pad hid node {hid_path}: {}", sdl3::get_error()))?;
        let mut framer = BtFramer::new().context("pad speaker opus encoder")?;
        // 64 × 5 ms slack; the recycle pool keeps steady state allocation-free.
        let (pcm_tx, pcm_rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(64);
        let (recycle_tx, recycle_rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(64);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let thread = std::thread::Builder::new()
            .name("pf-pad-audio-bt".into())
            .spawn(move || {
                crate::audio_rt::boost_and_log("pf-pad-audio-bt");
                if let Err(e) = write_loop(&dev, &mut framer, pad, &pcm_rx, &recycle_tx, &stop_t) {
                    tracing::warn!(error = %format!("{e:#}"), "pad-audio bluetooth writer ended");
                }
            })
            .context("spawn pad-audio bluetooth writer")?;
        Ok(BtOut {
            pcm_tx,
            recycle_rx,
            stop,
            thread: Some(thread),
        })
    }

    pub(super) fn take_buffer(&self) -> Vec<f32> {
        self.recycle_rx.try_recv().unwrap_or_default()
    }

    pub(super) fn push(&self, pcm: Vec<f32>) {
        let _ = self.pcm_tx.try_send(pcm); // never block the renderer; drops are concealed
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
    pcm_rx: &Receiver<Vec<f32>>,
    recycle_tx: &SyncSender<Vec<f32>>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let absorb = |framer: &mut BtFramer, mut chunk: Vec<f32>| {
        framer.push(chunk.drain(..));
        let _ = recycle_tx.try_send(chunk);
    };
    let mut refused = 0u32;
    while !stop.load(Ordering::Relaxed) {
        match framer.due() {
            Some(t) => std::thread::sleep(t.saturating_duration_since(Instant::now())),
            None => match pcm_rx.recv_timeout(BT_REPORT_PERIOD) {
                Ok(chunk) => absorb(framer, chunk),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            },
        }
        while let Ok(chunk) = pcm_rx.try_recv() {
            absorb(framer, chunk);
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
