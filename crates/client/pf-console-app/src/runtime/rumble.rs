//! The host's rumble onto the pads: host feedback in, pad feedback out.
//!
//! A pad the host built as a Switch Pro also gets each rumble report a game writes to it. From a
//! slot's first report, the reports own its motors and the motor levels for it are skipped. hid
//! plays a vibration until the next one, so each report is written as it arrives, and a slot
//! whose host goes quiet for [`HOLD`] is written silent: a lost stop does not leave the pad
//! buzzing.

use std::time::{Duration, Instant};

use pf_client_core::switch_rumble::{self, Bands};
use punktfunk_core::quic::{HidOutput, HID_RAW_OUTPUT};

use super::pads::SLOTS;
use crate::platform::{PadFeedback, PadKind, Pads};

/// A host repeats a held rumble about every 50 ms, so one quiet this long has stopped, or its
/// stop was lost. The desktop client's pacer holds as long.
const HOLD: Duration = Duration::from_millis(150);

/// A slot's last written report, and when the host's last report arrived.
struct Hd {
    bands: [Bands; 2],
    heard: Instant,
}

impl Hd {
    fn playing(&self) -> bool {
        self.bands
            .iter()
            .any(|b| b.amp_low > 0.0 || b.amp_high > 0.0)
    }
}

/// Whether a pad of this kind plays a Switch rumble report: a Joy-Con or a Pro Controller.
pub(crate) fn plays_reports(pad: PadKind) -> bool {
    matches!(
        pad,
        PadKind::JoyConPair | PadKind::JoyConLeft | PadKind::JoyConRight | PadKind::SwitchPro
    )
}

#[derive(Default)]
pub struct Rumble {
    /// Each slot's reports, once one has arrived for it.
    hd: [Option<Hd>; SLOTS],
    /// The slots whose pad the host built as a Switch Pro.
    pro: [bool; SLOTS],
    /// Controller rumble is off: neither reports nor levels reach a pad.
    off: bool,
}

impl Rumble {
    /// `on` is the player's Controller rumble setting.
    pub fn new(on: bool) -> Self {
        Self {
            off: !on,
            ..Self::default()
        }
    }

    /// Which slots hold a pad the host built as a Switch Pro, from now on. A slot that no longer
    /// does stops a playing report and gives its motors back to the levels.
    pub fn follow(&mut self, pads: &mut dyn Pads, pro: [bool; SLOTS]) {
        for (slot, hd) in (0u8..).zip(&mut self.hd) {
            if pro[usize::from(slot)] {
                continue;
            }
            if hd.take().is_some_and(|h| h.playing()) {
                pads.feedback(
                    slot,
                    &PadFeedback::Hd(switch_rumble::bands(&switch_rumble::NEUTRAL)),
                );
            }
        }
        self.pro = pro;
    }

    /// One host output. A Switch rumble report for a Switch Pro slot plays at once; the rest is
    /// not this client's to play.
    pub fn hidout(&mut self, pads: &mut dyn Pads, hid: HidOutput, now: Instant) {
        let HidOutput::HidRaw {
            pad,
            kind: HID_RAW_OUTPUT,
            data,
        } = hid
        else {
            return;
        };
        let Some(report) = switch_rumble::report(&data) else {
            return;
        };
        let slot = usize::from(pad);
        if self.off || !self.pro.get(slot).copied().unwrap_or(false) {
            return;
        }
        if self.hd[slot].is_none() {
            tracing::info!("pad {pad}: the game's Switch rumble reports drive it from here");
        }
        let bands = switch_rumble::bands(&report);
        pads.feedback(pad, &PadFeedback::Hd(bands));
        self.hd[slot] = Some(Hd { bands, heard: now });
    }

    /// The host's motor levels for `slot`, unless its reports drive it.
    pub fn levels(&self, pads: &mut dyn Pads, slot: u8, low: u16, high: u16) {
        if self.off || self.hd.get(usize::from(slot)).is_some_and(Option::is_some) {
            return;
        }
        pads.feedback(slot, &PadFeedback::Rumble { low, high });
    }

    /// Silences each slot still playing [`HOLD`] after the host's last report.
    pub fn tick(&mut self, pads: &mut dyn Pads, now: Instant) {
        for (slot, hd) in (0u8..).zip(&mut self.hd) {
            let Some(hd) = hd else { continue };
            if hd.playing() && now.duration_since(hd.heard) >= HOLD {
                hd.bands = switch_rumble::bands(&switch_rumble::NEUTRAL);
                pads.feedback(slot, &PadFeedback::Hd(hd.bands));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::platform::fake::FakePads;

    const STRONG: [u8; 10] = [0x10, 0, 0x74, 0x00, 0x3D, 0x72, 0x00, 0x51, 0x40, 0x40];

    fn raw(pad: u8, data: &[u8]) -> HidOutput {
        HidOutput::HidRaw {
            pad,
            kind: HID_RAW_OUTPUT,
            data: data.to_vec(),
        }
    }

    fn hd(report: &[u8; 10]) -> PadFeedback {
        PadFeedback::Hd(switch_rumble::bands(report))
    }

    fn levels(low: u16, high: u16) -> PadFeedback {
        PadFeedback::Rumble { low, high }
    }

    /// Everything the pads were given since the last call.
    fn given(pads: &FakePads) -> Vec<(u8, PadFeedback)> {
        std::mem::take(&mut *pads.feedback.lock().unwrap())
    }

    /// The first report takes the slot from the levels; the hold ends it; a slot that stops
    /// being a Switch Pro takes the levels again.
    #[test]
    fn a_report_drives_its_slot_until_the_slot_changes() {
        let (mut pads, mut r) = (FakePads::default(), Rumble::default());
        let t0 = Instant::now();
        r.follow(&mut pads, [true, true, false, false]);
        r.levels(&mut pads, 0, 100, 200);
        r.hidout(&mut pads, raw(0, &STRONG), t0);
        r.levels(&mut pads, 0, 300, 400);
        r.levels(&mut pads, 1, 500, 600);
        r.tick(&mut pads, t0 + Duration::from_millis(140));
        assert_eq!(
            given(&pads),
            [
                (0, levels(100, 200)),
                (0, hd(&STRONG)),
                (1, levels(500, 600))
            ]
        );
        r.tick(&mut pads, t0 + Duration::from_millis(160));
        assert_eq!(
            given(&pads),
            [(0, hd(&switch_rumble::NEUTRAL))],
            "the host went quiet"
        );
        r.follow(&mut pads, [false, true, false, false]);
        r.levels(&mut pads, 0, 700, 800);
        assert_eq!(
            given(&pads),
            [(0, levels(700, 800))],
            "silent already: no stop"
        );
    }

    /// Reports play the moment they arrive, and the hold silences the slot that played them.
    #[test]
    fn reports_play_at_once_on_their_own_slot() {
        let (mut pads, mut r) = (FakePads::default(), Rumble::default());
        let t0 = Instant::now();
        r.follow(&mut pads, [true, true, false, false]);
        r.hidout(&mut pads, raw(1, &STRONG), t0);
        r.hidout(
            &mut pads,
            raw(1, &switch_rumble::NEUTRAL),
            t0 + Duration::from_millis(5),
        );
        r.hidout(&mut pads, raw(1, &STRONG), t0 + Duration::from_millis(10));
        assert_eq!(
            given(&pads),
            [
                (1, hd(&STRONG)),
                (1, hd(&switch_rumble::NEUTRAL)),
                (1, hd(&STRONG))
            ]
        );
        r.tick(&mut pads, t0 + Duration::from_millis(160));
        assert_eq!(given(&pads), [(1, hd(&switch_rumble::NEUTRAL))]);
        r.tick(&mut pads, t0 + Duration::from_millis(400));
        assert_eq!(given(&pads), [], "silence is written once");
    }

    /// With Controller rumble off, no way the host has to ask for rumble reaches a pad.
    #[test]
    fn rumble_off_plays_neither_reports_nor_levels() {
        for (on, played) in [(true, 2), (false, 0)] {
            let (mut pads, mut r) = (FakePads::default(), Rumble::new(on));
            let t0 = Instant::now();
            r.follow(&mut pads, [true, false, false, false]);
            r.hidout(&mut pads, raw(0, &STRONG), t0);
            r.levels(&mut pads, 1, 500, 600);
            r.tick(&mut pads, t0);
            assert_eq!(given(&pads).len(), played, "rumble {on}");
        }
    }

    /// A pad that leaves while a report plays is stopped; a report for a slot that is not a
    /// Switch Pro, or bytes that are no report, play nothing.
    #[test]
    fn only_a_switch_pro_slot_plays_reports() {
        let (mut pads, mut r) = (FakePads::default(), Rumble::default());
        let t0 = Instant::now();
        r.follow(&mut pads, [true, false, false, false]);
        r.hidout(&mut pads, raw(0, &STRONG), t0);
        r.hidout(&mut pads, raw(1, &STRONG), t0);
        r.hidout(&mut pads, raw(0, &STRONG[..9]), t0);
        r.tick(&mut pads, t0);
        assert_eq!(given(&pads), [(0, hd(&STRONG))]);
        r.follow(&mut pads, [false; SLOTS]);
        assert_eq!(
            given(&pads),
            [(0, hd(&switch_rumble::NEUTRAL))],
            "gone while playing"
        );
        r.hidout(&mut pads, raw(0, &STRONG), t0);
        r.tick(&mut pads, t0 + Duration::from_millis(40));
        r.levels(&mut pads, 0, 1, 2);
        assert_eq!(given(&pads), [(0, levels(1, 2))]);
    }
}
