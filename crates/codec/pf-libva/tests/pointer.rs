//! The pointer as a second layer of the conversion. A picture with a pointer must read as the
//! same picture with the pointer painted in by the CPU, at both depths, on odd positions and cut
//! at every edge. A driver that does not blend is left alone: there the session draws none.
//!
//! Ignored: needs a VAAPI device.

#![cfg(target_os = "linux")]

use std::time::Instant;

use pf_libva::vpp::blends_pointer;
use pf_libva::vpp::Vpp;
use pf_libva::Display;
use pf_libva::Libva;
use pf_libva::VaSurfaceId;
use pf_vaapi::drm::VA_FOURCC_NV12;
use pf_vaapi::drm::VA_FOURCC_P010;
use pf_vaapi::hevc::COLOUR_BT2020_PQ;
use pf_vaapi::hevc::COLOUR_BT709;
use pf_vaapi::vpp::VA_FOURCC_BGRA;
use pf_vaapi::vpp::VA_FOURCC_X2R10G10B10;
use pf_vaapi::vpp::VA_RT_FORMAT_RGB32;
use pf_vaapi::vpp::VA_RT_FORMAT_RGB32_10;
use pf_vaapi::vpp::VA_RT_FORMAT_YUV420;
use pf_vaapi::vpp::VA_RT_FORMAT_YUV420_10;

const W: usize = 640;
const H: usize = 480;
const SIDE: usize = 64;
/// Ten bit, the colour triple and full range, of every session shape.
const SHAPES: [(bool, [u8; 3], bool); 5] = [
    (false, COLOUR_BT709, true),
    (false, COLOUR_BT709, false),
    (true, COLOUR_BT709, true),
    (true, COLOUR_BT2020_PQ, true),
    (true, COLOUR_BT2020_PQ, false),
];

fn display() -> Display {
    Display::open(Libva::load().expect("libva")).expect("a VAAPI display")
}

/// A pointer in source pixels: its place, its size and its straight-alpha RGBA.
struct Pointer {
    at: (i32, i32),
    size: (usize, usize),
    rgba: Vec<u8>,
}

/// Red, clear white, half white and a quarter of black, one per quadrant.
fn four_cells(at: (i32, i32), size: (usize, usize)) -> Pointer {
    let cells = [
        [255, 0, 0, 255],
        [255, 255, 255, 0],
        [255, 255, 255, 128],
        [0, 0, 0, 64],
    ];
    let rgba = (0..size.0 * size.1)
        .flat_map(|i| {
            let (x, y) = (i % size.0, i / size.0);
            cells[usize::from(x >= size.0 / 2) + 2 * usize::from(y >= size.1 / 2)]
        })
        .collect();
    Pointer { at, size, rgba }
}

/// A desktop of soft colours, RGB.
fn desktop(w: usize, h: usize) -> Vec<[u8; 3]> {
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            [
                40 + (x * 150 / w) as u8,
                90 + (y * 100 / h) as u8,
                200 - (x * 90 / w) as u8,
            ]
        })
        .collect()
}

/// `picture` with `p` painted in.
fn painted(picture: &[[u8; 3]], w: usize, h: usize, p: &Pointer) -> Vec<[u8; 3]> {
    let mut out = picture.to_vec();
    for (i, px) in p.rgba.chunks_exact(4).enumerate() {
        let x = p.at.0 + (i % p.size.0) as i32;
        let y = p.at.1 + (i / p.size.0) as i32;
        if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
            let (alpha, under) = (u32::from(px[3]), &mut out[y as usize * w + x as usize]);
            for (u, &c) in under.iter_mut().zip(px) {
                *u = ((u32::from(c) * alpha + u32::from(*u) * (255 - alpha) + 127) / 255) as u8;
            }
        }
    }
    out
}

/// A packed RGB source and the surface a session converts it into.
struct Rig<'d> {
    display: &'d Display,
    vpp: Vpp,
    source: VaSurfaceId,
    size: (usize, usize),
    target: VaSurfaceId,
    ten_bit: bool,
    colour: [u8; 3],
}

impl<'d> Rig<'d> {
    /// `None` on a driver that does not blend at this shape.
    fn new(
        display: &'d Display,
        (w, h): (usize, usize),
        out: (usize, usize),
        (ten_bit, colour, full_range): (bool, [u8; 3], bool),
    ) -> Option<Self> {
        if !blends_pointer(display, ten_bit, colour).expect("the proof runs") {
            println!("no pointer blend at ten_bit={ten_bit} {colour:?}: skipped");
            return None;
        }
        let (rgb, rgb_fourcc, yuv, yuv_fourcc) = if ten_bit {
            (
                VA_RT_FORMAT_RGB32_10,
                VA_FOURCC_X2R10G10B10,
                VA_RT_FORMAT_YUV420_10,
                VA_FOURCC_P010,
            )
        } else {
            (
                VA_RT_FORMAT_RGB32,
                VA_FOURCC_BGRA,
                VA_RT_FORMAT_YUV420,
                VA_FOURCC_NV12,
            )
        };
        let surface = |rt, fourcc, (w, h): (usize, usize)| {
            display
                .create_surface(rt, Some(fourcc), w as u32, h as u32)
                .expect("a surface")
        };
        Some(Self {
            display,
            vpp: Vpp::new(display, out.0 as u32, out.1 as u32, full_range).expect("VideoProc"),
            source: surface(rgb, rgb_fourcc, (w, h)),
            size: (w, h),
            target: surface(yuv, yuv_fourcc, out),
            ten_bit,
            colour,
        })
    }

    fn show(&mut self, picture: &[[u8; 3]]) {
        let bytes: Vec<u8> = picture
            .iter()
            .flat_map(|&[r, g, b]| {
                if self.ten_bit {
                    let [r, g, b] = [r, g, b].map(|c| u32::from(c) << 2 | u32::from(c) >> 6);
                    (3 << 30 | r << 20 | g << 10 | b).to_le_bytes()
                } else {
                    [b, g, r, 255]
                }
            })
            .collect();
        self.display
            .write_packed(self.source, &bytes, self.size.0 * 4)
            .expect("upload the picture");
    }

    fn point(&mut self, p: &Pointer) {
        let size = (p.size.0 as u32, p.size.1 as u32);
        self.vpp
            .upload_pointer(self.display, &p.rgba, size)
            .expect("upload the pointer");
        self.vpp.pointer_at = Some(p.at);
    }

    /// Convert and read back: luma, then interleaved chroma, in eighths of an 8-bit code.
    fn convert(&self) -> Planes {
        let size = (self.size.0 as u32, self.size.1 as u32);
        self.vpp
            .convert(
                self.display,
                self.source,
                size,
                true,
                self.colour,
                self.target,
            )
            .expect("convert");
        read(self.display, self.target, self.ten_bit)
    }

    fn close(self) {
        self.display.destroy_surface(self.source);
        self.display.destroy_surface(self.target);
        self.vpp.destroy(self.display);
    }
}

type Planes = [Vec<i32>; 2];

/// Both planes of `surface` in eighths of an 8-bit code, so one bound serves both depths.
fn read(display: &Display, surface: VaSurfaceId, ten_bit: bool) -> Planes {
    display
        .map_image(surface, |image, ptr| {
            let (w, h) = (usize::from(image.width), usize::from(image.height));
            let sample = 1 + usize::from(ten_bit);
            Ok([(0, h), (1, h / 2)].map(|(plane, rows)| {
                let at = |i: usize| {
                    image.offsets[plane] as usize
                        + i / w * image.pitches[plane] as usize
                        + i % w * sample
                };
                (0..w * rows)
                    .map(|i| {
                        // SAFETY: inside the mapped image, by the driver's own pitches and
                        // offsets; a sample is one byte, or two little-endian ones.
                        unsafe {
                            let low = i32::from(*ptr.add(at(i)));
                            if ten_bit {
                                (low | i32::from(*ptr.add(at(i) + 1)) << 8) >> 5
                            } else {
                                low << 3
                            }
                        }
                    })
                    .collect()
            }))
        })
        .expect("read the picture back")
}

/// The largest luma and chroma difference in 8-bit codes, `skip` pixels around the pointer's
/// outline and its cell lines left out.
fn worst(got: &Planes, want: &Planes, w: usize, lines: [[f64; 3]; 2], skip: [f64; 2]) -> [f64; 2] {
    std::array::from_fn(|plane| {
        let mut worst = 0;
        for (i, (g, w_)) in got[plane].iter().zip(&want[plane]).enumerate() {
            let (x, y) = (i % w, i / w * (plane + 1));
            let near = |at: usize, axis: usize| {
                lines[axis]
                    .iter()
                    .any(|l| (at as f64 - l).abs() < skip[plane])
            };
            if !near(x, 0) && !near(y, 1) {
                worst = worst.max((g - w_).abs());
            }
        }
        f64::from(worst) / 8.0
    })
}

/// The pointer's outline and cell lines on both axes, in output pixels.
fn lines(p: &Pointer, scale: f64) -> [[f64; 3]; 2] {
    let axis = |at: i32, size: usize| {
        [0.0, 0.5, 1.0].map(|part| (f64::from(at) + part * size as f64) * scale)
    };
    [axis(p.at.0, p.size.0), axis(p.at.1, p.size.1)]
}

/// Luma is right to the pixel, edges included; chroma, half as fine, away from them.
#[test]
#[ignore = "needs a VAAPI device"]
fn a_pointer_reads_as_if_painted_in() {
    let display = display();
    let picture = desktop(W, H);
    for shape in SHAPES {
        let Some(mut rig) = Rig::new(&display, (W, H), (W, H), shape) else {
            continue;
        };
        for at in [
            (100, 60),
            (101, 61),
            (-17, 30),
            (30, -17),
            (607, 200),
            (200, 449),
            (-63, -63),
            (639, 479),
        ] {
            let p = four_cells(at, (SIDE, SIDE));
            rig.vpp.pointer_at = None;
            rig.show(&painted(&picture, W, H, &p));
            let want = rig.convert();
            rig.show(&picture);
            rig.point(&p);
            let [luma, chroma] = worst(&rig.convert(), &want, W, lines(&p, 1.0), [0.0, 4.0]);
            println!("{shape:?} at {at:?}: luma {luma} chroma {chroma}");
            assert!(luma <= 2.0 && chroma <= 2.0, "{shape:?} at {at:?}");
        }
        rig.close();
    }
}

/// A smaller bitmap of odd size replaces a larger one, and a hidden pointer, or one off the
/// picture, leaves the bytes a session without a pointer writes.
#[test]
#[ignore = "needs a VAAPI device"]
fn a_new_bitmap_replaces_the_old_one() {
    let display = display();
    let picture = desktop(W, H);
    for shape in SHAPES {
        let Some(mut rig) = Rig::new(&display, (W, H), (W, H), shape) else {
            continue;
        };
        rig.show(&picture);
        let bare = rig.convert();
        for size in [(SIDE, SIDE), (17, 23), (256, 256), (1, 1), (SIDE, SIDE)] {
            let p = four_cells((151, 97), size);
            rig.vpp.pointer_at = None;
            rig.show(&painted(&picture, W, H, &p));
            let want = rig.convert();
            rig.show(&picture);
            rig.point(&p);
            let [luma, _] = worst(&rig.convert(), &want, W, lines(&p, 1.0), [0.0, 4.0]);
            assert!(luma <= 2.0, "{shape:?} {size:?}: luma {luma}");
            for gone in [None, Some((-300, 10)), Some((W as i32, 10))] {
                rig.vpp.pointer_at = gone;
                assert!(rig.convert() == bare, "{shape:?} {size:?} at {gone:?}");
            }
        }
        rig.close();
    }
}

/// A mirrored head scaled down, whole and cropped: the pointer scales and moves with it.
#[test]
#[ignore = "needs a VAAPI device"]
fn a_scaled_picture_scales_its_pointer() {
    let display = display();
    let size = (W * 2, H * 2);
    let picture = desktop(size.0, size.1);
    for shape in SHAPES {
        for (crop, scale) in [(None, 0.5), (Some([600, 400, W as u32, H as u32]), 1.0)] {
            let Some(mut rig) = Rig::new(&display, size, (W, H), shape) else {
                continue;
            };
            rig.vpp.crop = crop;
            let p = four_cells((701, 503), (128, 128));
            rig.show(&painted(&picture, size.0, size.1, &p));
            let want = rig.convert();
            rig.show(&picture);
            rig.point(&p);
            let [x, y] = crop.map_or([0, 0], |c| [c[0] as i32, c[1] as i32]);
            let seen = Pointer {
                at: (p.at.0 - x, p.at.1 - y),
                ..p
            };
            let [luma, chroma] = worst(&rig.convert(), &want, W, lines(&seen, scale), [4.0; 2]);
            println!("{shape:?} crop {crop:?}: luma {luma} chroma {chroma}");
            assert!(luma <= 3.0 && chroma <= 3.0, "{shape:?} crop {crop:?}");
            rig.close();
        }
    }
}

/// A producer's own NV12 takes the pass for its pointer.
#[test]
#[ignore = "needs a VAAPI device"]
fn a_producers_nv12_gets_its_pointer() {
    let display = display();
    let shape = (false, COLOUR_BT709, true);
    let picture = desktop(W, H);
    let p = four_cells((101, 61), (SIDE, SIDE));
    let Some(mut rig) = Rig::new(&display, (W, H), (W, H), shape) else {
        return;
    };
    rig.show(&painted(&picture, W, H, &p));
    let want = rig.convert();
    rig.show(&picture);
    rig.convert();
    // The converted picture is the producer's now.
    rig.point(&p);
    let second = display
        .create_surface(
            VA_RT_FORMAT_YUV420,
            Some(VA_FOURCC_NV12),
            W as u32,
            H as u32,
        )
        .expect("a second NV12 surface");
    let size = (W as u32, H as u32);
    rig.vpp
        .convert(&display, rig.target, size, false, COLOUR_BT709, second)
        .expect("convert NV12 with a pointer");
    let got = read(&display, second, false);
    let [luma, chroma] = worst(&got, &want, W, lines(&p, 1.0), [0.0, 4.0]);
    println!("NV12: luma {luma} chroma {chroma}");
    assert!(luma <= 2.0 && chroma <= 2.0);
    display.destroy_surface(second);
    rig.close();
}

/// What the pointer costs, printed: the proof, then the pass with and without one, in turn so
/// both see the same clocks.
#[test]
#[ignore = "needs a VAAPI device; prints times"]
fn the_time_of_a_pass_with_a_pointer() {
    let display = display();
    for (ten_bit, colour, _) in [SHAPES[0], SHAPES[2], SHAPES[3]] {
        let start = Instant::now();
        let blends = blends_pointer(&display, ten_bit, colour).expect("the proof runs");
        let took = start.elapsed();
        println!("proof ten_bit={ten_bit} {colour:?}: {blends} in {took:?}");
    }
    for (w, h) in [(1920, 1080), (3840, 2160)] {
        for shape in [SHAPES[0], SHAPES[3]] {
            let Some(mut rig) = Rig::new(&display, (w, h), (w, h), shape) else {
                continue;
            };
            rig.show(&desktop(w, h));
            rig.point(&four_cells((0, 0), (SIDE, SIDE)));
            let mut times = [Vec::new(), Vec::new()];
            for i in 0..400 {
                rig.vpp.pointer_at = (i % 2 == 1).then_some((100 + i % 50, 100));
                let start = Instant::now();
                let size = (w as u32, h as u32);
                rig.vpp
                    .convert(&display, rig.source, size, true, rig.colour, rig.target)
                    .expect("convert");
                times[i as usize % 2].push(start.elapsed().as_micros());
            }
            let [bare, pointed] = times.map(|mut t| {
                t.sort_unstable();
                (t[t.len() / 2], t[t.len() * 95 / 100])
            });
            println!("{w}x{h} {shape:?}: median and p95 {bare:?} us, with a pointer {pointed:?}");
            rig.close();
        }
    }
}
