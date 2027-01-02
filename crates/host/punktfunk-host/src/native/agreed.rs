//! What the handshake agreed for a session, and the virtual source's display half built
//! from it.

use super::*;

/// What the handshake settled, and what the session derives from it at once.
pub(super) struct Agreed {
    pub(super) n: handshake::Negotiated,
    /// `Copy` so the control task's `async move` and SessionContext both keep it.
    pub(super) codec: crate::encode::Codec,
    pub(super) gates: caps::ModeGates,
    pub(super) told: caps::ToldCaps,
    pub(super) format_change_ok: bool,
    /// The further screens the client asked for, when it speaks them.
    pub(super) screens: Option<Vec<v2msg::Screen>>,
}

/// Whether device `fp`'s display slot follows its mode (`identity: per-client-mode`), so a
/// live resize would resolve a different slot.
pub(super) fn slot_follows_the_mode(
    store: &crate::vdisplay::policy::DisplayPolicyStore,
    fp: Option<[u8; 32]>,
) -> bool {
    store.identity_for(fp.map(hex::encode).as_deref())
        == Some(crate::vdisplay::policy::Identity::PerClientMode)
}

/// The handshake under [`HANDSHAKE_TIMEOUT`], then [`Phase::BringUp`](crate::lifecycle::Phase).
pub(super) async fn negotiate_session(
    scope: &mut SessionScope,
    (send, recv): (&mut link::CtlSend, &mut link::CtlReader),
    first: &ClientHello,
    host: &SessionHost,
    who: &Admitted,
    resolved: crate::profiles::Resolved,
) -> Result<Agreed> {
    let prep_done = scope.prep_done();
    let life = scope.life();
    let negotiation = handshake::Negotiation {
        conn: scope.conn(),
        first,
        source: host.opts.source,
        frames: host.opts.frames,
        bringup: &who.bringup,
        quit: life.quit_flag(),
        lease_quit: life.lease_quit(),
        stop: life.stop_flag(),
        prep_done,
        grants: who.grants,
        expires_in_secs: who.expires_in_secs,
        resolved,
        knobs: who.knobs,
        rollover: who.rollover,
        vr: host.vr.as_ref(),
        mgmt_port: host.mgmt_port,
    };
    let n = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        handshake::negotiate(negotiation, send, recv),
    )
    .await
    .map_err(|_| anyhow!("handshake timed out after {HANDSHAKE_TIMEOUT:?}"))??;
    life.enter(crate::lifecycle::Phase::BringUp);
    tracing::info!(
        client_kind = n.client_link.kind,
        client_mbps = n.client_link.mbps,
        host_kind = n.host_link.iface_kind,
        host_mbps = n.host_link.link_mbps,
        "link facts of both ends"
    );
    // Read here and kept: a console change mid-session must not change this session's answer. A
    // `join` session is asked at each switch, by its display's hold.
    let tenure = n.terms.tenure;
    let gates = caps::ModeGates {
        per_client_mode: slot_follows_the_mode(
            crate::vdisplay::policy::prefs(),
            scope.conn().peer_fingerprint(),
        ),
        mirrors: tenure.mirrors(),
        vr: n.vr.is_some(),
    };
    // A VR session's format is the driver's pool: every ask to change it is refused.
    let format_change_ok = tenure.may_change_format() && n.vr.is_none();
    let told = caps::ToldCaps::new(
        punktfunk_core::quic::SessionCaps {
            compositor: n.welcome.compositor,
            host_caps: n.welcome.host_caps,
            host_caps2: n.welcome.host_caps2,
            features: n.features,
        },
        first.features,
    );
    let codec = n.terms.codec;
    tracing::info!(
        peer = %scope.conn().remote_address(),
        mode = ?n.terms.hello.mode,
        compositor = n.terms.compositor.map(|c| c.id()).unwrap_or("none"),
        gamepad = n.welcome.gamepad.as_str(),
        // Build + the shell that dialled, so two sessions from one device are told apart here.
        // "-" is a client too old to send one.
        client = n.client_label.as_deref().unwrap_or("-"),
        "handshake complete — streaming"
    );
    let screens = n
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_SCREENS)
        .then(|| first.screens.clone());
    Ok(Agreed {
        n,
        codec,
        gates,
        told,
        format_change_ok,
        screens,
    })
}

/// What the display half takes of the session's lanes.
pub(super) struct DisplayLanes {
    pub(super) launch_outcome: crate::gamelease::OutcomeTx,
    pub(super) frame_map: input::FrameMap,
    #[cfg(target_os = "linux")]
    pub(super) gamescope_xwayland: pf_clipboard::GamescopeXwayland,
    #[cfg(target_os = "linux")]
    pub(super) input_tx: std::sync::mpsc::SyncSender<ClientInput>,
}

/// The virtual source's display half. The stream thread owns it for every source, so the
/// launch claim and the input sender drop with the thread, before teardown joins input.
pub(super) fn display_half(
    scope: &SessionScope,
    host: &SessionHost,
    knobs: SessionKnobs,
    n: handshake::Negotiated,
    screens: Option<Vec<v2msg::Screen>>,
    lanes: DisplayLanes,
    launch: SessionLaunch,
) -> impl FnOnce(StreamCommon) -> SessionContext + use<> {
    let conn = scope.conn().clone();
    // Re-points input across compositor switches and hands identity to backends.
    #[cfg(target_os = "linux")]
    let (isolation, input_route, inj_session_tx, follows_seat) = (
        scope.planes().isolation.clone(),
        scope.planes().input_route.clone(),
        scope.planes().inj_session_tx.clone(),
        plays_seat_mode(),
    );
    #[cfg(target_os = "linux")]
    let inj_tx = host.inj_tx.clone();
    let host_knobs = host.knobs;
    let handshake::Negotiated {
        terms,
        welcome,
        features,
        vr,
        ..
    } = n;
    // Read back from what the ServerHello agreed.
    let mut format_facts = handshake::FormatFacts::of(
        &terms.hello,
        crate::session_plan::StudioAsk::of(&features),
        terms.compositor,
        terms.gamescope_route.as_ref(),
        &knobs,
        terms.joined.as_ref(),
        handshake::follows_source(&features, &terms.tenure),
        terms.mirrored(),
    );
    format_facts.kept_hdr = terms.kept_hdr;
    // The content the Welcome was resolved for, not a second look at it.
    format_facts.content_hdr = format_facts
        .follows_content()
        .then_some(welcome.color.is_hdr());
    if vr.is_some() {
        format_facts = format_facts.of_vr();
    }
    // Mid-stream resize counterpart; latest accepted Reconfigure wins.
    let resize_ms: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
    move |common| SessionContext {
        common,
        terms,
        format_facts,
        host_knobs,
        knobs,
        conn,
        launch,
        launch_outcome: lanes.launch_outcome,
        frame_map: lanes.frame_map,
        #[cfg(target_os = "linux")]
        gamescope_xwayland: lanes.gamescope_xwayland,
        resize_ms,
        #[cfg(target_os = "linux")]
        input_tx: lanes.input_tx,
        #[cfg(target_os = "linux")]
        isolation,
        #[cfg(target_os = "linux")]
        input_route,
        #[cfg(target_os = "linux")]
        inj_shared_tx: inj_tx,
        #[cfg(target_os = "linux")]
        inj_session_tx,
        #[cfg(target_os = "linux")]
        follows_seat,
        screens,
        vr,
    }
}
