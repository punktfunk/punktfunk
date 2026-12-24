//! A session's virtual-pad managers, one body for every OS. Each OS lists its managers once, in
//! [`os::MANAGERS`]: the kind each builds and its constructor. A manager is built on its kind's
//! first event and owns only the indices routed to it. Xbox360 over uinput or XUSB is the common
//! default, and the caller builds it.

use crate::inject::uhid_manager::{PadProto, UhidManager};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::GamepadEvent;
use punktfunk_core::quic::{HidOutput, RichInput};

#[cfg(target_os = "linux")]
#[path = "pad_backends/linux.rs"]
mod os;
#[cfg(target_os = "windows")]
#[path = "pad_backends/windows.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "pad_backends/macos.rs"]
mod os;
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
mod os {
    /// Elsewhere a pad is Xbox360 or nothing.
    pub(super) const MANAGERS: &[super::ManagerRow] = &[];
}

/// One virtual-pad manager as an object, so one table holds managers of every backend.
trait PadManager {
    fn handle(&mut self, ev: &GamepadEvent);
    /// Never creates a pad: a rich sample for an index with no device is dropped.
    fn apply_rich(&mut self, rich: RichInput);
    fn pump(
        &mut self,
        rumble: &mut dyn FnMut(u16, u16, u16, u16, u16),
        hidout: &mut dyn FnMut(HidOutput),
    );
    fn heartbeat(&mut self, max_gap: std::time::Duration);
    /// A refresh of OS-slot pad `pad` that changed nothing: proof its client is alive.
    fn heard(&mut self, _pad: usize) {}
    /// Rests OS-slot pad `pad` for a client that stopped playing it. A manager with no rich
    /// plane or output dedup has nothing to clear.
    fn rest(&mut self, _pad: usize) {}
}

impl<B: PadProto> PadManager for UhidManager<B> {
    fn handle(&mut self, ev: &GamepadEvent) {
        UhidManager::handle(self, ev);
    }
    fn apply_rich(&mut self, rich: RichInput) {
        UhidManager::apply_rich(self, rich);
    }
    fn pump(
        &mut self,
        rumble: &mut dyn FnMut(u16, u16, u16, u16, u16),
        hidout: &mut dyn FnMut(HidOutput),
    ) {
        UhidManager::pump(self, rumble, hidout);
    }
    fn heartbeat(&mut self, max_gap: std::time::Duration) {
        UhidManager::heartbeat(self, max_gap);
    }
    fn heard(&mut self, pad: usize) {
        UhidManager::heard(self, pad);
    }
    fn rest(&mut self, pad: usize) {
        UhidManager::rest(self, pad);
    }
}

/// The uinput Xbox pads: evdev holds the last state, so no rich plane and no heartbeat.
#[cfg(target_os = "linux")]
impl PadManager for crate::inject::gamepad::GamepadManager {
    fn handle(&mut self, ev: &GamepadEvent) {
        crate::inject::gamepad::GamepadManager::handle(self, ev);
    }
    fn apply_rich(&mut self, _rich: RichInput) {}
    fn pump(
        &mut self,
        rumble: &mut dyn FnMut(u16, u16, u16, u16, u16),
        _hidout: &mut dyn FnMut(HidOutput),
    ) {
        self.pump_rumble(rumble);
    }
    fn heartbeat(&mut self, _max_gap: std::time::Duration) {}
}

/// A manager's constructor, given whether the session may not move the pointer. `None` = this
/// host builds no device of that kind, and the caller's Xbox360 default takes it.
type Build = fn(bool) -> Option<Box<dyn PadManager>>;

/// Kinds whose Linux device has a touchpad libinput takes as a pointer unless the pad is marked
/// gamepad-only.
const POINTER_KINDS: [GamepadPref; 3] = [
    GamepadPref::DualSense,
    GamepadPref::DualSenseEdge,
    GamepadPref::DualShock4,
];

/// One row of an OS's manager table: the kind, and its manager's constructor.
type ManagerRow = (GamepadPref, Build);

/// A table constructor's manager.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
    allow(dead_code)
)]
fn boxed<M: PadManager + 'static>(m: M) -> Option<Box<dyn PadManager>> {
    Some(Box::new(m))
}

/// The managers of [`os::MANAGERS`], in its order; `None` until the kind's first event.
pub(crate) struct PadBackends {
    built: Vec<Option<Box<dyn PadManager>>>,
    /// The session may not move the pointer: managers built now mark their pads.
    pub(crate) gamepad_only: bool,
}

impl Default for PadBackends {
    fn default() -> PadBackends {
        PadBackends {
            built: os::MANAGERS.iter().map(|_| None).collect(),
            gamepad_only: false,
        }
    }
}

impl PadBackends {
    /// Follows whether the session may move the pointer: its pointer grant, and whose desk it
    /// is. On Linux, each [`POINTER_KINDS`] manager built under the other answer is dropped, and
    /// its pads come back on their next frame: marked once the pointer goes, plain once it
    /// returns, so the touchpad moves the pointer again. No other OS marks a pad, and none
    /// loses one here.
    pub(crate) fn set_gamepad_only(&mut self, gamepad_only: bool) {
        if cfg!(target_os = "linux") && gamepad_only != self.gamepad_only {
            for (built, (kind, _)) in self.built.iter_mut().zip(os::MANAGERS) {
                if POINTER_KINDS.contains(kind) {
                    *built = None;
                }
            }
        }
        self.gamepad_only = gamepad_only;
    }

    /// The manager `kind` routes to, `None` until built, and its constructor. `None` = no
    /// backend of this kind here.
    fn manager_for(
        &mut self,
        kind: GamepadPref,
    ) -> Option<(&mut Option<Box<dyn PadManager>>, Build)> {
        let i = os::MANAGERS.iter().position(|(k, _)| *k == kind)?;
        Some((&mut self.built[i], os::MANAGERS[i].1))
    }

    /// `pad` stands in for the device of `kind`, a kind this OS has a manager row for.
    #[cfg(test)]
    pub(crate) fn fake(&mut self, kind: GamepadPref, pad: impl PadProto + 'static) {
        let (manager, _) = self.manager_for(kind).expect("a manager row");
        *manager = boxed(UhidManager::with_backend(pad));
    }

    /// Route a pad event to the manager for `kind`, building it on first use, marked when the
    /// session may not move the pointer. `false` = no backend of this kind here; the caller's
    /// Xbox360 default takes it.
    pub(crate) fn route_handle(&mut self, kind: GamepadPref, ev: &GamepadEvent) -> bool {
        let gamepad_only = self.gamepad_only;
        let Some((slot, build)) = self.manager_for(kind) else {
            return false;
        };
        #[cfg(test)]
        if slot.is_none() && super::fake_pads::BUZZING.load(std::sync::atomic::Ordering::Relaxed) {
            *slot = boxed(UhidManager::with_backend(
                super::fake_pads::Buzzing::default(),
            ));
        }
        if slot.is_none() {
            *slot = build(gamepad_only);
        }
        let Some(m) = slot else {
            return false;
        };
        m.handle(ev);
        true
    }

    /// Touchpad / motion for the pad's manager. No device yet → no-op. Xbox has no rich plane.
    pub(crate) fn apply_rich(&mut self, kind: GamepadPref, rich: RichInput) {
        if matches!(
            kind,
            GamepadPref::Xbox360 | GamepadPref::XboxOne | GamepadPref::XboxElite
        ) {
            return;
        }
        if let Some((Some(m), _)) = self.manager_for(kind) {
            m.apply_rich(rich);
        }
    }

    /// An unchanged refresh of OS-slot pad `slot`, for the manager of `kind`. No device yet or
    /// no backend of this kind: nothing to keep alive.
    pub(crate) fn heard(&mut self, kind: GamepadPref, slot: u8) {
        if let Some((Some(m), _)) = self.manager_for(kind) {
            m.heard(usize::from(slot));
        }
    }

    /// Rests OS-slot pad `slot` of the manager of `kind`. No device: nothing to rest.
    pub(crate) fn rest(&mut self, kind: GamepadPref, slot: u8) {
        if let Some((Some(m), _)) = self.manager_for(kind) {
            m.rest(usize::from(slot));
        }
    }

    pub(crate) fn pump(
        &mut self,
        rumble: &mut impl FnMut(u16, u16, u16, u16, u16),
        hidout: &mut impl FnMut(HidOutput),
    ) {
        for m in self.built.iter_mut().flatten() {
            m.pump(&mut *rumble, &mut *hidout);
        }
    }

    /// Re-emit HID reports so kernel/SDL do not drop a held-steady UHID/UMDF pad.
    pub(crate) fn heartbeat(&mut self) {
        let gap = std::time::Duration::from_millis(8);
        for m in self.built.iter_mut().flatten() {
            m.heartbeat(gap);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::inject::pad_kind::pick_gamepad;
    use punktfunk_core::config::GamepadPref;

    /// The kind of each row of a `MANAGERS` table, read from its source: a row opens with
    /// `(GamepadPref::Kind,` and then its constructor's `|`.
    fn manager_kinds(source: &str) -> Vec<String> {
        let start = source.find("const MANAGERS").expect("a MANAGERS table");
        let end = start + source[start..].find("\n];").expect("the table's end");
        let flat: String = source[start..end]
            .lines()
            .flat_map(|l| l.split("//").next())
            .flat_map(str::split_whitespace)
            .collect();
        flat.split("(GamepadPref::")
            .skip(1)
            .filter_map(|row| {
                let len = row.find(|c: char| !c.is_alphanumeric())?;
                row[len..].starts_with(",|").then(|| row[..len].to_string())
            })
            .collect()
    }

    /// Every pad an OS builds has a manager row there. The callers build Linux's Xbox 360 pad
    /// over uinput, so that one has none.
    #[test]
    fn every_pad_an_os_builds_has_a_manager() {
        let compiled: Vec<String> = super::os::MANAGERS
            .iter()
            .map(|(kind, _)| format!("{kind:?}"))
            .collect();
        let systems = [
            (
                "linux",
                include_str!("pad_backends/linux.rs"),
                (true, false, false),
            ),
            (
                "windows",
                include_str!("pad_backends/windows.rs"),
                (false, true, false),
            ),
            (
                "macos",
                include_str!("pad_backends/macos.rs"),
                (false, false, true),
            ),
        ];
        for (os, source, (linux, windows, macos)) in systems {
            let rows = manager_kinds(source);
            if os == std::env::consts::OS {
                assert_eq!(rows, compiled, "the {os} table as read from its source");
            }
            for kind in (0..=u8::MAX).map(GamepadPref::from_u8) {
                let built = pick_gamepad(kind, None, linux, windows, macos);
                if linux && built == GamepadPref::Xbox360 {
                    continue;
                }
                assert!(
                    rows.contains(&format!("{built:?}")),
                    "{os} builds {built:?} for {kind:?} and has no manager row for it"
                );
            }
        }
    }
}
