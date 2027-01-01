//! What a person types over a stream: which keyboard the stream gets, and what the console's own one
//! sends the stream's host.
//!
//! A character goes as text where the host takes text, and as the key that types it otherwise. All
//! else goes as keys: down in the order of `CHORD_MODIFIERS`, then up the other way round.

use pf_console_ui::widgets::{capital, Chord, ChordKey, KeyMsg};
use pf_console_ui::StreamUi;
use punktfunk_core::input::{key_vk, InputEvent, InputKind, KEY_BY_CHARACTER};

use super::keys::us_key;
use crate::core::input::event;

/// Languages in a script that the console's own keys do not write, by primary subtag.
const OTHER_SCRIPTS: [&str; 11] = [
    "ja", "ko", "zh", "ru", "uk", "bg", "el", "ar", "he", "th", "hi",
];

/// Whether a stream gets the system's keyboard, if the platform `has` one: where the console's own
/// does not write the person's first language. `languages` are the system's, the first one first.
pub(super) fn system_types(has: bool, languages: &[String]) -> bool {
    let first = languages
        .first()
        .and_then(|tag| tag.split(['-', '_']).next());
    has && first.is_some_and(|first| OTHER_SCRIPTS.iter().any(|l| l.eq_ignore_ascii_case(first)))
}

/// Sends the host what was typed on the console's keyboard, and keeps what is down there.
#[derive(Default)]
pub(super) struct Typist {
    down: Vec<InputEvent>,
}

impl Typist {
    /// Sends all that was typed since the last call. `takes_text`: the host takes characters as text.
    /// Answers `false` when it can't type one of them.
    pub(super) fn type_keys(
        &mut self,
        ui: &mut StreamUi,
        takes_text: bool,
        mut send: impl FnMut(&InputEvent),
    ) -> bool {
        let mut all = true;
        while let Some(key) = ui.take_key() {
            all &= self.take(key, takes_text, &mut send);
        }
        all
    }

    fn take(&mut self, key: KeyMsg, takes_text: bool, send: &mut impl FnMut(&InputEvent)) -> bool {
        match key {
            KeyMsg::Type(c) if takes_text => {
                send(&event(InputKind::TextInput, u32::from(c), (0, 0), 0));
            }
            KeyMsg::Type(c) => {
                let key = Some(ChordKey::Char(c));
                let typed = self.press(
                    Chord {
                        key,
                        ..Chord::default()
                    },
                    send,
                );
                self.lift(send);
                return typed;
            }
            KeyMsg::Down(chord) if self.press(chord, send) => {}
            // No key types it, so no modifier is held over one.
            KeyMsg::Down(Chord {
                key: Some(ChordKey::Char(c)),
                shift,
                ..
            }) => {
                let c = if shift { capital(c) } else { c };
                return self.take(KeyMsg::Type(c), takes_text, send);
            }
            KeyMsg::Down(_) => {}
            KeyMsg::Up => self.lift(send),
        }
        true
    }

    /// Has the keys of `chord` go down. `false`, and none does, for a character that no key types.
    fn press(&mut self, mut chord: Chord, send: &mut impl FnMut(&InputEvent)) -> bool {
        let key = match chord.key {
            None => None,
            Some(ChordKey::Named(name)) => key_vk(name).map(|vk| (vk, 0)),
            Some(ChordKey::Char(c)) => {
                let Some((vk, shift)) = us_key(c) else {
                    return false;
                };
                chord.shift |= shift;
                Some((vk, KEY_BY_CHARACTER))
            }
        };
        let modifiers = chord.modifiers().filter_map(key_vk).map(|vk| (vk, 0));
        let down = |(vk, flags)| event(InputKind::KeyDown, u32::from(vk), (0, 0), flags);
        self.down = modifiers.chain(key).map(down).collect();
        self.down.iter().for_each(send);
        true
    }

    /// What is down comes up, each as the release of a tap: a game that reads the keys once a frame
    /// sees them.
    fn lift(&mut self, send: &mut impl FnMut(&InputEvent)) {
        for mut key in self.down.drain(..).rev() {
            key.kind = InputKind::KeyUp;
            send(&key.tap_release());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `keys` send a host, each as its kind, code and flags, and whether it typed them all.
    fn sent(keys: &[KeyMsg], takes_text: bool) -> (Vec<(InputKind, u32, u32)>, bool) {
        let (mut typist, mut sent, mut all) = (Typist::default(), Vec::new(), true);
        for key in keys {
            let mut send = |ev: &InputEvent| sent.push((ev.kind, ev.code, ev.flags));
            all &= typist.take(*key, takes_text, &mut send);
        }
        (sent, all)
    }

    fn down(name: &str) -> (InputKind, u32, u32) {
        let vk = key_vk(name).expect("a known key");
        (InputKind::KeyDown, u32::from(vk), 0)
    }

    fn up(name: &str) -> (InputKind, u32, u32) {
        let tap = event(InputKind::KeyUp, 0, (0, 0), 0).tap_release().flags;
        (InputKind::KeyUp, down(name).1, tap)
    }

    /// The same for the key that types what is on it.
    fn typed((kind, code, flags): (InputKind, u32, u32)) -> (InputKind, u32, u32) {
        (kind, code, flags | KEY_BY_CHARACTER)
    }

    const fn char(c: char) -> Option<ChordKey> {
        Some(ChordKey::Char(c))
    }

    #[test]
    fn a_host_that_takes_text_gets_every_character_as_text() {
        let keys = ['a', 'Z', '€', ' '].map(KeyMsg::Type);
        let text = ['a', 'Z', '€', ' '].map(|c| (InputKind::TextInput, u32::from(c), 0));
        assert_eq!(sent(&keys, true), (text.to_vec(), true));
    }

    /// Each printable ASCII character has a key there, in Shift where a US board needs it. An accent
    /// has none, and is not lost in silence.
    #[test]
    fn a_host_without_text_gets_the_keys_of_a_us_board() {
        let plain = vec![typed(down("z")), typed(up("z"))];
        assert_eq!(sent(&[KeyMsg::Type('z')], false), (plain, true));
        let shifted = vec![down("shift"), typed(down("1")), typed(up("1")), up("shift")];
        assert_eq!(sent(&[KeyMsg::Type('!')], false), (shifted, true));
        for c in ' '..='~' {
            assert!(sent(&[KeyMsg::Type(c)], false).1, "{c:?} has a key");
        }
        assert_eq!(sent(&[KeyMsg::Type('é')], false), (vec![], false));
    }

    #[test]
    fn a_chord_goes_down_modifiers_first_and_comes_up_the_other_way() {
        let all = Chord {
            ctrl: true,
            alt: true,
            shift: true,
            win: true,
            key: Some(ChordKey::Named("delete")),
        };
        let keys = ["ctrl", "alt", "shift", "win", "delete"];
        let want: Vec<_> = (keys.iter().map(|k| down(k)))
            .chain(keys.iter().rev().map(|k| up(k)))
            .collect();
        let both = [KeyMsg::Down(all), KeyMsg::Up];
        assert_eq!(sent(&both, true), (want, true));
        let win = Chord {
            win: true,
            ..Chord::default()
        };
        let alone = vec![down("win"), up("win")];
        assert_eq!(
            sent(&[KeyMsg::Down(win), KeyMsg::Up], true),
            (alone, true),
            "a modifier alone"
        );
    }

    #[test]
    fn a_character_under_a_modifier_is_the_key_that_types_it() {
        let ctrl = |key| {
            let chord = Chord {
                ctrl: true,
                key,
                ..Chord::default()
            };
            [KeyMsg::Down(chord), KeyMsg::Up]
        };
        let plus = vec![
            down("ctrl"),
            down("shift"),
            typed((InputKind::KeyDown, 0xBB, 0)),
            typed((InputKind::KeyUp, 0xBB, up("ctrl").2)),
            up("shift"),
            up("ctrl"),
        ];
        assert_eq!(sent(&ctrl(char('+')), true), (plus, true));
        // No key types an accent: it goes as text, and no modifier goes down.
        let text = vec![(InputKind::TextInput, u32::from('é'), 0)];
        assert_eq!(sent(&ctrl(char('é')), true), (text, true));
        assert_eq!(sent(&ctrl(char('é')), false), (vec![], false));
    }

    #[test]
    fn the_system_keyboard_types_what_the_consoles_keys_cannot() {
        let system = |has, languages: &[&str]| {
            let languages: Vec<String> = languages.iter().map(|l| (*l).to_owned()).collect();
            system_types(has, &languages)
        };
        for other in ["ja", "ko-KR", "zh-Hans-CN", "ru_RU", "HE", "el"] {
            assert!(system(true, &[other, "en"]), "{other}");
            assert!(!system(false, &[other]), "{other}: there is none");
        }
        for latin in ["de-DE", "en", "pt-BR", "vi"] {
            assert!(!system(true, &[latin, "ja"]), "{latin}");
        }
        assert!(!system(true, &[]), "no language reads as English");
    }
}
