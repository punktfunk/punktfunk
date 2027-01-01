//! A keyboard, a mouse and a TV remote into what the loops act on: the console's own keys in the
//! menu, and in a stream the host's input, the open dial's presses and the keyboard shortcuts.
//! Pure but for the console it drives: events in, events out.

use std::time::Instant;

use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::overlay_actions::{OverlayConfig, Shortcut};
use pf_client_core::shortcuts::{Device, Engine, Event, Out, Shortcuts};
use pf_console_ui::{Console, InputSource, Key};
use punktfunk_core::input::{key_vk, InputEvent, InputKind};

use super::pads::{bindings_here, fire, Routed};
use crate::core::input::event;
use crate::platform::{KeyMouse, RemoteKey};

const VK_BACK: u8 = 0x08;
const VK_TAB: u8 = 0x09;
const VK_RETURN: u8 = 0x0D;
const VK_ESCAPE: u8 = 0x1B;
const VK_SPACE: u8 = 0x20;
const VK_PRIOR: u8 = 0x21;
const VK_NEXT: u8 = 0x22;
const VK_LEFT: u8 = 0x25;
const VK_UP: u8 = 0x26;
const VK_RIGHT: u8 = 0x27;
const VK_DOWN: u8 = 0x28;
/// The keypad's Enter.
const VK_SEPARATOR: u8 = 0x6C;

/// Left and right modifiers as the one key a shortcut names.
fn fold(vk: u8) -> u32 {
    let name = match vk {
        0xA0 | 0xA1 => "shift",
        0xA2 | 0xA3 => "ctrl",
        0xA4 | 0xA5 => "alt",
        0x5B | 0x5C => "meta",
        _ => return u32::from(vk),
    };
    key_vk(name).map_or_else(|| u32::from(vk), u32::from)
}

/// Keys and the mouse in a stream: what the host holds of them, and the shortcuts.
pub(super) struct KeyRouter {
    engine: Engine,
    combinations: Vec<Shortcut>,
    /// The presses the host holds, as they went out.
    held: Vec<InputEvent>,
}

impl KeyRouter {
    pub(super) fn new(shortcuts: &Shortcuts, ring: &OverlayConfig) -> Self {
        let (bindings, combinations) = bindings_here(shortcuts, ring);
        Self {
            engine: Engine::new(&bindings, Device::Keyboard),
            combinations,
            held: Vec::new(),
        }
    }

    /// One event. The open dial takes the arrows, OK and Back; every other press waits outside.
    /// A remote's Back and Menu open the dial, as nothing on the host answers to them.
    pub(super) fn step(
        &mut self,
        ev: KeyMouse,
        now: Instant,
        dial_open: bool,
        wire: &mut Vec<InputEvent>,
        routed: &mut Vec<Routed>,
    ) {
        match ev {
            KeyMouse::Remote(RemoteKey::Back | RemoteKey::Menu) => {
                routed.push(Routed::ToggleDial(None));
            }
            KeyMouse::Mouse(ev) => {
                let up = ev.kind == InputKind::MouseButtonUp;
                if up {
                    self.release(InputKind::MouseButtonDown, ev.code, wire);
                } else if !dial_open {
                    if ev.kind == InputKind::MouseButtonDown {
                        self.held.push(ev);
                    }
                    wire.push(ev);
                }
            }
            KeyMouse::Key {
                vk,
                down: true,
                repeat: true,
            } => {
                if dial_open {
                    let dir = dial_key(vk).filter(|ev| matches!(ev, MenuEvent::Move(_)));
                    routed.extend(dir.map(Routed::Dial));
                } else if self.holds(InputKind::KeyDown, u32::from(vk)) {
                    wire.push(event(InputKind::KeyDown, u32::from(vk), (0, 0), 0));
                }
            }
            KeyMouse::Key { vk, down, .. } => {
                let id = fold(vk);
                let edge = if down { Event::Press } else { Event::Release };
                for out in self.engine.step(edge(id), now) {
                    self.apply(out, id, vk, dial_open, wire, routed);
                }
            }
        }
    }

    fn apply(
        &mut self,
        out: Out,
        id: u32,
        vk: u8,
        dial_open: bool,
        wire: &mut Vec<InputEvent>,
        routed: &mut Vec<Routed>,
    ) {
        // The engine names a modifier without its side; the host gets the key that moved.
        let real = |b: u32| if b == id { u32::from(vk) } else { b };
        match out {
            Out::Forward(b, true) if dial_open => match dial_key(real(b) as u8) {
                Some(MenuEvent::Back) => routed.push(Routed::ToggleDial(None)),
                ev => routed.extend(ev.map(Routed::Dial)),
            },
            Out::Forward(b, true) => {
                let down = event(InputKind::KeyDown, real(b), (0, 0), 0);
                self.held.push(down);
                wire.push(down);
            }
            Out::Forward(b, false) => self.release(InputKind::KeyDown, real(b), wire),
            Out::Lift(ids) => {
                let lifted: Vec<u32> = (self.held.iter())
                    .filter(|h| h.kind == InputKind::KeyDown)
                    .map(|h| h.code)
                    .filter(|&code| ids.contains(&fold(code as u8)))
                    .collect();
                for code in lifted {
                    self.release(InputKind::KeyDown, code, wire);
                }
            }
            Out::Fire(action, phase) => {
                fire(None, &action, phase, &self.combinations, wire, routed);
            }
        }
    }

    fn holds(&self, kind: InputKind, code: u32) -> bool {
        self.held.iter().any(|h| h.kind == kind && h.code == code)
    }

    /// The release of a press the host holds; nothing for one it never got.
    fn release(&mut self, kind: InputKind, code: u32, wire: &mut Vec<InputEvent>) {
        let up = match kind {
            InputKind::KeyDown => InputKind::KeyUp,
            _ => InputKind::MouseButtonUp,
        };
        let Some(i) = (self.held.iter()).position(|h| h.kind == kind && h.code == code) else {
            return;
        };
        self.held.remove(i);
        wire.push(event(up, code, (0, 0), 0));
    }

    /// The host lets go of every key and button: the dial opened, or the stream ends. A key
    /// still down is not pressed again.
    pub(super) fn let_go(&mut self, wire: &mut Vec<InputEvent>) {
        while let Some(h) = self.held.first().copied() {
            self.release(h.kind, h.code, wire);
        }
    }
}

/// What a key does on the open dial.
fn dial_key(vk: u8) -> Option<MenuEvent> {
    Some(match vk {
        VK_LEFT => MenuEvent::Move(MenuDir::Left),
        VK_RIGHT => MenuEvent::Move(MenuDir::Right),
        VK_UP => MenuEvent::Move(MenuDir::Up),
        VK_DOWN => MenuEvent::Move(MenuDir::Down),
        VK_RETURN | VK_SEPARATOR | VK_SPACE => MenuEvent::Confirm,
        VK_ESCAPE | VK_BACK => MenuEvent::Back,
        _ => return None,
    })
}

/// Keys on the console's own screens. The mouse does nothing there: the console draws no
/// pointer.
#[derive(Default)]
pub(super) struct MenuKeys {
    /// Shift keys down now.
    shift: u8,
}

impl MenuKeys {
    pub(super) fn step(&mut self, ev: KeyMouse, console: &mut Console) {
        match ev {
            KeyMouse::Mouse(_) => {}
            KeyMouse::Remote(RemoteKey::Back) => {
                console.menu(MenuEvent::Back, InputSource::Keys);
            }
            KeyMouse::Remote(RemoteKey::Menu) => {
                console.menu(MenuEvent::Secondary, InputSource::Keys);
            }
            KeyMouse::Key { vk, down, repeat } => {
                let shift = self.shifted(vk, down);
                // Both edges: a held OK opens the card's menu.
                if matches!(vk, VK_RETURN | VK_SEPARATOR) {
                    if !repeat {
                        console.ok(down, InputSource::Keys);
                    }
                } else if !down {
                } else if let Some(c) = typed(vk, shift).filter(|_| console.editing()) {
                    console.text(c.encode_utf8(&mut [0; 4]));
                } else if let Some(key) = console_key(vk) {
                    console.key(key, shift, repeat);
                }
            }
        }
    }

    fn shifted(&mut self, vk: u8, down: bool) -> bool {
        let side = match vk {
            0xA0 => 1,
            0xA1 => 2,
            _ => 0,
        };
        self.shift = if down {
            self.shift | side
        } else {
            self.shift & !side
        };
        self.shift != 0
    }
}

fn console_key(vk: u8) -> Option<Key> {
    Some(match vk {
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_SPACE => Key::Space,
        VK_ESCAPE => Key::Escape,
        VK_BACK => Key::Backspace,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_TAB => Key::Tab,
        b'Y' => Key::Y,
        b'X' => Key::X,
        _ => return None,
    })
}

/// The key of a US board that types `c`, and whether with Shift. Of two it is the one that is not on
/// the keypad. `None` for a character that the board lacks.
pub(super) fn us_key(c: char) -> Option<(u8, bool)> {
    let keys = (0..=u8::MAX).filter(|vk| !(0x60..=0x6F).contains(vk));
    let mut each = keys.flat_map(|vk| [(vk, false), (vk, true)]);
    each.find(|(vk, shift)| typed(*vk, *shift) == Some(c))
}

/// The character a key types into the console's own fields: a name, an address or a PIN. Always
/// by the US layout, whatever the keyboard's own.
fn typed(vk: u8, shift: bool) -> Option<char> {
    let pair = |plain, shifted| Some(if shift { shifted } else { plain });
    match vk {
        b'A'..=b'Z' if shift => Some(char::from(vk)),
        b'A'..=b'Z' => Some(char::from(vk.to_ascii_lowercase())),
        b'0'..=b'9' if !shift => Some(char::from(vk)),
        b'0'..=b'9' => Some(char::from(b")!@#$%^&*("[usize::from(vk - b'0')])),
        // The keypad.
        0x60..=0x69 => Some(char::from(vk - 0x60 + b'0')),
        0x6D => Some('-'),
        0x6E => Some('.'),
        VK_SPACE => Some(' '),
        0xBA => pair(';', ':'),
        0xBB => pair('=', '+'),
        0xBC => pair(',', '<'),
        0xBD => pair('-', '_'),
        0xBE => pair('.', '>'),
        0xBF => pair('/', '?'),
        0xC0 => pair('`', '~'),
        0xDB => pair('[', '{'),
        0xDC => pair('\\', '|'),
        0xDD => pair(']', '}'),
        0xDE => pair('\'', '"'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::overlay_actions::RingPlatform;
    use pf_client_core::ring::RingCommand;
    use pf_client_core::shortcuts::{defaults, Client};

    struct Rig {
        router: KeyRouter,
        open: bool,
        wire: Vec<InputEvent>,
        routed: Vec<Routed>,
    }

    impl Rig {
        fn new() -> Rig {
            let ring = OverlayConfig::platform_default(RingPlatform::Desktop);
            Rig {
                router: KeyRouter::new(&defaults(Client::Kodi, false, ""), &ring),
                open: false,
                wire: Vec::new(),
                routed: Vec::new(),
            }
        }

        fn step(&mut self, ev: KeyMouse) {
            let (wire, routed) = (&mut self.wire, &mut self.routed);
            (self.router).step(ev, Instant::now(), self.open, wire, routed);
        }

        fn key(&mut self, vk: u8, down: bool) {
            self.step(KeyMouse::Key {
                vk,
                down,
                repeat: false,
            });
        }

        fn sent(&mut self) -> Vec<(InputKind, u32)> {
            self.wire.drain(..).map(|e| (e.kind, e.code)).collect()
        }
    }

    #[test]
    fn a_key_goes_to_the_host_once_down_and_once_up() {
        let mut r = Rig::new();
        r.key(VK_LEFT, true);
        r.step(KeyMouse::Key {
            vk: VK_LEFT,
            down: true,
            repeat: true,
        });
        r.key(VK_LEFT, false);
        let left = u32::from(VK_LEFT);
        assert_eq!(
            r.sent(),
            [
                (InputKind::KeyDown, left),
                (InputKind::KeyDown, left),
                (InputKind::KeyUp, left)
            ]
        );
    }

    /// The right Ctrl stays the right Ctrl on the host, and still counts for a chord.
    #[test]
    fn a_chord_takes_either_side_and_lifts_what_the_host_holds() {
        let mut r = Rig::new();
        for vk in [0xA3, 0xA4, 0xA0] {
            r.key(vk, true);
        }
        assert_eq!(r.sent()[0], (InputKind::KeyDown, 0xA3));
        r.key(b'S', true);
        assert_eq!(r.routed, [Routed::Command(RingCommand::CycleStats)]);
        let mut lifted = r.sent();
        lifted.sort_by_key(|&(_, code)| code);
        assert_eq!(
            lifted,
            [0xA0, 0xA3, 0xA4].map(|code| (InputKind::KeyUp, code))
        );
    }

    #[test]
    fn the_open_dial_keeps_keys_and_the_mouse_from_the_host() {
        let mut r = Rig::new();
        let button = |kind| KeyMouse::Mouse(event(kind, 1, (0, 0), 0));
        r.key(b'W', true);
        r.step(button(InputKind::MouseButtonDown));
        r.sent();
        r.step(KeyMouse::Remote(RemoteKey::Back));
        assert_eq!(r.routed.pop(), Some(Routed::ToggleDial(None)));
        r.open = true;
        r.router.let_go(&mut r.wire);
        assert_eq!(
            r.sent(),
            [
                (InputKind::KeyUp, u32::from(b'W')),
                (InputKind::MouseButtonUp, 1)
            ]
        );
        r.key(b'W', false);
        r.step(button(InputKind::MouseButtonUp));
        r.step(button(InputKind::MouseMove));
        r.key(VK_DOWN, true);
        r.key(VK_RETURN, true);
        assert_eq!(
            r.routed,
            [
                Routed::Dial(MenuEvent::Move(MenuDir::Down)),
                Routed::Dial(MenuEvent::Confirm)
            ]
        );
        assert_eq!(r.sent(), []);
    }

    #[test]
    fn a_field_takes_an_address_and_a_name() {
        let text = |keys: &[(u8, bool)]| -> String {
            keys.iter().filter_map(|&(vk, s)| typed(vk, s)).collect()
        };
        assert_eq!(text(&[(b'1', false), (0xBE, false), (0x62, false)]), "1.2");
        assert_eq!(text(&[(b'T', true), (b'V', false), (0xBD, true)]), "Tv_");
        assert_eq!(typed(VK_LEFT, false), None);
    }
}
