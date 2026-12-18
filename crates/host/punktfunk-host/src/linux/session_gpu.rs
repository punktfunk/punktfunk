//! The host half of the session GPU ([`pf_gpu::session`]): ask the live compositor where it
//! renders, open a session's encoder there, and check a capture's producer against that encoder
//! before frames cross GPUs.

use pf_gpu::session::CpuCopy;
use std::path::Path;
use std::sync::Arc;

/// Ask the live compositor which GPU it renders on, and keep the answer. Blocking: a compositor
/// that does not answer holds this for two seconds.
pub(crate) fn observe_live() {
    if pf_gpu::enumerate().len() >= 2 {
        observe(&crate::vdisplay::detect_active_session());
    }
}

/// [`observe_live`] for a session already detected. A box with one GPU asks nothing.
pub(crate) fn observe(active: &crate::vdisplay::ActiveSession) {
    if pf_gpu::enumerate().len() < 2 {
        return;
    }
    let Some(socket) = crate::vdisplay::compositor_socket(active) else {
        return;
    };
    match pf_capture::compositor_main_device(&socket) {
        Some(dev) => pf_gpu::session::note_compositor_device(dev),
        None => tracing::debug!(
            socket = %socket.display(),
            "the compositor named no main device"
        ),
    }
}

/// Whether a session on `route` captures a gamescope the host starts.
fn starts_gamescope(route: Option<&crate::vdisplay::GamescopeRoute>) -> bool {
    matches!(route, Some(crate::vdisplay::GamescopeRoute::Spawn))
}

/// The resolution a session on `route` encodes with: on its session GPU. Logs the GPU and why.
pub(crate) fn encoder_for(
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> Arc<crate::encode::Resolved> {
    let Some(gpu) = pf_gpu::session::session_gpu(starts_gamescope(route)) else {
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

/// Why a capture must copy its frames through the CPU, or `None` when the producer allocates on
/// `encoder`'s GPU. `pinned` is the GPU the host started the producer on; any other producer is
/// the box's compositor, asked again here. A box with one GPU never copies.
pub(crate) fn cpu_copy_reason(pinned: Option<&Path>, encoder: &Path) -> Option<CpuCopy> {
    if pf_gpu::enumerate().len() < 2 {
        pf_gpu::session::note_cpu_copy(None);
        return None;
    }
    let producer = match pinned {
        Some(node) => Some(node.to_path_buf()),
        None => {
            observe_live();
            pf_gpu::session::compositor_gpu().and_then(|g| g.handle.render_node)
        }
    };
    let reason = match &producer {
        Some(node) if node == encoder => None,
        Some(_) => Some(CpuCopy::OtherGpu),
        None => Some(CpuCopy::Unknown),
    };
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
