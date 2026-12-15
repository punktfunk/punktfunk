//! The video codec a session speaks, one row per codec.
//!
//! A row states the codec's wire bit, its name, the other names a setting may use for it, the
//! label a person reads and the largest picture side an encoder takes. Every method of [`Codec`]
//! comes from these rows, so a new codec cannot miss one. A bit never changes: it is on the wire.

/// One row per [`Codec`]: variant, wire bit, name, other names, label, per-side limit.
macro_rules! codecs {
    ($(
        $(#[$meta:meta])*
        $variant:ident = $bit:literal, $name:literal, [$($alias:literal),*], $label:literal, $max:literal;
    )*) => {
        /// The video codec a session speaks.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Codec {
            $($(#[$meta])* $variant,)*
        }

        impl Codec {
            /// Every row, in table order.
            pub const ALL: &[Codec] = &[$(Self::$variant),*];

            /// The codec's bit in a codec mask, and its byte where one codec is named.
            pub const fn bit(self) -> u8 {
                match self {
                    $(Self::$variant => $bit,)*
                }
            }

            /// The codec whose bit this is. `None` for a byte that is no row's bit, `0` included.
            pub const fn from_bit(bit: u8) -> Option<Codec> {
                match bit {
                    $($bit => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// The name a codec goes by: the setting and CLI value, and what logs print.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The codec a name or another name of it spells, matched exactly: no trim, no case
            /// fold. `None` on any other text.
            pub fn from_name(s: &str) -> Option<Codec> {
                match s {
                    $($name $(| $alias)* => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// The codec as a person reads it, on an overlay or a status line.
            pub const fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label,)*
                }
            }

            /// Largest encodable picture side, in pixels. H.264 is 4096 (its levels); HEVC and
            /// AV1 levels cap a picture at 35 651 584 samples, not a side below 8704, and
            /// PyroWave has no level, so 8192 is the buffer-math guard for those three. A client
            /// mode beyond it is refused before the encoder opens.
            pub const fn max_dimension(self) -> u32 {
                match self {
                    $(Self::$variant => $max,)*
                }
            }

            /// The names a row takes besides its own.
            #[cfg(test)]
            fn aliases(self) -> &'static [&'static str] {
                match self {
                    $(Self::$variant => &[$($alias),*],)*
                }
            }
        }
    };
}

codecs! {
    H264 = 0x01, "h264", ["avc"], "H.264", 4096;
    H265 = 0x02, "hevc", ["h265"], "HEVC", 8192;
    Av1 = 0x04, "av1", [], "AV1", 8192;
    /// Opt-in wired-LAN intra-only wavelet codec (`design/pyrowave-codec-plan.md`).
    /// Negotiated only via the client's explicit `preferred_codec`, never the
    /// precedence ladder. Only the `pyrowave` backend emits it; every AU is a
    /// keyframe.
    PyroWave = 0x08, "pyrowave", [], "PyroWave", 8192;
}

impl Codec {
    /// A peer's codec byte. A byte this build does not know is HEVC, which every build before
    /// negotiation spoke.
    pub const fn from_peer_bit(bit: u8) -> Codec {
        match Codec::from_bit(bit) {
            Some(codec) => codec,
            None => Codec::H265,
        }
    }
}

/// HEVC: what [`Codec::from_peer_bit`] reads from a peer that names no codec.
impl Default for Codec {
    fn default() -> Codec {
        Codec::H265
    }
}

#[cfg(test)]
mod tests {
    use super::Codec;
    use std::collections::HashSet;

    #[test]
    fn rows_are_unique() {
        let bits: HashSet<u8> = Codec::ALL.iter().map(|c| c.bit()).collect();
        let labels: HashSet<&str> = Codec::ALL.iter().map(|c| c.label()).collect();
        let mut names = HashSet::new();
        for c in Codec::ALL {
            assert_eq!(c.bit().count_ones(), 1, "{c:?} is one bit of a mask");
            for name in std::iter::once(c.as_str()).chain(c.aliases().iter().copied()) {
                assert!(names.insert(name), "{name} names two rows");
                assert_eq!(Codec::from_name(name), Some(*c));
            }
        }
        assert_eq!(bits.len(), Codec::ALL.len());
        assert_eq!(labels.len(), Codec::ALL.len());
    }

    #[test]
    fn names_match_exactly() {
        for name in ["HEVC", " h264", "av1 ", "", "auto"] {
            assert_eq!(Codec::from_name(name), None, "{name:?}");
        }
    }

    #[test]
    fn bits_round_trip() {
        for c in Codec::ALL {
            assert_eq!(Codec::from_bit(c.bit()), Some(*c));
            assert_eq!(Codec::from_peer_bit(c.bit()), *c);
        }
    }

    #[test]
    fn a_peer_byte_no_row_has_is_hevc() {
        for byte in 0..=u8::MAX {
            if Codec::from_bit(byte).is_none() {
                assert_eq!(Codec::from_peer_bit(byte), Codec::H265, "{byte:#04x}");
            }
        }
        assert_eq!(Codec::from_bit(0), None);
    }
}
