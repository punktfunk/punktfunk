//! Test-only: where an ignored dump test writes its frames and how large it draws them.
//!
//! `PF_CONSOLE_DUMP=<dir>` is the folder. `PF_DUMP_SIZE=<W>x<H>` is the surface in pixels and
//! `PF_DUMP_SCALE=<k>` the device pixels per design unit. A test names the size it draws at
//! when `PF_DUMP_SIZE` is unset, and with no scale the shell's rule on the height applies, so
//! a dump with neither variable is the frames it always was. A test whose size is its subject
//! takes [`Dump::fixed`] and ignores both.
//!
//! `PF_DUMP_LANG=<code>` (en, de, es, fr, it, pt-BR) draws every message in that language. It
//! sets the process's language, so a test gets it by taking [`Dump::from_env`] or
//! [`Dump::fixed`] and does nothing else. `PF_DUMP_GROUND=<palette>` (paper, sky) draws on that background:
//! a test that builds a shell calls [`Dump::ground`] on the shell's settings before its first
//! frame. A test with no shell chooses its ground by [`Dump::ground_id`].
//!
//! [`Dump::probe`] writes nothing: a guard walks a dump's scenes with it and reads the lines
//! the walk said ([`said`]). [`dump_diff`] compares two folders of such frames.

use crate::console::{Insets, Viewport};
use skia_safe::{surfaces, EncodedImageFormat, Surface};

/// The folder, the size and the scale one dump test draws at.
pub(crate) struct Dump {
    /// `None`: a probe, which writes no file.
    dir: Option<String>,
    pub(crate) w: i32,
    pub(crate) h: i32,
    /// `None` leaves the scale to the shell's rule on the height.
    pub(crate) scale: Option<f64>,
    /// How far in the safe area starts on each side, px. A test sets it.
    pub(crate) insets: Insets,
    /// `PF_DUMP_GROUND`: the palette that the frames stand on.
    ground: Option<&'static str>,
    /// The surface keeps no pixels: a walk that reads only plates and text.
    blind: bool,
}

fn out_dir() -> String {
    std::env::var("PF_CONSOLE_DUMP").expect("set PF_CONSOLE_DUMP to an output dir")
}

/// Reads `PF_DUMP_LANG` into the process's language, and the palette of `PF_DUMP_GROUND`.
fn look() -> Option<&'static str> {
    if let Ok(tag) = std::env::var("PF_DUMP_LANG") {
        let said = pf_l10n::set_languages(&[tag.as_str()]);
        assert!(
            said.eq_ignore_ascii_case(&tag),
            "PF_DUMP_LANG is a shipped language such as en, de, es, fr, it or pt-BR, not {tag:?}"
        );
    }
    let id = std::env::var("PF_DUMP_GROUND").ok()?;
    let palette = crate::palette::PALETTES.iter().find(|p| p.id == id);
    Some(palette.unwrap_or_else(|| panic!("no palette is {id:?}")).id)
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
            dir: Some(out_dir()),
            w,
            h,
            scale,
            insets: Insets::default(),
            ground: look(),
            blind: false,
        }
    }

    /// A dump at `size` and `scale` that reads no variable and writes no file.
    pub(crate) fn probe(size: (i32, i32), scale: Option<f64>) -> Dump {
        Dump {
            dir: None,
            w: size.0,
            h: size.1,
            scale,
            insets: Insets::default(),
            ground: None,
            blind: false,
        }
    }

    /// A probe whose surface keeps no pixels: the frame's plates, clips and text are all its
    /// walk reads, and nothing is rastered.
    pub(crate) fn blind(size: (i32, i32), scale: Option<f64>) -> Dump {
        Dump {
            blind: true,
            ..Dump::probe(size, scale)
        }
    }

    /// The same look on a surface that keeps no pixels, for the frames before the one that is written.
    pub(crate) fn unseen(&self) -> Dump {
        Dump {
            dir: None,
            blind: true,
            ..*self
        }
    }

    /// A dump at `size`, whatever the variables say.
    pub(crate) fn fixed(size: (i32, i32)) -> Dump {
        Dump {
            dir: Some(out_dir()),
            w: size.0,
            h: size.1,
            scale: None,
            insets: Insets::default(),
            ground: look(),
            blind: false,
        }
    }

    /// The palette id a frame stands on: that of `PF_DUMP_GROUND`, else
    /// `dark`, the id the test would use without the switch.
    pub(crate) fn ground_id(&self, dark: &'static str) -> &'static str {
        self.ground.unwrap_or(dark)
    }

    /// Puts a shell's settings on the background of `PF_DUMP_GROUND`, and leaves
    /// them alone otherwise.
    pub(crate) fn ground(&self, settings: &mut pf_client_core::trust::Settings) {
        if let Some(id) = self.ground {
            settings.ui_palette = id.into();
        }
    }

    /// The viewport a shell draws in: the set scale or else the shell's own.
    pub(crate) fn viewport(&self) -> Viewport {
        Viewport {
            width: self.w as u32,
            height: self.h as u32,
            insets: self.insets,
            scale: self.scale,
        }
    }

    /// The scale of a screen drawn without a shell: the set one or else the shell's rule, which
    /// reads the height (`Shell::render_in`).
    pub(crate) fn k(&self) -> f64 {
        self.scale
            .unwrap_or_else(|| crate::theme::scale_for(f64::from(self.h)))
    }

    pub(crate) fn surface(&self) -> Surface {
        if self.blind {
            return surfaces::null((self.w, self.h)).expect("a surface with no pixels");
        }
        surfaces::raster_n32_premul((self.w, self.h)).expect("a raster surface")
    }

    /// Writes `surface` as `<dir>/<name>.png`, and says a `dump:` line for each focus plate of
    /// the frame that its clip or the canvas cuts.
    pub(crate) fn save(&self, surface: &mut Surface, name: &str) {
        if let Some(dir) = &self.dir {
            let png = (surface.image_snapshot())
                .encode(None, EncodedImageFormat::PNG, 100)
                .unwrap();
            std::fs::write(format!("{dir}/{name}.png"), png.as_bytes()).unwrap();
        }
        for d in crate::render::cut_plates() {
            let (p, c) = (d.plate, d.clip);
            say(format!(
                "dump: {name} at {}x{}: focus plate cut, plate {:?} px, clip {:?} px",
                self.w,
                self.h,
                (p.left, p.top, p.right, p.bottom),
                (c.left, c.top, c.right, c.bottom),
            ));
        }
    }
}

thread_local! {
    /// The `dump:` lines said on this thread since [`said`] last took them.
    static SAID: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Prints `line` and keeps it for [`said`].
pub(crate) fn say(line: String) {
    println!("{line}");
    SAID.with_borrow_mut(|all| all.push(line));
}

/// The lines [`say`] printed on this thread since the last call.
pub(crate) fn said() -> Vec<String> {
    SAID.with_borrow_mut(std::mem::take)
}

/// A frame decoded to straight RGBA, 4 bytes a pixel.
fn decode(path: &std::path::Path) -> Option<((i32, i32), Vec<u8>)> {
    use skia_safe::{AlphaType, ColorType, Data, Image, ImageInfo};
    let data = Data::new_copy(&std::fs::read(path).ok()?);
    let image = Image::from_encoded(data)?;
    let size = image.dimensions();
    let info = ImageInfo::new(size, ColorType::RGBA8888, AlphaType::Unpremul, None);
    let mut bytes = vec![0u8; info.compute_min_byte_size()];
    let read = image.read_pixels(
        &info,
        &mut bytes,
        info.min_row_bytes(),
        (0, 0),
        skia_safe::image::CachingHint::Disallow,
    );
    read.then_some(((size.width, size.height), bytes))
}

/// Pixels that differ and the largest channel difference (0-255) between two decoded frames of
/// one size.
fn differ(a: &[u8], b: &[u8]) -> (usize, u8) {
    let (mut pixels, mut largest) = (0, 0);
    for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let d = (pa.iter().zip(pb)).map(|(x, y)| x.abs_diff(*y)).max();
        if let Some(d @ 1..) = d {
            pixels += 1;
            largest = largest.max(d);
        }
    }
    (pixels, largest)
}

fn pngs(dir: &std::path::Path) -> std::collections::BTreeSet<String> {
    let found = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    (found.filter_map(Result::ok))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".png"))
        .collect()
}

/// `PF_DUMP_A=<dir> PF_DUMP_B=<dir> cargo test -p pf-console-ui --lib -- --ignored --nocapture
/// dump_diff`. One line per frame in either folder, `dump-diff <name>: <verdict>`: `equal`,
/// `<n> pixels differ, largest channel difference <d>`, `only in A`, `only in B`, `size <WxH>
/// against <WxH>` or `does not decode`. `scripts/console-dump-diff.sh` runs it over every size.
/// Without both variables it says so and passes, so `--ignored dump` still runs the others.
#[test]
#[ignore]
fn dump_diff() {
    let dir = |var: &str| std::env::var_os(var).map(std::path::PathBuf::from);
    let (Some(a), Some(b)) = (dir("PF_DUMP_A"), dir("PF_DUMP_B")) else {
        println!("nothing to compare: set PF_DUMP_A and PF_DUMP_B to two dump folders");
        return;
    };
    let (in_a, in_b) = (pngs(&a), pngs(&b));
    for name in in_a.union(&in_b) {
        let verdict = match (in_a.contains(name), in_b.contains(name)) {
            (true, false) => "only in A".to_string(),
            (false, true) => "only in B".to_string(),
            _ => match (decode(&a.join(name)), decode(&b.join(name))) {
                (Some((sa, pa)), Some((sb, pb))) if sa == sb => match differ(&pa, &pb) {
                    (0, _) => "equal".to_string(),
                    (n, d) => format!("{n} pixels differ, largest channel difference {d}"),
                },
                (Some((sa, _)), Some((sb, _))) => {
                    format!("size {}x{} against {}x{}", sa.0, sa.1, sb.0, sb.1)
                }
                _ => "does not decode".to_string(),
            },
        };
        println!("dump-diff {name}: {verdict}");
    }
}

/// The count and the largest step are the pixels' own, not the bytes'.
#[test]
fn a_one_channel_step_is_one_pixel_and_that_step() {
    let a = [10, 20, 30, 255, 1, 2, 3, 255];
    assert_eq!(differ(&a, &a), (0, 0));
    let b = [10, 20, 34, 255, 1, 2, 3, 255];
    assert_eq!(differ(&a, &b), (1, 4));
}
