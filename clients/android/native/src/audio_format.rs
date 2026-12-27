//! AAudio and `AudioTrack` arithmetic, split out of the device-only [`crate::audio`] so its tests
//! run on the host build. The session's resolved format is core's
//! [`PlaneFormat`](punktfunk_core::audio::plane::PlaneFormat).

/// Interleaved samples in one AAudio callback, or `None` for a length no buffer can hold.
pub(crate) fn callback_sample_count(num_frames: i32, channels: usize) -> Option<usize> {
    let frames = usize::try_from(num_frames)
        .ok()
        .filter(|&frames| frames > 0)?;
    frames.checked_mul(channels).filter(|&samples| samples > 0)
}

/// `AudioFormat.CHANNEL_OUT_*` for the wire layout: the native speaker mask shifted left by two.
pub(crate) fn java_channel_mask(channels: u8) -> i32 {
    (punktfunk_core::audio::wasapi_channel_mask(channels) << 2) as i32
}

/// Whether surround opens as 16-bit PCM instead of float. `direct(pcm16)` asks the device whether
/// it plays the layout on a multichannel output in that format.
///
/// Android hands out that output only on an exact format match, and sends every other stream
/// through its stereo mixer. HDMI drivers list 16-bit, few list float. A wire deeper than 16 bits
/// keeps float where the device takes it.
pub(crate) fn surround_is_pcm16(bits: u8, direct: impl Fn(bool) -> bool) -> bool {
    direct(true) && !(bits > 16 && direct(false))
}

/// Interleaved f32 as 16-bit codes, clamped to full scale.
pub(crate) fn write_pcm16(from: &[f32], to: &mut [i16]) {
    for (out, s) in to.iter_mut().zip(from) {
        *out = (s * 32_768.0).round() as i16; // a float cast saturates
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_is_16_bit_only_where_that_reaches_a_multichannel_output() {
        // (wire bits, device takes 16-bit, device takes float, opens as 16-bit)
        for (bits, pcm16, float, want) in [
            (16, true, false, true),
            (16, true, true, true),
            (16, false, true, false),
            (16, false, false, false),
            (24, true, false, true),
            (24, true, true, false),
        ] {
            let got = surround_is_pcm16(bits, |is16| if is16 { pcm16 } else { float });
            assert_eq!(got, want, "{bits}-bit, pcm16={pcm16} float={float}");
        }
    }

    #[test]
    fn pcm16_covers_full_scale_and_clamps_past_it() {
        let mut out = [1i16; 5];
        write_pcm16(&[0.0, 0.5, -1.0, 1.0, 1.7], &mut out);
        assert_eq!(out, [0, 16_384, i16::MIN, i16::MAX, i16::MAX]);
    }

    #[test]
    fn callback_lengths_reject_nonpositive_and_overflowing_inputs() {
        assert_eq!(callback_sample_count(128, 2), Some(256));
        assert_eq!(callback_sample_count(0, 2), None);
        assert_eq!(callback_sample_count(-1, 2), None);
        assert_eq!(callback_sample_count(1, 0), None);
        assert_eq!(callback_sample_count(i32::MAX, usize::MAX), None);
    }

    #[test]
    fn java_masks_are_the_published_layouts() {
        assert_eq!(java_channel_mask(2), 0xC); // CHANNEL_OUT_STEREO
        assert_eq!(java_channel_mask(6), 0xFC); // CHANNEL_OUT_5POINT1
        assert_eq!(java_channel_mask(8), 0x18FC); // CHANNEL_OUT_7POINT1_SURROUND
    }
}
