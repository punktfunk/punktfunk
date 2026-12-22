//! The SPAKE2 PIN pairing screen: the host is armed and displays a 4-digit PIN; proving
//! knowledge of it pins the host's certificate (and registers ours) with no offline-guessable
//! transcript. Also offers the no-PIN "request access" (delegated-approval) alternative where
//! its opener allows one.

use super::connect::{request_access, resume};
use super::style::*;
use super::{AppCtx, AsyncSetState, ConnectRequest, Screen, Svc};
use crate::trust::{self, KnownHosts};
use pf_client_core::orchestrate::{trust_route, Connect};
use pf_l10n::{client, common, desktop};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use windows_reactor::*;

/// Opens the pairing screen on `target`. `connect` goes on once the pairing holds
/// ([`resume`]). `request`: the screen offers a request for access beside the PIN, as the
/// opener's `Gate::Pair` says.
pub(crate) fn open(
    ctx: &AppCtx,
    target: ConnectRequest,
    connect: Option<Connect>,
    request: bool,
    set_screen: &AsyncSetState<Screen>,
) {
    *ctx.shared.target.lock().unwrap() = target;
    *ctx.shared.connect.lock().unwrap() = connect;
    ctx.shared.pair_request.store(request, Ordering::SeqCst);
    *ctx.shared.pair_said.lock().unwrap() = None;
    set_screen.call(Screen::Pair);
}

/// Whether the stored hosts' trust route lets `target`'s pairing offer a request for access.
pub(crate) fn route_offers(target: &ConnectRequest) -> bool {
    let (host, known) = (&target.host, KnownHosts::load());
    let optional = target.pair_optional;
    trust_route(&known, host.asked(), &host.addr, host.port, optional).offers_request(host)
}

/// The pairing screen. Its state is the PIN as typed, which Pair reads at click time; the box
/// is never re-declared, so redraws leave the caret alone.
pub(crate) struct PairPage {
    pin: Rc<RefCell<String>>,
}

impl Component for PairPage {
    type Input = Svc;
    type Message = ();

    fn create(_props: &Svc, _cx: &ComponentContext<Self>) -> Self {
        PairPage { pin: Rc::default() }
    }

    fn view(&self, props: &Svc, _cx: &mut ViewContext<Self>) -> View {
        pair_page(props, &self.pin)
    }
}

fn pair_page(props: &Svc, live_pin: &Rc<RefCell<String>>) -> View {
    let (ctx, pal) = (&props.ctx, &props.pal);
    let set_screen = &props.set_screen;
    let set_status = &props.set_status;
    let target = ctx.shared.target.lock().unwrap().clone();

    let pair_btn = {
        let (ctx2, ss, st, svc, live, target2) = (
            ctx.clone(),
            set_screen.clone(),
            set_status.clone(),
            props.clone(),
            live_pin.clone(),
            target.clone(),
        );
        icon_button("check", client::pair_action())
            .style(ButtonStyle::Accent)
            .on_click(move || {
                let pin = live.borrow().trim().to_string();
                let (ctx3, ss, st, svc, target3) = (
                    ctx2.clone(),
                    ss.clone(),
                    st.clone(),
                    svc.clone(),
                    target2.clone(),
                );
                let generation = ctx3.shared.pair_gen.fetch_add(1, Ordering::SeqCst) + 1;
                std::thread::spawn(move || {
                    let current = || ctx3.shared.pair_gen.load(Ordering::SeqCst) == generation;
                    let at = trust::listed_at(&KnownHosts::load(), &target3.host);
                    match trust::pair_and_save(&at, &ctx3.identity, &pin, &trust::device_name()) {
                        Ok(paired) => {
                            if !current() {
                                return;
                            }
                            // Only a link's connect streams; elsewhere the saved host's
                            // Connect dials it. Its dial clears the status line, so a save
                            // error goes after it.
                            if resume(&ctx3, &paired.fp_hex, &ss, &st) {
                                if let Err(e) = paired.saved {
                                    st.call(client::pair_saved_failed(format!("{e:#}")));
                                }
                                return;
                            }
                            svc.report(match paired.saved {
                                Ok(()) => Ok(client::pair_paired(&target3.host.name)),
                                Err(e) => Err(client::pair_saved_failed(format!("{e:#}"))),
                            });
                            ss.call(Screen::Home);
                        }
                        Err(e) => {
                            if !current() {
                                return;
                            }
                            // Cause-specific: wrong PIN vs pairing-not-armed vs unreachable —
                            // never blame the PIN for a dead network path (shared wording).
                            st.call(trust::pair_error_message(&e));
                            ss.call(Screen::Home);
                        }
                    }
                });
            })
    };
    let cancel_btn = {
        let (ss, ctx2) = (set_screen.clone(), ctx.clone());
        icon_button("x", common::common_cancel()).on_click(move || {
            ctx2.shared.pair_gen.fetch_add(1, Ordering::SeqCst);
            ss.call(Screen::Home);
        })
    };
    // The no-PIN alternative offered alongside the PIN ceremony: open an identified connect that
    // the host parks until the operator approves this device in its console (delegated approval).
    let request_btn = {
        let (svc, target2) = (props.clone(), target.clone());
        icon_button("send", client::pair_request_access())
            .on_click(move || request_access(&svc, &target2))
            .horizontal_alignment(HorizontalAlignment::Stretch)
    };

    let said = ctx.shared.pair_said.lock().unwrap().clone();
    let live = live_pin.clone();
    let mut rows: Vec<View> = vec![
        Grid::new()
            .children((
                // The request holds no OS chain, so the pairing card keeps the monogram.
                host_tile(pal, &target.host.name, "", Tile::Lit, 44.0)
                    .grid_column(0)
                    .vertical_alignment(VerticalAlignment::Center),
                vstack((
                    text(client::pair_title(&target.host.name))
                        .font_size(20.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    muted(pal, format!("{}:{}", target.host.addr, target.host.port))
                        .font_size(12.0),
                ))
                .spacing(2.0)
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(edges(12.0, 0.0, 0.0, 0.0)),
            ))
            .columns([GridLength::Auto, GridLength::STAR])
            .into(),
        InfoBar::new()
            .title(desktop::desktop_pair_arm_title())
            .message(said.unwrap_or_else(|| client::pair_intro_pin_only().to_string()))
            .severity(InfoBarSeverity::Informational)
            .is_open(true)
            .is_closable(false)
            .into(),
        TextBox::new()
            .placeholder_text(client::pair_pin())
            .on_text_changed(move |s: Rc<str>| *live.borrow_mut() = s.to_string())
            .into(),
        hstack((pair_btn, cancel_btn)).spacing(8.0).into(),
    ];
    // The opener decides whether a request may go out ([`open`]).
    if ctx.shared.pair_request.load(Ordering::SeqCst) {
        rows.push(
            muted(pal, client::pair_no_pin_hint())
                .font_size(12.0)
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
        rows.push(request_btn.into());
    }
    let content = card(vstack(rows).spacing(16.0))
        .max_width(480.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .margin(edges(0.0, 60.0, 0.0, 0.0));

    page(vec![content.into()])
}
