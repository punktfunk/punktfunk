//! The host half of the session GPU ([`pf_gpu::session`]): ask the live compositor where it
//! renders, open a session's encoder there, and check a capture's producer against that encoder
//! before frames cross GPUs.

use pf_gpu::session::CpuCopy;
use std::path::Path;
use std::sync::Arc;

/// Ask the live compositor which GPU it renders on, keep the answer, and return this answer's
/// `dev_t`. Blocking: a compositor that does not answer holds this for two seconds.
pub(crate) fn observe_live() -> Option<u64> {
    if pf_gpu::enumerate().len() < 2 {
        return None;
    }
    observe(&crate::vdisplay::detect_active_session())
}

/// [`observe_live`] for a session already detected. A box with one GPU asks nothing.
pub(crate) fn observe(active: &crate::vdisplay::ActiveSession) -> Option<u64> {
    if pf_gpu::enumerate().len() < 2 {
        return None;
    }
    let socket = crate::vdisplay::compositor_socket(active)?;
    let dev = pf_capture::compositor_main_device(&socket);
    match dev {
        Some(dev) => pf_gpu::session::note_compositor_device(dev),
        None => tracing::debug!(
            socket = %socket.display(),
            "the compositor named no main device"
        ),
    }
    dev
}

/// Whether a session on `compositor` and `route` captures a gamescope the host starts: a spawn,
/// or the Game Mode session of a takeover. A nested compositor with no route is a bare spawn, as
/// `GamescopeDisplay::create` makes it.
fn starts_gamescope(
    compositor: Option<crate::vdisplay::Compositor>,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> bool {
    match route {
        Some(route) => !matches!(route, crate::vdisplay::GamescopeRoute::Attach { .. }),
        None => compositor.is_some_and(|c| c.session().is_nested()),
    }
}

/// Whether a connect that launches nothing most likely takes over the box's Game Mode, which the
/// host then starts itself. A box with one GPU answers no: the answer only places an encoder.
pub(crate) fn takes_over_game_mode() -> bool {
    if pf_gpu::enumerate().len() < 2 {
        return false;
    }
    let active = crate::vdisplay::detect_active_session();
    crate::vdisplay::compositor_for_kind(active.kind)
        .filter(|c| c.session().is_nested())
        .is_some_and(|c| {
            let route = crate::vdisplay::resolve_gamescope_route(c, false);
            starts_gamescope(Some(c), route.as_ref())
        })
}

/// The resolution a session encodes with before its route is known: on the GPU a gamescope the
/// host starts renders on when `starts_gamescope`, else on the box GPU.
pub(crate) fn encoder_on(starts_gamescope: bool) -> Arc<crate::encode::Resolved> {
    match pf_gpu::session::session_gpu(starts_gamescope) {
        Some(gpu) => crate::encode::resolve_on(&gpu),
        None => crate::encode::resolve(),
    }
}

/// The resolution a session on `compositor` and `route` encodes with: on its session GPU. Logs
/// the GPU and why.
pub(crate) fn encoder_for(
    compositor: Option<crate::vdisplay::Compositor>,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> Arc<crate::encode::Resolved> {
    let Some(gpu) = pf_gpu::session::session_gpu(starts_gamescope(compositor, route)) else {
        return crate::encode::resolve();
    };
    tracing::info!(
        gpu = %gpu.info.name,
        node = %gpu.node().display(),
        why = gpu.why.tag(),
        "session GPU"
    );
    crate::encode::resolve_on(&gpu)
}

/// A pipeline that did not build on a GPU whose probe found no encoder. A client reads
/// `close_gpu_no_encoder` for it.
#[derive(Debug)]
pub(crate) struct NoEncoder;

impl std::fmt::Display for NoEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the session GPU has no video encoder")
    }
}

/// `e`, a build that failed for good, under [`NoEncoder`] when the probe of the GPU `encoder`
/// runs on found nothing that encodes `codec`.
pub(crate) fn name_missing_encoder(
    encoder: &crate::encode::Resolved,
    codec: crate::encode::Codec,
    e: anyhow::Error,
) -> anyhow::Error {
    match encoder.lacks_encoder(codec) {
        true => e.context(NoEncoder),
        false => e,
    }
}

/// Why a capture must copy its frames through the CPU, or `None` when the producer allocates on
/// the GPU `resolved` encodes on. `pinned` is the GPU the host started the producer on; any other
/// producer is the box's compositor, asked again here; only this answer counts, never a kept one.
/// A box with one GPU never copies.
pub(crate) fn cpu_copy_reason(
    pinned: Option<&Path>,
    resolved: &crate::encode::Resolved,
) -> Option<CpuCopy> {
    if pf_gpu::enumerate().len() < 2 {
        pf_gpu::session::note_cpu_copy(None);
        return None;
    }
    let encoder = resolved.node();
    let producer = match pinned {
        Some(node) => Some(node.to_path_buf()),
        None => observe_live()
            .and_then(|dev| pf_gpu::session::gpu_of_device(&pf_gpu::enumerate(), dev))
            .and_then(|g| g.handle.render_node),
    };
    let reason = copy_verdict(resolved.encodes_off_node(), producer.as_deref(), encoder);
    if let Some(why) = reason {
        tracing::warn!(
            ?why,
            producer = %producer.as_deref().map_or("unknown".into(), |p| p.display().to_string()),
            encoder = %encoder.display(),
            "capture copies its frames through the CPU so the encoder never reads another GPU's \
             buffers"
        );
    }
    pf_gpu::session::note_cpu_copy(reason);
    reason
}

/// Why a producer on `producer` (`None`: it did not say) must be copied for an encoder on
/// `encoder`. `off_node` is an encoder that opens elsewhere than `encoder` (NVENC on CUDA device
/// 0 for another card).
fn copy_verdict(off_node: bool, producer: Option<&Path>, encoder: &Path) -> Option<CpuCopy> {
    match producer {
        _ if off_node => Some(CpuCopy::OtherGpu),
        Some(node) if node == encoder => None,
        Some(_) => Some(CpuCopy::OtherGpu),
        None => Some(CpuCopy::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vdisplay::{Compositor, GamescopeRoute};

    /// Frames read in place only when the producer names the encoder's GPU.
    #[test]
    fn a_producer_off_the_encoder_s_gpu_is_copied() {
        let (a, b) = (
            Path::new("/dev/dri/renderD128"),
            Path::new("/dev/dri/renderD129"),
        );
        assert_eq!(copy_verdict(false, Some(a), a), None);
        assert_eq!(copy_verdict(false, Some(b), a), Some(CpuCopy::OtherGpu));
        assert_eq!(copy_verdict(false, None, a), Some(CpuCopy::Unknown));
        assert_eq!(copy_verdict(true, Some(a), a), Some(CpuCopy::OtherGpu));
    }

    /// The named GPU places only a gamescope the host starts: a spawn, a Game Mode takeover, or
    /// a gamescope with no route.
    #[test]
    fn a_spawn_and_a_takeover_start_a_gamescope() {
        let gs = Some(Compositor::Gamescope);
        assert!(starts_gamescope(gs, Some(&GamescopeRoute::Spawn)));
        let managed = GamescopeRoute::Managed {
            client: "steam".into(),
        };
        assert!(starts_gamescope(gs, Some(&managed)));
        assert!(starts_gamescope(gs, None));
        let attach = GamescopeRoute::Attach {
            node: "auto".into(),
        };
        assert!(!starts_gamescope(gs, Some(&attach)));
        assert!(!starts_gamescope(Some(Compositor::Kwin), None));
        assert!(!starts_gamescope(None, None));
    }
}
