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

/// The sample format a playback device is opened in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceFormat {
    Float,
    Pcm16,
    /// Three packed bytes. API 31.
    Pcm24,
    /// API 31.
    Pcm32,
}

impl DeviceFormat {
    /// `AAUDIO_FORMAT_*`.
    #[cfg(target_os = "android")]
    pub(crate) fn aaudio(self) -> i32 {
        match self {
            DeviceFormat::Pcm16 => 1,
            DeviceFormat::Float => 2,
            DeviceFormat::Pcm24 => 3,
            DeviceFormat::Pcm32 => 4,
        }
    }

    /// `AudioFormat.ENCODING_PCM_*`.
    #[cfg(target_os = "android")]
    pub(crate) fn java_encoding(self) -> i32 {
        match self {
            DeviceFormat::Pcm16 => 2,
            DeviceFormat::Float => 4,
            DeviceFormat::Pcm24 => 21,
            DeviceFormat::Pcm32 => 22,
        }
    }

    pub(crate) fn bytes(self) -> usize {
        match self {
            DeviceFormat::Pcm16 => 2,
            DeviceFormat::Pcm24 => 3,
            DeviceFormat::Float | DeviceFormat::Pcm32 => 4,
        }
    }

    /// Interleaved f32 as this format's bytes, clamped to full scale. A 24-bit wire comes out
    /// with the codes the host sent, in the top three bytes on 32-bit.
    pub(crate) fn write(self, from: &[f32], to: &mut [u8]) {
        for (out, s) in to.chunks_exact_mut(self.bytes()).zip(from) {
            match self {
                DeviceFormat::Float => out.copy_from_slice(&s.to_ne_bytes()),
                DeviceFormat::Pcm16 => out.copy_from_slice(&code16(*s).to_ne_bytes()),
                DeviceFormat::Pcm24 => out.copy_from_slice(&code24(*s).to_le_bytes()[..3]),
                DeviceFormat::Pcm32 => out.copy_from_slice(&(code24(*s) << 8).to_ne_bytes()),
            }
        }
    }
}

/// The format surround opens in. `direct` asks the device whether it plays the layout on a
/// multichannel output in that format.
///
/// Android hands out that output only on an exact format match, and sends every other stream
/// through its stereo mixer, which gets float. A wire deeper than 16 bits takes a format that
/// holds all its bits where the output lists one, else 16-bit.
pub(crate) fn surround_format(bits: u8, direct: impl Fn(DeviceFormat) -> bool) -> DeviceFormat {
    use DeviceFormat::{Float, Pcm16, Pcm24, Pcm32};
    let wanted: &[DeviceFormat] = if bits > 16 {
        &[Float, Pcm32, Pcm24, Pcm16]
    } else {
        &[Pcm16]
    };
    wanted.iter().copied().find(|&f| direct(f)).unwrap_or(Float)
}

/// One sample as a 16-bit code; the cast saturates.
pub(crate) fn code16(s: f32) -> i16 {
    (s * 32_768.0).round() as i16
}

/// One sample as a 24-bit code, on the scale core's `pcm::to_f32` unpacks the wire with.
fn code24(s: f32) -> i32 {
    (s * 8_388_607.0).round().clamp(-8_388_607.0, 8_388_607.0) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_keeps_the_wires_depth_where_the_output_lists_it() {
        use DeviceFormat::{Float, Pcm16, Pcm24, Pcm32};
        // (wire bits, what the multichannel output lists, opens as)
        let cases: &[(u8, &[DeviceFormat], DeviceFormat)] = &[
            (24, &[Pcm16, Pcm24, Pcm32, Float], Float),
            (24, &[Pcm16, Float], Float),
            (24, &[Pcm16, Pcm24, Pcm32], Pcm32),
            (24, &[Pcm16, Pcm24], Pcm24),
            (24, &[Pcm16], Pcm16),
            (24, &[], Float),
            (16, &[Pcm16, Pcm24, Pcm32, Float], Pcm16),
            (16, &[Pcm24, Pcm32], Float),
            (16, &[Float], Float),
            (16, &[], Float),
        ];
        for (bits, listed, want) in cases {
            let got = surround_format(*bits, |f| listed.contains(&f));
            assert_eq!(got, *want, "{bits}-bit wire, {listed:?}");
        }
    }

    #[test]
    fn pcm16_covers_full_scale_and_clamps_past_it() {
        let codes = [0.0, 0.5, -1.0, 1.0, 1.7].map(code16);
        assert_eq!(codes, [0, 16_384, i16::MIN, i16::MAX, i16::MAX]);
    }

    /// Lossless stays lossless: the device gets the 24-bit codes the host sent.
    #[test]
    fn a_24_bit_wire_reaches_the_device_bit_for_bit() {
        let codes = [
            0i32, 1, -1, 4_660, -5_592_405, 8_388_606, 8_388_607, -8_388_607,
        ];
        let wire: Vec<u8> = codes
            .iter()
            .flat_map(|c| c.to_le_bytes()[..3].to_vec())
            .collect();
        let mut samples = Vec::new();
        punktfunk_core::audio::pcm::to_f32(&wire, 24, &mut samples).unwrap();

        let mut packed = vec![0u8; wire.len()];
        DeviceFormat::Pcm24.write(&samples, &mut packed);
        assert_eq!(packed, wire);

        let mut wide = vec![0u8; codes.len() * 4];
        DeviceFormat::Pcm32.write(&samples, &mut wide);
        let wide: Vec<i32> = wide
            .chunks_exact(4)
            .map(|b| i32::from_ne_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(wide, codes.map(|c| c << 8));

        let mut loud = [0u8; 4];
        DeviceFormat::Pcm32.write(&[1.7], &mut loud);
        assert_eq!(i32::from_ne_bytes(loud), 8_388_607 << 8);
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
