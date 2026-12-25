//! The VideoProc context: ingest colour conversion into the encoder's input surface.
//!
//! One context per session, sized to the encoder's visible picture. A packed-RGB
//! dmabuf and CPU RGB on a staging surface go through it; a producer's own NV12/P010
//! at the session's size is encoded as imported instead (`Encoder::submit_dmabuf`).
//! A larger source — a mirrored head — is scaled down on the same pass, and a pointer is
//! blended over the picture on it.

use anyhow::Context as _;
use anyhow::Result;
use pf_vaapi::drm::VA_FOURCC_NV12;
use pf_vaapi::drm::VA_FOURCC_P010;
use pf_vaapi::vpp::VaBlendState;
use pf_vaapi::vpp::VaProcPipelineParameterBuffer;
use pf_vaapi::vpp::VaRectangle;
use pf_vaapi::vpp::VA_ENTRYPOINT_VIDEO_PROC;
use pf_vaapi::vpp::VA_FILTER_SCALING_HQ;
use pf_vaapi::vpp::VA_FOURCC_RGBA;
use pf_vaapi::vpp::VA_PROC_PIPELINE_PARAMETER_BUFFER_TYPE;
use pf_vaapi::vpp::VA_PROFILE_NONE;
use pf_vaapi::vpp::VA_RT_FORMAT_RGB32;
use pf_vaapi::vpp::VA_RT_FORMAT_YUV420;
use pf_vaapi::vpp::VA_RT_FORMAT_YUV420_10;

use crate::Display;
use crate::VaConfigId;
use crate::VaContextId;
use crate::VaSurfaceId;

pub struct Vpp {
    config: VaConfigId,
    context: VaContextId,
    width: u32,
    height: u32,
    /// The range every picture is written at; `false` is studio.
    full_range: bool,
    /// The source rectangle converted (`x, y, width, height`); `None` is the whole picture.
    pub crop: Option<[u32; 4]>,
    /// Where the pointer's top-left lies in the source picture; `None` draws no pointer.
    pub pointer_at: Option<(i32, i32)>,
    /// The pointer bitmap's surface and size, kept until a bitmap of another size.
    pointer: Option<(VaSurfaceId, (u32, u32))>,
}

impl Vpp {
    /// Open a VideoProc context on `display` writing `width`×`height` visible pictures at
    /// `full_range` (`false` is studio). No render targets are pinned: the target is named
    /// per picture.
    pub fn new(display: &Display, width: u32, height: u32, full_range: bool) -> Result<Self> {
        let config = display
            .create_config(VA_PROFILE_NONE, VA_ENTRYPOINT_VIDEO_PROC, &[])
            .context("VideoProc")?;
        let context = display
            .create_context(config.id(), width, height, &mut [])
            .context("VideoProc")?;
        Ok(Self {
            context: context.keep(),
            config: config.keep(),
            width,
            height,
            full_range,
            crop: None,
            pointer_at: None,
            pointer: None,
        })
    }

    /// Hold `rgba`, a `size` bitmap with straight alpha, as the pointer of every later picture.
    /// No pass reads the surface meanwhile: [`Self::convert`] waits for its own.
    pub fn upload_pointer(
        &mut self,
        display: &Display,
        rgba: &[u8],
        size: (u32, u32),
    ) -> Result<()> {
        let surface = match self.pointer {
            Some((surface, held)) if held == size => surface,
            _ => {
                if let Some((old, _)) = self.pointer.take() {
                    display.destroy_surface(old);
                }
                let surface = display.create_surface(
                    VA_RT_FORMAT_RGB32,
                    Some(VA_FOURCC_RGBA),
                    size.0,
                    size.1,
                )?;
                self.pointer = Some((surface, size));
                surface
            }
        };
        display
            .write_packed(surface, rgba, size.0 as usize * 4)
            .context("upload the pointer")
    }

    /// Convert the `source_size` picture of `source` — its [`crop`](Self::crop) when set —
    /// into this context's size and range in `target`, scaling with the HQ filter when the two
    /// differ, and wait for it: the encoder reads `target` on another queue, and libva orders
    /// nothing across contexts. The regions are explicit so a target padded to the macroblock
    /// grid is written, not scaled into. A pointer inside the picture is a second layer of the
    /// same pass.
    pub fn convert(
        &self,
        display: &Display,
        source: VaSurfaceId,
        source_size: (u32, u32),
        source_is_rgb: bool,
        colour: [u8; 3],
        target: VaSurfaceId,
    ) -> Result<()> {
        let crop = self.crop.unwrap_or([0, 0, source_size.0, source_size.1]);
        let [x, y, width, height] = crop;
        let source_region = VaRectangle {
            x: x as i16,
            y: y as i16,
            width: width as u16,
            height: height as u16,
        };
        let output_region = VaRectangle {
            x: 0,
            y: 0,
            width: self.width as u16,
            height: self.height as u16,
        };
        let mut params =
            VaProcPipelineParameterBuffer::convert(source, source_is_rgb, colour, self.full_range);
        params.surface_region = &source_region;
        params.output_region = &output_region;
        if (width, height) != (self.width, self.height) {
            params.filter_flags = VA_FILTER_SCALING_HQ;
        }
        let mut layers = vec![params];
        let blend = VaBlendState::default();
        let pointer = self
            .pointer
            .zip(self.pointer_at)
            .and_then(|((surface, size), at)| {
                place_pointer(at, size, crop, (self.width, self.height)).map(|p| (surface, p))
            });
        if let Some((surface, (bitmap, picture))) = &pointer {
            let mut layer =
                VaProcPipelineParameterBuffer::convert(*surface, true, colour, self.full_range);
            layer.surface_region = bitmap;
            layer.output_region = picture;
            layer.blend_state = &blend;
            layers.push(layer);
        }
        let mut ids = Vec::with_capacity(layers.len());
        for layer in &layers {
            let made = display.create_buffer(
                self.context,
                VA_PROC_PIPELINE_PARAMETER_BUFFER_TYPE,
                std::mem::size_of_val(layer),
                1,
                (&raw const *layer).cast(),
            );
            match made {
                Ok(id) => ids.push(id),
                Err(e) => {
                    display.destroy_buffers(&ids);
                    return Err(e);
                }
            }
        }

        // SAFETY: `context` and `target` are live on this display; a success here
        // is closed by the `end_picture` below, even if the render fails.
        let begun = display.va.check("vaBeginPicture(VideoProc)", unsafe {
            (display.va.begin_picture)(display.display, self.context, target)
        });
        if let Err(e) = begun {
            display.destroy_buffers(&ids);
            return Err(e);
        }
        // SAFETY: `ids` holds one or two live buffers created on this context, and the call
        // does not retain the array. The regions and the blend state the buffers point at
        // outlive the picture.
        let rendered = display.va.check("vaRenderPicture(VideoProc)", unsafe {
            (display.va.render_picture)(
                display.display,
                self.context,
                ids.as_mut_ptr(),
                ids.len() as i32,
            )
        });
        // SAFETY: closes the picture opened above; must run after a failed render too.
        let ended = unsafe { (display.va.end_picture)(display.display, self.context) };
        display.destroy_buffers(&ids);
        rendered?;
        display.va.check("vaEndPicture(VideoProc)", ended)?;
        display.sync_surface(target).context("wait for VideoProc")
    }

    /// Name a surface that does not exist as the pointer's: a layer every driver refuses.
    #[cfg(test)]
    pub(crate) fn lose_pointer_surface(&mut self) {
        self.pointer = Some((crate::VaSurfaceId::MAX, (32, 32)));
    }

    /// Release the context and config; consuming `self` makes it run once. No `Drop`:
    /// the display is the caller's, and it must outlive this call.
    pub fn destroy(self, display: &Display) {
        if let Some((surface, _)) = self.pointer {
            display.destroy_surface(surface);
        }
        // SAFETY: both ids were created on this display in `new`; destroyed once,
        // context before config.
        unsafe {
            (display.va.destroy_context)(display.display, self.context);
            (display.va.destroy_config)(display.display, self.config);
        }
    }
}

/// Where a `size` pointer with its top-left at `at` in the source picture is read from and
/// lands, as `(bitmap, picture)`, when `crop` of that source becomes an `out`-sized picture.
/// `None` when no pixel of it lands. A scaled pointer keeps one size wherever it is.
fn place_pointer(
    at: (i32, i32),
    size: (u32, u32),
    crop: [u32; 4],
    out: (u32, u32),
) -> Option<(VaRectangle, VaRectangle)> {
    // One axis: the bitmap's start and length, then the picture's.
    let axis = |at: i32, size: u32, start: u32, length: u32, out: u32| {
        let at = i64::from(at);
        let [size, start, length, out] = [size, start, length, out].map(i64::from);
        let scale = |v: i64| (v * out + length / 2).div_euclid(length);
        let (first, drawn) = (scale(at - start), scale(size).max(1));
        let (lo, hi) = (first.max(0), (first + drawn).min(out));
        (size > 0 && lo < hi).then(|| {
            let (from, to) = ((lo - first) * size / drawn, (hi - first) * size / drawn);
            (from, (to - from).max(1), lo, hi - lo)
        })
    };
    let (bx, bw, px, pw) = axis(at.0, size.0, crop[0], crop[2], out.0)?;
    let (by, bh, py, ph) = axis(at.1, size.1, crop[1], crop[3], out.1)?;
    let rect = |x, y, width, height| VaRectangle {
        x: x as i16,
        y: y as i16,
        width: width as u16,
        height: height as u16,
    };
    Some((rect(bx, by, bw, bh), rect(px, py, pw, ph)))
}

/// Side of the picture [`blends_pointer`] converts, and of the four cells of its pointer.
const PROOF_DIM: u32 = 128;
const PROOF_CELL: u32 = 32;
/// Gray level of the picture under the proof's pointer.
const PROOF_BASE: u8 = 96;
/// Gray level, alpha and the luma it must read as, per cell of the proof's pointer.
const PROOF_CELLS: [(u8, u8, u8); 4] = [
    (224, 255, 224),
    (224, 0, PROOF_BASE),
    (224, 128, 160),
    (32, 255, 32),
];

/// Which lumas of the proof read as a blended pointer: the four cells, then the picture beside
/// them.
fn proof_cells(luma: [u8; 5]) -> [bool; 5] {
    const SLACK: u8 = 16;
    let [a, b, c, d] = PROOF_CELLS.map(|(_, _, want)| want);
    let want = [a, b, c, d, PROOF_BASE];
    std::array::from_fn(|i| luma[i].abs_diff(want[i]) <= SLACK)
}

/// Whether the driver blends a pointer over a picture of this depth and `colour`, proved by one
/// small pass read back.
///
/// The blend flags a driver reports don't answer it. Mesa states per-pixel alpha on a GPU whose
/// VPE engine takes the layer and ignores its alpha, and Mesa before 26.2 ignores the blend
/// state: both draw the pointer as an opaque box.
pub fn blends_pointer(display: &Display, ten_bit: bool, colour: [u8; 3]) -> Result<bool> {
    let (rt_format, fourcc) = if ten_bit {
        (VA_RT_FORMAT_YUV420_10, VA_FOURCC_P010)
    } else {
        (VA_RT_FORMAT_YUV420, VA_FOURCC_NV12)
    };
    let dim = (PROOF_DIM, PROOF_DIM);
    let side = 2 * PROOF_CELL;
    let picture = [PROOF_BASE, PROOF_BASE, PROOF_BASE, 255].repeat((dim.0 * dim.1) as usize);
    let bitmap: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            let cell = i % side / PROOF_CELL + i / side / PROOF_CELL * 2;
            let (v, alpha, _) = PROOF_CELLS[cell as usize];
            [v, v, v, alpha]
        })
        .collect();
    let mut vpp = Vpp::new(display, dim.0, dim.1, true)?;
    let mut surfaces = Vec::new();
    let luma = (|| {
        let mut surface = |rt_format, fourcc| {
            let id = display.create_surface(rt_format, Some(fourcc), dim.0, dim.1)?;
            surfaces.push(id);
            anyhow::Ok(id)
        };
        let source = surface(VA_RT_FORMAT_RGB32, VA_FOURCC_RGBA)?;
        let target = surface(rt_format, fourcc)?;
        display.write_packed(source, &picture, dim.0 as usize * 4)?;
        vpp.upload_pointer(display, &bitmap, (side, side))?;
        vpp.pointer_at = Some((PROOF_CELL as i32, PROOF_CELL as i32));
        vpp.convert(display, source, dim, true, colour, target)?;
        display.map_image(target, |image, ptr| {
            // Cell centres: the pointer's four, then the picture's top-left one.
            Ok([(1, 1), (2, 1), (1, 2), (2, 2), (0, 0)].map(|(cx, cy)| {
                let sample = 1 + usize::from(ten_bit);
                let [x, y] = [cx, cy].map(|c| c * PROOF_CELL as usize + PROOF_CELL as usize / 2);
                let at = y * image.pitches[0] as usize + x * sample;
                // SAFETY: (`x`, `y`) is inside the mapped picture, by the driver's own pitch and
                // offset. The last byte of a sample holds its high bits, P010's too.
                unsafe { *ptr.add(image.offsets[0] as usize + at + sample - 1) }
            }))
        })
    })();
    for surface in surfaces {
        display.destroy_surface(surface);
    }
    vpp.destroy(display);
    let luma = luma?;
    let blends = proof_cells(luma) == [true; 5];
    tracing::info!(
        ten_bit,
        ?colour,
        ?luma,
        blends,
        "VAAPI pointer blend probed"
    );
    Ok(blends)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `x, y, width, height` of both rectangles.
    fn placed(
        at: (i32, i32),
        size: (u32, u32),
        crop: [u32; 4],
        out: (u32, u32),
    ) -> Option<[[i32; 4]; 2]> {
        let flat = |r: VaRectangle| [r.x.into(), r.y.into(), r.width.into(), r.height.into()];
        place_pointer(at, size, crop, out).map(|(b, p)| [flat(b), flat(p)])
    }

    /// The proof refuses each way a driver draws a pointer wrong, and names the cells it reads
    /// wrong there.
    #[test]
    fn the_proof_refuses_a_box() {
        let (yes, no) = (true, false);
        for (luma, want, what) in [
            ([224, 96, 160, 32, 96], [yes; 5], "blended"),
            ([221, 99, 163, 35, 93], [yes; 5], "blended, a little off"),
            (
                [224, 224, 224, 32, 96],
                [yes, no, no, yes, yes],
                "an opaque box",
            ),
            (
                [224, 224, 112, 32, 96],
                [yes, no, no, yes, yes],
                "a box, colours scaled",
            ),
            (
                [224, 96, 104, 32, 96],
                [yes, yes, no, yes, yes],
                "alpha applied twice",
            ),
            ([96, 96, 96, 96, 96], [no, yes, no, no, yes], "no pointer"),
            (
                [224, 0, 112, 32, 0],
                [yes, no, no, yes, no],
                "nothing under the pointer",
            ),
        ] {
            assert_eq!(proof_cells(luma), want, "{what}");
        }
    }

    /// At the picture's own size the pointer lands pixel for pixel, on odd positions too, and
    /// an edge cuts the bitmap where it cuts the picture.
    #[test]
    fn an_unscaled_pointer_is_cut_at_each_edge() {
        let (size, whole, out) = ((32, 24), [0, 0, 640, 480], (640, 480));
        for (at, want) in [
            ((100, 60), Some([[0, 0, 32, 24], [100, 60, 32, 24]])),
            ((101, 61), Some([[0, 0, 32, 24], [101, 61, 32, 24]])),
            ((-5, 60), Some([[5, 0, 27, 24], [0, 60, 27, 24]])),
            ((100, -7), Some([[0, 7, 32, 17], [100, 0, 32, 17]])),
            ((637, 60), Some([[0, 0, 3, 24], [637, 60, 3, 24]])),
            ((100, 479), Some([[0, 0, 32, 1], [100, 479, 32, 1]])),
            ((-31, -23), Some([[31, 23, 1, 1], [0, 0, 1, 1]])),
            ((-32, 60), None),
            ((640, 60), None),
            ((100, -24), None),
            ((100, 480), None),
            ((i32::MIN, 60), None),
            ((i32::MAX, 60), None),
        ] {
            assert_eq!(placed(at, size, whole, out), want, "at {at:?}");
        }
        assert_eq!(placed((10, 10), (0, 24), whole, out), None);
    }

    /// A joiner's crop: the pointer is placed inside it, and one beside it is not drawn.
    #[test]
    fn a_crop_moves_the_pointer() {
        let (crop, out) = ([640, 0, 640, 480], (640, 480));
        assert_eq!(
            placed((700, 50), (32, 32), crop, out),
            Some([[0, 0, 32, 32], [60, 50, 32, 32]])
        );
        assert_eq!(
            placed((630, 50), (32, 32), crop, out),
            Some([[10, 0, 22, 32], [0, 50, 22, 32]])
        );
        assert_eq!(placed((600, 50), (32, 32), crop, out), None);
    }

    /// A scaled picture scales the pointer with it. Its size does not change as it moves, and
    /// every cut stays inside the bitmap and the picture.
    #[test]
    fn a_scaled_pointer_keeps_its_size() {
        let (whole, out) = ([0, 0, 1920, 1080], (1280, 720));
        assert_eq!(
            placed((300, 150), (64, 64), whole, out),
            Some([[0, 0, 64, 64], [200, 100, 43, 43]])
        );
        for x in -80..2000 {
            let Some([b, p]) = placed((x, 540), (64, 64), whole, out) else {
                assert!(x <= -64 || x >= 1919, "x {x} draws nothing");
                continue;
            };
            assert!(b[0] >= 0 && b[2] >= 1 && b[0] + b[2] <= 64, "x {x}: {b:?}");
            assert!(p[0] >= 0 && p[0] + p[2] <= 1280, "x {x}: {p:?}");
            if (0..1856).contains(&x) {
                assert_eq!((b[2], p[2]), (64, 43), "x {x}");
            }
        }
    }
}
