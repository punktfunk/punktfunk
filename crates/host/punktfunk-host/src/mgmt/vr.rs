//! `POST /vr/output`: what `punktfunk-host vr-output-test` plays on the controllers of the
//! running VR session. A development route, so the API document does not list it. It takes the
//! operator's token alone: no other lane's table names it.

use super::shared::*;
use pf_vr::proto::msg::{device, Haptic, HAPTIC_HZ, HAPTIC_MAX_S};
use punktfunk_core::quic::v2::vr::Hand;
use std::time::Duration;

/// The most bytes a request has: several times the longest one.
pub(super) const BODY_MAX: usize = 1024;
/// How long a trigger effect lasts when a request does not say, and at most. The command that
/// asked for it is gone by then, so nothing else ends it.
const EFFECT_MS: u32 = 5_000;
const EFFECT_MS_MAX: u32 = 60_000;

/// `hand` is `left`, `right` or `both`.
#[derive(Deserialize)]
#[serde(tag = "play", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum VrOutputRequest {
    Pulse {
        hand: String,
        frequency_hz: f32,
        amplitude: f32,
        ms: u32,
    },
    /// `bytes` is the controller's own mode byte and its ten parameters, as hex.
    Effect {
        hand: String,
        bytes: String,
        ms: Option<u32>,
    },
    /// Ends the effect of an earlier request.
    Off,
}

pub(crate) async fn play_vr_output(ApiJson(req): ApiJson<VrOutputRequest>) -> Response {
    match play(req) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err((status, why)) => api_error(status, why),
    }
}

fn play(req: VrOutputRequest) -> Result<(), (StatusCode, &'static str)> {
    let bad = |why| (StatusCode::BAD_REQUEST, why);
    let check = |ok: bool, why| if ok { Ok(()) } else { Err(bad(why)) };
    let hands = |name: &str| match name {
        "left" => Ok(vec![Hand::Left]),
        "right" => Ok(vec![Hand::Right]),
        "both" => Ok(vec![Hand::Left, Hand::Right]),
        _ => Err(bad("hand is left, right or both")),
    };
    let host = || {
        let none = (StatusCode::NOT_FOUND, "this host runs no VR");
        crate::native::running_vr().ok_or(none)
    };
    let played = match req {
        VrOutputRequest::Pulse {
            hand,
            frequency_hz,
            amplitude,
            ms,
        } => {
            let hands = hands(&hand)?;
            let hertz = HAPTIC_HZ.0..=HAPTIC_HZ.1;
            check(
                hertz.contains(&frequency_hz),
                "frequency is 15.26 to 3333 Hz",
            )?;
            check((0.0..=1.0).contains(&amplitude), "amplitude is 0 to 1")?;
            let duration_s = ms as f32 / 1e3;
            check(duration_s <= HAPTIC_MAX_S, "a pulse is at most 10000 ms")?;
            let pulse = |hand: &Hand| Haptic {
                device: [device::LEFT, device::RIGHT][*hand as usize],
                frequency_hz,
                amplitude,
                duration_s,
            };
            host()?.test_pulses(hands.iter().map(pulse))
        }
        VrOutputRequest::Effect { hand, bytes, ms } => {
            let hands = hands(&hand)?;
            let mut effect = [0; 11];
            let read = hex::decode_to_slice(&bytes, &mut effect);
            check(read.is_ok(), "an effect is 11 bytes, as 22 hex digits")?;
            let ms = ms.unwrap_or(EFFECT_MS);
            check(ms <= EFFECT_MS_MAX, "an effect lasts at most 60000 ms")?;
            host()?.test_effect(&hands, effect, Duration::from_millis(ms.into()))
        }
        VrOutputRequest::Off => {
            host()?.test_off();
            true
        }
    };
    match played {
        true => Ok(()),
        false => Err((StatusCode::CONFLICT, "no VR session runs")),
    }
}
