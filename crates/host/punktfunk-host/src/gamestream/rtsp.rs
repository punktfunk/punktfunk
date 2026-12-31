//! GameStream RTSP handshake on TCP 48010. Hand-rolled: GameStream uses `streamid=`
//! targets, the literal `DEADBEEFCAFE` session, and X-SS-* headers that stock RTSP
//! crates do not speak. Moonlight sequence: OPTIONS → DESCRIBE → SETUP(audio/video/
//! control) → ANNOUNCE → PLAY. ANNOUNCE carries the negotiated stream config; PLAY
//! starts the media stages.
//!
//! One native thread per connection, not the per-frame hot path. DESCRIBE offers
//! `SS_ENC_VIDEO` (per-shard AES-128-GCM), `SS_ENC_CONTROL_V2` (per-direction
//! control nonces and sealed RTSP), and `SS_ENC_AUDIO` (AES-CBC Opus). Shipping
//! modes never require them. `PUNKTFUNK_GAMESTREAM_ENCRYPT=0` offers none;
//! `video` offers only video. Audio still follows a client that asks for it
//! the legacy way. See [`EncOffer`].
//!
//! A sealed connection is recognised, not negotiated: [`ENCRYPTED_MESSAGE_TYPE_BIT`].

use super::audio;
use super::rtsp_wire::{
    audio_passthrough, find_subslice, parse_announce, parse_request, stream_type, take_message,
    Request, MAX_RTSP_HEADER,
};
use super::stream::{self, StreamConfig};
use super::GsState;
use super::{LaunchSession, SessionKind, AUDIO_PORT, CONTROL_PORT, RTSP_PORT, VIDEO_PORT};
use crate::encode::Codec;
use crate::inject::pad_kind::{resolve_pad_kind, steam_forced};
use crate::session_plan::{No444, NoHdr};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Unauthenticated, one thread per connection. Cap concurrent slots, per-read
// timeout, whole-request deadline, and header/body size so a pre-auth peer cannot
// pin a thread or grow memory. Real GameStream RTSP is a few hundred bytes.
const MAX_RTSP_CONNS: usize = 8;
const RTSP_READ_TIMEOUT: Duration = Duration::from_secs(15);
// Per-read timeout bounds one read, not the request: a byte just inside it
// resets forever and pins a slot. This bounds the whole message instead.
pub(super) const RTSP_REQUEST_DEADLINE: Duration = Duration::from_secs(30);
const MAX_RTSP_MSG: usize = 128 * 1024;

/// Live connection count. Cap is [`MAX_RTSP_CONNS`]; [`ConnGuard`] decrements on panic too.
static RTSP_ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Releases the [`RTSP_ACTIVE`] slot on exit or panic.
struct ConnGuard;
impl Drop for ConnGuard {
    fn drop(&mut self) {
        RTSP_ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn spawn(state: Arc<GsState>) -> Result<()> {
    let listener = super::tls::bind_exclusive((std::net::Ipv4Addr::UNSPECIFIED, RTSP_PORT).into())
        .with_context(|| format!("bind RTSP {RTSP_PORT}"))?;
    tracing::info!(port = RTSP_PORT, "RTSP listening");
    std::thread::Builder::new()
        .name("punktfunk-rtsp".into())
        .spawn(move || {
            for conn in listener.incoming() {
                match conn {
                    Ok(stream) => {
                        if RTSP_ACTIVE.fetch_add(1, Ordering::Relaxed) >= MAX_RTSP_CONNS {
                            RTSP_ACTIVE.fetch_sub(1, Ordering::Relaxed);
                            tracing::warn!("RTSP: too many concurrent connections — dropping");
                            continue; // `stream` drops, connection closed
                        }
                        // The guard moves into the closure: a refused thread drops the closure,
                        // the guard and the stream, which frees the slot and closes the connection.
                        let guard = ConnGuard;
                        let st = state.clone();
                        let spawned = std::thread::Builder::new()
                            .name("punktfunk-rtsp-conn".into())
                            .spawn(move || {
                                let _guard = guard;
                                if let Err(e) = handle_conn(stream, st) {
                                    tracing::warn!(error = %format!("{e:#}"), "RTSP connection ended");
                                }
                            });
                        if let Err(e) = spawned {
                            tracing::warn!(error = %e, "RTSP connection thread did not start — dropping");
                        }
                    }
                    Err(e) => {
                        // A persistent accept error (fd exhaustion) returns at once: pause so the
                        // loop does not spin a core and flood the log.
                        tracing::warn!(error = %e, "RTSP accept failed — backing off 100ms");
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        })
        .context("spawn RTSP thread")?;
    Ok(())
}

fn handle_conn(mut stream: TcpStream, state: Arc<GsState>) -> Result<()> {
    let peer = stream.peer_addr().ok();
    let _ = stream.set_read_timeout(Some(RTSP_READ_TIMEOUT));
    let deadline = Instant::now() + RTSP_REQUEST_DEADLINE;
    let mut buf: Vec<u8> = Vec::new();
    // First byte picks framing: MSB set = sealed (`typeAndLength`); ASCII method
    // = plaintext. Answer in kind — no negotiation state.
    if !fill_at_least(&mut stream, &mut buf, 1, deadline)? {
        return Ok(());
    }
    let sealed = buf[0] & 0x80 != 0;
    // Sealed RTSP uses the `/launch` rikey, so it cannot precede a launch.
    let key = state
        .launch
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|s| s.gcm_key);
    let key = match (sealed, key) {
        (false, _) => None,
        (true, Some(k)) => Some(k),
        (true, None) => {
            anyhow::bail!("sealed RTSP message arrived with no launch session to key it")
        }
    };
    // One request per TCP connection: moonlight-common-c reads until EOF, so
    // we answer once and close. Session state lives in `GsState`.
    let req = match key {
        Some(k) => read_sealed_message(&mut stream, &mut buf, deadline, &k)?,
        None => read_message(&mut stream, &mut buf, deadline)?,
    };
    if let Some(req) = req {
        tracing::debug!(
            method = %req.method,
            cseq = %req.cseq,
            sealed,
            headers = %req.head.replace("\r\n", " | "),
            body = %req.body.replace("\r\n", " | "),
            "RTSP request"
        );
        let resp = handle_request(&req, &state, peer);
        let out = match key {
            Some(k) => seal_response(&k, resp.as_bytes()),
            None => resp.into_bytes(),
        };
        stream.write_all(&out).context("RTSP write")?;
        stream.flush().ok();
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }
    Ok(())
}

/// One RTSP message (headers + Content-Length body). Remainder stays in `buf`.
/// `deadline` is the whole-request budget; the per-read timeout does not bound that.
fn read_message(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    deadline: Instant,
) -> Result<Option<Request>> {
    loop {
        if Instant::now() >= deadline {
            anyhow::bail!("RTSP request deadline exceeded");
        }
        if let Some(req) = take_message(buf)? {
            return Ok(Some(req));
        }
        let mut tmp = [0u8; 8192];
        let n = stream.read(&mut tmp).context("RTSP read")?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > MAX_RTSP_MSG {
            anyhow::bail!("RTSP message exceeds limit");
        }
    }
}

/// Gate a state-changing RTSP verb on the pairing-gated `/launch` session.
/// The RTSP/UDP media plane is unauthenticated, so honor `ANNOUNCE`/`PLAY`/
/// `TEARDOWN` only for the client that completed `/launch`, and — when the
/// launching IP is known — only from that source IP. `nvhttp` pins `/launch`
/// to a client cert. Returns the session; `PLAY` needs keys/appid, others use
/// it as a bool.
fn authorized_launch(state: &GsState, peer: Option<SocketAddr>) -> Option<LaunchSession> {
    let ls = (*state.launch.lock().unwrap_or_else(|e| e.into_inner()))?;
    match (ls.peer_ip, peer.map(|p| p.ip())) {
        (Some(want), Some(got)) if want != got => None,
        // Match, or either side missing the address: launch-present only.
        _ => Some(ls),
    }
}

// `&Arc<GsState>` not `&GsState`: PLAY's `'static` session-lost callback
// needs an owned clone.
fn handle_request(req: &Request, state: &Arc<GsState>, peer: Option<SocketAddr>) -> String {
    match req.method.as_str() {
        "OPTIONS" => response(
            &req.cseq,
            &[("Public", "OPTIONS DESCRIBE SETUP ANNOUNCE PLAY TEARDOWN")],
            None,
        ),
        "DESCRIBE" => {
            let launch = authorized_launch(state, peer);
            let controller_touch =
                launch.is_some_and(|ls| takes_controller_touch(SessionKind::of_game(ls.gamepad)));
            let codecs = super::serverinfo::codec_mode_support();
            // A peer with no launch gets no session, so its question probes no GPU.
            let anchors = launch.is_some_and(|ls| {
                let encoder = super::encoder_for(ls.owner_fp.map(hex::encode).as_deref());
                anchors_a_loss(codecs, |codec| encoder.anchors_a_loss(codec))
            });
            response(
                &req.cseq,
                &[("Content-Type", "application/sdp")],
                Some(&describe_sdp(codecs, controller_touch, anchors)),
            )
        }
        "SETUP" => {
            // SETUP hands out the ping payload the media planes verify. Ungated, any
            // peer on 48010 can ask for it and win the endpoint race.
            if authorized_launch(state, peer).is_none() {
                tracing::warn!(
                    ?peer,
                    "RTSP SETUP — refused: not the paired `/launch` owner"
                );
                return response_status("401 Unauthorized", &req.cseq, &[], None);
            }
            // Session ping payload from `/launch`. The client echoes it as its first
            // datagram on each media port.
            let ping = state.av_ping_payload();
            let ping_hex = hex::encode(ping);
            // ENet connect data. Sunshine sends a decimal u32 and moonlight-common-rust
            // parses one; the control plane never reads it back.
            let connect_data = u32::from_be_bytes([ping[0], ping[1], ping[2], ping[3]]).to_string();
            let (port, extra) = match stream_type(&req.uri) {
                Some("audio") => (AUDIO_PORT, ("X-SS-Ping-Payload", ping_hex.as_str())),
                Some("video") => (VIDEO_PORT, ("X-SS-Ping-Payload", ping_hex.as_str())),
                Some("control") => (CONTROL_PORT, ("X-SS-Connect-Data", connect_data.as_str())),
                Some("mic") => {
                    tracing::info!("RTSP SETUP mic — accepted; this host takes no Moonlight mic");
                    (MIC_PORT, ("X-SS-Ping-Payload", ping_hex.as_str()))
                }
                _ => return response_status("404 Not Found", &req.cseq, &[], None),
            };
            let transport = format!("server_port={port}");
            response(
                &req.cseq,
                &[
                    ("Session", "DEADBEEFCAFE;timeout = 90"),
                    ("Transport", &transport),
                    extra,
                ],
                None,
            )
        }
        "ANNOUNCE" => {
            // ANNOUNCE overwrites stream/audio config; gate to the launch owner.
            let Some(ls) = authorized_launch(state, peer) else {
                tracing::warn!(
                    ?peer,
                    "RTSP ANNOUNCE — refused: not the paired `/launch` owner"
                );
                return response_status("401 Unauthorized", &req.cseq, &[], None);
            };
            let map = parse_announce(&req.body);
            if let Err(codec) = audio_passthrough(&map) {
                tracing::warn!(
                    codec,
                    "RTSP ANNOUNCE — refused: this host can't encode that audio passthrough codec"
                );
                return response_status("415 Unsupported Media Type", &req.cseq, &[], None);
            }
            if let Some(why) = pyrowave_refusal(&map, super::serverinfo::codec_mode_support()) {
                tracing::warn!(why, "RTSP ANNOUNCE — refused PyroWave");
                return response_status("400 Bad Request", &req.cseq, &[], None);
            }
            let app = super::apps::by_id(ls.appid).map(super::apps::AppEntry::routed);
            match stream_config(&map, app.as_ref(), ls.owner_fp) {
                Some(mut cfg) => {
                    cfg.studio_asked = cfg.studio_asked.on_own_display();
                    if let Err(e) = crate::encode::validate_refresh(cfg.fps) {
                        tracing::warn!(error = %format!("{e:#}"), "RTSP ANNOUNCE — refused maxFPS");
                        return response_status("400 Bad Request", &req.cseq, &[], None);
                    }
                    let owner = (state.joined.lock().unwrap_or_else(|e| e.into_inner()))
                        .as_ref()
                        .map(|(_, d)| d.clone());
                    if !follow_joined_colour(&mut cfg, &map, owner.as_ref()) {
                        tracing::warn!(
                            "RTSP ANNOUNCE — refused: the shared display is HDR and this stream \
                             can't be"
                        );
                        return response_status("406 Not Acceptable", &req.cseq, &[], None);
                    }
                    #[cfg(target_os = "linux")]
                    if owner.is_none() {
                        let kept = kept_range(&cfg, app.as_ref(), ls.owner_fp);
                        follow_kept_range(&mut cfg, kept);
                    }
                    // A Moonlight client decodes what it asked for, so it matches a shared
                    // capture's format or is refused.
                    let shared = owner.and_then(|o| o.format);
                    let can = super::stream::sample_format(&cfg);
                    let joined =
                        shared.map(|shared| crate::vdisplay::admission::joined_format(shared, can));
                    if let Some(Err(gap)) = joined {
                        tracing::warn!(
                            ?gap,
                            ?shared,
                            ?can,
                            "RTSP ANNOUNCE — refused: this stream can't take the shared \
                             capture's format"
                        );
                        return response_status("406 Not Acceptable", &req.cseq, &[], None);
                    }
                    tracing::info!(?cfg, "RTSP ANNOUNCE — negotiated stream config");
                    *state.stream.lock().unwrap_or_else(|e| e.into_inner()) = Some(cfg);
                }
                None => tracing::warn!("RTSP ANNOUNCE — missing required video config keys"),
            }
            let ap = audio_params(&map, gs_encryption_offer());
            tracing::info!(?ap, "RTSP ANNOUNCE — negotiated audio params");
            *state.audio_params.lock().unwrap_or_else(|e| e.into_inner()) = ap;
            response(&req.cseq, &[], None)
        }
        "PLAY" => {
            let Some(ls) = authorized_launch(state, peer) else {
                tracing::warn!(?peer, "RTSP PLAY — refused: not the paired `/launch` owner");
                return response_status("401 Unauthorized", &req.cseq, &[], None);
            };
            let cfg = state
                .stream
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            // Ends the whole session (both planes + launch). One plane detecting a
            // dead client must not leave the other streaming or a stale launch.
            let on_lost: super::OnSessionLost = {
                let st = state.clone();
                Arc::new(move || {
                    st.end_lost("client unreachable");
                })
            };
            // A launch that joined a native session shares its screen: it launches no app of its
            // own, and its audio taps the owner's sink.
            let joined = state
                .joined
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            match cfg {
                Some(mut cfg) if !state.streaming.swap(true, Ordering::SeqCst) => {
                    cfg.joined = joined.clone();
                    let app = super::apps::by_id(ls.appid)
                        .filter(|_| joined.is_none())
                        .map(super::apps::AppEntry::routed);
                    tracing::info!(app = ?app.as_ref().map(|a| &a.title), joined = joined.is_some(),
                        "RTSP PLAY — starting video stream");
                    // Rikey reaches the video plane only when `SS_ENC_VIDEO` was negotiated.
                    let video_key = cfg.encrypt_video.then_some(ls.gcm_key);
                    stream::start(
                        cfg,
                        app,
                        state.streaming.clone(),
                        state.force_idr.clone(),
                        state.rfi_range.clone(),
                        state.loss_stats.clone(),
                        state.video_hdr.clone(),
                        state.video_poke.clone(),
                        video_key,
                        state.video_cap.clone(),
                        state.stats.clone(),
                        on_lost.clone(),
                        &state.media,
                        state.counters.clone(),
                        // Game exit is a deliberate end (player finished), not a drop. Same
                        // distinction as the native close code; teardown policy keys off it.
                        stream::GameLifetime {
                            quit: state.quit.clone(),
                            preempted: state.preempted.clone(),
                            hold: std::sync::Mutex::new(
                                state.hold.lock().unwrap_or_else(|e| e.into_inner()).take(),
                            ),
                            fingerprint: ls.owner_fp.map(hex::encode),
                            profile: super::nvhttp::owner_profile(state),
                            access: super::nvhttp::owner_access(state, ls.owner_fp),
                            owner_ip: ls.peer_ip,
                            av_ping: state.av_ping_payload(),
                            pads: SessionKind::of_game(ls.gamepad),
                            on_game_exit: {
                                let st = state.clone();
                                Arc::new(move || {
                                    st.quit_session("game exited");
                                })
                            },
                        },
                    );
                }
                Some(_) => tracing::info!("RTSP PLAY — stream already running"),
                None => tracing::warn!("RTSP PLAY — no negotiated config (ANNOUNCE missing)"),
            }
            // Audio is independent (Opus UDP 48000). The client decides whether
            // its Opus payload is AES-CBC sealed.
            if !state.audio_streaming.swap(true, Ordering::SeqCst) {
                tracing::info!("RTSP PLAY — starting audio stream");
                let params = audio::AudioParams {
                    host_audio: ls.host_audio,
                    ..*state.audio_params.lock().unwrap_or_else(|e| e.into_inner())
                };
                audio::start(
                    state.audio_streaming.clone(),
                    params.encrypt.then_some(ls.gcm_key),
                    ls.rikeyid,
                    params,
                    state.audio_cap.clone(),
                    on_lost,
                    // Same owner-IP bind as video: only the launching peer's pings count.
                    ls.peer_ip,
                    // Same ping payload: first datagram from that address is this client.
                    state.av_ping_payload(),
                    joined.map(|(_, display)| display.audio_sink),
                    &state.media,
                );
            }
            response(&req.cseq, &[("Session", "DEADBEEFCAFE;timeout = 90")], None)
        }
        "TEARDOWN" => {
            // Gate TEARDOWN: an unpaired peer must not stop a paired client's media.
            if authorized_launch(state, peer).is_none() {
                tracing::warn!(
                    ?peer,
                    "RTSP TEARDOWN — refused: not the paired `/launch` owner"
                );
                return response_status("401 Unauthorized", &req.cseq, &[], None);
            }
            state.streaming.store(false, Ordering::SeqCst);
            state.audio_streaming.store(false, Ordering::SeqCst);
            response(&req.cseq, &[], None)
        }
        other => {
            tracing::warn!(method = other, "RTSP unsupported method");
            response_status("501 Not Implemented", &req.cseq, &[], None)
        }
    }
}

/// moonlight-common-c `LI_FF_PEN_TOUCH_EVENTS`. Set: clients send native
/// `SS_PEN`/`SS_TOUCH` instead of synthesizing mouse input.
const SS_FF_PEN_TOUCH_EVENTS: u32 = 0x01;

/// moonlight-common-c `LI_FF_CONTROLLER_TOUCH_EVENTS`. Set: clients send what a finger does on
/// a controller's own touchpad, instead of moving the pointer with it, and the motion the host
/// asks for.
const SS_FF_CONTROLLER_TOUCH_EVENTS: u32 = 0x02;

/// Moonlight V+'s mic port (Foundation Sunshine's base + 12). V+ ends the session unless
/// `SETUP streamid=mic` answers 200, but a mic that goes nowhere only warns. Nothing listens.
const MIC_PORT: u16 = 48001;

/// Per-shard AES-128-GCM video (`Limelight-internal.h`).
const SS_ENC_VIDEO: u32 = 0x02;

/// AES-128-CBC audio payloads; RTP headers stay clear.
const SS_ENC_AUDIO: u32 = 0x04;

/// Legacy `x-nv-general.featureFlags` audio-encryption bit. moonlight-common-c sets it
/// exactly when it will decrypt audio, whatever the host offered.
const NVFF_AUDIO_ENCRYPTION: u32 = 0x20;

/// Direction byte in the GCM nonce: `[10..12]` = `b"CC"` client→host, `b"HC"`
/// host→client. Legacy nonce is just the sender's `seq`, so host and client
/// share one (key, nonce) space and collide when counters cross — the AES-GCM
/// catastrophic failure. Also lets the client seal RTSP; [`read_sealed_message`].
const SS_ENC_CONTROL_V2: u32 = 0x01;

/// Stream-encryption offer from `PUNKTFUNK_GAMESTREAM_ENCRYPT`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EncOffer {
    /// `0` — advertise nothing. Escape hatch for a client that mis-negotiates.
    Off,
    /// Default. Advertise control, video, and audio encryption as supported.
    Supported,
    /// `video` — video encryption only; control stays on the legacy nonce.
    /// `Off` would drop video encryption too.
    VideoOnly,
    /// `require` — also list offered bits as REQUESTED. Test lever: a LAN
    /// client may decline under `Supported`. Not a shipping mode.
    Required,
}

/// Encryption offer from the `gamestream_encrypt` setting. Default is [`EncOffer::Supported`].
/// `0` is plaintext; `video` offers only video; `require` requests every offered plane.
fn gs_encryption_offer() -> EncOffer {
    static ON: std::sync::OnceLock<EncOffer> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        match pf_host_config::knob("PUNKTFUNK_GAMESTREAM_ENCRYPT")
            .as_deref()
            .map(str::trim)
        {
            Some("0") | Some("off") | Some("false") | Some("no") => EncOffer::Off,
            Some("video") | Some("video-only") => EncOffer::VideoOnly,
            Some("require") | Some("required") => EncOffer::Required,
            // Unset, `1`, `supported`, or unknown: default.
            _ => EncOffer::Supported,
        }
    })
}

/// `(encryptionSupported, encryptionRequested)` for an offer. Pure so tests
/// need not touch the process env.
fn enc_flags(offer: EncOffer) -> (u32, u32) {
    // REQUESTED is non-zero only for `require`: requiring encryption refuses
    // every client that cannot do it.
    match offer {
        EncOffer::Off => (0, 0),
        EncOffer::VideoOnly => (SS_ENC_VIDEO, 0),
        EncOffer::Supported => (SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO, 0),
        EncOffer::Required => (
            SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO,
            SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO,
        ),
    }
}

/// MSB of `typeAndLength`, set on every sealed RTSP message. Plaintext opens
/// with an ASCII method (first byte < 0x80), so the framings are
/// self-distinguishing: the client picks per connection, we answer in kind.
/// No `corever` threshold (the wire reference names that field, not its value).
const ENCRYPTED_MESSAGE_TYPE_BIT: u32 = 0x8000_0000;

/// `encrypted_rtsp_header_t`: `u32 typeAndLength | u32 sequenceNumber | u8 tag[16]`,
/// big-endian, then `length` bytes of ciphertext.
const ENC_RTSP_HEADER: usize = 24;

/// Host→client RTSP sequence. Process-global and monotonic, never reset.
/// One message per TCP connection: a per-connection counter would restart
/// at 0 for each of a session's seven messages and reuse (key, nonce).
static RTSP_HOST_SEQ: AtomicU32 = AtomicU32::new(0);

/// 12-byte GCM nonce (NIST SP800-38D 8.2.1): `sequenceNumber` BE in `[0..4]`,
/// `[10]` direction (`b'C'` client, `b'H'` host), `[11]` channel `b'R'`.
/// The direction byte keeps each side's counter in its own nonce space.
fn rtsp_nonce(seq: u32, direction: u8) -> [u8; 12] {
    let mut iv = [0u8; 12];
    iv[0..4].copy_from_slice(&seq.to_be_bytes());
    iv[10] = direction;
    iv[11] = b'R';
    iv
}

/// One sealed frame. Pure and direction-parameterised so tests can build
/// the client side of the wire too.
fn seal_frame(key: &[u8; 16], seq: u32, direction: u8, pt: &[u8]) -> Vec<u8> {
    let ct_tag = super::control_wire::gcm_seal(key, &rtsp_nonce(seq, direction), pt, &[]);
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let mut wire = Vec::with_capacity(ENC_RTSP_HEADER + ct.len());
    wire.extend_from_slice(&(ENCRYPTED_MESSAGE_TYPE_BIT | ct.len() as u32).to_be_bytes());
    wire.extend_from_slice(&seq.to_be_bytes());
    wire.extend_from_slice(tag);
    wire.extend_from_slice(ct);
    wire
}

fn seal_response(key: &[u8; 16], pt: &[u8]) -> Vec<u8> {
    seal_frame(key, RTSP_HOST_SEQ.fetch_add(1, Ordering::Relaxed), b'H', pt)
}

/// Open one complete sealed frame and parse the RTSP inside. Split from
/// [`read_sealed_message`] so the wire half is testable without a socket.
/// `frame` must be exactly the header plus its declared payload.
fn open_sealed_frame(key: &[u8; 16], frame: &[u8]) -> Result<Request> {
    anyhow::ensure!(
        frame.len() >= ENC_RTSP_HEADER,
        "sealed RTSP frame too short"
    );
    let seq = u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]);
    // Wire order is tag-first; `aes-gcm` wants `ciphertext || tag`.
    let mut ct_tag = frame[ENC_RTSP_HEADER..].to_vec();
    ct_tag.extend_from_slice(&frame[8..ENC_RTSP_HEADER]);
    let pt = super::control_wire::gcm_open(key, &rtsp_nonce(seq, b'C'), &ct_tag, &[])
        .context("sealed RTSP message did not authenticate")?;
    // Ordinary RTSP inside. Frame length already bounds it; do not trust
    // Content-Length the way the plaintext path does.
    let Some(end) = find_subslice(&pt, b"\r\n\r\n") else {
        anyhow::bail!("sealed RTSP message has no header terminator");
    };
    if end > MAX_RTSP_HEADER {
        anyhow::bail!("RTSP headers exceed limit");
    }
    let head = std::str::from_utf8(&pt[..end]).context("RTSP header utf8")?;
    let body = String::from_utf8_lossy(&pt[end + 4..]).into_owned();
    Ok(parse_request(head, body))
}

/// Read until `buf` holds at least `want` bytes. `Ok(false)`: peer closed first.
fn fill_at_least(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    want: usize,
    deadline: Instant,
) -> Result<bool> {
    while buf.len() < want {
        if Instant::now() >= deadline {
            anyhow::bail!("RTSP request deadline exceeded");
        }
        let mut tmp = [0u8; 8192];
        let n = stream.read(&mut tmp).context("RTSP read")?;
        if n == 0 {
            return Ok(false);
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > MAX_RTSP_MSG {
            anyhow::bail!("RTSP message exceeds limit");
        }
    }
    Ok(true)
}

/// One sealed RTSP message. Wire order is `tag || ciphertext`; `aes-gcm`
/// wants `ciphertext || tag`.
fn read_sealed_message(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    deadline: Instant,
    key: &[u8; 16],
) -> Result<Option<Request>> {
    if !fill_at_least(stream, buf, ENC_RTSP_HEADER, deadline)? {
        return Ok(None);
    }
    let type_and_length = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let len = (type_and_length & !ENCRYPTED_MESSAGE_TYPE_BIT) as usize;
    // Attacker-controlled length, unauthenticated. Bound it before reading;
    // `fill_at_least` also caps, but refusing here skips the read.
    if len > MAX_RTSP_MSG {
        anyhow::bail!("sealed RTSP payload of {len} bytes exceeds limit");
    }
    if !fill_at_least(stream, buf, ENC_RTSP_HEADER + len, deadline)? {
        anyhow::bail!("sealed RTSP message truncated");
    }
    let req = open_sealed_frame(key, &buf[..ENC_RTSP_HEADER + len])?;
    buf.drain(..ENC_RTSP_HEADER + len);
    Ok(Some(req))
}

/// Whether some pad of `session` can take a touch or motion on this host. No client has declared
/// a pad yet: a kind this host can't build is logged once one does, not here.
fn takes_controller_touch(session: SessionKind) -> bool {
    use tracing::dispatcher::{with_default, Dispatch};
    with_default(&Dispatch::none(), || {
        session.takes_touch_or_motion(|kind| resolve_pad_kind(kind, steam_forced()))
    })
}

/// Whether the session's encoder can answer a loss with an anchor in some codec of `codecs`, by
/// `anchors`. The client names its codec only in the ANNOUNCE, and one line speaks for them all.
/// In a codec the encoder can't anchor, each lost range still gets its keyframe.
fn anchors_a_loss(codecs: u32, anchors: impl Fn(Codec) -> bool) -> bool {
    [
        (super::SCM_H264, Codec::H264),
        (super::SCM_HEVC, Codec::H265),
        (super::SCM_AV1_MAIN8, Codec::Av1),
    ]
    .into_iter()
    .any(|(bit, codec)| codecs & bit != 0 && anchors(codec))
}

/// DESCRIBE SDP: the touch the host takes, the HEVC/AV1 lines `codecs` (`ServerCodecModeSupport`)
/// backs, surround configs, the encryption offer, and with `anchors` the reference invalidation
/// one. moonlight-common-c picks HEVC or AV1 from those two lines alone. Shipping modes advertise
/// encryption as SUPPORTED, never REQUESTED.
fn describe_sdp(codecs: u32, controller_touch: bool, anchors: bool) -> String {
    // Advertise controller touch and pen/touch only where the host can inject them, so Moonlight
    // keeps client-side mouse emulation elsewhere. gamescope gets the pen as touch (`GsPointer`).
    // `PUNKTFUNK_PEN=0` is the kill-switch inside `pen_supported`.
    let mut feature_flags = 0;
    if controller_touch {
        feature_flags |= SS_FF_CONTROLLER_TOUCH_EVENTS;
    }
    if crate::inject::pen_supported() {
        feature_flags |= SS_FF_PEN_TOUCH_EVENTS;
    }
    let (supported, requested) = enc_flags(gs_encryption_offer());
    let mut lines: Vec<String> = vec![
        format!("a=x-ss-general.featureFlags:{feature_flags}"),
        format!("a=x-ss-general.encryptionSupported:{supported}"),
        format!("a=x-ss-general.encryptionRequested:{requested}"),
    ];
    // moonlight-common-c looks for the name and never reads the value, so no offer is no line. A
    // client whose decoder takes it reports a lost range (0x0301) in place of its IDR request.
    if anchors {
        lines.push("a=x-nv-video[0].refPicInvalidation:1".into());
    }
    if codecs & super::SCM_HEVC != 0 {
        lines.push("sprop-parameter-sets=AAAAAU".into());
    }
    if codecs & super::SCM_AV1_MAIN8 != 0 {
        lines.push("a=rtpmap:98 AV1/90000".into());
    }
    // Capability marker only; no RTP payload type 99 is ever sent.
    if codecs & super::SCM_PYROWAVE != 0 {
        lines.push("a=rtpmap:99 PYROWAVE/90000".into());
        lines.push(format!(
            "a=x-ss-pyrowave.bitstream:{}",
            super::PYROWAVE_BITSTREAM_ID
        ));
    }
    // Client takes the first `surround-params=<channelCount>` as normal and
    // a second as HQ, so normal must precede HQ. Stereo lines are Sunshine
    // parity; 2-channel clients hardcode 21101. See `audio::surround_params`.
    for (layout, hq) in [
        (&audio::LAYOUT_STEREO, false),
        (&audio::LAYOUT_STEREO, true),
        (&audio::LAYOUT_51, false),
        (&audio::LAYOUT_51_HQ, true),
        (&audio::LAYOUT_71, false),
        (&audio::LAYOUT_71_HQ, true),
    ] {
        lines.push(format!(
            "a=fmtp:97 surround-params={}",
            audio::surround_params(layout, hq)
        ));
    }
    lines.push(String::new());
    lines.join("\r\n")
}

/// ANNOUNCE keys → [`StreamConfig`], carrying the encode resolution its HDR verdict read.
/// `app` is the `/launch` entry and `device` the certificate that launched it: the route, the game
/// and the device's screen decide HDR; the device's cap and the game decide the mode. Resolution
/// and packetSize are required.
fn stream_config(
    map: &HashMap<String, String>,
    app: Option<&super::apps::AppEntry>,
    device: Option<[u8; 32]>,
) -> Option<StreamConfig> {
    let parse_u = |k: &str| map.get(k).and_then(|s| s.trim().parse::<u32>().ok());
    let width = parse_u("x-nv-video[0].clientViewportWd")?;
    let height = parse_u("x-nv-video[0].clientViewportHt")?;
    // packetSize is pre-auth. It sets per-shard payload (`packet_size - 16`):
    // tiny underflows/div-by-zeros the video thread; huge amplifies allocation.
    // Real Moonlight uses ~1024.
    const PACKET_SIZE_MIN: usize = 64;
    const PACKET_SIZE_MAX: usize = 2048;
    let packet_size = parse_u("x-nv-video[0].packetSize")? as usize;
    if !(PACKET_SIZE_MIN..=PACKET_SIZE_MAX).contains(&packet_size) {
        tracing::warn!(
            packet_size,
            "RTSP ANNOUNCE: out-of-range packetSize — rejecting"
        );
        return None;
    }
    let fps = parse_u("x-nv-video[0].maxFPS")
        .filter(|&f| f > 0)
        .unwrap_or(60);
    // The device's cap, as `/launch` applied it: the picture is smaller than the client's own
    // size, which no reply can tell it, so the client scales it.
    let fp = crate::vdisplay::policy::fp_hex(device);
    let (width, height, fps) =
        crate::vdisplay::policy::prefs().cap_mode(fp.as_deref(), (width, height, fps));
    // Moonlight floors legacy `x-nv-vqos[0].bw.*` at 100 Mbps (old GFE) and
    // puts the real bitrate in `x-ml-video.configuredBitrateKbps`. Prefer
    // that; fall back to legacy, then 20 Mbps; clamp — ANNOUNCE is pre-auth.
    const MAX_BITRATE_KBPS: u32 = 1_000_000; // 1 Gbps; Moonlight's slider tops at 500
    let bitrate_kbps = parse_u("x-ml-video.configuredBitrateKbps")
        .filter(|&b| b > 0)
        .or_else(|| parse_u("x-nv-vqos[0].bw.maximumBitrateKbps").filter(|&b| b > 0))
        .unwrap_or(20_000)
        .min(MAX_BITRATE_KBPS);
    // moonlight-common-c SdpGenerator.c: 0=H264, 1=HEVC, 2=AV1; 3=PyroWave (Moonlight forks).
    let codec = match map.get("x-nv-vqos[0].bitStreamFormat").map(|s| s.trim()) {
        Some("1") => Codec::H265,
        Some("2") => Codec::Av1,
        Some("3") => Codec::PyroWave,
        _ => Codec::H264,
    };
    // Stock Moonlight cannot decode 4:4:4; only PyroWave clients ask for it here. The stream
    // keeps the ask and leaves `colour.chroma` unread: on a host that offers PyroWave neither HDR
    // nor depth closes 4:4:4, so `pyrowave_refusal` turned away every ask that answer would.
    let chroma =
        if codec == Codec::PyroWave && parse_u("x-ss-video[0].chromaSamplingType") == Some(1) {
            crate::encode::ChromaFormat::Yuv444
        } else {
            crate::encode::ChromaFormat::Yuv420
        };
    // Moonlight sets `dynamicRangeMode != 0` when it saw Main10 and the user enabled HDR.
    let hdr_requested = parse_u("x-nv-video[0].dynamicRangeMode").unwrap_or(0) != 0;
    let encoder = super::encoder_for(fp.as_deref());
    let overrides = crate::library::Overrides::load(&crate::library::View::here());
    let game_hdr_off = app.is_some_and(|a| a.hdr_off(&overrides));
    // The game's lines and rate under the device's cap, as `/launch` applied them.
    let capped = (width, height, fps);
    let (width, height, fps) = app.map_or(capped, |a| {
        a.game_mode(&overrides, capped, codec.max_dimension())
    });
    let facts = crate::session_plan::ColourFacts {
        asks_444: chroma.is_444(),
        size: Some((width, height)),
        ..super::colour_facts(hdr_requested, game_hdr_off)
    };
    let colour = crate::session_plan::colour(
        &facts,
        || {
            super::colour_source(
                app.and_then(|a| a.compositor),
                app.and_then(super::apps::AppEntry::launch_kind),
                super::mirrored_by(device),
            )
        },
        Some(codec),
        &encoder,
    );
    match colour.no_hdr {
        None => {}
        Some(NoHdr::Launch) => tracing::warn!(
            game_hdr_off,
            sdr_bit_depth = colour.sdr_bit_depth,
            "client requested HDR (dynamicRangeMode != 0) but this launch can't be HDR — \
             streaming SDR"
        ),
        Some(NoHdr::Codec) => tracing::warn!(
            ?codec,
            "client requested HDR but this host cannot encode 10-bit with the codec it \
             negotiated — streaming 8-bit SDR (pick the other codec client-side for HDR)"
        ),
        Some(NoHdr::Monitor) => tracing::warn!(
            "client requested HDR but no monitor is in BT.2100 (HDR) colour mode — enable HDR in \
             GNOME Settings → Displays (GNOME 50+) to stream it; streaming 8-bit SDR"
        ),
        Some(NoHdr::MonitorLatched) => tracing::warn!(
            hdr_source = %"PortalMonitor",
            "client requested HDR and the host is HDR-capable, but an earlier HDR capture \
             negotiation on this source failed — streaming 8-bit SDR (the portal retries after a \
             host restart, gamescope once its failed display is torn down)"
        ),
    }
    let hdr = colour.hdr;
    // `encoderCscMode = (colorspace << 1) | fullRange` (0=Rec601, 1=Rec709, 2=Rec2020). The
    // range is the client's, SDR and HDR alike; an absent mode asks full. The colour space is
    // HDR's: SDR is Rec709 and HDR10 BT.2020 PQ, and the VUI says which.
    let csc = parse_u("x-nv-video[0].encoderCscMode");
    let studio = csc.is_some_and(|c| c & 1 == 0);
    let studio_asked = crate::session_plan::StudioAsk {
        sdr: studio,
        hdr: studio,
    };
    match csc {
        Some(c) if !hdr && c >> 1 != 1 => tracing::warn!(
            csc = c,
            studio,
            "GameStream client asked for an SDR colour space other than Rec709 — encoding Rec709, \
             which the VUI states"
        ),
        _ => tracing::debug!(?csc, studio, "GameStream client colour request"),
    }
    // Client parity floor (small frames); clamp to a sane max.
    let min_fec = parse_u("x-nv-vqos[0].fec.minRequiredFecPackets")
        .unwrap_or(2)
        .min(16) as u8;
    // Slice count: 1 for hardware decoders, 4 for software. Encoded as asked —
    // multi-slice AUs wedge TV SoCs that asked for 1.
    // Absent or out of range (pre-auth) → 1.
    let slices = parse_u("x-nv-video[0].videoEncoderSlicesPerFrame")
        .filter(|n| (1..=32).contains(n))
        .unwrap_or(1);
    // Moonlight sends 1 for a decoder that cannot invalidate references, else 0: the host's pick.
    let single_reference = parse_u("x-nv-video[0].maxNumReferenceFrames") == Some(1);
    // Client echo of DESCRIBE's offer. Mask by what we advertised; a client
    // cannot enable a mode the host never offered.
    let (offered, _) = enc_flags(gs_encryption_offer());
    let enabled = parse_u("x-ss-general.encryptionEnabled").unwrap_or(0) & offered;
    let encrypt_video = enabled & SS_ENC_VIDEO != 0;
    if encrypt_video {
        tracing::info!("RTSP ANNOUNCE: client enabled SS_ENC_VIDEO — sealing every video shard");
    }
    // Control bit is not stored: ENet detects V2 from the first authenticating
    // nonce, RTSP from the leading MSB.
    if enabled & SS_ENC_CONTROL_V2 != 0 {
        tracing::info!(
            "RTSP ANNOUNCE: client enabled SS_ENC_CONTROL_V2 — control nonces are per-direction"
        );
    } else {
        tracing::warn!(
            "RTSP ANNOUNCE: client did not enable SS_ENC_CONTROL_V2 — its control nonces share one \
             space with the host's, so an on-path attacker could recover input"
        );
    }
    Some(StreamConfig {
        width,
        height,
        fps,
        packet_size,
        bitrate_kbps,
        codec,
        chroma,
        min_fec,
        hdr,
        sdr_bit_depth: colour.sdr_bit_depth,
        kept_hdr: None,
        slices,
        single_reference,
        encrypt_video,
        studio_asked,
        encoder,
        mirrored: false,
        joined: None,
    })
}

/// A launch that joined a native session streams at the range and depth of the `owner`'s
/// display, not its app's. `false` = the owner's stream is HDR and this client asked for no HDR
/// or negotiated a codec without 10 bits.
fn follow_joined_colour(
    cfg: &mut StreamConfig,
    map: &HashMap<String, String>,
    owner: Option<&crate::vdisplay::admission::LiveDisplay>,
) -> bool {
    let Some(display) = owner else {
        return true;
    };
    let owner = display.stream_hdr();
    let asked = map
        .get("x-nv-video[0].dynamicRangeMode")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .is_some_and(|m| m != 0);
    let can = owner && asked && cfg.encoder.can_encode_10bit(cfg.codec);
    match crate::vdisplay::admission::joined_hdr(owner, can) {
        Some(hdr) => {
            cfg.hdr = hdr;
            cfg.sdr_bit_depth = super::joined_sdr_depth(asked, display, cfg.codec, &cfg.encoder);
            true
        }
        None => false,
    }
}

/// [`crate::session_launch::kept_range`] for the display PLAY opens for `app`, which `device`
/// starts on it. `None` where the stream shows a monitor of `device`'s choice.
#[cfg(target_os = "linux")]
pub(super) fn kept_range(
    cfg: &StreamConfig,
    app: Option<&super::apps::AppEntry>,
    device: Option<[u8; 32]>,
) -> Option<bool> {
    let shown = crate::vdisplay::resolve_screen(device, None).target;
    if pf_host_config::config().video_source.as_deref() != Some("virtual")
        || crate::vdisplay::mirrors(&shown)
    {
        return None;
    }
    let (compositor, route) = super::launch_route(
        app.and_then(|a| a.compositor),
        app.and_then(super::apps::AppEntry::launch_kind),
    )?;
    let mode = punktfunk_core::Mode {
        width: cfg.width,
        height: cfg.height,
        refresh_hz: cfg.fps,
        refresh_mhz: 0,
    };
    crate::session_launch::kept_range(
        compositor,
        route.as_ref(),
        None,
        mode,
        device.map(hex::encode).as_deref(),
        || stream::resolve_gs_app(app),
    )
}

/// A stream back on a kept display a game runs on takes the display as it is lit: SDR off one
/// lit in SDR, whatever the client asked.
#[cfg(target_os = "linux")]
fn follow_kept_range(cfg: &mut StreamConfig, kept: Option<bool>) {
    if cfg.hdr && kept == Some(false) {
        tracing::info!(
            "client requested HDR but a game runs on the kept display, which is lit in SDR — \
             streaming SDR until it closes"
        );
        cfg.hdr = false;
    }
    cfg.kept_hdr = kept;
}

/// Why a PyroWave ANNOUNCE (`bitStreamFormat=3`) cannot be served, or `None`. The driver
/// emits record-framed AUs only, so a client must parse record framing; length-prefixed
/// clients and the retired compression/Hybrid transports are refused. The client's decoder
/// is fixed at the chroma it asked for, so a 4:4:4 ask the host cannot serve is refused too:
/// 4:2:0 in its place would decode nothing.
fn pyrowave_refusal(map: &HashMap<String, String>, host_codecs: u32) -> Option<&'static str> {
    if map.get("x-nv-vqos[0].bitStreamFormat").map(|s| s.trim()) != Some("3") {
        return None;
    }
    let parse_u = |k: &str| map.get(k).and_then(|s| s.trim().parse::<u32>().ok());
    if host_codecs & super::SCM_PYROWAVE == 0 {
        return Some("this host does not encode PyroWave");
    }
    let record_framing = map.contains_key("x-ss-video[0].pyrowaveAdaptiveFec")
        || parse_u("x-ss-video[0].pyrowaveFeatures").unwrap_or(0) & 0x1 != 0;
    if !record_framing {
        return Some("client does not parse PyroWave record framing");
    }
    if parse_u("x-ss-video[0].pyrowaveCompression").unwrap_or(0) != 0
        || parse_u("x-ss-video[0].pyrowaveHybrid").unwrap_or(0) != 0
    {
        return Some("PyroWave compression/Hybrid transports are not supported");
    }
    if parse_u("x-ss-video[0].chromaSamplingType") == Some(1) {
        let width = parse_u("x-nv-video[0].clientViewportWd").unwrap_or(0);
        let height = parse_u("x-nv-video[0].clientViewportHt").unwrap_or(0);
        // The advert's bit is the colour rule's answer for this host, before a size is named.
        let no_444 = if host_codecs & super::SCM_PYROWAVE_444 == 0 {
            Some(No444::Host)
        } else {
            super::pyrowave_444(Some((width, height)), &crate::encode::resolve()).no_444
        };
        return no_444.map(|gate| match gate {
            No444::Host => "4:4:4 is off on this host",
            No444::Size => "this mode is too large for PyroWave 4:4:4",
            No444::Codec | No444::MacSdr10 | No444::Ingest | No444::Gpu => {
                "this host does not encode PyroWave 4:4:4"
            }
        });
    }
    None
}

/// ANNOUNCE → [`audio::AudioParams`]. moonlight-common-c `SdpGenerator.c`:
/// `numChannels`/`channelMask` and `packetDuration` always; `AudioQuality`
/// is 1 only when the client saw our second surround-params line. Unknown
/// channel counts fall back to stereo. Audio is sealed whenever the client set
/// [`NVFF_AUDIO_ENCRYPTION`], since plaintext under it is silence;
/// `SS_ENC_AUDIO` counts only if we offered it.
fn audio_params(map: &HashMap<String, String>, offer: EncOffer) -> audio::AudioParams {
    let parse_u = |k: &str| map.get(k).and_then(|s| s.trim().parse::<u32>().ok());
    let requested = parse_u("x-nv-audio.surround.numChannels").unwrap_or(2);
    let channels = match requested {
        2 | 6 | 8 | 12 => requested as u8,
        other => {
            tracing::warn!(channels = other, "unsupported channel count — using stereo");
            2
        }
    };
    let high_quality = parse_u("x-nv-audio.surround.AudioQuality") == Some(1);
    // Moonlight sends 5 ms or 10 ms. Snap, don't clamp: 7 ms is not a legal
    // Opus frame size and would fail every encode.
    let packet_duration_ms = match parse_u("x-nv-aqos.packetDuration") {
        Some(d) if d >= 10 => 10,
        _ => 5,
    };
    let (offered, _) = enc_flags(offer);
    let ss_enabled = parse_u("x-ss-general.encryptionEnabled").unwrap_or(0);
    let legacy_enabled = parse_u("x-nv-general.featureFlags").unwrap_or(0);
    let encrypt =
        legacy_enabled & NVFF_AUDIO_ENCRYPTION != 0 || offered & ss_enabled & SS_ENC_AUDIO != 0;
    audio::AudioParams {
        channels,
        high_quality,
        packet_duration_ms,
        encrypt,
        // `/launch` carries it; PLAY fills it in.
        host_audio: false,
        pcm: audio_passthrough(map) == Ok(true),
    }
}

fn response(cseq: &str, headers: &[(&str, &str)], body: Option<&str>) -> String {
    response_status("200 OK", cseq, headers, body)
}

fn response_status(
    status: &str,
    cseq: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> String {
    let body = body.unwrap_or("");
    let mut out = format!("RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n");
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    out.push_str(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamestream::rtsp_wire::header_value;

    /// [`super::stream_config`] for a device this host knows nothing of.
    fn stream_config(
        map: &HashMap<String, String>,
        app: Option<&super::super::apps::AppEntry>,
    ) -> Option<StreamConfig> {
        super::stream_config(map, app, None)
    }

    fn announce(extra: &[(&str, &str)]) -> HashMap<String, String> {
        let mut body = String::from(
            "v=0\r\n\
             a=x-nv-video[0].clientViewportWd:1920\r\n\
             a=x-nv-video[0].clientViewportHt:1080\r\n\
             a=x-nv-video[0].packetSize:1392\r\n\
             a=x-nv-video[0].maxFPS:120\r\n\
             a=x-nv-vqos[0].bw.maximumBitrateKbps:40000\r\n",
        );
        for (k, v) in extra {
            body.push_str(&format!("a={k}:{v}\r\n"));
        }
        parse_announce(&body)
    }

    /// A Moonlight session plays as the box's owner, so every event PLAY raises names the
    /// owner's profile.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_moonlight_session_names_the_owners_profile() {
        const TEST: &str = "a_moonlight_session_names_the_owners_profile";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let st = crate::gamestream::test_state();
        let path = pf_paths::config_dir().join("profiles.json");
        let profiles = crate::profiles::Profiles::load_with(Some(path), None);
        profiles.ensure_owner("box").unwrap();
        let owner = profiles.owner_id();
        assert!(owner.is_some());
        assert!(st.profiles.set(Arc::new(profiles)).is_ok());
        *st.launch.lock().unwrap() = Some(LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: Some([0x5e; 32]),
            gamepad: Default::default(),
        });
        *st.stream.lock().unwrap() = stream_config(&announce(&[]), None);
        // Already running, so PLAY opens no sound.
        st.audio_streaming.store(true, Ordering::SeqCst);
        let play = Request {
            method: "PLAY".into(),
            uri: "/".into(),
            cseq: "7".into(),
            head: String::new(),
            body: String::new(),
        };
        assert!(handle_request(&play, &st, None).starts_with("RTSP/1.0 200"));

        const RAISED: [&str; 3] = ["stream.started", "client.connected", "session.started"];
        let deadline = Instant::now() + Duration::from_secs(10);
        let named = loop {
            let raised = crate::events::bus().subscribe(0).catch_up;
            let named: Vec<_> = (raised.iter().map(|e| &e.kind))
                .filter(|kind| RAISED.contains(&kind.name()))
                .map(|kind| (kind.name(), kind.profile().map(|p| p.id.clone())))
                .collect();
            if named.len() == RAISED.len() || Instant::now() > deadline {
                break named;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        st.streaming.store(false, Ordering::SeqCst);
        assert_eq!(named, RAISED.map(|event| (event, owner.clone())));
    }

    /// Unauthenticated listener: a request that never finishes must not pin a
    /// slot. An already-passed deadline stands in for a dribbling peer.
    #[test]
    fn read_message_gives_up_at_the_request_deadline() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let client = TcpStream::connect(addr).expect("connect"); // open, sends nothing
        let (mut server, _) = listener.accept().expect("accept");
        let mut buf: Vec<u8> = Vec::new();
        // `Request` isn't `Debug`, so match rather than `expect_err`.
        let err = match read_message(&mut server, &mut buf, Instant::now()) {
            Err(e) => e,
            Ok(_) => panic!("an elapsed deadline must end the request"),
        };
        assert!(
            format!("{err:#}").contains("deadline"),
            "unexpected error: {err:#}"
        );
        drop(client);
    }

    #[test]
    fn announce_codec_selection() {
        for (fmt, codec) in [
            (Some("0"), Codec::H264),
            (Some("1"), Codec::H265),
            (Some("2"), Codec::Av1),
            (Some("3"), Codec::PyroWave),
            (None, Codec::H264),
        ] {
            let map = match fmt {
                Some(f) => announce(&[("x-nv-vqos[0].bitStreamFormat", f)]),
                None => announce(&[]),
            };
            let cfg = stream_config(&map, None).expect("required keys present");
            assert_eq!(cfg.codec, codec, "bitStreamFormat {fmt:?}");
            assert_eq!((cfg.width, cfg.height, cfg.fps), (1920, 1080, 120));
            assert_eq!(cfg.bitrate_kbps, 40_000);
        }
    }

    /// 4:4:4 only for PyroWave; stock Moonlight HEVC stays 4:2:0 whatever it sends.
    #[test]
    fn announce_pyrowave_chroma() {
        use crate::encode::ChromaFormat;
        let pw444 = announce(&[
            ("x-nv-vqos[0].bitStreamFormat", "3"),
            ("x-ss-video[0].chromaSamplingType", "1"),
        ]);
        assert_eq!(
            stream_config(&pw444, None).unwrap().chroma,
            ChromaFormat::Yuv444
        );
        let pw420 = announce(&[("x-nv-vqos[0].bitStreamFormat", "3")]);
        assert_eq!(
            stream_config(&pw420, None).unwrap().chroma,
            ChromaFormat::Yuv420
        );
        let hevc444 = announce(&[
            ("x-nv-vqos[0].bitStreamFormat", "1"),
            ("x-ss-video[0].chromaSamplingType", "1"),
        ]);
        assert_eq!(
            stream_config(&hevc444, None).unwrap().chroma,
            ChromaFormat::Yuv420
        );
    }

    #[test]
    fn announce_pyrowave_refusals() {
        use super::super::{SCM_H264, SCM_PYROWAVE, SCM_PYROWAVE_444};
        let host = SCM_H264 | SCM_PYROWAVE;
        let record = announce(&[
            ("x-nv-vqos[0].bitStreamFormat", "3"),
            ("x-ss-video[0].pyrowaveFeatures", "1"),
        ]);
        assert_eq!(pyrowave_refusal(&record, host), None);
        let adaptive_fec = announce(&[
            ("x-nv-vqos[0].bitStreamFormat", "3"),
            ("x-ss-video[0].pyrowaveAdaptiveFec", "0"),
        ]);
        assert_eq!(pyrowave_refusal(&adaptive_fec, host), None);
        assert!(
            pyrowave_refusal(&record, SCM_H264).is_some(),
            "host without PyroWave"
        );
        let length_prefixed = announce(&[("x-nv-vqos[0].bitStreamFormat", "3")]);
        assert!(pyrowave_refusal(&length_prefixed, host).is_some());
        let compressed = announce(&[
            ("x-nv-vqos[0].bitStreamFormat", "3"),
            ("x-ss-video[0].pyrowaveFeatures", "1"),
            ("x-ss-video[0].pyrowaveCompression", "1"),
        ]);
        assert!(pyrowave_refusal(&compressed, host).is_some());
        let hevc = announce(&[("x-nv-vqos[0].bitStreamFormat", "1")]);
        assert_eq!(pyrowave_refusal(&hevc, SCM_H264), None);

        let ask_444 = |w: &str, h: &str| {
            announce(&[
                ("x-nv-vqos[0].bitStreamFormat", "3"),
                ("x-ss-video[0].pyrowaveFeatures", "1"),
                ("x-ss-video[0].chromaSamplingType", "1"),
                ("x-nv-video[0].clientViewportWd", w),
                ("x-nv-video[0].clientViewportHt", h),
            ])
        };
        let host_444 = host | SCM_PYROWAVE_444;
        assert!(
            pyrowave_refusal(&ask_444("1920", "1080"), host).is_some(),
            "4:4:4 policy off"
        );
        assert!(
            pyrowave_refusal(&ask_444("7680", "4320"), host_444).is_some(),
            "8K 4:4:4 overflows the rate controller's block index"
        );
        // A build without the PyroWave encoder fits no mode.
        assert_eq!(
            pyrowave_refusal(&ask_444("1920", "1080"), host_444).is_none(),
            crate::encode::pyrowave_mode_fits_rdo(1920, 1080, true)
        );
    }

    /// `configuredBitrateKbps` wins over the legacy max (Moonlight floors that
    /// at 100 Mbps for old GFE).
    #[test]
    fn announce_prefers_configured_bitrate() {
        let map = announce(&[
            ("x-nv-vqos[0].bw.maximumBitrateKbps", "100000"),
            ("x-ml-video.configuredBitrateKbps", "500000"),
        ]);
        assert_eq!(stream_config(&map, None).unwrap().bitrate_kbps, 500_000);
        assert_eq!(
            stream_config(&announce(&[]), None).unwrap().bitrate_kbps,
            40_000
        );
        // Zero configured is ignored; absurd values clamp.
        let zero = announce(&[("x-ml-video.configuredBitrateKbps", "0")]);
        assert_eq!(stream_config(&zero, None).unwrap().bitrate_kbps, 40_000);
        let huge = announce(&[("x-ml-video.configuredBitrateKbps", "9000000")]);
        assert_eq!(stream_config(&huge, None).unwrap().bitrate_kbps, 1_000_000);
    }

    /// `encoderCscMode`'s low bit picks the range for SDR and HDR alike; no mode asks full.
    #[test]
    fn announce_takes_the_clients_range() {
        use crate::session_plan::StudioAsk;
        let both = StudioAsk {
            sdr: true,
            hdr: true,
        };
        for (csc, want) in [("2", both), ("4", both), ("3", StudioAsk::default())] {
            let map = announce(&[("x-nv-video[0].encoderCscMode", csc)]);
            assert_eq!(
                stream_config(&map, None).unwrap().studio_asked,
                want,
                "{csc}"
            );
        }
        let unset = stream_config(&announce(&[]), None).unwrap().studio_asked;
        assert_eq!(unset, StudioAsk::default());
    }

    /// A joined launch takes the owner display's colour: SDR under an SDR display whatever it
    /// asked, at the depth that display gives, refused under an HDR one it asked no HDR of, and
    /// never SDR under an HDR one.
    #[test]
    fn a_joined_announce_follows_the_owners_colour() {
        let asked = announce(&[
            ("x-nv-video[0].dynamicRangeMode", "1"),
            ("x-nv-vqos[0].bitStreamFormat", "1"),
        ]);
        let lit = |hdr| crate::vdisplay::admission::LiveDisplay {
            hdr,
            ..Default::default()
        };
        let mut cfg = stream_config(&asked, None).unwrap();
        (cfg.hdr, cfg.sdr_bit_depth) = (true, 10);
        assert!(follow_joined_colour(&mut cfg, &asked, Some(&lit(false))));
        assert_eq!((cfg.hdr, cfg.bit_depth()), (false, 8), "8-bit SDR display");
        let unasked = announce(&[]);
        let mut cfg = stream_config(&unasked, None).unwrap();
        assert!(!follow_joined_colour(&mut cfg, &unasked, Some(&lit(true))));
        let mut cfg = stream_config(&asked, None).unwrap();
        let served = follow_joined_colour(&mut cfg, &asked, Some(&lit(true)));
        assert_eq!(served, cfg.hdr, "an HDR display streams HDR or not at all");
        let mut own = stream_config(&asked, None).unwrap();
        let before = own.hdr;
        assert!(follow_joined_colour(&mut own, &asked, None));
        assert_eq!(own.hdr, before, "not a join: its own verdict");
    }

    /// A stream back on a kept display a game runs on never promises HDR off one lit in SDR, and
    /// asks for the display as it is lit, so it is the one it gets. With none it asks its own.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_kept_display_with_a_game_sets_the_range() {
        let map = announce(&[("x-nv-vqos[0].bitStreamFormat", "1")]);
        for (asked, kept, streams, lit) in [
            (true, Some(false), false, false),
            (true, Some(true), true, true),
            (false, Some(true), false, true),
            (false, Some(false), false, false),
            (true, None, true, true),
            (false, None, false, false),
        ] {
            let mut cfg = stream_config(&map, None).unwrap();
            cfg.hdr = asked;
            follow_kept_range(&mut cfg, kept);
            assert_eq!(
                (cfg.hdr, cfg.display_hdr()),
                (streams, lit),
                "asked {asked}, kept {kept:?}"
            );
        }
    }

    /// HDR asked of a stream that can't carry it streams 8-bit SDR, and the ANNOUNCE stands.
    /// H.264 has no 10-bit profile, whatever the display can do.
    #[test]
    fn hdr_asked_and_not_possible_streams_sdr() {
        let asked = announce(&[
            ("x-nv-video[0].dynamicRangeMode", "1"),
            ("x-nv-vqos[0].bitStreamFormat", "0"),
        ]);
        let mut cfg = stream_config(&asked, None).expect("the ANNOUNCE stands");
        assert!(!cfg.hdr);
        assert!(follow_joined_colour(&mut cfg, &asked, None), "not refused");
        let format = super::super::stream::sample_format(&cfg);
        assert_eq!((format.bit_depth, format.hdr), (8, false));
    }

    /// Each ANNOUNCE streams what its launch was advertised: HDR exactly when asked, where the
    /// entry's `IsHdrSupported` and the codec's 10-bit bit both say yes; 10 bits with HDR, and
    /// for an HDR ask that streams SDR where the host carries 10-bit SDR; 4:4:4 only for a
    /// PyroWave ask. A game this host switches HDR off for is advertised none, nor is any launch
    /// of a device that mirrors a Mac's SDR monitor. The portal source has more gates and is not
    /// run here.
    #[test]
    fn each_announce_streams_the_format_its_launch_was_advertised() {
        use crate::encode::ChromaFormat::{Yuv420, Yuv444};
        use crate::vdisplay::Compositor;
        let app = |compositor, cmd: Option<&str>| super::super::apps::AppEntry {
            id: 1,
            title: "t".into(),
            compositor,
            cmd: cmd.map(str::to_owned),
            library_id: None,
            icon: None,
            prep: Vec::new(),
        };
        #[cfg_attr(windows, allow(unused_mut, clippy::useless_vec))]
        let mut launches = vec![
            (None, None),
            (Some(app(None, None)), None),
            (Some(app(Some(Compositor::Gamescope), Some("game"))), None),
            (Some(app(Some(Compositor::Kwin), None)), None),
        ];
        // The overrides and the device's screen are the config dir's, so the rows run in a child
        // with one of its own.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            const TEST: &str = "each_announce_streams_the_format_its_launch_was_advertised";
            if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
                return;
            }
            let off = serde_json::from_value(serde_json::json!({"hdr": false})).unwrap();
            let view = crate::library::View::here();
            crate::library::set_game_overrides(&view, "steam:570", off).unwrap();
            let game = super::super::apps::AppEntry {
                library_id: Some("steam:570".into()),
                ..app(None, None)
            };
            launches.push((Some(game), None));
        }
        // The test's main thread runs no loop, so `display_hdr` reads every monitor as SDR.
        #[cfg(target_os = "macos")]
        {
            use crate::vdisplay::{monitors, policy};
            let device = [7; 32];
            let mut row = policy::ClientOverlay::default();
            row.screen = Some(policy::DisplayTarget::Monitor(monitors::main_display()));
            let mut displays = policy::DisplayPolicy::default();
            displays
                .clients
                .insert(policy::fp_hex(Some(device)).unwrap(), row);
            policy::prefs().set(displays).unwrap();
            launches.push((Some(app(None, None)), Some(device)));
        }
        let codecs = &[
            ("0", Codec::H264),
            ("1", Codec::H265),
            ("2", Codec::Av1),
            ("3", Codec::PyroWave),
        ];
        let encoder = crate::encode::resolve();
        // Windows runs no child, so the widening row is not the test's to set there.
        let widens: &[bool] = match cfg!(windows) {
            true => &[false],
            false => &[false, true],
        };
        for (widen, (launch, device), (format, codec)) in widens.iter().flat_map(|w| {
            (launches.iter()).flat_map(move |l| codecs.iter().map(move |c| (*w, l, *c)))
        }) {
            if widen && !pf_host_config::row_bool("PUNKTFUNK_10BIT_SDR_WIDEN") {
                let row = serde_json::json!({"sdr10_widen": true});
                pf_host_config::save(row.as_object().unwrap()).unwrap();
            }
            let entry = launch.clone().unwrap_or_else(|| app(None, None));
            let mirrored = crate::gamestream::mirrored_by(*device);
            let listed = super::super::apps::hdr_by_entry(
                std::slice::from_ref(&entry),
                mirrored.as_deref(),
                &encoder,
            )
            .next()
            .unwrap();
            let refused = entry.library_id.is_some() || mirrored.is_some();
            assert!(
                !(listed && refused),
                "{entry:?} mirroring {mirrored:?} is listed as HDR"
            );
            let advertised = codec != Codec::H264 && listed && crate::encode::offer_10bit(codec);
            for (hdr_asked, chroma_asked) in [("0", "0"), ("0", "1"), ("1", "0"), ("1", "1")] {
                let map = announce(&[
                    ("x-nv-vqos[0].bitStreamFormat", format),
                    ("x-nv-video[0].dynamicRangeMode", hdr_asked),
                    ("x-ss-video[0].chromaSamplingType", chroma_asked),
                ]);
                let cfg = super::stream_config(&map, launch.as_ref(), *device).unwrap();
                let samples = super::super::stream::sample_format(&cfg);
                let row =
                    format!("{codec:?} hdr {hdr_asked} 444 {chroma_asked} {entry:?} {mirrored:?}");
                let hdr = hdr_asked == "1" && advertised;
                assert_eq!((cfg.hdr, samples.hdr), (hdr, hdr), "{row}");
                let (on, route) =
                    super::super::launch_source(entry.compositor, entry.launch_kind()).unzip();
                let route = route.flatten();
                let sdr10 = hdr_asked == "1"
                    && crate::encode::offer_10bit(codec)
                    && crate::session_plan::sdr10_for(
                        on,
                        route.as_ref(),
                        cfg!(windows) && mirrored.is_some(),
                        widen,
                        codec,
                        &encoder,
                    )
                    .chain_ok;
                // A Mac's capture only ever widens, and its encoder writes 10 bits as HEVC alone.
                #[cfg(target_os = "macos")]
                assert_eq!(
                    sdr10,
                    hdr_asked == "1"
                        && widen
                        && codec == Codec::H265
                        && encoder.can_encode_10bit(codec),
                    "{row} widen {widen}"
                );
                let depth = if hdr || sdr10 { 10 } else { 8 };
                assert_eq!(samples.bit_depth, depth, "{row} widen {widen}");
                let full_chroma = codec == Codec::PyroWave && chroma_asked == "1";
                let chroma = if full_chroma { Yuv444 } else { Yuv420 };
                assert_eq!(cfg.chroma, chroma, "{row}");
            }
        }
    }

    /// An HDR ask that streams SDR logs one advice, the one for its gate: the launch's before the
    /// codec's. That SDR has 10 bits where the host opts in to widening a desktop, and the codec
    /// and the GPU carry them.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_hdr_ask_that_streams_sdr_names_the_gate() {
        const TEST: &str = "an_hdr_ask_that_streams_sdr_names_the_gate";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        const LAUNCH: &str = "client requested HDR (dynamicRangeMode != 0) but this launch can't \
             be HDR — streaming SDR";
        const CODEC: &str = "client requested HDR but this host cannot encode 10-bit with the \
             codec it negotiated — streaming 8-bit SDR (pick the other codec client-side for HDR)";
        let widen = serde_json::json!({"sdr10_widen": true});
        pf_host_config::save(widen.as_object().unwrap()).unwrap();
        let view = crate::library::View::here();
        let off = serde_json::from_value(serde_json::json!({"hdr": false})).unwrap();
        crate::library::set_game_overrides(&view, "steam:570", off).unwrap();
        let encoder = crate::encode::resolve();
        for library_id in [None, Some("steam:570".to_owned())] {
            let app = super::super::apps::AppEntry {
                id: 1,
                title: "t".into(),
                compositor: None,
                cmd: None,
                library_id,
                icon: None,
                prep: Vec::new(),
            };
            let apps = std::slice::from_ref(&app);
            let listed = super::super::apps::hdr_by_entry(apps, None, &encoder).any(|hdr| hdr);
            for (format, codec) in [("0", Codec::H264), ("1", Codec::H265), ("2", Codec::Av1)] {
                let row = format!("{codec:?} {:?} listed {listed}", app.library_id);
                let advice = match (listed, crate::encode::offer_10bit(codec)) {
                    (false, _) => Some(LAUNCH),
                    (true, false) => Some(CODEC),
                    (true, true) => None,
                };
                let map = announce(&[
                    ("x-nv-vqos[0].bitStreamFormat", format),
                    ("x-nv-video[0].dynamicRangeMode", "1"),
                ]);
                let mut cfg = None;
                let log = crate::encode_recovery::tests::logged(|| {
                    cfg = stream_config(&map, Some(&app));
                });
                let said: Vec<_> = (log.lines())
                    .filter(|l| l.contains("client requested HDR"))
                    .collect();
                assert_eq!(said.len(), usize::from(advice.is_some()), "{row}: {said:?}");
                assert!(
                    advice.is_none_or(|a| said[0].contains(a)),
                    "{row}: {said:?}"
                );
                let samples = super::super::stream::sample_format(&cfg.unwrap());
                let widened = codec != Codec::H264
                    && encoder.carries_sdr10(codec)
                    && crate::encode::offer_10bit(codec);
                let want = match advice {
                    Some(_) => (false, if widened { 10 } else { 8 }),
                    None => (true, 10),
                };
                assert_eq!((samples.hdr, samples.bit_depth), want, "{row}");
            }
        }
    }

    /// `maxFPS` answers to the rate check the launch's mode passed: an ANNOUNCE past it is
    /// refused and leaves no stream to play.
    #[test]
    fn an_announce_past_the_refresh_limit_is_refused() {
        let st = super::super::test_state();
        *st.launch.lock().unwrap() = Some(LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: None,
            gamepad: Default::default(),
        });
        for (fps, status, streams) in [("2000", "400", None), ("240", "200", Some(240))] {
            let body = format!(
                "a=x-nv-video[0].clientViewportWd:1920\r\n\
                 a=x-nv-video[0].clientViewportHt:1080\r\n\
                 a=x-nv-video[0].packetSize:1392\r\n\
                 a=x-nv-video[0].maxFPS:{fps}\r\n"
            );
            let announce = Request {
                method: "ANNOUNCE".into(),
                uri: "streamid=control/13/0".into(),
                cseq: "6".into(),
                head: String::new(),
                body,
            };
            let answer = handle_request(&announce, &st, None);
            let status = format!("RTSP/1.0 {status}");
            assert!(answer.starts_with(&status), "{fps}: {answer}");
            let stream = st.stream.lock().unwrap().as_ref().map(|c| c.fps);
            assert_eq!(stream, streams, "{fps}");
        }
    }

    /// The stream runs at the mode the cap of the device that launched it leaves of the ask.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_announce_obeys_its_devices_mode_cap() {
        use crate::vdisplay::policy::{fp_hex, prefs, ClientOverlay};
        const TEST: &str = "an_announce_obeys_its_devices_mode_cap";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let device = [7; 32];
        let mut row = ClientOverlay::default();
        row.max_mode = Some("1280x720@60".into());
        let stored = prefs().update(|p| {
            p.clients.insert(fp_hex(Some(device)).unwrap(), row.clone());
            true
        });
        stored.expect("the console's write");
        let asked = (1920, 1080, 120);
        for (device, granted) in [
            (Some(device), (1280, 720, 60)),
            (Some([8; 32]), asked),
            (None, asked),
        ] {
            let cfg = super::stream_config(&announce(&[]), None, device).unwrap();
            assert_eq!((cfg.width, cfg.height, cfg.fps), granted);
        }
    }

    /// The stream runs at the mode the launched game leaves of the ask, never a larger one.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_announce_obeys_its_games_mode() {
        const TEST: &str = "an_announce_obeys_its_games_mode";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let set = serde_json::from_value(serde_json::json!({"lines": 1080, "hz": 60})).unwrap();
        crate::library::set_game_overrides(&crate::library::View::here(), "steam:570", set)
            .unwrap();
        let game = super::super::apps::AppEntry {
            id: 1,
            title: "t".into(),
            compositor: None,
            cmd: None,
            library_id: Some("steam:570".into()),
            icon: None,
            prep: Vec::new(),
        };
        for (asked, granted) in [
            (["3840", "2160", "120"], (1920, 1080, 60)),
            (["1280", "720", "30"], (1280, 720, 30)),
        ] {
            let ask = announce(&[
                ("x-nv-video[0].clientViewportWd", asked[0]),
                ("x-nv-video[0].clientViewportHt", asked[1]),
                ("x-nv-video[0].maxFPS", asked[2]),
            ]);
            let cfg = stream_config(&ask, Some(&game)).unwrap();
            assert_eq!((cfg.width, cfg.height, cfg.fps), granted);
        }
    }

    #[test]
    fn announce_missing_required_keys() {
        let mut map = announce(&[]);
        map.remove("x-nv-video[0].packetSize");
        assert!(stream_config(&map, None).is_none());
    }

    /// Out-of-range packetSize must reject here: ≤16 div-by-zeros the video
    /// thread; huge amplifies allocation.
    #[test]
    fn announce_rejects_out_of_range_packet_size() {
        for bad in ["0", "16", "63", "4096", "999999"] {
            let map = announce(&[("x-nv-video[0].packetSize", bad)]);
            assert!(
                stream_config(&map, None).is_none(),
                "out-of-range packetSize {bad} must be rejected"
            );
        }
        for ok in ["64", "1024", "1392", "2048"] {
            let map = announce(&[("x-nv-video[0].packetSize", ok)]);
            assert!(
                stream_config(&map, None).is_some(),
                "in-range packetSize {ok} must be accepted"
            );
        }
    }

    /// Slice count is a ceiling: 1 hardware, 4 software. Absent or out of
    /// range must fall back to 1, never reject the session.
    #[test]
    fn announce_slices_per_frame() {
        assert_eq!(stream_config(&announce(&[]), None).unwrap().slices, 1);
        for want in ["1", "4"] {
            let map = announce(&[("x-nv-video[0].videoEncoderSlicesPerFrame", want)]);
            assert_eq!(
                stream_config(&map, None).unwrap().slices,
                want.parse::<u32>().unwrap()
            );
        }
        for bad in ["0", "33", "999999", "-1", "x"] {
            let map = announce(&[("x-nv-video[0].videoEncoderSlicesPerFrame", bad)]);
            let cfg = stream_config(&map, None).expect("session must still negotiate");
            assert_eq!(cfg.slices, 1, "slicesPerFrame {bad} must degrade to 1");
        }
    }

    /// One reference only for a client that says 1. Moonlight says 0 when the host may pick.
    #[test]
    fn announce_one_reference_frame() {
        for (asked, want) in [("1", true), ("0", false), ("5", false), ("x", false)] {
            let map = announce(&[("x-nv-video[0].maxNumReferenceFrames", asked)]);
            let cfg = stream_config(&map, None).expect("a session");
            assert_eq!(cfg.single_reference, want, "asked {asked}");
        }
        assert!(
            !stream_config(&announce(&[]), None)
                .unwrap()
                .single_reference
        );
    }

    /// Moonlight V+ ends the session on anything but 200 for its mic SETUP.
    #[test]
    fn setup_knows_every_stream_moonlight_asks_for() {
        for kind in ["audio", "video", "control", "mic"] {
            let uri = format!("rtsp://10.0.0.2:48010/streamid={kind}/0/0");
            assert_eq!(stream_type(&uri), Some(kind));
        }
        assert_eq!(
            stream_type("rtsp://10.0.0.2:48010/streamid=bogus/0/0"),
            None
        );
        // moonlight-common-rust: a bare target, and `stream=` on the control SETUP.
        assert_eq!(stream_type("streamid=audio/0/0"), Some("audio"));
        assert_eq!(stream_type("stream=control/13/0"), Some("control"));
        assert_eq!(stream_type("rtsp://10.0.0.2:48010"), None);
    }

    /// moonlight-common-rust parses `X-SS-Connect-Data` as a decimal u32 (Sunshine's shape);
    /// the media ports keep the hex ping payload.
    #[test]
    fn setup_control_hands_out_decimal_connect_data() {
        let host = crate::identity::Host {
            hostname: "t".into(),
            uniqueid: "id".into(),
            http_port: super::super::HTTP_PORT,
            https_port: super::super::HTTPS_PORT,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        };
        let identity = super::super::cert::ServerIdentity::ephemeral().expect("identity");
        let stats = crate::stats_recorder::StatsRecorder::new(
            std::env::temp_dir().join(format!("pf-rtsp-stats-{}", std::process::id())),
        );
        let st = Arc::new(GsState::new(identity, host, stats));
        // SETUP is gated on a live `/launch`.
        *st.launch.lock().unwrap() = Some(LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1280,
            height: 720,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: None,
            gamepad: Default::default(),
        });
        st.mint_av_ping();
        let ping = st.av_ping_payload();
        let setup = |target: &str| {
            handle_request(
                &Request {
                    method: "SETUP".into(),
                    uri: target.into(),
                    cseq: "3".into(),
                    head: String::new(),
                    body: String::new(),
                },
                &st,
                None,
            )
        };
        let control = setup("stream=control/13/0");
        assert!(control.starts_with("RTSP/1.0 200"), "{control}");
        let data = header_value(&control, "x-ss-connect-data").expect("connect data");
        assert_eq!(
            data.parse::<u32>().unwrap(),
            u32::from_be_bytes([ping[0], ping[1], ping[2], ping[3]])
        );
        let video = setup("rtsp://10.0.0.2:48010/streamid=video/0/0");
        assert_eq!(
            header_value(&video, "x-ss-ping-payload"),
            Some(hex::encode(ping).as_str())
        );
    }

    /// Moonlight V+ passthrough: PCM is served, AC3/E-AC3 refused rather than sent Opus.
    #[test]
    fn announce_audio_passthrough() {
        assert_eq!(audio_passthrough(&announce(&[])), Ok(false));
        let pcm = announce(&[("x-ml-audio.codec", "pcm")]);
        assert_eq!(audio_passthrough(&pcm), Ok(true));
        assert!(audio_params(&pcm, EncOffer::Supported).pcm);
        let ac3 = announce(&[("x-ml-audio.codec", "ac3")]);
        assert_eq!(audio_passthrough(&ac3), Err("ac3".to_string()));
    }

    #[test]
    fn announce_audio_params() {
        assert_eq!(
            audio_params(&announce(&[]), EncOffer::Supported),
            audio::AudioParams::default()
        );
        let ap = audio_params(
            &announce(&[
                ("x-nv-audio.surround.numChannels", "6"),
                ("x-nv-audio.surround.channelMask", "63"),
                ("x-nv-audio.surround.AudioQuality", "0"),
                ("x-nv-aqos.packetDuration", "5"),
            ]),
            EncOffer::Supported,
        );
        assert_eq!(
            (ap.channels, ap.high_quality, ap.packet_duration_ms),
            (6, false, 5)
        );
        let ap = audio_params(
            &announce(&[
                ("x-nv-audio.surround.numChannels", "8"),
                ("x-nv-audio.surround.AudioQuality", "1"),
                ("x-nv-aqos.packetDuration", "10"),
            ]),
            EncOffer::Supported,
        );
        assert_eq!(
            (ap.channels, ap.high_quality, ap.packet_duration_ms),
            (8, true, 10)
        );
        let ap = audio_params(
            &announce(&[("x-nv-audio.surround.numChannels", "4")]),
            EncOffer::Supported,
        );
        assert_eq!(ap.channels, 2);
    }

    #[test]
    fn audio_encryption_follows_the_clients_announce() {
        let ss = announce(&[("x-ss-general.encryptionEnabled", "4")]);
        assert!(audio_params(&ss, EncOffer::Supported).encrypt);

        let legacy = announce(&[("x-nv-general.featureFlags", "32")]);
        assert!(audio_params(&legacy, EncOffer::Supported).encrypt);

        assert!(!audio_params(&ss, EncOffer::VideoOnly).encrypt);
        assert!(!audio_params(&announce(&[]), EncOffer::Supported).encrypt);

        // Android Moonlight sends 0xA7 and decrypts under any offer.
        let android = announce(&[("x-nv-general.featureFlags", "167")]);
        for offer in [EncOffer::Off, EncOffer::VideoOnly] {
            assert!(audio_params(&android, offer).encrypt, "{offer:?}");
        }
    }

    /// Offer ladder. Only `require` sets REQUESTED: a client allowed to
    /// encrypt may decline on a LAN.
    #[test]
    fn encryption_is_offered_but_never_required_in_shipping_modes() {
        assert_eq!(enc_flags(EncOffer::Off), (0, 0));
        assert_eq!(
            enc_flags(EncOffer::VideoOnly),
            (SS_ENC_VIDEO, 0),
            "the granular way out keeps video encryption"
        );
        assert_eq!(
            enc_flags(EncOffer::Supported),
            (SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO, 0),
            "the default offers every implemented stream, and requires none"
        );
        assert_eq!(
            enc_flags(EncOffer::Required),
            (
                SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO,
                SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO
            ),
            "the test lever must also REQUEST it, or a client may decline"
        );
        let servable = SS_ENC_VIDEO | SS_ENC_CONTROL_V2 | SS_ENC_AUDIO;
        for offer in [
            EncOffer::Off,
            EncOffer::VideoOnly,
            EncOffer::Supported,
            EncOffer::Required,
        ] {
            let (sup, req) = enc_flags(offer);
            assert_eq!(sup & !servable, 0, "no unimplemented bits offered");
            assert_eq!(req & !sup, 0, "never request what isn't supported");
        }
        // Default must offer control-v2; losing the bit would be a silent
        // (key, nonce) regression.
        assert_ne!(
            enc_flags(EncOffer::Supported).0 & SS_ENC_CONTROL_V2,
            0,
            "the default must offer control-v2"
        );
    }

    #[test]
    fn sealed_rtsp_round_trips_and_is_self_distinguishing() {
        let key = [0x5Au8; 16];
        let msg = b"OPTIONS rtsp://x RTSP/1.0\r\nCSeq: 1\r\n\r\n";
        let wire = seal_response(&key, msg);
        assert!(wire.len() > ENC_RTSP_HEADER);
        assert!(wire[0] & 0x80 != 0, "sealed frames set the type bit");
        for method in [
            "OPTIONS", "DESCRIBE", "SETUP", "ANNOUNCE", "PLAY", "TEARDOWN",
        ] {
            assert!(
                method.as_bytes()[0] & 0x80 == 0,
                "{method} must not look sealed"
            );
        }
        let type_and_length = u32::from_be_bytes([wire[0], wire[1], wire[2], wire[3]]);
        let len = (type_and_length & !ENCRYPTED_MESSAGE_TYPE_BIT) as usize;
        assert_eq!(
            len,
            wire.len() - ENC_RTSP_HEADER,
            "length covers the payload"
        );
        let seq = u32::from_be_bytes([wire[4], wire[5], wire[6], wire[7]]);
        // Wire order is tag-first; `aes-gcm` wants tag last.
        let mut ct_tag = wire[ENC_RTSP_HEADER..].to_vec();
        ct_tag.extend_from_slice(&wire[8..ENC_RTSP_HEADER]);
        let pt = super::super::control_wire::gcm_open(&key, &rtsp_nonce(seq, b'H'), &ct_tag, &[])
            .expect("host-sealed RTSP must open under the H/R nonce");
        assert_eq!(pt, msg);
        // Direction byte: the client nonce must not open a host message.
        assert!(
            super::super::control_wire::gcm_open(&key, &rtsp_nonce(seq, b'C'), &ct_tag, &[])
                .is_none(),
            "a host message must not authenticate under the client direction"
        );
    }

    #[test]
    fn sealed_rtsp_request_is_opened_and_parsed() {
        let key = [0xC3u8; 16];
        let msg = b"ANNOUNCE rtsp://x RTSP/1.0\r\nCSeq: 6\r\nContent-length: 7\r\n\r\nv=0\r\na=b";
        let frame = seal_frame(&key, 42, b'C', msg);
        let req = open_sealed_frame(&key, &frame).expect("a client-sealed frame must open");
        assert_eq!(req.method, "ANNOUNCE");
        assert_eq!(req.cseq, "6");
        assert_eq!(req.body, "v=0\r\na=b");

        // Host-direction frame must not open as a client request.
        let host_framed = seal_frame(&key, 42, b'H', msg);
        assert!(
            open_sealed_frame(&key, &host_framed).is_err(),
            "host-direction frame must not authenticate as a client request"
        );
        // Tamper must fail: GCM, unlike the CBC audio path.
        let mut flipped = frame.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0x01;
        assert!(
            open_sealed_frame(&key, &flipped).is_err(),
            "a flipped ciphertext byte must be rejected, not decrypted"
        );
        assert!(open_sealed_frame(&[0u8; 16], &frame).is_err(), "wrong key");
    }

    /// Host sequence is process-global. A per-connection counter would reuse
    /// (key, nonce) across a session's seven messages.
    #[test]
    fn host_rtsp_sequence_never_repeats() {
        let key = [1u8; 16];
        let seq_of = |w: &[u8]| u32::from_be_bytes([w[4], w[5], w[6], w[7]]);
        let a = seq_of(&seal_response(&key, b"a\r\n\r\n"));
        let b = seal_response(&key, b"b\r\n\r\n");
        let c = seal_response(&key, b"c\r\n\r\n");
        assert!(seq_of(&b) > a, "sequence must advance");
        assert!(seq_of(&c) > seq_of(&b), "sequence must advance");
    }

    /// DESCRIBE offers controller touch and motion only where a pad of the session can take
    /// either: a client that isn't offered them keeps moving the pointer with the touchpad.
    #[test]
    fn describe_offers_controller_touch_where_a_pad_can_take_it() {
        use punktfunk_core::config::GamepadPref::{
            self, DualSense, Switch2Pro, SwitchPro, Xbox360,
        };
        let any_pad = |k: GamepadPref| k;
        let xbox_only = |_: GamepadPref| Xbox360;
        // Without a writable `/dev/uhid` a Switch 2 pad still attaches over usbip. No arrival
        // declares one.
        let switch2_only = |k: GamepadPref| if k == Switch2Pro { k } else { Xbox360 };
        let open = SessionKind {
            kind: Xbox360,
            pinned: false,
        };
        let pinned = |kind| SessionKind { kind, pinned: true };
        for (what, takes, want) in [
            ("any pad", open.takes_touch_or_motion(any_pad), 0x02),
            ("Xbox pads only", open.takes_touch_or_motion(xbox_only), 0),
            (
                "no declarable pad",
                open.takes_touch_or_motion(switch2_only),
                0,
            ),
            (
                "a pinned Xbox 360",
                pinned(Xbox360).takes_touch_or_motion(any_pad),
                0,
            ),
            (
                "a pinned Switch Pro",
                pinned(SwitchPro).takes_touch_or_motion(any_pad),
                0x02,
            ),
        ] {
            let sdp = describe_sdp(super::super::SCM_H264, takes, false);
            let pen = u32::from(crate::inject::pen_supported());
            assert_eq!(feature_flags(&sdp), want | pen, "{what}");
        }

        let st = crate::gamestream::test_state();
        let describe = Request {
            method: "DESCRIBE".into(),
            uri: "/".into(),
            cseq: "2".into(),
            head: String::new(),
            body: String::new(),
        };
        for named in [Xbox360, DualSense] {
            *st.launch.lock().unwrap() = Some(LaunchSession {
                gcm_key: [0; 16],
                rikeyid: 0,
                width: 1280,
                height: 720,
                fps: 60,
                appid: 1,
                host_audio: false,
                peer_ip: None,
                owner_fp: None,
                gamepad: named,
            });
            let takes = SessionKind::of_game(named).kind.has_motion();
            let offered = feature_flags(&handle_request(&describe, &st, None)) & 0x02;
            assert_eq!(
                offered,
                if takes { 0x02 } else { 0 },
                "a game that names {named:?}"
            );
        }
    }

    /// The attribute moonlight-common-c looks for in the answer.
    const INVALIDATION: &str = "x-nv-video[0].refPicInvalidation";

    /// The invalidation line is offered for one advertised codec the encoder can anchor a loss in,
    /// and is left out for none. PyroWave and a codec the host does not advertise count for
    /// nothing.
    #[test]
    fn invalidation_is_offered_for_a_codec_that_can_anchor() {
        use super::super::{SCM_AV1_MAIN8, SCM_H264, SCM_HEVC, SCM_PYROWAVE};
        let all = SCM_H264 | SCM_HEVC | SCM_AV1_MAIN8 | SCM_PYROWAVE;
        for (codecs, can, offered) in [
            (all, Some(Codec::H264), true),
            (all, Some(Codec::H265), true),
            (all, Some(Codec::Av1), true),
            (all, Some(Codec::PyroWave), false),
            (all, None, false),
            (SCM_H264, Some(Codec::H265), false),
        ] {
            let anchors = anchors_a_loss(codecs, |codec| Some(codec) == can);
            let sdp = describe_sdp(codecs, false, anchors);
            assert_eq!(sdp.contains(INVALIDATION), offered, "{codecs:#x} {can:?}");
        }
    }

    /// The answer to a launched client: with the line on an AMD/Intel encoder, without on
    /// software. A client that launched nothing gets no line.
    #[cfg(target_os = "linux")]
    fn describe_goes_by_the_encoder(test: &str, encoder: &str, offered: bool) {
        use crate::session_launch::launch_rows::in_scratch_child_with;
        if !in_scratch_child_with(module_path!(), test, &[("PUNKTFUNK_ENCODER", encoder)]) {
            return;
        }
        let st = crate::gamestream::test_state();
        let describe = Request {
            method: "DESCRIBE".into(),
            uri: "/".into(),
            cseq: "2".into(),
            head: String::new(),
            body: String::new(),
        };
        let answer = || handle_request(&describe, &st, None);
        *st.launch.lock().unwrap() = None;
        assert!(!answer().contains(INVALIDATION), "no launch");
        *st.launch.lock().unwrap() = Some(LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1280,
            height: 720,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: None,
            gamepad: Default::default(),
        });
        assert_eq!(answer().contains(INVALIDATION), offered, "{encoder}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_encoder_that_anchors_offers_invalidation() {
        const TEST: &str = "an_encoder_that_anchors_offers_invalidation";
        describe_goes_by_the_encoder(TEST, "vaapi", true);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_software_encoder_offers_no_invalidation() {
        const TEST: &str = "a_software_encoder_offers_no_invalidation";
        describe_goes_by_the_encoder(TEST, "software", false);
    }

    /// The host features a DESCRIBE answer offers.
    fn feature_flags(sdp: &str) -> u32 {
        sdp.lines()
            .find_map(|l| l.strip_prefix("a=x-ss-general.featureFlags:"))
            .and_then(|v| v.trim().parse().ok())
            .expect("feature flags")
    }

    /// DESCRIBE SDP: codec indicators and six Opus configs, normal before HQ
    /// per channel count.
    #[test]
    fn describe_advertises_codecs_and_surround() {
        let h264_only = describe_sdp(super::super::SCM_H264, false, false);
        assert!(!h264_only.contains("AAAAAU") && !h264_only.contains("AV1/90000"));
        let sdp = describe_sdp(
            super::super::SCM_H264 | super::super::SCM_HEVC | super::super::SCM_AV1_MAIN8,
            false,
            false,
        );
        // Assert against `enc_flags`, not a literal: `PUNKTFUNK_GAMESTREAM_ENCRYPT`
        // can still steer the offer.
        let (supported, requested) = enc_flags(gs_encryption_offer());
        assert!(sdp.contains(&format!("a=x-ss-general.encryptionSupported:{supported}")));
        assert!(sdp.contains(&format!("a=x-ss-general.encryptionRequested:{requested}")));
        assert!(
            sdp.contains("sprop-parameter-sets=AAAAAU"),
            "HEVC indicator"
        );
        assert!(sdp.contains("a=rtpmap:98 AV1/90000"), "AV1 indicator");
        assert!(!sdp.contains("PYROWAVE"), "no PyroWave without its bit");
        let pw = describe_sdp(
            super::super::SCM_H264 | super::super::SCM_PYROWAVE,
            false,
            false,
        );
        assert!(pw.contains("a=rtpmap:99 PYROWAVE/90000"));
        assert!(pw.contains(&format!(
            "a=x-ss-pyrowave.bitstream:{}",
            super::super::PYROWAVE_BITSTREAM_ID
        )));
        for params in [
            "21101",       // stereo; 2-channel clients hardcode this
            "642012453",   // 5.1 normal, pre-rotated for GFE-order swap
            "660012345",   // 5.1 HQ, verbatim
            "85301245673", // 7.1 normal, pre-rotated over [3, 8)
            "88001234567", // 7.1 HQ, verbatim
        ] {
            assert!(
                sdp.contains(&format!("a=fmtp:97 surround-params={params}")),
                "missing surround-params={params} in:\n{sdp}"
            );
        }
        let n51 = sdp.find("surround-params=642").unwrap();
        let h51 = sdp.find("surround-params=660").unwrap();
        let n71 = sdp.find("surround-params=853").unwrap();
        let h71 = sdp.find("surround-params=880").unwrap();
        assert!(n51 < h51 && n71 < h71);
    }
}
