//! An isolated session's planes: the id it streams under, and the sink and mic that id
//! holds. Only Linux has them.

#[cfg(target_os = "linux")]
use super::*;

/// The isolation id a profile streams under: the head of its id. Short enough for a socket name,
/// and stable, so keep-alive hands a kept spawn back to the same profile.
#[cfg(target_os = "linux")]
pub(super) fn isolation_id(profile_id: &str) -> String {
    profile_id[..profile_id.len().min(8)].to_string()
}

/// Isolation ids of the sessions streaming now. A second session on one profile is
/// `<id>-2`: planes of its own, and no claim on the first one's kept display.
#[cfg(target_os = "linux")]
static LIVE_ISOLATIONS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// An isolation id held for one session; dropping it frees the id.
#[cfg(target_os = "linux")]
pub(super) struct IsolationClaim(pub(super) String);

/// Only Linux has isolated sessions.
#[cfg(not(target_os = "linux"))]
pub(super) enum IsolationClaim {}

#[cfg(target_os = "linux")]
impl IsolationClaim {
    /// Claim `base`, or the first `base-<n>` no live session holds.
    pub(super) fn take(base: &str) -> IsolationClaim {
        let mut live = LIVE_ISOLATIONS.lock().unwrap_or_else(|e| e.into_inner());
        let id = std::iter::once(base.to_string())
            .chain((2..).map(|n| format!("{base}-{n}")))
            .find(|id| !live.contains(id))
            .unwrap_or_else(|| base.to_string());
        live.push(id.clone());
        IsolationClaim(id)
    }
}

#[cfg(target_os = "linux")]
impl Drop for IsolationClaim {
    fn drop(&mut self) {
        let mut live = LIVE_ISOLATIONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = live.iter().position(|id| id == &self.0) {
            live.swap_remove(at);
        }
    }
}

/// An isolation id's sink and mic, which its displays announce themselves to. A display that the
/// session streaming now starts gets a sink at that session's capture rate.
#[cfg(target_os = "linux")]
pub(super) struct SessionAudio {
    pub(super) audio: Arc<crate::audio::IsolatedAudio>,
    rate_hz: AtomicU32,
}

#[cfg(target_os = "linux")]
impl crate::vdisplay::AudioNodes for SessionAudio {
    fn display_starts(&self) {
        let rate_hz = self.rate_hz.load(Ordering::Relaxed);
        if let Err(e) = self.audio.display_starts(rate_hz) {
            tracing::warn!(error = %format!("{e:#}"), "isolated stream sink not made — the game's sound goes to the box's output");
        }
    }

    fn display_ends(&self) {
        self.audio.display_ends();
    }
}

/// The sink and mic of every isolation id that a session or a kept display still holds.
#[cfg(target_os = "linux")]
static ISOLATED_AUDIO: std::sync::Mutex<
    std::collections::BTreeMap<String, std::sync::Weak<SessionAudio>>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// `id`'s sink and mic, when something still holds them.
#[cfg(target_os = "linux")]
pub(super) fn held_audio(id: &str) -> Option<Arc<SessionAudio>> {
    let held = ISOLATED_AUDIO.lock().unwrap_or_else(|e| e.into_inner());
    held.get(id).and_then(std::sync::Weak::upgrade)
}

/// `id`'s sink and mic: the ones a kept display's apps already play into, else new ones.
#[cfg(target_os = "linux")]
fn isolated_audio(id: &str, sink: &str, mic_source: &str) -> Arc<SessionAudio> {
    if let Some(audio) = held_audio(id) {
        return audio;
    }
    let audio = Arc::new(SessionAudio {
        audio: Arc::new(crate::audio::IsolatedAudio::start(
            sink.to_string(),
            mic_source.to_string(),
        )),
        rate_hz: AtomicU32::new(crate::audio::SAMPLE_RATE),
    });
    let mut held = ISOLATED_AUDIO.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|_, audio| audio.strong_count() > 0);
    held.insert(id.to_string(), Arc::downgrade(&audio));
    audio
}

/// Whether a session that joins nobody gets planes of its own. A seat's own session stays on the
/// shared ones: a switch moves it to the desktop.
#[cfg(target_os = "linux")]
pub(super) fn gets_own_planes(
    compositor: Option<crate::vdisplay::Compositor>,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> bool {
    compositor.is_some_and(|c| crate::compositor_route::session_is_isolated(c, route))
        && !plays_seat_mode()
}

/// Claim the isolation id a session on `profile_id` streams under, and read the rate of the sink
/// that a running display holds for it. A sink whose display died goes first: no app plays into
/// it, and its rate would bind the next one. Blocks on PipeWire.
#[cfg(target_os = "linux")]
pub(super) fn claim_isolation(profile_id: &str) -> (IsolationClaim, Option<u32>) {
    let claim = IsolationClaim::take(&isolation_id(profile_id));
    let audio = held_audio(&claim.0);
    if let Some(held) = &audio {
        if !crate::vdisplay::registry::isolation_lives(&claim.0) {
            held.audio.close_sink();
        }
    }
    let rate_hz = audio.and_then(|a| a.audio.held_rate());
    (claim, rate_hz)
}

/// The isolated planes `id` streams on, and the owner of its sink and mic. `id` is also the
/// registry's reuse key. A display this session starts makes the sink at `rate_hz`, this
/// session's capture rate.
#[cfg(target_os = "linux")]
pub(super) fn session_isolation(
    id: &str,
    rate_hz: u32,
) -> (crate::vdisplay::SessionIsolation, Arc<SessionAudio>) {
    let sink = format!("{}{id}", crate::audio::ISOLATED_SINK_PREFIX);
    let mic_source = format!("punktfunk-mic-{id}");
    let audio = isolated_audio(id, &sink, &mic_source);
    audio.rate_hz.store(rate_hz, Ordering::Relaxed);
    let mut iso =
        crate::vdisplay::SessionIsolation::new(id.to_string(), Some(sink), Some(mic_source));
    iso.audio = Some(crate::vdisplay::AudioHold::new(audio.clone()));
    (iso, audio)
}
