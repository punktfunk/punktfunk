//! What the two pages look like: every background as a small one of itself, and the fonts as a list
//! beside what the one in focus is.

use super::{font_name, Card as Choice, Msg, Part, StyleScreen};
use crate::palette::{Palette, PALETTES};
use crate::render::Tree;
use crate::screens::Ctx;
use crate::theme::size;
use crate::view::kit::{BrowsePage, Card, End, ExplainerProps, ListPage, Row, Swatch};
use crate::view::{prelude::*, Drawn};
use pf_client_core::menu_sound::Font;
use pf_l10n::{client, console as m};

#[derive(Clone, PartialEq)]
pub(crate) enum Shows {
    /// The stored background, by its id.
    Backgrounds(String),
    /// The stored font, and the one with focus.
    Sounds { stored: Font, on: Font },
}

fn style(shows: Shows) -> Element {
    match shows {
        Shows::Backgrounds(stored) => rsx! { Backgrounds { stored } },
        Shows::Sounds { stored, on } => rsx! { Sounds { stored, on } },
    }
}

/// How many backgrounds stand side by side in `room`, and how wide each is.
fn across(room: f64) -> (usize, f64) {
    let (gap, [least, most]) = (size::SWATCH_GAP, size::SWATCHES);
    let cols = ((room + gap) / (size::SWATCH_W + gap)) as usize;
    let cols = cols.clamp(least, most);
    (cols, (room - gap * (cols - 1) as f64) / cols as f64)
}

#[component]
fn Backgrounds(stored: String) -> Element {
    let mut room = use_signal(|| None);
    // The one with focus, for when they regroup. Nothing is drawn by it.
    let mut on = use_signal(|| PALETTES.iter().position(|p| p.id == stored).unwrap_or(0));
    let grid = room().map(across);
    rsx! {
        column { fill: true, grow: true, least: 0.0, onback: |_| send(Msg::Leave),
        BrowsePage {
            column { fill: true,
                onroom: move |e: Event<(f64, f64)>| {
                    if room() != Some(e.data().0) {
                        room.set(Some(e.data().0));
                    }
                },
                for (cols, width) in grid {
                    column { key: "{cols}", fill: true, gap: size::SWATCH_GAP,
                        for (line, row) in PALETTES.chunks(cols).enumerate() {
                            row { key: "{line}", gap: size::SWATCH_GAP,
                                for (i, p) in row.iter().enumerate().map(|(x, p)| (line * cols + x, p)) {
                                    Swatch {
                                        key: "{p.id}",
                                        id: p.id,
                                        palette: p.id,
                                        name: (p.name)(),
                                        says: said(p, p.id == stored),
                                        chosen: p.id == stored,
                                        on: *on.peek() == i,
                                        width,
                                        onfocus: move |()| {
                                            on.set(i);
                                            send(Msg::On(Choice::Palette(i)));
                                        },
                                        onpick: move |()| send(Msg::Pick(Choice::Palette(i))),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        }
    }
}

#[component]
fn Sounds(stored: Font, on: Font) -> Element {
    // Original is silent without a controller that has a speaker.
    let words = match on {
        Font::Original => m::console_style_original_hint(),
        _ => client::player_menu_sounds_hint(),
    };
    let explains = ExplainerProps::builder()
        .title(font_name(on).to_owned())
        .words(words.to_owned())
        .children(rsx! {})
        .build();
    rsx! {
        ListPage { explains,
            Card {
                for font in Font::ALL {
                    Row {
                        key: "{font.id()}",
                        id: format!("sound-{}", font.id()),
                        label: font_name(font),
                        end: if font == stored { End::Check } else { End::None },
                        autofocus: font == on,
                        onfocus: move |()| send(Msg::On(Choice::Sound(font))),
                        onpick: move |()| send(Msg::Pick(Choice::Sound(font))),
                    }
                }
            }
        }
    }
}

impl Drawn for StyleScreen {
    type Props = Shows;
    const COMPONENT: fn(Shows) -> Element = style;

    fn props(&self, ctx: &Ctx) -> Shows {
        let stored = Font::of(&ctx.settings.menu_sounds);
        match self.part {
            Part::Background => {
                let worn = &ctx.settings.ui_palette;
                Shows::Backgrounds(self.stored.as_ref().unwrap_or(worn).clone())
            }
            Part::Sounds => Shows::Sounds {
                stored,
                on: self.font.unwrap_or(stored),
            },
        }
    }

    /// Focus can leave for the bar, and the page for another tab: it hears no more input then, and is
    /// still drawn as it goes.
    fn on_frame(&self, _: f64, tree: &Tree) -> Option<Msg> {
        let strength = tree.strength();
        let goes = strength < self.strength.replace(strength);
        let on = |id| PALETTES.iter().any(|p| p.id == id);
        (self.stored.is_some() && (goes || !tree.on().is_some_and(on))).then_some(Msg::Off)
    }
}

/// What a screen reader says: the name, dark or light, and whether it is the stored one.
fn said(p: &Palette, chosen: bool) -> String {
    let tone = match p.light {
        true => m::console_palette_tone_light(),
        false => m::console_palette_tone_dark(),
    };
    let chosen = chosen.then(m::console_palette_selected);
    let said: Vec<_> = [(p.name)(), tone].into_iter().chain(chosen).collect();
    said.join(", ")
}
