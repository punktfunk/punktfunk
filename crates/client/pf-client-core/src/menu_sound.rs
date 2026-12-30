//! The console's menu sounds: the sound fonts a player picks from, and which of a font's clips a
//! cue plays.
//!
//! A sound font is one voice for every cue. Two fonts are the ticks that
//! [`crate::haptics::speaker`] makes: [`Font::Original`] on a DualSense's own speaker,
//! [`Font::Click`] on the device's main output. Every other font is 43 clips on the main
//! output. The console hands each [`Sound`] to its host's [`Sink`], and a host without one
//! offers no fonts. The `menu-sounds` feature adds [`player`], which mixes the sounds for a host.

use crate::menu_nav::MenuPulse;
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
        match (self as usize).checked_sub(2) {
            Some(made) => &clips::SHAPES[made],
            None => &TICK_SHAPE,
        }
    }
}

/// The launch cue as a controller's speaker ticks it: the picture of the two fonts of ticks.
const TICK_SHAPE: [u8; 24] = [
    90, 91, 91, 91, 91, 91, 91, 91, 81, 0, 34, 100, 100, 100, 100, 100, 100, 96, 89, 79, 66, 51,
    35, 19,
];

/// The takes of one step. A font's first clips are the steps: one note a chord, each in this
/// many takes.
const TAKES: u8 = 4;
const CONFIRM: u8 = 12;
const BACK: u8 = 15;
const TAB: u8 = 18;
const OPEN: u8 = 20;
const BOUNDARY: u8 = 21;
const TOGGLE_ON: u8 = 22;
const TOGGLE_OFF: u8 = 23;
/// Eleven clips, one per ten percent.
const ADJUST: u8 = 24;
/// Four clips, played in turn.
const KEY: u8 = 35;
const HOLD: u8 = 39;
const LAUNCH: u8 = 40;
const SUCCESS: u8 = 41;
const FAIL: u8 = 42;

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

/// Picks each cue's clip. A screen's step is one note of its chord in four takes that differ a
/// little in pitch and brightness. They play in turn, so a run of steps never repeats one
/// sound.
#[derive(Default)]
pub struct Takes {
    stepped: u8,
    typed: u8,
}

impl Takes {
    /// The clip for `cue` on the console's screen number `screen`, which picks the chord.
    pub fn clip(&mut self, cue: MenuPulse, screen: usize) -> Clip {
        let chord = (screen % 3) as u8;
        Clip(match cue {
            MenuPulse::Move => {
                self.stepped = (self.stepped + 1) % TAKES;
                chord * TAKES + self.stepped
            }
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

    /// A screen's steps play its four takes in turn, and each chord has its own.
    #[test]
    fn steps_take_turns() {
        for screen in 0..4 {
            let mut takes = Takes::default();
            let run: Vec<Clip> = (0..8)
                .map(|_| takes.clip(MenuPulse::Move, screen))
                .collect();
            assert!(run.windows(2).all(|w| w[0] != w[1]), "{run:?}");
            assert_eq!(run[..4], run[4..]);
            let mut four: Vec<u8> = run[..4].iter().map(|c| c.0).collect();
            four.sort();
            let first = (screen % 3) as u8 * TAKES;
            assert_eq!(four, (first..first + TAKES).collect::<Vec<u8>>());
        }
    }

    /// The font's file has each clip where its cue looks for it.
    #[test]
    fn the_clips_stand_where_the_cues_look() {
        let named = |at: u8| clips::NAMES[usize::from(at)];
        for step in 0..CONFIRM {
            let (chord, take) = (step / TAKES, step % TAKES);
            let name = named(step);
            assert!(name.starts_with(&format!("move_{chord}")), "{name}");
            assert!(name.ends_with(&format!("take{take}")), "{name}");
        }
        let firsts = [
            (CONFIRM, "confirm_0"),
            (BACK, "back_0"),
            (TAB, "tab_0"),
            (OPEN, "open"),
            (BOUNDARY, "boundary"),
            (TOGGLE_ON, "toggle_on"),
            (TOGGLE_OFF, "toggle_off"),
            (ADJUST, "adjust_0"),
            (KEY, "key_0"),
            (HOLD, "hold"),
            (LAUNCH, "launch"),
            (SUCCESS, "success"),
            (FAIL, "fail"),
        ];
        for (at, name) in firsts {
            assert_eq!(named(at), name);
        }
        assert_eq!(clips::NAMES.len(), usize::from(FAIL) + 1);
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
            let mut takes = Takes::default();
            let clips = MenuPulse::ALL.map(|cue| takes.clip(cue, screen));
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
