//! A window's sides as Swift holds them: one `PunktfunkSides` per window, over
//! `pf_client_core::sides::board`. An event goes in as JSON and the board comes out as JSON, as
//! the player numbers do (`punktfunk_players_step`). The window's consoles read the same handle
//! (`punktfunk_console_set_sides` and the map's calls in `console.rs`).
//!
//! Every call runs on the main thread, as the window's views do.

use crate::console::{guard, lock, out_string, str_arg};
use pf_client_core::sides::board::{Board, Window};
use pf_client_core::sides::SideId;
use pf_console_ui::{Plays, Roster};
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::c_char;
use std::sync::Mutex;
use std::time::Instant;

/// One window's sides. Opaque to C.
pub struct PunktfunkSides {
    inner: Mutex<Inner>,
}

pub(crate) struct Inner {
    pub(crate) window: Window,
    /// What each side streams; a side missing here shows its console.
    pub(crate) plays: HashMap<SideId, Plays>,
    rosters: HashMap<SideId, Roster>,
}

impl PunktfunkSides {
    pub(crate) fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        lock(&self.inner)
    }
}

impl Inner {
    /// What a side plays, as the consoles' map and board name it.
    pub(crate) fn plays(&self) -> impl Fn(SideId) -> Option<Plays> + '_ {
        |side| self.plays.get(&side).cloned()
    }

    /// A board's closed side leaves with what it played.
    pub(crate) fn forget_closed(&mut self, board: &Board) {
        if let Some(side) = board.closed {
            self.plays.remove(&side);
            self.rosters.remove(&side);
        }
    }
}

/// How many sides the device offers. Apple is one platform with one side; a Mac offers the
/// desktop's sides, which only the device knows, as with quitting.
fn limit(mac: bool) -> usize {
    let platform = if mac {
        pf_console_ui::Platform::Desktop
    } else {
        pf_console_ui::Platform::Apple
    };
    platform.sides(usize::MAX)
}

/// A window's sides: one, with the keyboard on it. `mac` is whether this device is a Mac.
/// Free with `punktfunk_sides_free`.
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_sides_new(mac: bool) -> *mut PunktfunkSides {
    Box::into_raw(Box::new(PunktfunkSides {
        inner: Mutex::new(Inner {
            window: Window::new(limit(mac)),
            plays: HashMap::new(),
            rosters: HashMap::new(),
        }),
    }))
}

/// # Safety
/// `s` is NULL or from `punktfunk_sides_new`, freed once, and no console call holds it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_sides_free(s: *mut PunktfunkSides) {
    if !s.is_null() {
        // SAFETY: from `Box::into_raw` in `punktfunk_sides_new`, freed once, per the contract.
        drop(unsafe { Box::from_raw(s) });
    }
}

/// One event into the window's sides, as a JSON object; the board back, as JSON
/// (`pf_client_core::sides::board` names both). NULL is the time passing. Free with
/// `punktfunk_console_string_free`.
///
/// # Safety
/// `s` is live; `event` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_sides_step(
    s: *const PunktfunkSides,
    event: *const c_char,
) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live and NULL-or-NUL-terminated per the contract.
        let (Some(s), event) = (unsafe { s.as_ref() }, unsafe { str_arg(event) }) else {
            return std::ptr::null_mut();
        };
        let mut inner = s.inner();
        let text = inner
            .window
            .step_json(event.unwrap_or(r#"{"event":"tick"}"#));
        if let Ok(board) = serde_json::from_str::<Board>(&text) {
            inner.forget_closed(&board);
        }
        out_string(text)
    })
}

/// What `side` streams, as `{"host", "game", "profile", "fp_hex", "profile_id"}`; NULL when it
/// shows its console. The consoles read it at their next `punktfunk_console_set_sides`.
///
/// # Safety
/// `s` is live; `plays` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_sides_plays(
    s: *const PunktfunkSides,
    side: u32,
    plays: *const c_char,
) {
    guard((), || {
        // SAFETY: live and NULL-or-NUL-terminated per the contract.
        let (Some(s), text) = (unsafe { s.as_ref() }, unsafe { str_arg(plays) }) else {
            return;
        };
        let side = side_id(side);
        let mut inner = s.inner();
        match text.and_then(|t| serde_json::from_str::<PlaysIn>(t).ok()) {
            Some(p) => {
                inner.plays.insert(side, p.into());
            }
            None => {
                inner.plays.remove(&side);
            }
        }
    })
}

/// The player numbers on `side`'s stream now, as a JSON array (NULL: as before), and what its
/// chrome shows of them: `{"tags": [n], "lost": bool}`. With one side it shows nothing. Free with
/// `punktfunk_console_string_free`.
///
/// # Safety
/// `s` is live; `numbers` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_sides_players(
    s: *const PunktfunkSides,
    side: u32,
    numbers: *const c_char,
) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live and NULL-or-NUL-terminated per the contract.
        let (Some(s), text) = (unsafe { s.as_ref() }, unsafe { str_arg(numbers) }) else {
            return std::ptr::null_mut();
        };
        let mut inner = s.inner();
        let split = inner.window.sides().count() > 1;
        let roster = inner.rosters.entry(side_id(side)).or_default();
        let now = Instant::now();
        if let Some(numbers) = text.and_then(|t| serde_json::from_str::<Vec<u8>>(t).ok()) {
            roster.set(&numbers, now);
        }
        let (tags, _, lost) = roster.shown(now);
        let shown = serde_json::json!({
            "tags": if split { tags } else { &[] },
            "lost": split && lost,
        });
        out_string(shown.to_string())
    })
}

/// The map's words that Swift shows itself, in the console's language:
/// `{"title", "lost_title", "lost_body"}`. Free with `punktfunk_console_string_free`.
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_sides_words() -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        use pf_l10n::console as c;
        let words = serde_json::json!({
            "title": c::console_map_title(),
            "lost_title": c::console_side_no_controller_title(),
            "lost_body": c::console_side_no_controller_body(),
        });
        out_string(words.to_string())
    })
}

/// A side's id as the board writes it.
pub(crate) fn side_id(raw: u32) -> SideId {
    serde_json::from_value(raw.into()).unwrap_or(SideId::FIRST)
}

#[derive(Deserialize)]
struct PlaysIn {
    host: String,
    #[serde(default)]
    game: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    fp_hex: String,
    #[serde(default)]
    profile_id: Option<String>,
}

impl From<PlaysIn> for Plays {
    fn from(p: PlaysIn) -> Plays {
        Plays {
            host: p.host,
            game: p.game,
            profile: p.profile,
            fp_hex: p.fp_hex,
            profile_id: p.profile_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    /// The string a call answered, freed.
    pub(crate) fn take(raw: *mut c_char) -> serde_json::Value {
        assert!(!raw.is_null());
        // SAFETY: a NUL-terminated string from this crate, freed once.
        let text = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
        // SAFETY: as above, and not used again.
        unsafe { crate::console::punktfunk_console_string_free(raw) };
        serde_json::from_str(&text).unwrap()
    }

    /// A Mac offers the desktop's sides; every other Apple device one.
    #[test]
    fn only_a_mac_offers_more_than_one_side() {
        assert_eq!(limit(true), 4);
        assert_eq!(limit(false), 1);
    }

    /// The board comes back for an event and for NULL; a closed side forgets what it played.
    #[test]
    fn step_answers_the_board() {
        let s = punktfunk_sides_new(true);
        // SAFETY: a live handle and NUL-terminated literals; freed once at the end.
        unsafe {
            take(punktfunk_sides_step(
                s,
                c"{\"event\":\"size\",\"w\":800,\"h\":600}".as_ptr(),
            ));
            let open = take(punktfunk_sides_step(s, c"{\"event\":\"open\"}".as_ptr()));
            assert_eq!(open["opened"]["side"], 1);
            assert_eq!(
                open["sides"][1]["rect"],
                serde_json::json!([400, 0, 400, 600])
            );
            punktfunk_sides_plays(s, 1, c"{\"host\":\"Den\",\"fp_hex\":\"aa\"}".as_ptr());
            assert!((*s).inner().plays.contains_key(&side_id(1)));
            let tick = take(punktfunk_sides_step(s, std::ptr::null()));
            assert_eq!(tick["sides"].as_array().unwrap().len(), 2);
            take(punktfunk_sides_step(
                s,
                c"{\"event\":\"close\",\"side\":1}".as_ptr(),
            ));
            assert!((*s).inner().plays.is_empty());
            punktfunk_sides_free(s);
        }
    }

    /// One side shows no players; a split shows a change, then the loss of the last one.
    #[test]
    fn players_show_only_while_split() {
        let s = punktfunk_sides_new(true);
        // SAFETY: a live handle and NUL-terminated literals; freed once at the end.
        unsafe {
            let alone = take(punktfunk_sides_players(s, 0, c"[1]".as_ptr()));
            assert_eq!(alone, serde_json::json!({"tags": [], "lost": false}));
            take(punktfunk_sides_step(s, c"{\"event\":\"open\"}".as_ptr()));
            take(punktfunk_sides_players(s, 1, c"[2]".as_ptr()));
            let shown = take(punktfunk_sides_players(s, 1, std::ptr::null()));
            assert_eq!(shown["tags"], serde_json::json!([2]));
            let lost = take(punktfunk_sides_players(s, 1, c"[]".as_ptr()));
            assert_eq!(lost, serde_json::json!({"tags": [], "lost": true}));
            punktfunk_sides_free(s);
        }
    }

    #[test]
    fn words_are_the_consoles() {
        let words = take(punktfunk_sides_words());
        assert_eq!(words["title"], pf_l10n::console::console_map_title());
    }
}
