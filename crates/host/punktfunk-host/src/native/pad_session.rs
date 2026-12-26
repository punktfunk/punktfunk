//! A pad session: a device's controllers reach this host's games, and no picture is streamed back.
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
//!
//! The device may ask for the host's sound and stop it again. While it does, [`HostSound`] runs a
//! stream's audio thread on the output the host plays to. The host's default device and its
//! speakers stay as they are.

use super::audio::{audio_thread, PlaneArgs};
use super::input::{self, ClientInput};
use super::scope::SIDE_THREAD_JOIN_GRACE;
use super::{handshake, link, Admitted, Said, Served, SessionHost, SessionScope};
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

/// One run of the audio thread.
struct Run {
    stop: Arc<AtomicBool>,
    /// Ends with the number after its last packet.
    thread: std::thread::JoinHandle<u32>,
}

/// The host's sound in one pad session: at most one audio thread, up while the device asks.
/// Dropping it tells the thread to stop, so a cancelled session leaves none.
#[derive(Default)]
struct HostSound {
    run: Option<Run>,
    /// The next packet's number. The device drops a number it has passed, so a run counts on
    /// from the one before it.
    seq: u32,
}

impl HostSound {
    /// One step toward `wanted`. `start` gets the run's stop flag and its first packet's number,
    /// once the run before it is gone. A run that ended by itself, for want of an encoder or of
    /// datagrams, starts again only on the device's next ask.
    fn follow(
        &mut self,
        wanted: bool,
        start: impl FnOnce(Arc<AtomicBool>, u32) -> std::io::Result<std::thread::JoinHandle<u32>>,
    ) -> std::io::Result<()> {
        let up = |r: &Run| !r.stop.load(Ordering::SeqCst);
        if self.run.as_ref().is_some_and(up) == wanted {
            return Ok(());
        }
        if self.stop() && wanted {
            let stop = Arc::new(AtomicBool::new(false));
            let thread = start(stop.clone(), self.seq)?;
            self.run = Some(Run { stop, thread });
        }
        Ok(())
    }

    /// Tells the run to stop. `true` once its thread is gone.
    fn stop(&mut self) -> bool {
        if let Some(run) = &self.run {
            run.stop.store(true, Ordering::SeqCst);
            if !run.thread.is_finished() {
                return false;
            }
        }
        if let Some(run) = self.run.take() {
            self.seq = run.thread.join().unwrap_or(self.seq);
        }
        true
    }

    /// The session's end: stops the run and waits for it, as long as a teardown waits for a side
    /// thread.
    async fn end(mut self) {
        let deadline = tokio::time::Instant::now() + SIDE_THREAD_JOIN_GRACE;
        while !self.stop() {
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!("the pad session's audio thread did not exit — detaching it");
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}

impl Drop for HostSound {
    fn drop(&mut self) {
        if let Some(run) = &self.run {
            run.stop.store(true, Ordering::SeqCst);
        }
    }
}

/// A stream's audio thread on what the host itself plays. It keeps the host's sound on the host
/// for as long as it runs, which is why the guard comes before the capture opens.
fn spawn_sound(args: PlaneArgs, seq: u32) -> std::io::Result<std::thread::JoinHandle<u32>> {
    let run = move || {
        let _keeps_host = crate::audio::capture_policy::keep_host_audio_guard();
        audio_thread(args, seq)
    };
    std::thread::Builder::new()
        .name("punktfunk1-audio".into())
        .spawn(run)
}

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
        .with(registry::FEATURE_PROFILES)
        .with(registry::FEATURE_PAD_SESSION_AUDIO);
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
            // Its audio fields say stereo Opus at 48 kHz, the format of the host's sound.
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
    let sound_wanted = Arc::new(AtomicBool::new(false));
    let takes_asks = features.has(registry::FEATURE_PAD_SESSION_AUDIO);
    scope.task(control(
        (send, recv),
        conn.clone(),
        controls.grants.clone(),
        input_tx,
        pad_rx,
        access_rx,
        takes_asks.then(|| sound_wanted.clone()),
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
    let plane = handshake::AudioPlane::from_welcome(&answer.welcome);
    let channels = answer.welcome.audio_channels;
    let captures = host.opts.source.captures_sound();
    let mut sound = HostSound::default();
    while !stop.load(Ordering::SeqCst) {
        let wanted = captures && sound_wanted.load(Ordering::SeqCst);
        let followed = sound.follow(wanted, |stop, seq| {
            let args = PlaneArgs {
                conn: conn.clone(),
                stop,
                audio_cap: host.audio_cap.clone(),
                channels,
                // No video shares the link, so the operator's tier is granted whole.
                budget: handshake::audio_budget(false, u32::MAX, channels, plane.layout),
                plane,
                isolated: None,
                keeps_host: true,
                tap: false,
                published: Default::default(),
                tap_from: None,
                muted: controls.muted.clone(),
                counters: who.counters.clone(),
                audio_epochs: None,
                pcm_parts: false,
            };
            spawn_sound(args, seq)
        });
        if let Err(e) = followed {
            tracing::warn!(error = %e, "audio thread spawn");
            sound_wanted.store(false, Ordering::SeqCst);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    sound.end().await;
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
/// the clock probe, echoed in the session clock, and the ask for the host's sound, kept in
/// `sound_wanted` (`None`: the answer did not offer it). Out: the pads' player numbers, a
/// physical pad's feature reports and access changes. Ends with the stream.
async fn control(
    (mut send, mut recv): (link::CtlSend, link::CtlReader),
    conn: link::SessionLink,
    grants: Arc<AtomicU32>,
    input_tx: std::sync::mpsc::SyncSender<ClientInput>,
    mut pad_rx: tokio::sync::mpsc::UnboundedReceiver<input::PadToClient>,
    mut access_rx: tokio::sync::mpsc::UnboundedReceiver<AccessUpdate>,
    sound_wanted: Option<Arc<AtomicBool>>,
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
                } else if let Ok(ask) = v2msg::decode::<v2msg::AudioWanted>(ty, &body) {
                    if let Some(wanted) = &sound_wanted {
                        if wanted.swap(ask.wanted, Ordering::SeqCst) != ask.wanted {
                            tracing::info!(wanted = ask.wanted, "pad session: the host's sound");
                        }
                    }
                    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Result as Io;

    /// A stand-in for the audio thread: runs until its stop flag and sends five packets.
    fn five_packets(stop: Arc<AtomicBool>, seq: u32) -> Io<std::thread::JoinHandle<u32>> {
        Ok(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            seq + 5
        }))
    }

    /// One audio thread at a time, up while the device asks. The next run numbers its packets on
    /// from the last one, because the device drops a number it has passed. An ask that comes
    /// back while the thread still stops gets a new run once that thread is gone.
    #[tokio::test]
    async fn one_audio_thread_follows_the_ask() {
        let mut sound = HostSound::default();
        let starts = std::cell::Cell::new(0);
        let step = |sound: &mut HostSound, wanted: bool| {
            sound
                .follow(wanted, |stop, seq| {
                    starts.set(starts.get() + 1);
                    five_packets(stop, seq)
                })
                .unwrap();
        };
        step(&mut sound, false);
        assert_eq!(starts.get(), 0, "nothing runs before the device asks");
        for run in 1..=3 {
            let last = starts.get();
            while starts.get() == last {
                step(&mut sound, true);
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            step(&mut sound, true);
            assert_eq!((starts.get(), sound.seq), (run, 5 * (run - 1)));
            step(&mut sound, false);
        }
        let stop = sound.run.as_ref().map(|r| r.stop.clone());
        sound.end().await;
        assert!(stop.is_none_or(|s| s.load(Ordering::SeqCst)));
    }

    /// A run that ends by itself is not started over and over. The device's next ask starts one.
    #[tokio::test]
    async fn a_run_that_gave_up_waits_for_the_next_ask() {
        let mut sound = HostSound::default();
        let gone = |_, seq| Ok(std::thread::spawn(move || seq + 1));
        sound.follow(true, gone).unwrap();
        while !sound.run.as_ref().unwrap().thread.is_finished() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        sound.follow(true, |_, _| panic!("started again")).unwrap();
        sound.follow(false, |_, _| panic!("not asked")).unwrap();
        sound.follow(true, five_packets).unwrap();
        assert_eq!(sound.seq, 1);
        sound.end().await;
    }

    /// Only a host with a real picture source opens a capture: a test host never does.
    #[test]
    fn a_synthetic_host_captures_no_sound() {
        use super::super::Punktfunk1Source;
        assert!(!Punktfunk1Source::Synthetic.captures_sound());
        assert!(Punktfunk1Source::Virtual.captures_sound());
        assert!(Punktfunk1Source::Software.captures_sound());
    }
}
