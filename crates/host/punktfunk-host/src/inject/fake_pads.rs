//! A pad with no device behind it, for the tests of both planes.

use super::uhid_manager::{PadFeedback, PadProto};
use super::xbox_proto::XboxState;
use punktfunk_core::input::GamepadFrame;
use punktfunk_core::quic::{HidOutput, RichInput};

/// A pad whose game holds one rumble level and one light bar colour, and writes both again on
/// every poll.
#[derive(Default)]
pub(crate) struct Buzzing;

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
            rumble: Some((0x8000, 0x4000, 0, 0)),
            hidout: vec![HidOutput::Led {
                pad,
                r: 1,
                g: 2,
                b: 3,
            }],
            rumble_drove: Some(true),
            resync: false,
        }
    }
}
