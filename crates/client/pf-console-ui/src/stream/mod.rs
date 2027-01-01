//! What is drawn over a running stream, for every host that shows one.
//!
//! A host has a [`StreamUi`] for each stream on its screen. Each time round its loop it says what
//! that stream is doing ([`StreamFacts`]) and hears whether the picture over it has to be drawn
//! again. A frame answers with where it drew ([`Painted`]). The host keeps nothing of the picture:
//! what comes and goes, for how long, and what moves on the way is here.
//!
//! Four things lie over each other: the chrome ([`chrome::HudView`]), the ring and the console's
//! keyboard ([`keys::Keys`]), each a tree of components, and the console's map. The keyboard row's
//! quick actions are the ring's, and what the ring has to say of them stands in the chrome's pill.

pub(crate) mod chrome;
mod keys;
mod stats;
#[cfg(test)]
pub(crate) mod tests;

use crate::pointer::Touch;
use crate::ring::Ring;
use crate::roster::{Roster, Shows};
use crate::screens::map::Map;
use crate::theme::{fade, Fonts, Frame};
use crate::widgets::KeyMsg;
use chrome::{Hud, HudView};
use keys::{By, Keys};
use pf_client_core::console::PointerInput;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse, PadInfo};
use pf_client_core::ring::{RingFacts, RingInput};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::hud::{self, HudCorner};
use skia_safe::{Canvas, IRect, Rect};
use std::time::{Duration, Instant};

/// How long the line that says how to leave a stream stays once it starts, its fade included.
/// `StreamEffects.kt` of the Android app has the same time and the same fade.
const EXIT_HINT: Duration = Duration::from_secs(6);
/// The exit hint and the players' tags fade out over the last of their time.
const TAIL: Duration = Duration::from_millis((fade::NOTICE_TAIL * 1000.0) as u64);

/// What a stream is doing at one time, as its host knows it.
#[derive(Clone, Copy)]
pub struct StreamFacts<'a> {
    /// The room the stream has, px, and the scale of what is drawn over it: the display's times the
    /// person's interface size.
    pub size: (u32, u32),
    pub scale: f32,
    pub now: Instant,
    /// What the statistics show ([`hud::panel`]), their corner, and their size on top of `scale`.
    /// `None`: they are off, and the panel fades out with the last figures it had.
    pub stats: Option<&'a hud::Panel>,
    pub stats_corner: HudCorner,
    pub stats_scale: f32,
    /// How to leave the stream. It shows for six seconds after [`StreamUi::begin`], where no `hint`
    /// and no `notice` has its place. `None`: the person turned it off.
    pub exit: Option<&'a str>,
    /// What the person can do now, as long as the host says it. Then it fades out as `notice` does.
    pub hint: Option<&'a str>,
    /// What just happened. It takes the place of `hint`. The host ends it, and it fades out where
    /// nothing else has its place then.
    pub notice: Option<&'a str>,
    /// The least air under the pill that has `exit`, `hint` or `notice`, in design units. A television
    /// cuts off some of the picture's foot, so a host for one gives it more.
    pub pill_air: f32,
    /// What this device may do here and for how long. `None` for all of it, for good.
    pub access: Option<&'a str>,
    /// The microphone was just muted, or opened again.
    pub mic: Option<bool>,
    /// Who muted the sound.
    pub mute: Option<&'a str>,
    /// Each player number held for someone who is away, with the seconds it still waits.
    pub held: &'a [(u8, u32)],
    /// The kind of controller, for the players' chip.
    pub pad: GamepadPref,
    /// Other streams or consoles share the screen: a change of the players shows ([`StreamUi::players`]).
    pub split: bool,
    /// The stream takes another size, and the picture is stretched until it has it.
    pub resizing: bool,
    /// What the quick actions go by. Read only while the ring or the console's keyboard is up.
    pub ring: Option<&'a RingFacts>,
}

impl StreamFacts<'_> {
    /// A stream with nothing over it.
    pub fn new(size: (u32, u32), scale: f32, now: Instant) -> StreamFacts<'static> {
        StreamFacts {
            size,
            scale,
            now,
            stats: None,
            stats_corner: HudCorner::TopLeft,
            stats_scale: 1.0,
            exit: None,
            hint: None,
            notice: None,
            pill_air: chrome::base::PILL_BOTTOM,
            access: None,
            mic: None,
            mute: None,
            held: &[],
            pad: GamepadPref::Auto,
            split: false,
            resizing: false,
            ring: None,
        }
    }
}

/// Where a frame of a [`StreamUi`] drew.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Painted<'a> {
    /// Every pixel lies in one of these, in the pixels of the canvas's surface. None of them: it drew
    /// nothing. One may lie over another, as a pill's does over the scrim's.
    Rects(&'a [IRect]),
    /// Anywhere in its room: a map is over it.
    Whole,
}

/// A console's map over a stream, or the compact one over the window: where it lies and in which
/// look. `Shell::over_stream` and `Shell::over_window` make it.
pub struct OpenMap<'a> {
    pub(crate) map: &'a mut Map,
    pub(crate) ui: &'a Frame,
    /// px, and pixels to a design unit.
    pub(crate) area: Rect,
    pub(crate) k: f64,
    pub(crate) pads: &'a [PadInfo],
}

impl OpenMap<'_> {
    pub(crate) fn needs_frame(&mut self, fonts: &Fonts) -> bool {
        let area = self.map.stands(self.area, self.k);
        (self.map).needs_frame(self.ui, fonts, area, 0.0, self.pads, self.k)
    }

    pub(crate) fn draw(self, canvas: &Canvas, fonts: &Fonts, dt: f64) {
        let (ui, area) = (self.ui, self.map.stands(self.area, self.k));
        canvas.save();
        // A map in one side dims that side alone.
        if area != self.area {
            canvas.clip_rect(area, None, false);
        }
        (self.map).draw(canvas, ui, fonts, area, 0.0, self.pads, self.k, dt);
        canvas.restore();
    }
}

/// The time between two frames of something that is drawn only when it has to be.
#[derive(Default)]
pub(crate) struct Pace {
    drew: Option<Instant>,
}

impl Pace {
    /// Seconds from its last frame to `now`, at most 0.1. `draws`: it is drawn now. Where it was not
    /// the last time round, all of it stood still, and what sets out now does so with one frame of
    /// 60 a second and not with the time it stood.
    pub(crate) fn step(&mut self, now: Instant, draws: bool) -> f64 {
        let since = |at: Instant| now.saturating_duration_since(at).as_secs_f64().min(0.1);
        let dt = self.drew.map_or(1.0 / 60.0, since);
        self.drew = draws.then_some(now);
        dt
    }
}

/// What is drawn over one stream. It outlives the stream: the next one on the same side has it too.
pub struct StreamUi {
    /// The host hands the ring its input and takes what it asks for. [`Self::frame`] draws it.
    pub ring: Ring,
    keys: Keys,
    touch: Touch,
    /// The first [`StreamFacts::now`], and the seconds from there to the last one: the finger's clock.
    clock: Option<(Instant, f64)>,
    chrome: HudView,
    players: Roster,
    /// When the line that says how to leave the stream is gone.
    exit_until: Option<Instant>,
    pace: Pace,
    dt: f64,
    size: (u32, u32),
    scale: f32,
    shows: bool,
    /// The last frame drew a map over it.
    had_map: bool,
    /// Where that frame drew.
    painted: Vec<IRect>,
}

impl Default for StreamUi {
    fn default() -> StreamUi {
        StreamUi {
            ring: Ring::new(),
            keys: Keys::new(),
            touch: Touch::default(),
            clock: None,
            chrome: HudView::new(),
            players: Roster::default(),
            exit_until: None,
            pace: Pace::default(),
            dt: 0.0,
            size: (0, 0),
            scale: 1.0,
            shows: false,
            had_map: false,
            painted: Vec::new(),
        }
    }
}

impl StreamUi {
    /// A stream starts, or goes on after its connection was away. Nothing that stood over the last
    /// one fades out over this one.
    pub fn begin(&mut self, now: Instant) {
        self.chrome = HudView::new();
        self.exit_until = Some(now + EXIT_HINT);
    }

    /// The stream's connection is away and may come back.
    pub fn pause(&mut self) {
        self.exit_until = None;
    }

    /// The stream is over, and nothing of it is for the next one: an open ring and the keyboard close,
    /// which would take the next stream's controller, and so do the players' tags.
    pub fn end(&mut self) {
        self.pause();
        self.ring.input(RingInput::Cancel);
        self.keys.end();
        self.players.shows = Shows::Nothing;
    }

    /// The numbers of the players on the stream now. On a split screen a change shows them for a
    /// while, and a change to none says so until someone comes.
    pub fn players(&mut self, numbers: &[u8], now: Instant) {
        self.players.set(numbers, now);
    }

    /// The line that says how to leave can show: only then does [`StreamFacts::exit`] count.
    pub fn says_exit(&self) -> bool {
        self.exit_until.is_some()
    }

    /// Has the console's keyboard come up, for a device with none of its own to show, or go. It has all
    /// input while it is up, also over an open ring. [`Self::take_key`] says what is typed on it.
    pub fn keyboard(&mut self, up: bool) {
        self.keys.show(up);
    }

    /// The console's keyboard is up.
    pub fn typing(&self) -> bool {
        self.keys.up()
    }

    /// What was typed next on the console's keyboard, for the stream's host: a character, or keys that
    /// go down or come up. After each [`KeyMsg::Down`] comes a [`KeyMsg::Up`], also when the keyboard
    /// goes. Only [`Self::end`] drops one.
    pub fn take_key(&mut self) -> Option<KeyMsg> {
        self.keys.take()
    }

    /// A press on a controller, a remote or the arrows of a keyboard: the console's keyboard takes it
    /// while that is up, else the ring while it is open. It is over at once, for a source that does not
    /// say when a button comes up.
    pub fn menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if !self.typing() {
            return self.ring.menu(ev);
        }
        let pulse = self.keys.menu(ev);
        self.run_picked();
        pulse
    }

    /// The same from a source that does say it, with [`Self::release`]. A key of the console's keyboard
    /// stays down on the host until then, and the host repeats it.
    pub fn press(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        if !self.typing() {
            return self.ring.menu(ev);
        }
        let pulse = self.keys.press(ev);
        self.run_picked();
        pulse
    }

    /// Runs the quick actions that were picked on the keyboard row, the way the ring runs its own.
    fn run_picked(&mut self) {
        while let Some((slot, with)) = self.keys.take_action() {
            self.ring.fire(&slot, with.modifiers());
        }
    }

    /// The button of that [`Self::press`] comes up.
    pub fn release(&mut self, ev: MenuEvent) {
        self.keys.release(By::Button(ev));
    }

    /// A mouse or a finger, in the pixels of the stream's room. The console's keyboard or the ring
    /// takes it while one is up, and `false` leaves it to the stream.
    pub fn pointer(&mut self, input: PointerInput) -> bool {
        let typing = self.typing();
        if !typing && !self.ring.open() {
            self.let_go();
            return false;
        }
        let (ring, keys, k) = (&mut self.ring, &mut self.keys, f64::from(self.scale));
        let now = self.clock.map_or(0.0, |clock| clock.1);
        let taken = self.touch.feed(input, k, now, |p| match typing {
            true => keys.pointer(p),
            false => ring.pointer(p),
        });
        self.run_picked();
        taken
    }

    /// Drops the finger on the ring or the keyboard. Something else takes the pointer now, and no
    /// gesture goes on after that.
    pub(crate) fn let_go(&mut self) {
        self.touch.reset();
        self.keys.release(By::Pointer);
    }

    /// Brings the picture to `facts`, with `map` over all of it, in the look `ui`. Answers whether it
    /// has to be drawn again: then a [`Self::frame`] follows with the same `map`, `ui` and `fonts`.
    /// While nothing changed this lays nothing out and draws nothing.
    pub fn set(
        &mut self,
        facts: &StreamFacts,
        map: Option<OpenMap>,
        ui: &Frame,
        fonts: &Fonts,
    ) -> bool {
        let now = facts.now;
        let since = self.clock.map_or(now, |clock| clock.0);
        let secs = now.saturating_duration_since(since).as_secs_f64();
        self.clock = Some((since, secs));
        // The ring takes no long press. Where neither is up, a finger has no gesture left: a button may
        // have put the keyboard away under it.
        if self.typing() {
            let keys = &mut self.keys;
            self.touch.tick(secs, |p| keys.pointer(p));
        } else if !self.ring.open() {
            self.let_go();
        }
        if let Some(facts) = facts.ring {
            self.ring.set_facts(facts);
        }
        self.ring.tick_at(now);
        // The ring has its own place for what it says, and only the keyboard row needs the pill.
        let mut answer = None;
        if self.typing() {
            self.keys.buttons = self.ring.row();
            answer = self.ring.says();
        }
        let stays = |until: Instant| until.saturating_duration_since(now) > TAIL;
        let said = answer.or(facts.notice).or(facts.hint);
        // What has its place while it would fade ends it: it does not come back half faded.
        let ends = |until: &Instant| now < *until && (said.is_none() || stays(*until));
        self.exit_until = self.exit_until.filter(ends);
        let exit = facts.exit.zip(self.exit_until);
        let (pill, pill_stays) = match (said, exit) {
            (None, Some((text, until))) => (Some(text), stays(until)),
            (text, _) => (text, true),
        };
        let tags_stay = !matches!(self.players.shows, Shows::Tags { until, .. } if !stays(until));
        let (tags, _, lost) = match facts.split {
            true => self.players.shown(now),
            false => (&[][..], 0.0, false),
        };
        // What is said at the foot stands clear of the keyboard there.
        let pill_air = match self.keys.over_foot() {
            0.0 => facts.pill_air,
            keys => facts.pill_air.max(keys + chrome::base::OSD_MARGIN),
        };
        let hud = Hud {
            stats: facts.stats,
            stats_corner: facts.stats_corner,
            stats_scale: facts.stats_scale,
            mic_notice: facts.mic,
            audio_mute: facts.mute.unwrap_or_default(),
            access: facts.access,
            pill,
            pill_stays,
            pill_air,
            held: facts.held,
            tags,
            tags_stay,
            pad: facts.pad,
            lost,
            resizing: facts.resizing,
        };
        (self.size, self.scale) = (facts.size, facts.scale);
        // A part that fades out is there as long as the last frame has it.
        let leaves = !self.chrome.painted().is_empty();
        let over = self.ring.visible() || self.keys.visible() || map.is_some();
        self.shows = hud.shows() || leaves || over;
        // A map that went is still in the last frame.
        let moved = map.map_or(self.had_map, |mut map| map.needs_frame(fonts));
        let chrome = self.chrome.show(ui, fonts, &hud, facts.size, facts.scale);
        let ring = (self.ring).needs_frame(ui, fonts, facts.size, facts.scale);
        let keys = (self.keys).needs_frame(ui, fonts, facts.size, f64::from(facts.scale));
        let draws = chrome || moved || ring || keys;
        self.dt = self.pace.step(now, draws);
        draws
    }

    /// Anything is over the stream or on its way out, as of [`Self::set`]. Without it a frame draws
    /// nothing.
    pub fn shows(&self) -> bool {
        self.shows
    }

    /// Draws all that [`Self::set`] was told, from the corner of `canvas`. The host has cleared it, and
    /// moved it to the stream's room.
    pub fn frame(
        &mut self,
        canvas: &Canvas,
        map: Option<OpenMap>,
        ui: &Frame,
        fonts: &Fonts,
    ) -> Painted<'_> {
        self.chrome.draw(canvas, ui, fonts, self.dt);
        let (w, h) = self.size;
        (self.ring).render(canvas, ui, w, h, self.scale, fonts, self.dt);
        let k = f64::from(self.scale);
        (self.keys).draw(canvas, ui, fonts, self.size, k, self.dt);
        self.had_map = map.is_some();
        if let Some(map) = map {
            map.draw(canvas, fonts, self.dt);
            return Painted::Whole;
        }
        self.painted.clear();
        self.painted.extend_from_slice(&self.chrome.painted());
        self.painted.extend_from_slice(&self.ring.painted());
        self.painted.extend_from_slice(&self.keys.painted());
        Painted::Rects(&self.painted)
    }
}
