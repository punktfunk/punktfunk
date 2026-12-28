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
    /// Wire pads kept for the buddies of their slot while their own client may not play, one bit
    /// each ([`Self::keep`]). Nothing a game writes to them reaches that client.
    kept: u16,
    /// Wire pads whose client plays again ([`Self::resume`]) and is owed what the slot plays now.
    resumed: u16,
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
            kept: 0,
            resumed: 0,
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

    /// The session lost its gamepad grant: whether wire pad `idx` stays anyway, for the buddies
    /// that play its slot. A person who shares a player with this client must not lose the
    /// controller. It stays until [`Self::resume`] or [`Self::buddies_left`].
    pub(crate) fn keep(&mut self, idx: usize) -> bool {
        self.resumed &= !(1 << idx);
        if self.owner[idx].is_some() && self.is_shared(idx) {
            self.kept |= 1 << idx;
        }
        self.is_kept(idx)
    }

    /// Whether a buddy plays the slot of wire pad `idx`.
    fn is_shared(&self, idx: usize) -> bool {
        let slot = self.slots.slot_of(idx);
        slot.is_some_and(|slot| self.buddy.hub().shared(slot))
    }

    /// Whether wire pad `idx` is kept for its buddies ([`Self::keep`]).
    pub(crate) fn is_kept(&self, idx: usize) -> bool {
        idx < MAX_PADS && self.kept & (1 << idx) != 0
    }

    /// Whether any pad is ([`Self::is_kept`]).
    pub(crate) fn keeps_any(&self) -> bool {
        self.kept != 0
    }

    /// The client of wire pad `idx` plays it again, under a new grant. A game writes a level
    /// once, so the next [`Self::pump`] sends the client what the slot plays now.
    pub(crate) fn resume(&mut self, idx: usize) {
        if self.is_kept(idx) {
            self.kept &= !(1 << idx);
            self.resumed |= 1 << idx;
        }
    }

    /// Whether the last buddy left kept wire pad `idx`. It is kept no longer: the caller
    /// unplugs it.
    pub(crate) fn buddies_left(&mut self, idx: usize) -> bool {
        let left = self.is_kept(idx) && !self.is_shared(idx);
        if left {
            self.kept &= !(1 << idx);
        }
        left
    }

    /// Follows whether the pads may move the pointer: the pointer grant in `grants` and whose
    /// desk it is ([`crate::inject::pads_point`]). Returns whether that changed, which takes the
    /// pads with a touchpad down on Linux ([`PadBackends::set_gamepad_only`]). A kept pad's
    /// client moves nothing, so until its gamepad grant is back the pointer grant doesn't count:
    /// its buddies would lose the device.
    pub(crate) fn follow_pointer(&mut self, grants: u32) -> bool {
        use punktfunk_core::quic::{GRANT_GAMEPAD, GRANT_POINTER};
        let granted = if self.keeps_any() && grants & GRANT_GAMEPAD == 0 {
            !self.backends.gamepad_only
        } else {
            grants & GRANT_POINTER != 0
        };
        let gamepad_only = !super::pads_point(granted);
        let changed = gamepad_only != self.backends.gamepad_only;
        self.backends.set_gamepad_only(gamepad_only);
        changed
    }

    /// Seats the wire pad of `ev` in its OS slot and picks the device that takes `ev`. A present
    /// state carries the slot's buddy posts too ([`super::pad_buddy::merge`]). A removal starts
    /// the slot's grace and never claims one: the slot follows the device out, not the frame.
    /// No frame unplugs a kept pad ([`Self::keep`]), its own removal included. `None` = no such
    /// pad, no slot free, or the removal of a kept pad or of one that holds no slot.
    pub(crate) fn place(&mut self, ev: &GamepadEvent, now: Instant) -> Option<Placed> {
        let (idx, present) = subject(ev)?;
        if !present && self.is_kept(idx) {
            return None;
        }
        let slot = self.slots.seat(idx, present, now)?;
        let (kind, owner) = route_decision(self.owner[idx], self.kinds[idx], present);
        self.owner[idx] = owner;
        let ev = match self.slots.to_slot(ev, slot) {
            GamepadEvent::State(mut f) => {
                f.active_mask |= self.slots.os_mask(self.kept);
                if present {
                    f = self.buddy.hub().merge_into(slot, f);
                } else {
                    self.resumed &= !(1 << idx);
                }
                GamepadEvent::State(f)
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
    /// no feedback reaches the client or the buddies. The same holds for a device in its unplug
    /// grace: its pad is gone, and no later write would stop a rumble started there. What a kept
    /// pad plays reaches its buddies alone ([`Self::keep`]).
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
            let plays = |w: &usize| forward && self.owner[*w].is_some();
            *wire = self.slots.wire_of(slot as u8).filter(plays);
        }
        let resumed = if forward {
            std::mem::take(&mut self.resumed)
        } else {
            0
        };
        for wire in (0..MAX_PADS).filter(|wire| resumed & (1 << wire) != 0) {
            let Some(slot) = self.slots.slot_of(wire) else {
                continue;
            };
            let hub = self.buddy.hub();
            if let Some((low, high, lt, rt)) = hub.rumble_since(slot, &mut None) {
                rumble(wire as u16, low, high, lt, rt);
            }
            for h in hub.outputs_since(slot, &mut None).into_iter().flatten() {
                hidout(h.with_pad(wire as u16));
            }
        }
        let kept = self.kept;
        // Shared output is stored after the pump, since only one closure may hold `buddy`.
        let buddy = &mut self.buddy;
        let mut shared_out = Vec::new();
        let mut rumble = |slot: u16, low, high, lt, rt| {
            if let Some(wire) = wire_of.get(slot as usize).copied().flatten() {
                buddy.lead_rumble(slot as u8, (low, high, lt, rt));
                if kept & (1 << wire) == 0 {
                    rumble(wire as u16, low, high, lt, rt);
                }
            }
        };
        let mut hidout = |h: HidOutput| {
            if let Some(wire) = wire_of.get(h.pad() as usize).copied().flatten() {
                if BuddyHub::shares_output(&h) {
                    shared_out.push(h.clone());
                }
                if kept & (1 << wire) == 0 {
                    hidout(h.with_pad(wire as u16));
                }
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
    /// last-known state — no heartbeat. Cadence is each manager's gap timer. A kept pad's client
    /// is quiet, so its proof of life comes from here ([`Self::heard`]).
    pub(crate) fn heartbeat(&mut self) {
        for idx in 0..MAX_PADS {
            if self.is_kept(idx) {
                self.heard(idx);
            }
        }
        self.backends.heartbeat();
    }
}
