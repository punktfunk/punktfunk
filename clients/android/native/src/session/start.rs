//! What the host waits on before a session's first picture, for the waiting screen.

use jni::objects::JObject;
use jni::sys::{jint, jlong};
use jni::EnvUnowned;
use punktfunk_core::quic::StartStatus;

use super::{jni_guard, SESSIONS};

/// `NativeBridge.nativeStartStatus(handle): Int` — the stage's wire byte in bits 0–7, the
/// percent in bits 8–15 (255 when the host cannot tell). `0` (no stage named) until the host
/// says, from a host too old to, and for a gone session. Poll it until the first frame.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_unom_punktfunk_kit_NativeBridge_nativeStartStatus(
    _env: EnvUnowned,
    _this: JObject,
    handle: jlong,
) -> jint {
    jni_guard(0, || {
        SESSIONS
            .get(handle)
            .and_then(|session| session.client.start_status())
            .map_or(0, packed)
    })
}

/// `s` as [`Java_io_unom_punktfunk_kit_NativeBridge_nativeStartStatus`] packs it.
fn packed(s: StartStatus) -> jint {
    jint::from(s.stage as u8) | jint::from(s.percent.unwrap_or(u8::MAX)) << 8
}

#[cfg(test)]
mod tests {
    use punktfunk_core::quic::{StartStage, StartStatus};

    #[test]
    fn a_stage_and_its_percent_pack_into_one_int() {
        let updating = StartStatus {
            stage: StartStage::UpdatingSteam,
            percent: Some(37),
        };
        assert_eq!(super::packed(updating), 3 | 37 << 8);
        let starting = StartStatus {
            stage: StartStage::StartingSteam,
            percent: None,
        };
        assert_eq!(super::packed(starting), 2 | 255 << 8);
    }
}
