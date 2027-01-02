//! The words of a typed close: [`Said`], and the sentence for a setup that failed.

use super::*;

/// Close with the typed reject code before the session task returns `Err`. A bare drop
/// closes with code 0, which the client cannot tell from transport trouble.
pub(super) async fn close_rejected(
    conn: &link::SessionLink,
    reason: punktfunk_core::reject::RejectReason,
) {
    let said = Said::new(&reason.message_id(), &reason.to_string());
    conn.refuse_said(reason.close_code(), &said).await;
}

/// [`SessionLink::refuse_said`] on a native connection.
pub(crate) async fn refuse_native(conn: &quinn::Connection, code: u32, said: &super::Said) {
    if said.says_more(code) {
        say_refusal(conn, &said.refused(code)).await;
    }
    conn.close(code.into(), said.text.as_bytes());
}

/// Sends `refused` on a [`STREAM_REFUSAL`] stream, then waits until the client's transport has
/// acknowledged it, 300 ms at most: the close that follows carries no retransmit. A client
/// that never accepts the stream still acknowledges it.
///
/// [`STREAM_REFUSAL`]: punktfunk_core::quic::v2::registry::STREAM_REFUSAL
async fn say_refusal(conn: &quinn::Connection, refused: &punktfunk_core::quic::Refused) {
    use punktfunk_core::quic::v2::{io, msg::V2Message, registry};
    let said = async {
        let mut uni = conn.open_uni().await?;
        io::write_stream_type(&mut uni, registry::STREAM_REFUSAL).await?;
        tokio::io::AsyncWriteExt::write_all(&mut uni, &refused.encode_v2()).await?;
        uni.finish()?;
        let _ = uni.stopped().await;
        anyhow::Ok(())
    };
    let _ = tokio::time::timeout(std::time::Duration::from_millis(300), said).await;
}

/// A close reason a person reads: its English, the host message it is (`close_*`,
/// `reject_*`, `apierr_*`; empty for none), and that message's placeholder values. The close
/// carries the English alone; the `Refused` frame before it carries all three.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Said {
    pub(crate) text: String,
    pub(crate) id: String,
    pub(crate) params: Vec<(String, String)>,
}

impl Said {
    pub(crate) fn new(id: &str, text: &str) -> Self {
        Said {
            text: text.to_string(),
            id: id.to_string(),
            params: Vec::new(),
        }
    }

    /// Fills the placeholder `name`.
    pub(crate) fn param(mut self, name: &str, value: impl ToString) -> Self {
        self.params.push((name.to_string(), value.to_string()));
        self
    }

    /// The `Refused` frame a client reads for a close with `code` and these words, the
    /// English cut to the wire's bound.
    pub(crate) fn refused(&self, code: u32) -> punktfunk_core::quic::Refused {
        let params: Vec<(&str, &str)> = self
            .params
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let mut cut = self
            .text
            .len()
            .min(punktfunk_core::quic::REFUSED_REASON_MAX);
        while !self.text.is_char_boundary(cut) {
            cut -= 1;
        }
        punktfunk_core::quic::Refused {
            code,
            reason: self.text[..cut].to_string(),
            ..Default::default()
        }
        .worded(&self.id, &params)
    }

    /// Whether these words name a message other than `code`'s own `reject_*`, which a native
    /// client words from the code alone.
    pub(crate) fn says_more(&self, code: u32) -> bool {
        let own = punktfunk_core::reject::RejectReason::from_close_code(code)
            .map(|reason| reason.message_id());
        !self.id.is_empty() && own.as_deref() != Some(self.id.as_str())
    }
}

/// No GPU encoder for the session: a pipeline that did not build on a GPU whose probe found
/// none, or a host that offers no codec. A client reads `close_gpu_no_encoder` for it.
#[derive(Debug)]
pub(crate) struct NoEncoder;

impl std::fmt::Display for NoEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the session GPU has no video encoder")
    }
}

/// The words a person reads when setup fails, or `None` where the host has no
/// wording better than the client's own generic one. Every close that carries text
/// goes through here: the reason bytes reach a user, and an `anyhow` chain is
/// operator register.
///
/// `downcast_ref` walks the context chain, so a failure keeps its sentence however
/// deep under `.context()` it was raised.
pub(crate) fn setup_failed_sentence(e: &anyhow::Error) -> Option<Said> {
    if let Some(m) = e.downcast_ref::<pf_vdisplay::monitors::MonitorNotFound>() {
        let (id, params) = m.message();
        return Some(
            params
                .into_iter()
                .fold(Said::new(id, &m.user_message()), |said, (name, value)| {
                    said.param(name, value)
                }),
        );
    }
    #[cfg(target_os = "linux")]
    if let Some(d) = e.downcast_ref::<crate::compositor_route::DesktopCantStream>() {
        return Some(d.words());
    }
    #[cfg(target_os = "linux")]
    if let Some(n) = e.downcast_ref::<pf_vdisplay::NoVirtualOutputs>() {
        return Some(Said::new("close_niri_no_outputs", n.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(n) = e.downcast_ref::<pf_vdisplay::NoVulkanDriver>() {
        return Some(Said::new("close_gamescope_no_vulkan", n.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(g) = e.downcast_ref::<pf_vdisplay::GpuNeedsReset>() {
        return Some(Said::new("close_gamescope_gpu_reset", g.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(s) = e.downcast_ref::<pf_vdisplay::SteamStillRunning>() {
        return Some(Said::new("close_steam_still_running", s.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(m) = e.downcast_ref::<pf_vdisplay::UmbrielIpcMismatch>() {
        return Some(Said::new("close_umbriel_mismatch", m.user_message()));
    }
    // Umbriel, mango and Aqueous are the Linux backends whose outputs have no PipeWire node. The
    // backend in use says which one refused.
    #[cfg(target_os = "linux")]
    if e.downcast_ref::<pf_capture::NoPipeWireNode>().is_some() {
        if crate::vdisplay::in_use() == Some(crate::vdisplay::Compositor::Mango) {
            return Some(Said::new(
                "close_mango_no_capture",
                "The host can't stream this mango session without a GPU encoder.",
            ));
        }
        if crate::vdisplay::in_use() == Some(crate::vdisplay::Compositor::Aqueous) {
            return Some(Said::new(
                "close_aqueous_no_capture",
                "The host can't stream this Aqueous session without a GPU encoder.",
            ));
        }
        return Some(Said::new(
            "close_umbriel_no_capture",
            "The host can't stream this Umbriel session without a GPU encoder.",
        ));
    }
    #[cfg(target_os = "linux")]
    if e.downcast_ref::<pf_capture::SharedCaptureTaken>().is_some() {
        return Some(Said::new(
            "close_join_other_codec",
            "Couldn't join the shared screen — it streams in a format this device's video codec \
             can't use. Set the same video codec on both devices, then join again.",
        ));
    }
    if e.downcast_ref::<pf_capture::NotShared>().is_some() {
        return Some(Said::new(
            "close_join_not_shared",
            "Couldn't join the shared screen — the first device connected before the screen could \
             be shared. After that device connects again, join again.",
        ));
    }
    #[cfg(target_os = "macos")]
    if let Some(n) = e.downcast_ref::<pf_capture::NoScreenRecording>() {
        return Some(Said::new("close_no_screen_recording", n.user_message()));
    }
    if let Some(r) = e.downcast_ref::<stream::vr::VrRefusal>() {
        return Some(r.words());
    }
    if let Some(d) = e.downcast_ref::<pf_vdisplay::DisplayAsleep>() {
        return Some(Said::new("close_display_asleep", &d.user_message()));
    }
    // Last: a build on a GPU with no encoder can fail earlier, for a cause with its own words.
    if e.downcast_ref::<NoEncoder>().is_some() {
        return Some(Said::new(
            "close_gpu_no_encoder",
            "The graphics card that draws the host's picture has no video encoder the host can \
             use. The host's owner can install that card's video encoding driver to fix it.",
        ));
    }
    None
}
