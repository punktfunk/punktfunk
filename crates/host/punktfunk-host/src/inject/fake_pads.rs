//! Pads with no device behind them, for the tests of both planes.

use super::dualsense_proto::{DsState, DS_TOUCH_H, DS_TOUCH_W};
use super::uhid_manager::{PadFeedback, PadProto};
use super::xbox_proto::XboxState;
use punktfunk_core::input::{GamepadFrame, MAX_PADS};
use punktfunk_core::quic::{HidOutput, RichInput};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};

/// Every device a manager row would build is a [`Buzzing`] one, for a test of a whole session in
/// a process of its own.
pub(crate) static BUZZING: AtomicBool = AtomicBool::new(false);

/// What the [`Buzzing`] devices of one game were told.
#[derive(Default)]
pub(crate) struct Told {
    /// How many were ever made.
    pub(crate) made: AtomicU32,
    /// The slots that have one now, one bit each.
    pub(crate) plugged: AtomicU16,
    /// The buttons each slot's device got last ([`XboxState::buttons`]).
    buttons: [AtomicU32; MAX_PADS],
}

impl Told {
    /// Whether the device on `slot` holds exactly the wire `buttons`.
    pub(crate) fn holds(&self, slot: u8, buttons: u32) -> bool {
        let want = XboxState::from_frame(&GamepadFrame {
            buttons,
            ..Default::default()
        });
        self.buttons[usize::from(slot)].load(Ordering::SeqCst) == want.buttons
    }
}

/// What every [`Buzzing::default`] device of the process was told.
pub(crate) static TOLD: LazyLock<Arc<Told>> = LazyLock::new(Arc::default);

/// A [`Buzzing`] device on its slot, until it is dropped.
pub(crate) struct Plugged(u8, Arc<Told>);

impl Drop for Plugged {
    fn drop(&mut self) {
        self.1.plugged.fetch_and(!(1 << self.0), Ordering::SeqCst);
    }
}

/// A pad whose game holds one rumble level and one set of HID output, and writes both again on
/// every poll.
pub(crate) struct Buzzing {
    /// Low, high, left trigger, right trigger.
    pub(crate) levels: (u16, u16, u16, u16),
    /// Written for whichever pad is polled.
    pub(crate) hidout: Vec<HidOutput>,
    pub(crate) told: Arc<Told>,
}

/// Two motors running and a light bar colour.
impl Default for Buzzing {
    fn default() -> Buzzing {
        Buzzing {
            levels: (0x8000, 0x4000, 0, 0),
            hidout: vec![HidOutput::Led {
                pad: 0,
                r: 1,
                g: 2,
                b: 3,
            }],
            told: TOLD.clone(),
        }
    }
}

impl PadProto for Buzzing {
    type Pad = Plugged;
    type State = XboxState;
    const LABEL: &'static str = "buzzing";
    const DEVICE: &'static str = "test pad";
    const CREATE_HINT: &'static str = "";

    fn open(&mut self, idx: u8) -> anyhow::Result<Plugged> {
        self.told.made.fetch_add(1, Ordering::SeqCst);
        self.told.plugged.fetch_or(1 << idx, Ordering::SeqCst);
        Ok(Plugged(idx, self.told.clone()))
    }

    fn merge_frame(&self, _prev: &XboxState, f: &GamepadFrame) -> XboxState {
        XboxState::from_frame(f)
    }

    fn apply_rich(&self, _st: &mut XboxState, _rich: RichInput) {}

    fn write_state(&self, pad: &mut Plugged, st: &XboxState) {
        self.told.buttons[usize::from(pad.0)].store(st.buttons, Ordering::SeqCst);
    }

    fn service(&self, _pad: &mut Plugged, pad: u8) -> PadFeedback {
        PadFeedback {
            rumble: Some(self.levels),
            hidout: (self.hidout.iter().cloned())
                .map(|h| h.with_pad(u16::from(pad)))
                .collect(),
            rumble_drove: Some(true),
            resync: false,
        }
    }
}

/// A pad that keeps every report written to it, in a DualSense's shape.
#[derive(Clone, Default)]
pub(crate) struct Recording(std::rc::Rc<std::cell::RefCell<Vec<DsState>>>);

impl Recording {
    /// The reports written since the last call.
    pub(crate) fn take(&self) -> Vec<DsState> {
        self.0.take()
    }
}

impl PadProto for Recording {
    type Pad = ();
    type State = DsState;
    const LABEL: &'static str = "recording";
    const DEVICE: &'static str = "test pad";
    const CREATE_HINT: &'static str = "";

    fn open(&mut self, _idx: u8) -> anyhow::Result<()> {
        Ok(())
    }

    fn merge_frame(&self, prev: &DsState, f: &GamepadFrame) -> DsState {
        DsState::merge_frame(prev, f, f.buttons)
    }

    fn apply_rich(&self, st: &mut DsState, rich: RichInput) {
        st.apply_rich(rich, DS_TOUCH_W, DS_TOUCH_H);
    }

    fn write_state(&self, _pad: &mut (), st: &DsState) {
        self.0.borrow_mut().push(*st);
    }

    fn service(&self, _pad: &mut (), _pad_index: u8) -> PadFeedback {
        PadFeedback {
            rumble: None,
            hidout: Vec::new(),
            rumble_drove: Some(false),
            resync: false,
        }
    }
}
