//! Pads with no device behind them, for the tests of both planes.

use super::dualsense_proto::{DsState, DS_TOUCH_H, DS_TOUCH_W};
use super::uhid_manager::{PadFeedback, PadProto};
use super::xbox_proto::XboxState;
use punktfunk_core::input::GamepadFrame;
use punktfunk_core::quic::{HidOutput, RichInput};
use std::sync::atomic::AtomicBool;

/// Every device a manager row would build is a [`Buzzing`] one, for a test of a whole session in
/// a process of its own.
pub(crate) static BUZZING: AtomicBool = AtomicBool::new(false);

/// A pad whose game holds one rumble level and one set of HID output, and writes both again on
/// every poll.
pub(crate) struct Buzzing {
    /// Low, high, left trigger, right trigger.
    pub(crate) levels: (u16, u16, u16, u16),
    /// Written for whichever pad is polled.
    pub(crate) hidout: Vec<HidOutput>,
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
        }
    }
}

impl PadProto for Buzzing {
    type Pad = ();
    type State = XboxState;
    const LABEL: &'static str = "buzzing";
    const DEVICE: &'static str = "test pad";
    const CREATE_HINT: &'static str = "";

    fn open(&mut self, _idx: u8) -> anyhow::Result<()> {
        Ok(())
    }

    fn merge_frame(&self, _prev: &XboxState, f: &GamepadFrame) -> XboxState {
        XboxState::from_frame(f)
    }

    fn apply_rich(&self, _st: &mut XboxState, _rich: RichInput) {}

    fn write_state(&self, _pad: &mut (), _st: &XboxState) {}

    fn service(&self, _pad: &mut (), pad: u8) -> PadFeedback {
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
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub(crate) struct Recording(std::rc::Rc<std::cell::RefCell<Vec<DsState>>>);

impl Recording {
    /// The reports written since the last call.
    #[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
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
