//! A screen on its own, for a test. [`Testbed`] keeps what the shell would hand it, on a clock that
//! goes on only when a frame is drawn, and hands it an input as the shell does.
//!
//! What a test wants to be another way it sets: the hosts, the store, the pads, the device. What the
//! screen asks the shell for gathers in [`Testbed::fx`], and a test takes it from there. It can
//! also read where things stand, what has focus and what was drawn on, and hold each frame against
//! the rules of motion ([`crate::motionprobe`]).

use crate::glyphs::HintKey;
use crate::input::Key;
use crate::library::LibraryShared;
use crate::model::{ConsoleShared, HostRow};
use crate::motionprobe::{Rules, DT};
use crate::pointer::{Pointer, PointerKind};
use crate::screens::map::Split;
use crate::screens::profiles::ProfileBook;
use crate::screens::{Ctx, Device, Outbox, Raw, ScreenView};
use crate::store::SnapshotStore;
use crate::theme::{Fonts, Frame};
use crate::view::{Drawn, Hosted};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadInfo};
use pf_client_core::trust::Settings;
use skia_safe::{IRect, Point, Rect};
use std::rc::Rc;

mod tests;
pub(crate) use tests::Names;

pub(crate) struct Testbed<S> {
    pub(crate) screen: S,
    pub(crate) hosts: Vec<HostRow>,
    pub(crate) settings: Settings,
    pub(crate) library: LibraryShared,
    /// What the host reports of its devices.
    pub(crate) console: ConsoleShared,
    /// What the hosts listed of their profiles.
    pub(crate) profiles: ProfileBook,
    /// Its own, in memory: the presets, the saved hosts, what the screen saves.
    pub(crate) store: SnapshotStore,
    pub(crate) device: Device,
    /// The connected controllers.
    pub(crate) pads: Vec<PadInfo>,
    /// The sides of a split screen, if it is one.
    pub(crate) split: Option<Split>,
    /// This app's Bluetooth access is refused.
    pub(crate) bluetooth_off: bool,
    /// A keyboard is attached.
    pub(crate) keyboard: bool,
    pub(crate) ui: Frame,
    /// What the screen asked for since a test last took it.
    pub(crate) fx: Outbox,
    /// The console's clock, and how much of it a frame takes, seconds.
    pub(crate) t: f64,
    pub(crate) dt: f64,
    /// The time of day, which a frame leaves as it is.
    pub(crate) now_ms: u64,
    /// Where the screen is drawn, px, and at what scale.
    pub(crate) rect: Rect,
    pub(crate) k: f64,
    pub(crate) surface: skia_safe::Surface,
    /// Under Reduce Motion a row of this screen is at once where it goes, so [`Self::walk`] lets it
    /// jump there.
    pub(crate) jumps: bool,
    fonts: Rc<Fonts>,
}

impl<S: Drawn> Testbed<Hosted<S>> {
    /// `screen` over `hosts`, all of a surface of 1280 by 800 px at a scale of 1.
    pub(crate) fn new(screen: Hosted<S>, hosts: &[HostRow]) -> Self {
        Testbed {
            screen,
            hosts: hosts.to_vec(),
            settings: Settings::default(),
            library: LibraryShared::default(),
            console: ConsoleShared::default(),
            profiles: ProfileBook::default(),
            store: SnapshotStore::new(Settings::default(), Vec::new()),
            device: Device::test(),
            pads: Vec::new(),
            split: None,
            bluetooth_off: false,
            keyboard: false,
            ui: Frame::default(),
            fx: Outbox::default(),
            t: 0.0,
            now_ms: *crate::screens::NOW_MS,
            dt: 1.0 / 60.0,
            rect: Rect::from_wh(1280.0, 800.0),
            k: 1.0,
            surface: skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap(),
            jumps: false,
            fonts: Rc::new(crate::theme::test_fonts(&[])),
        }
    }

    /// Hands the screen something through `act`, with what the shell gives along.
    pub(crate) fn with<T>(
        &mut self,
        act: impl FnOnce(&mut Hosted<S>, &mut Ctx, &mut Outbox) -> T,
    ) -> T {
        let mut ctx = Ctx {
            hosts: &self.hosts,
            console: &self.console,
            profiles: &self.profiles,
            device: &self.device,
            pads: &self.pads,
            split: self.split.as_ref(),
            bluetooth_off: self.bluetooth_off,
            keyboard: self.keyboard,
            t: self.t,
            now_ms: self.now_ms,
            ui: &self.ui,
            store: &self.store,
            ..Ctx::test(&mut self.settings, &self.library)
        };
        act(&mut self.screen, &mut ctx, &mut self.fx)
    }

    pub(crate) fn pad(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        self.with(|s, ctx, fx| s.menu(ev, ctx, fx))
    }

    pub(crate) fn go(&mut self, dir: MenuDir) -> Option<MenuPulse> {
        self.pad(MenuEvent::Move(dir))
    }

    /// The pointer or a finger on a point of the surface.
    pub(crate) fn point(&mut self, at: Point, kind: PointerKind) -> bool {
        use PointerKind::{Fling, LongPress, Pan, PanStart};
        let (x, y) = (at.x.into(), at.y.into());
        let p = Pointer { x, y, kind };
        self.with(|s, ctx, fx| match kind {
            LongPress | PanStart { .. } | Pan { .. } | Fling { .. } => {
                s.raw(Raw::Finger(p), ctx, fx)
            }
            _ => s.pointer(p, ctx, fx),
        })
    }

    pub(crate) fn text(&mut self, typed: &str) -> bool {
        self.with(|s, ctx, fx| s.raw(Raw::Text(typed), ctx, fx))
    }

    pub(crate) fn key(&mut self, key: Key) -> bool {
        self.with(|s, ctx, fx| s.raw(Raw::Key(key), ctx, fx))
    }

    pub(crate) fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.t += self.dt;
            let (mut surface, fonts) = (self.surface.clone(), self.fonts.clone());
            let (rect, k, dt) = (self.rect, self.k, self.dt);
            let canvas = surface.canvas();
            self.with(|s, ctx, fx| {
                // The screen adds to what the bed holds, and the bed has it back.
                std::mem::swap(s.asked(), fx);
                s.render(canvas, rect, k, dt, &fonts, ctx);
                std::mem::swap(s.asked(), fx);
            });
        }
    }

    /// Draws until nothing moves by itself.
    pub(crate) fn settle(&mut self) {
        let since = self.t;
        self.frames(1);
        while self.screen.moves() {
            assert!(self.t - since < 10.0, "it moves for ten seconds");
            self.frames(1);
        }
    }

    /// The keys of the hint row.
    pub(crate) fn hints(&mut self) -> Vec<HintKey> {
        let all = self.with(|s, ctx, _| s.hints(ctx));
        all.into_iter().map(|h| h.key).collect()
    }

    /// What a screen reader says.
    pub(crate) fn spoken(&mut self) -> Option<String> {
        self.with(|s, ctx, _| s.announcement(ctx))
    }

    /// Where the node with this id stands, px.
    pub(crate) fn place(&mut self, id: &str) -> Rect {
        let at = self.screen.tree().rect(id);
        at.unwrap_or_else(|| panic!("nothing is called {id}"))
    }

    /// The id of the node that has focus.
    pub(crate) fn focus(&mut self) -> Option<String> {
        self.screen.tree().focused().map(|on| on.0)
    }

    /// What the last frame drew on, in paint order.
    pub(crate) fn painted(&mut self) -> Vec<IRect> {
        self.screen.tree().painted().to_vec()
    }

    /// A frame that has to keep the rules of motion. Its `dt` is theirs ([`crate::motionprobe::DT`]).
    pub(crate) fn frame_by(&mut self, rules: &mut Rules) {
        crate::render::frame_begins();
        self.frames(1);
        let (ink, reduced) = (self.ui.ink, self.ui.reduce_motion);
        self.ui = Frame::new(ink, reduced, false, 0.0);
        let tree = self.screen.tree();
        let stands = tree.stand().into_iter();
        // Two things that are drawn in one node of the screen's share its id.
        let named = |(node, id, rect, opacity)| (format!("{id} {node}"), rect, opacity);
        let mut broken = rules.frame(stands.map(named));
        let on = tree.focused().filter(|_| tree.has_plate());
        broken.extend(rules.plate(on, tree.plate_busy()));
        assert!(broken.is_empty(), "{broken:?} at {:.3} s", self.t);
    }

    /// The screen `make` gives, from its first frame through each of `acts` with `ms` frames of a
    /// millisecond after it. All of them keep the rules of motion, also under Reduce Motion, and what
    /// has come to rest stands on whole pixels. An act that is an OK dips the plate at once.
    pub(crate) fn walk(make: impl Fn() -> Self, ms: usize, acts: &[fn(&mut Self)]) {
        for (k, reduced) in [(1.35, false), (1.0, true)] {
            let mut bed = make();
            (bed.k, bed.dt) = (k, DT);
            bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
            let jolt = if reduced && bed.jumps { f32::MAX } else { 0.55 };
            let mut rules = Rules::new(k, reduced, jolt);
            // The soft edges blur on the CPU here, and move nothing.
            crate::textprobe::set_bare(true);
            for act in std::iter::once::<fn(&mut Self)>(|_| ()).chain(acts.iter().copied()) {
                rules.acted();
                act(&mut bed);
                (0..ms).for_each(|_| bed.frame_by(&mut rules));
            }
            let since = bed.t;
            while bed.screen.moves() && bed.t - since < 3.0 {
                bed.frame_by(&mut rules);
            }
            crate::textprobe::set_bare(false);
            let broken = rules.rest(|n| !n.starts_with("plate"));
            assert!(broken.is_empty(), "{broken:?} at {k}");
        }
    }
}

/// From each side of `card` to what is on it, px: to `plates`, and to what is brighter than any plate,
/// `rim` or more from the card's own edge. Left, top, right, foot.
pub(crate) fn insets(
    surface: &mut skia_safe::Surface,
    card: Rect,
    plates: &[Rect],
    rim: f64,
) -> [f32; 4] {
    let image = surface.image_snapshot();
    let map = image.peek_pixels().expect("a raster surface");
    let seen = card.with_inset((rim as f32, rim as f32)).round_in();
    let bright = |x: &i32, y: i32| {
        let c = map.get_color((*x, y));
        c.r().min(c.g()) > 130
    };
    let mut sides = [f32::MAX; 4];
    let mut add = |r: Rect| {
        let to = [r.left - card.left, r.top - card.top];
        let from = [card.right - r.right, card.bottom - r.bottom];
        for (side, by) in sides.iter_mut().zip(to.into_iter().chain(from)) {
            *side = side.min(by);
        }
    };
    for y in seen.top.max(0)..seen.bottom.min(map.height()) {
        let row = seen.left.max(0)..seen.right.min(map.width());
        for x in row.filter(|x| bright(x, y)) {
            add(Rect::from_xywh(x as f32, y as f32, 1.0, 1.0));
        }
    }
    plates.iter().for_each(|p| add(*p));
    sides
}
