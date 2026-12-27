//! A console cue as PCM and pulses for Kotlin. Its event carries the beats and motor steps
//! Kotlin plays itself, and a [`Feel::key`]. For an actuator only `pf_client_core::haptics`
//! renders for, Kotlin hands the key back and gets one of these.

use pf_client_core::haptics::{self, Feel};
use punktfunk_core::audio::pad_bt::BT_BLOCK_FRAMES;
use punktfunk_core::audio::pad_mix::PAD_CHANNELS;

/// The rate of a DualSense's USB audio.
const PAD_RATE: u32 = 48_000;

pub(crate) fn s16(sample: f32) -> i16 {
    (sample * f32::from(i16::MAX)) as i16
}

/// `feel` for two voice coils: interleaved left and right at `rate` Hz.
pub(crate) fn coils(feel: &Feel, rate: u32) -> Vec<i16> {
    haptics::coils(feel, rate).into_iter().map(s16).collect()
}

/// `feel` as a DualSense's four USB channels: the speaker pair at `speaker`, a gain from 0 to 1,
/// then the voice coils, silent without `coils`.
pub(crate) fn pad_pcm(feel: &Feel, coils: bool, speaker: f32) -> Vec<i16> {
    let felt = if coils {
        haptics::coils(feel, PAD_RATE)
    } else {
        Vec::new()
    };
    let heard = if speaker > 0.0 {
        haptics::speaker(feel, PAD_RATE)
    } else {
        Vec::new()
    };
    let at = |pcm: &[f32], i: usize| pcm.get(i).copied().unwrap_or(0.0);
    (0..felt.len().max(heard.len()) / 2)
        .flat_map(|frame| {
            let (l, r) = (frame * 2, frame * 2 + 1);
            [
                s16(at(&heard, l) * speaker),
                s16(at(&heard, r) * speaker),
                s16(at(&felt, l)),
                s16(at(&felt, r)),
            ]
        })
        .collect()
}

/// Samples in one Bluetooth report's worth of [`pad_pcm`].
pub(crate) const BLOCK: usize = BT_BLOCK_FRAMES * PAD_CHANNELS;

/// `pcm` from [`pad_pcm`] as the blocks of its Bluetooth reports, [`BLOCK`] samples each. At least
/// one report of silence follows, so the last one leaves the coils at rest.
pub(crate) fn blocks(pcm: &[i16]) -> Vec<f32> {
    let mut out: Vec<f32> = pcm
        .iter()
        .map(|&s| f32::from(s) / f32::from(i16::MAX))
        .collect();
    out.resize((pcm.len() + BLOCK).next_multiple_of(BLOCK), 0.0);
    out
}

/// `feel` as a Steam pad's pulse trains, five numbers each: the start in ms, the side (0 left,
/// 1 right, 2 both), µs on, µs off, the count.
pub(crate) fn pulses(feel: &Feel) -> Vec<i32> {
    haptics::steam(feel)
        .iter()
        .flat_map(|s| [s.at_ms, u16::from(s.side), s.on_us, s.off_us, s.count])
        .map(i32::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::menu_nav::MenuPulse;
    use punktfunk_core::audio::pad_bt::BtEncoder;

    /// The speaker is the first pair and the coils the second; a lane that is off stays silent.
    #[test]
    fn each_lane_plays_on_its_own_pair() {
        let feel = Feel::pad(MenuPulse::Confirm);
        let loud =
            |pcm: &[i16], channel: usize| pcm.iter().skip(channel).step_by(4).any(|&s| s != 0);
        let felt = pad_pcm(&feel, true, 0.0);
        assert!(!loud(&felt, 0) && !loud(&felt, 1) && loud(&felt, 2) && loud(&felt, 3));
        let pair: Vec<i16> = felt.chunks(4).flat_map(|f| [f[2], f[3]]).collect();
        assert_eq!(pair, coils(&feel, PAD_RATE));
        let heard = pad_pcm(&feel, false, 1.0);
        assert!(loud(&heard, 0) && loud(&heard, 1) && !loud(&heard, 2) && !loud(&heard, 3));
        assert!(pad_pcm(&feel, false, 0.0).is_empty());
    }

    /// A cue moves the coils in its first Bluetooth report and leaves them at rest in its last. It
    /// writes for a third of a second at most: 32 reports, where a stream's haptics send 94 a second.
    #[test]
    fn bluetooth_reports_play_the_coils_then_rest() {
        for cue in MenuPulse::ALL {
            let mut reports = BtEncoder::new().expect("encoder");
            let blocks = blocks(&pad_pcm(&Feel::pad(cue), true, 0.0));
            // After the header and the state block, each with its two-byte head.
            let coils: Vec<Vec<u8>> = blocks
                .chunks(BLOCK)
                .map(|b| reports.report(b, None).expect("report")[78..142].to_vec())
                .collect();
            assert!(coils[0].iter().any(|b| *b != 0), "{cue:?}");
            let last = coils.last().expect("a report");
            assert!(last[32..].iter().all(|b| *b == 0), "{cue:?} {last:?}");
            assert!((2..=32).contains(&coils.len()), "{cue:?} {}", coils.len());
        }
        assert_eq!(blocks(&[]).len(), BLOCK);
    }

    #[test]
    fn a_pulse_train_is_five_numbers() {
        let train = pulses(&Feel::pad(MenuPulse::Move));
        assert_eq!((train.len(), train[0], train[1], train[4]), (5, 0, 2, 1));
    }
}
