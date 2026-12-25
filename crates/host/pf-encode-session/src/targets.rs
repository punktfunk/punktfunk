//! The backend input [`Targets`]: one set of textures per pool slot, in whatever format the
//! opened backend reads, plus the converter that fills them from a BGRA or FP16 source.
//! [`Targets::pass`] is the fused pass the source's own thread runs on each new frame;
//! [`Targets::frame`] wraps a filled slot as the `CapturedFrame` `submit` takes.
//!
//! A blended pointer costs that pass nothing: it then only copies the source into a
//! source-sized RGB scratch, and `frame` (the encode thread) draws the cursor quad and runs the
//! converter from there. A composed kind's slot (BGRA, FP16) is its own scratch, so it copies
//! once either way; the converter kinds pay one extra full-frame copy while the client draws no
//! pointer.
//!
//! [`Targets::framed`] scales: the scale pass runs where the converter would, before it, so a
//! composed slot is no longer its own scratch and the pointer lands at source size first.

use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;

use pf_driver_proto::cursor::{CURSOR_SHAPE_MAX, clip_rect};
use pf_driver_proto::encode::{EncodeInput, Framing};
use pf_encode_win::convert::{
    BgraToYuvPlanes, CursorBlendPass, HdrP010Converter, HdrRgb10Converter, Inversion, ReframePass,
    VideoConverter,
};
use pf_frame::dxgi::{D3d11Frame, PyroFrameShare};
use pf_frame::{CapturedFrame, CursorOverlay, FramePayload, PixelFormat, Provenance};
use windows::Win32::Graphics::Direct3D11 as d3d;
use windows::Win32::Graphics::Dxgi::Common as dxgi;
use windows::core::{Interface as _, PCWSTR};

use crate::Fail;

/// The device's own multithread lock, held for one pass. The immediate context is shared with the
/// other sources on the device and with the vendor runtimes' threads, whose single calls would
/// otherwise land between the pass's draws.
///
/// Order: the source's state lock, then this one. A runtime takes this lock while it holds locks
/// of its own, so no encoder call and no wait runs under a `PassLock`.
struct PassLock(d3d::ID3D11Multithread, PhantomData<*const ()>);

impl PassLock {
    fn enter(mt: &d3d::ID3D11Multithread) -> Self {
        // SAFETY: a plain call on a live interface; `drop` leaves on this same thread, since the
        // raw-pointer marker keeps the guard from being sent to another.
        unsafe { mt.Enter() };
        Self(mt.clone(), PhantomData)
    }
}

impl Drop for PassLock {
    fn drop(&mut self) {
        // SAFETY: pairs the `Enter` in `enter`, on the thread that made it.
        unsafe { self.0.Leave() };
    }
}

/// The pointer a source blends: straight-alpha RGBA at its frame-relative top-left, negative
/// past the frame's own. `invert` is the colour the inverting pixels XOR the screen with
/// ([`pf_driver_proto::cursor::ShapeRgba`]). `serial` is the OS shape id.
#[derive(Clone)]
pub struct CursorImage {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: Arc<Vec<u8>>,
    pub invert: Arc<Vec<u8>>,
    pub serial: u32,
    pub visible: bool,
}

type Tex = d3d::ID3D11Texture2D;
type Rtv = d3d::ID3D11RenderTargetView;
type Srv = d3d::ID3D11ShaderResourceView;
type VideoIn = d3d::ID3D11VideoProcessorInputView;
type VideoOut = d3d::ID3D11VideoProcessorOutputView;

/// One default-usage texture on `dev` with the given bind and misc flags.
pub fn make_tex(
    dev: &d3d::ID3D11Device,
    (w, h): (u32, u32),
    format: dxgi::DXGI_FORMAT,
    bind: u32,
    misc: u32,
) -> Result<Tex, Fail> {
    let desc = d3d::D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: dxgi::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: d3d::D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: misc,
    };
    let mut t: Option<Tex> = None;
    // SAFETY: `desc` is a fully-initialized local; `t` a valid out-param checked below.
    let hr = unsafe { dev.CreateTexture2D(&desc, None, Some(&mut t)) };
    match (hr, t) {
        (Ok(()), Some(t)) => Ok(t),
        (r, _) => {
            tracing::warn!("encode: CreateTexture2D({format:?}) failed: {r:?}");
            Err((-2, "pool"))
        }
    }
}

fn rtv(dev: &d3d::ID3D11Device, t: &Tex) -> Result<Rtv, Fail> {
    let mut v = None;
    // SAFETY: `t` is a live render-target texture on `dev`; `v` a valid out-param.
    unsafe { dev.CreateRenderTargetView(t, None, Some(&mut v)) }.map_err(|e| {
        tracing::warn!("encode: CreateRenderTargetView failed: {e:?}");
        (-2, "rtv")
    })?;
    v.ok_or((-2, "rtv"))
}

fn srv(dev: &d3d::ID3D11Device, t: &Tex) -> Result<Srv, Fail> {
    let mut v = None;
    // SAFETY: `t` is a live shader-resource texture on `dev`; `v` a valid out-param.
    unsafe { dev.CreateShaderResourceView(t, None, Some(&mut v)) }.map_err(|e| {
        tracing::warn!("encode: CreateShaderResourceView failed: {e:?}");
        (-2, "srv")
    })?;
    v.ok_or((-2, "srv"))
}

/// What a pass reads a picture through: a shader, or the video engine. A view keeps its texture
/// alive, so only a texture made here keeps one; a source surface's is dropped inside the pass.
enum View {
    Shader(Srv),
    Video(VideoIn),
}

/// A shared D3D11 fence, its NT handle and the context that signals it — PyroWave's
/// cross-device ordering, one per target set. The handle closes with this value; the encoder
/// holds its own duplicate.
pub struct SharedFence {
    pub fence: d3d::ID3D11Fence,
    pub ctx4: d3d::ID3D11DeviceContext4,
    pub handle: OwnedHandle,
}

impl SharedFence {
    pub fn new(dev: &d3d::ID3D11Device, ctx: &d3d::ID3D11DeviceContext) -> Result<Self, Fail> {
        let fail = |what: &str, e: windows::core::Error| {
            tracing::warn!("encode: {what} failed: {e:?}");
            (-2, "fence")
        };
        let dev5: d3d::ID3D11Device5 = dev.cast().map_err(|e| fail("ID3D11Device5", e))?;
        let ctx4: d3d::ID3D11DeviceContext4 =
            ctx.cast().map_err(|e| fail("ID3D11DeviceContext4", e))?;
        let mut fence: Option<d3d::ID3D11Fence> = None;
        // SAFETY: `?`-checked calls on live interfaces; `fence` is a valid out-param checked
        // below. GENERIC_ALL (0x1000_0000) is the access the host hands pyrowave's import.
        let handle = unsafe {
            dev5.CreateFence(0, d3d::D3D11_FENCE_FLAG_SHARED, &mut fence)
                .map_err(|e| fail("CreateFence", e))?;
            fence
                .as_ref()
                .ok_or((-2, "fence"))?
                .CreateSharedHandle(None, 0x1000_0000, PCWSTR::null())
                .map_err(|e| fail("Fence CreateSharedHandle", e))?
        };
        // SAFETY: the NT handle `CreateSharedHandle` just minted; nothing else closes it.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        Ok(Self {
            fence: fence.ok_or((-2, "fence"))?,
            ctx4,
            handle,
        })
    }
}

/// What a backend reads per frame. The choice itself is [`EncodeInput::choose`] in the wire
/// crate, so the reply's `chroma_444` and these targets cannot disagree; this side owns only
/// the D3D formats behind each variant.
pub type InputKind = EncodeInput;

/// The `PixelFormat` label the frame carries into `submit`.
pub fn pixel_format(kind: InputKind) -> PixelFormat {
    match kind {
        InputKind::Bgra => PixelFormat::Bgra,
        InputKind::Nv12
        | InputKind::Planar {
            hdr: false,
            wcg: false,
            ..
        } => PixelFormat::Nv12,
        // P010Sdr and P010Wcg ride the same P010 label so the AMF submit check
        // (`format == P010`) passes; the encoder's `hdr` flag, not the label, decides BT.709 vs
        // BT.2020.
        InputKind::P010 | InputKind::P010Sdr | InputKind::P010Wcg | InputKind::Planar { .. } => {
            PixelFormat::P010
        }
        InputKind::Rgb10 => PixelFormat::Rgb10a2,
        InputKind::Rgb10Wcg => PixelFormat::Rgb10a2Sdr,
        InputKind::Fp16 => PixelFormat::RgbaF16,
    }
}

/// The source the pass reads: FP16 under advanced colour (HDR or SDR wide colour), BGRA
/// otherwise.
pub fn source_format(kind: InputKind) -> dxgi::DXGI_FORMAT {
    match kind {
        InputKind::P010
        | InputKind::Rgb10
        | InputKind::Fp16
        | InputKind::Rgb10Wcg
        | InputKind::P010Wcg
        | InputKind::Planar { hdr: true, .. }
        | InputKind::Planar { wcg: true, .. } => dxgi::DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => dxgi::DXGI_FORMAT_B8G8R8A8_UNORM,
    }
}

enum Planes {
    /// BGRA or FP16: the slot holds the source's own format and the backend converts.
    Composed(Vec<(Tex, Rtv)>),
    /// The video engine's BGRA→BT.709 YUV in the session's range: NV12, or P010 for 10-bit SDR.
    Video {
        conv: VideoConverter,
        out: Vec<(Tex, VideoOut)>,
    },
    P010 {
        conv: HdrP010Converter,
        out: Vec<(Tex, Rtv, Rtv)>,
    },
    Rgb10 {
        conv: HdrRgb10Converter,
        out: Vec<(Tex, Rtv)>,
    },
    Planar {
        conv: BgraToYuvPlanes,
        y: Vec<(Tex, Rtv)>,
        cbcr: Vec<(Tex, Rtv)>,
        fence: SharedFence,
        fence_value: u64,
    },
}

/// A framed session's scale ([`Targets::framed`]): the source's size, the pass, and where it
/// writes.
struct Scale {
    /// The surface the source hands over: the scratch's size and the pointer's frame.
    source: (u32, u32),
    pass: ReframePass,
    target: ScaleTarget,
}

enum ScaleTarget {
    /// A composed kind's slots, which the pass writes directly.
    Slots(Vec<Rtv>),
    /// The encode-size picture, in the source format: the pass writes it through the first view,
    /// a converter kind's converter reads it through the second.
    Picture(Rtv, View),
}

/// The per-slot input targets for one backend, built once from the slot count.
///
/// GPU cost per composed frame: in forward mode (the client draws the pointer) exactly one pass
/// and nothing cursor-related; in blend mode one save of at most 256², one quad, and — converter
/// kinds — the scratch copy the deferred pass already makes. Framed, the scale pass runs before
/// the converter, and a composed kind in blend mode pays the converter kinds' scratch copy.
pub struct Targets {
    kind: InputKind,
    dev: d3d::ID3D11Device,
    ctx: d3d::ID3D11DeviceContext,
    /// `ctx`'s multithread lock, switched on in [`Self::new`]. See [`PassLock`].
    mt: d3d::ID3D11Multithread,
    width: u32,
    height: u32,
    planes: Planes,
    /// Per slot: the source copy a deferred pass left for [`Self::frame`], in the source
    /// format, with the views the pointer is drawn and the next pass reads through. Made on
    /// first use.
    rgb: Vec<Option<(Tex, Rtv, View)>>,
    /// Per slot: `rgb` holds the frame and the converter has not run yet.
    deferred: Vec<bool>,
    /// Per slot: `rgb` holds this slot's picture. Unlike [`Self::deferred`] this survives the
    /// convert in [`Self::frame`], because the scratch keeps the pixels — which is what lets a
    /// cursor-only re-encode restore and re-blend without a compose.
    scratch_holds_frame: Vec<bool>,
    /// The cursor quad and the patch: what the last blend covered, before it drew,
    /// `CURSOR_SHAPE_MAX` square, source format, and its view, which an inverting pointer reads.
    /// One option, so no pointer is drawn that could not be lifted off again. `None` when either
    /// did not build: no pointer at all.
    pointer: Option<(CursorBlendPass, Tex, Srv)>,
    /// A cursor draw did not work, and the log has said so.
    blend_failed: bool,
    /// Which slot the patch belongs to and the clipped rectangle it holds. One patch, one
    /// owner: a blend on another slot replaces it, and only the newest blended slot is ever
    /// restored — it is the pool's stash.
    under: Option<(usize, (u32, u32, u32, u32))>,
    /// Set by [`Self::framed`] when the source is not the encode picture.
    scale: Option<Scale>,
}

impl Targets {
    /// `full_range` is the range the session advertised, which the YUV converters write, HDR
    /// included. The PyroWave converters write full range, the only range the host advertises
    /// for them. Everything a frame needs is built here, the pointer included; only a deferred
    /// pass's scratch waits for its first use.
    pub fn new(
        kind: InputKind,
        dev: &d3d::ID3D11Device,
        ctx: &d3d::ID3D11DeviceContext,
        (w, h): (u32, u32),
        slots: usize,
        full_range: bool,
    ) -> Result<Self, Fail> {
        let convert_err = |e: anyhow::Error| {
            tracing::warn!("encode: converter build failed: {e:#}");
            (-2, "convert")
        };
        let mt: d3d::ID3D11Multithread = ctx.cast().map_err(|e| {
            tracing::warn!("encode: ID3D11Multithread failed: {e:?}");
            (-2, "multithread")
        })?;
        // SAFETY: a device-wide flag on a live context. With it on, every other thread's call on
        // the context waits for a `PassLock`.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        let rt = d3d::D3D11_BIND_RENDER_TARGET.0 as u32;
        let planes = match kind {
            InputKind::Bgra | InputKind::Fp16 => {
                let bind = rt | d3d::D3D11_BIND_SHADER_RESOURCE.0 as u32;
                let mut out = Vec::with_capacity(slots);
                for _ in 0..slots {
                    let t = make_tex(dev, (w, h), source_format(kind), bind, 0)?;
                    let v = rtv(dev, &t)?;
                    out.push((t, v));
                }
                Planes::Composed(out)
            }
            InputKind::Nv12 | InputKind::P010Sdr => {
                let format = if kind == InputKind::Nv12 {
                    dxgi::DXGI_FORMAT_NV12
                } else {
                    dxgi::DXGI_FORMAT_P010
                };
                let conv =
                    VideoConverter::new(dev, ctx, w, h, format, full_range).map_err(convert_err)?;
                let mut out = Vec::with_capacity(slots);
                for _ in 0..slots {
                    let t = make_tex(dev, (w, h), format, rt, 0)?;
                    let v = conv.output_view(&t).map_err(convert_err)?;
                    out.push((t, v));
                }
                Planes::Video { conv, out }
            }
            InputKind::P010 | InputKind::P010Wcg => {
                let conv = if kind == InputKind::P010 {
                    HdrP010Converter::new(dev, w, h, full_range)
                } else {
                    HdrP010Converter::new_sdr_fp16(dev, w, h, full_range)
                }
                .map_err(convert_err)?;
                let mut out = Vec::with_capacity(slots);
                for _ in 0..slots {
                    let t = make_tex(dev, (w, h), dxgi::DXGI_FORMAT_P010, rt, 0)?;
                    let y = HdrP010Converter::plane_rtv(dev, &t, dxgi::DXGI_FORMAT_R16_UNORM)
                        .map_err(convert_err)?;
                    let uv = HdrP010Converter::plane_rtv(dev, &t, dxgi::DXGI_FORMAT_R16G16_UNORM)
                        .map_err(convert_err)?;
                    out.push((t, y, uv));
                }
                Planes::P010 { conv, out }
            }
            InputKind::Rgb10 | InputKind::Rgb10Wcg => {
                let conv = if kind == InputKind::Rgb10 {
                    HdrRgb10Converter::new(dev)
                } else {
                    HdrRgb10Converter::new_sdr_fp16(dev)
                }
                .map_err(convert_err)?;
                let mut out = Vec::with_capacity(slots);
                for _ in 0..slots {
                    let t = make_tex(dev, (w, h), dxgi::DXGI_FORMAT_R10G10B10A2_UNORM, rt, 0)?;
                    let v = HdrRgb10Converter::rtv(dev, &t).map_err(convert_err)?;
                    out.push((t, v));
                }
                Planes::Rgb10 { conv, out }
            }
            InputKind::Planar {
                hdr,
                wcg,
                chroma444,
            } => {
                let conv = BgraToYuvPlanes::new(dev, hdr, wcg, chroma444).map_err(convert_err)?;
                let shared = (d3d::D3D11_RESOURCE_MISC_SHARED.0
                    | d3d::D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                    as u32;
                let (yf, cf) = if hdr || wcg {
                    (dxgi::DXGI_FORMAT_R16_UNORM, dxgi::DXGI_FORMAT_R16G16_UNORM)
                } else {
                    (dxgi::DXGI_FORMAT_R8_UNORM, dxgi::DXGI_FORMAT_R8G8_UNORM)
                };
                let chroma = if chroma444 { (w, h) } else { (w / 2, h / 2) };
                let mut y = Vec::with_capacity(slots);
                let mut cbcr = Vec::with_capacity(slots);
                for _ in 0..slots {
                    let yt = make_tex(dev, (w, h), yf, rt, shared)?;
                    let ct = make_tex(dev, chroma, cf, rt, shared)?;
                    y.push((yt.clone(), rtv(dev, &yt)?));
                    cbcr.push((ct.clone(), rtv(dev, &ct)?));
                }
                let fence = SharedFence::new(dev, ctx)?;
                Planes::Planar {
                    conv,
                    y,
                    cbcr,
                    fence,
                    fence_value: 0,
                }
            }
        };
        let pointer = CursorBlendPass::new(dev)
            .map_err(|e| tracing::warn!("encode: cursor blend pass did not build: {e:#}"))
            .ok()
            .and_then(|pass| {
                let size = (CURSOR_SHAPE_MAX, CURSOR_SHAPE_MAX);
                let read = d3d::D3D11_BIND_SHADER_RESOURCE.0 as u32;
                let patch = make_tex(dev, size, source_format(kind), read, 0).ok()?;
                let view = srv(dev, &patch).ok()?;
                Some((pass, patch, view))
            });
        Ok(Self {
            kind,
            dev: dev.clone(),
            ctx: ctx.clone(),
            mt,
            width: w,
            height: h,
            planes,
            rgb: (0..slots).map(|_| None).collect(),
            deferred: vec![false; slots],
            scratch_holds_frame: vec![false; slots],
            pointer,
            blend_failed: false,
            under: None,
            scale: None,
        })
    }

    /// These targets fed `framing`'s source surfaces: `crop` of each, scaled to the size they
    /// were built at. A framing that does not scale changes nothing, so its frames take exactly
    /// the unframed path.
    pub fn framed(mut self, framing: &Framing) -> Result<Self, Fail> {
        if !framing.scales() {
            return Ok(self);
        }
        let size = (self.width, self.height);
        if framing.encode != size {
            return Err((-2, "scale"));
        }
        let fail = |e: anyhow::Error| {
            tracing::warn!("encode: scale pass build failed: {e:#}");
            (-2, "scale")
        };
        let fp16 = source_format(self.kind) == dxgi::DXGI_FORMAT_R16G16B16A16_FLOAT;
        let pass = ReframePass::new(&self.dev, framing.crop, size, fp16).map_err(fail)?;
        let target = match &self.planes {
            Planes::Composed(slots) => {
                ScaleTarget::Slots(slots.iter().map(|(_, r)| r.clone()).collect())
            }
            _ => {
                let bind =
                    (d3d::D3D11_BIND_RENDER_TARGET.0 | d3d::D3D11_BIND_SHADER_RESOURCE.0) as u32;
                let t = make_tex(&self.dev, size, source_format(self.kind), bind, 0)?;
                ScaleTarget::Picture(rtv(&self.dev, &t)?, self.converter_view(&t)?)
            }
        };
        self.scale = Some(Scale {
            source: framing.source,
            pass,
            target,
        });
        Ok(self)
    }

    /// The source's size: the encode size unless [`Self::framed`] scales.
    fn source_size(&self) -> (u32, u32) {
        self.scale
            .as_ref()
            .map_or((self.width, self.height), |s| s.source)
    }

    /// An unframed composed slot: the source's own size and format, so it is its own scratch.
    fn slot_is_scratch(&self) -> bool {
        matches!(self.planes, Planes::Composed(_)) && self.scale.is_none()
    }

    /// Whether slot `i` has a picture a pointer can be drawn on: it is its own scratch, or its
    /// pass kept a copy before the converter.
    pub fn plated(&self, i: usize) -> bool {
        self.slot_is_scratch() || self.scratch_holds_frame[i]
    }

    /// The picture slot `i`'s pointer is drawn on: the slot when it is its own scratch, else
    /// its RGB scratch.
    fn blend_target(&self, i: usize) -> Option<(Tex, Rtv)> {
        match &self.planes {
            Planes::Composed(slots) if self.scale.is_none() => Some(slots[i].clone()),
            _ => (self.rgb[i].as_ref()).map(|(t, r, _)| (t.clone(), r.clone())),
        }
    }

    /// The view this kind's converter reads `t` through.
    fn converter_view(&self, t: &Tex) -> Result<View, Fail> {
        match &self.planes {
            Planes::Video { conv, .. } => conv.input_view(t).map(View::Video).map_err(|e| {
                tracing::warn!("encode: {e:#}");
                (-2, "view")
            }),
            _ => srv(&self.dev, t).map(View::Shader),
        }
    }

    /// The view [`Self::convert`] reads `t`, a source-size picture, through: the scale pass's
    /// when framed, else the converter's.
    fn source_view(&self, t: &Tex) -> Result<View, Fail> {
        match self.scale {
            Some(_) => srv(&self.dev, t).map(View::Shader),
            None => self.converter_view(t),
        }
    }

    /// Undo the last cursor blend on slot `i`, so the next one draws the pointer onto a
    /// pointer-free picture instead of piling onto the old one. Nothing saved means nothing to
    /// put back — a slot no blend has touched is already clean.
    ///
    /// `Err` when the slot has no picture to blend on ([`Self::plated`]).
    pub fn restore_under(&mut self, i: usize) -> Result<(), Fail> {
        let converter = !self.slot_is_scratch();
        if !self.plated(i) {
            return Err((-2, "scratch"));
        }
        let _pass = PassLock::enter(&self.mt);
        if let Some((owner, (x, y, w, h))) = self.under
            && owner == i
        {
            let (dst, _) = self.blend_target(i).ok_or((-2, "scratch"))?;
            let (_, patch, _) = self.pointer.as_ref().ok_or((-2, "patch"))?;
            let region = d3d::D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: w,
                bottom: h,
                back: 1,
            };
            // SAFETY: `dst` is this slot's live RGB image and `patch` holds exactly `w`×`h` of
            // it, saved at `(x, y)` from the same texture in `save_under`. Same device, whose
            // immediate context `_pass` holds.
            unsafe {
                self.ctx
                    .CopySubresourceRegion(&dst, 0, x, y, 0, patch, 0, Some(&region));
            }
            self.under = None;
        }
        // The converter ran over the blended scratch in `frame`; it has to run again over the
        // restored one, after the caller re-blends.
        if converter {
            self.deferred[i] = true;
        }
        Ok(())
    }

    /// One GPU pass from `src` (BGRA or FP16, the source's size) into slot `i`: a copy for the
    /// composed kinds, the video engine for NV12, a draw for P010 and the planar pair, each
    /// after the scale pass when framed. With `defer` every slot that is not its own scratch
    /// copies into its RGB scratch instead and converts in [`Self::frame`], after the cursor
    /// blend. `src` needs no bind flags beyond what a shader or video-processor view asks for.
    /// That view is made here and gone on return: a swap chain takes its surface back right after
    /// the pass, and a reference still held would leak the chain's surfaces.
    pub fn pass(&mut self, src: &Tex, i: usize, defer: bool) -> Result<(), Fail> {
        let _pass = PassLock::enter(&self.mt);
        self.deferred[i] = false;
        self.scratch_holds_frame[i] = false;
        // Fresh pixels: whatever the last blend on this slot covered is gone with them.
        if self.under.is_some_and(|(owner, _)| owner == i) {
            self.under = None;
        }
        if let (Planes::Composed(slots), None) = (&self.planes, &self.scale) {
            // SAFETY: `src` and the slot are live same-size textures on the same device, whose
            // immediate context `_pass` holds.
            unsafe { self.ctx.CopyResource(&slots[i].0, src) };
            return Ok(());
        }
        if !defer {
            return self.convert(&self.source_view(src)?, i);
        }
        if self.rgb[i].is_none() {
            let bind = (d3d::D3D11_BIND_RENDER_TARGET.0 | d3d::D3D11_BIND_SHADER_RESOURCE.0) as u32;
            let t = make_tex(
                &self.dev,
                self.source_size(),
                source_format(self.kind),
                bind,
                0,
            )?;
            let (target, view) = (rtv(&self.dev, &t)?, self.source_view(&t)?);
            self.rgb[i] = Some((t, target, view));
        }
        let (scratch, ..) = self.rgb[i].as_ref().ok_or((-2, "scratch"))?;
        // SAFETY: as the BGRA copy — same size and format by construction, same device.
        unsafe { self.ctx.CopyResource(scratch, src) };
        self.deferred[i] = true;
        self.scratch_holds_frame[i] = true;
        Ok(())
    }

    /// Keep what the cursor quad is about to cover, so a later pointer move can put the picture
    /// back without a full-frame copy. At most `CURSOR_SHAPE_MAX` square, clipped to the target
    /// ([`clip_rect`]) — a pointer half off an edge saves only the half the blend will actually
    /// write, and one wholly outside writes nothing and saves nothing.
    fn save_under(&mut self, i: usize, dst: &Tex, cursor: &CursorImage) {
        self.under = None;
        // The shape came through `shape_rgba`, which clamps to the declared max; the patch is
        // built for exactly that, so this is what keeps the copy inside it.
        let (w, h) = (
            cursor.w.min(CURSOR_SHAPE_MAX),
            cursor.h.min(CURSOR_SHAPE_MAX),
        );
        let (sw, sh) = self.source_size();
        let Some((_, patch, _)) = &self.pointer else {
            return;
        };
        let Some(rect) = clip_rect(cursor.x, cursor.y, w, h, sw, sh) else {
            return;
        };
        let (x, y, w, h) = rect;
        let region = d3d::D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + w,
            bottom: y + h,
            back: 1,
        };
        // SAFETY: `dst` is the slot's live RGB image at this target's size and format; `region`
        // is clipped to it and no wider than the patch. Same device, whose immediate context the
        // caller's `PassLock` holds.
        unsafe {
            self.ctx
                .CopySubresourceRegion(patch, 0, 0, 0, 0, dst, 0, Some(&region));
        }
        self.under = Some((i, rect));
    }

    /// The scale pass when framed, then the converter, for slot `i` from a [`Self::source_view`].
    /// Unframed, this is [`Self::convert_from`] alone.
    fn convert(&self, view: &View, i: usize) -> Result<(), Fail> {
        let Some(scale) = &self.scale else {
            return self.convert_from(view, i);
        };
        let View::Shader(src) = view else {
            return Err((-2, "view"));
        };
        match &scale.target {
            ScaleTarget::Slots(rtvs) => scale.pass.scale(&self.ctx, src, &rtvs[i]),
            ScaleTarget::Picture(target, picture) => {
                scale.pass.scale(&self.ctx, src, target);
                return self.convert_from(picture, i);
            }
        }
        Ok(())
    }

    /// The converter for slot `i` from a [`Self::converter_view`].
    fn convert_from(&self, view: &View, i: usize) -> Result<(), Fail> {
        let (ctx, w, h) = (&self.ctx, self.width, self.height);
        match (&self.planes, view) {
            (Planes::Composed(_), _) => Ok(()),
            (Planes::Video { conv, out }, View::Video(v)) => conv.blt(v, &out[i].1),
            (Planes::P010 { conv, out }, View::Shader(v)) => {
                conv.convert(ctx, v, &out[i].1, &out[i].2, w, h)
            }
            (Planes::Rgb10 { conv, out }, View::Shader(v)) => conv.convert(ctx, v, &out[i].1, w, h),
            (Planes::Planar { conv, y, cbcr, .. }, View::Shader(v)) => {
                conv.convert(ctx, v, &y[i].1, &cbcr[i].1, w, h)
            }
            _ => return Err((-2, "view")),
        }
        .map_err(|e| {
            tracing::warn!("encode: convert failed: {e:#}");
            (-2, "convert")
        })
    }

    /// Draw `cursor` over slot `i`'s RGB image at source size — the slot itself when it is its
    /// own scratch, else the deferred scratch. A failure loses the pointer, never the frame, and
    /// is logged once.
    fn blend(&mut self, i: usize, cursor: &CursorImage, scale: f32) {
        let fp16 = source_format(self.kind) == dxgi::DXGI_FORMAT_R16G16B16A16_FLOAT;
        if !self.slot_is_scratch() && !self.deferred[i] {
            return;
        }
        let Some((dst, target)) = self.blend_target(i) else {
            return;
        };
        // Before the draw: what the quad covers is only recoverable now.
        self.save_under(i, &dst, cursor);
        let Some((pass, _, under)) = &mut self.pointer else {
            return;
        };
        let overlay = CursorOverlay {
            x: cursor.x,
            y: cursor.y,
            w: cursor.w,
            h: cursor.h,
            rgba: Arc::clone(&cursor.rgba),
            serial: u64::from(cursor.serial),
            hot_x: cursor.hot_x,
            hot_y: cursor.hot_y,
            visible: true,
        };
        let linear_scale = if fp16 { scale } else { 0.0 };
        let invert = Inversion {
            xor: &cursor.invert,
            under,
            at: self.under.map_or((0, 0), |(_, (x, y, ..))| (x, y)),
        };
        if let Err(e) = pass.blend(
            &self.dev,
            &self.ctx,
            &target,
            &overlay,
            &invert,
            linear_scale,
        ) && !self.blend_failed
        {
            self.blend_failed = true;
            tracing::warn!("encode: cursor blend draw failed: {e:#}");
        }
    }

    /// Wrap the source's own surface as the frame `submit` takes — no pass, no slot, and no
    /// pointer, because there is no image of ours to draw one on. Only an unframed composed kind
    /// reaches this; every other kind's converter or scale pass has to run first.
    pub fn direct_frame(&self, src: &Tex, pts_ns: u64) -> CapturedFrame {
        CapturedFrame {
            width: self.width,
            height: self.height,
            pts_ns,
            format: pixel_format(self.kind),
            payload: FramePayload::D3d11(D3d11Frame {
                texture: src.clone(),
                device: self.dev.clone(),
                pyro: None,
            }),
            cursor: None,
            provenance: Provenance::UNTRACKED,
        }
    }

    /// Wrap filled slot `i` as the frame `submit` takes, after the cursor blend and the
    /// converter a deferred pass left for this thread. The planar pair signals its fence here,
    /// so the Vulkan wait orders after the pass however far apart the two threads ran.
    pub fn frame(
        &mut self,
        i: usize,
        pts_ns: u64,
        cursor: Option<(CursorImage, f32)>,
    ) -> Result<CapturedFrame, Fail> {
        let _pass = PassLock::enter(&self.mt);
        if let Some((image, scale)) = cursor {
            self.blend(i, &image, scale);
        }
        if self.deferred[i] {
            self.deferred[i] = false;
            let (_, _, view) = self.rgb[i].as_ref().ok_or((-2, "scratch"))?;
            self.convert(view, i)?;
        }
        let (texture, pyro) = match &mut self.planes {
            Planes::Composed(slots) => (slots[i].0.clone(), None),
            Planes::Video { out, .. } => (out[i].0.clone(), None),
            Planes::P010 { out, .. } => (out[i].0.clone(), None),
            Planes::Rgb10 { out, .. } => (out[i].0.clone(), None),
            Planes::Planar {
                y,
                cbcr,
                fence,
                fence_value,
                ..
            } => {
                *fence_value += 1;
                // SAFETY: `fence` is the live shared fence on this context's device; `Flush`
                // submits the queued convert + signal so the Vulkan wait can resolve.
                unsafe {
                    fence
                        .ctx4
                        .Signal(&fence.fence, *fence_value)
                        .map_err(|_| (-2, "fence"))?;
                    self.ctx.Flush();
                }
                let share = PyroFrameShare {
                    cbcr: cbcr[i].0.clone(),
                    fence_handle: Some(fence.handle.as_raw_handle() as isize),
                    fence_value: *fence_value,
                };
                (y[i].0.clone(), Some(share))
            }
        };
        Ok(CapturedFrame {
            width: self.width,
            height: self.height,
            pts_ns,
            format: pixel_format(self.kind),
            payload: FramePayload::D3d11(D3d11Frame {
                texture,
                device: self.dev.clone(),
                pyro,
            }),
            cursor: None,
            provenance: Provenance::UNTRACKED,
        })
    }
}

impl Drop for Targets {
    /// Give the slots back now. D3D11 frees a released texture at the next flush, and a
    /// device that outlives its sessions is idle after the last one.
    fn drop(&mut self) {
        self.planes = Planes::Composed(Vec::new());
        self.rgb.clear();
        self.pointer = None;
        self.scale = None;
        // SAFETY: a single call on the device's multithread-protected context.
        unsafe { self.ctx.Flush() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_frame::d3d11_map::MappedSubresource;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};

    /// A device for the pixel tests: the real adapter, else WARP, so a runner with no GPU still
    /// runs them. `None` means neither exists and the caller skips.
    fn device() -> Option<(d3d::ID3D11Device, d3d::ID3D11DeviceContext)> {
        for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let (mut dev, mut ctx) = (None, None);
            // SAFETY: plain device creation; both out-params are valid locals checked below.
            let hr = unsafe {
                d3d::D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE(core::ptr::null_mut()),
                    d3d::D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    d3d::D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
            };
            if let (Ok(()), Some(dev), Some(ctx)) = (hr, dev, ctx) {
                return Some((dev, ctx));
            }
        }
        None
    }

    /// `tex`'s bytes through a staging copy, and the row pitch they sit at. NV12 and P010 carry
    /// their chroma rows after the luma rows.
    fn staged(
        dev: &d3d::ID3D11Device,
        ctx: &d3d::ID3D11DeviceContext,
        tex: &Tex,
        (w, h): (u32, u32),
        format: dxgi::DXGI_FORMAT,
    ) -> (Vec<u8>, usize) {
        let desc = d3d::D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: dxgi::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: d3d::D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: d3d::D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut stage: Option<Tex> = None;
        // SAFETY: `desc` is a fully-initialized local and `stage` a valid out-param.
        unsafe { dev.CreateTexture2D(&desc, None, Some(&mut stage)) }.expect("staging texture");
        let stage = stage.expect("staging texture");
        // SAFETY: both textures belong to the device whose immediate context `ctx` is.
        unsafe { ctx.CopyResource(&stage, tex) };
        let m = MappedSubresource::texture(ctx, &stage, d3d::D3D11_MAP_READ).expect("map staging");
        (m.to_vec(), m.row_pitch())
    }

    /// Slot 0's pixels, through a staging copy.
    fn read_back(t: &Targets, ctx: &d3d::ID3D11DeviceContext, w: u32, h: u32) -> Vec<u8> {
        let Planes::Composed(slots) = &t.planes else {
            panic!("BGRA targets only")
        };
        let format = dxgi::DXGI_FORMAT_B8G8R8A8_UNORM;
        let (bytes, pitch) = staged(&t.dev, ctx, &slots[0].0, (w, h), format);
        bytes
            .chunks(pitch)
            .flat_map(|row| &row[..(w * 4) as usize])
            .copied()
            .collect()
    }

    /// A shader-readable `format` texture holding `px`, its rows packed.
    fn upload(
        dev: &d3d::ID3D11Device,
        (w, h): (u32, u32),
        format: dxgi::DXGI_FORMAT,
        px: &[u8],
    ) -> Tex {
        let desc = d3d::D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: dxgi::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: d3d::D3D11_USAGE_DEFAULT,
            BindFlags: d3d::D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = d3d::D3D11_SUBRESOURCE_DATA {
            pSysMem: px.as_ptr().cast(),
            SysMemPitch: px.len() as u32 / h,
            SysMemSlicePitch: 0,
        };
        let mut t: Option<Tex> = None;
        // SAFETY: `desc`/`init` are locals describing `px`, which outlives the call; `t` is a
        // valid out-param checked by `expect`.
        unsafe {
            dev.CreateTexture2D(&desc, Some(&init), Some(&mut t))
                .expect("source texture");
        }
        t.expect("source texture")
    }

    fn source(dev: &d3d::ID3D11Device, w: u32, h: u32) -> Tex {
        let pixels: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i % 251) as u8, (i % 253) as u8, (i % 241) as u8, 0xFF])
            .collect();
        upload(dev, (w, h), dxgi::DXGI_FORMAT_B8G8R8A8_UNORM, &pixels)
    }

    /// Black, white and blue thirds in `kind`'s source format: BGRA, or FP16 at 0.0 and 1.0.
    fn bands(dev: &d3d::ID3D11Device, kind: InputKind, (w, h): (u32, u32)) -> Tex {
        let fp16 = source_format(kind) == dxgi::DXGI_FORMAT_R16G16B16A16_FLOAT;
        // f16 1.0 is 0x3C00; HDR's 125.0 (0x57D0) is 10000 nits, PQ's top code.
        let one: u16 = if kind == InputKind::P010 {
            0x57D0
        } else {
            0x3C00
        };
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let [r, g, b] = [[0u8, 0, 0], [1, 1, 1], [0, 0, 1]][(i % w * 3 / w) as usize];
                if fp16 {
                    [r, g, b, 1]
                        .map(|c| if c == 0 { 0u16 } else { one })
                        .map(|c| c.to_le_bytes())
                        .concat()
                } else {
                    vec![b * 255, g * 255, r * 255, 255]
                }
            })
            .collect();
        upload(dev, (w, h), source_format(kind), &px)
    }

    fn pointer(x: i32, y: i32) -> CursorImage {
        CursorImage {
            x,
            y,
            w: 16,
            h: 16,
            hot_x: 0,
            hot_y: 0,
            rgba: Arc::new(vec![0xFF; 16 * 16 * 4]),
            invert: Arc::default(),
            serial: 1,
            visible: true,
        }
    }

    /// The save-under contract: the blend changes the slot, and the restore puts back exactly
    /// what was there. A blend that never drew would leave the two reads equal and fail here
    /// first, so a build without the quad cannot pass this by doing nothing.
    #[test]
    fn a_restored_slot_is_the_frame_the_blend_covered() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let (w, h) = (64u32, 64u32);
        let mut t = Targets::new(InputKind::Bgra, &dev, &ctx, (w, h), 1, true).expect("targets");
        let src = source(&dev, w, h);
        t.pass(&src, 0, true).expect("pass");
        let clean = read_back(&t, &ctx, w, h);

        t.blend(0, &pointer(8, 8), 0.0);
        let drawn = read_back(&t, &ctx, w, h);
        assert_ne!(clean, drawn, "the cursor quad drew nothing");

        t.restore_under(0).expect("restore");
        assert_eq!(read_back(&t, &ctx, w, h), clean, "restore left the pointer");
    }

    /// A pointer whose left half inverts and whose right half is the transparent field.
    fn beam(x: i32, y: i32) -> CursorImage {
        let layer = |inverted: [u8; 4]| -> Arc<Vec<u8>> {
            let px = |i| if i % 16 < 8 { inverted } else { [0; 4] };
            Arc::new((0..256).flat_map(px).collect())
        };
        CursorImage {
            rgba: layer(pf_driver_proto::cursor::INVERT_RGBA),
            invert: layer([0xFF; 4]),
            ..pointer(x, y)
        }
    }

    /// An I-beam's pixels show as the opposite of what is under them, on any background, and its
    /// other pixels leave the picture alone, also where it hangs off an edge.
    #[test]
    fn an_inverting_pointer_shows_the_opposite_of_the_picture() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let (w, h) = (64u32, 64u32);
        let mut t = Targets::new(InputKind::Bgra, &dev, &ctx, (w, h), 1, true).expect("targets");
        t.pass(&source(&dev, w, h), 0, true).expect("pass");
        let clean = read_back(&t, &ctx, w, h);

        for (left, top) in [(8, 8), (-4, 56)] {
            t.blend(0, &beam(left, top), 0.0);
            let drawn = read_back(&t, &ctx, w, h);
            for (i, (was, is)) in clean.chunks(4).zip(drawn.chunks(4)).enumerate() {
                let (x, y) = (i as i32 % w as i32, i as i32 / w as i32);
                let want = if (left..left + 8).contains(&x) && (top..top + 16).contains(&y) {
                    [255 - was[0], 255 - was[1], 255 - was[2]]
                } else {
                    [was[0], was[1], was[2]]
                };
                let off = (0..3).map(|c| want[c].abs_diff(is[c])).max();
                assert!(off <= Some(1), "({x},{y}): {was:?} became {is:?}");
            }
            t.restore_under(0).expect("restore");
            assert_eq!(read_back(&t, &ctx, w, h), clean, "restore left the pointer");
        }
    }

    /// On an HDR desktop SDR content ends at the desktop's SDR white, not at 1.0, and that is
    /// what a pixel inverts against. Content brighter than that turns black.
    #[test]
    fn an_inverting_pointer_on_an_hdr_desktop_uses_its_sdr_white() {
        const WHITE: f32 = 3.0;
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let linear = |code: f32| match code / 255.0 {
            v if v <= 0.04045 => v / 12.92,
            v => ((v + 0.055) / 1.055).powf(2.4),
        };
        // Zero and positive normal values are all this holds.
        let half = |v: f32| match v.to_bits() {
            0 => 0u16,
            b => ((b >> 13) - (112 << 10)) as u16,
        };
        let float = |h: u16| match h {
            0 => 0.0,
            h => f32::from_bits((u32::from(h) + (112 << 10)) << 13),
        };
        // One gray per row; the last two are HDR highlights.
        let rows: Vec<f32> = (0..16)
            .map(|y| match y {
                14.. => WHITE * (y - 12) as f32,
                y => WHITE * linear(y as f32 * 255.0 / 13.0),
            })
            .collect();
        let px: Vec<u8> = (rows.iter())
            .flat_map(|&v| [half(v), half(v), half(v), half(1.0)].repeat(16))
            .flat_map(u16::to_le_bytes)
            .collect();
        let (kind, size) = (InputKind::Rgb10, (16u32, 16u32));
        let mut t = Targets::new(kind, &dev, &ctx, size, 1, true).expect("targets");
        let src = upload(&dev, size, source_format(kind), &px);
        t.pass(&src, 0, true).expect("pass");
        t.blend(0, &beam(0, 0), WHITE);

        let scratch = t.rgb[0].as_ref().expect("scratch").0.clone();
        let (bytes, pitch) = staged(&dev, &ctx, &scratch, size, source_format(kind));
        for (y, &was) in rows.iter().enumerate() {
            let red = |x: usize| {
                let at = y * pitch + x * 8;
                float(u16::from_le_bytes([bytes[at], bytes[at + 1]]))
            };
            let want = WHITE * linear((13 - y.min(13)) as f32 * 255.0 / 13.0);
            assert!(
                (red(3) - want).abs() < 0.02,
                "row {y}: {was} became {}",
                red(3)
            );
            assert!((red(12) - was).abs() < 0.02, "row {y}: the field changed");
        }
    }

    /// A pass with no pointer to draw keeps no copy, and the slot says so.
    #[test]
    fn only_a_deferred_pass_leaves_a_picture_to_draw_on() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let (kind, size) = (InputKind::Rgb10, (64u32, 64u32));
        let mut t = Targets::new(kind, &dev, &ctx, size, 1, true).expect("targets");
        let src = bands(&dev, kind, size);
        t.pass(&src, 0, false).expect("pass");
        assert!(!t.plated(0) && t.restore_under(0).is_err());
        assert!(t.rgb[0].is_none(), "a hidden pointer costs no copy");
        t.pass(&src, 0, true).expect("pass");
        assert!(t.plated(0) && t.restore_under(0).is_ok());
    }

    /// A pointer hanging off the edge saves only the part the blend can write, and the restore
    /// puts that part back — the clip is what keeps the copy inside both textures.
    #[test]
    fn a_pointer_off_the_edge_restores_the_part_that_landed() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let (w, h) = (64u32, 64u32);
        let mut t = Targets::new(InputKind::Bgra, &dev, &ctx, (w, h), 1, true).expect("targets");
        let src = source(&dev, w, h);
        t.pass(&src, 0, true).expect("pass");
        let clean = read_back(&t, &ctx, w, h);

        t.blend(0, &pointer(-8, 56), 0.0);
        assert_ne!(
            clean,
            read_back(&t, &ctx, w, h),
            "the cursor quad drew nothing"
        );
        t.restore_under(0).expect("restore");
        assert_eq!(read_back(&t, &ctx, w, h), clean, "restore left the pointer");

        // Wholly outside: nothing saved, nothing to put back, and no stale rectangle kept.
        t.blend(0, &pointer(200, 200), 0.0);
        t.restore_under(0).expect("restore");
        assert_eq!(read_back(&t, &ctx, w, h), clean);
    }

    /// The quad and the patch are built with the slots. A device that made neither sends the
    /// frame without a pointer, and the slot stays clean for the next pointer move.
    #[test]
    fn a_pointer_that_cannot_be_lifted_off_is_not_drawn() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let (w, h) = (64u32, 64u32);
        let mut t = Targets::new(InputKind::Bgra, &dev, &ctx, (w, h), 1, true).expect("targets");
        assert!(
            t.pointer.is_some(),
            "the first pointer would build its pass"
        );
        t.pass(&source(&dev, w, h), 0, true).expect("pass");
        let clean = read_back(&t, &ctx, w, h);

        t.pointer = None;
        t.frame(0, 0, Some((pointer(8, 8), 0.0))).expect("frame");
        assert_eq!(read_back(&t, &ctx, w, h), clean);
        t.restore_under(0).expect("nothing to lift off");
    }

    /// Another thread's call on the context waits for the whole pass, not for one draw.
    #[test]
    fn a_pass_keeps_other_threads_off_the_context() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let t = Targets::new(InputKind::Bgra, &dev, &ctx, (64, 64), 1, true).expect("targets");
        let done = Arc::new(AtomicBool::new(false));
        let pass = PassLock::enter(&t.mt);
        let other = std::thread::spawn({
            let done = done.clone();
            move || {
                // SAFETY: a single call on the live, multithread-protected context.
                unsafe { ctx.Flush() };
                done.store(true, Ordering::SeqCst);
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!done.load(Ordering::SeqCst), "a call landed inside a pass");
        drop(pass);
        other.join().expect("join");
    }

    /// A framed slot holds the source scaled to the encode size, and a pointer blended at
    /// source size lands at half its place. Flats wider than the kernel come through exactly.
    #[test]
    fn a_framed_slot_holds_the_scaled_picture() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let framing = Framing {
            source: (64, 64),
            crop: [0, 0, 64, 64],
            encode: (32, 32),
        };
        let mut t = Targets::new(InputKind::Bgra, &dev, &ctx, (32, 32), 1, true)
            .and_then(|t| t.framed(&framing))
            .expect("framed targets");
        let dark = [0x20u8, 0x40, 0x80, 0xFF];
        let src = upload(
            &dev,
            (64, 64),
            dxgi::DXGI_FORMAT_B8G8R8A8_UNORM,
            &dark.repeat(64 * 64),
        );
        t.pass(&src, 0, false).expect("pass");
        let flat = read_back(&t, &ctx, 32, 32);
        assert!(
            flat.chunks(4).all(|p| p == dark),
            "a flat source scaled unevenly"
        );

        // Deferred, with the pointer at source (32, 32): output (20, 20) reads source 35..=47,
        // all pointer; output (4, 4) reads 3..=15, all desktop.
        t.pass(&src, 0, true).expect("deferred pass");
        t.frame(0, 0, Some((pointer(32, 32), 0.0))).expect("frame");
        let got = read_back(&t, &ctx, 32, 32);
        let at = |x: usize, y: usize| &got[(y * 32 + x) * 4..][..4];
        assert_eq!(
            at(20, 20),
            [0xFF; 4],
            "the pointer did not scale with the picture"
        );
        assert_eq!(at(4, 4), dark);
    }

    /// Each YUV converter writes the range it was built for. In 10-bit codes, black's Y, white's
    /// Y and blue's Cb are 0, 1023, 1023 at full range and 64, 940, 960 at studio. HDR checks
    /// luma only: BT.709 blue is not BT.2020 blue. Each runs from the source and from a deferred
    /// copy, unframed and scaled to half. The video-engine kinds need a video device, which WARP
    /// lacks.
    #[test]
    fn the_converters_write_the_advertised_range() {
        let Some((dev, ctx)) = device() else {
            eprintln!("no D3D11 device (not even WARP) — skipping");
            return;
        };
        let (w, h) = (96u32, 32u32);
        let video = dev.cast::<d3d::ID3D11VideoDevice>().is_ok();
        for kind in [
            InputKind::Nv12,
            InputKind::P010Sdr,
            InputKind::P010Wcg,
            InputKind::P010,
        ] {
            if matches!(kind, InputKind::Nv12 | InputKind::P010Sdr) && !video {
                eprintln!("{kind:?}: no video device — skipping");
                continue;
            }
            for case in 0..8u32 {
                let (full_range, defer, by) = (case & 1 == 0, case & 2 != 0, 1 + (case >> 2));
                let source = (w * by, h * by);
                let framing = Framing {
                    source,
                    crop: [0, 0, source.0, source.1],
                    encode: (w, h),
                };
                let mut t = Targets::new(kind, &dev, &ctx, (w, h), 1, full_range)
                    .and_then(|t| t.framed(&framing))
                    .expect("targets");
                t.pass(&bands(&dev, kind, source), 0, defer).expect("pass");
                t.frame(0, 0, None).expect("frame");
                let (tex, format) = match &t.planes {
                    Planes::Video { out, .. } if kind == InputKind::Nv12 => {
                        (&out[0].0, dxgi::DXGI_FORMAT_NV12)
                    }
                    Planes::Video { out, .. } => (&out[0].0, dxgi::DXGI_FORMAT_P010),
                    Planes::P010 { out, .. } => (&out[0].0, dxgi::DXGI_FORMAT_P010),
                    _ => unreachable!("{kind:?} is a YUV kind"),
                };
                let (bytes, pitch) = staged(&dev, &ctx, tex, (w, h), format);
                // The sample at `row` and `col` as a 10-bit code; NV12's 8-bit ones widen by 4.
                let code = |row: u32, col: u32| -> u16 {
                    let at = row as usize * pitch;
                    if format == dxgi::DXGI_FORMAT_P010 {
                        let i = at + 2 * col as usize;
                        u16::from_le_bytes([bytes[i], bytes[i + 1]]) >> 6
                    } else {
                        u16::from(bytes[at + col as usize]) << 2
                    }
                };
                // Luma at mid-height; Cb is the even sample of a chroma row's pair, and 5w/6 is even.
                let got = [
                    code(h / 2, w / 6),
                    code(h / 2, w / 2),
                    code(h + h / 4, 5 * w / 6),
                ];
                let want = if full_range {
                    [0, 1023, 1023]
                } else {
                    [64, 940, 960]
                };
                let checked = if kind == InputKind::P010 { 2 } else { 3 };
                assert!(
                    got.iter()
                        .zip(want)
                        .take(checked)
                        .all(|(g, e)| g.abs_diff(e) <= 4),
                    "{kind:?} full_range {full_range} defer {defer} 1/{by}: {got:?}, want {want:?}"
                );
            }
        }
    }
}
