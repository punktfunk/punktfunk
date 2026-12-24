//! Per-frame screen compose and transition.

use crate::anim::approach;
use crate::glyphs::{hint_bar, hint_bar_size, GlyphStyle};
use crate::icons::Icon;
use crate::library::LibraryShared;
use crate::model::HostRow;
use crate::screens::{Bg, Ctx, Outbox, Screen};
use crate::stream::OpenMap;
use crate::theme::{
    fade, scale_for, sized, space, Fonts, Frame, Styled, Tone, Type, EDGE_INSET, HALF_CAP, W,
};
use crate::widgets::{
    tag, text_tab, tray, Lead, Look, Mark, Pill, Size, Tag, Toward, Trail, TAG_ON_CARD,
};
use pf_client_core::menu_nav::{PadBattery, PadInfo};
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
use pf_client_core::sides::Rect as Part;
use pf_client_core::trust;
use skia_safe::{Canvas, Picture, PictureRecorder, Rect};
use std::time::Instant;

use super::{
    Motion, NavKind, Shell, Tab, BOTTOM_BAND, HINT_FOOT, NAV_ENTER_SCALE, NAV_EXIT_SCALE,
    NAV_REVEAL_ALPHA, NAV_SLIDE_DP, TABS, TAB_SLIDE, TOP_BAND,
};
use crate::el::{Axis, El, Id, Tree};
use crate::glyphs::{Hint, HintKey, HINT_PAD};

/// The tab strip's top and height, design units.
const STRIP_TOP: f64 = 32.0;
const STRIP_H: f64 = 36.0;
/// A root tab's label: larger than a section tab's, as a place is to a part of one.
const ROOT_TAB: Type = Type {
    size: 20.0,
    weight: W::Bold,
};
/// A root tab's air on each side of its label, the gap to the next tab, and the corner of the
/// plate behind it, design units: a section tab's.
const TAB_PAD: f64 = 10.0;
const TAB_GAP: f64 = 4.0;
const TAB_CORNER: f64 = 10.0;
/// From the title's baseline to the baseline of the facts line under it, design units.
const TITLE_LINE_DROP: f64 = 22.0;
/// A title's top under the band's top, design units.
const TITLE_TOP: f64 = 18.0;

impl Shell {
    #[allow(clippy::too_many_arguments)]
    /// Test helper: no insets, default scale. Hosts call [`Self::render_in`].
    #[cfg(test)]
    pub(crate) fn render(
        &mut self,
        canvas: &Canvas,
        width: u32,
        height: u32,
        fonts: &Fonts,
        pad: Option<&str>,
        pad_pref: Option<punktfunk_core::config::GamepadPref>,
        pads: &[PadInfo],
    ) {
        self.render_in(
            canvas,
            &crate::console::Viewport::plain(width, height),
            fonts,
            pad,
            pad_pref,
            pads,
        );
    }

    /// One frame of the only console on `canvas`: the paragraph clock ticks, then
    /// [`Self::draw_in`] draws.
    pub(crate) fn render_in(
        &mut self,
        canvas: &Canvas,
        viewport: &crate::console::Viewport,
        fonts: &Fonts,
        pad: Option<&str>,
        pad_pref: Option<punktfunk_core::config::GamepadPref>,
        pads: &[PadInfo],
    ) {
        fonts.begin_frame();
        self.draw_in(canvas, viewport, fonts, pad, pad_pref, pads);
    }

    /// One frame of this console into `part` of the window's one picture, moved and clipped
    /// to it, at the part's scale ([`part_scale`]). Hit boxes and pointers are in the part's own
    /// pixels. The caller ticks `fonts.begin_frame` once per window frame, before the first
    /// console: consoles that share the fonts then keep each other's paragraphs. A part that is
    /// the whole canvas draws exactly as [`Self::render_in`] does; any other part ends with its
    /// seam ([`Self::draw_seam`]).
    #[allow(clippy::too_many_arguments)]
    #[cfg(any(
        test,
        all(any(target_os = "linux", windows), feature = "vulkan-overlay")
    ))]
    pub(crate) fn render_part(
        &mut self,
        canvas: &Canvas,
        part: Part,
        fonts: &Fonts,
        pad: Option<&str>,
        pad_pref: Option<punktfunk_core::config::GamepadPref>,
        pads: &[PadInfo],
    ) {
        let size = canvas.base_layer_size();
        let whole = (part.x, part.y) == (0, 0)
            && (part.w, part.h) == (size.width as u32, size.height as u32);
        if !whole {
            canvas.save();
            canvas.clip_rect(
                skia_safe::Rect::from_xywh(
                    part.x as f32,
                    part.y as f32,
                    part.w as f32,
                    part.h as f32,
                ),
                None,
                false,
            );
            canvas.translate((part.x as f32, part.y as f32));
        }
        let mut viewport = crate::console::Viewport::plain(part.w, part.h);
        viewport.scale = Some(part_scale(part.h, size.height as u32));
        self.draw_in(canvas, &viewport, fonts, pad, pad_pref, pads);
        if !whole {
            self.draw_seam(canvas, part, (size.width, size.height));
            canvas.restore();
        }
    }

    /// A hairline at the edge strength inside `part`, moved to its origin, along each of its
    /// edges that is not the `window`'s edge: the seam that tells this side from its
    /// neighbour. A stream side draws none, so a split of two streams keeps a still overlay.
    #[cfg(any(
        test,
        all(any(target_os = "linux", windows), feature = "vulkan-overlay")
    ))]
    fn draw_seam(&self, canvas: &Canvas, part: Part, (ww, wh): (i32, i32)) {
        let line = (crate::theme::HAIRLINE * self.last_k).round().max(1.0) as f32;
        let (w, h) = (part.w as f32, part.h as f32);
        let mut seam = skia_safe::PathBuilder::new();
        let edges = [
            (part.x > 0, Rect::from_xywh(0.0, 0.0, line, h)),
            (part.y > 0, Rect::from_xywh(0.0, 0.0, w, line)),
            (
                part.x + part.w < ww as u32,
                Rect::from_xywh(w - line, 0.0, line, h),
            ),
            (
                part.y + part.h < wh as u32,
                Rect::from_xywh(0.0, h - line, w, line),
            ),
        ];
        for (_, r) in edges.iter().filter(|(inner, _)| *inner) {
            seam.add_rect(r, None, None);
        }
        // One path: where two lines cross, the corner fills once.
        let ink = crate::theme::fill(self.ui.fg(crate::theme::EDGE));
        canvas.draw_path(&seam.detach(), &ink);
    }

    /// The compact `map` over the whole `w` × `h` window, at the console's scale for its height. It
    /// stands over the band each console keeps for its hint bar, so no bar shows cut beside it.
    pub(crate) fn over_window<'a>(
        &'a self,
        map: &'a mut crate::Map,
        (w, h): (u32, u32),
        pads: &'a [PadInfo],
    ) -> OpenMap<'a> {
        let k = sized(scale_for(f64::from(h)), f64::from(h), self.ui_size());
        OpenMap {
            map,
            ui: &self.ui,
            area: Rect::from_wh(w as f32, (f64::from(h) - BOTTOM_BAND * k) as f32),
            k,
            pads,
        }
    }

    /// `compact`, else this console's open map, alone in a `w` × `h` canvas at the scale of its
    /// height, ticking this console's clock as a frame does. `false` with no map to draw.
    pub(crate) fn draw_map_alone(
        &mut self,
        canvas: &Canvas,
        compact: Option<&mut crate::Map>,
        (w, h): (u32, u32),
        fonts: &Fonts,
        pads: &[PadInfo],
    ) -> bool {
        let dt = self.tick();
        let Some(map) = compact.or(self.map.as_mut()) else {
            return false;
        };
        let k = scale_for(f64::from(h));
        let area = Rect::from_wh(w as f32, h as f32);
        map.draw(canvas, &self.ui, fonts, area, 0.0, pads, k, dt);
        true
    }

    /// What this console gives its stream in a `w` × `h` part of a window `window_h` px high: the look
    /// it last drew in, and its map while that is open, at the scale the console draws at in that
    /// part ([`part_scale`]).
    #[cfg(any(
        test,
        all(any(target_os = "linux", windows), feature = "vulkan-overlay")
    ))]
    pub(crate) fn over_stream<'a>(
        &'a mut self,
        (w, h): (u32, u32),
        window_h: u32,
        pads: &'a [PadInfo],
    ) -> (&'a Frame, Option<OpenMap<'a>>) {
        let k = sized(part_scale(h, window_h), f64::from(h), self.ui_size());
        let ui = &self.ui;
        let map = self.map.as_mut().map(|map| OpenMap {
            map,
            ui,
            area: Rect::from_wh(w as f32, h as f32),
            k,
            pads,
        });
        (ui, map)
    }

    /// Seconds since this console's last frame, at most 0.05, and the clock set to now; under
    /// test the fake clock's step.
    fn tick(&mut self) -> f64 {
        let now = Instant::now();
        let dt = (self.last_frame.replace(now))
            .map_or(1.0 / 60.0, |t| (now - t).as_secs_f64().clamp(0.0, 0.05));
        #[cfg(test)]
        let dt = match self.fake_clock.as_mut() {
            Some((t, step)) => {
                *t += *step;
                *step
            }
            None => dt,
        };
        dt
    }

    /// One frame on the canvas as the caller placed and clipped it. The backdrop paints the
    /// viewport's full size; chrome and content lay out inside the insets by one canvas
    /// translate — screens never see insets. `k` is `viewport.scale`, else [`scale_for`] the
    /// full height, [`sized`] by [`Shell::ui_size`]. A band's copy of the surface stays inside
    /// the canvas's clip. A side of a split with nobody on it says so on a card over its screen.
    fn draw_in(
        &mut self,
        canvas: &Canvas,
        viewport: &crate::console::Viewport,
        fonts: &Fonts,
        pad: Option<&str>,
        pad_pref: Option<punktfunk_core::config::GamepadPref>,
        pads: &[PadInfo],
    ) {
        let dt = self.tick();
        self.sync();
        self.tick_touch();
        self.tick_ok();
        // A save by another console over the same store shows from this frame on.
        if let Some(fresh) = self.store.load_if_changed(&mut self.settings_seen) {
            self.settings = fresh;
        }
        // Everything this frame draws reads the frame built here. A local too: `LayerEnv`
        // mut-borrows `settings`, so the transition arms cannot read the field.
        let reduce = self.reduce_motion();
        let reduced_ui = crate::screens::settings::rows::reduce_ui_res(
            &self.settings,
            self.device.platform,
            self.device.fallback_ui,
        );
        let side = f64::from(viewport.insets.left);
        self.ui = self.ui.next(self.backdrop.ink, reduce, reduced_ui, side);
        self.ui.part = canvas.device_clip_bounds();
        // A field that closed takes its text in progress with it.
        if !self.editing() {
            self.preedit.clear();
        }
        self.ui.preedit.clone_from(&self.preedit);
        self.pads = pads.to_vec();
        if !self.device.platform.facts().player_rules {
            crate::screens::players::number_in_list_order(&mut self.pads);
        }
        self.follow_change_order();
        // While the window is split, a controller on another side speaks there, not here.
        let this = (self.split.as_ref()).filter(|s| s.split()).map(|s| s.this);
        let here = |p: &PadInfo| this.is_none() || p.side.is_none() || p.side == this;
        if let Some((text, number)) = self.pad_watch.step(&self.pads, here) {
            self.show_pad_toast(text, number);
        }
        self.glyphs = glyph_style(self.input_source, pad_pref, self.device.platform);
        self.ui.glyphs = self.glyphs;
        // The chip names the connected pad, rebuilt only when it changes; with none there
        // is nothing to say. `PadInfo` has no `PartialEq` in its crate.
        if self.chip.as_deref() != pad {
            self.chip = pad.map(str::to_owned);
        }

        let (full_w, full_h) = (f64::from(viewport.width), f64::from(viewport.height));
        let ins = viewport.insets;
        // Scale from FULL height even under insets: a landscape cutout is a side
        // inset and must not shrink type.
        let base = viewport.scale.unwrap_or_else(|| scale_for(full_h));
        let k = sized(base, full_h, self.ui_size());
        // Layout origin is the safe-area top-left. Pointers enter the same space
        // via `last_insets` in `Shell::pointer`.
        let (w, h) = (
            full_w - f64::from(ins.left) - f64::from(ins.right),
            full_h - f64::from(ins.top) - f64::from(ins.bottom),
        );
        self.last_insets = (ins.left, ins.top);
        self.last_full = (full_w as f32, full_h as f32);
        self.last_k = k;
        let t = self.t();

        // `None` is settled (`Motion::None`). A reversed push pops its screen here;
        // a completed pop drops the one it was carrying.
        let motion_p = self.advance_nav(dt);

        // One shader pass: form screens quiet the same field via a chased `calm`
        // uniform. Not a second backdrop.
        let bg_target = match self.stack.last().expect("non-empty").background() {
            Bg::Aurora => 0.0,
            Bg::Form => 1.0,
        };
        self.backdrop.bg_mix = approach(self.backdrop.bg_mix, bg_target, dt, fade::FIELD);
        if (self.backdrop.bg_mix - bg_target).abs() < 0.005 {
            self.backdrop.bg_mix = bg_target;
        }
        self.draw_aurora(canvas, full_w, full_h, t, self.backdrop.bg_mix);
        // Translate only when inset: with none this is the desktop canvas, and
        // screenshot dumps stay byte-identical.
        let inset = ins.left != 0.0 || ins.top != 0.0;
        if inset {
            canvas.save();
            canvas.translate((ins.left, ins.top));
        }

        // The hint bar's band where a hint bar can show.
        let bottom = if self.glyphs == GlyphStyle::Remote {
            EDGE_INSET
        } else {
            BOTTOM_BAND
        };
        let content = Rect::from_ltrb(
            0.0,
            (TOP_BAND * k) as f32,
            w as f32,
            (h - bottom * k) as f32,
        );
        // The chip names the connected pad, so it draws that pad's family whatever drove last.
        let mark =
            crate::glyphs::device_icon(Some(pad_pref.unwrap_or_default()), self.device.platform);
        let battery = self.pads.first().and_then(|p| p.battery);
        let low = self
            .pads
            .first()
            .is_some_and(crate::screens::players::battery_low);
        // Where the tabs end unscrolled, with their air and the gap after them: a chip
        // reaching past it gives way, step by step ([`chip_steps`]), until it fits or is least.
        // This is the tab row's chip: beside a title the title gives way instead.
        let (edge, gap) = (self.ui.edge(k), space::CONTROL_GAP * k);
        let tabs_end = edge + tabs_run(fonts, TAB_PAD * k, TAB_GAP * k, k) + gap;
        let tags = player_tags(&self.pads);
        let own: Vec<u8> = (self.pads.iter())
            .filter(|p| this.is_some() && p.side == this)
            .filter_map(|p| p.number)
            .collect();
        let fewer = fewer_tags(&tags, &own);
        let steps = chip_steps(self.chip.as_deref(), mark, (battery, low), &tags, &fewer);
        let widths: Vec<f64> = steps.iter().map(|c| c.measure(fonts, k)).collect();
        let pick = |fits: &dyn Fn(f64) -> bool| {
            (widths.iter().position(|&cw| fits(cw))).unwrap_or(widths.len().saturating_sub(1))
        };
        let mut at = pick(&|cw| tabs_end <= w - edge - cw);
        // Where even the least chip leaves the tabs short, the row's air tightens: the space
        // between two labels never under the mark gap. Short even then, the chip goes where
        // that lets the row fit.
        let air = (2 * TABS.len()) as f64 * TAB_PAD + (TABS.len() - 1) as f64 * TAB_GAP;
        let least = space::MARK_GAP / (2.0 * TAB_PAD + TAB_GAP);
        // With no chip the row's last pad stands on the margin, as its first does.
        let share = |cw: Option<f64>| {
            let bare = w - 2.0 * edge - tabs_run(fonts, 0.0, 0.0, k);
            match cw {
                Some(cw) => (bare - cw) / ((air + space::CONTROL_GAP) * k),
                None => bare / ((air - 2.0 * TAB_PAD) * k),
            }
        };
        if share(widths.get(at).copied()) < least && share(None) >= least {
            at = widths.len();
        }
        let chip_w = widths.get(at).copied();
        let chip_left = chip_w.map(|cw| w - edge - cw);
        let tab_air = share(chip_w).clamp(least, 1.0);
        let games_ok = self.games_host().is_some();
        let (tab, strip_focus) = (self.tab, self.strip_focus);
        // A takeover or the map owns the buttons while up: the screen's legend would name
        // buttons it ignores. The map's own hints stand in its sheet.
        let show_hints = self.takeover().is_none() && self.map.is_none();
        let bar_shown = 1.0 - self.toast_on_bar(t);
        let (field_t, detail) = (self.field_clock(t), self.field_detail());
        let mut env = LayerEnv {
            strip: &mut self.strip,
            field: Field {
                backdrop: &self.backdrop,
                size: (full_w, full_h),
                t: field_t,
                calm: self.backdrop.bg_mix,
                detail,
                from: (ins.left, ins.top),
            },
            tab,
            strip_focus,
            games_ok,
            canvas,
            w,
            h,
            content,
            k,
            strip_chip: at,
            chip_left,
            tab_air,
            dt,
            fonts,
            hosts: &self.hosts,
            library: &self.library,
            console: &self.console,
            settings: &mut self.settings,
            store: &*self.store,
            pads: &self.pads,
            streaming: self.console.streaming(),
            bluetooth_off: self.console.bluetooth_off(),
            keyboard: self.console.keyboard(),
            device: &self.device,
            t,
            profiles: &self.profiles,
            split: self.split.as_ref(),
            ui: &self.ui,
            glyphs: self.glyphs,
            show_hints,
            bar_shown,
            root_targets: None,
            chip_widths: widths.clone(),
        };
        // A bar whose hints wrap rises over its band: the content ends above its top row.
        if let Some(top) = self.stack.last() {
            let band = if self.stack.len() == 1 {
                Band::Strip
            } else {
                Band::Title
            };
            env.content.bottom -= env.bar_rise(top, band) as f32;
        }
        self.hint_rects.clear();
        // Reduced motion keeps the crossfade (an instant swap loses the only spatial
        // cue) and drops slide/scale.
        let slide = |d: f64| if reduce { 0.0 } else { d };
        // A tab's root shows the strip where a pushed screen shows its title.
        let band = |i: usize| if i == 0 { Band::Strip } else { Band::Title };
        let zoom = |s: f64| if reduce { 1.0 } else { s };
        let mut chrome = Vec::with_capacity(2);
        match (&mut self.motion, motion_p) {
            (
                Motion::Nav {
                    kind: NavKind::Push,
                    leaving,
                    ..
                },
                Some(p),
            ) => {
                let n = self.stack.len();
                let enter_scale = zoom(NAV_ENTER_SCALE + (1.0 - NAV_ENTER_SCALE) * p);
                let enter_slide = slide(NAV_SLIDE_DP * k * (1.0 - p));
                let recede = zoom(1.0 - (1.0 - NAV_EXIT_SCALE) * p);
                if let Some(replaced) = leaving.as_mut() {
                    // REPLACE paints the swapped-out screen. Painting stack n-2 recedes its
                    // parent, so "Edit…" would flash the host list under the incoming editor.
                    let b = band(n - 1);
                    chrome.push(env.paint(replaced.as_mut(), 1.0 - p, 0.0, 0.0, recede, b));
                    let top = &mut self.stack[n - 1];
                    chrome.push(env.paint(top, p, 0.0, enter_slide, enter_scale, b));
                } else if n >= 2 {
                    let (below, top) = self.stack.split_at_mut(n - 1);
                    let b = band(n - 2);
                    chrome.push(env.paint(&mut below[n - 2], 1.0 - p, 0.0, 0.0, recede, b));
                    let t = Band::Title;
                    chrome.push(env.paint(&mut top[0], p, 0.0, enter_slide, enter_scale, t));
                } else {
                    let root = &mut self.stack[0];
                    let b = Band::Strip;
                    chrome.push(env.paint(root, p, 0.0, enter_slide, enter_scale, b));
                }
            }
            (
                Motion::Nav {
                    kind: NavKind::Pop,
                    leaving: Some(leaving),
                    ..
                },
                Some(p),
            ) => {
                let n = self.stack.len();
                chrome.push(env.paint(
                    &mut self.stack[n - 1],
                    NAV_REVEAL_ALPHA + (1.0 - NAV_REVEAL_ALPHA) * p,
                    0.0,
                    0.0,
                    zoom(NAV_EXIT_SCALE + (1.0 - NAV_EXIT_SCALE) * p),
                    band(n - 1),
                ));
                let dy = slide(NAV_SLIDE_DP * k * p);
                chrome.push(env.paint(leaving.as_mut(), 1.0 - p, 0.0, dy, 1.0, Band::Title));
            }
            // A tab switch: the new root slides in a quarter width from the side it sits on.
            // Both roots ask for the strip, so it holds still at full strength.
            (Motion::Tab { from, .. }, Some(p)) => {
                let dir = if from.index() < tab.index() {
                    1.0
                } else {
                    -1.0
                };
                let dx = |x: f64| slide(x * w * TAB_SLIDE);
                if let Some(old) = self.parked[from.index()].as_mut() {
                    chrome.push(env.paint(old, 1.0 - p, dx(-dir * p), 0.0, 1.0, Band::Strip));
                }
                let n = self.stack.len();
                let root = &mut self.stack[n - 1];
                chrome.push(env.paint(root, p, dx(dir * (1.0 - p)), 0.0, 1.0, Band::Strip));
            }
            _ => {
                let n = self.stack.len();
                let top = &mut self.stack[n - 1];
                chrome.push(env.paint(top, 1.0, 0.0, 0.0, 1.0, band(n - 1)));
            }
        }
        // Only a settled top screen publishes hint hit-boxes: mid-transition two legends
        // share the band, so a reported rect is not necessarily the one under the pointer.
        let settled = chrome.len() == 1 && chrome[0].alpha >= 0.999;
        #[cfg(test)]
        crate::textprobe::layer();
        let rects = env.chrome(&chrome);
        if settled {
            self.hint_rects = rects;
        }
        self.root_targets = env.root_targets;

        // Each layer's chip fades with it: a push or pop crossfades two shapes and never
        // swaps one when it ends. Layers that pick the same shape draw it once, whole.
        let mut chips: Vec<(usize, f64)> = Vec::new();
        for c in &chrome {
            match chips.iter_mut().find(|(at, _)| *at == c.chip) {
                Some((_, alpha)) => *alpha += c.alpha,
                None => chips.push((c.chip, c.alpha)),
            }
        }
        self.chip_rect = None;
        let mut most = 0.0;
        for (at, alpha) in chips {
            let (Some(chip), Some(&bw)) = (steps.get(at), widths.get(at)) else {
                continue;
            };
            let bh = Size::Chip.h() * k;
            // Centred on the tabs' line.
            let top = (STRIP_TOP + STRIP_H / 2.0) * k - bh / 2.0;
            let rect = Rect::from_xywh((w - edge - bw) as f32, top as f32, bw as f32, bh as f32);
            if open_at(canvas, alpha.min(1.0)) {
                chip.paint(canvas, &self.ui, fonts, rect, k);
                canvas.restore();
            }
            if alpha >= most {
                (most, self.chip_rect) = (alpha, Some(rect));
            }
        }

        if self.nobody_here() {
            let n = crate::widgets::notice::Notice {
                lead: crate::widgets::notice::Lead::None,
                title: pf_l10n::console::console_side_nobody_title(),
                line: pf_l10n::console::console_side_no_controller_body(),
                buttons: &[],
            };
            let area = Rect::from_wh(w as f32, h as f32);
            crate::widgets::notice::draw_card(canvas, &self.ui, fonts, &n, area, k);
        }

        #[cfg(test)]
        crate::textprobe::layer();
        self.draw_overlays(canvas, w, h, k, dt, t, fonts);
        // The map's card stays clear of the tabs and the chip.
        if let Some(map) = &mut self.map {
            let area = Rect::from_wh(w as f32, h as f32);
            let top = (TOP_BAND * k) as f32;
            map.draw(canvas, &self.ui, fonts, area, top, &self.pads, k, dt);
        }
        if inset {
            canvas.restore();
        }
        self.take_asked();
    }

    /// Applies what the screens of this frame asked for. One under the top one keeps it until it is
    /// the top one. One that leaves has no say any more in where the player goes.
    fn take_asked(&mut self) {
        if let Motion::Nav {
            leaving: Some(left),
            ..
        } = &mut self.motion
        {
            let asked = left.view_mut().asked().map(std::mem::take);
            let asked = asked.unwrap_or_default();
            self.apply(Outbox {
                cmds: asked.cmds,
                toast: asked.toast,
                copy: asked.copy,
                action: asked.action,
                ..Outbox::default()
            });
        }
        let top = self.stack.last_mut().map(Screen::view_mut);
        if let Some(asked) = top.and_then(|s| s.asked()).map(std::mem::take) {
            self.apply(asked);
        }
    }

    /// This console's side of a split window has no controller and not the keyboard on it.
    fn nobody_here(&self) -> bool {
        let Some(split) = self.split.as_ref().filter(|s| s.split()) else {
            return false;
        };
        let this = split.sides.iter().find(|f| f.side == split.this);
        this.is_some_and(|f| f.pads.is_empty() && !f.keyboard)
    }
}

/// One tag per controller in use, by number, each marked when its battery is low. Two or more
/// put them in the chip in place of a name.
pub(super) fn player_tags(pads: &[PadInfo]) -> Vec<Tag> {
    let mut tags: Vec<Tag> = (pads.iter().filter(|p| p.held.is_none()))
        .filter_map(|p| {
            let low = crate::screens::players::battery_low(p);
            p.number.map(|n| Tag {
                low,
                ..Tag::player(n)
            })
        })
        .collect();
    tags.sort_by_key(|t| t.number);
    tags
}

/// The chip's shapes from the widest to the least, in the order they give way to the tabs.
/// One controller: its mark, name and charge, then the mark and charge; then, its charge low
/// (`battery`'s flag), the charge alone and its marked tag, else the mark alone. Two or more:
/// the mark and the tags, then the tags alone, then fewer tags (`fewer`).
fn chip_steps<'a>(
    name: Option<&'a str>,
    mark: Icon,
    (battery, low): (Option<PadBattery>, bool),
    tags: &'a [Tag],
    fewer: &'a [Vec<Tag>],
) -> Vec<Pill<'a>> {
    let tagged = |tags| Pill::new(Size::Chip, Look::Float, "").trail(Trail::Tags(tags));
    if tags.len() < 2 {
        return name.map_or_else(Vec::new, |name| {
            let mut steps = vec![chip_pill(name, mark, battery), chip_pill("", mark, battery)];
            let bare = Pill::new(Size::Chip, Look::Float, "");
            steps.extend(battery.map(|b| match low {
                true => bare.trail(Trail::Battery(b)),
                false => bare.lead(Lead::Mark(Mark::Pad(mark))),
            }));
            steps.extend((battery.is_some() && low && !tags.is_empty()).then(|| tagged(tags)));
            steps
        });
    }
    let mut steps = vec![tagged(tags).lead(Lead::Mark(Mark::Pad(mark))), tagged(tags)];
    steps.extend(fewer.iter().map(|t| tagged(t)));
    steps
}

/// `tags` cut to one fewer at a time, down to one: this side's own players (`own`) stay
/// longest, then the lowest numbers. Each keeps the number order.
fn fewer_tags(tags: &[Tag], own: &[u8]) -> Vec<Vec<Tag>> {
    let mut rank = tags.to_vec();
    rank.sort_by_key(|t| (!own.contains(&t.number), t.number));
    (1..tags.len())
        .rev()
        .map(|n| {
            let mut kept = rank[..n].to_vec();
            kept.sort_by_key(|t| t.number);
            kept
        })
        .collect()
}

/// How a title lies in the band, px: where its words start and how wide they may run, its
/// type, its lines, and how far its last line lies under its first.
pub(crate) struct TitleShape {
    x: f64,
    max_w: f64,
    style: Type,
    pub(crate) lines: usize,
    below: f64,
    /// The first baseline, under the band's top.
    baseline: f64,
    /// Where its last ink ends, the facts line's included, under the band's top.
    pub(crate) foot: f64,
}

/// `title`'s shape `max_w` wide beside the chip, after a player's tag where it has one
/// (`tagged`), with a facts line under it where it has one (`line`). It takes the title size
/// where it fits on one line, else the section size, wrapping where even that is too long.
pub(crate) fn title_shape(
    ui: &Frame,
    fonts: &Fonts,
    title: &str,
    tagged: bool,
    line: bool,
    max_w: f64,
    k: f64,
) -> TitleShape {
    let (mut x, mut max_w) = (ui.edge(k), max_w);
    if tagged {
        let step = (TAG_ON_CARD + space::CONTROL_GAP) * k;
        (x, max_w) = (x + step, max_w - step);
    }
    let fits = |t: Type| f64::from(fonts.at(t, k).measure(title)) <= max_w;
    let style = if fits(Type::TITLE) {
        Type::TITLE
    } else {
        Type::SECTION
    };
    let (weight, size, ink) = (style.weight, style.size * k, ui.ink(Tone::FULL));
    let one = fonts.title_height(title, weight, size, ink, f64::INFINITY);
    let h = match fits(style) {
        true => one,
        false => fonts.title_height(title, weight, size, ink, max_w),
    };
    let top = TITLE_TOP * k;
    let baseline = top - f64::from(fonts.font(weight, size).metrics().1.ascent);
    let below = h - one;
    let facts = || {
        let (w, size) = (Type::CAPTION.weight, Type::CAPTION.size * k);
        let descent = f64::from(fonts.font(w, size).metrics().1.descent);
        baseline + below + TITLE_LINE_DROP * k + descent
    };
    TitleShape {
        x,
        max_w,
        style,
        lines: (h / one).round() as usize,
        below,
        baseline,
        foot: if line { facts().max(top + h) } else { top + h },
    }
}

/// A screen's title in the band's top left, laid as [`title_shape`] lays it, after its player's
/// `tag` where it has one: a title is never cut. A facts `line` stands under its last line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn screen_title(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    title: &str,
    tag_before: Option<Tag>,
    line: Option<&str>,
    max_w: f64,
    k: f64,
) {
    let shape = title_shape(
        ui,
        fonts,
        title,
        tag_before.is_some(),
        line.is_some(),
        max_w,
        k,
    );
    let TitleShape {
        x, max_w, style, ..
    } = shape;
    let (top, ink) = (TITLE_TOP * k, ui.ink(Tone::FULL));
    let (weight, size) = (style.weight, style.size * k);
    // The tag's middle on the title's capitals.
    if let Some(t) = tag_before {
        let side = TAG_ON_CARD * k;
        let cy = shape.baseline - size * HALF_CAP;
        let left = ui.edge(k);
        let at = Rect::from_xywh(
            left as f32,
            (cy - side / 2.0) as f32,
            side as f32,
            side as f32,
        );
        tag(canvas, ui, fonts, t, at);
    }
    match shape.lines {
        1 => fonts.heading(canvas, title, weight, size, ink, x, top, max_w),
        _ => _ = fonts.title(canvas, title, weight, size, ink, x, top, max_w),
    }
    if let Some(line) = line {
        let base = shape.baseline + shape.below + TITLE_LINE_DROP * k;
        let facts = fonts.at(Type::CAPTION, k);
        facts.draw_clipped(canvas, line, x, base, ui.ink(Tone::SECOND), max_w);
    }
}

/// The controller chip: the pad's mark, its name, and its charge where it reports one.
fn chip_pill(name: &str, mark: Icon, battery: Option<PadBattery>) -> Pill<'_> {
    let pill = Pill::new(Size::Chip, Look::Float, name).lead(Lead::Mark(Mark::Pad(mark)));
    battery.map_or(pill, |b| pill.trail(Trail::Battery(b)))
}

/// A root tab's width, px: its label and `pad` px of air on each side.
fn tab_width(label: Styled, tab: Tab, pad: f64) -> f64 {
    f64::from(label.measure(tab.name())) + 2.0 * pad
}

/// The root tabs from the first one's left edge to the last one's right, px, each with `pad`
/// px of air round its label and `gap` px to the next.
fn tabs_run(fonts: &Fonts, pad: f64, gap: f64, k: f64) -> f64 {
    let label = fonts.at(ROOT_TAB, k);
    let gaps = gap * (TABS.len() - 1) as f64;
    TABS.iter()
        .map(|&tab| tab_width(label, tab, pad))
        .sum::<f64>()
        + gaps
}

/// The root tabs' sideways scroll.
fn tabs_id() -> Id {
    Id::new("root-tabs", 0)
}

/// What a layer asks the band above its content to show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Band {
    Title,
    Strip,
}

/// One layer's request of the fixed chrome, at the layer's alpha.
struct Chrome {
    alpha: f64,
    band: Band,
    title: Option<String>,
    /// A player's tag before the title.
    tag: Option<Tag>,
    /// The facts line under the title.
    line: Option<String>,
    hints: Vec<Hint>,
    /// How far into the content the top and bottom trays reach for this screen, and the
    /// screen's own chrome to draw over them, recorded while the layer painted.
    pinned: (f32, f32),
    pinned_pic: Option<Picture>,
    /// The chip step this screen settles beside, and its title's room, px.
    chip: usize,
    room: f64,
}

/// The scale a console draws at in a part `h` px high of a window `window_h` px high, before
/// the interface size: [`scale_for`] its height, at least [`crate::theme::SIDE_FLOOR`] in a part
/// shorter than the window.
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
pub(crate) fn part_scale(h: u32, window_h: u32) -> f64 {
    let k = scale_for(f64::from(h));
    match h < window_h {
        true => k.max(crate::theme::SIDE_FLOOR),
        false => k,
    }
}

/// How far the top and bottom trays reach into the content: the furthest any screen asks,
/// scaled by how far that screen has faded in, so a tray recedes with the screen it serves.
fn tray_reach(layers: &[Chrome]) -> (f32, f32) {
    let reach = |pick: fn(&Chrome) -> f32| {
        layers
            .iter()
            .map(|c| pick(c) * c.alpha.clamp(0.0, 1.0) as f32)
            .fold(0.0, f32::max)
    };
    (reach(|c| c.pinned.0), reach(|c| c.pinned.1))
}

pub(super) fn pill_id(tab: Tab) -> Id {
    Id::new(tab.id(), 0)
}

/// The legend keeps the shortcuts the device in hand has: Y, X, the shoulders (tabs, on a
/// root) and named keys. OK and the directions are what the focus plate already says; a
/// pad's Back is on the pad. A screen that `names_every_key` keeps those too. A remote has
/// none of these, so it shows no bar. A keyboard keeps Back: for a mouse the legend is the
/// only exit. So does a device keyed as a remote with no Back button to press
/// (`no_back_button`): a tap on the legend is its way back. Where the host splits the screen
/// (`map`), the legend ends on ☰, the map: a pad's button, or a keyboard's click.
fn shortcuts(
    hints: Vec<Hint>,
    glyphs: GlyphStyle,
    root: bool,
    no_back_button: bool,
    map: bool,
    names_every_key: bool,
) -> Vec<Hint> {
    if glyphs == GlyphStyle::Remote {
        return if no_back_button {
            hints
                .into_iter()
                .filter(|h| h.key == HintKey::Back)
                .collect()
        } else {
            Vec::new()
        };
    }
    let mut kept: Vec<Hint> = hints
        .into_iter()
        .filter(|h| match h.key {
            _ if names_every_key => true,
            HintKey::Secondary | HintKey::Tertiary | HintKey::Key(_) => true,
            HintKey::Back => glyphs == GlyphStyle::Keyboard,
            _ => false,
        })
        .collect();
    if root {
        kept.insert(
            0,
            Hint::new(HintKey::Shoulders, pf_l10n::console::console_hint_tabs()),
        );
    }
    if map {
        kept.push(Hint::new(
            HintKey::Menu,
            pf_l10n::console::console_map_title(),
        ));
    }
    kept
}

/// The device is keyed as a remote, but has no Back button to press.
fn no_back_button(device: &crate::screens::Device) -> bool {
    !device.platform.facts().back_button.given(device.tv)
}

/// One screen layer's paint args, so each `paint` borrows `Shell` fields disjointly.
/// The field as the frame drew it: its size, clock, calm and detail, and where it stands from
/// the layers' origin.
struct Field<'a> {
    backdrop: &'a super::backdrop::Backdrop,
    size: (f64, f64),
    t: f64,
    calm: f64,
    detail: super::backdrop::Detail,
    from: (f32, f32),
}

struct LayerEnv<'a> {
    strip: &'a mut Tree,
    /// The field, to draw again over a title band.
    field: Field<'a>,
    tab: Tab,
    strip_focus: bool,
    /// Games has a paired host to show.
    games_ok: bool,
    canvas: &'a Canvas,
    w: f64,
    h: f64,
    content: Rect,
    k: f64,
    /// The chip step beside the tab row; past the last step, none.
    strip_chip: usize,
    /// The tab row's chip's left edge, px, when it shows: the tabs scroll short of it.
    chip_left: Option<f64>,
    /// The share of its air the root tabs' row keeps, its tabs' and the gap to the chip
    /// alike: 1, or less where the row is short of room.
    tab_air: f64,
    dt: f64,
    fonts: &'a Fonts,
    hosts: &'a [HostRow],
    library: &'a LibraryShared,
    console: &'a crate::model::ConsoleShared,
    settings: &'a mut trust::Settings,
    store: &'a dyn crate::store::SettingsStore,
    pads: &'a [PadInfo],
    streaming: bool,
    bluetooth_off: bool,
    keyboard: bool,
    device: &'a crate::screens::Device,
    t: f64,
    profiles: &'a crate::screens::profiles::ProfileBook,
    split: Option<&'a crate::screens::map::Split>,
    ui: &'a Frame,
    glyphs: GlyphStyle,
    show_hints: bool,
    /// How much of the hint bar shows, 0–1: a toast in a short side takes its band.
    bar_shown: f64,
    /// Focus targets the tab root placed, once its layer paints.
    root_targets: Option<usize>,
    /// The chip's steps' widths, px, from the widest.
    chip_widths: Vec<f64>,
}

/// A title's room, px, in a band `w` px wide beside a chip `chip` px wide. The 0.35 w floor
/// stops a long chip from squeezing the title to nothing.
fn title_room(w: f64, edge: f64, k: f64, chip: Option<f64>) -> f64 {
    (w - 2.0 * edge - chip.unwrap_or(0.0) - space::CONTROL_GAP * k).max(w * 0.35)
}

/// Opens a draw at `alpha`: a layer when faded, a plain save when whole. False, and
/// nothing opened, when there is nothing to see; the caller restores only on true.
fn open_at(canvas: &Canvas, alpha: f64) -> bool {
    if alpha < 0.001 {
        return false;
    }
    if alpha < 0.999 {
        crate::theme::save_layer_alpha(canvas, None, alpha as f32);
    } else {
        canvas.save();
    }
    true
}

impl LayerEnv<'_> {
    /// How far `screen`'s hint bar in `band` rises over the bar's band, px: the height its
    /// hints take past one row where they wrap.
    fn bar_rise(&mut self, screen: &Screen, band: Band) -> f64 {
        if !self.show_hints {
            return 0.0;
        }
        let ctx = Ctx {
            hosts: self.hosts,
            library: self.library,
            console: self.console,
            settings: self.settings,
            store: self.store,
            pads: self.pads,
            streaming: self.streaming,
            bluetooth_off: self.bluetooth_off,
            keyboard: self.keyboard,
            device: self.device,
            t: self.t,
            profiles: self.profiles,
            split: self.split,
            ui: self.ui,
        };
        let hints = shortcuts(
            screen.view().hints(&ctx),
            self.glyphs,
            band == Band::Strip,
            no_back_button(ctx.device),
            self.split.is_some(),
            screen.view().names_every_key(),
        );
        let (k, room) = (self.k, self.w - 2.0 * self.ui.edge(self.k));
        let tall = hint_bar_size(self.fonts, &hints, self.glyphs, room, k).1;
        tall - hint_bar_size(self.fonts, &hints, self.glyphs, f64::INFINITY, k).1
    }

    /// `screen`'s title, whether a player's tag stands before it, and whether a facts line
    /// stands under it.
    fn title_of(&mut self, screen: &Screen) -> (String, bool, bool) {
        let ctx = Ctx {
            hosts: self.hosts,
            library: self.library,
            console: self.console,
            settings: self.settings,
            store: self.store,
            pads: self.pads,
            streaming: self.streaming,
            bluetooth_off: self.bluetooth_off,
            keyboard: self.keyboard,
            device: self.device,
            t: self.t,
            profiles: self.profiles,
            split: self.split,
            ui: self.ui,
        };
        let view = screen.view();
        let tagged = view.title_tag(&ctx).is_some();
        (view.title(), tagged, view.title_line(&ctx).is_some())
    }

    /// The chip step `screen`'s title settles beside, and the title's room there: the widest
    /// step that leaves the title two lines at most, else the least.
    fn settled_title(&mut self, screen: &Screen) -> (usize, f64) {
        let (title, tagged, line) = self.title_of(screen);
        let (edge, k) = (self.ui.edge(self.k), self.k);
        let room = |cw: Option<f64>| title_room(self.w, edge, k, cw);
        let lines = |cw| title_shape(self.ui, self.fonts, &title, tagged, line, room(cw), k).lines;
        let widths = &self.chip_widths;
        let at = (widths.iter().position(|&cw| lines(Some(cw)) <= 2))
            .unwrap_or(widths.len().saturating_sub(1));
        (at, room(widths.get(at).copied()))
    }

    /// One screen's content as a unit: fade, slide, scale about centre. The band and
    /// legend stay out of the layer; the returned [`Chrome`] draws them in place, so a
    /// tab switch or a push never moves the strip. A tab root records the focus targets
    /// it placed.
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        screen: &mut Screen,
        alpha: f64,
        dx: f64,
        dy: f64,
        scale: f64,
        band: Band,
    ) -> Chrome {
        let canvas = self.canvas;
        // Under a title the content starts past the title's last line and a control gap, laid
        // as the title settles: a push that shows the tabs' chip does not move it at its end.
        let (mut content, mut chip, mut room) = (self.content, self.strip_chip, 0.0);
        if band == Band::Title {
            let (title, tagged, line) = self.title_of(screen);
            (chip, room) = self.settled_title(screen);
            let (ui, k) = (self.ui, self.k);
            let shape = title_shape(ui, self.fonts, &title, tagged, line, room, k);
            let clear = shape.foot + space::CONTROL_GAP * k;
            content.top = content.top.max(clear as f32);
        }
        // Raise a layer only when alpha/scale/slide actually change. Unbounded
        // `save_layer` is a full-surface offscreen; Skia does not elide alpha ≥ 1.
        // Settled SrcOver draws are pixel-identical without the isolation.
        let layered = alpha < 0.999 || (scale - 1.0).abs() > 0.001 || dy.abs() > 0.001;
        if layered {
            crate::theme::save_layer_alpha(canvas, None, alpha.clamp(0.0, 1.0) as f32);
        } else {
            // Save anyway: the transform below is undone by the same `restore`.
            canvas.save();
        }
        // A list's own soft edges copy the surface, which has none of this layer: they
        // would blur the field behind it over the rows. Off for the transition.
        self.ui.in_layer.set(layered);
        // Pinned chrome records over the whole canvas, past the safe area, so a band's
        // scrim reaches the glass. Read before the slide moves the clip.
        let edges = canvas
            .local_clip_bounds()
            .unwrap_or_else(|| Rect::from_wh(self.w as f32, self.h as f32));
        // It records in device space, as this canvas stands before the slide: a focus plate
        // handing off to or from it, and a blur, then read the rects every layer reads.
        let base = canvas.local_to_device();
        let device_edges = canvas.local_to_device_as_3x3().map_rect(edges).0;
        canvas.translate((dx as f32, dy as f32));
        let (cx, cy) = ((self.w / 2.0) as f32, (self.h / 2.0) as f32);
        canvas.translate((cx, cy));
        canvas.scale((scale as f32, scale as f32));
        canvas.translate((-cx, -cy));

        let mut ctx = Ctx {
            hosts: self.hosts,
            library: self.library,
            console: self.console,
            settings: self.settings,
            store: self.store,
            pads: self.pads,
            streaming: self.streaming,
            bluetooth_off: self.bluetooth_off,
            keyboard: self.keyboard,
            device: self.device,
            t: self.t,
            profiles: self.profiles,
            split: self.split,
            ui: self.ui,
        };
        // With focus on the tabs, a root's plate fades out. A root's target count says if
        // focus can enter.
        self.ui
            .el
            .set_dormant(self.strip_focus && band == Band::Strip);
        let (mut pinned, mut pinned_pic) = ((0.0, 0.0), None);
        let targets = self.ui.el.census(|| {
            screen
                .view_mut()
                .render(canvas, content, self.k, self.dt, self.fonts, &mut ctx);
            // Pinned chrome is recorded, not drawn: it goes over the trays, in place, so
            // a slide or a zoom never carries it. Its targets still count here.
            pinned = screen.pinned(self.k, &ctx);
            if pinned != (0.0, 0.0) {
                // Its text sits on a tray that blurs the lines under it.
                #[cfg(test)]
                crate::textprobe::layer();
                let mut rec = PictureRecorder::new();
                let rc = rec.begin_recording(device_edges, false);
                rc.set_matrix(&base);
                screen.render_pinned(rc, content, self.k, self.dt, self.fonts, &ctx);
                pinned_pic = rec.finish_recording_as_picture(None);
            }
        });
        self.ui.el.set_dormant(false);
        if band == Band::Strip {
            self.root_targets = Some(targets);
        }
        let title = (band == Band::Title).then(|| screen.view().title());
        let tag = (band == Band::Title)
            .then(|| screen.view().title_tag(&ctx))
            .flatten();
        let line = (band == Band::Title)
            .then(|| screen.view().title_line(&ctx))
            .flatten();
        let hints = if self.show_hints {
            shortcuts(
                screen.view().hints(&ctx),
                self.glyphs,
                band == Band::Strip,
                no_back_button(ctx.device),
                self.split.is_some(),
                screen.view().names_every_key(),
            )
        } else {
            Vec::new()
        };
        canvas.restore();
        self.ui.in_layer.set(false);
        Chrome {
            alpha,
            band,
            title,
            tag,
            line,
            hints,
            pinned,
            pinned_pic,
            chip,
            room,
        }
    }

    /// The band and legend over every layer, drawn after content so a list scrolls up
    /// under them. The strip's strength is the sum of the layers asking for it, so two
    /// roots crossing hold it at full. Returns the last legend's hit-boxes.
    fn chrome(&mut self, layers: &[Chrome]) -> Vec<(HintKey, Rect)> {
        let canvas = self.canvas;
        // Trays out to the screen's edges, past the safe area, behind the band and legend,
        // reaching in as far as the screens' own pinned chrome: one ramp, never two stacked.
        let (k, content) = (self.k, self.content);
        let edges = canvas.local_clip_bounds().unwrap_or(content);
        let (into_top, into_bottom) = tray_reach(layers);
        let top = Rect::from_ltrb(edges.left, edges.top, edges.right, content.top + into_top);
        tray(canvas, self.ui, top, Toward::Top, k);
        let foot = content.bottom - into_bottom;
        let bottom = Rect::from_ltrb(edges.left, foot, edges.right, edges.bottom);
        tray(canvas, self.ui, bottom, Toward::Bottom, k);
        // On a remote the screen's pinned foot stands in the foot band, and leaves for a toast.
        let leaves = self.glyphs == GlyphStyle::Remote && self.bar_shown < 1.0;
        let parts = match leaves {
            true => vec![
                (
                    Rect::from_ltrb(edges.left, edges.top, edges.right, foot),
                    1.0,
                ),
                (
                    Rect::from_ltrb(edges.left, foot, edges.right, edges.bottom),
                    self.bar_shown,
                ),
            ],
            false => vec![(edges, 1.0)],
        };
        for c in layers {
            let Some(pic) = &c.pinned_pic else {
                continue;
            };
            for (part, shown) in &parts {
                canvas.save();
                if leaves {
                    canvas.clip_rect(*part, None, false);
                }
                if open_at(canvas, c.alpha * shown) {
                    // Recorded in device space (`paint`).
                    canvas.reset_matrix();
                    canvas.draw_picture(pic, None, None);
                    canvas.restore();
                }
                canvas.restore();
            }
        }
        let titled: f64 = (layers.iter().filter(|c| c.band == Band::Title))
            .map(|c| c.alpha)
            .sum();
        self.cover_title_band(canvas, titled.min(1.0), edges);
        let strip: f64 = layers
            .iter()
            .filter(|c| c.band == Band::Strip)
            .map(|c| c.alpha)
            .sum();
        if open_at(canvas, strip.min(1.0)) {
            self.draw_strip(canvas);
            canvas.restore();
        }
        for c in layers {
            let Some(title) = c.title.as_deref() else {
                continue;
            };
            if open_at(canvas, c.alpha) {
                let (ui, fonts, line) = (self.ui, self.fonts, c.line.as_deref());
                screen_title(canvas, ui, fonts, title, c.tag, line, c.room, self.k);
                canvas.restore();
            }
        }
        let mut rects = Vec::new();
        for c in layers.iter().filter(|c| !c.hints.is_empty()) {
            if open_at(canvas, c.alpha * self.bar_shown) {
                let (k, glyphs) = (self.k, self.glyphs);
                let (x, bottom) = (self.ui.edge(k) - HINT_PAD * k, self.h - HINT_FOOT * k);
                let room = self.w - 2.0 * self.ui.edge(k);
                let (ui, fonts, hints) = (self.ui, self.fonts, &c.hints);
                let bar = hint_bar(canvas, ui, fonts, hints, glyphs, x, bottom, room, k);
                rects = bar.rects;
                canvas.restore();
            }
        }
        rects
    }

    /// The field again over a title band, at `strength`: whole behind the title's words and
    /// fading out above the content's top, so what scrolls up under the band fades before it
    /// reaches them. A title on two lines or with a facts line reaches past the whole part.
    fn cover_title_band(&self, canvas: &Canvas, strength: f64, edges: Rect) {
        use skia_safe::{colors::BLACK, gradient, BlendMode, Color4f, Point, TileMode};
        if strength < 0.001 {
            return;
        }
        let k = self.k;
        let clear = self.content.top - (space::CARD_GAP * k / 2.0) as f32;
        let whole = clear - (space::CARD_GAP * k) as f32;
        let band = Rect::from_ltrb(edges.left, edges.top, edges.right, clear);
        let (f, (dx, dy)) = (&self.field, self.field.from);
        canvas.save();
        canvas.clip_rect(band, None, false);
        crate::theme::save_layer_alpha(canvas, band, strength as f32);
        canvas.translate((-dx, -dy));
        (f.backdrop).draw(canvas, f.size.0, f.size.1, f.t, f.calm, f.detail);
        canvas.translate((dx, dy));
        let alpha = |a: f32| Color4f { a, ..BLACK };
        let mut p = crate::theme::fill(alpha(1.0));
        p.set_blend_mode(BlendMode::DstIn);
        p.set_shader(gradient::shaders::linear_gradient(
            (Point::new(0.0, whole), Point::new(0.0, clear)),
            &gradient::Gradient::new(
                gradient::Colors::new(&[alpha(1.0), alpha(0.0)], None, TileMode::Clamp, None),
                gradient::Interpolation::default(),
            ),
            None,
        ));
        canvas.draw_rect(band, &p);
        canvas.restore();
        canvas.restore();
    }

    /// The text tabs where a root's title would be, text on the title's margin. The plate
    /// sits behind the current tab while the strip has focus. Tabs wider than their room
    /// scroll sideways, short of the chip, to keep the current tab in view.
    fn draw_strip(&mut self, canvas: &Canvas) {
        let k = self.k;
        let label = self.fonts.at(ROOT_TAB, k);
        let (h, top) = (STRIP_H * k, STRIP_TOP * k);
        let (pad, gap) = (TAB_PAD * k * self.tab_air, TAB_GAP * k * self.tab_air);
        let lead = self.ui.edge(k) - pad;
        // The scroll stops short of the chip. The air after the last tab keeps the plate's
        // outset inside it, and with no chip mirrors the air before the first.
        let (right, tail) = match self.chip_left {
            Some(x) => (x - space::CONTROL_GAP * k * self.tab_air, pad),
            None => (self.w, lead),
        };
        // The scroll reaches into a side cutout, as the field does, so the plate's shadow
        // is not cut at the safe edge.
        let cutout = self.ui.side_inset;
        let air = |n: f64| taffy::LengthPercentage::length(n as f32);
        let padding = |s: &mut taffy::Style| {
            let left = air(cutout + lead);
            (s.padding.left, s.padding.top, s.padding.right) = (left, air(top), air(tail));
        };
        let strip = El::scroll(tabs_id(), Axis::Horizontal).style(padding);
        let strip = strip.gap(gap as f32).children(TABS.map(|tab| {
            let tone = match (tab != Tab::Games || self.games_ok, tab == self.tab) {
                (false, _) => Tone::OFF,
                (true, true) => Tone::FULL,
                (true, false) => Tone::SECOND,
            };
            let (ink, size, fonts) = (self.ui.ink(tone), label.size(), self.fonts);
            El::paint(move |canvas, r| text_tab(canvas, fonts, tab.name(), r, size, ink))
                .id(pill_id(tab))
                .focusable((TAB_CORNER * k) as f32)
                .size(tab_width(label, tab, pad) as f32, h as f32)
        }));
        let view = Rect::from_ltrb(-cutout as f32, 0.0, right as f32, self.h as f32);
        let frame = self.strip.layout(strip, view);
        let snap = self.ui.reduce_motion;
        (self.strip).centre_sideways(&frame, tabs_id(), pill_id(self.tab), snap);
        self.strip.tick(self.dt as f32);
        // Unfocused, the strip's plate fades like any tree's, so focus arriving here glides
        // in from the content rather than showing on the pill at once.
        self.strip
            .set_focus(self.strip_focus.then(|| pill_id(self.tab)));
        // A tab either end of the scroll would cut is left out whole: the kept span runs from
        // the last letter of a tab cut at the start to the first letter of one cut at the end.
        let offset = self.strip.offset(tabs_id());
        let pad = pad as f32;
        let letters: Vec<_> = TABS
            .iter()
            .filter_map(|&tab| frame.rect(pill_id(tab)))
            .map(|r| (r.left - offset + pad, r.right - offset - pad))
            .collect();
        let start = letters.iter().rev().find(|&&(a, _)| a < view.left - 0.5);
        let end = letters.iter().find(|&&(_, b)| f64::from(b) > right + 0.5);
        let cut = start.is_some() || end.is_some();
        if cut {
            canvas.save();
            let (l, r) = (
                start.map_or(view.left, |s| s.1),
                end.map_or(self.w as f32, |e| e.0),
            );
            canvas.clip_rect(Rect::from_ltrb(l, 0.0, r, self.h as f32), None, true);
        }
        self.strip
            .paint_focus(canvas, self.ui, frame, k as f32, self.dt);
        if cut {
            canvas.restore();
        }
    }
}

/// Glyphs follow the last input source. Keys speak the platform's key device
/// (Android remote, desktop keyboard); a pad speaks its family. Before any
/// input, the connected pad's family if there is one, else the key device.
fn glyph_style(
    source: Option<crate::console::InputSource>,
    pad_pref: Option<punktfunk_core::config::GamepadPref>,
    platform: crate::platform::Platform,
) -> GlyphStyle {
    match (source, pad_pref) {
        (Some(crate::console::InputSource::Keys), _) => GlyphStyle::keys(platform),
        (_, Some(p)) => GlyphStyle::from_pref(Some(p)),
        (_, None) => GlyphStyle::keys(platform),
    }
}

#[cfg(test)]
mod glyph_style_tests {
    use super::*;
    use crate::console::InputSource;
    use crate::platform::Platform;
    use punktfunk_core::config::GamepadPref;

    /// A remote with a Back button shows no bar; keyed as one without it, only Back stays.
    #[test]
    fn a_remote_without_a_back_button_keeps_back() {
        let hints = || {
            vec![
                Hint::new(HintKey::Back, "Close"),
                Hint::new(HintKey::Secondary, "Edit"),
            ]
        };
        assert!(shortcuts(hints(), GlyphStyle::Remote, false, false, true, false).is_empty());
        let kept = shortcuts(hints(), GlyphStyle::Remote, false, true, true, false);
        assert_eq!(
            kept.iter().map(|h| h.key).collect::<Vec<_>>(),
            [HintKey::Back]
        );
    }

    /// Where the host splits the screen the legend ends on ☰, the map, for a pad and for a
    /// keyboard, whose mouse clicks it.
    #[test]
    fn the_legend_offers_the_map_where_the_screen_splits() {
        let last = |glyphs, map| {
            shortcuts(Vec::new(), glyphs, false, false, map, false)
                .last()
                .map(|h| h.key)
        };
        assert_eq!(last(GlyphStyle::Letters, true), Some(HintKey::Menu));
        assert_eq!(last(GlyphStyle::Letters, false), None);
        assert_eq!(last(GlyphStyle::Keyboard, true), Some(HintKey::Menu));
        assert_eq!(last(GlyphStyle::Keyboard, false), None);
    }

    /// Which platforms' devices have a Back button, in [`Platform::ALL`]'s order.
    #[test]
    fn each_platform_has_a_back_button_or_not() {
        let back = |tv| {
            Platform::ALL
                .map(|platform| {
                    let device = crate::screens::Device {
                        platform,
                        tv,
                        ..crate::screens::Device::test()
                    };
                    if no_back_button(&device) {
                        "no"
                    } else {
                        "yes"
                    }
                })
                .join(" ")
        };
        assert_eq!(back(false), "yes yes yes yes no yes yes yes yes");
        assert_eq!(back(true), "yes yes yes yes yes yes yes yes yes", "on a TV");
    }

    /// Last input source wins; an unplugged pad falls back to the platform key device.
    #[test]
    fn the_legend_follows_what_drives() {
        let xbox = Some(GamepadPref::Xbox360);
        assert_eq!(
            glyph_style(None, xbox, Platform::Android),
            GlyphStyle::Letters
        );
        assert_eq!(
            glyph_style(None, None, Platform::Android),
            GlyphStyle::Remote
        );
        assert_eq!(
            glyph_style(None, None, Platform::Desktop),
            GlyphStyle::Keyboard
        );
        assert_eq!(
            glyph_style(Some(InputSource::Keys), xbox, Platform::Android),
            GlyphStyle::Remote
        );
        assert_eq!(
            glyph_style(Some(InputSource::Keys), xbox, Platform::Desktop),
            GlyphStyle::Keyboard
        );
        assert_eq!(
            glyph_style(
                Some(InputSource::Pad),
                Some(GamepadPref::SwitchPro),
                Platform::Desktop
            ),
            GlyphStyle::Nintendo
        );
        assert_eq!(
            glyph_style(
                Some(InputSource::Pad),
                Some(GamepadPref::DualSense),
                Platform::Android
            ),
            GlyphStyle::Shapes
        );
        assert_eq!(
            glyph_style(Some(InputSource::Pad), None, Platform::Android),
            GlyphStyle::Remote
        );
    }
}

#[cfg(test)]
mod tray_tests {
    use super::*;

    /// Leaving a screen with a tall footer, the bottom tray shrinks with its fade instead of
    /// holding at full height and snapping back when the slide ends.
    #[test]
    fn a_tray_recedes_with_the_screen_it_serves() {
        let chrome = |alpha: f64, bottom: f32| Chrome {
            alpha,
            band: Band::Strip,
            title: None,
            tag: None,
            line: None,
            hints: Vec::new(),
            pinned: (0.0, bottom),
            pinned_pic: None,
            chip: 0,
            room: 0.0,
        };
        let at = |p: f64| tray_reach(&[chrome(1.0 - p, 80.0), chrome(p, 0.0)]).1;
        assert_eq!(at(0.0), 80.0);
        assert!((at(0.5) - 40.0).abs() < 1e-3);
        assert_eq!(at(1.0), 0.0);
    }
}
