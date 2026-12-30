//! The console's menu sounds: the sound fonts a player picks from, and which of a font's clips a
//! cue plays.
//!
//! A sound font is one voice for every cue. Two fonts are the ticks that
//! [`crate::haptics::speaker`] makes: [`Font::Original`] on a DualSense's own speaker,
//! [`Font::Click`] on the device's main output. Every other font is 44 clips on the main
//! output. The console hands each [`Sound`] to its host's [`Sink`], and a host without one
//! offers no fonts. The `menu-sounds` feature adds [`player`], which mixes the sounds for a host.

use crate::menu_nav::{MenuDir, MenuPulse};
use std::sync::Arc;

mod clips;
#[cfg(feature = "menu-sounds")]
pub mod player;

/// The samples per second of every clip, in stereo.
pub const RATE: u32 = 48_000;

/// A sound font, named by the stored value of the `menu_sounds` setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Font {
    #[default]
    Original,
    Click,
    Tape,
    Chimes,
    Bells,
    Bowls,
    Nebula,
    Eternal,
    Signal,
}

impl Font {
    /// Every font, in the order a picker lists them.
    pub const ALL: [Font; 9] = [
        Font::Original,
        Font::Click,
        Font::Tape,
        Font::Chimes,
        Font::Bells,
        Font::Bowls,
        Font::Nebula,
        Font::Eternal,
        Font::Signal,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Font::Original => "original",
            Font::Click => "click",
            Font::Tape => "tape",
            Font::Chimes => "chimes",
            Font::Bells => "bells",
            Font::Bowls => "bowls",
            Font::Nebula => "nebula",
            Font::Eternal => "eternal",
            Font::Signal => "signal",
        }
    }

    /// The font stored as `id`. A newer client may have stored one this build lacks: Original.
    pub fn of(id: &str) -> Font {
        let named = Font::ALL.into_iter().find(|f| f.id() == id);
        named.unwrap_or_default()
    }

    /// How loud the font's launch cue is over its length, in percent: the font's picture.
    /// Click plays what Original plays.
    pub fn shape(self) -> &'static [u8] {
        &clips::SHAPES[(self as usize).saturating_sub(1)]
    }
}

/// The steps' clips, low to high, for each of the three chords.
const STEPS: [&[u8]; 3] = [&[0, 1, 2, 3, 4, 5], &[6, 7, 8, 9], &[10, 11, 12]];
const CONFIRM: u8 = 13;
const BACK: u8 = 16;
const TAB: u8 = 19;
const OPEN: u8 = 21;
const BOUNDARY: u8 = 22;
const TOGGLE_ON: u8 = 23;
const TOGGLE_OFF: u8 = 24;
/// Eleven clips, one per ten percent.
const ADJUST: u8 = 25;
/// Four clips, played in turn.
const KEY: u8 = 36;
const HOLD: u8 = 40;
const LAUNCH: u8 = 41;
const SUCCESS: u8 = 42;
const FAIL: u8 = 43;

/// One recording of a font, by its place in the font's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip(u8);

impl Clip {
    /// How much of its level a sound still playing keeps once this clip starts. A step leaves
    /// the last one ringing, and a launch clears the stage.
    pub fn leaves(self) -> f32 {
        match self.0 {
            LAUNCH => 0.12,
            n if n < CONFIRM || (ADJUST..HOLD).contains(&n) => 0.72,
            _ => 0.4,
        }
    }

    /// Where the clip starts in `font`'s file, in 20 ms packets, and its length in frames.
    /// `None` for a font of ticks.
    pub fn span(self, font: Font) -> Option<(u32, u32)> {
        let fonts = (font as usize).checked_sub(2)?;
        Some(clips::SPANS[fonts][usize::from(self.0)])
    }
}

/// Picks each cue's clip. A screen's steps walk up and down one of three chords, so a run of
/// steps is a melody, and the way back plays it backwards.
#[derive(Default)]
pub struct Walk {
    screen: usize,
    /// The place in the walk, up the chord and down again. `None` before a screen's first step.
    at: Option<i32>,
    typed: u8,
}

impl Walk {
    /// The clip for `cue` on the console's screen number `screen`, which picks the chord.
    /// `dir` is the direction of a step.
    pub fn clip(&mut self, cue: MenuPulse, dir: Option<MenuDir>, screen: usize) -> Clip {
        if self.screen != screen {
            (self.screen, self.at) = (screen, None);
        }
        let chord = (screen % STEPS.len()) as u8;
        Clip(match cue {
            MenuPulse::Move => self.step(STEPS[usize::from(chord)], dir),
            MenuPulse::Confirm => CONFIRM + chord,
            MenuPulse::Back => BACK + chord,
            MenuPulse::Tab => TAB + (screen % 2) as u8,
            MenuPulse::Open => OPEN,
            MenuPulse::Boundary => BOUNDARY,
            MenuPulse::Toggle(true) => TOGGLE_ON,
            MenuPulse::Toggle(false) => TOGGLE_OFF,
            MenuPulse::Adjust(percent) => ADJUST + (percent.min(100) + 5) / 10,
            MenuPulse::Key => {
                self.typed = (self.typed + 1) % 4;
                KEY + self.typed
            }
            MenuPulse::Hold => HOLD,
            MenuPulse::Launch => LAUNCH,
            MenuPulse::Success => SUCCESS,
            MenuPulse::Fail => FAIL,
        })
    }

    /// Down and left go down the chord, from its top on a new screen; up and right go up it.
    fn step(&mut self, notes: &[u8], dir: Option<MenuDir>) -> u8 {
        let top = notes.len() as i32 - 1;
        let (from, by) = match dir {
            Some(MenuDir::Down | MenuDir::Left) => (top, -1),
            _ => (0, 1),
        };
        let at = (self.at.unwrap_or(from) + by).rem_euclid(2 * top);
        self.at = Some(at);
        notes[at.min(2 * top - at) as usize]
    }
}

/// What the console asks of its host's player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    /// Plays `clip` over what still rings. `gain` is 0..=1.
    Play { font: Font, clip: Clip, gain: f32 },
    /// Plays `cue` as a controller's speaker ticks it. `gain` is 0..=1.
    Tick { cue: MenuPulse, gain: f32 },
    /// Fades everything out: a stream owns the output from here.
    Hush,
}

/// Takes the console's sounds on the console's thread, so it must not block.
pub type Sink = Arc<dyn Fn(Sound) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_is_known_by_its_stored_name() {
        for font in Font::ALL {
            assert_eq!(Font::of(font.id()), font);
        }
        assert_eq!(Font::of("a font from next year"), Font::Original);
    }

    /// A step takes the next note, the way back repeats them, and a long list never sticks on one.
    #[test]
    fn steps_walk_the_chord() {
        for screen in 0..3 {
            let mut walk = Walk::default();
            let mut go = |dir, n| -> Vec<Clip> {
                (0..n)
                    .map(|_| walk.clip(MenuPulse::Move, Some(dir), screen))
                    .collect()
            };
            let mut there = go(MenuDir::Right, 20);
            assert!(there.windows(2).all(|w| w[0] != w[1]), "{there:?}");
            let back = go(MenuDir::Left, 19);
            there.pop();
            there.reverse();
            assert_eq!(back, there);
        }
        let first = |dir| Walk::default().clip(MenuPulse::Move, Some(dir), 0);
        assert_eq!(first(MenuDir::Down), Clip(4), "down starts at the top");
        assert_eq!(first(MenuDir::Up), Clip(1));
    }

    /// The fonts with clips stand behind the two of ticks, and a font's picture is its own.
    #[test]
    fn a_font_of_ticks_has_no_clips() {
        assert_eq!(Font::Click.shape(), Font::Original.shape());
        assert_ne!(Font::Tape.shape(), Font::Original.shape());
        assert_ne!(Font::Signal.shape(), Font::Eternal.shape());
    }

    /// Every cue on every screen names a clip of its own kind, inside the font's file.
    #[test]
    fn every_cue_has_a_clip() {
        for screen in 0..5 {
            let mut walk = Walk::default();
            let clips = MenuPulse::ALL.map(|cue| walk.clip(cue, None, screen));
            for (i, clip) in clips.iter().enumerate() {
                assert!(!clips[..i].contains(clip), "{clip:?} twice on {screen}");
                assert_eq!(clip.span(Font::Original), None);
                assert_eq!(clip.span(Font::Click), None);
                for font in &Font::ALL[2..] {
                    let (_, frames) = clip.span(*font).expect("a clip");
                    assert!((480..RATE * 8).contains(&frames), "{font:?} {clip:?}");
                }
            }
        }
    }
}
