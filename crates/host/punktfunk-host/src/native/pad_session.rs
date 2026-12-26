//! A pad session: a device's controllers reach this host's games, and nothing is streamed back.
//!
//! [`run`] serves a `PadHello` once the pairing gate let the device in. It shares a stream's
//! admission (trust record, profile, lock, placement), input thread, datagram reader, access
//! watch and teardown. It runs none of a stream's video: no slot, no display, no encoder, no
//! data plane, no launch, and no entry in the display admission table or among the live
//! sessions. The pads appear on the desktop of the host process that serves the session, so
//! placement decides which seat gets them.
//!
//! The session starts with the device's grants cut to the gamepad. It is listed in
//! [`pads`], where an operator's stop and an unpairing find it. One device holds one: a second
//! hello ends the first and waits for its pads to go, so a redial after a lost link gets its
//! player numbers back.

use super::input::{self, ClientInput};
use super::{link, Admitted, Said, Served, SessionHost, SessionScope};
use crate::events::SessionEndReason;
use crate::lifecycle::{Lifecycle, Phase};
use crate::session_status::{is_client, pads, session_client_label};
use anyhow::{anyhow, Context, Result};
use punktfunk_core::quic::v2::hello::{ClientHello, Ready, ServerHello};
use punktfunk_core::quic::v2::{io as v2io, msg as v2msg, registry};
use punktfunk_core::quic::{AccessUpdate, ClockEcho, ClockProbe, Welcome, GRANT_GAMEPAD};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

/// What a device without the gamepad grant reads.
const NOT_ALLOWED: &str = "This device isn't allowed to send a controller to this host. The \
     host's owner can allow it on the Devices page of the host's web console.";

/// How long a new pad session waits for the same device's earlier one to let its pads go. The
/// earlier one joins its input thread within the scope's own bound, which is longer; past this
/// wait the new session starts and its pads may take other player numbers.
const TAKEOVER: std::time::Duration = std::time::Duration::from_secs(3);

/// Ends the pad sessions device `fp` holds and waits until they are off the list, at most
/// [`TAKEOVER`].
async fn take_over(fp: &str) {
    if pads::end(SessionEndReason::Local, |s| is_client(&s.client, fp)) == 0 {
        return;
    }
    tracing::info!("pad session: this device's earlier one ends for its new one");
    let deadline = tokio::time::Instant::now() + TAKEOVER;
    while pads::held_by(fp) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// The pad session `first` asks for, from admission to its one teardown. A device whose profile
/// plays on a seat is redirected there and holds no seat. A device that may send no controller
/// is refused in words.
pub(super) async fn run(
    conn: link::SessionLink,
    mut send: link::CtlSend,
    mut recv: link::CtlReader,
    first: ClientHello,
    host: &SessionHost,
) -> Result<Served> {
    let admitted = super::admit_here(host, &conn, &mut send, &mut recv, &first, true).await;
    let Some((mut who, resolved)) = admitted.inspect_err(|_| {
        // A failed setup with no words, before any answer, is how a host that can't read a
        // pad hello ends one. This host ends its own failure another way.
        conn.close(1, b"error");
    })?
    else {
        return Ok(Served::Session);
    };
    who.grants &= GRANT_GAMEPAD;
    if who.grants == 0 {
        let code = punktfunk_core::reject::RejectReason::Denied.close_code();
        let said = Said::new("close_pad_not_allowed", NOT_ALLOWED);
        conn.refuse_said(code, &said).await;
        anyhow::bail!("a device without the gamepad grant asked for a pad session");
    }
    if let Some(fp) = &who.fp_hex {
        take_over(fp).await;
    }
    let mut scope = SessionScope::without_display(Lifecycle::new(), conn);
    scope.hold(who.count.take());
    scope.hold(who.presence.take());
    super::spawn_end_watch(&scope);
    super::spawn_profile_watch(
        &scope,
        &host.profiles,
        resolved.id.clone(),
        who.fp_hex.clone(),
    );
    scope.life().enter(Phase::Negotiating);
    let result = serve(&mut scope, (send, recv), &first, host, who, &resolved.id).await;
    scope.finish(&result).await;
    result.map(|()| Served::Session)
}

/// The answer, the input plane and the control loop, then the wait for the session's end: its
/// connection closing, an operator's stop, its access running out, or the device's next hello.
async fn serve(
    scope: &mut SessionScope,
    (mut send, mut recv): (link::CtlSend, link::CtlReader),
    first: &ClientHello,
    host: &SessionHost,
    mut who: Admitted,
    profile: &str,
) -> Result<()> {
    let conn = scope.conn().clone();
    let hello = &first.hello;
    let gamepad = super::resolve_gamepad(hello.gamepad, who.knobs.steam_force);
    let pad_audio = super::pad_audio::host_cap(hello.client_caps, who.knobs.pad_audio);
    let offered = punktfunk_core::quic::v2::features::FeatureSet::default()
        .with(registry::FEATURE_PAD_WRITES)
        .with(registry::FEATURE_PROFILES);
    let features = first
        .features
        .intersect(offered)
        .with(registry::FEATURE_PAD_SESSION);
    let session = conn.v2_session();
    let answer = ServerHello {
        welcome: Welcome {
            mode: hello.mode,
            gamepad,
            host_caps: punktfunk_core::quic::HOST_CAP_GAMEPAD_STATE
                | if pad_audio {
                    punktfunk_core::quic::HOST_CAP_PAD_AUDIO
                } else {
                    0
                },
            grants: who.grants,
            expires_in_secs: who.expires_in_secs,
            ..Welcome::unstated()
        },
        session_id: session.session_id,
        clock_origin_ns: session.clock.origin_ns(),
        // No media crosses a pad session, so there is nothing to seal.
        suite: None,
        features,
        profile: Some(profile.to_owned()),
        screen: None,
        picture: None,
        role: None,
        rollover: who.rollover,
        vr: None,
    };
    let greeted = async {
        v2io::send(&mut send, &answer).await?;
        let (ty, body) = recv.read_frame().await?;
        v2msg::decode::<Ready>(ty, &body).map_err(|e| anyhow!("Ready decode: {e:?}"))?;
        anyhow::Ok(())
    };
    tokio::time::timeout(super::HANDSHAKE_TIMEOUT, greeted)
        .await
        .map_err(|_| anyhow!("pad handshake timed out"))??;
    scope.life().enter(Phase::BringUp);

    let (access_tx, access_rx) = tokio::sync::mpsc::unbounded_channel::<AccessUpdate>();
    let (pad_tx, pad_rx) = tokio::sync::mpsc::unbounded_channel::<input::PadToClient>();
    let (controls, pad_id) = super::session_controls(host, &who, None, access_tx.clone(), None);
    let (input_tx, input_rx) = input::queue(super::INPUT_QUEUE_DEPTH);
    {
        let (conn, stop) = (conn.clone(), scope.life().stop_flag().clone());
        let route = input::InputRoute::new(host.inj_tx.clone());
        let pad_writes = features.has(registry::FEATURE_PAD_WRITES);
        let (controls, counters, knobs) = (controls.clone(), who.counters.clone(), who.knobs);
        scope
            .thread("punktfunk1-input", move || {
                input::input_thread(
                    input_rx,
                    conn,
                    route,
                    gamepad,
                    pad_audio,
                    pad_id,
                    controls.pad_slots,
                    controls.shared_pad_slot,
                    Some(pad_tx),
                    pad_writes,
                    // No pen and no touchpad: both act on a screen.
                    Default::default(),
                    controls.grants,
                    input::FrameMap::default(),
                    controls.pads,
                    stop,
                    counters,
                    knobs,
                    None,
                )
            })
            .context("spawn input thread")?;
    }
    // A pad session sends no video, so its client's feedback has no reader.
    let (feedback_tx, _) = tokio::sync::mpsc::channel(1);
    input::spawn_datagram_reader(
        conn.clone(),
        controls.grants.clone(),
        who.counters.clone(),
        host.mic_tx.clone(),
        input_tx.clone(),
        feedback_tx,
        None,
        None,
    );
    scope.task(control(
        (send, recv),
        conn.clone(),
        controls.grants.clone(),
        input_tx,
        pad_rx,
        access_rx,
    ));
    let name = super::client_name(&host.np, who.fp_hex.as_deref(), hello);
    let unused_clipboard = Arc::new(AtomicBool::new(false));
    super::watch_access(
        scope,
        &mut who,
        &controls,
        &unused_clipboard,
        access_tx,
        &name,
    );
    super::emit_connected(
        scope,
        crate::events::ClientRef {
            name: name.clone().unwrap_or_default(),
            fingerprint: who.fp_hex.clone(),
            plane: conn.plane(),
            preset: None,
            profile: Some(who.profile_ref.clone()),
        },
    );
    if host.opts.source == super::Punktfunk1Source::Synthetic && who.knobs.test_feedback {
        super::send_test_feedback(&conn);
    }
    let id = crate::session_status::next_id();
    scope.hold(pads::register(pads::PadSession {
        id,
        life: scope.life().clone(),
        controls: controls.clone(),
        client: session_client_label(who.fp_hex.as_deref(), Some(conn.remote_address().ip())),
        client_name: name,
        plane: conn.plane(),
        started: std::time::Instant::now(),
    }));
    scope.life().enter(Phase::Streaming);
    tracing::info!(
        id,
        peer = %conn.remote_address(),
        %profile,
        gamepad = gamepad.as_str(),
        client = first.client_label.as_deref().unwrap_or("-"),
        "pad session started"
    );
    // The end watch sets `stop` when the connection closes, as every other end does.
    let stop = scope.life().stop_flag().clone();
    while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // The device's pads, for its next emulator launch.
    if let Some(device) = controls.fingerprint.clone() {
        let feed = controls.pads.clone();
        tokio::task::spawn_blocking(move || crate::emulators::remember_pads(&device, &feed.seen()));
    }
    tracing::info!(id, reason = ?scope.life().reason(), "pad session ended");
    Ok(())
}

/// A write to the control stream. A client that leaves one unread for
/// [`super::PENDING_EVERY`] is closed, so the lanes behind it cannot grow without bound.
async fn tell<M: v2msg::V2Message>(
    send: &mut link::CtlSend,
    conn: &link::SessionLink,
    msg: &M,
) -> std::io::Result<()> {
    match tokio::time::timeout(super::PENDING_EVERY, v2io::send(send, msg)).await {
        Ok(sent) => sent,
        Err(_) => {
            tracing::warn!(peer = %conn.remote_address(), "control stream unread, pad session closed");
            conn.close(1, b"error");
            Err(std::io::ErrorKind::TimedOut.into())
        }
    }
}

/// The control stream of a pad session. In: which controller a pad is, under the gamepad grant,
/// and the clock probe, echoed in the session clock. Out: the pads' player numbers, a physical
/// pad's feature reports and access changes. Ends with the stream.
async fn control(
    (mut send, mut recv): (link::CtlSend, link::CtlReader),
    conn: link::SessionLink,
    grants: Arc<AtomicU32>,
    input_tx: std::sync::mpsc::SyncSender<ClientInput>,
    mut pad_rx: tokio::sync::mpsc::UnboundedReceiver<input::PadToClient>,
    mut access_rx: tokio::sync::mpsc::UnboundedReceiver<AccessUpdate>,
) {
    let clock = conn.v2_session().clock.clone();
    let (mut pads_open, mut access_open) = (true, true);
    loop {
        let sent = tokio::select! {
            frame = recv.read_frame() => {
                let Ok((ty, body)) = frame else { break };
                if let Ok(id) = v2msg::decode::<punktfunk_core::quic::PadIdentity>(ty, &body) {
                    let granted = grants.load(Ordering::Relaxed) & GRANT_GAMEPAD != 0;
                    if granted && input_tx.try_send(ClientInput::PadIdentity(id)).is_err() {
                        tracing::warn!("pad identity dropped: input queue full");
                    }
                    Ok(())
                } else if let Ok(probe) = v2msg::decode::<ClockProbe>(ty, &body) {
                    let echo = ClockEcho {
                        t1_ns: probe.t1_ns,
                        t2_ns: clock.to_wire(super::now_ns()),
                        t3_ns: clock.to_wire(super::now_ns()),
                    };
                    tell(&mut send, &conn, &echo).await
                } else {
                    Ok(())
                }
            }
            msg = pad_rx.recv(), if pads_open => match msg {
                Some(input::PadToClient::Slots(s)) => tell(&mut send, &conn, &s).await,
                Some(input::PadToClient::Feature(f)) => tell(&mut send, &conn, &f).await,
                None => {
                    pads_open = false;
                    Ok(())
                }
            },
            update = access_rx.recv(), if access_open => match update {
                Some(u) => tell(&mut send, &conn, &u).await,
                None => {
                    access_open = false;
                    Ok(())
                }
            },
        };
        if sent.is_err() {
            break;
        }
    }
}
