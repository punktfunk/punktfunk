//! [`PROBE_PYROWAVE`](pf_driver_proto::worker::PROBE_PYROWAVE): one PyroWave open on the
//! adapter the host names, the same call a session's encoder makes.

use anyhow::Result;

/// `Ok` when the adapter with `luid` opens a PyroWave encoder.
#[cfg(target_arch = "x86_64")]
pub fn pyrowave(luid: i64) -> Result<()> {
    use anyhow::Context;
    use pf_encode_win::{pyrowave::PyroWaveEncoder, ChromaFormat};
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT;

    let on = LUID {
        LowPart: luid as u32,
        HighPart: (luid >> 32) as i32,
    };
    pf_frame::dxgi::adapter_by_luid(Some(on)).context("no adapter with that LUID")?;
    let device = pf_frame::dxgi::probe_device(Some(on), D3D11_CREATE_DEVICE_BGRA_SUPPORT)
        .context("create a D3D11 device")?;
    println!("{}", pf_driver_proto::worker::PROBE_ASKED);
    let opened = PyroWaveEncoder::open(
        &device,
        1280,
        720,
        60,
        50_000_000,
        ChromaFormat::Yuv420,
        8,
        false,
    );
    // The host logs what follows the first line.
    opened.map(drop).inspect_err(|e| println!("{e:#}"))
}

#[cfg(not(target_arch = "x86_64"))]
pub fn pyrowave(_: i64) -> Result<()> {
    anyhow::bail!("this build has no PyroWave")
}
