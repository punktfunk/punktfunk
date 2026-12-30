//! Modal overlays: connecting, waking, toast, full-screen takeover.

use crate::anim::approach;
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::theme::fade;

use super::{Connect, Launching, Shell, Takeover};
use crate::model::{PadSessionPhase, PadSessionStatus};
use crate::view::shell::{self, hold::State};
use pf_client_core::menu_nav::MenuEvent;
use pf_client_core::trust::JoinWords;

/// A takeover's card: its fade, its words and its legend. One that waits for a title is drawn on
/// that title's picture ([`super::wait`]), any other on the takeover's own ground.
#[derive(Clone, Default)]
pub(crate) struct Card {
    /// How far the field is up, 0 → 1. A card the service raised is up at once.
    pub(crate) appear: f64,
    /// Something is waited for.
    pub(crate) spinner: bool,
    pub(crate) title: String,
    /// Under the title.
    pub(crate) body: String,
    /// The id of the title that it waits for.
    pub(crate) about: Option<String>,
    /// The host's name, where neither line has it, and a download with how much of it is here.
    pub(crate) host: Option<String>,
    pub(crate) bar: Option<Option<f64>>,
    pub(crate) keys: Vec<Hint>,
    /// What a press on the card away from its legend sends.
    pub(crate) tap: Option<MenuEvent>,
}

impl Shell {
    /// The card in front, and the takeover that owns the input under it. A phase with no
    /// card of its own (an ask before its card is due, a title playing here with the console
    /// let go) shows the card the wake raised.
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
                let asks = self.connect.asking();
                Some(Card {
                    appear: c.appear,
                    spinner: true,
                    title,
                    body,
                    about: asks.and_then(|a| a.intent.launch.clone()),
                    keys: vec![cancel()],
                    ..Card::default()
                })
            }
            Connect::SeatWait(sw) => Some(Card {
                appear: sw.appear,
                spinner: true,
                title: pf_client_core::profiles::waking_line(&sw.name),
                body: sw.detail.clone().unwrap_or_default(),
                about: sw.intent.launch.clone(),
                keys: vec![cancel()],
                ..Card::default()
            }),
            Connect::PlayingHere(p) if p.card => Some(Card {
                appear: 1.0,
                title: pf_l10n::client::lib_hold_playing_here().into(),
                body: p.hold.title.clone(),
                keys: vec![Hint::new(HintKey::Confirm, pf_l10n::client::lib_end_game())],
                ..Card::default()
            }),
            Connect::Launching(l) => {
                let host = self.hosts.iter().find(|h| h.fp_hex == l.host.fp_hex);
                Some(Card {
                    host: host.map(|h| h.name.clone()).filter(|_| l.failed.is_none()),
                    ..hold_card(l, self.start.as_deref())
                })
            }
            _ => None,
        };
        Some((owner, own.or_else(|| self.raised_card())?))
    }

    /// The card the wake or the pad session raised, in the order [`Self::takeover`] gives them. The
    /// service drives each: it is up at once, with no fade-in.
    fn raised_card(&self) -> Option<Card> {
        let cancel = || Hint::new(HintKey::Back, pf_l10n::common::common_cancel());
        let card = |spinner, title, body, keys| Card {
            appear: 1.0,
            spinner,
            title,
            body,
            keys,
            ..Card::default()
        };
        if let Some(wk) = self.wake.card() {
            let card = if wk.timed_out {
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
            };
            let waits = self.wake.intent();
            return Some(Card {
                about: waits.and_then(|i| i.launch.clone()),
                ..card
            });
        }
        self.pad_session.as_ref().map(|p| self.controller_card(p))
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
            tap,
            ..Card::default()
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

    /// Takes the takeover that is up a step of `dt` seconds on: the card comes, with the pictures of the
    /// title that it waits for on a `screen` of that size, px, and that scale. After it the card goes.
    pub(in crate::shell) fn step_cards(&mut self, screen: ((f32, f32), f64), dt: f64) {
        match &mut self.connect {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => {
                c.appear = approach(c.appear, 1.0, dt, fade::APPEAR);
            }
            Connect::SeatWait(sw) => sw.appear = approach(sw.appear, 1.0, dt, fade::APPEAR),
            Connect::Launching(l) => l.appear = approach(l.appear, 1.0, dt, fade::APPEAR),
            _ => {}
        }
        let (front, hold) = self.raised();
        let up = hold.as_ref().or(front.as_ref());
        let about = up.and_then(|c| c.about.clone());
        self.step_wait(about, screen, dt);
        let was = self.parting_card.take().filter(|c| c.appear > 0.01);
        let goes = was.map(|c| Card {
            appear: approach(c.appear, 0.0, dt, fade::APPEAR),
            keys: Vec::new(),
            ..c
        });
        let last = hold.or(front).or(goes);
        self.field_up = last.as_ref().map_or(0.0, |c| c.appear);
        // A wait on a title's picture leaves in a scope of its own.
        self.parting_card = last.filter(|_| self.wait.is_none());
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

    /// [`Self::raised`], as the tree shows them: the card in front, and over it the wait for a title. The
    /// card in front is that wait itself, once the title that it is for is known.
    pub(in crate::shell) fn cards(&self) -> (Option<shell::Card>, Option<shell::WaitCard>) {
        let (front, hold) = self.raised();
        let (front, wait) = match (&self.wait, hold) {
            (Some(wait), Some(hold)) => (front, Some((wait, hold))),
            (Some(wait), None) => (None, front.map(|card| (wait, card))),
            (None, hold) => (hold.or(front).or_else(|| self.parting_card.clone()), None),
        };
        let front = front.map(|c| shell::Card {
            appear: c.appear,
            keys: c.keys,
            spinner: c.spinner,
            title: c.title,
            body: c.body,
        });
        let wait = wait.map(|(wait, c)| shell::WaitCard {
            ground: wait.ground,
            up: wait.up,
            picture: wait.picture(),
            face: self.wait_face(wait),
            keys: c.keys,
            state: State {
                spinner: c.spinner,
                word: c.title,
                host: c.host,
                bar: c.bar,
                more: c.body,
            },
        });
        (front, wait)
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

/// The launch hold's card: what is waited for, how far a download is, or why it ended, and its one
/// key. Before the dial lands B cancels it, as it does on the connect card, even once the launch
/// failed; after, the only thing left to ask for is the picture. On this device B only leaves.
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
    // On this device the download follows the answer.
    let download = l.download.as_ref().filter(|_| !l.connected || l.local);
    let download = download.filter(|_| l.failed.is_none());
    let word = if let Some(why) = &l.failed {
        why.clone()
    } else if let Some(d) = download {
        match d.state == "downloading" {
            true => {
                let word = pf_l10n::client::lib_hold_downloading();
                format!("{word} \u{b7} {}", d.line())
            }
            false => d.line(),
        }
    } else if l.window_wait {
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
        appear: l.appear,
        spinner: l.failed.is_none() && download.is_none(),
        title: word,
        body: download.map_or_else(String::new, |_| pf_l10n::client::lib_hold_leaving().into()),
        about: Some(l.host.id.clone()),
        bar: download.map(|d| d.fraction()),
        keys: vec![key],
        // A press anywhere is A: it shows the stream once the dial lands, and on this device it
        // closes a hold that gave up.
        tap: (l.local || l.connected).then_some(MenuEvent::Confirm),
        ..Card::default()
    }
}
