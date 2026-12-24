//! The stream's UI, driven frame by frame on the CPU.

use super::*;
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

    fn strength(&mut self) -> u8 {
        let pixels = self.surface.peek_pixels().expect("a raster");
        let bytes = pixels.bytes().expect("its bytes");
        bytes.chunks_exact(4).map(|p| p[3]).max().unwrap_or(0)
    }
}

fn line(text: &str) -> HudLine {
    HudLine::new(punktfunk_core::hud::Role::Primary, text.into())
}

/// The same facts again ask for no frame: nothing is edited, laid out, painted or named. A frame
/// that is drawn all the same edits and lays out nothing, and names what the last one did.
#[test]
fn an_unchanged_stream_asks_for_nothing() {
    let mut rig = Rig::new();
    let lines = [line("120 fps")];
    let facts = StreamFacts {
        stats: Some(&lines),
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

    // A notice that finds it fading stands whole at once, and goes at once. The line is over then.
    let since = rig.now;
    rig.stream.begin(since);
    rig.follow(&quiet, (since, 5.7), full, share);
    rig.step(&notice);
    assert!(rig.strength() >= full, "{} of {full}", rig.strength());
    assert_eq!(rig.step(&quiet), Some(Vec::new()));
    assert!(rig.step(&quiet).is_none() && !rig.stream.says_exit());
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
