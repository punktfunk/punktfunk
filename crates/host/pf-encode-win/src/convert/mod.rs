//! D3D11 colour converters shared by capture and encode: FP16 scRGB → P010
//! ([`HdrP010Converter`]) and → packed 10-bit ([`HdrRgb10Converter`]), BGRA →
//! PyroWave planes ([`BgraToYuvPlanes`]), the video-engine CSC
//! ([`VideoConverter`]), the cursor blend ([`CursorBlendPass`]), and the scale pass a
//! framed session runs before them ([`ReframePass`]). HLSL is compiled at first use, once
//! per process, through [`compile_shader`]. [`hdr_p010_selftest_at`] and [`reframe_selftest_at`]
//! check the P010 converter and the scale pass on a real GPU.

mod cursor_blend;
pub use cursor_blend::{CursorBlendPass, Inversion};
mod reframe;
pub use reframe::ReframePass;
pub(crate) mod selftest;
pub use selftest::{hdr_p010_convert_bars_on_luid, hdr_p010_selftest_at, reframe_selftest_at};

use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeMap;
use std::ffi::{c_void, CStr};
use std::sync::{Arc, Mutex, PoisonError};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER,
    D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RENDER_TARGET_VIEW_DESC_0,
    D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_RTV,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM};

/// A shader's source and profile.
type ShaderKey = (String, &'static CStr);

/// Compiled bytecode. Every source is a constant of this module, so the map stays small, and an
/// encoder that opens again compiles nothing while its stream waits.
static SHADERS: Mutex<BTreeMap<ShaderKey, Arc<[u8]>>> = Mutex::new(BTreeMap::new());

/// The bytecode of `src`'s `main` for `profile` (`vs_5_0`, `ps_5_0`), compiled once per process.
fn compile_shader(src: &str, profile: &'static CStr) -> Result<Arc<[u8]>> {
    let mut shaders = SHADERS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (src.to_owned(), profile);
    if let Some(code) = shaders.get(&key) {
        return Ok(code.clone());
    }
    // SAFETY: `D3DCompile` reads `src.as_ptr()` for exactly `src.len()` bytes (a live `&str` that
    // outlives the synchronous call) plus two NUL-terminated strings, a literal and a `CStr`;
    // `&mut blob` / `Some(&mut errs)` are live out-params. Both `slice::from_raw_parts` calls pair
    // a blob's OWN `GetBufferPointer` with its OWN `GetBufferSize` while that blob is still alive,
    // and the slice is copied (`to_string` / `into`) before it goes out of scope.
    let code: Arc<[u8]> = unsafe {
        let mut blob: Option<ID3DBlob> = None;
        let mut errs: Option<ID3DBlob> = None;
        let r = D3DCompile(
            src.as_ptr() as *const c_void,
            src.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            PCSTR(profile.as_ptr().cast()),
            0,
            0,
            &mut blob,
            Some(&mut errs),
        );
        if r.is_err() {
            let msg = errs
                .as_ref()
                .map(|e| {
                    let p = e.GetBufferPointer() as *const u8;
                    String::from_utf8_lossy(std::slice::from_raw_parts(p, e.GetBufferSize()))
                        .to_string()
                })
                .unwrap_or_default();
            bail!("D3DCompile: {msg}");
        }
        let blob = blob.context("no shader blob")?;
        let p = blob.GetBufferPointer() as *const u8;
        std::slice::from_raw_parts(p, blob.GetBufferSize()).into()
    };
    shaders.insert(key, code.clone());
    Ok(code)
}

/// Fullscreen-triangle vertex shader every pass in `convert` draws with (3 verts, no input
/// layout).
const HDR_VS: &str = r"
struct VOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VOut main(uint vid : SV_VertexID) {
    float2 uv = float2((vid << 1) & 2, vid & 2);
    VOut o;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv;
    return o;
}
";

/// scRGB FP16 → BT.2020 PQ, the HDR curve: `encode_scrgb` plus the matrix the CSC applies to
/// its result. scRGB 1.0 = 80 nits; negative scRGB is wide-gamut colour, so the primaries
/// convert first and `pq_oetf` clamps after.
const CURVE_PQ2020: &str = r"
static const float3x3 BT709_TO_BT2020 = {
    0.627403914, 0.329283038, 0.043313048,
    0.069097292, 0.919540405, 0.011362303,
    0.016391439, 0.088013308, 0.895595253
};
float3 pq_oetf(float3 L) {
    // L is 1.0 = 10000 nits (ST 2084).
    const float m1 = 0.1593017578125;
    const float m2 = 78.84375;
    const float c1 = 0.8359375;
    const float c2 = 18.8515625;
    const float c3 = 18.6875;
    float3 Lp = pow(saturate(L), m1);
    return pow((c1 + c2 * Lp) / (1.0 + c3 * Lp), m2);
}
float3 encode_scrgb(float3 scrgb) {
    return pq_oetf(mul(BT709_TO_BT2020, scrgb * 80.0) / 10000.0);
}
// BT.2020 non-constant luminance.
static const float KR = 0.2627;
static const float KG = 0.6780;
static const float KB = 0.0593;
static const float CB_DIV = 1.8814;
static const float CR_DIV = 1.4746;
";

/// scRGB FP16 → sRGB-coded BT.709, the SDR wide-colour curve. Display-referred: 1.0 is the
/// panel's white. Colour outside BT.709 clips, since the stream is BT.709 SDR.
const CURVE_SRGB709: &str = r"
float3 encode_scrgb(float3 scrgb) {
    float3 L = saturate(scrgb);
    float3 lo = 12.92 * L;
    float3 hi = 1.055 * pow(L, 1.0 / 2.4) - 0.055;
    return L <= 0.0031308 ? lo : hi;
}
static const float KR = 0.2126;
static const float KG = 0.7152;
static const float KB = 0.0722;
static const float CB_DIV = 1.8556;
static const float CR_DIV = 1.5748;
";

/// What the P010 and packed-10-bit passes share, behind a curve ([`CURVE_PQ2020`] or
/// [`CURVE_SRGB709`]) that defines `encode_scrgb` and the matrix.
const P010_COMMON: &str = r"
Texture2D<float4> tx : register(t0);
SamplerState sm : register(s0);
// P010 stores the 10-bit code in the high 10 bits (code10 << 6). As R16_UNORM
// the float that maps to that u16 is code10*64 / 65535.0; round first, a decoder truncates.
float code10_to_unorm(float code10) { return (round(code10) * 64.0) / 65535.0; }
";

/// The P010 passes' CSC at full range: Y′ → [0, 1023]; Cb/Cr → 512 ± 511.5, in [0, 1023].
const CSC_FULL: &str = r"
float y_code(float3 e) {
    float y = KR * e.r + KG * e.g + KB * e.b;                    // [0,1]
    return clamp(1023.0 * y, 0.0, 1023.0);
}
float2 cbcr_code(float3 e) {
    float y = KR * e.r + KG * e.g + KB * e.b;
    float cb = (e.b - y) / CB_DIV;                               // ~[-0.5, 0.5]
    float cr = (e.r - y) / CR_DIV;
    float cbc = 512.0 + 1023.0 * cb;
    float crc = 512.0 + 1023.0 * cr;
    return float2(clamp(cbc, 0.0, 1023.0), clamp(crc, 0.0, 1023.0));
}
";

/// The same CSC at studio range: Y′ → [64, 940]; Cb/Cr → 512 ± 448, in [64, 960].
const CSC_STUDIO: &str = r"
float y_code(float3 e) {
    float y = KR * e.r + KG * e.g + KB * e.b;
    return clamp(64.0 + 876.0 * y, 64.0, 940.0);
}
float2 cbcr_code(float3 e) {
    float y = KR * e.r + KG * e.g + KB * e.b;
    float cb = (e.b - y) / CB_DIV;
    float cr = (e.r - y) / CR_DIV;
    float cbc = 512.0 + 896.0 * cb;
    float crc = 512.0 + 896.0 * cr;
    return float2(clamp(cbc, 64.0, 960.0), clamp(crc, 64.0, 960.0));
}
";

/// `pass` with its `#include_common` replaced by `curve` followed by `common`. D3DCompile has no
/// include handler here.
fn with_curve(pass: &str, curve: &str, common: &str) -> String {
    pass.replace("#include_common", &[curve, common].concat())
}

/// P010 luma: full-res Y′ into plane 0 (`R16_UNORM`).
const HDR_P010_Y_PS: &str = r"
#include_common
float main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float yc = y_code(encode_scrgb(tx.Sample(sm, uv).rgb));
    return code10_to_unorm(yc);
}
";

/// P010 chroma: half-res interleaved (Cb,Cr) on plane 1 (`R16G16_UNORM`).
/// Left-cosited (H.273 chroma_loc type 0, the unsignaled default): a [1 2 1] filter
/// centred on the even luma column, over both rows, in scRGB-linear, then the curve + Cb/Cr.
/// Without the side taps the odd column never reaches chroma and 1-px colour aliases;
/// a 2×2 box is centre-sited and shifts chroma half a luma pixel. The PyroWave pass
/// uses the same taps. `inv_src` = (1/srcW, 1/srcH).
const HDR_P010_UV_PS: &str = r"
#include_common
cbuffer C : register(b0) { float2 inv_src; float2 pad; };
float3 left_taps(float2 c, float hx) {
    return tx.Sample(sm, c - float2(2.0 * hx, 0.0)).rgb + 2.0 * tx.Sample(sm, c).rgb
         + tx.Sample(sm, c + float2(2.0 * hx, 0.0)).rgb;
}
float2 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    // `uv` is the chroma texel centre (middle of the 2×2 luma block). The even (left)
    // column's two centres sit at uv + (-h.x, ±h.y); point sampling clamps at the edge.
    float2 h = inv_src * 0.5;
    float3 scrgb = (left_taps(uv + float2(-h.x, -h.y), h.x)
                  + left_taps(uv + float2(-h.x,  h.y), h.x)) * 0.125;
    float2 cc = cbcr_code(encode_scrgb(scrgb));
    return float2(code10_to_unorm(cc.x), code10_to_unorm(cc.y));
}
";

/// scRGB FP16 → `R10G10B10A2` (BT.2020 PQ, or sRGB BT.709 for SDR wide colour; full-range
/// RGB), one full-res pass. NVENC takes packed 10-bit RGB as `NV_ENC_BUFFER_FORMAT_ABGR10` and
/// CSCs to YUV itself, at 4:4:4 when the session negotiated it. Colour math is the curve's
/// `encode_scrgb`.
///
/// DXGI `R10G10B10A2_UNORM` stores R in the low 10 bits, which NVENC names
/// `ABGR10` (A2B10G10R10 from the MSB). Same as SDR `B8G8R8A8` vs `ARGB`.
/// The shader writes RGB; no swizzle.
pub struct HdrRgb10Converter {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
}

/// R10G10B10A2 pass: the curve's coded RGB into the packed 10-bit target. Both curves
/// clamp; the UNORM RT would anyway.
const HDR_RGB10_PS: &str = r"
#include_common
float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    return float4(encode_scrgb(tx.Sample(sm, uv).rgb), 1.0);
}
";

impl HdrRgb10Converter {
    /// FP16 scRGB in, PQ-encoded BT.2020 RGB out.
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        Self::from_ps(device, with_curve(HDR_RGB10_PS, CURVE_PQ2020, P010_COMMON))
    }

    /// SDR wide colour: FP16 scRGB in, sRGB-coded BT.709 RGB out at 10 bits.
    pub fn new_sdr_fp16(device: &ID3D11Device) -> Result<Self> {
        Self::from_ps(device, with_curve(HDR_RGB10_PS, CURVE_SRGB709, P010_COMMON))
    }

    fn from_ps(device: &ID3D11Device, src: String) -> Result<Self> {
        // SAFETY: every call is a `?`-checked D3D11 method on the live `device` borrow, over
        // fully-initialized stack descriptors and live `Option` out-params. Each created COM
        // interface owns its own reference, and no raw pointer outlives the call that produced it.
        unsafe {
            let vsb = compile_shader(HDR_VS, c"vs_5_0")?;
            let psb = compile_shader(&src, c"ps_5_0")?;
            let mut vs = None;
            device.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            let mut ps = None;
            device.CreatePixelShader(&psb, None, Some(&mut ps))?;
            // POINT: 1:1 full-res, each RT pixel is one source texel centre.
            // Filtering would only blur it.
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sd, Some(&mut sampler))?;
            Ok(Self {
                vs: vs.context("rgb10 vs")?,
                ps: ps.context("rgb10 ps")?,
                sampler: sampler.context("rgb10 sampler")?,
            })
        }
    }

    /// Non-planar RTV of the packed 10-bit output. Once per pool slot, never per frame.
    pub fn rtv(device: &ID3D11Device, dst: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
        // SAFETY: one `?`-checked `CreateRenderTargetView` on the live `device` borrow, with a
        // fully-initialized descriptor local whose address is taken only for the synchronous call,
        // plus a live `Option` out-param.
        unsafe {
            let desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: DXGI_FORMAT_R10G10B10A2_UNORM,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                },
            };
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device
                .CreateRenderTargetView(
                    dst,
                    Some(&desc as *const D3D11_RENDER_TARGET_VIEW_DESC),
                    Some(&mut rtv),
                )
                .context("CreateRenderTargetView(R10G10B10A2 out slot)")?;
            rtv.context("rgb10 rtv null")
        }
    }

    pub fn convert(
        &self,
        ctx: &ID3D11DeviceContext,
        src_srv: &ID3D11ShaderResourceView,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
    ) -> Result<()> {
        // SAFETY: all D3D11 work runs on the caller's live `ctx` borrow over borrowed slices of
        // fully-initialized locals and clones of the caller's live SRV/RTV. No raw pointers and no
        // mapping on this path.
        unsafe {
            ctx.OMSetBlendState(None, None, 0xffff_ffff); // opaque overwrite
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src_srv.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.PSSetShader(&self.ps, None);
            ctx.Draw(3, 0);
            // Unbind so the next frame can re-RTV and NVENC can read.
            ctx.OMSetRenderTargets(Some(&[None]), None);
            ctx.PSSetShaderResources(0, Some(&[None]));
            Ok(())
        }
    }
}

/// scRGB FP16 → P010 (BT.2020 PQ, or BT.709 for SDR wide colour; 10-bit full range or
/// studio) in two shader passes (full-res luma, half-res chroma). NVIDIA's D3D11
/// VideoProcessor cannot do RGB→P010 (renders green). One per capture device; rebuilt on
/// device recreate.
///
/// Plane writes are planar RTVs of one P010 texture: `R16_UNORM` = plane 0
/// luma, `R16G16_UNORM` = plane 1 chroma. Needs D3D11.3+; a rejected plane
/// format fails the session — there is no runtime fallback.
pub struct HdrP010Converter {
    vs: ID3D11VertexShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    /// Chroma-pass `inv_src` = (1/srcW, 1/srcH), 16 bytes. Immutable: source size
    /// is fixed for this converter, which is already rebuilt on mode change.
    cbuf: ID3D11Buffer,
}

impl HdrP010Converter {
    /// `w`/`h` are the source size baked into the immutable chroma constant buffer.
    /// Rebuild if they change — a session that re-opens at a new mode drops this converter.
    pub fn new(device: &ID3D11Device, w: u32, h: u32, full_range: bool) -> Result<Self> {
        let csc = if full_range { CSC_FULL } else { CSC_STUDIO };
        Self::with(device, w, h, CURVE_PQ2020, csc)
    }

    /// SDR wide colour: FP16 scRGB → P010 BT.709 at 10 bits, full range or studio.
    pub fn new_sdr_fp16(device: &ID3D11Device, w: u32, h: u32, full_range: bool) -> Result<Self> {
        let csc = if full_range { CSC_FULL } else { CSC_STUDIO };
        Self::with(device, w, h, CURVE_SRGB709, csc)
    }

    fn with(device: &ID3D11Device, w: u32, h: u32, curve: &str, csc: &str) -> Result<Self> {
        // SAFETY: every call is a `?`-checked D3D11 method on the live `device` borrow, over
        // fully-initialized stack descriptors and live `Option` out-params. Each created COM
        // interface owns its own reference, and no raw pointer outlives the call that produced it.
        unsafe {
            let common = [P010_COMMON, csc].concat();
            let y_src = with_curve(HDR_P010_Y_PS, curve, &common);
            let uv_src = with_curve(HDR_P010_UV_PS, curve, &common);
            let vsb = compile_shader(HDR_VS, c"vs_5_0")?;
            let yb = compile_shader(&y_src, c"ps_5_0")?;
            let uvb = compile_shader(&uv_src, c"ps_5_0")?;
            let mut vs = None;
            device.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            let mut ps_y = None;
            device.CreatePixelShader(&yb, None, Some(&mut ps_y))?;
            let mut ps_uv = None;
            device.CreatePixelShader(&uvb, None, Some(&mut ps_uv))?;
            let sd = D3D11_SAMPLER_DESC {
                // POINT: Y samples one texel centre; UV takes two explicit left-column
                // taps and averages in the shader. Filtering would blur those taps.
                Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sd, Some(&mut sampler))?;
            // `inv_src` is fixed for this source size; IMMUTABLE so convert never Maps.
            let inv_src: [f32; 4] = [1.0 / w.max(1) as f32, 1.0 / h.max(1) as f32, 0.0, 0.0];
            let cbd = D3D11_BUFFER_DESC {
                ByteWidth: 16, // float2 inv_src + float2 pad
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: inv_src.as_ptr().cast(),
                SysMemPitch: 0,
                SysMemSlicePitch: 0,
            };
            let mut cbuf = None;
            device.CreateBuffer(&cbd, Some(&init), Some(&mut cbuf))?;
            Ok(Self {
                vs: vs.context("p010 vs")?,
                ps_y: ps_y.context("p010 y ps")?,
                ps_uv: ps_uv.context("p010 uv ps")?,
                sampler: sampler.context("p010 sampler")?,
                cbuf: cbuf.context("p010 cbuf")?,
            })
        }
    }

    /// Per-plane RTV of P010 `dst`: `R16_UNORM` = plane 0 luma, `R16G16_UNORM` =
    /// plane 1 chroma (format selects the plane). Once per pool slot, not per
    /// frame. Fails if the driver rejects planar RTVs (D3D11.3+ required).
    pub fn plane_rtv(
        device: &ID3D11Device,
        dst: &ID3D11Texture2D,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11RenderTargetView> {
        // SAFETY: one `?`-checked `CreateRenderTargetView` on the live `device` borrow, with a
        // fully-initialized `D3D11_RENDER_TARGET_VIEW_DESC` local whose address is taken only for the
        // duration of the synchronous call, plus a live `Option` out-param.
        unsafe {
            let desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                },
            };
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            device
            .CreateRenderTargetView(
                dst,
                Some(&desc as *const D3D11_RENDER_TARGET_VIEW_DESC),
                Some(&mut rtv),
            )
            .with_context(|| {
                format!("CreateRenderTargetView(P010 plane, format={format:?}) — driver may not support planar RTVs")
            })?;
            rtv.context("p010 plane rtv null")
        }
    }

    /// Convert `src_srv` (FP16 scRGB, WxH) into P010 via caller-built plane RTVs
    /// ([`Self::plane_rtv`]). `w`/`h` are full luma dims (even) and must match
    /// construction. Views live on the pool slot so this path never
    /// `CreateRenderTargetView`s per frame.
    pub fn convert(
        &self,
        ctx: &ID3D11DeviceContext,
        src_srv: &ID3D11ShaderResourceView,
        y_rtv: &ID3D11RenderTargetView,
        uv_rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
    ) -> Result<()> {
        // SAFETY: all D3D11 work runs on the caller's live `ctx` borrow over borrowed slices of
        // fully-initialized locals (the viewports) and clones of the caller's live SRV/RTVs. No raw
        // pointers and no mapping on this path.
        unsafe {
            ctx.OMSetBlendState(None, None, 0xffff_ffff); // opaque overwrite
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src_srv.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

            let vp_y = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp_y]));
            ctx.OMSetRenderTargets(Some(&[Some(y_rtv.clone())]), None);
            ctx.PSSetShader(&self.ps_y, None);
            ctx.Draw(3, 0);
            ctx.OMSetRenderTargets(Some(&[None]), None);

            let vp_uv = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (w / 2) as f32,
                Height: (h / 2) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp_uv]));
            ctx.OMSetRenderTargets(Some(&[Some(uv_rtv.clone())]), None);
            ctx.PSSetShader(&self.ps_uv, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.Draw(3, 0);

            // Unbind so the next frame can re-RTV and NVENC can read.
            ctx.OMSetRenderTargets(Some(&[None]), None);
            ctx.PSSetShaderResources(0, Some(&[None]));
            Ok(())
        }
    }
}

/// PyroWave luma: full-res Y′ into `R8_UNORM`. BT.709 full range from 8-bit sRGB
/// BGRA, byte-identical to the full-range branch of Linux `rgb2yuv.comp` `lumaY`.
/// `Load` (not Sample) so RTV pixel (x,y) is source texel (x,y).
const PYRO_Y_PS: &str = r"
Texture2D<float4> tx : register(t0);
float main(float4 pos : SV_POSITION) : SV_TARGET {
    float3 c = tx.Load(int3(int2(pos.xy), 0)).rgb;
    return 0.2126*c.r + 0.7152*c.g + 0.0722*c.b;
}
";

/// PyroWave chroma: half-res interleaved CbCr into `R8G8_UNORM`. Left-sited (H.273 type 0)
/// [1 2 1] over columns p.x-1..p.x+1, averaged in light, then BT.709 full-range Cb/Cr of the
/// sRGB-coded mean. Six equal taps keep their coded value. Even dimensions keep p.x+1 in-bounds.
const PYRO_UV_PS: &str = r"
Texture2D<float4> tx : register(t0);
float3 srgb_to_light(float3 e) {
    return e <= 0.04045 ? e / 12.92 : pow((e + 0.055) / 1.055, 2.4);
}
float3 light_to_srgb(float3 l) {
    return l <= 0.0031308 ? l * 12.92 : 1.055 * pow(l, 1.0 / 2.4) - 0.055;
}
float2 main(float4 pos : SV_POSITION) : SV_TARGET {
    int2 p = int2(pos.xy) * 2;
    int2 l = int2(max(p.x - 1, 0), p.y);
    float3 c00 = tx.Load(int3(p,             0)).rgb;
    float3 c10 = tx.Load(int3(p + int2(1,0), 0)).rgb;
    float3 c01 = tx.Load(int3(p + int2(0,1), 0)).rgb;
    float3 c11 = tx.Load(int3(p + int2(1,1), 0)).rgb;
    float3 cl0 = tx.Load(int3(l,             0)).rgb;
    float3 cl1 = tx.Load(int3(l + int2(0,1), 0)).rgb;
    float3 lo = min(min(min(c00, c10), min(c01, c11)), min(cl0, cl1));
    float3 hi = max(max(max(c00, c10), max(c01, c11)), max(cl0, cl1));
    float3 a = c00;
    [branch] if (any(lo != hi)) {
        a = light_to_srgb((srgb_to_light(cl0) + 2.0 * srgb_to_light(c00) + srgb_to_light(c10)
            + srgb_to_light(cl1) + 2.0 * srgb_to_light(c01) + srgb_to_light(c11)) * 0.125);
    }
    float u = 128.0/255.0 - 0.1146*a.r - 0.3854*a.g + 0.5000*a.b;
    float v = 128.0/255.0 + 0.5000*a.r - 0.4542*a.g - 0.0458*a.b;
    return float2(u, v);
}
";

/// PyroWave 4:4:4 chroma: full-res, per-pixel. Windows twin of `rgb2yuv444.comp`.
const PYRO_UV444_PS: &str = r"
Texture2D<float4> tx : register(t0);
float2 main(float4 pos : SV_POSITION) : SV_TARGET {
    float3 c = tx.Load(int3(int2(pos.xy), 0)).rgb;
    float u = 128.0/255.0 - 0.1146*c.r - 0.3854*c.g + 0.5000*c.b;
    float v = 128.0/255.0 + 0.5000*c.r - 0.4542*c.g - 0.0458*c.b;
    return float2(u, v);
}
";

/// Shared 10-bit PyroWave math from FP16: the curve's coded RGB → 10-bit full-range codes
/// packed into 16-bit UNORM. Same CSC as [`CSC_FULL`], over `Load`ed texels so the passes
/// stay texel-exact like the SDR twins.
const PYRO_FP16_COMMON: &str = r"
Texture2D<float4> tx : register(t0);
float y_unorm(float3 e) {
    float y = KR * e.r + KG * e.g + KB * e.b;
    float code = clamp(round(1023.0 * y), 0.0, 1023.0);
    return (code * 64.0) / 65535.0;
}
float2 cbcr_unorm(float3 e) {
    float y = KR * e.r + KG * e.g + KB * e.b;
    float cbc = clamp(round(512.0 + 1023.0 * (e.b - y) / CB_DIV), 0.0, 1023.0);
    float crc = clamp(round(512.0 + 1023.0 * (e.r - y) / CR_DIV), 0.0, 1023.0);
    return float2((cbc * 64.0) / 65535.0, (crc * 64.0) / 65535.0);
}
";

/// PyroWave 10-bit luma from FP16: full-res Y′ full-range codes into `R16_UNORM`.
const PYRO_HDR_Y_PS: &str = r"
#include_common
float main(float4 pos : SV_POSITION) : SV_TARGET {
    return y_unorm(encode_scrgb(tx.Load(int3(int2(pos.xy), 0)).rgb));
}
";

/// PyroWave 10-bit 4:2:0 chroma from FP16: half-res, left-sited [1 2 1] like the SDR pass,
/// averaged in scRGB-linear, then the curve + full-range Cb/Cr.
const PYRO_HDR_UV_PS: &str = r"
#include_common
float2 main(float4 pos : SV_POSITION) : SV_TARGET {
    int2 p = int2(pos.xy) * 2;
    int2 l = int2(max(p.x - 1, 0), p.y);
    float3 a = tx.Load(int3(p,             0)).rgb;
    float3 b = tx.Load(int3(p + int2(1,0), 0)).rgb;
    float3 c = tx.Load(int3(p + int2(0,1), 0)).rgb;
    float3 d = tx.Load(int3(p + int2(1,1), 0)).rgb;
    float3 e = tx.Load(int3(l,             0)).rgb;
    float3 f = tx.Load(int3(l + int2(0,1), 0)).rgb;
    return cbcr_unorm(encode_scrgb((e + 2.0 * a + b + f + 2.0 * c + d) * 0.125));
}
";

/// PyroWave 10-bit 4:4:4 chroma from FP16: full-res, per-pixel.
const PYRO_HDR_UV444_PS: &str = r"
#include_common
float2 main(float4 pos : SV_POSITION) : SV_TARGET {
    return cbcr_unorm(encode_scrgb(tx.Load(int3(int2(pos.xy), 0)).rgb));
}
";

/// BGRA/scRGB → separate Y and interleaved CbCr textures for the PyroWave
/// wavelet encoder (`design/pyrowave-windows-host-zerocopy.md`,
/// `design/pyrowave-444-hdr.md`). SDR from BGRA writes BT.709 full-range 8-bit planes;
/// FP16 (HDR, or SDR wide colour as BT.709) writes P010-style 10-bit full-range codes into
/// 16-bit planes.
///
/// Two textures, not one planar NV12: NVIDIA's D3D11→Vulkan import of a
/// planar NV12 is unreliable at arbitrary sizes. Caller owns the textures
/// and RTVs (shareable, per pool slot).
pub struct BgraToYuvPlanes {
    vs: ID3D11VertexShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    /// Full-res chroma (4:4:4): the chroma viewport skips the /2.
    chroma444: bool,
}

impl BgraToYuvPlanes {
    /// `hdr` reads FP16 into BT.2020 PQ, `wcg` reads FP16 into BT.709 (SDR wide colour);
    /// neither reads 8-bit BGRA. `hdr` wins if both are set.
    pub fn new(device: &ID3D11Device, hdr: bool, wcg: bool, chroma444: bool) -> Result<Self> {
        // SAFETY: as `HdrP010Converter::with` — `?`-checked D3D11 shader creation on the live
        // `device` borrow, with live out-params.
        unsafe {
            let curve = if hdr { CURVE_PQ2020 } else { CURVE_SRGB709 };
            let fp16 = |pass| with_curve(pass, curve, PYRO_FP16_COMMON);
            let (y_src, uv_src) = match (hdr || wcg, chroma444) {
                (false, false) => (PYRO_Y_PS.to_string(), PYRO_UV_PS.to_string()),
                (false, true) => (PYRO_Y_PS.to_string(), PYRO_UV444_PS.to_string()),
                (true, false) => (fp16(PYRO_HDR_Y_PS), fp16(PYRO_HDR_UV_PS)),
                (true, true) => (fp16(PYRO_HDR_Y_PS), fp16(PYRO_HDR_UV444_PS)),
            };
            let vsb = compile_shader(HDR_VS, c"vs_5_0")?;
            let yb = compile_shader(&y_src, c"ps_5_0")?;
            let uvb = compile_shader(&uv_src, c"ps_5_0")?;
            let mut vs = None;
            device.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            let mut ps_y = None;
            device.CreatePixelShader(&yb, None, Some(&mut ps_y))?;
            let mut ps_uv = None;
            device.CreatePixelShader(&uvb, None, Some(&mut ps_uv))?;
            Ok(Self {
                vs: vs.context("pyro vs")?,
                ps_y: ps_y.context("pyro y ps")?,
                ps_uv: ps_uv.context("pyro uv ps")?,
                chroma444,
            })
        }
    }

    /// `src_srv` (BGRA SDR / scRGB FP16 HDR) → `y_rtv` (full-res Y) + `cbcr_rtv`
    /// (half- or full-res CbCr). `w`/`h` are full luma dims (even for 4:2:0).
    #[allow(clippy::too_many_arguments)]
    pub fn convert(
        &self,
        ctx: &ID3D11DeviceContext,
        src_srv: &ID3D11ShaderResourceView,
        y_rtv: &ID3D11RenderTargetView,
        cbcr_rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
    ) -> Result<()> {
        // SAFETY: D3D11 state-setting plus two `Draw`s on the caller's live immediate-context
        // borrow, over borrowed slices of fully-initialized locals (the viewports) and clones of the
        // caller's live SRV/RTVs. No raw pointers and no mapping on this path.
        unsafe {
            ctx.OMSetBlendState(None, None, 0xffff_ffff); // opaque overwrite
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src_srv.clone())]));
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.OMSetRenderTargets(Some(&[Some(y_rtv.clone())]), None);
            ctx.PSSetShader(&self.ps_y, None);
            ctx.Draw(3, 0);
            ctx.OMSetRenderTargets(Some(&[None]), None);

            let (cw, ch) = if self.chroma444 {
                (w, h)
            } else {
                (w / 2, h / 2)
            };
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: cw as f32,
                Height: ch as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.OMSetRenderTargets(Some(&[Some(cbcr_rtv.clone())]), None);
            ctx.PSSetShader(&self.ps_uv, None);
            ctx.Draw(3, 0);

            ctx.OMSetRenderTargets(Some(&[None]), None);
            ctx.PSSetShaderResources(0, Some(&[None]));
            Ok(())
        }
    }
}

use windows::Win32::Graphics::Direct3D11::{
    ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorEnumerator1, ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_TYPE,
    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_RATIONAL,
};

/// D3D11 Video Processor CSC on the dedicated video engine, not the 3D
/// engine, so RGB→YUV does not contend with a GPU-bound game.
///
/// [`Self::new`] writes BT.709 into NV12 or P010 at the range it is built for. NVIDIA's
/// processor cannot RGB→P010 (renders green).
pub struct VideoConverter {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    enumr: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
}

impl VideoConverter {
    /// 8-bit sRGB BGRA → BT.709 YUV on the video engine, full range or studio. `output` is NV12,
    /// or P010 for 10-bit SDR. A driver that does not report the conversion costs a warning, not
    /// the session: the backends that read these two formats have no other SDR input to try.
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
        output: DXGI_FORMAT,
        full_range: bool,
    ) -> Result<Self> {
        let from = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        let to = if full_range {
            DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709
        } else {
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
        };
        let conv = Self::build(device, context, width, height)?;
        if let Err(e) = conv.supports((DXGI_FORMAT_B8G8R8A8_UNORM, from), (output, to)) {
            tracing::warn!("encode: SDR colours can be wrong: {e:#}");
        }
        conv.set_colour(from, to);
        Ok(conv)
    }

    /// FP16 scRGB (1.0 = 80 nits, BT.709 primaries) → P010 BT.2020 PQ studio range. `Err`
    /// when the driver does not report that conversion. Only the QSV gate probe uses it: the
    /// UHD 750 reports no, the probe asks other hardware.
    #[cfg(all(test, feature = "qsv"))]
    pub(crate) fn new_hdr10(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020, DXGI_FORMAT_P010,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
        };
        let from = DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709;
        let to = DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020;
        let conv = Self::build(device, context, width, height)?;
        conv.supports(
            (DXGI_FORMAT_R16G16B16A16_FLOAT, from),
            (DXGI_FORMAT_P010, to),
        )?;
        conv.set_colour(from, to);
        Ok(conv)
    }

    /// `Err` unless the driver reports that it converts the first format and colour space to
    /// the second.
    fn supports(
        &self,
        (from, from_cs): (DXGI_FORMAT, DXGI_COLOR_SPACE_TYPE),
        (to, to_cs): (DXGI_FORMAT, DXGI_COLOR_SPACE_TYPE),
    ) -> Result<()> {
        // SAFETY: a QueryInterface and one query on the live enumerator; plain enum values in.
        let ok = unsafe {
            self.enumr
                .cast::<ID3D11VideoProcessorEnumerator1>()
                .context("ID3D11VideoProcessorEnumerator1")?
                .CheckVideoProcessorFormatConversion(from, from_cs, to, to_cs)
                .context("CheckVideoProcessorFormatConversion")?
        };
        ensure!(
            ok.as_bool(),
            "the video processor does not report {from:?} {from_cs:?} to {to:?} {to_cs:?}"
        );
        Ok(())
    }

    fn set_colour(&self, input: DXGI_COLOR_SPACE_TYPE, output: DXGI_COLOR_SPACE_TYPE) {
        // SAFETY: setters on the live processor this converter owns; plain enum values in.
        unsafe {
            self.vctx
                .VideoProcessorSetStreamColorSpace1(&self.vp, 0, input);
            self.vctx
                .VideoProcessorSetOutputColorSpace1(&self.vp, output);
        }
    }

    fn build(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        // SAFETY: the `cast()`s and the `?`-checked video-device factory calls run on the caller's
        // live `device`/`context` borrows; `&desc` is a fully-initialized stack
        // `D3D11_VIDEO_PROCESSOR_CONTENT_DESC` read only for the duration of the call, and the
        // frame-format setters take the just-created processor by borrow plus plain values.
        unsafe {
            let vdev: ID3D11VideoDevice = device.cast().context("device -> ID3D11VideoDevice")?;
            let vctx: ID3D11VideoContext1 =
                context.cast().context("context -> ID3D11VideoContext1")?;
            let rate = DXGI_RATIONAL {
                Numerator: 240,
                Denominator: 1,
            };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: width,
                InputHeight: height,
                OutputFrameRate: rate,
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let enumr = vdev
                .CreateVideoProcessorEnumerator(&desc)
                .context("CreateVideoProcessorEnumerator")?;
            let vp = vdev
                .CreateVideoProcessor(&enumr, 0)
                .context("CreateVideoProcessor")?;
            // Progressive: one frame in, one out — no deinterlace, no frame-rate convert.
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Default auto-processing is ENABLED: denoise / edge enhance would
            // rewrite desktop pixels on every Blt. Force it off.
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);

            Ok(Self {
                vdev,
                vctx,
                enumr,
                vp,
            })
        }
    }

    /// The view [`Self::blt`] reads `input` through. It keeps `input` alive, so a view of a
    /// surface the caller does not own must go with the pass.
    pub fn input_view(&self, input: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorInputView> {
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut view = None;
        // SAFETY: `desc` is a fully-initialized local and `view` a live out-param, both only for
        // the duration of the call on the live video device.
        unsafe {
            self.vdev
                .CreateVideoProcessorInputView(input, &self.enumr, &desc, Some(&mut view))
                .context("CreateVideoProcessorInputView")?;
        }
        view.context("null input view")
    }

    /// The view [`Self::blt`] writes `output` through. Once per pool slot, never per frame.
    pub fn output_view(&self, output: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorOutputView> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view = None;
        // SAFETY: as `input_view`.
        unsafe {
            self.vdev
                .CreateVideoProcessorOutputView(output, &self.enumr, &desc, Some(&mut view))
                .context("CreateVideoProcessorOutputView")?;
        }
        view.context("null output view")
    }

    /// `input` → `output` in the colour spaces the constructor set.
    pub fn blt(
        &self,
        input: &ID3D11VideoProcessorInputView,
        output: &ID3D11VideoProcessorOutputView,
    ) -> Result<()> {
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input.clone())),
            ..Default::default()
        };
        // SAFETY: `slice::from_ref(&stream)` borrows a live local whose view the call only borrows
        // (a COM in-param never transfers ownership).
        let blt = unsafe {
            self.vctx
                .VideoProcessorBlt(&self.vp, output, 0, std::slice::from_ref(&stream))
        };
        // `ManuallyDrop` suppressed the clone's release: once here, on both paths.
        drop(std::mem::ManuallyDrop::into_inner(stream.pInputSurface));
        blt.context("VideoProcessorBlt")
    }

    /// [`Self::blt`] over views made for this one call, for the backends' own tests.
    #[cfg(test)]
    pub(crate) fn convert(&self, input: &ID3D11Texture2D, output: &ID3D11Texture2D) -> Result<()> {
        self.blt(&self.input_view(input)?, &self.output_view(output)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shader_compiles_once_per_process() {
        let first = compile_shader(HDR_VS, c"vs_5_0").expect("compile");
        let second = compile_shader(HDR_VS, c"vs_5_0").expect("compile");
        assert!(Arc::ptr_eq(&first, &second));
    }

    /// The SDR PyroWave chroma pass on WARP against an f64 reference: the [1 2 1] average of
    /// light, centred on the left pixel of each pair. A flat picture keeps its own colour.
    #[test]
    fn pyrowave_sdr_chroma_averages_light() {
        use pf_frame::d3d11_map::MappedSubresource;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
        };
        const W: usize = 16;
        const H: usize = 8;
        type Picture = fn(usize, usize) -> [u8; 3];
        let pictures: [(&str, Picture); 4] = [
            ("vertical edge", |x, _| {
                if x < 7 {
                    [255, 0, 0]
                } else {
                    [0, 255, 255]
                }
            }),
            ("1 px columns", |x, _| [[0, 0, 0], [255, 0, 0]][x % 2]),
            ("1 px rows", |_, y| [[10, 20, 60], [255, 220, 0]][y % 2]),
            ("flat", |_, _| [200, 30, 90]),
        ];

        let (mut device, mut context) = (None, None);
        // SAFETY: plain device creation; both out-params are live locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                Default::default(),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .expect("WARP device");
        let (device, context) = (device.expect("device"), context.expect("context"));
        let texture = |w: usize, h: usize, format, bind: u32, init: Option<&[u8]>| {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32,
                Height: h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: if bind == 0 {
                    D3D11_USAGE_STAGING
                } else {
                    D3D11_USAGE_DEFAULT
                },
                BindFlags: bind,
                CPUAccessFlags: if bind == 0 {
                    D3D11_CPU_ACCESS_READ.0 as u32
                } else {
                    0
                },
                ..Default::default()
            };
            let data = init.map(|b| D3D11_SUBRESOURCE_DATA {
                pSysMem: b.as_ptr().cast(),
                SysMemPitch: w as u32 * 4,
                SysMemSlicePitch: 0,
            });
            let mut t: Option<ID3D11Texture2D> = None;
            // SAFETY: `desc` is a local; `data`, when present, points into `init`, which holds
            // `h` rows of `w * 4` bytes and outlives this synchronous call.
            unsafe {
                device.CreateTexture2D(&desc, data.as_ref().map(|d| d as *const _), Some(&mut t))
            }
            .expect("texture");
            t.expect("texture")
        };

        let pass = BgraToYuvPlanes::new(&device, false, false, false).expect("pass");
        for (name, picture) in pictures {
            let bytes: Vec<u8> = (0..W * H)
                .flat_map(|i| {
                    let [r, g, b] = picture(i % W, i / W);
                    [b, g, r, 255]
                })
                .collect();
            let bound = D3D11_BIND_RENDER_TARGET.0 as u32;
            let src = texture(
                W,
                H,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_BIND_SHADER_RESOURCE.0 as u32,
                Some(&bytes),
            );
            let y = texture(W, H, DXGI_FORMAT_R8_UNORM, bound, None);
            let uv = texture(W / 2, H / 2, DXGI_FORMAT_R8G8_UNORM, bound, None);
            let staging = texture(W / 2, H / 2, DXGI_FORMAT_R8G8_UNORM, 0, None);
            let (mut srv, mut y_rtv, mut uv_rtv) = (None, None, None);
            // SAFETY: view creation on live textures of this device with live out-params, then a
            // copy between two same-size, same-format textures of it.
            unsafe {
                device
                    .CreateShaderResourceView(&src, None, Some(&mut srv))
                    .expect("srv");
                device
                    .CreateRenderTargetView(&y, None, Some(&mut y_rtv))
                    .expect("y rtv");
                device
                    .CreateRenderTargetView(&uv, None, Some(&mut uv_rtv))
                    .expect("uv rtv");
                pass.convert(
                    &context,
                    &srv.expect("srv"),
                    &y_rtv.expect("y rtv"),
                    &uv_rtv.expect("uv rtv"),
                    W as u32,
                    H as u32,
                )
                .expect("convert");
                context.CopyResource(&staging, &uv);
            }
            let map = MappedSubresource::texture(&context, &staging, D3D11_MAP_READ).expect("map");
            for (by, bx) in (0..H / 2).flat_map(|by| (0..W / 2).map(move |bx| (by, bx))) {
                let mut light = [0f64; 3];
                for (x, k) in [((2 * bx).max(1) - 1, 1.0), (2 * bx, 2.0), (2 * bx + 1, 1.0)] {
                    for row in [2 * by, 2 * by + 1] {
                        for (sum, v) in light.iter_mut().zip(picture(x, row)) {
                            let e = f64::from(v) / 255.0;
                            *sum += k / 8.0
                                * if e <= 0.04045 {
                                    e / 12.92
                                } else {
                                    ((e + 0.055) / 1.055).powf(2.4)
                                };
                        }
                    }
                }
                let [r, g, b] = light.map(|l| {
                    if l <= 0.003_130_8 {
                        l * 12.92
                    } else {
                        1.055 * l.powf(1.0 / 2.4) - 0.055
                    }
                });
                let want = [
                    128.0 + 255.0 * (-0.1146 * r - 0.3854 * g + 0.5 * b),
                    128.0 + 255.0 * (0.5 * r - 0.4542 * g - 0.0458 * b),
                ]
                .map(|v| v.clamp(0.0, 255.0));
                let at = by * map.row_pitch() + bx * 2;
                for (k, want) in want.into_iter().enumerate() {
                    let got = f64::from(map[at + k]);
                    assert!(
                        (got - want).abs() <= 0.6,
                        "{name} plane {k} at {bx},{by}: {got}, want {want:.2}"
                    );
                }
            }
        }
    }
}
