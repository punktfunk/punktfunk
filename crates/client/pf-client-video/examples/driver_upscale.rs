//! Says whether the GPU driver's video upscaler runs on this PC, and what a blit costs with
//! it: NVIDIA RTX Video Super Resolution or Intel's. Windows only, no window, no network.
//!
//! `cargo run -p pf-client-video --example driver_upscale`
//!
//! Two lines per GPU: with the driver's automatic processing off, as a session runs, and
//! with it on. `runs` is false while the upscaler is switched off in the driver. `steady` is
//! the time per blit over 120 blits once the upscaler has started.

#[cfg(not(windows))]
fn main() {
    eprintln!("driver_upscale runs on Windows");
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use pf_client_video::video_d3d11_upscale::measure_all;
    for auto in [false, true] {
        let probes = measure_all(auto, 120)?;
        if probes.is_empty() {
            println!("no GPU here has a driver video upscaler");
        }
        for (name, probe) in probes {
            match probe {
                Ok(p) => println!(
                    "{name} (auto processing {auto}): {:?} runs={} difference={:.2} \
                     with={:.2} ms without={:.2} ms steady={:.2} ms",
                    p.which,
                    p.runs(),
                    p.difference,
                    p.on_ms,
                    p.off_ms,
                    p.steady_ms.unwrap_or(f64::NAN)
                ),
                Err(e) => println!("{name} (auto processing {auto}): unavailable: {e:#}"),
            }
        }
    }
    Ok(())
}
