//! Colours: the status colours and [`Ink`], the palette's foreground, accent, glass and scrim
//! as one frame uses them, with the three looks it picks from. Holds no size and no drawing;
//! the frame that carries an `Ink` is in `frame.rs`.

use skia_safe::Color4f;

#[cfg(doc)]
use super::frame::Frame;

/// Status red. A warning must not follow the wallpaper.
pub const ERROR: Color4f = Color4f::new(1.0, 0.576, 0.541, 1.0);
pub const ONLINE_GREEN: Color4f = Color4f::new(0.20, 0.84, 0.29, 1.0);
/// A failure toast's mark and a low battery's cell, darker than [`ERROR`]'s text red.
pub(crate) const FAILURE_RED: Color4f = Color4f::new(0.93, 0.31, 0.28, 1.0);

/// A stored `#RRGGBB` accent, opaque; `None` for any other text, so the caller picks the
/// fallback its surface needs.
pub(crate) fn hex_rgb(hex: &str) -> Option<Color4f> {
    let v = (hex.strip_prefix('#'))
        .filter(|h| h.len() == 6)
        .and_then(|h| u32::from_str_radix(h, 16).ok())?;
    let channel = |shift: u32| ((v >> shift) & 0xff) as f32 / 255.0;
    Some(Color4f::new(channel(16), channel(8), channel(0), 1.0))
}

/// Palette-derived fg, accent, glass, and scrim. Pale fields need dark text;
/// a brand-violet wash on a copper field clashes.
#[derive(Clone, Copy, PartialEq)]
pub struct Ink {
    pub(super) fg: Color4f,
    pub(super) accent: Color4f,
    /// Glass at a panel's top and at its foot. The shell draws none; the theme lab's data
    /// (`dump_theme_lab`) carries both for its preview.
    #[allow(dead_code)]
    glass: Color4f,
    #[allow(dead_code)]
    glass_low: Color4f,
    /// A coverless card's face at tint 0 and at tint 1 ([`Frame::card_face`]).
    pub(super) face: [Color4f; 2],
    /// Drop shadow strength against a dark field's.
    pub(super) shadow: f32,
    /// Ground the vignette leans toward (black on dark, white on pale) and how
    /// hard (`a`). Mixing toward white at dark-field strength bleaches chroma.
    pub scrim: Color4f,
}

const BLACK: Color4f = Color4f::new(0.0, 0.0, 0.0, 1.0);
const WHITE: Color4f = Color4f::new(1.0, 1.0, 1.0, 1.0);

/// Dark look, and the fallback before any palette is applied.
pub(super) const DARK_INK: Ink = Ink {
    fg: WHITE,
    // Brand violet, dark-appearance `#8678F5`.
    accent: Color4f::new(0.525, 0.471, 0.961, 1.0),
    glass: Color4f::new(0.086, 0.086, 0.125, 0.62),
    glass_low: Color4f::new(0.086, 0.086, 0.125, 0.62),
    face: [BLACK, Color4f::new(0.525, 0.471, 0.961, 1.0)],
    shadow: 1.0,
    scrim: BLACK,
};

/// A mid-bright field (the brand default): white ink, violet glass clearing toward white at
/// its foot, violet faces deep enough for white titles, an indigo accent (white would hide
/// a switch's knob), and a whisper of vignette.
const VIVID_INK: Ink = Ink {
    fg: WHITE,
    accent: Color4f::new(0.28, 0.20, 0.70, 1.0),
    glass: Color4f::new(0.32, 0.24, 0.42, 0.30),
    glass_low: Color4f::new(1.0, 1.0, 1.0, 0.16),
    face: [
        Color4f::new(0.56, 0.42, 0.93, 1.0),
        Color4f::new(0.40, 0.26, 0.82, 1.0),
    ],
    shadow: 0.55,
    scrim: Color4f::new(0.0, 0.0, 0.0, 0.12),
};

/// A pale field: white frost (0.66 vs dark's 0.62, a bright gradient has less to separate
/// it), a softer shadow, and scrims that lean white. `fg` and `accent` are the palette's.
const PALE_INK: Ink = Ink {
    fg: BLACK,
    accent: BLACK,
    glass: Color4f::new(1.0, 1.0, 1.0, 0.66),
    glass_low: Color4f::new(1.0, 1.0, 1.0, 0.66),
    face: [WHITE, BLACK],
    shadow: 0.40,
    scrim: Color4f::new(1.0, 1.0, 1.0, 0.45),
};

/// A white-ink field whose ground is brighter than this takes [`VIVID_INK`].
const VIVID_GROUND: f64 = 0.3;

/// Rec. 709 luma of the components as given, for picking ink against a ground. Unlike
/// `Rgb::luminance` in pf-client-core it does not linearise first.
pub(crate) fn luma((r, g, b): (f64, f64, f64)) -> f64 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

impl Ink {
    /// Palette ink. Pale fields get near-black fg tinted toward the ground (a
    /// foreign grey reads as a second palette) and white-frost glass.
    pub fn of(p: &crate::palette::Palette) -> Ink {
        let accent = Color4f::new(p.accent.0 as f32, p.accent.1 as f32, p.accent.2 as f32, 1.0);
        if !p.light && luma(p.ground) > VIVID_GROUND {
            return VIVID_INK;
        }
        if !p.light {
            return Ink {
                accent,
                face: [BLACK, accent],
                ..DARK_INK
            };
        }
        let g = p.ground;
        Ink {
            fg: Color4f::new(
                (g.0 * 0.16) as f32,
                (g.1 * 0.14) as f32,
                (g.2 * 0.20) as f32,
                1.0,
            ),
            accent,
            face: [WHITE, accent],
            ..PALE_INK
        }
    }

    /// OS-theme ink. The accent is already lifted by [`crate::os_theme::readable_accent`];
    /// an arbitrary OS colour is not contrast-safe as focus. Fg is the theme's own.
    pub fn of_os(t: &crate::os_theme::OsTheme) -> Ink {
        let c =
            |crate::os_theme::Rgb(r, g, b), a: f32| Color4f::new(r as f32, g as f32, b as f32, a);
        let accent = c(crate::os_theme::readable_accent(t), 1.0);
        if !t.light {
            // Theme field, not brand violet-grey: a panel sits a shade above the ground it covers.
            let glass = c(t.background.mix(t.foreground, 0.10), 0.62);
            return Ink {
                fg: c(t.foreground, 1.0),
                accent,
                glass,
                glass_low: glass,
                face: [BLACK, accent],
                ..DARK_INK
            };
        }
        Ink {
            fg: c(t.foreground, 1.0),
            accent,
            face: [WHITE, accent],
            ..PALE_INK
        }
    }
}

/// `src` composited over an opaque `dst`: the opaque colour a stacked paint shows.
pub(crate) fn over(src: Color4f, dst: Color4f) -> Color4f {
    let m = |s: f32, d: f32| s * src.a + d * (1.0 - src.a);
    Color4f::new(m(src.r, dst.r), m(src.g, dst.g), m(src.b, dst.b), 1.0)
}

/// WCAG contrast of two opaque colours ([`pf_client_core::rgb::contrast`]).
#[cfg(test)]
pub(crate) fn contrast(a: Color4f, b: Color4f) -> f64 {
    use pf_client_core::rgb::Rgb;
    let rgb = |c: Color4f| Rgb(f64::from(c.r), f64::from(c.g), f64::from(c.b));
    pf_client_core::rgb::contrast(rgb(a), rgb(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accent_is_six_hex_digits_after_a_hash() {
        let c = hex_rgb("#ff8000").expect("well formed");
        assert_eq!((c.r, c.g, c.b, c.a), (1.0, 128.0 / 255.0, 0.0, 1.0));
        for bad in ["ff8000", "#ff80", "#ff800000", "#gg8000", ""] {
            assert_eq!(hex_rgb(bad), None, "{bad}");
        }
    }

    /// `cargo test -p pf-console-ui --lib dump_theme_lab -- --ignored` refreshes
    /// `tools/theme-lab/lab-data.json`: the palette table, the inks [`Ink::of`] picks from, and
    /// the field shader around its gradient, which the lab rebuilds from edited stops.
    #[test]
    #[ignore]
    fn dump_theme_lab() {
        use crate::palette::{field_sksl, CELL_RAMP, MESH_COLORS, PALETTES, VIOLET_FIELD};
        use serde_json::json;
        let rgb = |c: (f64, f64, f64)| json!([c.0, c.1, c.2]);
        let c4 = |c: Color4f| json!([c.r, c.g, c.b, c.a]);
        let ink = |i: &Ink| {
            json!({
                "fg": c4(i.fg), "accent": c4(i.accent), "glass": c4(i.glass),
                "glass_low": c4(i.glass_low), "face": [c4(i.face[0]), c4(i.face[1])],
                "shadow": i.shadow, "scrim": c4(i.scrim),
            })
        };
        let palettes: Vec<_> = (PALETTES.iter())
            .map(|p| {
                json!({
                    "id": p.id, "name": (p.name)(), "light": p.light,
                    "stops": p.stops.map(|s| s.iter().map(|c| rgb(*c)).collect::<Vec<_>>()),
                    "ground": rgb(p.ground), "accent": rgb(p.accent),
                })
            })
            .collect();
        let p = &PALETTES[1];
        let stops = p.stops.expect("the second palette has its own ramp");
        let sksl = field_sksl(p.ground, stops);
        let (head, rest) = (sksl.split_once("    float x = clamp(t, 0.0, 1.0) * "))
            .expect("the gradient's first line");
        let tail = &rest[rest
            .find("    f = f * f * (3.0")
            .expect("the gradient's blend")..];
        let data = json!({
            "palettes": palettes,
            "violet_field": VIOLET_FIELD.iter().map(|c| rgb(*c)).collect::<Vec<_>>(),
            "vivid_ground": VIVID_GROUND,
            // The palette gate's inputs (`palette.rs` tests): it samples this mesh, not the field.
            "cell_ramp": CELL_RAMP,
            "mesh_colors": MESH_COLORS.iter().map(|c| rgb(*c)).collect::<Vec<_>>(),
            "inks": { "dark": ink(&DARK_INK), "vivid": ink(&VIVID_INK), "pale": ink(&PALE_INK) },
            "sksl": { "head": head, "tail": tail },
            "check": {
                "ground": rgb(p.ground),
                "stops": stops.iter().map(|c| rgb(*c)).collect::<Vec<_>>(),
                "sksl": sksl,
            },
        });
        let out = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../tools/theme-lab/lab-data.json"
        );
        std::fs::write(out, serde_json::to_string_pretty(&data).unwrap() + "\n").unwrap();
    }
}
