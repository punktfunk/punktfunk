//! The trust gate and session lifecycle glue: `initiate` starts a [`Connect`] at a click and
//! opens the surface its gate picks (pinned → who plays, `pair=optional` → TOFU, otherwise →
//! PIN), `connect_spawn` runs one dial in the session binary with the connect, and the
//! "request access" (delegated-approval) flow parks an identified connect until the operator
//! approves it.

use super::style::*;
use super::{pair, profiles};
use super::{AppCtx, AsyncSetState, ConnectRequest, Screen, Svc};
use crate::trust::{self, KnownHosts};
use pf_client_core::orchestrate::{
    self, wake_and_wait, wake_parked_line, CancelHandle, Connect, ExitRoute, Gate, HostTarget,
    WhoPlays, Woken,
};
use pf_client_core::unlock::{self, Pending};
use pf_fluent::Palette;
use pf_l10n::{client, common, desktop};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows_reactor::*;

/// A click on a tile, a Play or a link: the connect starts, then its gate. `asleep`: the caller
/// reads the host as asleep, and with auto-wake on, read now, the magic packet goes out and
/// the dial starts at once. mDNS absence is not unreachable: a routed host never advertises,
/// so only a failed dial falls into the visible [`wake_and_connect`] wait.
pub(crate) fn initiate(
    ctx: &Arc<AppCtx>,
    target: ConnectRequest,
    asleep: bool,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) {
    let auto_wake = ctx.settings.lock().unwrap().auto_wake;
    let connect = Connect::start(target, asleep, auto_wake);
    if connect.wakes_first() {
        let host = &connect.request().host;
        crate::wol::wake(&host.mac, host.addr.parse().ok());
    }
    gate(ctx, connect, set_screen, set_status);
}

/// Opens the surface the connect's gate picks: a pin asks who plays, a changed fingerprint or
/// an unpaired host gets [`Screen::Pair`], and a new `pair=optional` host gets
/// [`Screen::Trust`], which shows its fingerprint before anything is pinned.
fn gate(
    ctx: &Arc<AppCtx>,
    connect: Connect,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) {
    // Every route reads the request back for its screen copy ("Connecting to X",
    // "Streaming from X").
    let target = connect.request().clone();
    *ctx.shared.target.lock().unwrap() = target.clone();
    match connect.gate(&KnownHosts::load()) {
        Gate::Dial { fp_hex } => {
            let pin = trust::parse_hex32(&fp_hex);
            ask_then_connect(ctx, connect, pin, set_screen, set_status)
        }
        Gate::Tofu { .. } => {
            *ctx.shared.connect.lock().unwrap() = Some(connect);
            set_screen.call(Screen::Trust);
        }
        Gate::Pair { changed, request } => {
            if changed {
                set_status.call(client::dial_fingerprint_changed().to_string());
            }
            pair::open(ctx, target, Some(connect), request, set_screen);
        }
        Gate::Home => set_screen.call(Screen::Home),
    }
}

/// A pairing held as `fp_hex`: the connect the pair page holds goes on where
/// [`Connect::paired`] says. `false`: nothing dials, and the caller goes back to the hosts.
pub(crate) fn resume(
    ctx: &Arc<AppCtx>,
    fp_hex: &str,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) -> bool {
    let parked = ctx.shared.connect.lock().unwrap().take();
    let Some(connect) = parked else {
        return false;
    };
    let Gate::Dial { fp_hex } = connect.paired(fp_hex) else {
        return false;
    };
    let pin = trust::parse_hex32(&fp_hex);
    ask_then_connect(ctx, connect, pin, set_screen, set_status);
    true
}

/// Who plays ([`profiles::then_connect`]), then the dial with that pick, or with the link's
/// `as=` where the host isn't asked. `pin` is `None` for a first-use pin, which the spawn takes
/// from the advert.
fn ask_then_connect(
    ctx: &Arc<AppCtx>,
    connect: Connect,
    pin: Option<[u8; 32]>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) {
    let target = connect.request().clone();
    let fp = pin
        .map(|p| trust::hex(&p))
        .or_else(|| target.host.asked().map(str::to_string));
    let record = KnownHosts::load()
        .resolve(fp.as_deref(), &target.host.addr, target.host.port)
        .cloned();
    let (ctx2, ss, st) = (ctx.clone(), set_screen.clone(), set_status.clone());
    profiles::then_connect(
        ctx,
        record,
        pin,
        set_screen,
        set_status,
        connect,
        move |connect, profile, unlock| {
            let dial = WhoPlays {
                profile: Some(profile),
                unlock,
                ..WhoPlays::default()
            };
            connect_spawn(&ctx2, connect, pin, &ss, &st, dial)
        },
    );
}

/// The host refused `id` as unknown. A seat host says so for a seat that went stale too, so its
/// list is read again: while it still lists the profile, one more dial goes through the seat
/// gate. Otherwise `give_up(forget)` shows the refusal, and drops the saved pick when the host
/// no longer lists the profile.
fn redial_profile(
    ctx: &Arc<AppCtx>,
    connect: Connect,
    pin: Option<[u8; 32]>,
    id: String,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
    give_up: impl FnOnce(bool) + Send + 'static,
) {
    use pf_client_core::profiles::Relisted;
    let (ctx, ss, st) = (ctx.clone(), set_screen.clone(), set_status.clone());
    let _ = std::thread::Builder::new()
        .name("pf-profiles".into())
        .spawn(move || {
            let target = connect.request().clone();
            let row = match profiles::relisted(&ctx, &target, pin, &id) {
                Relisted::Listed(row) => row,
                Relisted::Gone => return give_up(true),
                Relisted::Unknown => return give_up(false),
            };
            let (ctx2, ss2, st2, id) = (ctx.clone(), ss.clone(), st.clone(), row.id.clone());
            let go = move |connect, unlock| {
                let dial = WhoPlays {
                    profile: Some(Some(id)),
                    redial: true,
                    unlock,
                };
                connect_spawn(&ctx2, connect, pin, &ss2, &st2, dial)
            };
            profiles::seat_then(&ctx, pin, &ss, &st, Some(*row), connect, go);
        });
}

/// One dial of `connect` in the punktfunk-session binary, its events turned into screens. The
/// child never connects unpinned: an invite's pin, a stored or ceremony pin, else the advertised
/// fingerprint (TOFU, saved once ready proves the host holds it); no fingerprint routes to the
/// PIN ceremony. The events run with the connect, and its exit goes to [`exited`]. `dial.unlock`
/// rides the child's stdin. A pad session opens no window: this one stays up and shows it.
fn connect_spawn(
    ctx: &Arc<AppCtx>,
    mut connect: Connect,
    pin: Option<[u8; 32]>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
    dial: WhoPlays,
) {
    let tofu = pin.is_none();
    let fp_hex = pin.map(|p| trust::hex(&p)).or_else(|| {
        let host = &connect.request().host;
        // A join's host goes by its record's key, and its invite has the pin.
        let dials = |f: &&str| host.invite.is_some() || trust::parse_hex32(f).is_some();
        host.pin().filter(dials).map(str::to_string)
    });
    let Some(fp_hex) = fp_hex else {
        let target = connect.request().clone();
        let request = pair::route_offers(&target);
        return pair::open(ctx, target, Some(connect), request, set_screen);
    };

    // A fresh child slot per spawn, installed where Disconnect/Cancel can reach it.
    let child = CancelHandle::default();
    *ctx.shared.session.lock().unwrap() = child.clone();
    ctx.shared.show_stats(None);
    ctx.shared.browse.store(false, Ordering::SeqCst);
    set_status.call(String::new());
    set_screen.call(Screen::Connecting);

    let (ctx2, shared) = (ctx.clone(), ctx.shared.clone());
    let (ss, st) = (set_screen.clone(), set_status.clone());
    let host = connect.request().host.dialing(&fp_hex);
    let spec = connect.dial(&fp_hex, tofu, dial);
    let mut connect = Some(connect);
    // A dial with an unlock waits for its desktop on this screen, with a progress line, as a
    // host still starting Steam does.
    let mut starting = false;
    let controller = connect.as_ref().is_some_and(|c| c.request().controller);
    let own = child.clone();
    let spawned = crate::spawn::spawn_session(spec, child, move |event| {
        use crate::spawn::SpawnEvent;
        // The child is gone: bring the shell back, so a Ready that raced a Cancel and
        // hid the shell never strands it hidden. A pad session never hid it, and leaving one
        // takes the foreground from nothing else.
        if matches!(event, SpawnEvent::Exited { .. }) {
            match controller {
                true => crate::shell_window::hold_awake(false),
                false => crate::shell_window::restore(),
            }
        }
        let Some(c) = connect.as_mut() else {
            return;
        };
        match event {
            // A plain connect the host parked for its operator: the same waiting screen
            // request-access shows, whose Cancel kills the child.
            SpawnEvent::AwaitingApproval(code) => match c.on_pending() {
                Pending::Approval => ss.call(Screen::RequestAccess { code }),
                Pending::Starting if !starting => {
                    starting = true;
                    st.call(unlock::starting_line(&host.name));
                }
                Pending::Starting => {}
            },
            SpawnEvent::Start(status) => {
                if let Some(line) = pf_client_core::connect::start_line(status) {
                    starting = true;
                    st.call(line);
                }
            }
            SpawnEvent::Ready => {
                if std::mem::take(&mut starting) {
                    st.call(String::new());
                }
                // A pin trusted on first use is saved unpaired. A failed save waits on the
                // status line, which a clean exit leaves for the host list.
                if let Some(trusted) = c.on_ready()
                    && let Err(e) =
                        orchestrate::persist_on_ready(&trusted, trusted.pin_or_empty(), false)
                {
                    st.call(desktop::desktop_trust_saved_failed(format!("{e:#}")));
                }
                // The child presented its first frame — its window is up, so the
                // shell yields: one visible Punktfunk window at a time. Every exit
                // path undoes either arm (the `Exited` handling above).
                match controller {
                    true => crate::shell_window::hold_awake(true),
                    false => crate::shell_window::hide(),
                }
                ss.call(Screen::Stream);
            }
            SpawnEvent::Stats(s) => shared.show_stats(Some(*s)),
            SpawnEvent::Muted(muted) => shared.show_muted(muted),
            SpawnEvent::Exited(outcome) => {
                if std::mem::take(&mut starting) {
                    st.call(String::new());
                }
                let route = c.on_exit(&outcome, Some(&crate::spawn::log_hint()));
                // An invite's join that took over has the screen now.
                let superseded = !shared.session.lock().unwrap().is(&own);
                if let Some(c) = connect.take().filter(|_| !superseded) {
                    exited(&ctx2, c, route, pin, &host, &ss, &st);
                }
            }
        }
    });
    if let Err(e) = spawned {
        set_status.call(e);
        set_screen.call(Screen::Home);
    }
}

/// Where a dial's exit leads, `host` the host it dialed: the host list, the PIN pairing, a
/// redial, the unlock prompt or the wake wait. Each re-entry goes on with the same connect,
/// its request intact.
fn exited(
    ctx: &Arc<AppCtx>,
    connect: Connect,
    route: ExitRoute,
    pin: Option<[u8; 32]>,
    host: &HostTarget,
    ss: &AsyncSetState<Screen>,
    st: &AsyncSetState<String>,
) {
    let forget_then = |msg: String| {
        let (host, ss, st) = (host.clone(), ss.clone(), st.clone());
        move |forget: bool| {
            if forget {
                profiles::save_pick(&host, None);
            }
            st.call(msg);
            ss.call(Screen::Home);
        }
    };
    match route {
        // The user closed the stream window, or Disconnect killed it.
        ExitRoute::Silent => ss.call(Screen::Home),
        ExitRoute::Banner(msg) => {
            st.call(msg);
            ss.call(Screen::Home);
        }
        ExitRoute::NotJoined { msg, again } => ss.call(Screen::NotJoined { msg, again }),
        // A refused fingerprint pairs by PIN alone: a request proves only this device.
        ExitRoute::Repair(msg) => {
            st.call(msg);
            pair::open(ctx, connect.request().clone(), Some(connect), false, ss);
        }
        ExitRoute::RedialProfile { id, msg } => {
            let give_up = forget_then(msg);
            redial_profile(ctx, connect, pin, id, ss, st, give_up);
        }
        ExitRoute::ForgetProfileThen(msg) => forget_then(msg)(true),
        ExitRoute::Unlock { id, error, sent } => {
            let target = connect.request().clone();
            let (ctx2, ss2, st2, id2) = (ctx.clone(), ss.clone(), st.clone(), id.clone());
            let go = move |unlock| {
                let dial = WhoPlays {
                    profile: Some(Some(id2)),
                    unlock,
                    ..WhoPlays::default()
                };
                connect_spawn(&ctx2, connect, pin, &ss2, &st2, dial)
            };
            super::unlock::after_refusal(ctx, target, pin, id, error, sent, ss, st, go);
        }
        ExitRoute::Wake => wake_and_connect(ctx, connect, ss, st),
    }
}

/// Run the console (`punktfunk-session --browse`) in the session window. The shell yields
/// exactly like a stream — hidden on the console window's `ready`, restored when the child
/// exits (launched titles stream in that same window, so the whole couch round-trip happens
/// without the shell). `until_no_pads`: a controller connecting opened it, so it hands the
/// desk back once the last one is gone.
pub(crate) fn open_console(
    ctx: &Arc<AppCtx>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
    until_no_pads: bool,
) {
    let child = CancelHandle::default();
    *ctx.shared.session.lock().unwrap() = child.clone();
    ctx.shared.show_stats(None);
    ctx.shared.browse.store(true, Ordering::SeqCst);
    let fullscreen = ctx.settings.lock().unwrap().fullscreen_on_stream;
    set_status.call(String::new());
    set_screen.call(Screen::Connecting);

    let shared = ctx.shared.clone();
    let (ss, st) = (set_screen.clone(), set_status.clone());
    let spawned = crate::spawn::spawn_browse(fullscreen, until_no_pads, child, move |event| {
        use crate::spawn::SpawnEvent;
        match event {
            SpawnEvent::Ready => {
                // The library window presented — the shell yields (same one-visible-
                // window rule as a stream).
                crate::shell_window::hide();
                ss.call(Screen::Stream);
            }
            SpawnEvent::Stats(s) => shared.show_stats(Some(*s)),
            // The console's own window shows the approval wait, the host's start stage and the
            // sound.
            SpawnEvent::AwaitingApproval(_) | SpawnEvent::Start(_) | SpawnEvent::Muted(_) => {}
            SpawnEvent::Exited(outcome) => {
                crate::shell_window::restore();
                // A quit from the library or Disconnect returns silently.
                if let Some(msg) = outcome.console_banner(Some(&crate::spawn::log_hint())) {
                    st.call(msg);
                }
                ss.call(Screen::Home);
                if let Some(url) = shared.link_held.lock().unwrap().release() {
                    crate::deeplink::queue(url);
                }
            }
        }
    });
    if let Err(e) = spawned {
        set_status.call(e);
        set_screen.call(Screen::Home);
    }
}

/// The no-PIN "request access" flow: ask the host, which parks the request until the operator
/// approves this device in its console (or web UI), under a cancelable "waiting" screen.
/// Approval saves the target's host as paired, with its MACs, so later connects are silent.
/// Only a link's connect goes on to stream ([`resume`]).
pub(crate) fn request_access(props: &Svc, target: &ConnectRequest) {
    let ctx = &props.ctx;
    // The request holds the host to its fingerprints, so an impostor cannot answer while we wait.
    // A typed host has none and pairs by PIN; the pair page offers a request only with them.
    if target.host.pin().and_then(trust::parse_hex32).is_none() {
        props
            .set_status
            .call(desktop::desktop_pair_no_advert().to_string());
        props.set_screen.call(Screen::Pair);
        return;
    }
    // A fresh cancel flag per request, where the waiting screen's Cancel button reads it.
    let cancel = Arc::new(AtomicBool::new(false));
    *ctx.shared.cancel.lock().unwrap() = Some(cancel.clone());
    *ctx.shared.target.lock().unwrap() = target.clone();
    props.set_status.call(String::new());
    let code = String::new();
    props.set_screen.call(Screen::RequestAccess { code });
    let (ctx, ss, st, svc, target) = (
        ctx.clone(),
        props.set_screen.clone(),
        props.set_status.clone(),
        props.clone(),
        target.clone(),
    );
    std::thread::spawn(move || {
        let device = trust::device_name();
        let asked = Some(cancel.clone());
        let (waiting, left) = (ss.clone(), cancel.clone());
        let held = move |code| {
            if !left.load(Ordering::SeqCst) {
                waiting.call(Screen::RequestAccess { code });
            }
        };
        let (host, me) = (&target.host, &ctx.identity);
        let result = trust::request_access_and_save(host, me, &device, asked, held);
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let paired = match result {
            Ok(paired) => paired,
            // The host takes a PIN from this device: the pair page says so, over its PIN field.
            Err(e) if trust::request_needs_pin(&e) => {
                let said = trust::access_error_message(&e);
                *ctx.shared.pair_said.lock().unwrap() = Some(said);
                ctx.shared.pair_request.store(false, Ordering::SeqCst);
                ss.call(Screen::Pair);
                return;
            }
            Err(e) => {
                st.call(trust::access_error_message(&e));
                ss.call(Screen::Home);
                return;
            }
        };
        // Only a link's connect streams; its dial clears the status line, so a save error
        // goes after it.
        if resume(&ctx, &paired.fp_hex, &ss, &st) {
            if let Err(e) = paired.saved {
                st.call(client::pair_saved_failed(format!("{e:#}")));
            }
            return;
        }
        svc.report(match paired.saved {
            Ok(()) => Ok(client::pair_paired(&target.host.name)),
            Err(e) => Err(client::pair_saved_failed(format!("{e:#}"))),
        });
        ss.call(Screen::Home);
    });
}

/// The Wake-on-LAN "wait until up" flow: the FALLBACK after a failed dial-first attempt
/// ([`initiate`]) to a non-advertising saved host with a MAC. The wait is [`wake_and_wait`]
/// on its own thread under a cancelable "Waking…" screen, and a woken host's connect goes back
/// into the trust gate. A timeout parks the connect on [`wake_parked_page`]; Cancel returns to
/// the host list.
fn wake_and_connect(
    ctx: &Arc<AppCtx>,
    mut connect: Connect,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) {
    // The "Waking…" screen's Cancel trips this flag through the shared slot.
    let cancel = Arc::new(AtomicBool::new(false));
    *ctx.shared.cancel.lock().unwrap() = Some(cancel.clone());
    // The busy page reads the host name from the shared target.
    *ctx.shared.target.lock().unwrap() = connect.request().clone();
    set_status.call(String::new());
    set_screen.call(Screen::Waking);

    let (ctx, ss, st) = (ctx.clone(), set_screen.clone(), set_status.clone());
    std::thread::spawn(move || {
        match wake_and_wait(&connect.request().host, |_| !cancel.load(Ordering::SeqCst)) {
            Woken::At(host) => {
                connect.woken(host);
                gate(&ctx, connect, &ss, &st)
            }
            Woken::TimedOut => {
                *ctx.shared.connect.lock().unwrap() = Some(connect);
                ss.call(Screen::WakeParked)
            }
            // Cancel already returned the UI to the host list.
            Woken::Stopped => {}
        }
    });
}

/// The "Connecting…" screen shown while the session worker handshakes. A join has a Cancel: it
/// can take as long as the invite server and the host's network let it.
pub(crate) fn connecting_page(
    pal: &Palette,
    ctx: &Arc<AppCtx>,
    set_screen: &AsyncSetState<Screen>,
    status: &str,
) -> View {
    let host = ctx.shared.target.lock().unwrap().host.clone();
    let target_name = host.name;
    let headline = if target_name.is_empty() {
        client::dial_connecting().to_string()
    } else {
        client::dial_connecting_to(&target_name)
    };
    let detail = if status.is_empty() {
        client::dial_connecting_detail()
    } else {
        status
    };
    let cancel = (host.invite.is_some()).then(|| cancel_wait(ctx, set_screen));
    busy_page(pal, &headline, detail, cancel.into_iter().collect())
}

/// The join screen's words under its title: who approves, who learns this device's address, and
/// the privacy policy's link. A dialog gives its focus to the first element in its content that can
/// hold it, and to its default button only when there is none. The first line holds it here, so
/// Enter is the dialog's Join; on the link, Enter would open the link.
pub(crate) fn join_body(words: &trust::JoinWords) -> View {
    let mut lines: Vec<View> = vec![
        Border::new()
            .content(text(words.approval).text_wrapping(TextWrapping::Wrap))
            .is_tab_stop(true)
            .automation_name(words.approval)
            .into(),
        text(&words.address)
            .text_wrapping(TextWrapping::Wrap)
            .into(),
    ];
    if let Some(label) = words.privacy_policy {
        let link = HyperlinkButton::new().navigate_uri(trust::PRIVACY_POLICY_URL);
        let link = link.unwrap_or_else(|_| HyperlinkButton::new());
        lines.push(link.content(label).into());
    }
    vstack(lines).spacing(12.0).into()
}

/// A join that did not get in: `msg` says why, and Retry joins once more through the same
/// invite where that can help.
pub(crate) fn not_joined_page(pal: &Palette, svc: &Svc, msg: &str, again: bool) -> View {
    let target = svc.ctx.shared.target.lock().unwrap().clone();
    let title = client::join_failed_title(&target.host.name);
    let mut actions: Vec<View> = Vec::new();
    if again {
        let svc = svc.clone();
        actions.push(
            icon_button("rotate-cw", common::common_retry())
                .style(ButtonStyle::Accent)
                .on_click(move || {
                    let (ss, st) = (&svc.set_screen, &svc.set_status);
                    initiate(&svc.ctx, target.clone(), false, ss, st)
                })
                .into(),
        );
    }
    let ss = svc.set_screen.clone();
    actions.push(
        icon_button("x", common::common_close())
            .on_click(move || ss.call(Screen::Home))
            .into(),
    );
    let actions = hstack(actions)
        .spacing(8.0)
        .horizontal_alignment(HorizontalAlignment::Center);
    notice_page(pal, None, &title, msg, vec![actions.into()])
}

/// The Cancel under a wait the operator or a session child ends: back to the host list, with the
/// request withdrawn and the child ended.
fn cancel_wait(ctx: &Arc<AppCtx>, set_screen: &AsyncSetState<Screen>) -> View {
    let (ctx, ss) = (ctx.clone(), set_screen.clone());
    icon_button("x", common::common_cancel())
        .on_click(move || {
            ctx.shared.end_wait();
            ss.call(Screen::Home);
        })
        .horizontal_alignment(HorizontalAlignment::Center)
        .into()
}

/// First connect to a host that takes new devices: the fingerprint the dial holds it to, to compare
/// with the one the host shows. Trust dials the connect the page holds and pins it; the PIN
/// ceremony is the other way in.
pub(crate) fn trust_page(
    pal: &Palette,
    ctx: &Arc<AppCtx>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) -> View {
    let target = ctx.shared.target.lock().unwrap().clone();
    let address = format!("{}:{}", target.host.addr, target.host.port);
    let fingerprint = text(trust::grouped(&target.host.shown_fp()))
        .font_size(16.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .horizontal_alignment(HorizontalAlignment::Center);
    let trust_btn = {
        let (ctx, ss, st) = (ctx.clone(), set_screen.clone(), set_status.clone());
        icon_button("check", client::trust_accept())
            .style(ButtonStyle::Accent)
            .on_click(move || {
                // `None`: the dial pins the advertised fingerprint.
                let parked = ctx.shared.connect.lock().unwrap().take();
                if let Some(connect) = parked {
                    ask_then_connect(&ctx, connect, None, &ss, &st)
                }
            })
    };
    let pair_btn = {
        let (ctx, ss, target) = (ctx.clone(), set_screen.clone(), target.clone());
        icon_button("arrow-right", client::pair_use_pin()).on_click(move || {
            let parked = ctx.shared.connect.lock().unwrap().take();
            let request = pair::route_offers(&target);
            pair::open(&ctx, target.clone(), parked, request, &ss)
        })
    };
    let cancel_btn = {
        let ss = set_screen.clone();
        icon_button("x", common::common_cancel()).on_click(move || ss.call(Screen::Home))
    };
    let actions = hstack((trust_btn, pair_btn, cancel_btn))
        .spacing(8.0)
        .horizontal_alignment(HorizontalAlignment::Center);
    notice_page(
        pal,
        None,
        client::trust_title(),
        &format!(
            "{}\n\n{}",
            client::trust_first_connection(&address),
            client::trust_explain()
        ),
        vec![fingerprint.into(), actions.into()],
    )
}

/// The "waiting for approval" screen. Its state is whether the code was copied.
pub(crate) struct WaitingPage {
    copied: bool,
}

/// Props for the waiting page: the services, [`Screen::RequestAccess`]'s code, and the status
/// line, which says why a link opened during the wait did nothing.
#[derive(Clone, PartialEq)]
pub(crate) struct WaitingProps {
    pub(crate) svc: Svc,
    pub(crate) code: String,
    pub(crate) status: String,
}

impl Component for WaitingPage {
    type Input = WaitingProps;
    /// The code was copied.
    type Message = ();

    fn create(_props: &WaitingProps, _cx: &ComponentContext<Self>) -> Self {
        WaitingPage { copied: false }
    }

    fn update(&mut self, _copied: (), _cx: &ComponentContext<Self>) {
        self.copied = true;
    }

    fn view(&self, props: &WaitingProps, cx: &mut ViewContext<Self>) -> View {
        waiting_page(props, self.copied, cx.forward())
    }
}

/// The cancelable "waiting for approval" screen: a spinner and guidance while the host's operator
/// decides, and the code that operator sees beside this device, once the host reports it. It is a
/// small check for an operator at hand, and large with a Copy button for one who sent an invite,
/// who has to be sent it. `on_copied` hears that the button put the code on the clipboard.
fn waiting_page(props: &WaitingProps, copied: bool, on_copied: Callback<()>) -> View {
    let svc = &props.svc;
    let (pal, ctx) = (&svc.pal, &svc.ctx);
    let host = ctx.shared.target.lock().unwrap().host.clone();
    let code = Some(props.code.clone()).filter(|c| !c.is_empty());
    let shown = |s: &str, size: f64| {
        text(s)
            .font_size(size)
            .font_weight(FontWeight::SEMI_BOLD)
            .horizontal_alignment(HorizontalAlignment::Center)
    };
    let mut extra: Vec<View> = Vec::new();
    let (headline, detail) = match &host.invite {
        Some(invite) => {
            let words = invite.join_words(&host.name);
            extra.push(
                muted(pal, words.starts_itself)
                    .text_wrapping(TextWrapping::Wrap)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .into(),
            );
            if let Some(code) = code {
                extra.push(
                    shown(&code, 40.0)
                        .is_text_selection_enabled(true)
                        .automation_name(client::pair_device_code(&code))
                        .into(),
                );
                // The status line is on Home, so the button itself says that it copied.
                let label = match copied {
                    true => words.code_copied,
                    false => words.copy_code,
                };
                let copy = icon_button("copy", label).on_click(move || {
                    pf_client_core::clipboard::set_text(&code);
                    on_copied.call(());
                });
                extra.push(
                    copy.style(ButtonStyle::Accent)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .into(),
                );
            }
            (
                client::pair_waiting_for_approval().to_string(),
                words.send_code.to_string(),
            )
        }
        None => {
            extra.extend(code.map(|c| shown(&client::pair_device_code(&c), 16.0).into()));
            let headline = match host.name.is_empty() {
                true => client::pair_waiting_for_approval().to_string(),
                false => desktop::desktop_pair_waiting_for_host(&host.name),
            };
            (headline, client::dial_approve_no_pin(&host.name))
        }
    };
    if !props.status.is_empty() {
        extra.push(
            muted(pal, props.status.as_str())
                .text_wrapping(TextWrapping::Wrap)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        );
    }
    extra.push(cancel_wait(ctx, &svc.set_screen));
    busy_page(pal, &headline, &detail, extra)
}

/// The cancelable "Waking…" screen (Wake-on-LAN wait-until-up flow): a spinner + guidance while the
/// poll loop waits for the woken host to answer, plus a Cancel that returns to the host
/// list and trips the shared cancel flag so the poll loop stops re-sending and tears down.
pub(crate) fn waking_page(
    pal: &Palette,
    ctx: &Arc<AppCtx>,
    set_screen: &AsyncSetState<Screen>,
) -> View {
    let target_name = ctx.shared.target.lock().unwrap().host.name.clone();
    let headline = if target_name.is_empty() {
        desktop::desktop_dial_waking_unnamed().to_string()
    } else {
        client::dial_waking(&target_name)
    };
    let cancel_btn = {
        let (ctx, ss) = (ctx.clone(), set_screen.clone());
        icon_button("x", common::common_cancel())
            .on_click(move || {
                // Return the UI immediately and trip the flag the poll loop is watching so it stops
                // re-sending and exits without touching a screen a later action may already own.
                if let Some(c) = ctx.shared.cancel.lock().unwrap().as_ref() {
                    c.store(true, Ordering::SeqCst);
                }
                ss.call(Screen::Home);
            })
            .horizontal_alignment(HorizontalAlignment::Center)
    };
    busy_page(
        pal,
        &headline,
        &desktop::desktop_dial_wake_sent(&target_name),
        vec![cancel_btn.into()],
    )
}

/// The parked wake: the host didn't come online in budget. Retry is a fresh wake of the
/// connect the page holds; Cancel returns to the host list.
pub(crate) fn wake_parked_page(
    pal: &Palette,
    ctx: &Arc<AppCtx>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
) -> View {
    let target = ctx.shared.target.lock().unwrap().clone();
    let retry_btn = {
        let (ctx, ss, st) = (ctx.clone(), set_screen.clone(), set_status.clone());
        icon_button("rotate-cw", common::common_retry())
            .style(ButtonStyle::Accent)
            .on_click(move || {
                let parked = ctx.shared.connect.lock().unwrap().take();
                if let Some(connect) = parked {
                    wake_and_connect(&ctx, connect, &ss, &st)
                }
            })
    };
    let cancel_btn = {
        let ss = set_screen.clone();
        icon_button("x", common::common_cancel()).on_click(move || ss.call(Screen::Home))
    };
    let actions = hstack((retry_btn, cancel_btn))
        .spacing(8.0)
        .horizontal_alignment(HorizontalAlignment::Center);
    notice_page(
        pal,
        None,
        &wake_parked_line(&target.host.name),
        client::dial_wake_parked_hint(),
        vec![actions.into()],
    )
}
