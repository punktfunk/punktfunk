//! One session's virtual pads, for both planes: the OS slot and the device each wire pad plays
//! on, its frames, touch and motion going in, and what games write coming back.
//!
//! Every client numbers its first pad 0, and the OS names a pad by its index, so a wire index is
//! never a device's: the pads of every session on the host share one set of slots
//! ([`super::pad_pool`]). Everything a plane hands in or hears here is by wire index, and every
//! manager behind it works by slot.

use super::gamepad::GamepadManager;
use super::pad_backends::PadBackends;
use super::pad_buddy::{BuddyHub, BuddyMember};
use super::pad_kind::{resolve_pad_kind, route_decision};
use super::pad_pool::PadSlotMap;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::{GamepadEvent, MAX_PADS};
use punktfunk_core::quic::{HidOutput, RichInput};
use std::time::Instant;

/// The wire pad `ev` names, and whether `ev` leaves it attached. `None`: no such pad.
pub(crate) fn subject(ev: &GamepadEvent) -> Option<(usize, bool)> {
    let idx = match ev {
        GamepadEvent::State(f) => usize::try_from(f.index).ok(),
        GamepadEvent::Arrival { index, .. } => Some(usize::from(*index)),
    }
    .filter(|&idx| idx < MAX_PADS)?;
    let gone = matches!(ev, GamepadEvent::State(f) if f.active_mask & (1 << idx) == 0);
    Some((idx, !gone))
}

/// An event on its way to its device.
pub(crate) struct Placed {
    /// The OS slot its wire pad plays on.
    pub(crate) slot: u8,
    /// The kind of device that takes it.
    pub(crate) kind: GamepadPref,
    /// The event in slot space ([`PadSlotMap::to_slot`]).
    pub(crate) ev: GamepadEvent,
    /// Whether it leaves its pad attached.
    present: bool,
}

/// A session's pads, each its own kind of device. A manager is built with its kind's first pad
/// and owns only the indices routed to it, so an unplug sweep never reaches another kind's
/// device. The devices drop before the slots: a slot is free once its device is gone.
pub(crate) struct PadRouter {
    /// Xbox 360 over uinput or XUSB, where no manager of [`PadBackends`] builds it.
    xbox360: Option<GamepadManager>,
    /// Every other identity, per OS.
    pub(crate) backends: PadBackends,
    /// Wire pad → OS slot, claimed on its first present event and held through an unplug's grace.
    pub(crate) slots: PadSlotMap<'static>,
    /// The kind each wire pad is built as next: the session's, until [`Self::set_kind`].
    pub(crate) kinds: [GamepadPref; MAX_PADS],
    /// The kind of the device each wire pad has, `None` with no device. It stays when `kinds`
    /// moves, so a pad never has two devices and its removal reaches the one it has.
    pub(crate) owner: [Option<GamepadPref>; MAX_PADS],
    /// This session in the buddy table: its devices fold buddy posts in and post rumble out.
    pub(crate) buddy: BuddyMember,
}

impl PadRouter {
    /// Every pad is a `session` kind, which this host can build ([`resolve_pad_kind`]), until it
    /// declares its own.
    pub(crate) fn new(slots: PadSlotMap<'static>, session: GamepadPref) -> PadRouter {
        PadRouter {
            xbox360: None,
            backends: PadBackends::default(),
            slots,
            kinds: [session; MAX_PADS],
            owner: [None; MAX_PADS],
            buddy: BuddyMember::new(super::pad_buddy::global()),
        }
    }

    /// Wire pad `idx` is a `kind`, as this host resolves it: `steam_force` is the session's
    /// `PUNKTFUNK_STEAM_FORCE`. It counts from the pad's next device on.
    pub(crate) fn set_kind(&mut self, idx: usize, kind: GamepadPref, steam_force: bool) {
        let resolved = resolve_pad_kind(kind, steam_force);
        if self.kinds[idx] != resolved {
            tracing::info!(
                pad = idx,
                kind = resolved.as_str(),
                "gamepad kind declared (per-pad)"
            );
        }
        self.kinds[idx] = resolved;
    }

    /// The device pad `idx` is: the kind it was built as, else the one it will be built as.
    pub(crate) fn device_kind(&self, idx: usize) -> Option<GamepadPref> {
        self.owner
            .get(idx)
            .copied()
            .flatten()
            .or_else(|| self.kinds.get(idx).copied())
    }

    /// Seats the wire pad of `ev` in its OS slot and picks the device that takes `ev`. A present
    /// state carries the slot's buddy posts too ([`super::pad_buddy::merge`]). A removal starts
    /// the slot's grace and never claims one: the slot follows the device out, not the frame.
    /// `None` = no such pad, no slot free, or the removal of a pad that holds none.
    pub(crate) fn place(&mut self, ev: &GamepadEvent, now: Instant) -> Option<Placed> {
        let (idx, present) = subject(ev)?;
        let slot = self.slots.seat(idx, present, now)?;
        let (kind, owner) = route_decision(self.owner[idx], self.kinds[idx], present);
        self.owner[idx] = owner;
        let ev = match self.slots.to_slot(ev, slot) {
            GamepadEvent::State(f) if present => {
                GamepadEvent::State(self.buddy.hub().merge_into(slot, f))
            }
            ev => ev,
        };
        Some(Placed {
            slot,
            kind,
            ev,
            present,
        })
    }

    /// Hands a placed event to its device, building it on the pad's first. A device that goes
    /// stops leading its slot's buddies.
    pub(crate) fn deliver(&mut self, placed: &Placed) {
        if !self.backends.route_handle(placed.kind, &placed.ev) {
            self.xbox360
                .get_or_insert_with(GamepadManager::new)
                .handle(&placed.ev);
        }
        if !placed.present {
            self.buddy.stop_leading(placed.slot);
        }
    }

    /// An unchanged refresh of built wire pad `idx`: no frame goes out, but a state that reads
    /// neutral once its client falls quiet must still hear the client is there.
    pub(crate) fn heard(&mut self, idx: usize) {
        let Some(kind) = self.owner.get(idx).copied().flatten() else {
            return;
        };
        if let Some(slot) = self.slots.slot_of(idx) {
            self.backends.heard(kind, slot);
        }
    }

    /// Rests built wire pad `idx`: touch, motion and its output memory clear. A pad with no
    /// owner, as a buddy pad has, has nothing to rest.
    pub(crate) fn rest(&mut self, idx: usize) {
        let Some(kind) = self.owner.get(idx).copied().flatten() else {
            return;
        };
        if let Some(slot) = self.slots.slot_of(idx) {
            self.backends.rest(kind, slot);
        }
    }

    /// [`PadSlotMap::to_slot`] for the rich plane (touchpad, motion, raw HID reports). `None`
    /// when this wire pad holds no slot: rich input never creates a device.
    ///
    /// The slot is claimed on a pad's first frame, so the pad that moves first takes slot 0
    /// whatever its wire index. Skip this and two pads swap devices: every raw report, and the
    /// rumble Steam answers it with, lands on the other player's controller.
    pub(crate) fn rich_in_slot_space(&self, mut rich: RichInput) -> Option<RichInput> {
        rich.set_pad(self.slots.slot_of(rich.pad() as usize)?);
        Some(rich)
    }

    /// Touch or motion for the pad's device, or for the kind it declared while it has none, so
    /// it never lands on another kind's manager. No device yet, or an Xbox pad: nothing to do.
    pub(crate) fn apply_rich(&mut self, rich: RichInput) {
        let idx = rich.pad() as usize;
        let Some(rich) = self.rich_in_slot_space(rich) else {
            return;
        };
        let kind = self.device_kind(idx).unwrap_or(GamepadPref::Xbox360);
        self.backends.apply_rich(kind, rich);
    }

    /// Pump every live manager, and hand back the slots whose unplug grace has run. `rumble` is
    /// `(pad, low, high, lt, rt)`; `hidout` is light bar, LEDs, adaptive triggers and raw
    /// reports. Rumble, light bar, player LEDs and trigger effects also go to the slot's buddies.
    ///
    /// Only the Windows HID Xbox managers ever report non-zero trigger levels: every other
    /// device's report has no field for them ([`super::uhid_manager::PadFeedback::rumble`]).
    ///
    /// With `forward` false the managers still pump, so a game's handshakes are answered, but
    /// no feedback reaches the client or the buddies.
    pub(crate) fn pump(
        &mut self,
        forward: bool,
        mut rumble: impl FnMut(u16, u16, u16, u16, u16),
        mut hidout: impl FnMut(HidOutput),
    ) {
        self.slots.release_due(Instant::now());
        // The reverse of `to_slot`, taken first: the callbacks borrow the managers. Feedback from
        // a slot with no wire index here is not this session's and is dropped.
        let mut wire_of = [None; MAX_PADS];
        for (slot, wire) in wire_of.iter_mut().enumerate() {
            *wire = self.slots.wire_of(slot as u8).filter(|_| forward);
        }
        // Shared output is stored after the pump, since only one closure may hold `buddy`.
        let buddy = &mut self.buddy;
        let mut shared_out = Vec::new();
        let mut rumble = |slot: u16, low, high, lt, rt| {
            if let Some(wire) = wire_of.get(slot as usize).copied().flatten() {
                buddy.lead_rumble(slot as u8, (low, high, lt, rt));
                rumble(wire as u16, low, high, lt, rt);
            }
        };
        let mut hidout = |h: HidOutput| {
            if let Some(wire) = wire_of.get(h.pad() as usize).copied().flatten() {
                if BuddyHub::shares_output(&h) {
                    shared_out.push(h.clone());
                }
                hidout(h.with_pad(wire as u16));
            }
        };
        if let Some(m) = &mut self.xbox360 {
            m.pump_rumble(&mut rumble); // Xbox has no rich-feedback plane
        }
        self.backends.pump(&mut rumble, &mut hidout);
        for h in shared_out {
            self.buddy.lead_output(h.pad() as u8, &h);
        }
    }

    /// Every pass: a paced pad's reports go out from here, on its slots, and a held-steady
    /// UHID/UMDF pad's reports are re-emitted so kernel/SDL do not drop it. Xbox evdev holds
    /// last-known state — no heartbeat. Cadence is each manager's gap timer.
    pub(crate) fn heartbeat(&mut self) {
        self.backends.heartbeat();
    }
}
