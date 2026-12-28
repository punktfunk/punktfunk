//! Modal overlays: connecting, waking, toast, full-screen takeover.

use crate::anim::{approach, springs};
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::theme::fade;

use super::{Connect, Launching, Shell, Takeover};
use crate::model::{PadSessionPhase, PadSessionStatus, SpeedPhase, SpeedStatus};
use crate::view::shell;
use crate::view::shell::hold::{Hold, Poster};
use crate::view::shell::speed::{mbps, SpeedPage};
use pf_client_core::menu_nav::MenuEvent;
use pf_client_core::trust::JoinWords;

/// A takeover's card: its fade, its words and its legend. Connect, wake and the speed test
/// share one full-screen shape; the launch hold paints its own around these.
pub(crate) struct Card {
    /// How far the field is up, 0 → 1. A card the service raised is up at once.
    pub(crate) appear: f64,
    /// A spinner over the title. The launch hold draws its own beside its body.
    pub(crate) spinner: bool,
    pub(crate) title: String,
    /// Under the title; on the launch hold, the word beside its spinner.
    pub(crate) body: String,
    pub(crate) keys: Vec<Hint>,
    /// The speed test's own card, over its chart.
    pub(crate) chart: bool,
    /// What a press on the card away from its legend sends.
    pub(crate) tap: Option<MenuEvent>,
}

impl Shell {
    /// The card in front, and the takeover that owns the input under it. A phase with no
    /// card of its own (an ask before its card is due, a title playing here with the console
    /// let go) shows the card the wake or the speed test raised.
    pub(crate) fn card(&self) -> Option<(Takeover, Card)> {
        let owner = self.takeover()?;
        let cancel = || Hint::new(HintKey::Back, pf_l10n::common::common_cancel());
        let own = match &self.connect {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => {
                let (title, body) = if let Some(line) = &c.starting {
                    (line.clone(), String::new())
                } else if c.approval {
                    let mut body = match &c.title {
                        // A friend can't open the host's console, so they send the code.
                        _ if self.joins() => JoinWords::wait().join("\n"),
                        Some(host) => pf_l10n::client::dial_approve_no_pin(host),
                        None => pf_l10n::console::console_dial_approve_no_pin_unnamed().into(),
                    };
                    // The last line: the host's console shows the same code.
                    if let Some(code) = &self.device.code {
                        body.push('\n');
                        body.push_str(&pf_l10n::client::pair_device_code(code));
                    }
                    (pf_l10n::client::pair_waiting_for_approval().into(), body)
                } else {
                    let title = match &c.title {
                        Some(host) => pf_l10n::client::dial_connecting_to(host),
                        None => pf_l10n::client::dial_connecting().into(),
                    };
                    let detail = self.start.clone();
                    (
                        title,
                        detail.unwrap_or_else(|| pf_l10n::client::dial_connecting_detail().into()),
                    )
                };
                Some(Card {
                    appear: c.appear,
                    spinner: true,
                    title,
                    body,
                    keys: vec![cancel()],
                    chart: false,
                    tap: None,
                })
            }
            Connect::SeatWait(sw) => Some(Card {
                appear: sw.appear,
                spinner: true,
                title: pf_client_core::profiles::waking_line(&sw.name),
                body: sw.detail.clone().unwrap_or_default(),
                keys: vec![cancel()],
                chart: false,
                tap: None,
            }),
            Connect::PlayingHere(p) if p.card => Some(Card {
                appear: 1.0,
                spinner: false,
                title: pf_l10n::client::lib_hold_playing_here().into(),
                body: p.hold.title.clone(),
                keys: vec![Hint::new(HintKey::Confirm, pf_l10n::client::lib_end_game())],
                chart: false,
                tap: None,
            }),
            Connect::Launching(l) => Some(hold_card(l, self.start.as_deref())),
            _ => None,
        };
        Some((owner, own.or_else(|| self.raised_card())?))
    }

    /// The card the wake, the speed test or the pad session raised, in the order
    /// [`Self::takeover`] gives them. The service drives each: it is up at once, with no
    /// fade-in.
    fn raised_card(&self) -> Option<Card> {
        let cancel = || Hint::new(HintKey::Back, pf_l10n::common::common_cancel());
        let card = |spinner, title, body, keys| Card {
            appear: 1.0,
            spinner,
            title,
            body,
            keys,
            chart: false,
            tap: None,
        };
        if let Some(wk) = self.wake.card() {
            return Some(if wk.timed_out {
                card(
                    false,
                    pf_l10n::client::dial_wake_parked(&wk.name),
                    pf_l10n::client::dial_wake_parked_hint().into(),
                    vec![
                        Hint::new(HintKey::Confirm, pf_l10n::common::common_retry()),
                        cancel(),
                    ],
                )
            } else {
                card(
                    true,
                    pf_l10n::client::dial_waking(&wk.name),
                    pf_l10n::client::dial_waking_progress(wk.seconds),
                    // Wake-only offers "Stop waiting"; wake-then-connect is "Cancel".
                    vec![if wk.then_connect {
                        cancel()
                    } else {
                        Hint::new(HintKey::Back, pf_l10n::client::dial_stop_waiting())
                    }],
                )
            });
        }
        let Some(sp) = self.speed.as_ref() else {
            return self.pad_session.as_ref().map(|p| self.controller_card(p));
        };
        let close = Hint::new(HintKey::Back, pf_l10n::common::common_close());
        let testing = || pf_l10n::console::console_speedtest_testing(&sp.name);
        let mut c = match &sp.phase {
            SpeedPhase::Connecting => card(
                true,
                testing(),
                pf_l10n::client::speedtest_connecting().into(),
                vec![cancel()],
            ),
            SpeedPhase::Measuring | SpeedPhase::Progress { .. } => card(
                false,
                testing(),
                pf_l10n::client::speedtest_measuring_body().into(),
                vec![cancel()],
            ),
            SpeedPhase::Failed(why) => card(
                false,
                pf_l10n::client::speedtest_failed_title(&sp.name),
                why.clone(),
                vec![close],
            ),
            SpeedPhase::Done {
                throughput_kbps,
                wall,
                clean,
                recommended_kbps,
                findings,
            } => {
                let measured = speed_headline(*throughput_kbps, *wall, clean.as_ref());
                let mut lines: Vec<String> = findings.iter().map(finding_text).collect();
                let mut hints = Vec::new();
                match self.speed_pinned_by(&sp.key) {
                    // Read-only: the default is not the layer this host streams at.
                    Some(name) => {
                        lines.push(pf_l10n::console::console_speedtest_preset_sets_body(name))
                    }
                    None => {
                        lines.push(pf_l10n::client::speedtest_recommended_body(mbps(
                            *recommended_kbps,
                        )));
                        hints.push(Hint::new(
                            HintKey::Confirm,
                            pf_l10n::client::speedtest_set_default(),
                        ));
                    }
                }
                hints.push(close);
                card(false, measured, lines.join("\n"), hints)
            }
        };
        c.chart = charts(sp);
        Some(c)
    }

    /// The pad session's card: the connect card's words while it dials, then that this device
    /// is a controller and how a controller leaves. Live, the pads play on the host, so the
    /// legend names keys only for a keyboard or a remote: a pad's buttons are the game's. Where
    /// the host's sound is offered, a press anywhere on the card turns it on or off.
    fn controller_card(&self, p: &PadSessionStatus) -> Card {
        use pf_l10n::{client, common};
        let back = |label: &str| vec![Hint::new(HintKey::Back, label)];
        let mut tap = None;
        let (spinner, title, body, keys) = match &p.phase {
            PadSessionPhase::Connecting => (
                true,
                client::dial_connecting_to(&p.name),
                client::dial_connecting_detail().into(),
                back(common::common_cancel()),
            ),
            PadSessionPhase::AwaitingApproval => {
                let mut body = client::dial_approve_no_pin(&p.name);
                if let Some(code) = &self.device.code {
                    body.push('\n');
                    body.push_str(&client::pair_device_code(code));
                }
                let title = client::pair_waiting_for_approval().into();
                (true, title, body, back(common::common_cancel()))
            }
            PadSessionPhase::Live { leave } => {
                let mut keys = back(common::common_disconnect());
                let mut lines: Vec<String> = leave.iter().cloned().collect();
                if let Some(on) = p.sound {
                    let (line, turn) = match on {
                        true => (
                            client::controller_sound_on_press(&p.name),
                            client::controller_sound_turn_off(),
                        ),
                        false => (
                            client::controller_sound_off_press(&p.name),
                            client::controller_sound_turn_on(),
                        ),
                    };
                    lines.push(line);
                    keys.insert(0, Hint::new(HintKey::Confirm, turn));
                    tap = Some(MenuEvent::Confirm);
                }
                if !matches!(self.glyphs, GlyphStyle::Keyboard | GlyphStyle::Remote) {
                    keys.clear();
                }
                let title = client::controller_connected(&p.name);
                (false, title, lines.join("\n"), keys)
            }
        };
        Card {
            appear: 1.0,
            spinner,
            title,
            body,
            keys,
            chart: false,
            tap,
        }
    }

    /// How far what stands in the foot band has left it for a toast, 0–1: the hint bar, or on
    /// a remote the screen's pinned foot. It leaves before the toast lands and comes back once
    /// the toast has gone ([`Self::toast_landed`]).
    pub(in crate::shell) fn toast_on_bar(&self, t: f64) -> f64 {
        match &self.toast {
            Some(toast) => {
                let (age, fade) = (t - toast.at, self.bar_fade());
                match fade > 0.0 {
                    true => (age.min(fade::NOTICE_LIFE - age) / fade).clamp(0.0, 1.0),
                    false => 1.0,
                }
            }
            _ => 0.0,
        }
    }

    /// How much of a toast in the bar's band may show, 0–1: none until the bar has left, and
    /// none again before it comes back, so the two never cross. One frame swaps them under
    /// Reduce Motion.
    pub(in crate::shell) fn toast_landed(&self, t: f64) -> f64 {
        let (Some(toast), fade) = (&self.toast, self.bar_fade()) else {
            return 0.0;
        };
        let age = t - toast.at;
        match fade > 0.0 {
            true => ((age - fade).min(fade::NOTICE_LIFE - fade - age) / fade).clamp(0.0, 1.0),
            false => 1.0,
        }
    }

    /// How long the hint bar takes to leave or come back for a toast, seconds.
    fn bar_fade(&self) -> f64 {
        match self.ui.reduce_motion {
            true => 0.0,
            false => fade::APPEAR,
        }
    }

    /// Takes the takeover that is up a step of `dt` seconds on: the card comes, a launch hold's cover
    /// flies to its place, and the speed test's chart follows what was measured.
    pub(in crate::shell) fn step_cards(&mut self, dt: f64) {
        match &mut self.connect {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => {
                c.appear = approach(c.appear, 1.0, dt, fade::APPEAR);
            }
            Connect::SeatWait(sw) => sw.appear = approach(sw.appear, 1.0, dt, fade::APPEAR),
            Connect::Launching(l) => {
                l.appear = approach(l.appear, 1.0, dt, fade::APPEAR);
                // Reduce Motion drops the flight: the cover stands where it lands.
                if self.ui.reduce_motion {
                    l.flight = crate::anim::Spring::rest(1.0);
                } else {
                    l.flight.step_spec(1.0, springs::LAUNCH, dt);
                    l.flight.settle(1.0, 0.001, 0.01);
                }
                // A title a link launched may sit rows out of the shelf's view.
                let top = self.stack.last_mut();
                if let Some(games) = top.and_then(crate::screens::Screen::games_mut) {
                    games.keep_cover(&l.host.id);
                }
            }
            _ => {}
        }
        let (front, hold) = self.raised();
        let up = hold.as_ref().or(front.as_ref());
        self.field_up = up.map_or(0.0, |c| c.appear);
        let charted = front.is_some_and(|c| c.chart);
        if let Some(sp) = self.speed.as_ref().filter(|_| charted) {
            let (done, rec) = measured(&sp.phase);
            self.speed_view.step(sp, done, rec, dt);
        }
    }

    /// The card in front, and the launch hold's over it: one raised under the hold shows through the
    /// hold's fade. A connect can follow a wake (`core/wake.rs`), so the two share the ground and never
    /// blink between.
    fn raised(&self) -> (Option<Card>, Option<Card>) {
        match self.card() {
            Some((Takeover::Launching, hold)) => (self.raised_card(), Some(hold)),
            card => (card.map(|(_, c)| c), None),
        }
    }

    /// [`Self::raised`], as the tree shows them.
    pub(in crate::shell) fn cards(&self) -> (Option<shell::Card>, Option<shell::HoldCard>) {
        let (front, hold) = self.raised();
        let front = front.map(|c| shell::Card {
            appear: c.appear,
            page: match self.speed.as_ref().filter(|_| c.chart) {
                Some(sp) => shell::Page::Speed(self.speed_page(sp, c.title, c.body)),
                None => shell::Page::Words {
                    spinner: c.spinner,
                    title: c.title,
                    body: c.body,
                },
            },
            keys: c.keys,
        });
        let hold = hold.zip(self.connect.launching()).map(|(c, l)| {
            // The shelf under the hold holds the title and its decoded poster.
            let shelf = (self.stack.last()).and_then(crate::screens::Screen::shelf);
            let poster = shelf.and_then(|lib| lib.poster(&l.host.id));
            shell::HoldCard {
                ground: c.appear,
                keys: c.keys,
                hold: Hold {
                    title: l.title.clone(),
                    facts: l.facts.clone(),
                    host_line: l.host_line.clone(),
                    developer: l.developer.clone(),
                    genres: l.genres.clone(),
                    word: c.body,
                    failed: l.failed.clone(),
                    // On this device the download follows the answer.
                    download: l.download.clone().filter(|_| !l.connected || l.local),
                    from: l.from.into(),
                    poster: poster.cloned().map(Poster),
                    game: shelf.and_then(|lib| lib.listed(&l.host.id)),
                    appear: l.appear,
                    flight: l.flight.pos,
                },
            }
        });
        (front, hold)
    }

    /// The speed test's page. Once measured, the figure is the headline: the caption names the host
    /// and the loss.
    fn speed_page(&self, sp: &SpeedStatus, title: String, body: String) -> SpeedPage {
        let (done, rec) = measured(&sp.phase);
        let caption = match &sp.phase {
            SpeedPhase::Done { clean: Some(c), .. } => pf_l10n::console::console_speedtest_caption(
                &sp.name,
                format!("{:.1}", c.loss_pct),
                mbps(c.rate_kbps),
            ),
            SpeedPhase::Done { .. } => sp.name.clone(),
            _ => title,
        };
        SpeedPage {
            caption,
            body,
            trace: sp.trace.clone(),
            rec,
            measured: done.is_some(),
            view: self.speed_view.clone(),
        }
    }

    /// The toast as the tree shows it at `t`: whole once the bar has left, and fading out before that
    /// comes back.
    pub(in crate::shell) fn toast_line(&self, t: f64) -> Option<shell::Toast> {
        let toast = self.toast.as_ref()?;
        let left = fade::NOTICE_LIFE - (t - toast.at);
        let fading = (left / fade::NOTICE_TAIL).clamp(0.0, 1.0);
        Some(shell::Toast {
            text: toast.text.clone(),
            kind: toast.kind,
            tag: toast.tag,
            at: toast.at,
            shown: fading * self.toast_landed(t),
        })
    }
}

/// The launch hold's card: the word beside its spinner, and its one key. Before the dial
/// lands B cancels it, as it does on the connect card, even once the launch failed; after,
/// the only thing left to ask for is the picture. On this device B only leaves.
fn hold_card(l: &Launching, start: Option<&str>) -> Card {
    let key = if l.local {
        match l.failed {
            Some(_) => Hint::new(HintKey::Back, pf_l10n::common::common_close()),
            None => Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        }
    } else if l.connected {
        match l.failed {
            Some(_) => Hint::new(HintKey::Confirm, pf_l10n::client::lib_hold_show_desktop()),
            None => Hint::new(HintKey::Confirm, pf_l10n::client::lib_hold_show_stream()),
        }
    } else {
        Hint::new(HintKey::Back, pf_l10n::common::common_cancel())
    };
    let word = if l.window_wait {
        pf_l10n::client::lib_hold_waiting_window().into()
    } else if let Some(start) = start {
        start.into()
    } else if l.launcher && l.connected {
        pf_l10n::client::lib_hold_opening(&l.title)
    } else if l.connected || l.local {
        pf_l10n::client::lib_hold_starting().into()
    } else {
        pf_l10n::client::lib_hold_connecting().into()
    };
    Card {
        appear: l.appear.max(l.ground),
        spinner: false,
        title: l.title.clone(),
        body: word,
        keys: vec![key],
        chart: false,
        // A press anywhere is A: it shows the stream once the dial lands, and on this device it
        // closes a hold that gave up.
        tap: (l.local || l.connected).then_some(MenuEvent::Confirm),
    }
}

/// A burst under way or measured draws its graph; connecting and failing are words.
fn charts(sp: &SpeedStatus) -> bool {
    !matches!(sp.phase, SpeedPhase::Connecting | SpeedPhase::Failed(_))
}

/// The headline once there is an answer: what the link carries, and the clean round's loss
/// and jitter at its rate. Without a round (an older host) the figure stands alone — a
/// blast's loss is not the link's.
fn speed_headline(
    ceiling_kbps: u32,
    wall: bool,
    clean: Option<&crate::model::CleanRound>,
) -> String {
    let carries = if wall {
        pf_l10n::client::speedtest_link_carries_body(mbps(ceiling_kbps))
    } else {
        pf_l10n::client::speedtest_link_carries_at_least_body(mbps(ceiling_kbps))
    };
    match clean {
        Some(c) => {
            let round = pf_l10n::client::speedtest_clean_round_body(
                mbps(c.rate_kbps),
                format!("{:.1}", c.loss_pct),
                format!("{:.1}", f64::from(c.jitter_us) / 1000.0),
            );
            format!("{carries} {round}")
        }
        None => pf_l10n::client::speedtest_measured(mbps(ceiling_kbps)),
    }
}

/// One finding in words ([`pf_client_core::findings::text`]).
pub(crate) fn finding_text(f: &crate::model::FindingRow) -> String {
    pf_client_core::findings::text(f.id, f.numbers)
}

/// The measured rate and its recommendation, once there is an answer.
fn measured(phase: &SpeedPhase) -> (Option<u32>, Option<u32>) {
    match *phase {
        SpeedPhase::Done {
            throughput_kbps,
            recommended_kbps,
            ..
        } => (Some(throughput_kbps), Some(recommended_kbps)),
        _ => (None, None),
    }
}
