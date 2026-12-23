//! Keyboards, mice and remotes, read from `/dev/input/event*`. With Kodi stopped nobody else
//! reads them: a TV remote arrives over HDMI as the kernel's `cec_input`, an infrared one as
//! `meson-ir`.

use std::fs::File;
use std::io::Read as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{DirEntryExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pf_console_app::platform::{KeyMouse, RemoteKey};
use punktfunk_core::input::{evdev_to_vk, mouse_counts_flags, InputEvent, InputKind};

const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 11;
const REL_HWHEEL_HI_RES: u16 = 12;
const KEY_ESC: u16 = 1;
const KEY_BACKSPACE: u16 = 14;
const KEY_ENTER: u16 = 28;
const KEY_A: u16 = 30;
const BTN_LEFT: u16 = 0x110;
const BTN_JOYSTICK: u16 = 0x120;
const BTN_GAMEPAD: u16 = 0x130;
const VK_RETURN: u8 = 0x0D;
/// One step of a wheel in the wire's unit.
const DETENT: i32 = 120;

/// How often a device plugged in later is looked for.
const RESCAN: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Keys {
    devices: Vec<Device>,
    /// Every node looked at, by path and inode: a node made anew for another device has another.
    seen: Vec<(PathBuf, u64)>,
    scanned: Option<Instant>,
}

impl Keys {
    /// Appends what happened since the last call, looking for new devices now and then.
    pub fn poll(&mut self, out: &mut Vec<KeyMouse>) {
        if self.scanned.is_none_or(|at| at.elapsed() >= RESCAN) {
            self.scan();
            self.scanned = Some(Instant::now());
        }
        self.devices.retain_mut(|device| device.read(out));
    }

    fn scan(&mut self) {
        let Ok(entries) = std::fs::read_dir("/dev/input") else {
            return;
        };
        let nodes: Vec<(PathBuf, u64)> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
            .map(|e| (e.path(), e.ino()))
            .collect();
        self.seen.retain(|node| nodes.contains(node));
        for node in nodes {
            if !self.seen.contains(&node) {
                self.devices.extend(Device::open(&node.0));
                self.seen.push(node);
            }
        }
    }
}

struct Device {
    node: File,
    /// Has no letters, so its Escape and Backspace are a remote's Back.
    remote: bool,
    /// Counts its wheel in 120ths beside whole steps.
    fine_wheel: bool,
}

/// The kernel's `struct input_event` on a 64-bit system.
#[derive(Clone, Copy)]
struct Raw {
    time_us: u64,
    kind: u16,
    code: u16,
    value: i32,
}

const RAW_BYTES: usize = 24;

impl Raw {
    fn read(bytes: &[u8]) -> Option<Self> {
        let i64_at = |at: usize| Some(i64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
        let u16_at = |at: usize| Some(u16::from_ne_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        Some(Self {
            time_us: i64_at(0)? as u64 * 1_000_000 + i64_at(8)? as u64,
            kind: u16_at(16)?,
            code: u16_at(18)?,
            value: i32::from_ne_bytes(bytes.get(20..24)?.try_into().ok()?),
        })
    }
}

impl Device {
    /// `None` for a node with neither keys nor a mouse on it, and for a pad, which SDL reads.
    fn open(path: &Path) -> Option<Self> {
        let node = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let keys = bits(&node, EV_KEY);
        let rel = bits(&node, EV_REL);
        let mouse = has(&keys, BTN_LEFT) && has(&rel, REL_X) && has(&rel, REL_Y);
        let pad = has(&keys, BTN_GAMEPAD) || has(&keys, BTN_JOYSTICK);
        if pad || !(mouse || has(&keys, KEY_ENTER)) {
            return None;
        }
        // Without the grab the kernel's console acts on the keys too, and Ctrl+Alt+Del meant for
        // the host restarts the box.
        // SAFETY: EVIOCGRAB takes its argument by value.
        if unsafe { libc::ioctl(node.as_raw_fd(), 0x4004_4590u32 as _, 1) } < 0 {
            let error = std::io::Error::last_os_error();
            tracing::warn!(path = %path.display(), %error, "input device not taken over");
        }
        let device = Self {
            remote: !has(&keys, KEY_A),
            fine_wheel: has(&rel, REL_WHEEL_HI_RES),
            node,
        };
        tracing::info!(path = %path.display(), mouse, remote = device.remote, "input device");
        Some(device)
    }

    /// Appends everything waiting. `false` once the device is gone.
    fn read(&mut self, out: &mut Vec<KeyMouse>) -> bool {
        let mut buf = [0u8; RAW_BYTES * 64];
        let mut moved = Moved::default();
        let alive = loop {
            match self.node.read(&mut buf) {
                Ok(0) => break false,
                Ok(n) => {
                    for raw in buf[..n].chunks_exact(RAW_BYTES).filter_map(Raw::read) {
                        self.take(raw, &mut moved, out);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => break e.kind() == std::io::ErrorKind::WouldBlock,
            }
        };
        moved.flush(out);
        alive
    }

    fn take(&self, raw: Raw, moved: &mut Moved, out: &mut Vec<KeyMouse>) {
        match (raw.kind, raw.code) {
            (EV_KEY, code) => {
                // A click lands where the pointer is by now.
                moved.flush(out);
                out.extend(key(code, raw.value, self.remote));
            }
            (EV_REL, REL_X) => moved.add(raw.value, 0, raw.time_us),
            (EV_REL, REL_Y) => moved.add(0, raw.value, raw.time_us),
            (EV_REL, REL_WHEEL) if !self.fine_wheel => out.push(scroll(0, raw.value * DETENT)),
            (EV_REL, REL_HWHEEL) if !self.fine_wheel => out.push(scroll(1, raw.value * DETENT)),
            (EV_REL, REL_WHEEL_HI_RES) => out.push(scroll(0, raw.value)),
            (EV_REL, REL_HWHEEL_HI_RES) => out.push(scroll(1, raw.value)),
            _ => {}
        }
    }
}

/// A mouse's motion since it was last passed on: many reports, one event.
#[derive(Default)]
struct Moved {
    x: i32,
    y: i32,
    time_us: u64,
}

impl Moved {
    fn add(&mut self, x: i32, y: i32, time_us: u64) {
        self.x += x;
        self.y += y;
        self.time_us = time_us;
    }

    fn flush(&mut self, out: &mut Vec<KeyMouse>) {
        let moved = std::mem::take(self);
        if (moved.x, moved.y) != (0, 0) {
            let flags = mouse_counts_flags(moved.time_us);
            out.push(mouse(InputKind::MouseMove, 0, moved.x, moved.y, flags));
        }
    }
}

fn mouse(kind: InputKind, code: u32, x: i32, y: i32, flags: u32) -> KeyMouse {
    KeyMouse::Mouse(InputEvent {
        kind,
        _pad: [0; 3],
        code,
        x,
        y,
        flags,
    })
}

/// `axis` 0 is vertical, away from the hand is positive; 1 is horizontal.
fn scroll(axis: u32, amount: i32) -> KeyMouse {
    mouse(InputKind::MouseScroll, axis, amount, 0, 0)
}

/// What a key or button of code `code` going to `value` means: 0 up, 1 down, 2 the kernel's own
/// repeat.
fn key(code: u16, value: i32, remote: bool) -> Option<KeyMouse> {
    let vk = match code {
        // Left, right, middle and the two at the thumb, by their wire numbers.
        0x110..=0x114 => {
            let button = [1, 3, 2, 4, 5][usize::from(code - BTN_LEFT)];
            let kind = if value == 0 {
                InputKind::MouseButtonUp
            } else {
                InputKind::MouseButtonDown
            };
            return Some(mouse(kind, button, 0, 0, 0));
        }
        // KEY_BACK, KEY_EXIT.
        158 | 174 => return (value == 1).then_some(KeyMouse::Remote(RemoteKey::Back)),
        KEY_ESC | KEY_BACKSPACE if remote => {
            return (value == 1).then_some(KeyMouse::Remote(RemoteKey::Back));
        }
        // KEY_MENU, KEY_HOMEPAGE, KEY_INFO, KEY_CONTEXT_MENU.
        139 | 172 | 358 | 438 => {
            return (value == 1).then_some(KeyMouse::Remote(RemoteKey::Menu));
        }
        // KEY_OK, KEY_SELECT.
        352 | 353 => VK_RETURN,
        _ => evdev_to_vk(code)?,
    };
    Some(KeyMouse::Key {
        vk,
        down: value != 0,
        repeat: value == 2,
    })
}

/// The codes of event type `kind` a node reports, one bit each. All clear when it cannot say.
fn bits(node: &File, kind: u16) -> [u8; 96] {
    let mut bits = [0u8; 96];
    // EVIOCGBIT(kind, 96).
    let request = 2 << 30 | (bits.len() as u32) << 16 | 0x45 << 8 | (0x20 + u32::from(kind));
    // SAFETY: the request carries the buffer's length, and the kernel writes no more.
    unsafe { libc::ioctl(node.as_raw_fd(), request as _, bits.as_mut_ptr()) };
    bits
}

fn has(bits: &[u8; 96], code: u16) -> bool {
    bits[usize::from(code / 8)] & (1 << (code % 8)) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> Device {
        Device {
            node: File::open("/dev/null").unwrap(),
            remote: false,
            fine_wheel: false,
        }
    }

    fn raw(kind: u16, code: u16, value: i32) -> Raw {
        Raw {
            time_us: 1_000,
            kind,
            code,
            value,
        }
    }

    #[test]
    fn a_remotes_escape_is_back_and_a_keyboards_is_escape() {
        let back = Some(KeyMouse::Remote(RemoteKey::Back));
        assert_eq!(key(KEY_ESC, 1, true), back);
        assert_eq!(key(KEY_ESC, 0, true), None, "the press alone");
        assert_eq!(
            key(KEY_ESC, 1, false),
            Some(KeyMouse::Key {
                vk: 0x1B,
                down: true,
                repeat: false,
            })
        );
        assert_eq!(key(158, 1, false), back);
        assert_eq!(key(139, 1, true), Some(KeyMouse::Remote(RemoteKey::Menu)));
    }

    #[test]
    fn a_remotes_ok_is_enter_and_repeats() {
        let ok = |value| key(352, value, true);
        let enter = |down, repeat| {
            Some(KeyMouse::Key {
                vk: VK_RETURN,
                down,
                repeat,
            })
        };
        assert_eq!(ok(1), enter(true, false));
        assert_eq!(ok(2), enter(true, true));
        assert_eq!(ok(0), enter(false, false));
    }

    #[test]
    fn motion_adds_up_and_goes_out_before_a_click() {
        let (device, mut moved, mut out) = (device(), Moved::default(), Vec::new());
        for r in [
            raw(EV_REL, REL_X, 3),
            raw(EV_REL, REL_Y, -2),
            raw(EV_REL, REL_X, 4),
            raw(EV_KEY, BTN_LEFT, 1),
            raw(EV_REL, REL_WHEEL, -1),
        ] {
            device.take(r, &mut moved, &mut out);
        }
        moved.flush(&mut out);
        let flags = mouse_counts_flags(1_000);
        assert_eq!(
            out,
            [
                mouse(InputKind::MouseMove, 0, 7, -2, flags),
                mouse(InputKind::MouseButtonDown, 1, 0, 0, 0),
                scroll(0, -DETENT),
            ]
        );
    }

    #[test]
    fn an_event_is_read_as_the_kernel_lays_it_out() {
        let mut bytes = Vec::new();
        bytes.extend(5i64.to_ne_bytes());
        bytes.extend(7i64.to_ne_bytes());
        bytes.extend(EV_KEY.to_ne_bytes());
        bytes.extend(KEY_ENTER.to_ne_bytes());
        bytes.extend(1i32.to_ne_bytes());
        assert_eq!(bytes.len(), RAW_BYTES);
        let raw = Raw::read(&bytes).unwrap();
        assert_eq!((raw.time_us, raw.code, raw.value), (5_000_007, 28, 1));
    }
}
