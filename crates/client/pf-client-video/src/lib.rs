//! Client video decode: access units in, pictures on the presenter's device out.
//!
//! `desktop` builds the ladder on Linux and Windows. Its items sit at this crate's root,
//! which pf-client-core re-exports as `video`. Without `desktop` the crate is the colour
//! vocabulary, the `VkDevice` handoff, the presenter's SPIR-V and PyroWave decode: the
//! modules Android links directly. webOS, Apple and wasm never build it.

// Decoder-input capture behind `PUNKTFUNK_DUMP_VIDEO`, written by the session pump.
#[cfg(desktop)]
pub mod au_dump;
// The AV1 receiver rule and concealer: what the session pump keeps off the decoder after a loss.
#[cfg(desktop)]
pub mod av1_intake;
// The ladder. Every item is re-exported at the root, so `pf_client_core::video::X` is `X` here.
#[cfg(desktop)]
mod video;
#[cfg(desktop)]
pub use video::*;
// The decode order, once: the walk `Decoder::new` makes and where a failing rung demotes.
#[cfg(desktop)]
mod video_ladder;
// The contract a rung answers to the ladder, and each decoder's answer.
#[cfg(desktop)]
mod video_rung;
// What this client can decode and advertise: rung evidence, admission and the Hello gates.
// `video` re-exports every item.
#[cfg(desktop)]
mod video_caps;
// Decode counters, picture shape, and the DXGI driver-version split.
// Built for `desktop`, or Windows `d3d11va` alone. `video` re-exports them
// when the ladder is built; this module is the path when it is not.
#[cfg(any(desktop, all(feature = "d3d11va", windows)))]
pub mod video_types;
// Colour vocabulary + the CSC coefficient rows. Portable (no ash, no decode ladder): the
// PyroWave lane needs them on Android too, where `video` itself is not built.
#[cfg(any(
    target_os = "linux",
    windows,
    target_os = "android",
    all(target_os = "freebsd", target_vendor = "sie"),
    target_os = "horizon"
))]
pub mod video_color;
// The `VkDevice` handoff + shared queue lock. `video` re-exports both, so desktop call
// sites are unchanged; Android names this module directly.
#[cfg(any(
    target_os = "linux",
    windows,
    target_os = "android",
    all(target_os = "freebsd", target_vendor = "sie"),
    target_os = "horizon"
))]
pub mod video_vk;
// Committed SPIR-V for the presenter shaders. Here rather than in pf-presenter because the
// Android PyroWave lane builds the same planar CSC pipeline without that crate.
#[cfg(any(
    target_os = "linux",
    windows,
    target_os = "android",
    all(target_os = "freebsd", target_vendor = "sie"),
    target_os = "horizon"
))]
pub mod video_csc_spv;
// Push constants for the FSR 1 passes. Arithmetic only, so it builds and tests everywhere.
#[cfg(desktop)]
mod video_software;
pub mod video_upscale;
// Native VAAPI: pf-vaapi plans into dlopen'd libva, DRM-PRIME dmabufs for the presenter.
// Only VAAPI rung. It is `verified: false`, so `auto` never tries it before a usable Vulkan rung;
// pin `PUNKTFUNK_DECODER=native-vaapi` to run it first. Evidence: `video_caps`.
#[cfg(all(desktop, target_os = "linux"))]
pub mod video_vaapi_native;
// V4L2 decode: the hardware rung of SoCs with no Vulkan Video and no VA-API. `auto` reaches it after both; pin `PUNKTFUNK_DECODER=native-v4l2`.
#[cfg(all(desktop, target_os = "linux"))]
mod video_v4l2;
// The stateless half of that rung: HEVC on decoders that take parsed slices (Raspberry Pi 5, RK3588).
#[cfg(all(desktop, target_os = "linux"))]
mod video_v4l2_hevc;
// Native Vulkan Video (H.264/H.265/AV1) on the presenter's device. `auto` tries it first, except
// on Windows GPUs other than NVIDIA and AMD, where D3D11VA goes first (`video_ladder`).
// Pin `PUNKTFUNK_DECODER=native-vulkan`. Evidence: `video_caps`.
#[cfg(desktop)]
mod video_vk_native;
// The priority hook for the Vulkan Video decode-done thread; the embedder installs it before a session starts.
#[cfg(desktop)]
pub use pf_vkdecode::decoder::waiter::set_waiter_boost;
// D3D11 decode-device: shareable-texture hand-off ring, device creation, `display_hdr_volume`.
// `video_d3d11_native`, `pf-presenter` and `pf-client-core` build on it.
#[cfg(all(feature = "d3d11va", windows))]
pub mod video_d3d11;
// Native D3D11VA: `ID3D11VideoDecoder` from pf-bitstream plans into `video_d3d11`'s hand-off ring.
// Only DXVA rung; in `auto` for H.264/H.265/AV1. Pin `PUNKTFUNK_DECODER=native-d3d11va`.
// Evidence: `video_caps`.
#[cfg(all(feature = "d3d11va", windows))]
pub mod video_d3d11_native;
// The driver's video upscaler on the hand-off ring's video processor, and the probe for it.
#[cfg(all(feature = "d3d11va", windows))]
pub mod video_d3d11_upscale;
// PyroWave: Vulkan compute on the device the frame is presented from (no fds, no dmabuf,
// no D3D11 interop). Linux + Windows + Android + PS5; Apple Metal is a separate port.
#[cfg(all(
    any(
        target_os = "linux",
        windows,
        target_os = "android",
        all(target_os = "freebsd", target_vendor = "sie"),
        target_os = "horizon"
    ),
    feature = "pyrowave"
))]
pub mod video_pyrowave;
