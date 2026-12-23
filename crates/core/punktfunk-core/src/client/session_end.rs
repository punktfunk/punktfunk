//! How a session ended, and when to dial a lost one again. A front-end asks [`end_class`] and a
//! [`Redial`], and keeps only its words, its screens and the dial itself.
//! `clients/shared/session-end-vectors.json` pins both rules.

use crate::reject::RejectReason;
use std::time::{Duration, Instant};

/// Why a session ended — [`NativeClient::end_reason`], `punktfunk_connection_end_reason` on C.
///
/// Discriminator for a UI: normal finish vs alarm. Values are C ABI: append only, never
/// renumber. Ordered from user-initiated to fault.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunktfunkEndReason {
    /// Not ended, or unknown future ABI value: an older reader degrades to "no opinion".
    None = 0,
    /// This client closed it (stop or drop). The UI already knows.
    Local = 1,
    /// Host launched-game exit ([`crate::quic::APP_EXITED_CLOSE_CODE`]). Normal; a launcher
    /// should return to the library, not host selection.
    GameExited = 2,
    /// Host ended cleanly (operator End, or session finished). Normal.
    HostEnded = 3,
    /// Host closed with a failure. Host log has the detail.
    HostError = 4,
    /// Link died (idle timeout, reset, network). The only "host may be asleep, wake it" case.
    Lost = 5,
}

impl PunktfunkEndReason {
    /// Decode the wire/ABI byte. Unknown values become [`Self::None`]: the writer may be newer.
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Local,
            2 => Self::GameExited,
            3 => Self::HostEnded,
            4 => Self::HostError,
            5 => Self::Lost,
            _ => Self::None,
        }
    }

    /// Why a session ended that this client did not close itself. `code` is the host's
    /// application close code, `None` when the link died without one. A path too small for the
    /// stream is [`Self::Lost`]: a redial heals it. Any other code is a failure, never a clean
    /// end; [`RejectReason::from_close_code`] gives its name, if it has one.
    pub fn from_close_code(code: Option<u32>) -> Self {
        match code {
            Some(crate::quic::APP_EXITED_CLOSE_CODE) => Self::GameExited,
            Some(crate::quic::PATH_SHRANK_CLOSE_CODE) | None => Self::Lost,
            Some(0) => Self::HostEnded,
            Some(_) => Self::HostError,
        }
    }

    /// Ordinary finish vs alarm. [`Self::None`] is normal: no evidence of trouble is not
    /// evidence of it.
    pub fn is_normal(self) -> bool {
        !matches!(self, Self::HostError | Self::Lost)
    }
}

/// What a session's end means to the player ([`end_class`]). Unknown, Local, GameExited and
/// HostEnded are clean ends; whether one says anything is the front-end's choice.
///
/// Values are C ABI and JNI: append only, never renumber.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunktfunkEndClass {
    /// No verdict: the close raced the read. Clean.
    Unknown = 0,
    /// This client closed it. Clean.
    Local = 1,
    /// The host's launched game exited. Clean.
    GameExited = 2,
    /// The host ended the session. Clean.
    HostEnded = 3,
    /// The host closed with a failure it did not name.
    HostError = 4,
    /// The link died. The only class a front-end redials.
    Lost = 5,
    /// This device's access to the host ran out.
    AccessExpired = 6,
    /// The host named another reason, and sometimes added its own sentence.
    Rejected = 7,
}

/// The class of a session that ended with `reason` and the typed close `typed`. A typed close
/// outranks the coarse reason, which files it under [`PunktfunkEndReason::HostError`].
pub fn end_class(reason: PunktfunkEndReason, typed: Option<RejectReason>) -> PunktfunkEndClass {
    use PunktfunkEndClass as C;
    match (typed, reason) {
        (Some(RejectReason::AccessExpired), _) => C::AccessExpired,
        (Some(_), _) => C::Rejected,
        (None, PunktfunkEndReason::None) => C::Unknown,
        (None, PunktfunkEndReason::Local) => C::Local,
        (None, PunktfunkEndReason::GameExited) => C::GameExited,
        (None, PunktfunkEndReason::HostEnded) => C::HostEnded,
        (None, PunktfunkEndReason::HostError) => C::HostError,
        (None, PunktfunkEndReason::Lost) => C::Lost,
    }
}

/// Seconds before each redial of one budget.
const SCHEDULE_S: [u64; 5] = [0, 1, 2, 4, 8];
/// A redialed stream up this long fills its budget again.
const REFILL_AFTER: Duration = Duration::from_secs(60);

/// The redial budget of one stream: the wait before dialing its host again after a lost link or
/// a redial that did not connect. A front-end that dials again on its own makes a new one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Redial {
    /// Waits handed out since the budget was last full.
    asked: u32,
    /// When the redialed stream came up; `None` while none is up.
    up_since: Option<Instant>,
}

impl Redial {
    /// The wait before the next dial, or `None` once the budget is spent: the front-end stops
    /// and says the connection is lost. Ask once per lost link and once per failed redial.
    pub fn next(&mut self, now: Instant) -> Option<Duration> {
        if self
            .up_since
            .take()
            .is_some_and(|t| now.saturating_duration_since(t) >= REFILL_AFTER)
        {
            self.asked = 0;
        }
        let wait = *SCHEDULE_S.get(self.asked as usize)?;
        self.asked += 1;
        Some(Duration::from_secs(wait))
    }

    /// A redial connected and its stream is up as of `now`. A second call keeps the first time.
    pub fn streamed(&mut self, now: Instant) {
        self.up_since.get_or_insert(now);
    }

    /// Waits handed out since the budget was last full: zero until a link is lost.
    pub fn asked(&self) -> u32 {
        self.asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        let raw = include_str!("../../../../../clients/shared/session-end-vectors.json");
        serde_json::from_str(raw).expect("vector file parses")
    }

    fn reason(name: &str) -> PunktfunkEndReason {
        match name {
            "none" => PunktfunkEndReason::None,
            "local" => PunktfunkEndReason::Local,
            "game-exited" => PunktfunkEndReason::GameExited,
            "host-ended" => PunktfunkEndReason::HostEnded,
            "host-error" => PunktfunkEndReason::HostError,
            "lost" => PunktfunkEndReason::Lost,
            other => panic!("unknown reason {other}"),
        }
    }

    /// A byte reads back as its reason, and one a newer writer added reads as no verdict.
    /// Only a host failure and a lost link are an alarm.
    #[test]
    fn an_end_reason_reads_back_from_its_byte() {
        use PunktfunkEndReason as R;
        for (byte, reason, normal) in [
            (0, R::None, true),
            (1, R::Local, true),
            (2, R::GameExited, true),
            (3, R::HostEnded, true),
            (4, R::HostError, false),
            (5, R::Lost, false),
        ] {
            assert_eq!(reason as u8, byte);
            assert_eq!(R::from_u8(byte), reason);
            assert_eq!(reason.is_normal(), normal, "{reason:?}");
        }
        assert_eq!(R::from_u8(6), R::None);
    }

    /// Each class has the byte the vector gives it, and each class case gets its class.
    #[test]
    fn shared_class_vectors() {
        let file = vectors();
        let classes = file["classes"].as_object().expect("classes");
        let by_byte = |b: u64| {
            classes
                .iter()
                .find(|(_, v)| v.as_u64() == Some(b))
                .map(|(k, _)| k.as_str())
        };
        let all = [
            PunktfunkEndClass::Unknown,
            PunktfunkEndClass::Local,
            PunktfunkEndClass::GameExited,
            PunktfunkEndClass::HostEnded,
            PunktfunkEndClass::HostError,
            PunktfunkEndClass::Lost,
            PunktfunkEndClass::AccessExpired,
            PunktfunkEndClass::Rejected,
        ];
        assert_eq!(classes.len(), all.len());
        let name = |c: PunktfunkEndClass| by_byte(c as u64).expect("every class has a byte");
        for c in all {
            assert_eq!(classes[name(c)].as_u64(), Some(c as u64));
        }
        for case in file["class_cases"].as_array().expect("class_cases") {
            let id = case["name"].as_str().expect("name");
            let typed = case["reject"].as_str().map(|t| {
                RejectReason::from_token(t).unwrap_or_else(|| panic!("{id}: unknown token {t}"))
            });
            let got = end_class(reason(case["reason"].as_str().expect("reason")), typed);
            assert_eq!(name(got), case["expect"].as_str().expect("expect"), "{id}");
        }
    }

    /// Every class case from the host's close code alone, all a client without quinn has. No
    /// code gives "none" or "local": there is no close yet, or this client made it.
    #[test]
    fn shared_class_vectors_from_the_close_code() {
        let file = vectors();
        for case in file["class_cases"].as_array().expect("class_cases") {
            let id = case["name"].as_str().expect("name");
            let coarse = reason(case["reason"].as_str().expect("reason"));
            let code = match case["reject"].as_str() {
                Some(token) => Some(RejectReason::from_token(token).expect(id).close_code()),
                None => match coarse {
                    PunktfunkEndReason::GameExited => Some(crate::quic::APP_EXITED_CLOSE_CODE),
                    PunktfunkEndReason::HostEnded => Some(0),
                    PunktfunkEndReason::HostError => Some(1),
                    _ => None,
                },
            };
            let read = match coarse {
                PunktfunkEndReason::None | PunktfunkEndReason::Local => coarse,
                _ => PunktfunkEndReason::from_close_code(code),
            };
            let got = end_class(read, code.and_then(RejectReason::from_close_code));
            let want = &file["classes"][case["expect"].as_str().expect("expect")];
            assert_eq!(want.as_u64(), Some(got as u64), "{id}");
        }
    }

    /// A path too small for the stream is a lost link, which a redial heals.
    #[test]
    fn a_shrunk_path_s_code_is_a_lost_link() {
        let code = crate::quic::PATH_SHRANK_CLOSE_CODE;
        assert_eq!(
            PunktfunkEndReason::from_close_code(Some(code)),
            PunktfunkEndReason::Lost
        );
        assert_eq!(RejectReason::from_close_code(code), None);
    }

    /// Every redial case, on one new budget each, with the clock at the step's `at_ms`.
    #[test]
    fn shared_redial_vectors() {
        let t0 = Instant::now();
        let file = vectors();
        let cases = file["redial_cases"].as_array().expect("redial_cases");
        assert!(cases.iter().any(|c| c["abi"].as_bool() == Some(true)));
        for case in cases {
            let id = case["name"].as_str().expect("name");
            let mut r = Redial::default();
            for (i, s) in case["steps"].as_array().expect("steps").iter().enumerate() {
                let now = t0 + Duration::from_millis(s["at_ms"].as_u64().expect("at_ms"));
                match s["ev"].as_str().expect("ev") {
                    "streamed" => r.streamed(now),
                    "lost" => {
                        let got = r.next(now).map(|d| d.as_millis() as u64);
                        assert_eq!(got, s["want_ms"].as_u64(), "{id}: step {i}");
                    }
                    other => panic!("{id}: unknown event {other}"),
                }
            }
        }
    }
}
