//! Ignored eyeball dump of the whole window: the sides composed in one picture as the presenter
//! and the skia overlay compose them. The size is the window's; each side takes its part from
//! `Sides::rects`. A console side draws through `Shell::render_part`; a stream side is a
//! stand-in picture with its chrome over it; the compact map goes on last.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_sides_window`.
//! What the pictures leave out is in the report of the commit that added them: the presenter's
//! real video, its Vulkan blend, and the exit banner.

use super::dump_sides_map::{
    console, picture, plays, plays_in, ring_open, world, Rig, World, CONSOLE_SETTLE, SETTLE, STEP,
};
use crate::shell::{Shell, Tab};
use crate::stream_chrome::{draw_hud, Hud};
use pf_client_core::menu_nav::PadInfo;
use pf_client_core::sides::{Rect as Part, SideId, Who, SIDE_MIN};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::hud::HudCorner;
use skia_safe::{Canvas, Color, Image, Rect, Surface};

/// What a stream side shows over its picture.
#[derive(Default)]
struct Over {
    /// The player numbers the roster shows as tags.
    tags: Vec<u8>,
    /// The side's last controller left.
    lost: bool,
    /// The held places with their seconds left.
    held: Vec<(u8, u32)>,
    /// The ring is open at the part's middle, with its sheet or without.
    ring: Option<bool>,
}

/// What one side shows.
enum Show {
    /// Its console, on a tab.
    Console(Tab),
    /// A stand-in stream under the chrome of a side of a split window.
    Stream(Over),
}

impl Show {
    fn stream() -> Show {
        Show::Stream(Over::default())
    }

    fn tagged(tags: &[u8]) -> Show {
        Show::Stream(Over {
            tags: tags.to_vec(),
            ..Over::default()
        })
    }
}

/// The window: its sides, a console for each, and what each shows.
struct Win<'a> {
    rig: &'a Rig,
    world: World,
    /// By side, in opening order.
    shells: Vec<Shell>,
    show: Vec<Show>,
    rings: Vec<Option<Image>>,
    pads: Vec<PadInfo>,
    /// What each stream side plays, as its console would report it.
    plays: Vec<(SideId, crate::Plays)>,
    compact: Option<crate::Map>,
    surface: Surface,
}

impl<'a> Win<'a> {
    /// `show` for each of `n` sides, side by side or, with two, `stacked`; pad `k` plays on the
    /// `k`th side. The window's size is the dump's.
    fn new(rig: &'a Rig, n: usize, stacked: bool, show: Vec<Show>) -> Win<'a> {
        let mut world = world(n, 4);
        if stacked {
            world.sides.stack();
        }
        let pads = world.pads(n as u8);
        let list: Vec<_> = (world.ids.iter().zip(&show))
            .filter(|(_, show)| matches!(show, Show::Stream(_)))
            .zip([
                ("Battlestation", Some("Aurora Drift")),
                ("Living Room", Some("Ember Keep")),
                ("Battlestation", None),
                ("Living Room", Some("Aurora Drift")),
            ])
            .map(|((id, _), (host, game))| (*id, plays(host, game)))
            .collect();
        let (w, h) = (rig.d.w as u32, rig.d.h as u32);
        let mut shells = Vec::new();
        for (i, &id) in world.ids.iter().enumerate() {
            let mut s = console();
            s.note_input_source(crate::console::InputSource::Pad);
            s.set_sides(&world.sides, id, |side| plays_in(&list, side));
            let part = (world.sides.rects(w, h)).find(|(side, _)| *side == id);
            match (&show[i], part) {
                (Show::Console(Tab::Hosts), _) => {}
                (Show::Console(tab), _) => assert!(s.switch_tab(*tab), "the tab opens"),
                // A stream's chrome draws in the look its console last drew.
                (Show::Stream(_), Some((_, part))) => {
                    s.in_stream = true;
                    let at = Part { x: 0, y: 0, ..part };
                    let mut scratch =
                        skia_safe::surfaces::raster_n32_premul((part.w as i32, part.h as i32))
                            .unwrap();
                    let first = pads.first();
                    let (name, pref) = (first.map(|p| p.name.as_str()), first.map(|p| p.pref));
                    for _ in 0..2 {
                        s.render_part(scratch.canvas(), at, &rig.fonts, name, pref, &pads);
                    }
                }
                (Show::Stream(_), None) => panic!("the side has no part"),
            }
            shells.push(s);
        }
        let least = world.sides.least(SIDE_MIN.0, SIDE_MIN.1);
        if let Some((lw, lh)) = least.filter(|&(lw, lh)| w < lw || h < lh) {
            println!("dump-note: {w}x{h} is under the least window {lw}x{lh} of {n} sides");
        }
        Win {
            rig,
            rings: show.iter().map(|_| None).collect(),
            show,
            world,
            shells,
            pads,
            plays: list,
            compact: None,
            surface: rig.d.surface(),
        }
    }

    fn open_map(&mut self, at: usize, who: Who) {
        self.shells[at].open_map(&self.world.sides, who);
        assert_eq!(self.shells[at].map_open(), Some(who), "the map opened");
    }

    /// A controller that came into use with no side, and the compact map for it.
    fn compact(&mut self, pad: u32) {
        let mut new = self.world.pad(3);
        (new.id, new.side) = (pad.to_string(), None);
        new.number = Some(self.world.ids.len() as u8 + 1);
        self.pads.push(new);
        let (sides, list) = (&self.world.sides, &self.plays);
        self.compact = Some(crate::Map::compact(sides, pad, |side| plays_in(list, side)));
    }

    /// One window frame, in the order the overlay draws it: the stand-in pictures under, then
    /// each side into its part, then the compact map across the window.
    fn frame(&mut self) {
        let (w, h) = (self.rig.d.w as u32, self.rig.d.h as u32);
        let fonts = &self.rig.fonts;
        let rects: Vec<(SideId, Part)> = self.world.sides.rects(w, h).collect();
        let canvas = self.surface.canvas();
        canvas.clear(Color::BLACK);
        let side_at = |id: SideId| self.world.ids.iter().position(|s| *s == id).unwrap();
        for (id, part) in &rects {
            let at = side_at(*id);
            if let Show::Stream(_) = self.show[at] {
                picture(canvas, *part, at);
            }
        }
        fonts.begin_frame();
        let first = self.pads.first();
        let (name, pref) = (first.map(|p| p.name.as_str()), first.map(|p| p.pref));
        for (id, part) in &rects {
            let at = side_at(*id);
            match &self.show[at] {
                Show::Console(_) => {
                    self.shells[at].render_part(canvas, *part, fonts, name, pref, &self.pads);
                }
                show => {
                    let ring = &mut self.rings[at];
                    chrome(
                        self.rig,
                        &mut self.shells[at],
                        show,
                        ring,
                        canvas,
                        *part,
                        &self.pads,
                    );
                }
            }
        }
        if let Some(map) = &mut self.compact {
            self.shells[0].draw_map(canvas, map, w, h, fonts, &self.pads, STEP);
        }
    }

    /// Settled frames, saved.
    fn shoot(&mut self, name: &str) {
        for _ in 0..SETTLE.max(CONSOLE_SETTLE) {
            self.frame();
        }
        self.rig.d.save(&mut self.surface, name);
    }
}

/// What a stream side draws over its picture: `Side::draw_chrome` (skia_overlay.rs), which builds
/// only with the Vulkan overlay. The HUD with the loss card, the ring, then the side's own map,
/// at the display's scale (1.0 at 100 %), clipped and moved to `part`.
fn chrome(
    rig: &Rig,
    s: &mut Shell,
    show: &Show,
    ring: &mut Option<Image>,
    canvas: &Canvas,
    part: Part,
    pads: &[PadInfo],
) {
    let Show::Stream(Over {
        tags,
        lost,
        held,
        ring: sheet,
    }) = show
    else {
        return;
    };
    let at = Rect::from_xywh(part.x as f32, part.y as f32, part.w as f32, part.h as f32);
    canvas.save();
    canvas.clip_rect(at, None, false);
    canvas.translate((part.x as f32, part.y as f32));
    let size = (part.w, part.h);
    let hud = Hud {
        stats: None,
        stats_corner: HudCorner::TopRight,
        stats_scale: 1.0,
        mic_notice: None,
        audio_mute: "",
        access: None,
        pill: None,
        held,
        tags,
        tags_alpha: 1.0,
        pad: GamepadPref::Xbox360,
        lost: *lost,
    };
    draw_hud(canvas, &s.ui, &rig.fonts, &hud, size, 1.0);
    if let Some(sheet) = sheet {
        let image = ring.get_or_insert_with(|| ring_open(rig, &s.ui, size, (0.5, 0.5), *sheet));
        canvas.draw_image(&*image, (0, 0), None);
    }
    s.draw_own_map(canvas, size, rig.d.h as u32, &rig.fonts, pads);
    canvas.restore();
}

/// The whole window, several sides at once, at the dump's size. `PF_DUMP_SIZE` is the window.
#[test]
#[ignore]
fn dump_sides_window() {
    scenes(&Rig::new(crate::dump::Dump::from_env((1280, 800))));
}

/// Every scene of the window's dump.
pub(super) fn scenes(rig: &Rig) {
    let tabs = [Tab::Hosts, Tab::Players, Tab::Settings, Tab::Hosts];
    let consoles = |n: usize| (0..n).map(|i| Show::Console(tabs[i])).collect::<Vec<_>>();
    let scene = |name: &str, n: usize, stacked: bool, show: Vec<Show>, then: &dyn Fn(&mut Win)| {
        rig.scene(name, || {
            let mut w = Win::new(rig, n, stacked, show);
            then(&mut w);
            w.shoot(name);
        });
    };
    let none = |_: &mut Win| {};

    scene("win-2h-consoles", 2, false, consoles(2), &none);
    scene("win-2v-consoles", 2, true, consoles(2), &none);
    scene("win-3-consoles", 3, false, consoles(3), &none);
    scene("win-4-consoles", 4, false, consoles(4), &none);

    let console_stream = vec![Show::Console(Tab::Hosts), Show::tagged(&[2])];
    scene("win-console-stream", 2, false, console_stream, &none);
    let streams = || vec![Show::tagged(&[1]), Show::tagged(&[2, 3])];
    scene("win-stream-stream", 2, false, streams(), &none);
    scene("win-stream-stream-stacked", 2, true, streams(), &none);

    let opens = |at: usize| move |w: &mut Win| w.open_map(at, Who::Pad(1));
    let beside = vec![Show::Console(Tab::Hosts), Show::stream()];
    scene("win-map-2", 2, false, beside, &opens(0));
    let four = vec![
        Show::Console(Tab::Hosts),
        Show::stream(),
        Show::Console(Tab::Players),
        Show::stream(),
    ];
    scene("win-map-4", 4, false, four, &opens(0));
    scene(
        "win-map-over-stream",
        2,
        false,
        vec![Show::stream(), Show::stream()],
        &opens(0),
    );

    let compact = |w: &mut Win| w.compact(9);
    scene(
        "win-compact-2-streams",
        2,
        false,
        vec![Show::stream(), Show::stream()],
        &compact,
    );
    scene("win-compact-2-consoles", 2, false, consoles(2), &compact);
    scene(
        "win-compact-3-streams",
        3,
        false,
        vec![Show::stream(), Show::stream(), Show::stream()],
        &compact,
    );

    let ring = |sheet| {
        Show::Stream(Over {
            ring: Some(sheet),
            ..Over::default()
        })
    };
    let rings = vec![ring(false), ring(true)];
    scene("win-ring-2", 2, false, rings, &none);

    scene("win-toast", 2, false, consoles(2), &|w| {
        let text = pf_l10n::console::console_side_moved_here(2);
        w.shells[0].show_pad_toast(text, Some(2));
    });
    let nobody = |w: &mut Win| {
        w.world.sides.gone(2);
        w.pads = w.world.pads(2);
        let sides = &w.world.sides;
        for (shell, id) in w.shells.iter_mut().zip(&w.world.ids) {
            shell.set_sides(sides, *id, |_| None);
        }
    };
    scene("win-nobody", 2, false, consoles(2), &nobody);
    let in_use = vec![Show::tagged(&[1]), Show::Console(Tab::Hosts)];
    scene("win-nobody-stream", 2, false, in_use, &nobody);

    let gone = Over {
        lost: true,
        held: vec![(1, 272)],
        ..Over::default()
    };
    let lost = vec![Show::Stream(gone), Show::tagged(&[2])];
    scene("win-lost", 2, false, lost, &none);
}

impl Win<'_> {
    /// One window frame with side `at` alone on a ground of magenta, a colour a console never
    /// paints: the other sides are not drawn.
    fn alone(&mut self, at: usize) {
        let (w, h) = (self.rig.d.w as u32, self.rig.d.h as u32);
        let id = self.world.ids[at];
        let part = (self.world.sides.rects(w, h)).find(|(side, _)| *side == id);
        let canvas = self.surface.canvas();
        canvas.clear(Color::MAGENTA);
        self.rig.fonts.begin_frame();
        let first = self.pads.first();
        let (name, pref) = (first.map(|p| p.name.as_str()), first.map(|p| p.pref));
        let part = part.expect("the side has a part").1;
        self.shells[at].render_part(canvas, part, &self.rig.fonts, name, pref, &self.pads);
    }

    /// The pixels outside side `at`'s part that are not the ground, and the first of them.
    fn spilled(&mut self, at: usize) -> (usize, Option<(i32, i32)>) {
        let (w, h) = (self.rig.d.w, self.rig.d.h);
        let id = self.world.ids[at];
        let part = (self.world.sides.rects(w as u32, h as u32)).find(|(side, _)| *side == id);
        let part = part.expect("the side has a part").1;
        let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
        let mut px = vec![0u8; (w * h * 4) as usize];
        assert!(self
            .surface
            .read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
        let ground = Color::MAGENTA;
        let ground = [ground.b(), ground.g(), ground.r(), ground.a()];
        let (mut n, mut first) = (0, None);
        for (i, p) in px.chunks_exact(4).enumerate() {
            let (x, y) = ((i as i32) % w, (i as i32) / w);
            let inside = x >= part.x as i32
                && x < (part.x + part.w) as i32
                && y >= part.y as i32
                && y < (part.y + part.h) as i32;
            if !inside && p != ground {
                n += 1;
                first.get_or_insert((x, y));
            }
        }
        (n, first)
    }
}

/// Each console side of a window of two, side by side and stacked, and of four, drawn alone
/// with what lies over it up: its focus plate and its shadow, the board's, a toast, its map
/// (a sheet), and the card of a side nobody is on. Not one pixel outside its part changes.
#[test]
fn a_side_draws_nothing_outside_its_part() {
    let tabs = [Tab::Hosts, Tab::Players, Tab::Settings, Tab::Players];
    let mut report = String::new();
    for (size, n, stacked) in [
        ((1280, 800), 2, false),
        ((1280, 800), 2, true),
        ((1068, 900), 4, false),
    ] {
        let rig = Rig::new(crate::dump::Dump::probe(size, None));
        for at in 0..n {
            // The keyboard stays on the first side, so somebody is always on it.
            for state in ["map", "nobody"]
                .into_iter()
                .filter(|s| at > 0 || *s == "map")
            {
                let show = (0..n).map(|i| Show::Console(tabs[i])).collect();
                let mut w = Win::new(&rig, n, stacked, show);
                if state == "map" {
                    w.open_map(at, Who::Pad(at as u32 + 1));
                } else {
                    w.world.sides.gone(at as u32 + 1);
                    let sides = &w.world.sides;
                    for (shell, id) in w.shells.iter_mut().zip(&w.world.ids) {
                        shell.set_sides(sides, *id, |_| None);
                    }
                }
                let text = pf_l10n::console::console_side_moved_here(2);
                w.shells[at].show_pad_toast(text, Some(2));
                // The backdrop and the blur draw in the last frames only: they cost the most.
                crate::textprobe::set_bare(true);
                for i in 0..SETTLE {
                    crate::textprobe::set_bare(i + 2 < SETTLE);
                    w.alone(at);
                }
                crate::textprobe::set_bare(false);
                let (spilled, first) = w.spilled(at);
                if spilled > 0 {
                    let (sw, sh) = size;
                    report += &format!(
                        "{sw}x{sh}, {n} sides, side {at} with its {state}: {spilled} px outside \
                         its part, the first at {first:?}\n"
                    );
                }
            }
        }
    }
    assert!(report.is_empty(), "\n{report}");
}
