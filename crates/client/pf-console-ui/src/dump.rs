//! Test-only: where an ignored dump test writes its frames and how large it draws them.
//!
//! `PF_CONSOLE_DUMP=<dir>` is the folder. `PF_DUMP_SIZE=<W>x<H>` is the surface in pixels and
//! `PF_DUMP_SCALE=<k>` the device pixels per design unit. A test names the size it draws at
//! when `PF_DUMP_SIZE` is unset, and with no scale the shell's rule on the height applies, so
//! a dump with neither variable is the frames it always was. A test whose size is its subject
//! takes [`Dump::fixed`] and ignores both.

use crate::console::{Insets, Viewport};
use skia_safe::{surfaces, EncodedImageFormat, Surface};

/// The folder, the size and the scale one dump test draws at.
pub(crate) struct Dump {
    dir: String,
    pub(crate) w: i32,
    pub(crate) h: i32,
    /// `None` leaves the scale to the shell's rule on the height.
    pub(crate) scale: Option<f64>,
}

fn out_dir() -> String {
    std::env::var("PF_CONSOLE_DUMP").expect("set PF_CONSOLE_DUMP to an output dir")
}

impl Dump {
    /// Reads the variables; `default` is the size when `PF_DUMP_SIZE` is unset.
    pub(crate) fn from_env(default: (i32, i32)) -> Dump {
        let (w, h) = match std::env::var("PF_DUMP_SIZE") {
            Ok(s) => s
                .split_once('x')
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .unwrap_or_else(|| panic!("PF_DUMP_SIZE is <W>x<H> in pixels, not {s:?}")),
            Err(_) => default,
        };
        let scale = std::env::var("PF_DUMP_SCALE").ok().map(|s| {
            (s.parse::<f64>().ok().filter(|k| *k > 0.0))
                .unwrap_or_else(|| panic!("PF_DUMP_SCALE is a positive number, not {s:?}"))
        });
        Dump {
            dir: out_dir(),
            w,
            h,
            scale,
        }
    }

    /// A dump at `size`, whatever the variables say.
    pub(crate) fn fixed(size: (i32, i32)) -> Dump {
        Dump {
            dir: out_dir(),
            w: size.0,
            h: size.1,
            scale: None,
        }
    }

    /// The viewport a shell draws in: no insets, the set scale or else the shell's own.
    pub(crate) fn viewport(&self) -> Viewport {
        Viewport {
            width: self.w as u32,
            height: self.h as u32,
            insets: Insets::default(),
            scale: self.scale,
        }
    }

    /// The scale of a screen drawn without a shell: the set one or else the shell's rule, which
    /// reads the height (`Shell::render_in`).
    pub(crate) fn k(&self) -> f64 {
        self.scale
            .unwrap_or_else(|| (f64::from(self.h) / 800.0).clamp(0.75, 3.0))
    }

    pub(crate) fn surface(&self) -> Surface {
        surfaces::raster_n32_premul((self.w, self.h)).expect("a raster surface")
    }

    /// Writes `surface` as `<dir>/<name>.png`.
    pub(crate) fn save(&self, surface: &mut Surface, name: &str) {
        let png = (surface.image_snapshot())
            .encode(None, EncodedImageFormat::PNG, 100)
            .unwrap();
        std::fs::write(format!("{}/{name}.png", self.dir), png.as_bytes()).unwrap();
    }
}
