//! What the ring's editor looks like: the ring on a card, as it stands over a stream, and the rows
//! under it. On a screen too low for both the rows stand beside it.

use super::{lines, Line, Msg, RingEditorScreen, RING, SLOTS};
use crate::glyphs::{button_name, HintKey};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::ring::{opens, Dial, Discs, Edit, Slots, LABEL_H};
use crate::screens::Ctx;
use crate::theme::{corner, fill, focus_halo, stroke, Fonts, Frame};
use crate::view::kit::{Blurb, List, Picker};
use crate::view::{prelude::*, Drawn};
use crate::widgets::{RowSpec, ROW_MAX_W};
use pf_client_core::menu_nav::MenuDir;
use pf_client_core::overlay_actions::{
    catalogue, chord_chip, CatalogueGroup, OverlayConfig, SlotId,
};
use pf_client_core::ring::{RingFacts, RING_RADIUS, SLOT_DIAMETER};
use pf_l10n::{client as c, console as con};
use skia_safe::{Canvas, RRect, Rect};

/// The card's height, design units: the ring from its top slot to its label, and air.
const STAGE_PAD: f64 = 16.0;
const RING_ABOVE: f64 = (RING_RADIUS + SLOT_DIAMETER / 2.0) as f64;
const RING_BELOW: f64 = (RING_RADIUS + SLOT_DIAMETER + LABEL_H) as f64;
const STAGE_H: f64 = STAGE_PAD + RING_ABOVE + RING_BELOW + STAGE_PAD;
/// The least width of the card: the ring's, and air.
const RING_W: f64 = 2.0 * RING_ABOVE + 24.0;
/// The words over the card, with the air under them.
const CAPTION_H: f64 = 46.0;
/// The card's outline: lighter than another card's edge, as the ring on it is the picture.
const STAGE_EDGE: f32 = 0.14;
/// The rows keep this much height under the ring, and this much width beside it.
const LIST_MIN: f64 = 140.0;
const LIST_BESIDE: f64 = 420.0;
/// The air between the card and the rows under it or beside it.
const UNDER_AIR: f64 = 10.0;
const BESIDE_AIR: f64 = 8.0;
/// Over all of what it stands in.
const OVER: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};

/// Where the card stands, design units, and the scale of the ring on it.
pub(super) struct Plan {
    beside: bool,
    left: f64,
    width: f64,
    pub(super) fit: f64,
}

impl Plan {
    /// In a room of `size` with a screen's margin of `edge`. Under the ring the rows leave it less
    /// than three quarters of its size on a low screen: there they go beside it.
    pub(super) fn of((w, h): (f64, f64), edge: f64) -> Plan {
        let below = (h - CAPTION_H - LIST_MIN) / STAGE_H;
        if below < 0.75 && w >= RING_W + LIST_BESIDE {
            let fit = ((h - CAPTION_H) / STAGE_H).clamp(0.35, 1.0);
            return Plan {
                beside: true,
                left: edge,
                width: RING_W * fit,
                fit,
            };
        }
        let width = ROW_MAX_W.min(w - 48.0);
        Plan {
            beside: false,
            left: (w - width) / 2.0,
            width,
            fit: below.min(width / RING_W).clamp(0.35, 1.0),
        }
    }
}

#[component]
pub(crate) fn View(
    words: String,
    discs: Discs,
    /// How far each disc is lit, 0–1.
    lit: Vec<f64>,
    label: String,
    /// The ring has focus, and nothing lies over it.
    on: bool,
    /// Something is lifted, which Back puts down.
    lifted: bool,
    rows: Vec<RowSpec>,
    /// Steps on the rows that are the screen's: up from the first one, and any other than to the next.
    up: bool,
    down: bool,
    /// What the slot can hold, and what it does.
    picker: Option<(Vec<CatalogueGroup>, String)>,
) -> Element {
    let mut room = use_signal(|| (0.0, 0.0));
    let mut inside = use_signal(|| 0.0);
    let Plan {
        beside,
        left,
        width,
        fit,
    } = Plan::of(room(), (room().0 - inside()) / 2.0);
    let height = STAGE_H * fit;
    let (above, before) = match beside {
        true => (0.0, left + width + BESIDE_AIR),
        false => (height + UNDER_AIR, 0.0),
    };
    let (still, carries) = (discs.still, discs.edit.is_some_and(|e| e.carried.is_some()));
    let touch = move |e: Event<Touched>| {
        let at = e.data();
        let slot = at.part.filter(|i| *i < SLOTS);
        match (at.kind, slot) {
            (PointerKind::Press, Some(slot)) => send(Msg::Take(slot, (at.x, at.y))),
            _ if !carries => {}
            (PointerKind::Move, _) => send(Msg::Carry(at.x, at.y)),
            (PointerKind::Release, to) => send(Msg::Drop(to)),
            (PointerKind::Cancel, _) => send(Msg::Lost),
            _ => {}
        }
    };
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onroom: move |e: Event<(f64, f64)>| room.set(*e.data()),
            onsector: |e: Event<Option<u8>>| send(Msg::Stick(*e.data())),
            onback: move |_| if on && lifted { send(Msg::PutDown) },
            column { fill: true, edge: true,
                onroom: move |e: Event<(f64, f64)>| inside.set(e.data().0),
            }
            paint {
                id: RING,
                focusable: 0.0,
                bare: true,
                onfocus: |_| send(Msg::On(None)),
                onmove: |e: Event<MenuDir>| send(Msg::Turn(*e.data())),
                onactivate: |_| send(Msg::Slot),
                onsecondary: |_| send(Msg::Lift),
            }
            column { pin: OVER, Blurb { words } }
            column { height: CAPTION_H }
            row { fill: true, grow: true, least: 0.0,
                column { width: before }
                column { grow: true, least: 0.0,
                    column { height: above }
                    column {
                        fill: true,
                        grow: true,
                        least: 0.0,
                        onmove: move |e: Event<MenuDir>| match *e.data() {
                            MenuDir::Up if up => send(Msg::Leave(MenuDir::Up)),
                            MenuDir::Down if down => send(Msg::Leave(MenuDir::Down)),
                            _ => {}
                        },
                        List {
                            rows,
                            onpick: |i| send(Msg::Choose(i)),
                            onadjust: |(_, by)| {
                                send(Msg::Leave(if by < 0 { MenuDir::Left } else { MenuDir::Right }));
                            },
                            onfocus: |i| send(Msg::On(Some(i))),
                        }
                    }
                }
            }
            column { pin: OVER,
                column { height: CAPTION_H }
                row {
                    column { width: left }
                    column { width, height,
                        paint { pin: OVER, painter: Painted::new(Card { on }) }
                        column { pin: OVER, cut: corner::CARD, enter: opens(still),
                            Dial {
                                discs,
                                lit,
                                label,
                                at: (width / 2.0, (STAGE_PAD + RING_ABOVE) * fit),
                                fit,
                                ontouch: touch,
                            }
                        }
                    }
                }
            }
            if let Some((groups, current)) = picker {
                Picker {
                    groups,
                    current,
                    onpick: |id| send(Msg::Pick(id)),
                    onclose: |()| send(Msg::Close),
                }
            }
        }
    }
}

/// The card that the ring stands on.
#[derive(PartialEq)]
struct Card {
    on: bool,
}

impl Painter for Card {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (k, r) = (k as f32, corner::CARD as f32);
        let card = RRect::new_rect_xy(rect, r * k, r * k);
        canvas.draw_rrect(card, &fill(ui.card_face(0.20)));
        canvas.draw_rrect(card, &stroke(ui.fg(STAGE_EDGE), k));
        if self.on {
            focus_halo(canvas, ui, rect, r, k, 1.0);
        }
    }
}

/// A stream for the slots to go by: everything a slot can need is there.
fn stream(ctx: &Ctx) -> RingFacts {
    let platform = ctx.device.platform.facts();
    RingFacts {
        touch_mode: "trackpad".into(),
        stats_tier: c::player_stats_verbosity_compact().into(),
        mic_available: true,
        pad_mouse_target: 0b1,
        pointer_granted: true,
        windowed: platform.windowed,
        pointer_capture: platform.captures_pointer,
        mode: (1920, 1080, 60),
        native_mode: (1920, 1080, 60),
        ..RingFacts::default()
    }
}

impl Drawn for RingEditorScreen {
    type Props = ViewProps;
    const COMPONENT: fn(ViewProps) -> Element = View;

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let cfg = self.cfg(ctx);
        let name = |key| button_name(key, ctx.ui.glyphs);
        let lines = lines(&cfg);
        let row = |line: &Line| RowSpec {
            id: Some(line.id().into()),
            header: (*line == lines[0]).then(c::ring_editor_shortcuts),
            ..self.row(line, &cfg)
        };
        let rows = lines.iter().map(row).collect();
        let picker = self.picking.map(|slot| {
            let current = cfg.ring[slot].as_ref().map(SlotId::id).unwrap_or_default();
            (
                catalogue(&cfg, super::ring_platform(ctx.device.platform)),
                current,
            )
        });
        let slots = Slots::preview(stream(ctx), cfg);
        let slots: Vec<_> = (0..SLOTS).map(|slot| slots.at(slot)).collect();
        let label = match (&self.lifted, &slots[self.slot]) {
            (Some(_), _) => con::console_ring_edit_swap(name(HintKey::Confirm)),
            (None, Some(spec)) => spec.label.clone(),
            (None, None) => con::console_ring_slot_empty_edit(name(HintKey::Confirm)),
        };
        let lit = |slot| slot == self.slot || Some(slot) == self.lifted;
        ViewProps {
            words: con::console_ring_editor_hint(name(HintKey::Confirm), name(HintKey::Secondary)),
            discs: Discs {
                slots,
                armed: None,
                clockwise: true,
                still: ctx.ui.reduce_motion,
                edit: Some(Edit {
                    lifted: self.lifted,
                    carried: self.carried.map(|c| (c.slot, c.by.0, c.by.1)),
                }),
            },
            // The centre behind them is no slot.
            lit: (0..=SLOTS)
                .map(|slot| f64::from(u8::from(lit(slot))))
                .collect(),
            label,
            on: self.on.is_none() && self.picking.is_none(),
            lifted: self.lifted.is_some(),
            up: self.swallow || self.on.as_ref() == lines.first(),
            down: self.swallow || self.reset_armed && self.on.as_ref() == lines.last(),
            rows,
            picker,
        }
    }
}

impl RingEditorScreen {
    fn row(&self, line: &Line, cfg: &OverlayConfig) -> RowSpec {
        match line {
            Line::Combo(id) => {
                let combo = cfg.shortcut(id).cloned().unwrap_or_default();
                let chord = chord_chip(&combo.keys);
                let (label, value) = match combo.label.is_empty() {
                    true => (chord, String::new()),
                    false => (combo.label, chord),
                };
                RowSpec {
                    adjustable: false,
                    ..RowSpec::field(label, value, "")
                }
            }
            Line::Add => RowSpec::action(c::ring_shortcut_add(), true),
            Line::Reset if self.reset_armed => RowSpec::action(c::ring_reset_confirm(), true),
            Line::Reset => RowSpec::action(c::ring_reset(), true),
        }
    }
}
