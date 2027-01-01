//! The stream's UI, driven frame by frame on the CPU.

use super::*;
use crate::motionprobe::{Rules, DT};
use crate::widgets::{Chord, ChordKey};
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use skia_safe::Contains as _;

/// Draws `stream` as it stands `secs` after `facts`, having drawn each 60th of a second up to there.
pub(crate) fn play(
    stream: &mut StreamUi,
    facts: &StreamFacts,
    secs: f64,
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
) {
    let mut off = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
    let last = (secs * 60.0) as u32;
    for i in 0..=last {
        let now = facts.now + Duration::from_secs_f64(f64::from(i) / 60.0);
        let draws = stream.set(&StreamFacts { now, ..*facts }, None, ui, fonts);
        if draws && i < last {
            stream.frame(off.canvas(), None, ui, fonts);
        }
    }
    stream.frame(canvas, None, ui, fonts);
}

const SIZE: (u32, u32) = (1280, 720);

/// A stream's UI over a clear canvas, one 60th of a second after the other.
struct Rig {
    stream: StreamUi,
    now: Instant,
    ui: Frame,
    fonts: Fonts,
    surface: skia_safe::Surface,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            stream: StreamUi::default(),
            now: Instant::now(),
            ui: Frame::default(),
            fonts: crate::theme::test_fonts(&[]),
            surface: skia_safe::surfaces::raster_n32_premul((SIZE.0 as i32, SIZE.1 as i32))
                .unwrap(),
        }
    }

    /// The next frame. Answers what it drew on, or `None` where nothing asked for one.
    fn step(&mut self, facts: &StreamFacts) -> Option<Vec<IRect>> {
        self.now += Duration::from_nanos(1_000_000_000 / 60);
        let (now, size) = (self.now, SIZE);
        let facts = StreamFacts {
            now,
            size,
            ..*facts
        };
        if !self.stream.set(&facts, None, &self.ui, &self.fonts) {
            return None;
        }
        let canvas = self.surface.canvas();
        canvas.clear(skia_safe::Color::TRANSPARENT);
        match self.stream.frame(canvas, None, &self.ui, &self.fonts) {
            Painted::Rects(on) => Some(on.to_vec()),
            Painted::Whole => panic!("no map is up"),
        }
    }

    /// The canvas's strongest pixel, `secs` later, and the most it changed by from one frame to the
    /// next on the way.
    fn after(&mut self, facts: &StreamFacts, secs: f64) -> (u8, u8) {
        let (mut last, mut most) = (self.strength(), 0);
        for _ in 0..(secs * 60.0).round() as u32 {
            self.step(facts);
            let now = self.strength();
            most = most.max(now.abs_diff(last));
            last = now;
        }
        (last, most)
    }

    /// Checks each frame up to `secs` after `since`: the canvas's strongest pixel is `full` times what
    /// `share` says for that time.
    fn follow(
        &mut self,
        facts: &StreamFacts,
        (since, secs): (Instant, f64),
        full: u8,
        share: fn(f64) -> f64,
    ) {
        loop {
            self.step(facts);
            let t = (self.now - since).as_secs_f64();
            let (is, want) = (f64::from(self.strength()), share(t) * f64::from(full));
            assert!((is - want).abs() < 2.0, "{t:.3} s: {is} and not {want:.1}");
            if t >= secs {
                return;
            }
        }
    }

    /// Checks each of the next `frames`: it draws on `place`, and there the picture `whole` with the
    /// share of its strength that `share` says for the time since the first of them set out. Answers the
    /// last share.
    fn fades(
        &mut self,
        facts: &StreamFacts,
        frames: u32,
        place: &[IRect],
        whole: &[u8],
        share: impl Fn(f64) -> f64,
    ) -> f64 {
        let mut last = 1.0;
        for n in 1..=frames {
            assert_eq!(self.step(facts).as_deref(), Some(place), "frame {n}");
            assert!(self.stream.shows());
            last = share(f64::from(n) / 60.0);
            let off = |(now, all): (u8, &u8)| (f64::from(now) - f64::from(*all) * last).abs();
            let off = self.alphas().into_iter().zip(whole).map(off);
            let off = off.fold(0.0, f64::max);
            assert!(off < 3.0, "frame {n} is {off} off {last:.3} of the whole");
        }
        last
    }

    /// Frames until nothing asks for one. Answers what the last of them drew on.
    fn rest(&mut self, facts: &StreamFacts) -> Option<Vec<IRect>> {
        (0..240).map_while(|_| self.step(facts)).last()
    }

    fn strength(&mut self) -> u8 {
        self.alphas().into_iter().max().unwrap_or(0)
    }

    fn alphas(&mut self) -> Vec<u8> {
        let pixels = self.surface.peek_pixels().expect("a raster");
        let bytes = pixels.bytes().expect("its bytes");
        bytes.chunks_exact(4).map(|p| p[3]).collect()
    }
}

/// The statistics at Compact, with one field.
fn stats(field: &str) -> hud::Panel {
    hud::Panel::Chip(hud::Chip {
        fields: vec![field.into()],
        battery: None,
        notes: Vec::new(),
    })
}

/// The same facts again ask for no frame: nothing is edited, laid out, painted or named. A frame
/// that is drawn all the same edits and lays out nothing, and names what the last one did.
#[test]
fn an_unchanged_stream_asks_for_nothing() {
    let mut rig = Rig::new();
    let panel = stats("120 fps");
    let facts = StreamFacts {
        stats: Some(&panel),
        exit: Some("Hold Back to leave"),
        access: Some("Guest"),
        mic: Some(true),
        mute: Some("Muted by the host"),
        held: &[(2, 272)],
        split: true,
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    rig.stream.begin(rig.now);
    rig.stream.players(&[1], rig.now);
    assert_eq!(rig.step(&facts).expect("the first frame").len(), 7);
    while rig.step(&facts).is_some() {}
    let (mut frames, mut named) = (0, 0);
    for _ in 0..60 {
        let drew = rig.step(&facts);
        frames += usize::from(drew.is_some());
        named += drew.map_or(0, |on| on.len());
    }
    assert_eq!((frames, named), (0, 0));

    let was = rig.stream.chrome.painted().to_vec();
    let canvas = rig.surface.canvas();
    let painted = rig.stream.frame(canvas, None, &rig.ui, &rig.fonts);
    assert_eq!(painted, Painted::Rects(&was));
    assert_eq!(rig.stream.chrome.work(), (0, 0), "edits, layouts");

    // The look is one of the facts: the console's palette may change under a stream.
    rig.ui.ink = crate::theme::Ink::of(crate::palette::palette("paper"));
    assert!(rig.step(&facts).is_some(), "another palette");
    assert!(rig.step(&facts).is_none(), "the same one");
}

/// The line that says how to leave is there at once and whole for 5.4 seconds, and fades out evenly
/// over the 0.6 after that. What the host has to say takes its place, and its time runs on under that.
#[test]
fn the_exit_hint_shows_for_six_seconds() {
    let mut rig = Rig::new();
    let quiet = StreamFacts {
        exit: Some("Hold Back to leave"),
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    let notice = StreamFacts {
        notice: Some("Player 2 joined, and this line is longer"),
        ..quiet
    };
    assert_eq!(rig.after(&quiet, 0.5).0, 0, "no stream yet");
    let since = rig.now;
    rig.stream.begin(since);
    let line = rig.step(&quiet).expect("the line")[0];
    let (full, _) = rig.after(&quiet, 1.0);
    let wide = rig.step(&notice).expect("the notice")[0];
    assert!(wide.width() > line.width());
    rig.after(&notice, 1.0);
    assert_eq!(rig.step(&quiet).expect("the line again")[0], line);
    let share = |t: f64| ((6.0 - t) / 0.6).clamp(0.0, 1.0);
    rig.follow(&quiet, (since, 6.0), full, share);
    rig.step(&quiet);
    assert!(!rig.stream.shows() && !rig.stream.says_exit());
    assert!(rig.step(&quiet).is_none(), "and at rest");

    // A notice that finds it fading stands whole at once. The line is over then, and does not come
    // back as the notice goes.
    let since = rig.now;
    rig.stream.begin(since);
    rig.follow(&quiet, (since, 5.7), full, share);
    rig.step(&notice);
    assert!(rig.strength() >= full, "{} of {full}", rig.strength());
    rig.step(&quiet);
    assert!(!rig.stream.says_exit());
    assert_eq!(
        rig.rest(&quiet),
        Some(Vec::new()),
        "the last frame clears it"
    );
    assert!(rig.step(&quiet).is_none() && !rig.stream.shows());
}

/// How much of a thing that comes is there after so many seconds. Of one that goes the rest is left.
fn come(secs: f64) -> f64 {
    1.0 - (-secs / fade::FIELD).exp()
}

/// The stats panel fades in as the stats go on, and out with its last figures as they go off. Turned
/// round on its way it goes on from where it is. Other figures stand at once. Each frame of a fade names
/// the panel's place, the last ones clear it, and then nothing asks for one.
#[test]
fn the_stats_panel_fades_in_and_out() {
    for reduced in [false, true] {
        let mut rig = Rig::new();
        rig.ui.reduce_motion = reduced;
        let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
        let of = |panel| StreamFacts {
            stats: Some(panel),
            ..quiet
        };
        let (panel, other) = (stats("120 fps"), stats("119 fps"));
        let on = of(&panel);
        rig.after(&on, 2.0);
        let whole = rig.alphas();
        let place = rig.stream.chrome.painted().to_vec();
        assert_eq!(place.len(), 1);
        assert!(rig.step(&on).is_none(), "at rest");
        assert!(rig.step(&of(&other)).is_some());
        assert_eq!(Some(&rig.strength()), whole.iter().max());
        assert!(rig.step(&of(&other)).is_none(), "other figures do not fade");
        rig.step(&on);

        rig.fades(&quiet, 40, &place, &whole, |t| 1.0 - come(t));
        assert_eq!(rig.rest(&quiet), Some(Vec::new()));
        assert!((0..60).all(|_| rig.step(&quiet).is_none()));
        assert!(!rig.stream.shows() && rig.strength() == 0);
        assert!(rig.stream.chrome.stand().is_empty());
        rig.fades(&on, 6, &place, &whole, come);
        let there = come(0.1);
        let left = rig.fades(&quiet, 6, &place, &whole, |t| there * (1.0 - come(t)));
        rig.fades(&on, 30, &place, &whole, |t| left + (1.0 - left) * come(t));
    }
}

/// A notice, or a hint, is whole at once. It fades out with its last words as its host ends it, and one
/// that comes back meanwhile goes on from where it is. Other words take its place at once, whole,
/// whether it stands or fades.
#[test]
fn a_notice_fades_out_where_its_host_ends_it() {
    let quiet = StreamFacts::new(SIZE, 1.0, Instant::now());
    let notice = |says| StreamFacts {
        notice: Some(says),
        ..quiet
    };
    let hint = StreamFacts {
        hint: Some("Click to capture"),
        ..quiet
    };
    for on in [notice("Player 2 joined"), hint] {
        let mut rig = Rig::new();
        let place = rig.step(&on).expect("it comes");
        let whole = rig.alphas();
        assert!(place.len() == 1 && rig.step(&on).is_none(), "whole at once");
        rig.fades(&quiet, 40, &place, &whole, |t| 1.0 - come(t));
        assert_eq!(
            rig.rest(&quiet),
            Some(Vec::new()),
            "the last frame clears it"
        );
        assert!((0..60).all(|_| rig.step(&quiet).is_none()));
        assert!(!rig.stream.shows() && rig.stream.chrome.stand().is_empty());

        assert_eq!(rig.step(&on), Some(place.clone()));
        rig.fades(&quiet, 6, &place, &whole, |t| 1.0 - come(t));
        let left = 1.0 - come(0.1);
        rig.fades(&on, 30, &place, &whole, |t| left + (1.0 - left) * come(t));
        rig.rest(&on);

        let other = notice("The stream runs at 4K now, and this line is longer");
        let wide = rig.step(&other).expect("other words");
        let longer = rig.alphas();
        assert!(wide.len() == 1 && wide[0].width() > place[0].width());
        assert!(rig.step(&other).is_none(), "whole at once");
        rig.step(&on);
        assert!(rig.alphas() == whole && rig.step(&on).is_none());
        rig.fades(&quiet, 6, &place, &whole, |t| 1.0 - come(t));
        assert_eq!(
            rig.step(&other),
            Some(wide),
            "in the place of one that fades"
        );
        assert!(rig.alphas() == longer);
        rig.rest(&other);
        assert_eq!(rig.stream.chrome.stand().len(), 1);
    }
}

/// The panel and the pill come, go and turn round on their way by the rules of motion, under Reduce
/// Motion too. The scrim's spinner has every step drawn, so that none is as long as the first after a
/// rest.
#[test]
fn the_chrome_fades_by_the_rules() {
    crate::textprobe::set_bare(true);
    let panel = stats("120 fps");
    let step = |rig: &mut Rig, rules: &mut Rules, (on, says): (bool, bool), k: f32| {
        crate::render::frame_begins();
        rig.now += Duration::from_secs_f64(DT);
        let facts = StreamFacts {
            stats: on.then_some(&panel),
            notice: says.then_some("Player 2 joined"),
            resizing: true,
            ..StreamFacts::new(SIZE, k, rig.now)
        };
        assert!(rig.stream.set(&facts, None, &rig.ui, &rig.fonts));
        let mut off = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
        rig.stream.frame(off.canvas(), None, &rig.ui, &rig.fonts);
        let broken = rules.frame(rig.stream.chrome.stand());
        assert!(broken.is_empty(), "{broken:?}");
    };
    for (k, reduced) in [(1.35, false), (0.9, false), (1.0, true)] {
        for ms in [50, 100, 200, 300] {
            let mut rig = Rig::new();
            rig.ui.reduce_motion = reduced;
            let mut rules = Rules::new(f64::from(k), reduced, 0.0);
            let mut go = |ms: u32, on: bool, says: bool| {
                (0..ms).for_each(|_| step(&mut rig, &mut rules, (on, says), k));
                rig.stream.chrome.stand().len()
            };
            go(ms, true, true);
            go(ms, false, true);
            go(ms, true, false);
            go(ms, false, true);
            go(ms, false, false);
            go(ms, true, true);
            assert_eq!(go(ms, false, false), 3, "the scrim, and two that fade");
            assert_eq!(go(1000, true, true), 3);
            assert_eq!(go(1000, false, false), 1);
        }
    }
    crate::textprobe::set_bare(false);
}

/// The players' tags come in on a change, fast and then slower, fade out evenly over the last 0.6 of
/// their four seconds, and turn round where another change finds them on the way out. The loss card
/// takes their place at once, and the next stream has nothing of them.
#[test]
fn the_players_tags_come_and_go() {
    let mut rig = Rig::new();
    let facts = StreamFacts {
        split: true,
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    let share = |t: f64| (1.0 - (-t / 0.08).exp()).min((4.0 - t) / 0.6).max(0.0);
    rig.stream.players(&[1], rig.now);
    let (full, _) = rig.after(&facts, 3.0);
    assert!(full > 0);
    assert_eq!(rig.after(&facts, 2.0).0, 0);
    let since = rig.now;
    rig.stream.players(&[1, 2], since);
    rig.follow(&facts, (since, 4.1), full, share);
    let since = rig.now;
    rig.stream.players(&[1], since);
    rig.follow(&facts, (since, 3.7), full, share);
    let left = rig.strength();
    assert!(left > 0 && left < full, "{left} of {full}");
    rig.stream.players(&[1, 2], rig.now);
    let (again, jump) = rig.after(&facts, 1.0);
    assert_eq!(again, full);
    assert!(jump < full / 2, "no jump back: {jump} of {full}");
    assert_eq!(rig.after(&facts, 4.0).0, 0, "gone");

    rig.stream.players(&[1], rig.now);
    rig.after(&facts, 1.0);
    rig.stream.players(&[], rig.now);
    assert_eq!(rig.step(&facts).expect("the card").len(), 1);

    rig.stream.players(&[1], rig.now);
    rig.after(&facts, 1.0);
    rig.stream.end();
    rig.stream.begin(rig.now);
    let on = rig.step(&facts).expect("another picture");
    assert!(on.is_empty(), "the next stream starts clear: {on:?}");
}

/// While the stream takes another size its scrim covers the picture, and the spinner on it asks for
/// every frame, under Reduce Motion too. Then nothing is left.
#[test]
fn the_resize_scrim_covers_the_picture_while_it_lasts() {
    let mut rig = Rig::new();
    rig.ui.reduce_motion = true;
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    let resizing = StreamFacts {
        resizing: true,
        ..quiet
    };
    let whole = IRect::from_wh(SIZE.0 as i32, SIZE.1 as i32);
    for _ in 0..30 {
        let on = rig.step(&resizing).expect("the spinner turns");
        assert!(on[0].contains(whole), "{on:?}");
    }
    assert_eq!(rig.step(&quiet), Some(Vec::new()));
    assert!(rig.step(&quiet).is_none() && !rig.stream.shows());
}

/// The ring asks for frames while it opens and closes, and for none at rest. What it drew counts to
/// what the frame did, also in the frame after it is gone, which draws nothing.
#[test]
fn the_ring_asks_for_frames_only_while_it_moves() {
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    let whole = IRect::from_wh(SIZE.0 as i32, SIZE.1 as i32);
    rig.step(&quiet);
    assert!(rig.step(&quiet).is_none() && !rig.stream.shows());
    rig.stream
        .ring
        .input(RingInput::Toggle { x: 300.0, y: 200.0 });
    let on = rig.step(&quiet).expect("the ring opens");
    assert!(on.iter().any(|r| r.contains(whole)), "its scrim: {on:?}");
    let opening = (0..600).take_while(|_| rig.step(&quiet).is_some()).count();
    assert!((20..200).contains(&opening), "{opening} frames");
    assert!(rig.stream.shows() && rig.strength() > 0);
    assert!((0..60).all(|_| rig.step(&quiet).is_none()), "at rest");

    rig.stream.ring.menu(MenuEvent::Move(MenuDir::Right));
    assert!(rig.step(&quiet).is_some(), "another disc is lit");
    rig.stream.ring.input(RingInput::Cancel);
    let mut last = None;
    while let Some(on) = rig.step(&quiet) {
        last = Some(on);
    }
    assert_eq!(last, Some(Vec::new()), "the last frame clears it");
    assert!(!rig.stream.shows() && rig.strength() == 0);
}

/// The ring closes once nobody has touched it for eight seconds of the frames' time, however long the
/// frames themselves take.
#[test]
fn an_idle_ring_closes_by_the_time_of_the_frames() {
    let mut rig = Rig::new();
    rig.stream
        .ring
        .input(RingInput::Toggle { x: 300.0, y: 200.0 });
    let mut open = |secs: f64| {
        let now = rig.now + Duration::from_secs_f64(secs);
        let facts = StreamFacts::new(SIZE, 1.0, now);
        rig.stream.set(&facts, None, &rig.ui, &rig.fonts);
        rig.stream.ring.open()
    };
    assert!(open(0.0) && open(7.9));
    assert!(!open(8.1));
}

/// Where the key at this place of the keyboard was last drawn, px.
fn key(stream: &StreamUi, row: usize, col: usize) -> skia_safe::Rect {
    let id = format!("key {row} {col}");
    let all = stream.keys.tree().stand();
    all.iter().find(|n| n.1 == id).expect("a key").2
}

fn typed(stream: &mut StreamUi) -> Vec<KeyMsg> {
    std::iter::from_fn(|| stream.take_key()).collect()
}

fn named(name: &'static str) -> Chord {
    Chord {
        key: Some(ChordKey::Named(name)),
        ..Chord::default()
    }
}

/// A tap of these keys.
fn tap(chord: Chord) -> [KeyMsg; 2] {
    [KeyMsg::Down(chord), KeyMsg::Up]
}

/// Puts focus of the keyboard on the key at this place, from the one at `from`, with a controller.
fn go(stream: &mut StreamUi, from: (usize, usize), to: (usize, usize)) {
    use MenuDir::{Down, Left, Right, Up};
    let rows = if to.0 < from.0 { Up } else { Down };
    for _ in 0..from.0.abs_diff(to.0) {
        stream.menu(MenuEvent::Move(rows));
    }
    let at = |stream: &StreamUi| {
        let on = stream.keys.tree().focused().expect("on a key").0;
        on.rsplit(' ').next().unwrap().parse::<usize>().unwrap()
    };
    while at(stream) != to.1 {
        let dir = if at(stream) < to.1 { Right } else { Left };
        stream.menu(MenuEvent::Move(dir));
    }
}

/// What the quick actions go by on a stream whose keyboard row has these `buttons`, ids of the settings.
fn with_row(buttons: &[&str]) -> RingFacts {
    let row = buttons.iter().map(|id| format!("{id:?}"));
    let row = row.collect::<Vec<_>>().join(",");
    RingFacts {
        overlay_actions: format!(
            r#"{{"v":2,"row":[{row}],"shortcuts":[
                {{"id":"tasks","label":"Task Manager","keys":["ctrl","shift","escape"]}},
                {{"id":"close","keys":["alt","f4"]}}]}}"#
        ),
        stats_tier: "Off".into(),
        ..RingFacts::default()
    }
}

/// Where the button `i` of the keyboard row was last drawn, px. `None`: there is none.
fn button(stream: &StreamUi, i: usize) -> Option<skia_safe::Rect> {
    let id = format!("button {i}");
    let all = stream.keys.tree().stand();
    all.iter().find(|n| n.1 == id).map(|n| n.2)
}

/// What has focus on the keyboard.
fn focused(stream: &StreamUi) -> String {
    stream.keys.tree().focused().expect("on a key").0
}

/// With no button the keyboard is as high as its keys. A row has it grow by one line, and what is said
/// over it goes up by as much. On a low screen the line gets lower as the keys do.
#[test]
fn the_keyboard_row_takes_room_only_with_a_button() {
    let at = |facts: Option<&RingFacts>, scale: f32| {
        let mut rig = Rig::new();
        let facts = StreamFacts {
            notice: Some("This host can't type that character"),
            ring: facts,
            ..StreamFacts::new(SIZE, scale, rig.now)
        };
        rig.stream.keyboard(true);
        while rig.step(&facts).is_some() {}
        rig
    };
    let stands = |facts: Option<&RingFacts>| {
        let rig = at(facts, 1.0);
        let pill = rig.stream.chrome.painted()[0].bottom - 2;
        (button(&rig.stream, 0), key(&rig.stream, 0, 0).top, pill)
    };
    let unedited = RingFacts::default();
    let none = stands(None);
    assert_eq!(none, (None, 458.0, 438));
    for facts in [unedited, with_row(&[]), with_row(&["key:hyper"])] {
        assert_eq!(stands(Some(&facts)), none);
    }
    let (row, digit, pill) = stands(Some(&with_row(&["key:f5"])));
    let row = row.expect("a button");
    assert_eq!((row.top, row.bottom), (406.0, 452.0));
    assert_eq!((digit, pill), (458.0, 438 - 52));

    let low = at(Some(&with_row(&["key:f5"])), 2.6);
    let row = button(&low.stream, 0).expect("a button");
    let digit = key(&low.stream, 0, 0);
    assert!(row.top > 0.0 && row.bottom < digit.top, "{row:?}");
    assert!((row.height() - digit.height()).abs() <= 1.0 && row.height() < 46.0 * 2.6);
}

/// Up from a digit goes to the nearest button and Down to the nearest digit, on every page. The line
/// stops at its ends, and a button that was out of view scrolls in whole. The keyboard opens on a key.
#[test]
fn a_controller_walks_the_keyboard_row() {
    use MenuDir::{Down, Left, Right, Up};
    let mut rig = Rig::new();
    let ids: Vec<String> = (1..=14).map(|n| format!("key:f{n}")).collect();
    let row = with_row(&ids.iter().map(|id| &**id).collect::<Vec<_>>());
    let facts = StreamFacts {
        ring: Some(&row),
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    rig.stream.keyboard(true);
    let rest = |rig: &mut Rig| while rig.step(&facts).is_some() {};
    let steps = |rig: &mut Rig, dirs: &[MenuDir]| {
        for dir in dirs {
            rig.stream.menu(MenuEvent::Move(*dir));
            rest(rig);
        }
        focused(&rig.stream)
    };
    rest(&mut rig);
    assert_eq!(focused(&rig.stream), "key 1 0");
    assert_eq!(steps(&mut rig, &[Up, Right, Right, Up]), "button 2");
    assert_eq!(steps(&mut rig, &[Down]), "key 0 2");
    assert_eq!(steps(&mut rig, &[Up, Left, Left, Left, Left]), "button 0");
    assert_eq!(steps(&mut rig, &[Up]), "button 0", "nothing is over it");

    let (first, last) = (key(&rig.stream, 0, 0), key(&rig.stream, 0, 9));
    let out = button(&rig.stream, 13).expect("drawn or not");
    assert!(out.left > last.right, "{out:?}");
    assert_eq!(steps(&mut rig, &[Right; 20]), "button 13");
    let shown = button(&rig.stream, 13).expect("a button");
    assert_eq!(shown.right, last.right, "the end of the line");
    assert!(button(&rig.stream, 0).expect("a button").right < first.left);
    assert_eq!(steps(&mut rig, &[Down]), "key 0 9");
    let stays = button(&rig.stream, 13);
    assert_eq!(stays, Some(shown), "the line stays where it was");
    assert_eq!(steps(&mut rig, &[Up]), "button 13");

    // The symbols, the special keys and the letters have the same line over the same digits, and so do
    // the accents.
    steps(&mut rig, &[Left; 13]);
    let at = button(&rig.stream, 0);
    for next in [0, 0, 0, 1] {
        assert_eq!(steps(&mut rig, &[Down]), "key 0 0");
        go(&mut rig.stream, (0, 0), (4, next));
        rig.stream.menu(MenuEvent::Confirm);
        go(&mut rig.stream, (4, next), (0, 0));
        assert_eq!(steps(&mut rig, &[Up]), "button 0");
        assert_eq!(button(&rig.stream, 0), at);
    }

    rig.stream.menu(MenuEvent::Back);
    rest(&mut rig);
    rig.stream.keyboard(true);
    rest(&mut rig);
    assert_eq!(focused(&rig.stream), "key 0 0", "the last key");
}

/// A key of the row goes down and up as a key of the keyboard does, with the modifiers that wait, and
/// those of the row are the keyboard's.
#[test]
fn a_button_of_the_row_is_a_key_of_the_host() {
    use MenuEvent::{Confirm, Move};
    let mut rig = Rig::new();
    let row = with_row(&["key:control", "key:F5", "key:shift"]);
    let facts = StreamFacts {
        ring: Some(&row),
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    rig.stream.keyboard(true);
    while rig.step(&facts).is_some() {}
    let stream = &mut rig.stream;
    (0..2).for_each(|_| _ = stream.menu(Move(MenuDir::Up)));
    stream.menu(Confirm);
    assert!(typed(stream).is_empty(), "it waits");
    stream.menu(Move(MenuDir::Right));
    let refresh = Chord {
        ctrl: true,
        ..named("f5")
    };
    stream.press(Confirm);
    assert_eq!(typed(stream), [KeyMsg::Down(refresh)]);
    stream.release(Confirm);
    assert_eq!(typed(stream), [KeyMsg::Up]);
    stream.menu(Confirm);
    assert_eq!(typed(stream), tap(named("f5")), "Ctrl is spent");

    stream.menu(Move(MenuDir::Right));
    stream.menu(Confirm);
    (0..2).for_each(|_| _ = stream.menu(Move(MenuDir::Down)));
    stream.menu(Confirm);
    let capital = typed(stream);
    assert!(
        matches!(capital[..], [KeyMsg::Type(c)] if c.is_uppercase()),
        "{capital:?}"
    );
}

/// A quick action of the row runs as on the ring, which stays closed: a key combination goes out with
/// the modifiers that wait, a destructive action waits for a second press, and one that can't run says
/// why. What the ring says stands in the pill over the keyboard for two seconds.
#[test]
fn a_button_of_the_row_runs_a_quick_action() {
    use pf_client_core::ring::RingCommand::{CycleStats, EndStream, Keyboard, Shortcut};
    use MenuEvent::{Confirm, Move};
    let mut rig = Rig::new();
    let ids = ["shortcut:tasks", "end_stream", "mic", "stats", "keyboard"];
    let row = with_row(&[&["key:alt"][..], &ids].concat());
    let facts = StreamFacts {
        ring: Some(&row),
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    rig.stream.keyboard(true);
    while rig.step(&facts).is_some() {}
    rig.stream.menu(Move(MenuDir::Up));
    rig.stream.menu(Move(MenuDir::Up));
    let press = |rig: &mut Rig, steps: usize| {
        (0..steps).for_each(|_| _ = rig.stream.menu(Move(MenuDir::Right)));
        rig.stream.menu(Confirm);
        assert!(!rig.stream.ring.open() && typed(&mut rig.stream).is_empty());
        rig.step(&facts);
        let says = rig.stream.ring.says().map(String::from);
        let quiet = rig.stream.chrome.painted().is_empty();
        assert!(says.is_none() || !quiet, "the pill has it");
        (rig.stream.ring.take_command(), says)
    };
    assert_eq!(press(&mut rig, 0), (None, None), "Alt waits");
    let keys = ["alt", "ctrl", "shift", "escape"].map(String::from);
    let tasks = Shortcut(keys.to_vec());
    assert_eq!(press(&mut rig, 1), (Some(tasks), None));
    let confirm = pf_l10n::client::ring_end_stream_confirm().to_owned();
    assert_eq!(press(&mut rig, 1), (None, Some(confirm.clone())));
    assert_eq!(press(&mut rig, 0), (Some(EndStream), None));
    assert_eq!(press(&mut rig, 0), (None, Some(confirm.clone())));
    rig.after(&facts, 4.0);
    assert_eq!(rig.stream.ring.says(), None);
    assert!(rig.stream.chrome.painted().is_empty(), "the pill is gone");
    assert_eq!(press(&mut rig, 0), (None, Some(confirm)), "armed anew");

    let off = pf_l10n::client::ring_mic_unavailable().to_owned();
    assert_eq!(press(&mut rig, 1), (None, Some(off)));
    let (stats, says) = press(&mut rig, 1);
    assert_eq!(stats, Some(CycleStats));
    assert!(says.is_some_and(|says| says.ends_with("Off")));
    assert_eq!(press(&mut rig, 1).0, Some(Keyboard));
}

/// A finger's drag across the row scrolls it and presses nothing, and its tap leaves the row where it
/// is: a second tap there finds the same button. A drag on the keys moves nothing.
#[test]
fn a_finger_scrolls_the_keyboard_row() {
    use pf_client_core::console::PointerButton::Primary;
    use pf_client_core::ring::RingCommand::EndStream;
    let mut rig = Rig::new();
    let mut ids = vec!["shortcut:tasks"; 6];
    ids.extend(["end_stream", "key:f5"]);
    let row = with_row(&ids);
    let facts = StreamFacts {
        ring: Some(&row),
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    rig.stream.keyboard(true);
    let rest = |rig: &mut Rig| while rig.step(&facts).is_some() {};
    rest(&mut rig);
    let drag = |rig: &mut Rig, (x, y): (f32, f32), by: f32| {
        let (button, touch) = (Primary, true);
        let down = PointerInput::Down {
            x,
            y,
            button,
            touch,
        };
        rig.stream.pointer(down);
        for i in 1..=10 {
            let x = x + by * i as f32 / 10.0;
            rig.stream.pointer(PointerInput::Move { x, y });
            rig.step(&facts);
        }
        (0..20).for_each(|_| _ = rig.step(&facts));
        let x = x + by;
        rig.stream.pointer(PointerInput::Up { x, y, button });
        rest(rig);
        button_left(&rig.stream)
    };
    fn button_left(stream: &StreamUi) -> f32 {
        button(stream, 0).expect("a button").left
    }
    let start = button_left(&rig.stream);
    let y = button(&rig.stream, 0).expect("a button").center_y();
    let moved = drag(&mut rig, (700.0, y), -200.0);
    assert!(moved < start - 150.0, "{start} {moved}");
    assert_eq!(drag(&mut rig, (700.0, y + 150.0), 200.0), moved);
    assert_eq!(drag(&mut rig, (700.0, y), -900.0), {
        let last = button(&rig.stream, 7).expect("a button").right;
        assert_eq!(last, key(&rig.stream, 0, 9).right);
        button_left(&rig.stream)
    });
    assert!(typed(&mut rig.stream).is_empty() && rig.stream.ring.take_command().is_none());
    assert_eq!(focused(&rig.stream), "key 1 0");

    let end = button(&rig.stream, 6).expect("a button");
    for fires in [None, Some(EndStream)] {
        drag(&mut rig, (end.center_x(), y), 0.0);
        assert_eq!(rig.stream.ring.take_command(), fires);
        assert_eq!(button(&rig.stream, 6), Some(end));
    }

    // A mouse that crosses the keys, or turns its wheel there, moves no focus from the row.
    let (x, y) = (end.center_x(), y + 150.0);
    for input in [
        PointerInput::Move { x, y },
        PointerInput::Wheel { x, y, dy: 1.0 },
    ] {
        rig.stream.pointer(input);
        assert_eq!(focused(&rig.stream), "button 6", "{input:?}");
    }
}

/// The keyboard takes a controller's presses from the ring's place on, and hands the host what they
/// type. Return leaves it up, and Y, Back and the host put it away without one. It comes back on its
/// last key, on the layer it had and with Shift as it was.
#[test]
fn a_controller_types_on_the_keyboard() {
    use KeyMsg::Type;
    use MenuDir::{Down, Left, Right, Up};
    use MenuEvent::{Back, Confirm, Move, Secondary, Tertiary};
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    let mut says = |acts: &[MenuEvent], what: &[KeyMsg], up: bool| {
        for ev in acts {
            assert!(rig.stream.menu(*ev).is_some(), "{ev:?}");
        }
        assert_eq!(typed(&mut rig.stream), what, "{acts:?}");
        assert_eq!(rig.stream.typing(), up, "{acts:?}");
        while rig.step(&quiet).is_some() {}
        assert_eq!(rig.stream.shows(), up);
        rig.stream.keyboard(true);
    };
    assert!(!StreamUi::default().typing());
    says(&[], &[], false);
    let [down, up] = tap(named("backspace"));
    says(
        &[Confirm, Move(Right), Confirm, Tertiary],
        &[Type('q'), Type('w'), down, up],
        true,
    );
    let symbols = [Move(Down), Move(Down), Move(Down), Move(Left), Confirm];
    says(&symbols, &[], true);
    says(&[Back], &[], false);
    says(&[Move(Up), Confirm], &[Type('|')], true);
    // Past the keys that type nothing, back to the letters, and on to Shift.
    says(&[Move(Down), Confirm, Confirm], &[], true);
    says(&[Move(Right), Move(Right), Confirm, Secondary], &[], false);
    says(&[Move(Up), Confirm], &[Type('C')], true);
    says(&[Move(Down)], &[], true);
    says(&[Move(Right); 6], &[], true);
    let enter = tap(named("enter"));
    says(&[Confirm, Confirm], &[enter, enter].concat(), true);
    says(&[Back], &[], false);

    rig.stream.keyboard(false);
    let pulse = rig.stream.menu(Confirm);
    assert!(pulse.is_none(), "neither it nor the ring is up");
    rig.stream.keyboard(true);
    rig.stream.menu(Move(Left));
    rig.stream.menu(Confirm);
    rig.stream.end();
    assert!(!rig.stream.typing() && typed(&mut rig.stream).is_empty());
}

/// A modifier goes with the next key, as one chord, and waits no longer than the keyboard is up. Twice
/// it is a tap of its own.
#[test]
fn a_controller_presses_the_hosts_shortcuts() {
    let mut rig = Rig::new();
    let stream = &mut rig.stream;
    stream.keyboard(true);
    stream.menu(MenuEvent::Move(MenuDir::Right));
    let (ctrl, c, w) = ((4, 3), (3, 2), (1, 1));
    let press = |stream: &mut StreamUi| _ = stream.menu(MenuEvent::Confirm);
    go(stream, w, ctrl);
    press(stream);
    go(stream, ctrl, c);
    press(stream);
    press(stream);
    let copy = Chord {
        ctrl: true,
        key: Some(ChordKey::Char('c')),
        ..Chord::default()
    };
    let [down, up] = tap(copy);
    assert_eq!(typed(stream), [down, up, KeyMsg::Type('c')]);
    go(stream, c, ctrl);
    press(stream);
    press(stream);
    let own = Chord { key: None, ..copy };
    assert_eq!(typed(stream), tap(own));

    for away in [true, false] {
        press(stream);
        match away {
            true => _ = stream.menu(MenuEvent::Back),
            false => stream.keyboard(false),
        }
        stream.keyboard(true);
        go(stream, ctrl, c);
        press(stream);
        assert_eq!(typed(stream), [KeyMsg::Type('c')], "it waits no longer");
        go(stream, c, ctrl);
    }
}

/// A press of the mouse types the key under it, a finger types as it lifts, one between two keys does
/// nothing, and one beside the keyboard puts it away. All of it is the keyboard's, even over an open
/// ring.
#[test]
fn a_pointer_types_on_the_keyboard() {
    use pf_client_core::console::PointerButton::{Primary, Secondary};
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    let toggle = RingInput::Toggle { x: 640.0, y: 360.0 };
    rig.stream.ring.input(toggle);
    rig.stream.keyboard(true);
    while rig.step(&quiet).is_some() {}
    let press = |stream: &mut StreamUi, x: f32, y: f32, button, touch| {
        stream.pointer(PointerInput::Down {
            x,
            y,
            button,
            touch,
        })
    };
    let at = key(&rig.stream, 1, 2);
    let (x, y) = (at.center_x(), at.center_y());
    assert!(press(&mut rig.stream, x, y, Primary, false));
    assert_eq!(typed(&mut rig.stream), [KeyMsg::Type('e')]);
    assert!(press(&mut rig.stream, x, y, Primary, true));
    assert!(typed(&mut rig.stream).is_empty(), "the finger is down");
    let button = Primary;
    rig.stream.pointer(PointerInput::Up { x, y, button });
    assert_eq!(typed(&mut rig.stream), [KeyMsg::Type('e')]);
    assert!(press(&mut rig.stream, at.right + 3.5, y, Primary, false));
    assert!(typed(&mut rig.stream).is_empty() && rig.stream.typing());

    assert!(press(&mut rig.stream, x, 40.0, Primary, false));
    assert!(typed(&mut rig.stream).is_empty() && !rig.stream.typing());
    assert!(rig.stream.ring.open(), "the press was not the ring's");
    rig.stream.keyboard(true);
    assert!(press(&mut rig.stream, x, y, Secondary, false));
    assert!(!rig.stream.typing() && rig.stream.ring.open());
}

/// A key of the host is down from the press of a button to the release of that one, for the host to
/// repeat. It comes up before another key goes down, and when the keyboard goes.
#[test]
fn a_held_button_holds_a_key_of_the_host() {
    use MenuEvent::{Back, Confirm, Secondary, Tertiary};
    let mut rig = Rig::new();
    let stream = &mut rig.stream;
    stream.keyboard(true);
    let [down, up] = tap(named("backspace"));
    assert!(stream.press(Tertiary).is_some());
    assert_eq!(typed(stream), [down]);
    stream.release(Confirm);
    assert!(typed(stream).is_empty(), "another button");
    stream.release(Tertiary);
    stream.release(Tertiary);
    assert_eq!(typed(stream), [up], "once");

    stream.press(Confirm);
    stream.release(Confirm);
    assert_eq!(typed(stream), [KeyMsg::Type('q')], "a text is no key");
    stream.press(Tertiary);
    stream.press(Confirm);
    stream.release(Tertiary);
    assert_eq!(typed(stream), [down, up, KeyMsg::Type('q')]);

    for away in [Some(Back), Some(Secondary), None] {
        stream.press(Tertiary);
        match away {
            Some(ev) => _ = stream.menu(ev),
            None => stream.keyboard(false),
        }
        assert!(!stream.typing());
        stream.release(Tertiary);
        assert_eq!(typed(stream), [down, up], "{away:?}");
        stream.keyboard(true);
    }
    stream.press(Tertiary);
    stream.end();
    assert!(typed(stream).is_empty(), "the host has let go of all");
}

/// The mouse holds a key of the host from its press to its release, and so does a finger that stays on
/// one. A finger's tap is over at once. On a key that types text, or that only changes the keyboard, a
/// finger acts as it lifts, however long it stayed.
#[test]
fn a_pointer_holds_a_key_of_the_host() {
    use pf_client_core::console::PointerButton::Primary;
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    rig.stream.keyboard(true);
    while rig.step(&quiet).is_some() {}
    let [enter, e, ctrl] = [(4, 8), (1, 2), (4, 3)].map(|(r, c)| key(&rig.stream, r, c).center());
    let down = |rig: &mut Rig, at: skia_safe::Point, touch| {
        let (x, y, button) = (at.x, at.y, Primary);
        let down = PointerInput::Down {
            x,
            y,
            button,
            touch,
        };
        rig.stream.pointer(down)
    };
    let lift = |rig: &mut Rig, at: skia_safe::Point| {
        let (x, y, button) = (at.x, at.y, Primary);
        rig.stream.pointer(PointerInput::Up { x, y, button })
    };
    let stays = |rig: &mut Rig| (0..40).for_each(|_| _ = rig.step(&quiet));
    let [pressed, up] = tap(named("enter"));

    down(&mut rig, enter, false);
    stays(&mut rig);
    assert_eq!(typed(&mut rig.stream), [pressed], "the mouse");
    lift(&mut rig, enter);
    assert_eq!(typed(&mut rig.stream), [up]);

    down(&mut rig, enter, true);
    assert!(typed(&mut rig.stream).is_empty());
    lift(&mut rig, enter);
    assert_eq!(typed(&mut rig.stream), [pressed, up], "a tap");

    down(&mut rig, enter, true);
    stays(&mut rig);
    assert_eq!(typed(&mut rig.stream), [pressed], "a finger that stays");
    lift(&mut rig, enter);
    assert_eq!(typed(&mut rig.stream), [up]);
    for cancels in [true, false] {
        down(&mut rig, enter, true);
        stays(&mut rig);
        match cancels {
            true => _ = rig.stream.pointer(PointerInput::Cancel),
            false => rig.stream.let_go(),
        }
        assert_eq!(typed(&mut rig.stream), [pressed, up]);
    }

    for (at, says) in [(e, Some(KeyMsg::Type('e'))), (ctrl, None)] {
        down(&mut rig, at, true);
        stays(&mut rig);
        assert!(typed(&mut rig.stream).is_empty(), "not yet");
        lift(&mut rig, at);
        assert_eq!(typed(&mut rig.stream), Vec::from_iter(says));
    }
    assert!(rig.stream.typing());
}

/// A button puts the keyboard away under a finger. The next time it comes up that finger is not on it:
/// it holds no key down, and the next finger is its own.
#[test]
fn a_finger_goes_with_the_keyboard() {
    use pf_client_core::console::PointerButton::Primary;
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    rig.stream.keyboard(true);
    while rig.step(&quiet).is_some() {}
    let [enter, e] = [(4, 8), (1, 2)].map(|(r, c)| key(&rig.stream, r, c).center());
    let down = |rig: &mut Rig, at: skia_safe::Point| {
        rig.stream.pointer(PointerInput::Down {
            x: at.x,
            y: at.y,
            button: Primary,
            touch: true,
        })
    };
    down(&mut rig, enter);
    rig.stream.menu(MenuEvent::Back);
    rig.step(&quiet);
    rig.stream.keyboard(true);
    (0..60).for_each(|_| _ = rig.step(&quiet));
    assert!(typed(&mut rig.stream).is_empty());
    down(&mut rig, e);
    rig.stream.pointer(PointerInput::Up {
        x: e.x,
        y: e.y,
        button: Primary,
    });
    assert_eq!(typed(&mut rig.stream), [KeyMsg::Type('e')]);
}

/// The keyboard asks for frames while it moves and for none at rest, names what it draws on, and its
/// last frame clears it.
#[test]
fn the_keyboard_asks_for_frames_only_while_it_moves() {
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    rig.step(&quiet);
    assert!(rig.step(&quiet).is_none() && !rig.stream.shows());
    rig.stream.keyboard(true);
    let rising = (0..600).take_while(|_| rig.step(&quiet).is_some()).count();
    assert!((20..200).contains(&rising), "{rising} frames");
    assert!(rig.stream.shows() && rig.strength() > 0);
    rig.stream.menu(MenuEvent::Move(MenuDir::Right));
    let on = rig.step(&quiet).expect("another key has the plate");
    let tray = IRect::new(360, 454, 920, 720);
    assert!(on.iter().any(|r| r.contains(tray)), "{on:?}");
    rig.stream.keyboard(false);
    let mut last = None;
    while let Some(on) = rig.step(&quiet) {
        last = Some(on);
    }
    assert_eq!(last, Some(Vec::new()), "the last frame clears it");
    assert!(!rig.stream.shows() && rig.strength() == 0);
}

/// The key for it has the keyboard stand at the head of the picture, clear of what a game has at the
/// foot, and back. It types nothing, and keeps focus. The keyboard stays there until the stream ends.
#[test]
fn the_keyboard_moves_to_the_other_edge() {
    let mut rig = Rig::new();
    let quiet = StreamFacts::new(SIZE, 1.0, rig.now);
    // Where it drew, from the top.
    let stands = |rig: &mut Rig| {
        rig.stream.keyboard(true);
        let on = std::iter::from_fn(|| rig.step(&quiet)).last();
        let on = on
            .into_iter()
            .flatten()
            .reduce(|all, r| IRect::join(&all, &r));
        let on = on.expect("the tray");
        (on.top.max(0), on.bottom.min(SIZE.1 as i32))
    };
    let press = |rig: &mut Rig| _ = rig.stream.menu(MenuEvent::Confirm);
    let (top, bottom) = stands(&mut rig);
    assert!(top > 360 && bottom == 720, "{top} {bottom}");
    go(&mut rig.stream, (1, 0), (4, 0));
    (0..2).for_each(|_| press(&mut rig));
    go(&mut rig.stream, (4, 0), (2, 8));
    press(&mut rig);
    let (top, bottom) = stands(&mut rig);
    assert!(top == 0 && bottom < 360, "{top} {bottom}");
    let focused = rig.stream.keys.tree().focused().expect("on a key").0;
    assert_eq!(focused, "key 2 8");
    assert!(typed(&mut rig.stream).is_empty());
    go(&mut rig.stream, (2, 8), (2, 0));
    press(&mut rig);
    assert_eq!(typed(&mut rig.stream), tap(named("escape")));

    rig.stream.keyboard(false);
    while rig.step(&quiet).is_some() {}
    assert_eq!(rig.strength(), 0);
    assert_eq!(stands(&mut rig).0, 0, "it comes back where it stood");
    go(&mut rig.stream, (2, 0), (2, 8));
    press(&mut rig);
    assert_eq!(stands(&mut rig).1, 720);
    press(&mut rig);
    rig.stream.end();
    assert_eq!(
        stands(&mut rig).1,
        720,
        "the next stream has it at the foot"
    );
}

/// The next frame of the keyboard by the rules of motion, for a stream whose quick actions go by `ring`.
/// `false`: nothing asks for one.
fn by_the_rules(rig: &mut Rig, rules: &mut Rules, k: f32, ring: Option<&RingFacts>) -> bool {
    crate::render::frame_begins();
    rig.now += Duration::from_secs_f64(DT);
    let facts = StreamFacts {
        ring,
        ..StreamFacts::new(SIZE, k, rig.now)
    };
    if !rig.stream.set(&facts, None, &rig.ui, &rig.fonts) {
        return false;
    }
    let mut off = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
    rig.stream.frame(off.canvas(), None, &rig.ui, &rig.fonts);
    let tree = rig.stream.keys.tree();
    let stands = tree.stand().into_iter();
    let mut broken = rules.frame(stands.map(|(n, id, rect, o)| (format!("{id} {n}"), rect, o)));
    let on = tree.focused().filter(|_| tree.has_plate());
    broken.extend(rules.plate(on, tree.plate_busy()));
    assert!(broken.is_empty(), "{broken:?}");
    true
}

/// The keyboard row comes and goes with the tray, and scrolls to the button that has focus, by the same
/// rules. Under Reduce Motion it is there at once, as every scroll but a carousel is.
#[test]
fn the_keyboard_row_moves_by_the_rules() {
    use MenuDir::{Down, Left, Right, Up};
    const K: f32 = 1.35;
    crate::textprobe::set_bare(true);
    let row = with_row(&["shortcut:tasks"; 9]);
    let mut rig = Rig::new();
    let mut rules = Rules::new(f64::from(K), false, 0.5);
    let mut act = |ev: Option<MenuEvent>, ms: usize| {
        rules.acted();
        match ev {
            Some(ev) => _ = rig.stream.menu(ev),
            None => rig.stream.keyboard(!rig.stream.typing()),
        }
        (0..ms).for_each(|_| _ = by_the_rules(&mut rig, &mut rules, K, Some(&row)));
    };
    // Each act comes before the last one is at rest: the first frame after a rest is a longer one.
    act(None, 300);
    for dir in [Up, Up, Right, Right, Right, Right, Right, Left, Down, Up] {
        act(Some(MenuEvent::Move(dir)), 150);
    }
    for ms in [100, 300, 800] {
        act(None, ms);
    }
    crate::textprobe::set_bare(false);
}

/// The tray comes from under the picture and goes back there, the plate goes from key to key, and each
/// turns round on its way, by the rules of motion and under Reduce Motion too. So it does as the tray
/// goes to the other edge.
#[test]
fn the_keyboard_moves_by_the_rules() {
    use MenuDir::{Down, Left, Right, Up};
    crate::textprobe::set_bare(true);
    let step = |rig: &mut Rig, rules: &mut Rules, k: f32| by_the_rules(rig, rules, k, None);
    for (k, reduced) in [(1.35, false), (0.9, false), (1.0, true)] {
        for ms in [50, 100, 200, 300] {
            let mut rig = Rig::new();
            rig.ui.reduce_motion = reduced;
            let mut rules = Rules::new(f64::from(k), reduced, 0.5);
            let act = |rig: &mut Rig, rules: &mut Rules, up: bool, ev: Option<MenuEvent>| {
                rules.acted();
                match ev {
                    Some(ev) => _ = rig.stream.menu(ev),
                    None => rig.stream.keyboard(up),
                }
                (0..ms).for_each(|_| _ = step(rig, rules, k));
            };
            act(&mut rig, &mut rules, true, None);
            for dir in [Right, Down, Down, Left, Down, Right, Up] {
                act(&mut rig, &mut rules, true, Some(MenuEvent::Move(dir)));
            }
            for up in [false, true, false, true, false] {
                act(&mut rig, &mut rules, up, None);
            }
            while step(&mut rig, &mut rules, k) {}
            // It comes up again on the key for the other edge, and goes there and back and there.
            rig.stream.keyboard(true);
            go(&mut rig.stream, (3, 1), (4, 0));
            (0..2).for_each(|_| _ = rig.stream.menu(MenuEvent::Confirm));
            go(&mut rig.stream, (4, 0), (2, 8));
            act(&mut rig, &mut rules, true, None);
            // As it sets out it can go by one pixel more: a side is rounded anew at each edge.
            rules.jolt = 1.0;
            for _ in 0..3 {
                act(&mut rig, &mut rules, true, Some(MenuEvent::Confirm));
            }
            for up in [false, true] {
                act(&mut rig, &mut rules, up, None);
                while step(&mut rig, &mut rules, k) {}
            }
            let broken = rules.rest(|n| !n.starts_with("plate"));
            assert!(broken.is_empty(), "{broken:?}");
        }
    }
    crate::textprobe::set_bare(false);
}

/// The pill at the foot of the picture has the air under it that the host asks for, on whole pixels.
/// The rectangle it names reaches 2 px further.
#[test]
fn the_host_says_how_much_air_is_under_a_notice() {
    let under = |air: Option<f32>, scale: f32| {
        let mut rig = Rig::new();
        let facts = StreamFacts::new(SIZE, scale, rig.now);
        let facts = StreamFacts {
            notice: Some("This device can only watch."),
            pill_air: air.unwrap_or(facts.pill_air),
            ..facts
        };
        let on = rig.step(&facts).expect("a notice");
        SIZE.1 as i32 - (on[0].bottom - 2)
    };
    assert_eq!(under(None, 1.0), 24);
    assert_eq!(under(Some(48.0), 1.0), 48);
    assert_eq!(under(Some(48.0), 1.35), 65);
}

/// What is said while the keyboard stands at the foot stands clear of it. It goes up and down with the
/// keyboard, and not in one frame.
#[test]
fn a_notice_stands_clear_of_the_keyboard() {
    let mut rig = Rig::new();
    let facts = StreamFacts {
        notice: Some("This host can't type that character"),
        ..StreamFacts::new(SIZE, 1.0, rig.now)
    };
    let foot = |rig: &Rig| rig.stream.chrome.painted()[0].bottom - 2;
    let settle = |rig: &mut Rig| {
        let (mut was, mut most) = (foot(rig), 0);
        while rig.step(&facts).is_some() {
            most = most.max(foot(rig).abs_diff(was));
            was = foot(rig);
        }
        most
    };
    rig.step(&facts);
    settle(&mut rig);
    assert_eq!(foot(&rig), 696);
    for (up, at) in [(true, 438), (false, 696)] {
        rig.stream.keyboard(up);
        let most = settle(&mut rig);
        assert_eq!(foot(&rig), at);
        assert!(most < 60, "{most} px in one frame");
    }
}

/// Writes the keyboard over a stream as PNGs, on a stand-in for the stream's picture: each of its
/// pages, keys that are on, and the keyboard at the head of the screen. `PF_CONSOLE_DUMP=<dir>`.
#[test]
#[ignore]
fn dump_stream_keyboard() {
    use skia_safe::{Color, Color4f, SamplingOptions};
    use MenuEvent::Confirm;
    let d = crate::dump::Dump::from_env((SIZE.0 as i32, SIZE.1 as i32));
    let (size, scale) = ((d.w as u32, d.h as u32), d.k() as f32);
    let (ui, fonts) = (Frame::default(), crate::theme::build_fonts().unwrap());
    let mut stream = StreamUi::default();
    let mut now = Instant::now();
    stream.keyboard(true);
    let mut shot = |stream: &mut StreamUi, name: &str| {
        let mut over = d.surface();
        over.canvas().clear(Color::TRANSPARENT);
        let facts = StreamFacts::new(size, scale, now);
        play(stream, &facts, 1.0, over.canvas(), &ui, &fonts);
        now += Duration::from_secs(1);
        let mut sheet = d.surface();
        let canvas = sheet.canvas();
        canvas.clear(Color4f::new(0.10, 0.13, 0.18, 1.0));
        for (i, tone) in [0.22, 0.30, 0.16].into_iter().enumerate() {
            let top = d.h as f32 * (0.15 + 0.28 * i as f32);
            let band = Rect::from_xywh(0.0, top, d.w as f32, d.h as f32 * 0.12);
            let ink = Color4f::new(tone, tone + 0.1, tone + 0.2, 1.0);
            canvas.draw_rect(band, &crate::theme::fill(ink));
        }
        over.draw(canvas, (0, 0), SamplingOptions::default(), None);
        d.save(&mut sheet, name);
    };
    shot(&mut stream, "stream-keyboard-1-letters");
    go(&mut stream, (1, 0), (4, 0));
    stream.menu(Confirm);
    shot(&mut stream, "stream-keyboard-2-symbols");
    stream.menu(Confirm);
    shot(&mut stream, "stream-keyboard-3-keys");
    stream.menu(Confirm);
    go(&mut stream, (4, 0), (4, 1));
    stream.menu(Confirm);
    shot(&mut stream, "stream-keyboard-4-accents");
    // Back to the letters, then caps lock, Ctrl and Alt.
    stream.menu(Confirm);
    go(&mut stream, (4, 1), (4, 2));
    stream.menu(Confirm);
    stream.menu(Confirm);
    for key in [3, 4] {
        go(&mut stream, (4, key - 1), (4, key));
        stream.menu(Confirm);
    }
    shot(&mut stream, "stream-keyboard-5-caps-lock-ctrl-alt");
    go(&mut stream, (4, 4), (4, 0));
    stream.menu(Confirm);
    stream.menu(Confirm);
    go(&mut stream, (4, 0), (2, 8));
    stream.menu(Confirm);
    shot(&mut stream, "stream-keyboard-6-keys-at-the-head");

    let mut stream = StreamUi::default();
    stream.keyboard(true);
    let row = [
        "shortcut:tasks",
        "shortcut:close",
        "stats",
        "stream_mute",
        "host:power.sleep",
        "key:f5",
        "key:escape",
    ];
    stream.ring.set_facts(&with_row(&row));
    shot(&mut stream, "stream-keyboard-7-row");
}
