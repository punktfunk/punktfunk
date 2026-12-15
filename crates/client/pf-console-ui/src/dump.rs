//! Test-only: where an ignored dump test writes its frames and how large it draws them.
//!
//! `PF_CONSOLE_DUMP=<dir>` is the folder. `PF_DUMP_SIZE=<W>x<H>` is the surface in pixels and
//! `PF_DUMP_SCALE=<k>` the device pixels per design unit. A test names the size it draws at
//! when `PF_DUMP_SIZE` is unset, and with no scale the shell's rule on the height applies, so
//! a dump with neither variable is the frames it always was. A test whose size is its subject
//! takes [`Dump::fixed`] and ignores both.
//!
//! [`dump_diff`] compares two folders of such frames.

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
