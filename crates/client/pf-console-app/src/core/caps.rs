//! What this device decodes and presents: one fact, read by everything that must agree about it.
//! `session::connect` advertises from it; `Settings::clamp_to_caps` normalises stored documents
//! to it. The client installs it once at startup (`services::paths::install`); unset reads as
//! every codec, HDR and eight channels, so nothing is clamped.
use std::sync::OnceLock;

use crate::core::model::CodecPref;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoCaps {
    /// GPU wavelet decode on the shared device (`pf-client-video`).
    pub pyrowave: bool,
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
    /// Main10 HEVC decodes and presents.
    pub ten_bit: bool,
    /// The display shows HDR10, so a session asks for PQ and scans it out as HDR10. Off on a
    /// display that reports no BT.2020 PQ; a session then asks for SDR.
    pub hdr: bool,
    /// Widest layout the audio output plays.
    pub max_channels: u8,
    /// The platform's media pipeline can also play the stream's audio, beside the software
    /// route every device has.
    pub audio_plane: bool,
}

impl VideoCaps {
    /// The Switch's decode lane: 8-bit H.264 and HEVC, SDR, stereo.
    pub const SWITCH: Self = Self {
        pyrowave: false,
        h264: true,
        hevc: true,
        av1: false,
        ten_bit: false,
        hdr: false,
        max_channels: 2,
        audio_plane: false,
    };

    /// The PS5 with both lanes up.
    pub const PS5: Self = Self {
        pyrowave: true,
        h264: true,
        hevc: true,
        av1: false,
        ten_bit: true,
        hdr: true,
        max_channels: 8,
        audio_plane: false,
    };

    /// A webOS 5 or later TV: H.264, HEVC and AV1, HDR, and an audio plane.
    pub const FULL: Self = Self {
        pyrowave: false,
        h264: true,
        hevc: true,
        av1: true,
        ten_bit: true,
        hdr: true,
        max_channels: 8,
        audio_plane: true,
    };

    /// A webOS 3.5 to 4.x TV: H.264 only, SDR, stereo.
    pub const H264_SDR: Self = Self {
        pyrowave: false,
        h264: true,
        hevc: false,
        av1: false,
        ten_bit: false,
        hdr: false,
        max_channels: 2,
        audio_plane: false,
    };

    const UNSET: Self = Self {
        pyrowave: true,
        av1: true,
        ..Self::PS5
    };

    /// The codec preferences worth offering, in display order. The one place the set is
    /// spelled, so the stored-document clamp and the advertised wire set agree. Automatic leads
    /// when the host has two of H.264, HEVC and AV1 to choose from; with one, it would pick that.
    pub fn codec_prefs(self) -> Vec<CodecPref> {
        let ladder = [
            (self.h264, CodecPref::H264),
            (self.hevc, CodecPref::Hevc),
            (self.av1, CodecPref::Av1),
        ];
        let mut prefs = Vec::with_capacity(5);
        if ladder.iter().filter(|(on, _)| *on).count() >= 2 {
            prefs.push(CodecPref::Auto);
        }
        if self.pyrowave {
            prefs.push(CodecPref::PyroWave);
        }
        prefs.extend(ladder.iter().filter(|(on, _)| *on).map(|&(_, c)| c));
        prefs
    }
}

static INSTALLED: OnceLock<VideoCaps> = OnceLock::new();

/// Publishes the platform's caps. `services::paths::install` calls this.
pub(crate) fn install(caps: VideoCaps) {
    if INSTALLED.set(caps).is_err() {
        tracing::warn!("video caps already installed — ignoring {caps:?}");
    } else {
        tracing::info!("video caps: {caps:?}");
    }
}

pub fn video_caps() -> VideoCaps {
    INSTALLED.get().copied().unwrap_or(VideoCaps::UNSET)
}

#[cfg(test)]
mod tests {
    use super::*;
    use CodecPref::{Auto, Av1, Hevc, PyroWave, H264};

    /// Each device offers the list it offered before the clients shared this rule.
    #[test]
    fn each_device_offers_its_own_codecs() {
        let pyrowave_only = VideoCaps {
            h264: false,
            hevc: false,
            ..VideoCaps::PS5
        };
        assert_eq!(pyrowave_only.codec_prefs(), [PyroWave]);
        assert_eq!(VideoCaps::PS5.codec_prefs(), [Auto, PyroWave, H264, Hevc]);
        let switch_pyrowave = VideoCaps {
            pyrowave: true,
            ..VideoCaps::SWITCH
        };
        assert_eq!(switch_pyrowave.codec_prefs(), [Auto, PyroWave, H264, Hevc]);
        assert_eq!(VideoCaps::SWITCH.codec_prefs(), [Auto, H264, Hevc]);
        assert_eq!(VideoCaps::FULL.codec_prefs(), [Auto, H264, Hevc, Av1]);
        assert_eq!(VideoCaps::H264_SDR.codec_prefs(), [H264]);
    }
}
