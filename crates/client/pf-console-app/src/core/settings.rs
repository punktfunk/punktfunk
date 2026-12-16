//! The consoles' typed view of the shared settings document (`pf_client_core::trust::Settings`),
//! the one settings type a console stores and edits. A row only one console has lives in `extra`
//! under that console's prefix, and that console reads it itself.

use std::sync::OnceLock;

use pf_client_core::trust::Settings;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::quic::Codec;

use crate::core::model::{CodecPref, GamepadType};

/// A codec pick as punktfunk's wire name, and back.
fn shared_codec(c: CodecPref) -> &'static str {
    match c {
        CodecPref::Auto => "auto",
        CodecPref::PyroWave => "pyrowave",
        CodecPref::H264 => "h264",
        CodecPref::Hevc => "hevc",
        CodecPref::Av1 => "av1",
    }
}

/// A stored codec name, or another name of the codec (`"avc"`, `"h265"`). Any other text is auto.
fn local_codec(name: &str) -> CodecPref {
    Codec::from_name(name).map_or(CodecPref::Auto, CodecPref::from)
}

/// The typed reads and writes a console makes on the shared document.
pub trait ConsoleSettings {
    fn codec_pref(&self) -> CodecPref;
    fn set_codec_pref(&mut self, codec: CodecPref);
    fn gamepad_type(&self) -> GamepadType;
    fn set_gamepad_type(&mut self, kind: GamepadType);
    /// Normalise the codec and the audio channels to what this device presents (`core::caps`).
    /// Called on load and on every launch's resolved settings, so a profile override cannot put
    /// an unpresentable pick on the wire. HDR stays as the player set it: the display can change
    /// between launches, and a session asks for HDR only when the caps carry it.
    fn clamp_to_caps(&mut self);
}

impl ConsoleSettings for Settings {
    fn codec_pref(&self) -> CodecPref {
        local_codec(&self.codec)
    }

    fn set_codec_pref(&mut self, codec: CodecPref) {
        self.codec = shared_codec(codec).to_string();
    }

    fn gamepad_type(&self) -> GamepadType {
        GamepadPref::from_name(&self.gamepad)
            .and_then(GamepadType::from_core)
            .unwrap_or_default()
    }

    fn set_gamepad_type(&mut self, kind: GamepadType) {
        self.gamepad = kind.to_core().as_str().to_string();
    }

    fn clamp_to_caps(&mut self) {
        let caps = crate::core::caps::video_caps();
        let codecs = caps.codec_prefs();
        let codec = self.codec_pref();
        if !codecs.contains(&codec) {
            if let Some(&first) = codecs.first() {
                tracing::info!("settings: {codec:?} isn't decodable here — using {first:?}");
                self.set_codec_pref(first);
            }
        }
        if self.audio_channels > caps.max_channels {
            tracing::info!(
                "settings: {} audio channels is more than this device plays ({}) — clamping",
                self.audio_channels,
                caps.max_channels,
            );
            self.audio_channels = caps.max_channels;
        }
    }
}

static DEFAULTS: OnceLock<Settings> = OnceLock::new();

/// Publishes the document a fresh install starts from. `services::paths::install` calls this.
pub(crate) fn install_defaults(defaults: Settings) {
    if DEFAULTS.set(defaults).is_err() {
        tracing::warn!("default settings already installed — ignoring");
    }
}

/// The document a fresh install starts from: the client's, else the shared defaults.
pub fn default_document() -> Settings {
    DEFAULTS.get().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_round_trip_through_the_shared_names() {
        let mut s = default_document();
        for codec in [CodecPref::PyroWave, CodecPref::Hevc, CodecPref::Av1] {
            s.set_codec_pref(codec);
            s.set_gamepad_type(GamepadType::JoyConPair);
            let back: Settings = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
            assert_eq!(back.codec_pref(), codec);
            assert_eq!(back.gamepad_type(), GamepadType::JoyConPair);
        }
        s.set_codec_pref(CodecPref::PyroWave);
        assert_eq!(s.codec, "pyrowave");
    }

    #[test]
    fn another_name_reads_as_its_codec() {
        let mut s = default_document();
        for (name, codec) in [
            ("avc", CodecPref::H264),
            ("h265", CodecPref::Hevc),
            ("x", CodecPref::Auto),
        ] {
            s.codec = name.into();
            assert_eq!(s.codec_pref(), codec, "{name}");
        }
    }

    /// The lib's tests install nothing, so every codec and eight channels are presentable.
    #[test]
    fn clamp_keeps_hdr_and_surround() {
        let mut s = default_document();
        s.hdr_enabled = true;
        s.audio_channels = 8;
        s.codec = "av1".into();
        s.clamp_to_caps();
        assert!(s.hdr_enabled);
        assert_eq!(s.audio_channels, 8);
        assert_eq!(s.codec_pref(), CodecPref::Av1);
    }
}
