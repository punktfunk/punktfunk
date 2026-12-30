//! What the speed test looks like: the figure and what to do with it at the left, and the curve of the
//! burst in a card at the right, or under them where the page is not wide.

use super::{Act, Msg, SpeedTest};
use crate::icons;
use crate::model::SpeedPhase;
use crate::render::Painted;
use crate::screens::Ctx;
use crate::theme::{size, space, Tone, Type, Width};
use crate::view::curve::{mbps, Curve};
use crate::view::kit::{Button, Card, ListPage};
use crate::view::{prelude::*, Drawn};
use pf_l10n::{client, console};

/// How high the curve's card is.
const CURVE_H: f64 = 360.0;

/// The words of the page, from its top.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Said {
    /// What the figure is, or what happens.
    heading: String,
    /// `None`: there is nothing to measure any more, and the heading stands for it.
    figure: Option<String>,
    /// The loss, and each thing that the network check found.
    lines: Vec<String>,
    /// The recommendation.
    rec: Option<String>,
}

#[component]
pub(crate) fn View(
    said: Said,
    /// `None`: nothing was measured.
    curve: Option<Curve>,
    acts: Vec<(Act, String)>,
) -> Element {
    let mut wide = use_signal(|| false);
    let curve = curve.map(|curve| {
        rsx! {
            Card { height: CURVE_H,
                paint { fill: true, height: CURVE_H - 2.0 * space::LIST_INSET, painter: Painted::new(curve) }
            }
        }
    });
    let (aside, under) = match wide() {
        true => (curve, None),
        false => (None, curve),
    };
    rsx! {
        column { fill: true, grow: true, least: 0.0, onback: |_| send(Msg::Press(Act::Close)),
            onroom: move |e: Event<(f64, f64)>| wide.set(Width::of(e.data().0) == Width::Wide),
            ListPage { aside,
                column { fill: true,
                    column { height: space::CARD_INSET }
                    if let Some(figure) = said.figure {
                        text { style: Type::GUIDE, tone: Tone::SECOND, "{said.heading}" }
                        text { style: Type::FIGURE, tone: Tone::FULL, "{figure}" }
                    } else {
                        text { style: Type::NAME, tone: Tone::FULL, "{said.heading}" }
                        column { height: space::CONTROL_GAP }
                    }
                    column { fill: true, gap: space::CONTROL_GAP,
                        for line in said.lines {
                            text { style: Type::GUIDE, tone: Tone::SECOND, "{line}" }
                        }
                    }
                    if let Some(rec) = said.rec {
                        column { height: space::CARD_GAP }
                        text { style: Type::ROW, tone: Tone::FULL, "{rec}" }
                    }
                    column { height: space::CARD_GAP }
                    scroll {
                        sideways: true,
                        height: size::BUTTON_LARGE_H,
                        gap: space::CARD_GAP,
                        follow: Follow::Current,
                        beyond: space::CARD_GAP,
                        for (i, (act, label)) in acts.into_iter().enumerate() {
                            Button {
                                key: "{act:?}",
                                id: format!("{act:?}"),
                                label,
                                icon: (act == Act::Apply).then(|| icons::by_name("check")).flatten(),
                                first: i == 0 && act != Act::Close,
                                large: true,
                                autofocus: i == 0,
                                onpress: move |()| send(Msg::Press(act)),
                                onfocus: move |()| send(Msg::On(act)),
                            }
                        }
                    }
                }
                {under}
            }
        }
    }
}

impl Drawn for SpeedTest {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, _: &Ctx) -> ViewProps {
        let acts = self.acts().into_iter();
        let shows = self.runs() || !self.test.trace.is_empty() || self.answer().is_some();
        ViewProps {
            said: self.said(),
            curve: shows.then(|| Curve {
                trace: self.test.trace.clone(),
                rec: self.answer().map(|(_, rec)| rec),
                live: self.runs(),
                eased: self.curve.clone(),
            }),
            acts: acts.map(|act| (act, self.word(act).into())).collect(),
        }
    }

    fn on_frame(&self, _: f64, _: &crate::render::Tree) -> Option<Msg> {
        Some(Msg::Frame)
    }
}

impl SpeedTest {
    fn said(&self) -> Said {
        let figure = mbps(self.curve.figure.round() as u32);
        match &self.test.phase {
            // The figure's line is kept for it.
            SpeedPhase::Connecting => Said {
                heading: client::speedtest_connecting().into(),
                figure: Some("\u{a0}".into()),
                ..Said::default()
            },
            SpeedPhase::Measuring | SpeedPhase::Progress { .. } => Said {
                heading: client::speedtest_measuring_body().into(),
                figure: Some(match self.test.trace.is_empty() {
                    true => "\u{a0}".into(),
                    false => figure,
                }),
                ..Said::default()
            },
            SpeedPhase::Failed(why) => Said {
                heading: client::speedtest_failed_title(&self.host.name),
                lines: vec![why.clone()],
                ..Said::default()
            },
            SpeedPhase::Done {
                wall,
                clean,
                recommended_kbps,
                findings,
                ..
            } => {
                let loss = clean.map(|c| {
                    client::speedtest_clean_round_body(
                        mbps(c.rate_kbps),
                        format!("{:.1}", c.loss_pct),
                        format!("{:.1}", f64::from(c.jitter_us) / 1000.0),
                    )
                });
                let found =
                    |f: &crate::model::FindingRow| pf_client_core::findings::text(f.id, f.numbers);
                Said {
                    heading: match wall {
                        true => console::console_speedtest_carries().into(),
                        false => console::console_speedtest_carries_at_least().into(),
                    },
                    figure: Some(figure),
                    lines: loss.into_iter().chain(findings.iter().map(found)).collect(),
                    rec: Some(match self.sets_its_own() {
                        Some(preset) => console::console_speedtest_preset_sets_body(preset),
                        None => client::speedtest_recommended_body(mbps(*recommended_kbps)),
                    }),
                }
            }
        }
    }
}
