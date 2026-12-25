//! Per-frame screen compose and transition.

use crate::anim::approach;
use crate::glyphs::{hint_bar_size, GlyphStyle, Hint, HintKey};
use crate::icons::Icon;
use crate::render::{Absent, ScopeKey, Speed};
use crate::screens::{Bg, Ctx, Outbox, Screen};
use crate::stream::OpenMap;
use crate::theme::{fade, scale_for, sized, space, Fonts, Styled, EDGE_INSET};
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
use crate::view::shell::seam;
use crate::view::shell::{
    title_shape, Chip, Passage, Scene, Shown, Shows, Strip, Title, ROOT_TAB, TAB_GAP, TAB_PAD,
};
use crate::widgets::Tag;
use pf_client_core::menu_nav::{PadBattery, PadInfo};
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
use pf_client_core::sides::Rect as Part;
use skia_safe::{Canvas, Rect};
use std::time::Instant;

use super::{
    Motion, NavKind, Shell, Tab, BOTTOM_BAND, NAV_ENTER_SCALE, NAV_EXIT_SCALE, NAV_REVEAL_ALPHA,
    NAV_SLIDE_DP, TABS, TAB_SLIDE, TOP_BAND,
};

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
    /// seam ([`seam`]).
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
            seam(
                canvas,
                &self.ui,
                part,
                (size.width, size.height),
                self.last_k,
            );
            canvas.restore();
        }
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
    ) -> (&'a crate::theme::Frame, Option<OpenMap<'a>>) {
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
        // Everything this frame draws reads the frame built here.
        let reduce = self.reduce_motion();
        let reduced_ui = crate::screens::settings::rows::reduce_ui_res(
            &self.settings,
            self.device.platform,
            self.device.fallback_ui,
        );
        let side = f64::from(viewport.insets.left);
        let ink = self.backdrop.borrow().ink;
        self.ui = crate::theme::Frame::new(ink, reduce, reduced_ui, side);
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

        // A push that turned round pops its screen here.
        self.advance_nav(dt);
        let safe = Safe {
            full: self.last_full,
            insets: [ins.left, ins.top, ins.right, ins.bottom],
            size: (w, h),
            k,
        };
        self.draw_tree(canvas, fonts, &safe, dt, pad_pref);
        // The map's card stays clear of the tabs and the chip.
        if let Some(map) = &mut self.map {
            let area = Rect::from_wh(w as f32, h as f32);
            let top = (TOP_BAND * k) as f32;
            canvas.save();
            canvas.translate((ins.left, ins.top));
            map.draw(canvas, &self.ui, fonts, area, top, &self.pads, k, dt);
            canvas.restore();
        }
        self.take_asked();
    }

    /// The screen that is in front once the transition is over. A push that turns round goes back to
    /// what it covered, or to the screen that it replaced.
    fn front(&self) -> &Screen {
        let top = self.stack.last().expect("non-empty stack");
        match &self.motion {
            Motion::Nav {
                kind: NavKind::Push,
                target,
                leaving,
                ..
            } if *target == 0.0 => {
                let below = self.stack.iter().nth_back(1);
                leaving.as_deref().or(below).unwrap_or(top)
            }
            _ => top,
        }
    }

    /// How the screen in front takes the place of the one before it, on a screen `w` design units wide.
    /// A push: it rises into place over the other, which steps back. A pop: it steps forward, and the
    /// other sinks away over it. A tab: both slide a quarter of the width, towards the side it is on.
    fn passage(&self, w: f64) -> Option<Passage> {
        let (k, c) = self.nav_spec().kc();
        let away = Absent {
            speed: Speed::Spring(k, c),
            ..Absent::FADED
        };
        let low = Absent {
            y: NAV_SLIDE_DP,
            ..away
        };
        let small = Absent {
            scale: NAV_ENTER_SCALE,
            ..low
        };
        let back = Absent {
            scale: NAV_EXIT_SCALE,
            ..away
        };
        let to = |comes, goes, over| Some(Passage { comes, goes, over });
        match &self.motion {
            Motion::None => None,
            Motion::Nav {
                kind: NavKind::Push,
                target,
                ..
            } => match *target == 0.0 {
                true => to(back, small, false),
                false => to(small, back, true),
            },
            Motion::Nav { .. } => {
                let opacity = NAV_REVEAL_ALPHA;
                to(Absent { opacity, ..back }, low, false)
            }
            Motion::Tab { from, .. } => {
                let right = from.index() < self.tab.index();
                let x = if right { w * TAB_SLIDE } else { -w * TAB_SLIDE };
                to(Absent { x, ..away }, Absent { x: -x, ..away }, true)
            }
        }
    }

    /// Draws the console from its tree: the shell is laid out with each screen that stands in it, and
    /// then all of it is painted in one pass.
    fn draw_tree(
        &mut self,
        canvas: &Canvas,
        fonts: &Fonts,
        safe: &Safe,
        dt: f64,
        pad_pref: Option<punktfunk_core::config::GamepadPref>,
    ) {
        let (t, w) = (self.t(), safe.size.0);
        let Safe {
            insets, size, k, ..
        } = *safe;
        let bg_target = match self.stack.last().expect("non-empty").background() {
            Bg::Aurora => 0.0,
            Bg::Form => 1.0,
        };
        let mix = approach(self.backdrop.borrow().bg_mix, bg_target, dt, fade::FIELD);
        let near = (mix - bg_target).abs() < 0.005;
        self.backdrop.borrow_mut().bg_mix = if near { bg_target } else { mix };
        self.step_cards(dt);
        self.step_toast(t);
        self.ui.foot = (1.0 - self.toast_on_bar(t)) as f32;

        let tree = self.picture.tree().clone();
        let on_stage = self
            .stack
            .iter_mut()
            .chain(self.parked.iter_mut().flatten());
        on_stage.for_each(|s| s.view_mut().join(&tree));
        let root = self.stack.len() == 1;
        let (front, how) = (self.front().view().scope(), self.passage(w / k));
        self.picture.stage(front, how);
        let gone = |s: &Screen| !self.picture.standing().contains(&s.view().scope());
        self.parting.retain(|s| !gone(s));
        let parked = self.parked.iter().flatten();
        let roots = parked.chain(self.stack.first()).map(|s| s.view().scope());
        let roots: Vec<ScopeKey> = roots.collect();
        self.picture.focus(self.strip_focus, roots.contains(&front));

        let chips = self.chips(fonts, (w, k), pad_pref);
        let (card, hold) = self.cards();
        // A takeover or the map owns the buttons while up: the screen's legend would name
        // buttons it ignores. The map's own hints stand in its sheet.
        let show_hints = self.takeover().is_none() && self.map.is_none();
        let remote = self.glyphs == GlyphStyle::Remote;
        let scene = Scene {
            backdrop: self.backdrop.clone(),
            detail: self.field_detail(),
            insets,
            foot: if remote { EDGE_INSET } else { BOTTOM_BAND },
            reach: self.reach.clone(),
        };
        let edge = self.ui.edge(k);
        let still = self.ui.reduce_motion;
        let shown = Shows {
            k,
            edge: edge / k,
            room: (w - 2.0 * edge) / k,
            style: self.glyphs,
            screens: Vec::new(),
            strip: None,
            chips: Vec::new(),
            nobody: self.nobody_here(),
            card,
            hold,
            toast: self.toast_line(t),
            still,
            scene,
        };
        let strip = Strip {
            of: Vec::new(),
            tab: self.tab,
            games: self.games_host().is_some(),
            air: chips.air,
            ends: (
                edge / k - TAB_PAD * chips.air,
                match chips.wide(chips.strip) {
                    Some(_) => TAB_PAD * chips.air,
                    None => edge / k - TAB_PAD * chips.air,
                },
            ),
            cutout: self.ui.side_inset / k,
            clear: chips
                .wide(chips.strip)
                .map_or(0.0, |cw| (edge + cw) / k + space::CONTROL_GAP * chips.air),
        };
        let Shell {
            stack,
            motion,
            parked,
            parting,
            picture,
            ..
        } = self;
        let mut ctx = Ctx {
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
        };
        let leaving = match motion {
            Motion::Nav { leaving, .. } => leaving.as_deref_mut(),
            _ => None,
        };
        let all = stack.iter_mut().chain(parked.iter_mut().flatten());
        let mut all: Vec<_> = all.chain(leaving).chain(parting).collect();
        let mut on = Vec::new();
        for key in picture.standing() {
            let at = all.iter().position(|s| s.view().scope() == *key);
            on.extend(at.map(|at| (*key, all.swap_remove(at))));
        }
        let gauge = Gauge {
            fonts,
            chips: &chips,
            style: self.glyphs,
            show_hints,
            size,
            k,
        };
        let surface = Rect::from_xywh(-insets[0], -insets[1], safe.full.0, safe.full.1);
        // What a screen says of itself can change as it is laid out, and is right in the same frame.
        let mut over_foot = Vec::new();
        for round in 0..2 {
            let mut shows = shown.clone();
            for (key, screen) in &on {
                let (words, chip) = gauge.words(*key, screen, roots.contains(key), &ctx);
                shows.beside(chip, &chips.steps, *key);
                shows.screens.push(words);
            }
            let tabs = on
                .iter()
                .map(|(key, _)| *key)
                .filter(|key| roots.contains(key));
            let of: Vec<_> = tabs.collect();
            shows.strip = (!of.is_empty()).then(|| Strip {
                of,
                ..strip.clone()
            });
            if round == 1 && picture.shows(&shows) {
                break;
            }
            over_foot = shows.screens.iter().map(|s| gauge.over_foot(s)).collect();
            let dt = if round == 0 { dt } else { 0.0 };
            picture.lay(shows, ctx.ui, fonts, surface, k, (t, dt));
            for (key, screen) in on.iter_mut().filter(|_| round == 0) {
                let room = picture.room(*key).expect("a screen that stands");
                screen.view_mut().lay(room, k, dt, fonts, &mut ctx);
            }
        }
        let asks = on.iter().zip(over_foot).map(|((key, screen), over)| {
            let (top, foot) = screen.trays();
            ((top, foot + over), picture.strength(*key))
        });
        self.reach.set(tray_reach(asks));
        canvas.save();
        canvas.translate((insets[0], insets[1]));
        picture.paint(canvas, ctx.ui, fonts, k, dt);
        canvas.restore();
        #[cfg(test)]
        crate::textprobe::part("over");
        for (_, screen) in on {
            screen.view_mut().rested(&mut ctx);
        }
        self.root_targets = root.then(|| self.picture.stops());
    }

    /// The chip's shapes in a band `w` px wide, and which of them stands beside the tabs.
    fn chips(
        &self,
        fonts: &Fonts,
        (w, k): (f64, f64),
        pad_pref: Option<punktfunk_core::config::GamepadPref>,
    ) -> Chips {
        // The chip names the connected pad, so it draws that pad's family whatever drove last.
        let mark =
            crate::glyphs::device_icon(Some(pad_pref.unwrap_or_default()), self.device.platform);
        let first = self.pads.first();
        let battery = first.and_then(|p| p.battery);
        let low = first.is_some_and(crate::screens::players::battery_low);
        let tags = player_tags(&self.pads);
        let this = (self.split.as_ref()).filter(|s| s.split()).map(|s| s.this);
        let own: Vec<u8> = (self.pads.iter())
            .filter(|p| this.is_some() && p.side == this)
            .filter_map(|p| p.number)
            .collect();
        let steps = chip_shapes(self.chip.as_deref(), mark, (battery, low), tags, &own);
        let widths: Vec<f64> = steps.iter().map(|c| c.wide(fonts, k)).collect();
        // Where the tabs end unscrolled, with their air and the gap after them: a chip
        // reaching past it gives way, step by step, until it fits or is least. This is the tab
        // row's chip: beside a title the title gives way instead.
        let edge = self.ui.edge(k);
        let tabs_end = edge + tabs_run(fonts, TAB_PAD * k, TAB_GAP * k, k) + space::CONTROL_GAP * k;
        let fits = widths.iter().position(|&cw| tabs_end <= w - edge - cw);
        let mut strip = fits.unwrap_or(widths.len().saturating_sub(1));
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
        if share(widths.get(strip).copied()) < least && share(None) >= least {
            strip = widths.len();
        }
        Chips {
            air: share(widths.get(strip).copied()).clamp(least, 1.0),
            strip,
            steps,
            widths,
        }
    }

    /// Applies what the screens of this frame asked for. One under the top one keeps it until it is
    /// the top one. One that leaves has no say any more in where the player goes.
    fn take_asked(&mut self) {
        let leaving = match &mut self.motion {
            Motion::Nav { leaving, .. } => leaving.as_deref_mut(),
            _ => None,
        };
        let left = leaving.into_iter().chain(&mut self.parting);
        let left = left.filter_map(|s| s.view_mut().asked().map(std::mem::take));
        for asked in left.collect::<Vec<_>>() {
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

/// The part of the surface that a console lays out in.
#[derive(Clone, Copy)]
struct Safe {
    /// The surface, px.
    full: (f32, f32),
    /// From each of its sides to the safe area, px: left, top, right and bottom.
    insets: [f32; 4],
    size: (f64, f64),
    k: f64,
}

/// The chip's shapes from the widest to the least, and what the tabs leave it.
struct Chips {
    steps: Vec<Chip>,
    /// Theirs, px.
    widths: Vec<f64>,
    /// The one beside the tabs: past the last one there is none.
    strip: usize,
    /// The share of its air that the tab row keeps, the gap to the chip's as its tabs'.
    air: f64,
}

impl Chips {
    fn wide(&self, at: usize) -> Option<f64> {
        self.widths.get(at).copied()
    }
}

/// What the shell measures the words of a screen with.
struct Gauge<'a> {
    fonts: &'a Fonts,
    chips: &'a Chips,
    style: GlyphStyle,
    show_hints: bool,
    /// The safe area, px.
    size: (f64, f64),
    k: f64,
}

impl Gauge<'_> {
    /// What the shell shows for `screen`, a `root` or one that was pushed, and which shape of the chip
    /// stands beside it.
    fn words(&self, key: ScopeKey, screen: &Screen, root: bool, ctx: &Ctx) -> (Shown, usize) {
        let (view, k, band) = (screen.view(), self.k, TOP_BAND * self.k);
        let (mut top, mut chip, mut title) = (band, self.chips.strip, None);
        if !root {
            let words = view.title();
            let (tag, line) = (view.title_tag(ctx), view.title_line(ctx));
            let edge = ctx.ui.edge(k);
            let room = |cw| title_room(self.size.0, edge, k, cw);
            let (tagged, lined) = (tag.is_some(), line.is_some());
            let shape = |cw| title_shape(ctx.ui, self.fonts, &words, tagged, lined, room(cw), k);
            // The widest shape that leaves the title two lines at most, else the least.
            let widths = &self.chips.widths;
            let fits = widths.iter().position(|&cw| shape(Some(cw)).lines <= 2);
            chip = fits.unwrap_or(widths.len().saturating_sub(1));
            let beside = self.chips.wide(chip);
            // The content starts past the title's last line and a control gap.
            top = band.max(shape(beside).foot + space::CONTROL_GAP * k);
            title = Some(Title {
                room: room(beside) / k,
                words,
                tag,
                line,
            });
        }
        let hints = self.hints(screen, root, ctx);
        let shown = Shown {
            key,
            top: top / k,
            bottom: self.foot() + self.rise(&hints, ctx.ui.edge(k)) / k,
            title,
            hints,
            foot: screen.foot(ctx),
        };
        (shown, chip)
    }

    fn hints(&self, screen: &Screen, root: bool, ctx: &Ctx) -> Vec<Hint> {
        if !self.show_hints {
            return Vec::new();
        }
        let (view, split) = (screen.view(), ctx.split.is_some());
        let back = no_back_button(ctx.device);
        let every = view.names_every_key();
        shortcuts(view.hints(ctx), self.style, root, back, split, every)
    }

    /// The height of the hint bar's band, design units.
    fn foot(&self) -> f64 {
        match self.style {
            GlyphStyle::Remote => EDGE_INSET,
            _ => BOTTOM_BAND,
        }
    }

    /// How far a bar of `hints` rises over its band, px, `edge` px from the screen's sides: the height
    /// the hints take past one row where they wrap. The content ends above the top row.
    fn rise(&self, hints: &[Hint], edge: f64) -> f64 {
        let high = |room| hint_bar_size(self.fonts, hints, self.style, room, self.k).1;
        high(self.size.0 - 2.0 * edge) - high(f64::INFINITY)
    }

    /// What `shown` has over the band at its foot, px: more rows of hints, and words.
    fn over_foot(&self, shown: &Shown) -> f32 {
        let words = shown.foot.as_ref().map_or(0.0, |f| f.high);
        ((shown.bottom - self.foot() + words) * self.k) as f32
    }
}

/// The chip's shapes from the widest to the least, in the order they give way to the tabs.
/// One controller: its mark, name and charge, then the mark and charge; then, its charge low
/// (`battery`'s flag), the charge alone and its marked tag, else the mark alone. Two or more:
/// the mark and the tags, then the tags alone, then fewer tags: this side's players (`own`) stay
/// longest.
fn chip_shapes(
    name: Option<&str>,
    mark: Icon,
    (battery, low): (Option<PadBattery>, bool),
    tags: Vec<Tag>,
    own: &[u8],
) -> Vec<Chip> {
    let shape = |name: &str, mark, battery| Chip {
        name: name.into(),
        mark,
        battery,
        tags: Vec::new(),
    };
    let tagged = |mark, tags: &[Tag]| Chip {
        mark,
        tags: tags.to_vec(),
        ..Chip::default()
    };
    if tags.len() >= 2 {
        let mut steps = vec![tagged(Some(mark), &tags), tagged(None, &tags)];
        let fewer = fewer_tags(&tags, own);
        steps.extend(fewer.iter().map(|t| tagged(None, t)));
        return steps;
    }
    let Some(name) = name else {
        return Vec::new();
    };
    let mark = Some(mark);
    let mut steps = vec![shape(name, mark, battery), shape("", mark, battery)];
    steps.extend(battery.map(|_| match low {
        true => shape("", None, battery),
        false => shape("", mark, None),
    }));
    steps.extend((battery.is_some() && low && !tags.is_empty()).then(|| tagged(None, &tags)));
    steps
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

/// How far the top and bottom trays reach into the content, px: the furthest any screen asks, times
/// how strong that stands, so a tray recedes with the screen it serves.
fn tray_reach(asks: impl IntoIterator<Item = ((f32, f32), f32)>) -> (f32, f32) {
    asks.into_iter().fold((0.0, 0.0), |far, (ask, there)| {
        (far.0.max(ask.0 * there), far.1.max(ask.1 * there))
    })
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

/// A title's room, px, in a band `w` px wide beside a chip `chip` px wide. The 0.35 w floor
/// stops a long chip from squeezing the title to nothing.
fn title_room(w: f64, edge: f64, k: f64, chip: Option<f64>) -> f64 {
    (w - 2.0 * edge - chip.unwrap_or(0.0) - space::CONTROL_GAP * k).max(w * 0.35)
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
        let ask = |alpha: f64, bottom: f32| ((0.0, bottom), alpha as f32);
        let at = |p: f64| tray_reach([ask(1.0 - p, 80.0), ask(p, 0.0)]).1;
        assert_eq!(at(0.0), 80.0);
        assert!((at(0.5) - 40.0).abs() < 1e-3);
        assert_eq!(at(1.0), 0.0);
    }
}
