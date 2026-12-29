//! The profile picker (`design/profiles-and-seats.md` §10): who plays on a paired host, asked
//! before a connect and from a host card's "Switch profile…". The step is
//! `pf_client_core::profiles::ask`; this file runs the fetch and draws the sheet.
//!
//! The sheet is a [`sheet`] overlay like the Add host sheet, at root, so a worker thread can
//! raise it over any screen. A profile whose seat is starting gets a second sheet of the same
//! frame, [`SeatWait`].

use super::style::*;
use super::{unlock, AppCtx, AsyncSetState, ConnectRequest, Screen};
use pf_client_core::library::HostApi;
use pf_client_core::orchestrate::{Connect, HostTarget};
use pf_client_core::profiles::{self, Ask, ListedProfile, ProfilePick, Relisted, SeatGate};
use pf_client_core::trust::KnownHost;
use pf_fluent::Palette;
use pf_l10n::{client, common};
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_reactor::*;

/// How long a picker waits for its pictures. One that lands later is there next time.
const PICTURES_CUTOFF: Duration = Duration::from_secs(1);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Profile pictures read this run, by URL, as [`super::picture::held`] squares.
#[derive(Default)]
pub(crate) struct Pictures {
    held: HashMap<String, EncodedImage>,
    /// Asked for by a host card. One that failed waits for a picker or the next launch.
    asked: HashSet<String>,
}

/// Reads the picture at `url` into [`Pictures`] as a [`super::picture::held`] square, and says
/// how many are held then. Blocks.
fn read_picture(ctx: &AppCtx, api: &HostApi, url: &str) -> Option<u64> {
    let held = super::picture::held(&profiles::fetch_avatar(api, url)?)?;
    let mut pictures = ctx.shared.pictures.lock().unwrap();
    pictures.held.insert(url.to_string(), held);
    Some(pictures.held.len() as u64)
}

/// The picture of `k`'s saved pick, when this run holds it. The first ask reads it off the UI
/// thread, then runs `redraw` with a count that grows with each picture held.
pub(crate) fn card_picture(
    ctx: &Arc<AppCtx>,
    k: &pf_client_core::trust::KnownHost,
    redraw: impl FnOnce(u64) + Send + 'static,
) -> Option<EncodedImage> {
    let url = k.profile.as_ref()?.avatar.clone()?;
    let mut pictures = ctx.shared.pictures.lock().unwrap();
    if let Some(held) = pictures.held.get(&url) {
        return Some(held.clone());
    }
    if pictures.asked.insert(url.clone()) {
        let (worker, api) = (ctx.clone(), HostTarget::from(k).api(&ctx.identity));
        let _ = std::thread::Builder::new()
            .name("pf-picture".into())
            .spawn(move || {
                if let Some(held) = read_picture(&worker, &api, &url) {
                    redraw(held);
                }
            });
    }
    None
}

/// The pictures `listed` names, as far as [`PICTURES_CUTOFF`] allows. Blocks.
fn picker_pictures(
    ctx: &Arc<AppCtx>,
    target: &ConnectRequest,
    listed: Option<&[ListedProfile]>,
) -> HashMap<String, EncodedImage> {
    let rows = listed.into_iter().flatten();
    let urls: Vec<String> = rows.filter_map(|p| p.avatar.clone()).collect();
    let (read, finished) = std::sync::mpsc::channel();
    let (worker, api, wanted) = (ctx.clone(), target.host.api(&ctx.identity), urls.clone());
    let _ = std::thread::Builder::new()
        .name("pf-pictures".into())
        .spawn(move || {
            for url in &wanted {
                read_picture(&worker, &api, url);
            }
            let _ = read.send(());
        });
    let _ = finished.recv_timeout(PICTURES_CUTOFF);
    let pictures = ctx.shared.pictures.lock().unwrap();
    let held = |url: String| Some((url.clone(), pictures.held.get(&url)?.clone()));
    urls.into_iter().filter_map(held).collect()
}

/// What a pick does: saves it, then connects (or just closes, for "Switch profile…").
type OnPick = Arc<Mutex<Option<Box<dyn FnOnce(ProfilePick) + Send>>>>;

/// One open picker. Root state, so equality is the ask's identity.
#[derive(Clone)]
pub(crate) struct PickerAsk {
    id: u64,
    host: String,
    /// `None`: the list didn't load.
    listed: Option<Arc<Vec<ListedProfile>>>,
    pictures: Arc<HashMap<String, EncodedImage>>,
    saved: Option<ProfilePick>,
    gone: Option<String>,
    on_pick: OnPick,
    /// A connect waiting on the pick returns to the host list when the picker is cancelled.
    cancel_to: Option<AsyncSetState<Screen>>,
}

impl PartialEq for PickerAsk {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl PickerAsk {
    /// Reads the rows' pictures first, so a worker thread calls this. Blocks.
    fn new(
        ctx: &Arc<AppCtx>,
        target: &ConnectRequest,
        listed: Option<Vec<ListedProfile>>,
        saved: Option<ProfilePick>,
        gone: Option<String>,
        on_pick: impl FnOnce(ProfilePick) + Send + 'static,
        cancel_to: Option<AsyncSetState<Screen>>,
    ) -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            host: target.host.name.clone(),
            pictures: Arc::new(picker_pictures(ctx, target, listed.as_deref())),
            listed: listed.map(Arc::new),
            saved,
            gone,
            on_pick: Arc::new(Mutex::new(Some(Box::new(on_pick)))),
            cancel_to,
        }
    }

    /// Close without a pick: a connect waiting on it returns to the host list.
    pub(crate) fn abandon(&self) {
        if let Some(back) = &self.cancel_to {
            back.call(Screen::Home);
        }
    }
}

/// A profile's seat coming up. Root state, so each new line re-renders the sheet.
#[derive(Clone)]
pub(crate) struct SeatWait {
    title: String,
    detail: Option<String>,
    /// Cancel sets it; the poll stops and nothing dials.
    cancel: Arc<AtomicBool>,
    /// Cancel returns to the host list.
    back: AsyncSetState<Screen>,
}

impl PartialEq for SeatWait {
    fn eq(&self, other: &Self) -> bool {
        self.title == other.title
            && self.detail == other.detail
            && Arc::ptr_eq(&self.cancel, &other.cancel)
    }
}

impl SeatWait {
    /// Give up the wait: the poll stops, nothing dials, and the shell returns to the host list.
    pub(crate) fn abandon(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.back.call(Screen::Home);
    }
}

/// Writes `pick` as `host`'s saved profile ([`profiles::save_pick`]). A failure is only logged:
/// it lands mid-connect, where the status line belongs to the connect, and a lost pick only
/// means the picker asks again.
pub(crate) fn save_pick(host: &HostTarget, pick: Option<ProfilePick>) {
    if let Err(e) = profiles::save_pick(host, pick) {
        tracing::warn!(error = %format!("{e:#}"), "saving the profile pick");
    }
}

/// The host's list within [`profiles::ASK_BUDGET`]. `None`: it failed or came late.
fn fetch(
    ctx: &AppCtx,
    target: &ConnectRequest,
    pin: Option<[u8; 32]>,
) -> Option<Option<Vec<ListedProfile>>> {
    let mgmt = target
        .host
        .mgmt_port
        .unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
    let (addr, port, budget) = (&target.host.addr, target.host.port, profiles::ASK_BUDGET);
    profiles::fetch_within(addr, mgmt, port, &ctx.identity, pin, budget)
}

fn open(ctx: &AppCtx, ask: PickerAsk) {
    if let Some(set) = ctx.shared.set_picker.lock().unwrap().as_ref() {
        set.call(Some(ask));
    }
}

/// The host's list again, for profile `id` it just refused ([`profiles::relist`]). Blocks; run
/// it off the UI thread.
pub(crate) fn relisted(
    ctx: &AppCtx,
    target: &ConnectRequest,
    pin: Option<[u8; 32]>,
    id: &str,
) -> Relisted {
    profiles::relist(id, || fetch(ctx, target, pin))
}

/// A settled profile's seat decides what the connect does (§9.2): a seat that plays goes
/// through the unlock gate to `go`, a stopped or starting seat gets the waiting sheet first,
/// and one that can't play says why and stops. `row` is the profile's row in the list it came
/// from; without one the connect dials. Only a dial runs on the calling thread, so the
/// picker's click may call this.
pub(crate) fn seat_then(
    ctx: &Arc<AppCtx>,
    pin: Option<[u8; 32]>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
    row: Option<ListedProfile>,
    connect: Connect,
    go: impl FnOnce(Connect, Option<ProfileUnlock>) + Send + 'static,
) {
    let Some(row) = row else {
        return go(connect, None);
    };
    let target = connect.request().clone();
    let question = connect.take_over_question(&row);
    let set_question = ctx.shared.set_take_over.lock().unwrap().clone();
    if let (Some(body), Some(set)) = (question, set_question) {
        let (ctx, ss, st) = (ctx.clone(), set_screen.clone(), set_status.clone());
        let take = move || {
            let mut connect = connect;
            connect.take_over();
            seat_then(&ctx, pin, &ss, &st, Some(row), connect, go)
        };
        return set.call(Some(TakeOverAsk::new(body, take, set_screen.clone())));
    }
    let go = move |unlock| go(connect, unlock);
    match profiles::seat_gate(&row) {
        SeatGate::Dial => return unlock::before_dial(ctx, target, pin, row, set_screen, go),
        SeatGate::Refuse(line) => {
            set_status.call(line);
            set_screen.call(Screen::Home);
            return;
        }
        SeatGate::Wake | SeatGate::Wait { .. } => {}
    }
    let Some(set_seat) = ctx.shared.set_seat.lock().unwrap().clone() else {
        return unlock::before_dial(ctx, target, pin, row, set_screen, go);
    };
    let (ctx, set_screen, set_status) = (ctx.clone(), set_screen.clone(), set_status.clone());
    let _ = std::thread::Builder::new()
        .name("pf-seat".into())
        .spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let title = profiles::waking_line(&row.display_name);
            // A request in flight when Cancel lands finishes into nothing: Cancel has already
            // closed the sheet and gone back to the host list.
            let show = |detail: Option<String>| {
                if !cancel.load(Ordering::SeqCst) {
                    set_seat.call(Some(SeatWait {
                        title: title.clone(),
                        detail,
                        cancel: cancel.clone(),
                        back: set_screen.clone(),
                    }));
                }
            };
            let stop = |line: String| {
                if !cancel.load(Ordering::SeqCst) {
                    set_seat.call(None);
                    set_status.call(line);
                    set_screen.call(Screen::Home);
                }
            };
            let mgmt = target
                .host
                .mgmt_port
                .unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
            show(None);
            let mut go = Some(go);
            let mut dial = |row: ListedProfile| {
                if let Some(go) = go.take().filter(|_| !cancel.load(Ordering::SeqCst)) {
                    set_seat.call(None);
                    unlock::before_dial(&ctx, target.clone(), pin, row, &set_screen, go);
                }
            };
            // `true` keeps the watch going: the seat is still coming up.
            let each = |polled: std::result::Result<ListedProfile, String>| {
                let gate = polled.map(|r| (profiles::seat_gate(&r), r));
                let waiting = matches!(gate, Ok((SeatGate::Wait { .. } | SeatGate::Wake, _)));
                match gate {
                    Ok((SeatGate::Wait { detail }, _)) => show(detail),
                    Ok((SeatGate::Wake, _)) => show(None),
                    Ok((SeatGate::Dial, row)) => dial(row),
                    Ok((SeatGate::Refuse(line), _)) | Err(line) => stop(line),
                }
                waiting
            };
            profiles::watch_seat(
                &target.host.addr,
                mgmt,
                target.host.port,
                &ctx.identity,
                pin,
                &row,
                &cancel,
                each,
            );
        });
}

/// What a yes runs, once.
type Take = Box<dyn FnOnce() + Send>;

/// The question "Play on this device instead?", while it is up.
#[derive(Clone)]
pub(crate) struct TakeOverAsk {
    id: u64,
    body: String,
    take: Arc<Mutex<Option<Take>>>,
    back: AsyncSetState<Screen>,
}

impl PartialEq for TakeOverAsk {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl TakeOverAsk {
    fn new(
        body: String,
        take: impl FnOnce() + Send + 'static,
        back: AsyncSetState<Screen>,
    ) -> TakeOverAsk {
        TakeOverAsk {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            body,
            take: Arc::new(Mutex::new(Some(Box::new(take)))),
            back,
        }
    }
}

/// The question's dialog, in its own root slot. Cancel is its default, and it dials nothing.
pub(crate) fn take_over_slot(
    ask: &Option<TakeOverAsk>,
    set_ask: &AsyncSetState<Option<TakeOverAsk>>,
) -> View {
    let (pending, set) = (ask.clone(), set_ask.clone());
    Border::new().content_dialog(
        ContentDialog::new()
            .title(client::profile_take_over_title())
            .content(ask.as_ref().map(|a| a.body.clone()).unwrap_or_default())
            .primary_button_text(client::profile_take_over_confirm())
            .close_button_text(common::common_cancel())
            .default_button(ContentDialogButton::Close)
            .is_open(ask.is_some())
            .on_closed(move |r: ContentDialogResult| {
                set.call(None);
                let Some(a) = &pending else { return };
                let take = a.take.lock().unwrap().take();
                match take.filter(|_| r == ContentDialogResult::Primary) {
                    Some(take) => take(),
                    None => a.back.call(Screen::Home),
                }
            }),
    )
}

/// Before a connect to `record`'s host: ask who plays ([`profiles::ask`]), then `go(connect,
/// profile id, unlock)` once that profile's seat and unlock allow it. Runs off the UI thread. The decision's
/// saved pick is written first; the picker then saves the player's pick.
pub(crate) fn then_connect(
    ctx: &Arc<AppCtx>,
    record: Option<KnownHost>,
    pin: Option<[u8; 32]>,
    set_screen: &AsyncSetState<Screen>,
    set_status: &AsyncSetState<String>,
    connect: Connect,
    go: impl FnOnce(Connect, Option<String>, Option<ProfileUnlock>) + Send + 'static,
) {
    set_screen.call(Screen::Connecting);
    let target = connect.request().clone();
    let (ctx, set_screen, set_status) = (ctx.clone(), set_screen.clone(), set_status.clone());
    let _ = std::thread::Builder::new()
        .name("pf-profiles".into())
        .spawn(move || {
            let saved = record.as_ref().and_then(|h| h.profile.clone());
            let link = target.profile.as_deref();
            let (ask, remember) =
                profiles::ask(record.as_ref(), link, || fetch(&ctx, &target, pin));
            // The decision's saved pick, whichever way it goes: a pick the host no longer
            // lists is dropped as the picker opens.
            if remember != saved {
                save_pick(&target.host, remember);
            }
            let (listed, gone) = match ask {
                Ask::Dial { send, row } => {
                    let go = move |connect, unlock| go(connect, send, unlock);
                    let (ss, st) = (&set_screen, &set_status);
                    return seat_then(&ctx, pin, ss, st, row, connect, go);
                }
                Ask::Pick { listed, gone } => (listed, gone),
            };
            let rows = listed.clone();
            let (ctx2, t, ss, st) = (
                ctx.clone(),
                target.clone(),
                set_screen.clone(),
                set_status.clone(),
            );
            let on_pick = move |p: ProfilePick| {
                save_pick(&t.host, Some(p.clone()));
                let row = rows.into_iter().find(|r| r.id == p.id);
                let go = move |connect, unlock| go(connect, Some(p.id), unlock);
                seat_then(&ctx2, pin, &ss, &st, row, connect, go);
            };
            let (listed, cancel_to) = (Some(listed), Some(set_screen));
            let ask = PickerAsk::new(&ctx, &target, listed, saved, gone, on_pick, cancel_to);
            open(&ctx, ask);
        });
}

/// A host card's "Switch profile…": fetch, then the picker. A pick saves and doesn't connect;
/// `done` runs after it so the card can redraw.
pub(crate) fn switch(
    ctx: &Arc<AppCtx>,
    target: ConnectRequest,
    saved: Option<ProfilePick>,
    pin: Option<[u8; 32]>,
    done: impl FnOnce() + Send + 'static,
) {
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name("pf-profiles".into())
        .spawn(move || {
            // A box that lists nothing (404) reads as an empty list; a failed fetch as an error.
            let listed = fetch(&ctx, &target, pin).map(Option::unwrap_or_default);
            let host = target.host.clone();
            let on_pick = move |p: ProfilePick| {
                save_pick(&host, Some(p));
                done();
            };
            open(
                &ctx,
                PickerAsk::new(&ctx, &target, listed, saved, None, on_pick, None),
            );
        });
}

/// What a card's tap or button does: close the sheet, then hand the pick on once.
fn chooser(
    set_picker: &AsyncSetState<Option<PickerAsk>>,
    on_pick: &OnPick,
    pick: ProfilePick,
) -> impl Fn() + Clone + 'static {
    let (set, on_pick) = (set_picker.clone(), on_pick.clone());
    move || {
        set.call(None);
        if let Some(f) = on_pick.lock().unwrap().take() {
            f(pick.clone());
        }
    }
}

/// One profile: its circle (tap), its name as the focusable button (keyboard, pad), and the
/// seat's note. The saved pick is ringed.
fn profile_card(
    pal: &Palette,
    p: &ListedProfile,
    picture: Option<EncodedImage>,
    saved: bool,
    go: impl Fn() + Clone + 'static,
) -> View {
    let fill = p.accent.as_deref().and_then(super::settings::hex_color);
    let mut ring = Border::new()
        .content(profile_face(pal, &p.display_name, picture, 60.0, fill))
        .border_thickness(uniform(3.0))
        .corner_radius(33.0)
        .horizontal_alignment(HorizontalAlignment::Center);
    if saved {
        ring = ring.border_brush(ThemeBrush::Accent);
    }
    let click = go.clone();
    let mut parts: Vec<View> = vec![
        on_tap(ring, go).into(),
        button(p.display_name.as_str())
            .style(ButtonStyle::Subtle)
            .on_click(click)
            .horizontal_alignment(HorizontalAlignment::Center)
            .into(),
    ];
    for line in p.note().into_iter().chain(profiles::takeover(p).last_used) {
        parts.push(
            muted(pal, line)
                .font_size(12.0)
                .text_wrapping(TextWrapping::Wrap)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into(),
        );
    }
    vstack(parts).spacing(6.0).into()
}

fn quiet(pal: &Palette, line: String) -> View {
    muted(pal, line)
        .font_size(13.0)
        .text_wrapping(TextWrapping::Wrap)
        .into()
}

/// The seat wait overlay, in its own root slot: the line, the host's detail and Cancel.
/// `progress` is the sheet's entrance (0 → 1).
pub(crate) fn seat_slot(
    pal: &Palette,
    wait: &Option<SeatWait>,
    set_seat: &AsyncSetState<Option<SeatWait>>,
    progress: f64,
) -> View {
    let Some(w) = wait else {
        return Border::new().into();
    };
    let mut body: Vec<View> = vec![
        ProgressRing::new()
            .is_indeterminate(true)
            .width(32.0)
            .height(32.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .into(),
        sheet_title(&w.title),
    ];
    if let Some(detail) = &w.detail {
        body.push(quiet(pal, detail.clone()));
    }
    let cancel = {
        let (set, w) = (set_seat.clone(), w.clone());
        move || {
            set.call(None);
            w.abandon();
        }
    };
    let click = cancel.clone();
    body.push(sheet_actions(vec![button(common::common_cancel())
        .on_click(click)
        .into()]));
    sheet(pal, vstack(body).spacing(14.0), 640.0, progress, cancel)
}

/// The picker overlay, in its own root slot. `progress` is the sheet's entrance (0 → 1).
pub(crate) fn picker_slot(
    pal: &Palette,
    ask: &Option<PickerAsk>,
    set_picker: &AsyncSetState<Option<PickerAsk>>,
    progress: f64,
) -> View {
    let Some(a) = ask else {
        return Border::new().into();
    };
    let mut body: Vec<View> = vec![sheet_title(&client::profile_title(&a.host))];
    if let Some(gone) = &a.gone {
        body.push(quiet(pal, client::profile_gone(gone)));
    }
    let mut close_label = common::common_cancel();
    match a.listed.as_deref() {
        None => {
            body.push(quiet(pal, client::profile_load_failed().into()));
            close_label = common::common_close();
        }
        Some(l) if l.is_empty() => {
            body.push(quiet(pal, client::profile_none().into()));
            close_label = common::common_close();
        }
        Some(l) => {
            // The saved pick leads; the sort is stable, so the host's order holds after it.
            let is_saved = |p: &ListedProfile| a.saved.as_ref().is_some_and(|s| s.id == p.id);
            let mut rows: Vec<&ListedProfile> = l.iter().collect();
            rows.sort_by_key(|p| !is_saved(p));
            let cards: Vec<View> = rows
                .iter()
                .map(|p| {
                    let go = chooser(set_picker, &a.on_pick, p.pick());
                    let picture = p.avatar.as_ref().and_then(|u| a.pictures.get(u));
                    profile_card(pal, p, picture.cloned(), is_saved(p), go)
                })
                .collect();
            body.push(tile_grid(cards, l.len().clamp(1, 4), 12.0));
        }
    }
    let cancel = {
        let (set, a) = (set_picker.clone(), a.clone());
        move || {
            set.call(None);
            a.abandon();
        }
    };
    let click = cancel.clone();
    body.push(sheet_actions(vec![button(close_label)
        .on_click(click)
        .into()]));
    sheet(pal, vstack(body).spacing(14.0), 640.0, progress, cancel)
}
