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

/// The profile `side`'s call to host `fp_hex` names (`as`), as
/// `pf_client_core::sides::seat_profile` answers from what the side plays; NULL for none. Free
/// with `punktfunk_console_string_free`.
///
/// # Safety
/// `s` is live; `fp_hex` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_sides_seat_profile(
    s: *const PunktfunkSides,
    side: u32,
    fp_hex: *const c_char,
) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live and NULL-or-NUL-terminated per the contract.
        let (Some(s), Some(host)) = (unsafe { s.as_ref() }, unsafe { str_arg(fp_hex) }) else {
            return std::ptr::null_mut();
        };
        let inner = s.inner();
        let plays = inner.plays.get(&side_id(side));
        let plays = plays.map(|p| (p.fp_hex.as_str(), p.profile_id.as_deref()));
        let sides = inner.window.sides().count();
        pf_client_core::sides::seat_profile(sides, plays, host)
            .map_or(std::ptr::null_mut(), |id| out_string(id.to_owned()))
    })
}

/// The player numbers on `side`'s stream now, as a JSON array (NULL: as before), and what its
/// chrome shows of them: `{"tags": [tag], "lost": bool}`, each tag as [`tag`] writes it. With one
/// side it shows nothing. Free with `punktfunk_console_string_free`.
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
        let tags: Vec<_> = tags.iter().filter(|_| split).map(|&n| tag(n)).collect();
        let shown = serde_json::json!({"tags": tags, "lost": split && lost});
        out_string(shown.to_string())
    })
}

/// The held places a stream shows, from `held` as `[[number, seconds left]]`: each a [`tag`]
/// with `"alpha"`, the share of its ink a held tag keeps, and `"line"`, the card's sentence
/// with the time it still waits. Free with `punktfunk_console_string_free`.
///
/// # Safety
/// `held` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_sides_held(held: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: NULL-or-NUL-terminated per the contract.
        let text = unsafe { str_arg(held) };
        let held: Vec<(u8, u32)> = text
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default();
        let alpha = pf_console_ui::theme::CardState::Held.share(false);
        let shown: Vec<_> = (held.into_iter())
            .map(|(number, left)| {
                let mut tag = tag(number);
                tag["alpha"] = alpha.into();
                tag["line"] = pf_client_core::players::held_line(left).into();
                tag
            })
            .collect();
        out_string(serde_json::Value::from(shown).to_string())
    })
}

/// Player `number`'s tag as the console draws it: `{"number", "rgb", "dark"}`, the number's
/// colour and whether the number on it is in dark ink.
fn tag(number: u8) -> serde_json::Value {
    let fill = pf_console_ui::widgets::Tag::player(number).colour;
    let dark = pf_console_ui::theme::Frame::default().on(fill).r < 0.5;
    let rgb = pf_client_core::players::colour(number);
    serde_json::json!({"number": number, "rgb": rgb, "dark": dark})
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

/// The size a side's stream asks its host for (`pf_client_core::sides::stream::side_ask`).
/// A view of 0×0 is the mode itself.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkSideAsk {
    /// False: the size the stream has stands, and nothing is asked.
    pub asks: bool,
    pub width: u32,
    pub height: u32,
    pub view_width: u32,
    pub view_height: u32,
}

/// What a side's stream asks while it shows in `part_*` pixels: the part while the window is
/// `split` or the stream follows the window (`match_window`), the size it streams at alone
/// (`alone_*`) once the window is whole after a split sized it (`split_sized`), else nothing.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn punktfunk_sides_ask(
    split: bool,
    match_window: bool,
    split_sized: bool,
    part_width: u32,
    part_height: u32,
    alone_width: u32,
    alone_height: u32,
    render_scale: f64,
    max_dim: u32,
) -> PunktfunkSideAsk {
    let none = PunktfunkSideAsk {
        asks: false,
        width: 0,
        height: 0,
        view_width: 0,
        view_height: 0,
    };
    guard(none, || {
        let ask = pf_client_core::sides::stream::side_ask(
            split,
            match_window,
            split_sized,
            (part_width, part_height),
            (alone_width, alone_height),
            render_scale,
            max_dim,
        );
        let Some(((width, height), view)) = ask else {
            return none;
        };
        let (view_width, view_height) = view.unwrap_or((0, 0));
        PunktfunkSideAsk {
            asks: true,
            width,
            height,
            view_width,
            view_height,
        }
    })
}

/// Which side keeps the microphone (`pf_client_core::sides::stream::mic_taker`): bit `i` of
/// `was` and `now` says side `i`'s microphone was open last time and is open now, for `count`
/// sides in the board's order. -1: none opened, and every open one stays.
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_sides_mic_taker(was: u32, now: u32, count: u32) -> i32 {
    guard(-1, || {
        let open: Vec<(bool, bool)> = (0..count.min(32))
            .map(|i| (was >> i & 1 == 1, now >> i & 1 == 1))
            .collect();
        pf_client_core::sides::stream::mic_taker(&open).map_or(-1, |i| i as i32)
    })
}

/// A side's stereo gains, each `0.0..=1.0`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkLeanGains {
    pub left: f32,
    pub right: f32,
}

/// The gains that lean a side's sound toward its part of a `width`-wide window: the part starts
/// at `part_x` and is `part_width` wide (`side_lean`, then `lean_gains`). A part across the whole
/// width plays both channels whole.
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_sides_lean_gains(
    part_x: u32,
    part_width: u32,
    width: u32,
) -> PunktfunkLeanGains {
    use pf_client_core::sides::stream::{lean_gains, side_lean};
    let whole = PunktfunkLeanGains {
        left: 1.0,
        right: 1.0,
    };
    guard(whole, || {
        let part = pf_client_core::sides::Rect {
            x: part_x,
            y: 0,
            w: part_width,
            h: 0,
        };
        let [left, right] = lean_gains(side_lean(part, width));
        PunktfunkLeanGains { left, right }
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
            app_id: None,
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

    /// A split side names the profile it plays as to its own host only; one side names none.
    #[test]
    fn a_side_names_its_seat_profile_while_split() {
        let s = punktfunk_sides_new(true);
        let named = |side: u32, fp: &std::ffi::CStr| {
            // SAFETY: a live handle and a NUL-terminated literal.
            let raw = unsafe { punktfunk_sides_seat_profile(s, side, fp.as_ptr()) };
            (!raw.is_null()).then(|| take_text(raw))
        };
        // SAFETY: a live handle and NUL-terminated literals; freed once at the end.
        unsafe {
            let plays = c"{\"host\":\"Den\",\"fp_hex\":\"aa\",\"profile_id\":\"kid\"}";
            punktfunk_sides_plays(s, 0, plays.as_ptr());
            assert_eq!(named(0, c"aa"), None, "one side names none");
            take(punktfunk_sides_step(s, c"{\"event\":\"open\"}".as_ptr()));
            assert_eq!(named(0, c"aa").as_deref(), Some("kid"));
            assert_eq!(named(0, c"bb"), None, "another host");
            assert_eq!(named(1, c"aa"), None, "a side that plays nothing");
            punktfunk_sides_free(s);
        }
    }

    /// The text a call answered, freed.
    fn take_text(raw: *mut c_char) -> String {
        // SAFETY: a NUL-terminated string from this crate, freed once.
        let text = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
        // SAFETY: as above, and not used again.
        unsafe { crate::console::punktfunk_console_string_free(raw) };
        text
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
            let red = pf_client_core::players::colour(2);
            let two = serde_json::json!([{"number": 2, "rgb": red, "dark": true}]);
            assert_eq!(shown["tags"], two);
            let lost = take(punktfunk_sides_players(s, 1, c"[]".as_ptr()));
            assert_eq!(lost, serde_json::json!({"tags": [], "lost": true}));
            punktfunk_sides_free(s);
        }
    }

    /// The size and microphone rules answer over C as they do in Rust.
    /// A side leans toward its half; one side across the window plays both channels whole.
    #[test]
    fn a_side_leans_over_c() {
        let left = punktfunk_sides_lean_gains(0, 960, 1920);
        assert_eq!((left.left, left.right), (1.0, 0.5));
        let right = punktfunk_sides_lean_gains(960, 960, 1920);
        assert_eq!((right.left, right.right), (0.5, 1.0));
        let whole = punktfunk_sides_lean_gains(0, 1920, 1920);
        assert_eq!((whole.left, whole.right), (1.0, 1.0));
    }

    #[test]
    fn a_side_asks_and_takes_the_microphone_over_c() {
        let split = punktfunk_sides_ask(true, false, false, 960, 1080, 1920, 1080, 2.0, 8192);
        let got = (split.asks, split.width, split.height);
        assert_eq!(got, (true, 1920, 2160));
        assert_eq!((split.view_width, split.view_height), (960, 1080));
        let whole = punktfunk_sides_ask(false, false, true, 1920, 1080, 1280, 720, 1.0, 8192);
        let got = (whole.asks, whole.width, whole.height, whole.view_width);
        assert_eq!(got, (true, 1280, 720, 0));
        assert!(!punktfunk_sides_ask(false, false, false, 960, 1080, 1920, 1080, 1.0, 8192).asks);
        assert_eq!(
            punktfunk_sides_mic_taker(0b01, 0b11, 2),
            1,
            "the second side opens"
        );
        assert_eq!(
            punktfunk_sides_mic_taker(0b01, 0b01, 2),
            -1,
            "nothing opens"
        );
    }

    /// A held place shows its tag, dimmed, and the time it still waits in the card's words.
    #[test]
    fn a_held_place_shows_its_dimmed_tag_and_time() {
        // SAFETY: a NUL-terminated literal.
        let held = take(unsafe { punktfunk_sides_held(c"[[2, 272]]".as_ptr()) });
        assert_eq!(held[0]["number"], 2);
        assert_eq!(held[0]["rgb"], tag(2)["rgb"]);
        let quiet = pf_console_ui::theme::CardState::Held.share(false);
        assert_eq!(held[0]["alpha"].as_f64(), Some(f64::from(quiet)));
        let line = pf_l10n::console::console_pad_held("4:32".to_owned());
        assert_eq!(held[0]["line"], line);
        // SAFETY: NULL is allowed.
        let none = take(unsafe { punktfunk_sides_held(std::ptr::null()) });
        assert_eq!(none, serde_json::json!([]));
    }

    /// A tag carries its number's colour, and dark ink only on a light colour.
    #[test]
    fn a_tag_carries_its_colour_and_ink() {
        let inks: Vec<bool> = (1..=8).map(|n| tag(n)["dark"].as_bool().unwrap()).collect();
        let light = |n: u8| {
            let [r, g, b] = pf_client_core::players::colour(n).map(|v| f32::from(v) / 255.0);
            0.2126 * r + 0.7152 * g + 0.0722 * b > 0.55
        };
        assert_eq!(inks, (1..=8).map(light).collect::<Vec<_>>());
        assert_eq!(
            tag(3)["rgb"],
            serde_json::json!(pf_client_core::players::colour(3))
        );
    }

    #[test]
    fn words_are_the_consoles() {
        let words = take(punktfunk_sides_words());
        assert_eq!(words["title"], pf_l10n::console::console_map_title());
    }
}
