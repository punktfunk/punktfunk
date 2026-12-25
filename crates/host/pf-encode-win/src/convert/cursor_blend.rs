//! Host-side cursor compositing for the capture mouse model
//! (`design/remote-desktop-sweep.md`).
//!
//! Once a monitor has declared an IddCx hardware cursor, DWM will not composite the
//! software cursor back into its frames: there is no un-declare DDI (empty-caps re-setup
//! is `STATUS_INVALID_PARAMETER`), and a same-mode re-commit with the declare suppressed
//! still leaves the pointer excluded. The driver keeps the hardware cursor declared for
//! the session. When the client uses the capture model, the host blends the pointer into
//! the frame itself (slot→scratch copy + one alpha-blended quad) on the capture device
//! before conversion.

use super::{compile_shader, HDR_VS};
use anyhow::{bail, Context, Result};
use pf_frame::d3d11_map::MappedSubresource;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11PixelShader, ID3D11SamplerState, ID3D11VertexShader,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BLEND_DESC, D3D11_BLEND_INV_DEST_COLOR,
    D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_INV_SRC_COLOR, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD,
    D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_ZERO, D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_WRITE, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_WRITE_DISCARD,
    D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11ShaderResourceView,
    ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Straight-alpha sample of the cursor bitmap. `linear_scale` = 0 is SDR passthrough;
/// non-zero decodes sRGB (the piecewise curve DWM uses for SDR content) to scRGB and
/// multiplies by the target's SDR-white scale, so cursor white matches desktop white.
const CURSOR_PS: &str = r"
Texture2D<float4> tx : register(t0);
SamplerState sm : register(s0);
cbuffer C : register(b0) { float linear_scale; float3 pad; };
float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_Target {
    float4 c = tx.Sample(sm, uv);
    if (linear_scale != 0.0) {
        float3 v = saturate(c.rgb);
        float3 lin = lerp(pow((v + 0.055) / 1.055, 2.4), v / 12.92, step(v, 0.04045));
        c.rgb = lin * linear_scale;
    }
    return c;
}
";

/// Cursor-quad blend pass and shape-texture cache, device-scoped. `pf-encode-session`'s
/// `Targets` holds one per backend.
pub struct CursorBlendPass {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    /// XOR for a picture whose values stay in 0..1: `src * (1 - dst) + dst * (1 - src)`.
    invert: ID3D11BlendState,
    cbuf: ID3D11Buffer,
    cbuf_scale: Option<f32>,
    shape: Option<Shape>,
}

/// The uploaded pointer shape; dims are host pixels.
struct Shape {
    /// The overlay's serial, and whether the inverting pixels are split off into `invert`.
    key: (u64, bool),
    image: ID3D11ShaderResourceView,
    invert: Option<ID3D11ShaderResourceView>,
    w: u32,
    h: u32,
}

impl CursorBlendPass {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        // SAFETY: `?`-checked D3D11 creation on the live `device` borrow, over
        // fully-initialized stack descriptors.
        unsafe {
            let vsb = compile_shader(HDR_VS, c"vs_5_0")?;
            let psb = compile_shader(CURSOR_PS, c"ps_5_0")?;
            let mut vs = None;
            device.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            let mut ps = None;
            device.CreatePixelShader(&psb, None, Some(&mut ps))?;
            let sd = D3D11_SAMPLER_DESC {
                // Linear: the quad is 1:1 in frame pixels, so this only matters at
                // half-texel edges; linear keeps them soft instead of ringing.
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sd, Some(&mut sampler))?;
            // Straight-alpha over: dst.rgb = src.rgb*a + dst.rgb*(1-a); dst.a = src.a + dst.a.
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_ONE,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: 0x0F,
            };
            let mut blend = None;
            device.CreateBlendState(&bd, Some(&mut blend))?;
            bd.RenderTarget[0].SrcBlend = D3D11_BLEND_INV_DEST_COLOR;
            bd.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_COLOR;
            bd.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ZERO;
            let mut invert = None;
            device.CreateBlendState(&bd, Some(&mut invert))?;
            let cbd = D3D11_BUFFER_DESC {
                ByteWidth: 16, // `float linear_scale` + float3 pad
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cbuf = None;
            device.CreateBuffer(&cbd, None, Some(&mut cbuf))?;
            Ok(Self {
                vs: vs.context("cursor blend vs")?,
                ps: ps.context("cursor blend ps")?,
                sampler: sampler.context("cursor blend sampler")?,
                blend: blend.context("cursor blend state")?,
                invert: invert.context("cursor invert state")?,
                cbuf: cbuf.context("cursor blend cbuf")?,
                cbuf_scale: None,
                shape: None,
            })
        }
    }

    /// One `w`×`h` RGBA image as a texture the shader reads.
    fn upload(
        device: &ID3D11Device,
        rgba: &[u8],
        (w, h): (u32, u32),
    ) -> Result<ID3D11ShaderResourceView> {
        if rgba.len() < (w as usize) * (h as usize) * 4 || w == 0 || h == 0 {
            bail!("malformed cursor overlay ({w}x{h})");
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: rgba.as_ptr().cast(),
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        // SAFETY: `?`-checked creation on the live `device` borrow. `init.pSysMem` points into
        // `rgba`, which the length check proves holds `w * h * 4` bytes and which outlives the
        // upload.
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .context("CreateTexture2D(cursor shape)")?;
            let tex = tex.context("null cursor shape texture")?;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .context("CreateShaderResourceView(cursor shape)")?;
            srv.context("null cursor shape srv")
        }
    }

    /// Upload the shape unless it is the one already there. `invert` is the layer the second
    /// draw XORs, empty for none; its pixels leave the first image, or they would be drawn twice.
    fn ensure_shape(
        &mut self,
        device: &ID3D11Device,
        ov: &pf_frame::CursorOverlay,
        invert: &[u8],
    ) -> Result<()> {
        let key = (ov.serial, !invert.is_empty());
        if self.shape.as_ref().is_some_and(|s| s.key == key) {
            return Ok(());
        }
        let size = (ov.w, ov.h);
        let (image, invert) = if invert.is_empty() {
            (Self::upload(device, &ov.rgba, size)?, None)
        } else {
            let mut rest = ov.rgba.to_vec();
            for (px, xor) in rest.chunks_exact_mut(4).zip(invert.chunks_exact(4)) {
                if xor[3] != 0 {
                    px.fill(0);
                }
            }
            let invert = Self::upload(device, invert, size)?;
            (Self::upload(device, &rest, size)?, Some(invert))
        };
        self.shape = Some(Shape {
            key,
            image,
            invert,
            w: ov.w,
            h: ov.h,
        });
        Ok(())
    }

    /// Alpha-blend `ov` onto `dst`, a frame-sized target. `linear_scale` 0 = SDR
    /// passthrough; non-zero = FP16 scRGB — linearize and scale to the target's SDR white.
    /// The quad is placed via the viewport (the fullscreen-triangle VS fills it); the OS
    /// clips to the target.
    ///
    /// `invert` is the shape's inverting pixels (`pf-driver-proto`'s `ShapeRgba::invert`), which
    /// an SDR target XORs in a second draw. An FP16 one keeps the gray `ov` has for them: its
    /// values go past 1.0, where there is no inverse.
    pub fn blend(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        dst: &ID3D11RenderTargetView,
        ov: &pf_frame::CursorOverlay,
        invert: &[u8],
        linear_scale: f32,
    ) -> Result<()> {
        let invert = if linear_scale == 0.0 { invert } else { &[] };
        self.ensure_shape(device, ov, invert)?;
        let shape = self.shape.as_ref().expect("shape just ensured");
        // SAFETY: D3D11 work on the caller's live `device`/`ctx` borrows.
        unsafe {
            if self.cbuf_scale != Some(linear_scale) {
                // `linear_scale`, then the shader's three pad floats.
                let mut cb = [0u8; 16];
                cb[..4].copy_from_slice(&linear_scale.to_ne_bytes());
                if let Ok(mut mapped) =
                    MappedSubresource::buffer(ctx, &self.cbuf, D3D11_MAP_WRITE_DISCARD)
                {
                    mapped.bytes_mut()[..16].copy_from_slice(&cb);
                    // Cache only after a successful map. A failed upload must not mark
                    // the new scale as current: the buffer still holds the old value, and
                    // no later call would retry.
                    self.cbuf_scale = Some(linear_scale);
                }
            }
            ctx.OMSetRenderTargets(Some(&[Some(dst.clone())]), None);
            ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(shape.image.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            // Placement is the viewport: the VS fills it; the OS clips to the target.
            let vp = D3D11_VIEWPORT {
                TopLeftX: ov.x as f32,
                TopLeftY: ov.y as f32,
                Width: shape.w as f32,
                Height: shape.h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[vp]));
            ctx.Draw(3, 0);
            if let Some(invert) = &shape.invert {
                ctx.OMSetBlendState(&self.invert, None, 0xffff_ffff);
                ctx.PSSetShaderResources(0, Some(&[Some(invert.clone())]));
                ctx.Draw(3, 0);
            }
            // Unbind so the scratch can be a conversion input without a hazard warning.
            ctx.OMSetRenderTargets(None, None);
            let none_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            ctx.PSSetShaderResources(0, Some(&none_srv));
            Ok(())
        }
    }
}
