//! Background picker: one card per palette, its field in miniature. Reached from the
//! Interface section's Background row.
//!
//! Confirm writes `ui_palette` and saves; the shell recompiles the field on the next
//! frame, so the pick shows behind the cards. The focus plate is the shell's; a card
//! draws no halo of its own.

use crate::el::{Axis, El, Id, Tree};
use crate::glyphs::{Hint, HintKey};
use crate::icons::{by_name, draw_icon};
use crate::palette::{Palette, PALETTES, VIOLET_FIELD};
use crate::pointer::{Pointer, PointerKind};
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::{corner, fill, space, stroke, Fonts, Type};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Canvas, ClipOp, Color4f, Point, RRect, Rect, TileMode};

const GRID: &str = "palette-grid";
const CARD_W: f64 = 236.0;
const CARD_H: f64 = 150.0;
/// A card's name and edge on a pale palette's field, and on a dark one: the card's own ink,
/// not the shell's.
const INK_ON_PALE: Color4f = Color4f::new(0.08, 0.07, 0.12, 1.0);
const INK_ON_DARK: Color4f = Color4f::new(1.0, 1.0, 1.0, 1.0);
/// The check on a chosen card's accent: dark over this luma, else white.
const CHECK_LUMA: f64 = 0.6;
const CHECK_DARK: Color4f = Color4f::new(0.05, 0.05, 0.08, 1.0);

fn card_id(i: usize) -> Id {
    Id::new("palette-card", i)
}

pub(crate) struct PaletteScreen {
    cursor: usize,
    /// Cards as focus targets in a vertical scroll, and what a pointer hits of them. Boxed: the
    /// screen is a variant of one enum.
    tree: Box<Tree>,
}

impl PaletteScreen {
    /// Opens on the palette in force, so Confirm without a move changes nothing.
    pub(crate) fn new(current: &str) -> PaletteScreen {
        PaletteScreen {
            cursor: PALETTES.iter().position(|p| p.id == current).unwrap_or(0),
            tree: Box::default(),
        }
    }

    /// The card drawn under `p`, as last painted.
    fn card_at(&self, p: Pointer) -> Option<usize> {
        let id = self.tree.hit(p.x as f32, p.y as f32)?;
        (0..PALETTES.len()).find(|&i| card_id(i) == id)
    }

    fn apply(&mut self, ctx: &mut Ctx) -> Option<MenuPulse> {
        let id = PALETTES[self.cursor].id;
        let changed = ctx.write(|c| {
            let changed = c.settings.ui_palette != id;
            c.settings.ui_palette = id.to_string();
            changed
        });
        Some(if changed {
            MenuPulse::Confirm
        } else {
            MenuPulse::Boundary
        })
    }

    fn step(&mut self, dir: MenuDir) -> Option<MenuPulse> {
        let to = self.tree.move_focus(dir)?;
        match (0..PALETTES.len()).find(|&i| card_id(i) == to) {
            Some(i) => {
                self.cursor = i;
                Some(MenuPulse::Move)
            }
            None => Some(MenuPulse::Boundary),
        }
    }

    #[cfg(test)]
    pub(crate) fn focused_for_test(&self) -> &'static Palette {
        &PALETTES[self.cursor]
    }
}

impl ScreenView for PaletteScreen {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            // Nothing that way: a thud, not silence.
            MenuEvent::Move(dir) => self.step(dir).or(Some(MenuPulse::Boundary)),
            MenuEvent::Confirm => self.apply(ctx),
            MenuEvent::Back => {
                fx.pop();
                None
            }
            _ => None,
        }
    }

    fn press(&mut self) {
        self.tree.press();
    }

    fn pan(&mut self, p: Pointer) -> bool {
        self.tree.drag(Id::new(GRID, 0), p)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        match p.kind {
            PointerKind::Scroll { up } => {
                let step = if up { -80.0 } else { 80.0 };
                self.tree.pan(Id::new(GRID, 0), step);
                self.tree.release(Id::new(GRID, 0), 0.0);
                true
            }
            // Hover focuses, so the press that follows applies. A touchscreen sends Press
            // with no Move before it: the first press focuses, the second applies.
            PointerKind::Move => match self.card_at(p) {
                Some(i) if i != self.cursor => {
                    self.cursor = i;
                    true
                }
                _ => false,
            },
            PointerKind::Press => match self.card_at(p) {
                Some(i) if i == self.cursor => {
                    fx.cue = self.apply(ctx);
                    true
                }
                Some(i) => {
                    self.cursor = i;
                    fx.cue = Some(MenuPulse::Move);
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        use pf_l10n::console as m;
        let p = &PALETTES[self.cursor];
        let tone = if p.light {
            m::console_palette_tone_light()
        } else {
            m::console_palette_tone_dark()
        };
        let mut said = vec![(p.name)(), tone];
        if ctx.settings.ui_palette == p.id {
            said.push(m::console_palette_selected());
        }
        Some(said.join(", "))
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
            Hint::new(HintKey::Back, pf_l10n::common::common_done()),
        ]
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        let grid = Id::new(GRID, 0);
        let avail = f64::from(rect.width()) - 2.0 * ui.edge(k);
        let gap = space::CARD_GAP * k;
        // At least two across, shrinking the card on a phone rather than stacking one column.
        let cols = (((avail + gap) / (CARD_W * k + gap)).floor() as usize).max(2);
        let cw = ((avail - gap * (cols - 1) as f64) / cols as f64).min(CARD_W * k);
        let ch = cw * CARD_H / CARD_W;
        let grid_w = cw * cols as f64 + gap * (cols - 1) as f64;
        let left = f64::from(rect.left) + (f64::from(rect.width()) - grid_w) / 2.0;
        let air = (12.0 * k) as f32;
        // The viewport reaches the layer's edges and pads back to `rect`, so cards run under
        // the shell's trays and blur there instead of stopping short.
        let view = if crate::blur::active() {
            let clip = canvas.local_clip_bounds().unwrap_or(rect);
            Rect::from_ltrb(
                rect.left,
                clip.top.min(rect.top),
                rect.right,
                clip.bottom.max(rect.bottom),
            )
        } else {
            rect
        };
        let (pad_top, pad_bottom) = (rect.top - view.top + air, view.bottom - rect.bottom + air);

        let current = ctx.settings.ui_palette.clone();
        let mut tree = std::mem::take(&mut self.tree);
        tree.tick(dt as f32);
        let current = &current;
        let rows = PALETTES.chunks(cols).enumerate().map(|(r, chunk)| {
            El::row()
                .gap(gap as f32)
                .children(chunk.iter().enumerate().map(move |(c, p)| {
                    let i = r * cols + c;
                    El::paint(move |canvas, cell| {
                        draw_card(canvas, fonts, p, cell, p.id == current, k);
                    })
                    .id(card_id(i))
                    .focusable((corner::CARD * k * cw / (CARD_W * k)) as f32)
                    .size(cw as f32, ch as f32)
                }))
        });
        let root = El::scroll(grid, Axis::Vertical)
            .gap(gap as f32)
            .style(|s| {
                s.align_items = taffy::AlignItems::START;
                s.padding.left =
                    taffy::LengthPercentage::length((left - f64::from(rect.left)) as f32);
                s.padding.top = taffy::LengthPercentage::length(pad_top);
                s.padding.bottom = taffy::LengthPercentage::length(pad_bottom);
            })
            .children(rows);
        let frame = tree.layout(root, view);
        // The tree glides to centre the focused card's row; a finger parks it.
        let (_, max) = frame.scroll(grid).expect("the grid is a scroll");
        let target = frame
            .rect(card_id(self.cursor))
            .map_or(0.0, |r| (r.center_y() - rect.center_y()).clamp(0.0, max));
        tree.follow(grid, target, ui.reduce_motion);
        tree.set_focus(Some(card_id(self.cursor)));
        if view == rect {
            let scrolled = (tree.offset(grid), max);
            crate::widgets::soft_scroll(canvas, ui, rect, rect, scrolled, k, || {
                tree.paint_focus(canvas, ui, frame, k as f32, dt);
            });
        } else {
            tree.paint_focus(canvas, ui, frame, k as f32, dt);
        }
        self.tree = tree;
    }

    fn title(&self) -> String {
        pf_l10n::console::console_palette_title().into()
    }
}

/// One card: the palette's field in miniature, its name in its own ink, a check when chosen.
fn draw_card(canvas: &Canvas, fonts: &Fonts, p: &Palette, rect: Rect, chosen: bool, k: f64) {
    let radius = (corner::CARD * k * f64::from(rect.width()) / (CARD_W * k)) as f32;
    let rr = RRect::new_rect_xy(rect, radius, radius);
    // A palette's colour as Skia's; it types no colour of its own.
    let rgb = |(r, g, b): (f64, f64, f64), a: f32| Color4f {
        r: r as f32,
        g: g as f32,
        b: b as f32,
        a,
    };
    canvas.save();
    canvas.clip_rrect(rr, ClipOp::Intersect, true);
    // The field's stops, evenly spaced along the card's diagonal: what the shader blends,
    // without the noise. Enough to tell the palettes apart at card size.
    let colors: Vec<Color4f> = p
        .stops
        .unwrap_or(&VIOLET_FIELD)
        .iter()
        .map(|c| rgb(*c, 1.0))
        .collect();
    let mut paint = fill(rgb(p.ground, 1.0));
    paint.set_shader(skia_safe::gradient::shaders::linear_gradient(
        (
            Point::new(rect.left, rect.top),
            Point::new(rect.right, rect.bottom),
        ),
        &skia_safe::gradient::Gradient::new(
            skia_safe::gradient::Colors::new_evenly_spaced(&colors, TileMode::Clamp, None),
            skia_safe::gradient::Interpolation::default(),
        ),
        None,
    ));
    canvas.draw_rect(rect, &paint);
    canvas.restore();
    // Ink is the card's, not the shell's: a pale card under a dark shell still reads.
    let ink = if p.light { INK_ON_PALE } else { INK_ON_DARK };
    let hair = (k.max(1.0)) as f32;
    canvas.draw_rrect(
        rr.with_inset((hair / 2.0, hair / 2.0)),
        &stroke(Color4f { a: 0.22, ..ink }, hair),
    );
    let pad = 16.0 * k;
    fonts.at(Type::TILE, k).draw_clipped(
        canvas,
        (p.name)(),
        f64::from(rect.left) + pad,
        f64::from(rect.bottom) - pad,
        ink,
        f64::from(rect.width()) - 2.0 * pad,
    );
    if chosen {
        let r = (13.0 * k) as f32;
        let (cx, cy) = (rect.right - pad as f32 - r, rect.top + pad as f32 + r);
        canvas.draw_circle((cx, cy), r, &fill(rgb(p.accent, 1.0)));
        let on_accent = if crate::theme::luma(p.accent) > CHECK_LUMA {
            CHECK_DARK
        } else {
            INK_ON_DARK
        };
        if let Some(icon) = by_name("check") {
            draw_icon(canvas, icon, cx, cy, r * 1.3, k as f32, on_accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Outbox;
    use pf_client_core::trust::Settings;

    /// Opens on the palette in force; a pick lands in the store, the same pick is a thud.
    #[test]
    fn confirm_saves_the_focused_palette_once() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        ctx.store.save(ctx.settings);
        let mut s = PaletteScreen::new("graphite");
        assert_eq!(PALETTES[s.cursor].id, "graphite");
        let mut fx = Outbox::default();
        assert!(matches!(
            s.menu(MenuEvent::Confirm, &mut ctx, &mut fx),
            Some(MenuPulse::Confirm)
        ));
        assert_eq!(ctx.store.load().ui_palette, "graphite");
        assert!(matches!(
            s.menu(MenuEvent::Confirm, &mut ctx, &mut fx),
            Some(MenuPulse::Boundary)
        ));
        assert_eq!(
            s.announcement(&ctx).as_deref(),
            Some("Graphite, dark, selected")
        );
        s.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Pop)));
        assert_eq!(
            PaletteScreen::new("chartreuse").cursor,
            0,
            "unknown opens on the default"
        );
    }

    /// With no band to run under, the grid stops at its rect: a card scrolled up past it is
    /// not drawn, and a hover or a press where it was laid out moves nothing.
    #[test]
    fn a_card_scrolled_out_of_view_takes_no_pointer() {
        crate::blur::set_style_override(Some(crate::blur::Style::Off));
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 900)).unwrap();
        let rect = Rect::from_xywh(0.0, 500.0, 900.0, 300.0);
        let last = PALETTES.len() - 1;
        let mut s = PaletteScreen::new(PALETTES[last].id);
        for _ in 0..120 {
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
        crate::blur::set_style_override(None);
        let hidden = (0..last)
            .filter_map(|i| s.tree.rect(card_id(i)))
            .find(|r| r.top >= 0.0 && r.bottom < rect.top)
            .expect("a card laid out above the grid");
        let mut fx = Outbox::default();
        for kind in [PointerKind::Move, PointerKind::Press] {
            let p = Pointer {
                x: f64::from(hidden.center_x()),
                y: f64::from(hidden.center_y()),
                kind,
            };
            assert!(!s.pointer(p, &mut ctx, &mut fx), "{kind:?}");
        }
        assert_eq!(s.cursor, last);
    }
}
