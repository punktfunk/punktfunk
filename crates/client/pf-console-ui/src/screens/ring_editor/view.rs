//! What the ring's editor looks like: the rows, and beside them the ring on a card as it stands over a
//! stream. On a screen that is not wide the ring goes over the rows.

use super::{Line, Msg, RingEditorScreen, RING, SLOTS};
use crate::glyphs::{button_name, HintKey};
use crate::pointer::PointerKind;
use crate::render::{Look, Painted, Painter};
use crate::ring::{opens, Dial, Discs, Edit, Slots, LABEL_H};
use crate::screens::Ctx;
use crate::theme::{corner, space, surface, Fonts, Frame, Tone, Type, Width};
use crate::view::kit::{page_edge, ListPage, Picker, RowCards};
use crate::view::{prelude::*, Drawn};
use crate::widgets::RowSpec;
use pf_client_core::menu_nav::MenuDir;
use pf_client_core::overlay_actions::{
    catalogue, chord_chip, CatalogueGroup, OverlayConfig, SlotId,
};
use pf_client_core::ring::{RingFacts, RING_RADIUS, SLOT_DIAMETER};
use pf_l10n::{client as c, console as con};
use skia_safe::{Canvas, Rect};

/// The card's height, design units: the ring from its top slot to its label, and air.
const STAGE_PAD: f64 = 16.0;
const RING_ABOVE: f64 = (RING_RADIUS + SLOT_DIAMETER / 2.0) as f64;
const RING_BELOW: f64 = (RING_RADIUS + SLOT_DIAMETER + LABEL_H) as f64;
const STAGE_H: f64 = STAGE_PAD + RING_ABOVE + RING_BELOW + STAGE_PAD;
/// The least width of the card: the ring's, and air.
const RING_W: f64 = 2.0 * RING_ABOVE + 24.0;
/// Over all of what it stands in.
const OVER: Pin = Pin {
    x: Align::Fill,
    y: Align::Fill,
    air: 0.0,
};

/// The scale of the ring on a card this wide, on a page this high: the whole card shows at once.
pub(super) fn fit(wide: f64, high: f64) -> f64 {
    ((high - space::CARD_GAP) / STAGE_H)
        .min(wide / RING_W)
        .clamp(0.35, 1.0)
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
    let wide = Width::of(room().0) == Width::Wide;
    // On a page with no column beside the rows it is as wide as they are.
    let inside = room().0 - 2.0 * page_edge(room().0);
    let fit = fit(if wide { RING_W } else { inside }, room().1);
    let width = if wide { RING_W * fit } else { inside };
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
    let ring = rsx! {
        column { width, height: STAGE_H * fit,
            // A press beside the slots gives the ring focus and picks none of them.
            paint {
                id: RING,
                pin: OVER,
                focusable: corner::CARD,
                flush: true,
                autofocus: true,
                label: label.clone(),
                painter: Painted::new(Plate),
                onfocus: |_| send(Msg::On(None)),
                onmove: |e: Event<MenuDir>| send(Msg::Turn(*e.data())),
                onactivate: |_| send(Msg::Slot),
                onpress: |e: Event<()>| e.prevent_default(),
                onsecondary: |_| send(Msg::Lift),
            }
            column { pin: OVER, cut: corner::CARD, enter: opens(still),
                Dial {
                    discs,
                    lit,
                    label: label.clone(),
                    at: (width / 2.0, (STAGE_PAD + RING_ABOVE) * fit),
                    fit,
                    ontouch: touch,
                }
            }
        }
    };
    let aside = wide.then(|| {
        let ring = ring.clone();
        rsx! {
            row { fill: true,
                column { grow: true }
                {ring}
                column { grow: true }
            }
        }
    });
    rsx! {
        column {
            fill: true,
            grow: true,
            least: 0.0,
            onroom: move |e: Event<(f64, f64)>| room.set(*e.data()),
            onsector: |e: Event<Option<u8>>| send(Msg::Stick(*e.data())),
            onback: move |_| if on && lifted { send(Msg::PutDown) },
            onmove: move |e: Event<MenuDir>| match *e.data() {
                MenuDir::Up if up => send(Msg::Leave(MenuDir::Up)),
                MenuDir::Down if down => send(Msg::Leave(MenuDir::Down)),
                // The ring is there.
                MenuDir::Right if wide && !on => send(Msg::Leave(MenuDir::Up)),
                dir @ (MenuDir::Left | MenuDir::Right) if !on => send(Msg::Leave(dir)),
                _ => {}
            },
            ListPage { aside,
                text { style: Type::BODY, tone: Tone::SECOND, "{words}" }
                if !wide {
                    {ring}
                }
                RowCards {
                    rows,
                    waits: true,
                    onpick: |i| send(Msg::Choose(i)),
                    onfocus: |i| send(Msg::On(Some(i))),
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
struct Plate;

impl Painter for Plate {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        surface::rest(canvas, ui, rect, corner::CARD, k);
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
        let lines = self.lines(ctx);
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
            Line::KeyRow => RowSpec::action(c::ring_row_title(), true),
            Line::Reset if self.reset_armed => RowSpec::action(c::ring_reset_confirm(), true),
            Line::Reset => RowSpec::action(c::ring_reset(), true),
        }
    }
}
