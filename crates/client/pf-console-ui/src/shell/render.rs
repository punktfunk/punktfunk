//! Per-frame screen compose and transition.

use crate::anim::{approach, springs, SpringSpec};
use crate::glyphs::{GlyphStyle, Hint, HintKey};
use crate::model::HostRow;
use crate::render::{Absent, ScopeKey, Speed};
use crate::screens::{Bg, Ctx, Outbox, Screen};
use crate::stream::OpenMap;
use crate::theme::{fade, scale_for, sized, Fonts, EDGE_INSET};
use crate::view::kit::{legend_top, OnHost, Pads, Person};
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
use crate::view::shell::seam;
use crate::view::shell::{Passage, Scene, Shown, Shows, Top, TrayBlur};
use crate::widgets::{Tag, TRAY_RAMP};
use pf_client_core::menu_nav::PadInfo;
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
use pf_client_core::sides::Rect as Part;
use skia_safe::{Canvas, Rect};
use std::time::Instant;

use super::{
    Motion, NavKind, Shell, Tab, BOTTOM_BAND, NAV_ENTER_SCALE, NAV_EXIT_SCALE, NAV_LEAVES_BY,
    NAV_REVEAL_ALPHA, NAV_SLIDE_DP, TAB_SLIDE, TITLE_ENTER_SCALE, TOP_BAND,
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
        self.pad_kind = pad_pref;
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
        let full = (full_w as f32, full_h as f32);
        self.keep_sheet(full != self.last_full);
        self.last_full = full;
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
        let past_end = self.picture.tree().borrow_mut().take_past_end();
        if past_end {
            self.cue_end();
        }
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

    /// The page that `front` lies over, where that is a sheet.
    fn under(&self, front: &Screen) -> Option<&Screen> {
        let at = self.stack.iter().position(|s| std::ptr::eq(s, front));
        let below = &self.stack[..at.unwrap_or(self.stack.len() - 1)];
        let mut pages = below.iter().rev().filter(|s| !s.is_sheet());
        pages.next().filter(|_| front.is_sheet())
    }

    /// How the screen in front takes the place of the one before it, on a screen `w` design units wide.
    /// A push: it rises into place over the other, which steps back. A pop: it steps forward, and the
    /// other sinks away over it. In both the one that leaves fades first ([`NAV_LEAVES_BY`]). A tab: both
    /// slide a quarter of the width, towards the side it is on.
    ///
    /// A title's page is a picture as large as the screen. It stays where it is, and settles to its size
    /// as fast as a cover flies onto it.
    fn passage(&self, w: f64) -> Option<Passage> {
        let on = |spring: SpringSpec| {
            let (k, c) = spring.kc();
            Speed::Spring(k, c)
        };
        let away = Absent {
            speed: on(self.nav_spec()),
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
        let large = Absent {
            scale: TITLE_ENTER_SCALE,
            speed: match self.reduce_motion() {
                true => away.speed,
                false => on(springs::ARRIVE),
            },
            ..away
        };
        // `other`, or how a title's page is while it is not there.
        let of = |screen: Option<&Screen>, other| match screen {
            Some(Screen::Title(_)) => large,
            _ => other,
        };
        let falls = match self.reduce_motion() {
            true => away.falls,
            false => NAV_LEAVES_BY,
        };
        let to = |comes, goes, over| {
            let goes = Absent { falls, ..goes };
            Some(Passage { comes, goes, over })
        };
        match &self.motion {
            Motion::None => None,
            Motion::Nav {
                kind: NavKind::Push,
                target,
                ..
            } => {
                let pushed = of(self.stack.last(), small);
                // Both pages go at one speed, so the one is as far on its way as the other.
                let speed = pushed.speed;
                let back = Absent { speed, ..back };
                match *target == 0.0 {
                    true => to(back, pushed, false),
                    false => to(pushed, back, true),
                }
            }
            Motion::Nav { leaving, .. } => {
                let opacity = NAV_REVEAL_ALPHA;
                let popped = of(leaving.as_deref(), low);
                to(Absent { opacity, ..back }, popped, false)
            }
            Motion::Tab { from, .. } => {
                let right = from.index() < self.tab.index();
                let x = if right { w * TAB_SLIDE } else { -w * TAB_SLIDE };
                Some(Passage {
                    comes: Absent { x, ..away },
                    goes: Absent { x: -x, ..away },
                    over: true,
                })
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
        let (t, now_ms, w) = (self.t(), self.now_ms(), safe.size.0);
        let Safe { insets, k, .. } = *safe;
        let page = self.stack.iter().rfind(|s| !s.is_sheet());
        let page = page.unwrap_or_else(|| self.front());
        let bg_target = match page.background() {
            Bg::Aurora => 0.0,
            Bg::Form => 1.0,
        };
        let mix = approach(self.backdrop.borrow().bg_mix, bg_target, dt, fade::FIELD);
        let near = (mix - bg_target).abs() < 0.005;
        self.backdrop.borrow_mut().bg_mix = if near { bg_target } else { mix };
        self.step_cards((safe.full, k), dt);
        self.ui.foot = (1.0 - self.toast_on_bar(t)) as f32;

        let tree = self.picture.tree().clone();
        let on_stage = self
            .stack
            .iter_mut()
            .chain(self.parked.iter_mut().flatten());
        on_stage.for_each(|s| s.view_mut().join(&tree));
        let root = self.stack.len() == 1;
        let (front, how) = (self.front(), self.passage(w / k));
        let under = self.under(front).map(|page| page.view().scope());
        let front = front.view().scope();
        let opens = matches!(self.motion, Motion::Nav { .. });
        tree.borrow_mut().share_pictures(opens);
        self.picture.stage(front, under, how);
        let gone = |s: &Screen| !self.picture.standing().contains(&s.view().scope());
        self.parting.retain(|s| !gone(s));
        let parked = self.parked.iter().flatten();
        let roots = parked.chain(self.stack.first()).map(|s| s.view().scope());
        let roots: Vec<ScopeKey> = roots.collect();
        self.picture.focus(self.on_bar());
        let (card, wait) = self.cards();
        // A takeover or the map owns the buttons while up: the screen's legend would name
        // buttons it ignores. The map's own hints stand in its sheet.
        // An open sheet does too: its keys stand at its own foot.
        let show_hints = self.takeover().is_none() && self.map.is_none() && self.sheet.is_none();
        // A remote's legend is empty where the remote has a Back button, and the page has that room.
        let bare = self.glyphs == GlyphStyle::Remote && !no_back_button(&self.device);
        let legends = Legends {
            band: if bare { EDGE_INSET } else { BOTTOM_BAND },
            style: self.glyphs,
            show: show_hints,
            chip: self.on_bar() && self.on_chip(),
            under,
        };
        let scene = Scene {
            backdrop: self.backdrop.clone(),
            detail: self.field_detail(),
            insets,
            foot: legends.band,
            reach: self.reach.clone(),
            blur: self.blur.clone(),
        };
        let covered = card.is_some() || wait.as_ref().is_some_and(|w| w.ground > 0.0);
        let held = self.picture.hold(wait.as_ref(), &scene, k, covered);
        let edge = self.ui.edge(k);
        let still = self.ui.reduce_motion;
        let top = Top {
            // Under a sheet the tabs keep their focus, for when that closes.
            at_root: roots.contains(&under.unwrap_or(front)),
            ..self.over(pad_pref)
        };
        let shown = Shows {
            k,
            edge: edge / k,
            room: (w - 2.0 * edge) / k,
            style: self.glyphs,
            screens: Vec::new(),
            top,
            sheet: self.opened(),
            nobody: self.nobody_here(),
            card,
            wait,
            held,
            toast: self.toast_line(t),
            still,
            scene,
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
            now_ms,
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
        let surface = Rect::from_xywh(-insets[0], -insets[1], safe.full.0, safe.full.1);
        // What a screen says of itself can change as it is laid out, and is right in the same frame.
        let mut over_foot = Vec::new();
        // From the top edge of the legend down a tray at the foot is whole. The row in focus stays as
        // far from the foot where there is none.
        let legend = match bare {
            true => 0.0,
            false => legend_top(w / k) + TRAY_RAMP - legends.band,
        };
        for round in 0..2 {
            let mut shows = shown.clone();
            for (key, screen) in &on {
                let root = roots.contains(key);
                shows.screens.push(legends.words(*key, screen, root, &ctx));
                shows
                    .top
                    .roots
                    .extend((root || screen.keeps_bar()).then_some(*key));
            }
            if round == 1 && picture.shows(&shows) {
                break;
            }
            let high = |s: &Shown| s.foot.as_ref().map_or(0.0, |f| f.high) * k;
            over_foot = shows.screens.iter().map(|s| high(s) as f32).collect();
            let dt = if round == 0 { dt } else { 0.0 };
            picture.lay(shows, ctx.ui, fonts, surface, k, (t, dt));
            let screens = on.iter_mut().zip(&over_foot);
            for ((key, screen), over) in screens.filter(|_| round == 0) {
                let room = picture.room(*key).expect("a screen that stands");
                let [left, top] = [room.left - surface.left, room.top - surface.top];
                let [right, foot] = [surface.right - room.right, surface.bottom - room.bottom];
                let past = [left, top, right, foot].map(|side| f64::from(side) / k);
                ctx.ui.past.set(past);
                // It is whole down to the last line of the page's title too.
                let title = picture.title_foot(*key).map(f64::from);
                let title = title.map_or(0.0, |foot| foot / k + TRAY_RAMP - TOP_BAND);
                ctx.ui.trays.set([title, legend - f64::from(*over) / k]);
                screen.view_mut().lay(room, k, dt, fonts, &mut ctx);
            }
        }
        let asks = on.iter().zip(&over_foot).map(|((key, screen), over)| {
            let (top, foot) = screen.trays();
            ((top, foot + over), picture.strength(*key))
        });
        self.reach.set(tray_reach(asks));
        // The map stands in full from its first frame.
        let mut covered = if self.map.is_some() {
            1.0
        } else {
            picture.covered()
        };
        let (mut on_picture, mut scrolled) = (0.0_f32, 0.0_f32);
        let (mut all, mut words) = (0.0_f32, 0.0_f32);
        for ((key, stands), over) in on.iter().zip(&over_foot) {
            let there = picture.strength(*key);
            if stands.on_picture() {
                on_picture = on_picture.max(there);
            }
            let (screen, own) = picture.runs_on(*key);
            scrolled = scrolled.max(screen.past[0] * there);
            all += there;
            if *over > 0.0 || screen.over[1] > 0.0 {
                words += there;
            }
            covered = covered.max(own * f64::from(there));
        }
        // It goes with the picture, which fades in and out on a page that stays, as its words do.
        let was = self.blur.get();
        let eased = |was: f32, to: f32, tau| {
            let now = approach(was.into(), to.into(), dt, tau) as f32;
            if (now - to).abs() < 0.001 {
                to
            } else {
                now
            }
        };
        self.blur.set(TrayBlur {
            strength: 1.0 - covered as f32,
            picture: eased(was.picture, on_picture, fade::FIELD),
            scrolled,
            words: eased(was.words, words / all.max(f32::MIN_POSITIVE), fade::STATE),
        });
        canvas.save();
        canvas.translate((insets[0], insets[1]));
        crate::kept::upload(canvas);
        picture.paint(canvas, ctx.ui, fonts, k, dt);
        canvas.restore();
        #[cfg(test)]
        crate::textprobe::part("over");
        for (_, screen) in on {
            screen.view_mut().rested(&mut ctx);
        }
        self.root_targets = root.then(|| self.picture.stops());
    }

    /// What the bar shows: the tab, the controllers in use, the host and who plays there. The page that
    /// asks who plays is that choice, so over it nobody does.
    pub(super) fn over(&self, pad_pref: Option<punktfunk_core::config::GamepadPref>) -> Top {
        // The chip names the connected pad, so it draws that pad's family whatever drove last.
        let of = Some(pad_pref.unwrap_or_default());
        let players = player_tags(&self.pads);
        let named = self.chip.clone().or_else(|| {
            let several = players.len() > 1;
            several.then(|| Tab::Players.name().to_owned())
        });
        let pads = named.map(|name| Pads {
            icon: crate::glyphs::device_icon(of, self.device.platform),
            name,
            battery: self.pads.first().and_then(|p| p.battery),
            players,
        });
        let host = self.host_in_use();
        let asks = matches!(self.stack.last(), Some(Screen::Profiles(_)));
        Top {
            roots: Vec::new(),
            tab: self.tab,
            at_root: true,
            on_picture: self.front().on_picture(),
            in_pill: self.stack.first().is_some_and(Screen::on_picture),
            pads,
            maps: self.split.is_some(),
            person: host.filter(|_| !asks).and_then(|h| self.person(h)),
            host: host.map(|h| OnHost {
                name: h.name.clone(),
                os: h.os.clone(),
                on: (!h.unasked).then_some(h.online),
            }),
        }
    }

    /// Who plays on `host`, where that is a choice between two or more.
    fn person(&self, host: &HostRow) -> Option<Person> {
        let listed = self.profiles.listed(&host.fp_hex)?;
        if listed.len() < 2 {
            return None;
        }
        let id = host.remembered().map(|p| p.id.as_str());
        let id = id.or_else(|| self.profiles.last_pick(&host.fp_hex));
        let on = listed.iter().find(|p| Some(p.id.as_str()) == id);
        Some(on.map_or_else(Person::default, |p| Person {
            name: p.display_name.clone(),
            accent: p.accent.clone(),
            picture: p.avatar.clone(),
        }))
    }

    /// Applies what the screens of this frame asked for. One under the top one keeps it until it is
    /// the top one. One that leaves has no say any more in where the player goes.
    fn take_asked(&mut self) {
        let leaving = match &mut self.motion {
            Motion::Nav { leaving, .. } => leaving.as_deref_mut(),
            _ => None,
        };
        let left = leaving.into_iter().chain(&mut self.parting);
        let left = left.map(|s| std::mem::take(s.view_mut().asked()));
        for asked in left.collect::<Vec<_>>() {
            self.apply(Outbox {
                cmds: asked.cmds,
                toast: asked.toast,
                copy: asked.copy,
                action: asked.action,
                ..Outbox::default()
            });
        }
        if let Some(top) = self.stack.last_mut() {
            let asked = std::mem::take(top.view_mut().asked());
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

/// How the legends of a frame show.
#[derive(Clone, Copy)]
struct Legends {
    /// The height of their band, design units.
    band: f64,
    style: GlyphStyle,
    show: bool,
    /// Focus is on a chip of the bar, which takes OK. The page keeps Back alone.
    chip: bool,
    /// This page has a sheet over it, which has all the keys.
    under: Option<ScopeKey>,
}

impl Legends {
    /// What the shell shows for `screen`, a `root` or one that was pushed.
    fn words(&self, key: ScopeKey, screen: &Screen, root: bool, ctx: &Ctx) -> Shown {
        let view = screen.view();
        Shown {
            key,
            bottom: self.band,
            // A title's page has its name on its picture.
            title: (!root
                && !screen.keeps_bar()
                && !screen.is_sheet()
                && !matches!(screen, Screen::Title(_)))
            .then(|| view.titled(ctx)),
            hints: self.hints(screen, root, ctx),
            sheet: screen.is_sheet() && !root,
            under: self.under == Some(key),
            on_picture: screen.on_picture(),
            foot: screen.foot(ctx),
        }
    }

    fn hints(&self, screen: &Screen, root: bool, ctx: &Ctx) -> Vec<Hint> {
        if !self.show {
            return Vec::new();
        }
        let (view, split) = (screen.view(), ctx.split.is_some());
        let back = no_back_button(ctx.device);
        // An open field has the shoulders and Back to itself.
        let root = root && !view.editing();
        let every = view.names_every_key();
        let mut hints = view.hints(ctx);
        if self.chip {
            hints.retain(|h| h.key == HintKey::Back);
            let open = pf_l10n::common::common_open();
            hints.insert(0, Hint::new(HintKey::Confirm, open));
        }
        // A sheet of the page takes the shoulders and Back, as a pushed screen does.
        let root = root && !view.has_sheet();
        shortcuts(hints, self.style, root, back, split, every)
    }
}

/// One tag per controller in use, by number, each marked when its battery is low.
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

/// How far the top and bottom trays reach into the content, px: what each screen asks, by its share of
/// how strong all of them stand. So a tray recedes with the screen it serves, and one that both screens
/// of a push ask for stays as it is.
fn tray_reach(asks: impl IntoIterator<Item = ((f32, f32), f32)>) -> (f32, f32) {
    let mut all = 0.0;
    let sum = asks.into_iter().fold((0.0, 0.0), |sum, (ask, there)| {
        all += there;
        (sum.0 + ask.0 * there, sum.1 + ask.1 * there)
    });
    let share = |sum: f32| if all > 0.0 { sum / all } else { 0.0 };
    (share(sum.0), share(sum.1))
}

/// What the legend of a page names: the page's own `hints` in their order, and on a root the shoulders,
/// which go along the tabs. A root's Back goes up to its tab, so a pad's legend leaves it out unless
/// the page `names_every_key`; for a mouse the legend is the only way out. Where the host splits the
/// screen (`map`) the legend ends on ☰, the map. A remote has none of these buttons and shows no
/// legend, but one with no Back button to press (`no_back_button`) has Back there to tap.
fn shortcuts(
    mut hints: Vec<Hint>,
    glyphs: GlyphStyle,
    root: bool,
    no_back_button: bool,
    map: bool,
    names_every_key: bool,
) -> Vec<Hint> {
    if glyphs == GlyphStyle::Remote {
        hints.retain(|h| no_back_button && h.key == HintKey::Back);
        return hints;
    }
    if root {
        hints.retain(|h| {
            h.key != HintKey::Back || names_every_key || glyphs == GlyphStyle::Keyboard
        });
        let tabs = Hint::new(HintKey::Shoulders, pf_l10n::console::console_hint_tabs());
        let back = hints.iter().position(|h| h.key == HintKey::Back);
        hints.insert(back.unwrap_or(hints.len()), tabs);
    }
    if map {
        hints.push(Hint::new(
            HintKey::Menu,
            pf_l10n::console::console_map_title(),
        ));
    }
    hints
}

/// The device is keyed as a remote, but has no Back button to press.
fn no_back_button(device: &crate::screens::Device) -> bool {
    !device.platform.facts().back_button.given(device.tv)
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
