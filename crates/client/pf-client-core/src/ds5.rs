//! DualSense effects packets, as SDL's raw-effect call takes them.

/// DualSense effects packet (SDL `DS5EffectsState_t`, 47 bytes). Offsets are the USB
/// output report **minus one**: SDL's payload has no leading report id. Deliberate
/// second copy — `pf-inject` owns the layout and this crate cannot import it.
/// [`ds5_offsets_track_the_usb_report`](ds5_feedback_tests) pins the `−1`.
pub struct Ds5Feedback;

impl Ds5Feedback {
    const REPORT_ID_LEN: usize = 1;
    /// Audio-control region (`ucHeadphoneVolume`…`ucAudioMuteBits`): USB report byte 5.
    const AUDIO: usize = 5 - Self::REPORT_ID_LEN;
    const RIGHT_TRIGGER: usize = 11 - Self::REPORT_ID_LEN;
    const LEFT_TRIGGER: usize = 22 - Self::REPORT_ID_LEN;
    const PAD_LIGHTS: usize = 44 - Self::REPORT_ID_LEN;
    /// `ucMicLightMode`: USB report byte 9.
    const MIC_LED: usize = 9 - Self::REPORT_ID_LEN;
    /// Audio-control-2 (speaker preamp gain in bits 0..2): USB report byte 38.
    const AUDIO2: usize = 38 - Self::REPORT_ID_LEN;
    const LED_RGB: usize = 45 - Self::REPORT_ID_LEN;
    /// `ucRumbleRight`, then `ucRumbleLeft`: USB report bytes 3 and 4.
    const RUMBLE_RIGHT: usize = 3 - Self::REPORT_ID_LEN;
    /// `ucEnableBits3`: USB report byte 39.
    const FLAGS3: usize = 39 - Self::REPORT_ID_LEN;
    /// Mode byte plus 10 parameters: the wire's trigger-effect clamp.
    const TRIGGER_LEN: usize = punktfunk_core::quic::TRIGGER_EFFECT_MAX;

    pub fn trigger_packet(which: u8, effect: &[u8]) -> [u8; 47] {
        let mut p = [0u8; 47];
        let (flag, off) = if which == 1 {
            (0x04, Self::RIGHT_TRIGGER)
        } else {
            (0x08, Self::LEFT_TRIGGER)
        };
        p[0] = flag;
        let n = effect.len().min(Self::TRIGGER_LEN);
        p[off..off + n].copy_from_slice(&effect[..n]);
        p
    }

    pub fn lightbar_packet(r: u8, g: u8, b: u8) -> [u8; 47] {
        let mut p = [0u8; 47];
        p[1] = 0x04; // valid_flag1 lightbar
        p[Self::LED_RGB] = r;
        p[Self::LED_RGB + 1] = g;
        p[Self::LED_RGB + 2] = b;
        p
    }

    pub fn player_packet(bits: u8) -> [u8; 47] {
        let mut p = [0u8; 47];
        p[1] = 0x10; // valid_flag1 player LEDs
        p[Self::PAD_LIGHTS] = bits & 0x1F;
        p
    }

    pub fn mic_led_packet(mode: u8) -> [u8; 47] {
        let mut p = [0u8; 47];
        p[1] = 0x01; // valid_flag1 mic-mute LED
        p[Self::MIC_LED] = mode;
        p
    }

    /// All-zero packet: `ucEnableBits1` bits 0/1 stay clear. SDL's rumble path sets both
    /// ("enable rumble emulation" + "disable audio haptics"), which mutes the 0xD1 coils.
    pub fn audio_haptics_packet() -> [u8; 47] {
        [0u8; 47]
    }

    /// Point channel 1 (shared headphone-R / mono speaker) at the speaker. Power-on is
    /// the jack, so the speaker pair is silent until the output path selects it: `0x20`
    /// (L-L R) keeps a headphone copy, `0x30` (X-X R) mutes the jack.
    /// Volume `0x64` and preamp `+6 dB` (`2`) are Linux `hid-playstation`'s speaker
    /// route; the pad's speaker volume range is `0x3D..=0x64`.
    /// Bits 0/1 stay clear (rumble-emulation / disable-audio-haptics mute the coils).
    /// The select persists across USB-audio restart; a later
    /// [`HidOutput::AudioCtl`](punktfunk_core::quic::HidOutput::AudioCtl) still overrides. `PUNKTFUNK_PAD_SPEAKER_PATH` / `_VOLUME` override per run.
    pub fn speaker_enable_packet(volume: u8, path: u8) -> [u8; 47] {
        let mut p = [0u8; 47];
        // bit5 = ucSpeakerVolume valid, bit7 = audio-control byte valid.
        p[0] = 0x20 | 0x80;
        p[1] = 0x80; // audio-control-2 valid
        p[Self::AUDIO + 1] = volume;
        p[Self::AUDIO + 3] = path;
        p[Self::AUDIO2] = 0x02;
        p
    }

    /// Whether SDL writes this pad's rumble as improved emulation: an Edge, firmware 2.24 or
    /// later, or a firmware version SDL did not read.
    pub fn improved_rumble(product: Option<u16>, firmware: Option<u16>) -> bool {
        product == Some(0x0DF2) || firmware.is_none_or(|v| v >= 0x0224)
    }

    /// Keep the rumble SDL plays through a raw packet. A pad takes its coil source from every
    /// output report, so a packet without the motor levels returns the coils to audio haptics
    /// and the rumble stops. `(left, right)` are SDL's 8-bit levels, in the form SDL writes.
    pub fn hold_rumble(p: &mut [u8; 47], (left, right): (u8, u8), improved: bool) {
        p[0] |= 0x02; // the motor levels drive the coils
        let halve = if improved {
            p[Self::FLAGS3] |= 0x04;
            0
        } else {
            p[0] |= 0x01;
            1
        };
        p[Self::RUMBLE_RIGHT] = right >> halve;
        p[Self::RUMBLE_RIGHT + 1] = left >> halve;
    }

    /// Fold [`HidOutput::AudioCtl`](punktfunk_core::quic::HidOutput::AudioCtl): `raw` is
    /// report `0x02` bytes 5..=10 → offsets 4..=9.
    /// `flags` bits 1..4 become `p[0]` bits 4..7. Bit 0 is not replayed — bits 0/1 stay
    /// clear so audio haptics stay live ([`audio_haptics_packet`]).
    pub fn audio_ctl_packet(flags: u8, raw: &[u8; 6]) -> [u8; 47] {
        let mut p = [0u8; 47];
        p[0] = (flags & 0x1E) << 3;
        p[Self::AUDIO..Self::AUDIO + 6].copy_from_slice(raw);
        p
    }
}

#[cfg(test)]
mod ds5_feedback_tests {
    use super::*;

    /// SDL payload offsets are USB report offsets minus the leading report id.
    #[test]
    fn ds5_offsets_track_the_usb_report() {
        for (usb, payload) in [
            (11usize, Ds5Feedback::RIGHT_TRIGGER),
            (22, Ds5Feedback::LEFT_TRIGGER),
            (44, Ds5Feedback::PAD_LIGHTS),
            (45, Ds5Feedback::LED_RGB),
            (9, Ds5Feedback::MIC_LED),
            (38, Ds5Feedback::AUDIO2),
            (3, Ds5Feedback::RUMBLE_RIGHT),
            (39, Ds5Feedback::FLAGS3),
        ] {
            assert_eq!(payload, usb - 1, "payload offset for USB byte {usb}");
        }
        assert_eq!(Ds5Feedback::TRIGGER_LEN, 11);
    }

    /// The bytes SDL 3.4 writes for `set_rumble(0xC000, 0x4000)`, around a lightbar change.
    #[test]
    fn a_held_rumble_rides_a_raw_packet_as_sdl_writes_it() {
        let bar = Ds5Feedback::lightbar_packet(0x11, 0x22, 0x33);
        let mut p = bar;
        Ds5Feedback::hold_rumble(&mut p, (0xC0, 0x40), true);
        assert_eq!((p[0], p[2], p[3], p[38]), (0x02, 0x40, 0xC0, 0x04));
        let rest = |p: &[u8; 47]| [&p[1..2], &p[4..38], &p[39..]].concat();
        assert_eq!(rest(&p), rest(&bar), "the lightbar change is intact");

        let mut old = bar;
        Ds5Feedback::hold_rumble(&mut old, (0xC0, 0x40), false);
        assert_eq!((old[0], old[2], old[3], old[38]), (0x03, 0x20, 0x60, 0));

        assert!(Ds5Feedback::improved_rumble(Some(0x0CE6), None));
        assert!(Ds5Feedback::improved_rumble(Some(0x0CE6), Some(0x0224)));
        assert!(!Ds5Feedback::improved_rumble(Some(0x0CE6), Some(0x0223)));
        assert!(Ds5Feedback::improved_rumble(Some(0x0DF2), Some(0x0100)));
    }

    #[test]
    fn lightbar_sets_only_its_enable_bit_and_its_three_bytes() {
        let p = Ds5Feedback::lightbar_packet(0x11, 0x22, 0x33);
        assert_eq!(p.len(), 47);
        assert_eq!(p[1], 0x04, "valid_flag1 lightbar bit");
        assert_eq!(p[0], 0, "must not claim any valid_flag0 field");
        assert_eq!(
            (
                p[Ds5Feedback::LED_RGB],
                p[Ds5Feedback::LED_RGB + 1],
                p[Ds5Feedback::LED_RGB + 2]
            ),
            (0x11, 0x22, 0x33)
        );
        let touched = [
            1,
            Ds5Feedback::LED_RGB,
            Ds5Feedback::LED_RGB + 1,
            Ds5Feedback::LED_RGB + 2,
        ];
        assert!(p
            .iter()
            .enumerate()
            .all(|(i, &b)| touched.contains(&i) || b == 0));
    }

    #[test]
    fn player_leds_are_masked_to_five_bits() {
        let p = Ds5Feedback::player_packet(0xFF);
        assert_eq!(p[1], 0x10, "valid_flag1 player-indicator bit");
        assert_eq!(
            p[Ds5Feedback::PAD_LIGHTS],
            0x1F,
            "high bits are not ours to set"
        );
        let p = Ds5Feedback::player_packet(0b0000_0101);
        assert_eq!(p[Ds5Feedback::PAD_LIGHTS], 0b0000_0101);
    }

    /// SDL's `ucEnableBits2` 0x01 enables `ucMicLightMode`; nothing else is claimed.
    #[test]
    fn mic_led_sets_only_its_enable_bit_and_mode() {
        let p = Ds5Feedback::mic_led_packet(2);
        assert_eq!(p[1], 0x01, "valid_flag1 mic-mute LED bit");
        assert_eq!(p[0], 0, "must not claim any valid_flag0 field");
        assert_eq!(p[Ds5Feedback::MIC_LED], 2);
        assert_eq!(p.iter().filter(|&&b| b != 0).count(), 2);
    }

    /// which 1 = R2, which 0 = L2; the RIGHT block sits first in the report.
    #[test]
    fn trigger_which_selects_the_right_flag_and_offset() {
        let eff: Vec<u8> = (1..=11).collect();

        let r = Ds5Feedback::trigger_packet(1, &eff);
        assert_eq!(r[0], 0x04, "valid_flag0 R2 bit");
        assert_eq!(
            &r[Ds5Feedback::RIGHT_TRIGGER..Ds5Feedback::RIGHT_TRIGGER + 11],
            &eff[..]
        );
        assert_eq!(
            r[Ds5Feedback::LEFT_TRIGGER],
            0,
            "the other trigger is untouched"
        );

        let l = Ds5Feedback::trigger_packet(0, &eff);
        assert_eq!(l[0], 0x08, "valid_flag0 L2 bit");
        assert_eq!(
            &l[Ds5Feedback::LEFT_TRIGGER..Ds5Feedback::LEFT_TRIGGER + 11],
            &eff[..]
        );
        assert_eq!(l[Ds5Feedback::RIGHT_TRIGGER], 0);
    }

    #[test]
    fn an_oversized_effect_is_clamped_rather_than_overflowing_into_the_next_field() {
        let long = vec![0xAAu8; 40];
        let p = Ds5Feedback::trigger_packet(1, &long);
        assert_eq!(p.len(), 47);
        assert_eq!(p[Ds5Feedback::RIGHT_TRIGGER + 10], 0xAA);
        assert_eq!(p[Ds5Feedback::RIGHT_TRIGGER + 11], 0);
        assert_eq!(p[Ds5Feedback::LEFT_TRIGGER], 0);
    }

    #[test]
    fn a_short_effect_leaves_the_rest_of_the_block_zeroed() {
        let p = Ds5Feedback::trigger_packet(0, &[0x02, 0x99]);
        assert_eq!(p[Ds5Feedback::LEFT_TRIGGER], 0x02);
        assert_eq!(p[Ds5Feedback::LEFT_TRIGGER + 1], 0x99);
        assert!(
            p[Ds5Feedback::LEFT_TRIGGER + 2..Ds5Feedback::LEFT_TRIGGER + 11]
                .iter()
                .all(|&b| b == 0)
        );
    }

    /// Empty effect is mode 0x00 = release. The enable bit must still be set, or the pad
    /// keeps the latched effect.
    #[test]
    fn an_empty_effect_is_a_release_not_a_no_op() {
        let p = Ds5Feedback::trigger_packet(1, &[]);
        assert_eq!(p[0], 0x04);
        assert!(
            p[Ds5Feedback::RIGHT_TRIGGER..Ds5Feedback::RIGHT_TRIGGER + 11]
                .iter()
                .all(|&b| b == 0)
        );
    }
}

#[cfg(test)]
mod audio_packet_tests {
    use super::*;

    /// Bits 0/1 of `ucEnableBits1` stay clear: asserting either mutes the 0xD1 coils.
    #[test]
    fn speaker_enable_sets_volume_and_path_without_touching_the_haptics_bits() {
        let p = Ds5Feedback::speaker_enable_packet(0x64, 0x20);
        assert_eq!(
            p[0] & 0x03,
            0,
            "rumble-emulation / disable-audio-haptics must stay clear"
        );
        assert_eq!(
            p[0],
            0x20 | 0x80,
            "speaker-volume + audio-control validity bits"
        );
        assert_eq!(p[1], 0x80, "audio-control-2 validity bit");
        assert_eq!(p[5], 0x64);
        assert_eq!(p[7], 0x20);
        assert_eq!(p[37], 0x02, "speaker preamp +6 dB");
        for (i, b) in p.iter().enumerate() {
            if !matches!(i, 0 | 1 | 5 | 7 | 37) {
                assert_eq!(*b, 0, "byte {i} should be untouched");
            }
        }
    }

    /// Raw bytes 5..=10 land at offsets 4..=9; bits 0/1 of `p[0]` stay clear.
    #[test]
    fn audio_ctl_folds_report_bytes_into_effect_offsets() {
        let raw = [0x50, 0x60, 0x70, 0x05, 0x11, 0x22];
        let p = Ds5Feedback::audio_ctl_packet(0b1_0111, &raw);
        assert_eq!(&p[4..10], &raw, "report bytes 5..=10 → struct 4..=9");
        assert_eq!(p[0], 0b1011_0000);
        assert_eq!(
            p[0] & 0x03,
            0,
            "haptics-select must NOT replay into p[0] bits 0/1"
        );
        assert!(p[1..4].iter().all(|&b| b == 0));
        assert!(p[10..].iter().all(|&b| b == 0));
        let p = Ds5Feedback::audio_ctl_packet(0b0_0001, &raw);
        assert_eq!(p[0], 0);
        assert_eq!(&p[4..10], &raw);
        assert_eq!(Ds5Feedback::audio_haptics_packet(), [0u8; 47]);
    }
}

#[cfg(test)]
mod reset_packet_tests {
    use super::*;

    /// Wrong enable flag or a non-zero mode byte leaves the effect latched.
    #[test]
    fn reset_packets_release_the_triggers_and_darken_the_lights() {
        let l = Ds5Feedback::trigger_packet(0, &[0u8; 11]);
        assert_eq!(l[0], 0x08, "left-trigger enable bit");
        assert!(
            l[Ds5Feedback::LEFT_TRIGGER..Ds5Feedback::LEFT_TRIGGER + 11]
                .iter()
                .all(|&b| b == 0),
            "an all-zero block is mode 0x00 = no effect"
        );
        let r = Ds5Feedback::trigger_packet(1, &[0u8; 11]);
        assert_eq!(r[0], 0x04, "right-trigger enable bit");
        assert!(
            r[Ds5Feedback::RIGHT_TRIGGER..Ds5Feedback::RIGHT_TRIGGER + 11]
                .iter()
                .all(|&b| b == 0)
        );

        let bar = Ds5Feedback::lightbar_packet(0, 0, 0);
        assert_eq!(bar[1], 0x04, "lightbar enable bit");
        assert_eq!(
            &bar[Ds5Feedback::LED_RGB..Ds5Feedback::LED_RGB + 3],
            &[0, 0, 0]
        );

        let pl = Ds5Feedback::player_packet(0);
        assert_eq!(pl[1], 0x10, "player-LED enable bit");
        assert_eq!(pl[Ds5Feedback::PAD_LIGHTS], 0);
    }
}
