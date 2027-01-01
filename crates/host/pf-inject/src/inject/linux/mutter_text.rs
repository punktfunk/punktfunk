//! Committed text on GNOME, whose EIS server only presses keys.
//!
//! From 50.1 Mutter's RemoteDesktop session takes a keymap (`SetKeymap`). A character the layout
//! lacks goes onto a spare key in a copy of the desktop's own keymap, and is typed by pressing
//! that key. Mutter replaces its EIS keyboard on every change, so [`crate::libei`] waits for the
//! keyboard that carries the keymap it asked for. An empty `SetKeymap` gives the keyboard back to
//! the desktop's own setting.
//!
//! Mutter keeps a keymap whose process died. Ours names itself ([`NAME`]), so the next session
//! knows it and gives the keyboard back.

use anyhow::{Context as _, Result};
use ashpd::zbus;
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::OnceLock;
use std::time::Duration;
use xkbcommon::xkb;
use zbus::zvariant::{Fd, OwnedObjectPath, Value};

use crate::typed_keys::{compile, keys_for_mask, text_keysym, XKB_OFFSET};

/// What the symbols section of our keymap is called, before its serial.
const NAME: &str = "punktfunk-text-";

/// The highest xkb keycode an X11 client gets a key for.
const LAST_KEY: u32 = 255;

const REMOTE_DESKTOP: &str = "org.gnome.Mutter.RemoteDesktop";

/// A character and the evdev key that types it.
pub(crate) type Bind = (char, u16);

/// Whether this desktop's Mutter takes a keymap. Asked once: a new gnome-shell comes with a new
/// login, and so a new host process. No answer counts as no, and is asked again.
pub(crate) fn supported() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    if let Some(&answer) = ANSWER.get() {
        return answer;
    }
    let ask = || {
        let rt = pf_portal::portal_runtime().map_err(anyhow::Error::msg)?;
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), takes_keymap()).await? })
    };
    // A thread of its own: the caller may be a runtime's worker, where nothing may block on one.
    let answer = std::thread::scope(|s| s.spawn(ask).join());
    match answer {
        Ok(Ok(answer)) => *ANSWER.get_or_init(|| answer),
        Ok(Err(e)) => {
            tracing::debug!(error = %format!("{e:#}"), "couldn't ask Mutter for SetKeymap");
            false
        }
        Err(_) => false,
    }
}

/// Reads the methods of a session that is never started and goes with its connection.
async fn takes_keymap() -> Result<bool> {
    let conn = pf_portal::session_bus().await?;
    let path = "/org/gnome/Mutter/RemoteDesktop";
    let manager = zbus::Proxy::new(&conn, REMOTE_DESKTOP, path, REMOTE_DESKTOP).await?;
    let session: OwnedObjectPath = manager.call("CreateSession", &()).await?;
    let interface = format!("{REMOTE_DESKTOP}.Session");
    let session = zbus::Proxy::new(&conn, REMOTE_DESKTOP, session, interface).await?;
    Ok(session.introspect().await?.contains("\"SetKeymap\""))
}

/// Gives the keyboard back to the desktop's own setting.
pub(crate) async fn reset(session: &zbus::Proxy<'static>) -> zbus::Result<()> {
    let options: HashMap<&str, Value> = HashMap::new();
    session.call_method("SetKeymap", &(options,)).await?;
    Ok(())
}

/// Makes `text` the desktop's keymap, on its `layout`.
pub(crate) async fn set(session: &zbus::Proxy<'static>, text: &str, layout: u32) -> Result<()> {
    use rustix::fs::{memfd_create, MemfdFlags};
    // Mutter seals the file itself. gnome-shell 50.1 crashes on one that can't be sealed.
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
    let fd = memfd_create("punktfunk-keymap", flags).context("create the keymap file")?;
    let mut file = std::fs::File::from(fd);
    // Mutter reads it as a C string and adds no NUL.
    file.write_all(text.as_bytes())?;
    file.write_all(b"\0")?;
    let xkb = 0u32;
    let text_v1 = 1u32;
    let options = HashMap::from([
        ("keymap-type", Value::from(xkb)),
        ("xkb-keymap-format", Value::from(text_v1)),
        ("xkb-keymap", Value::from(Fd::from(&file))),
        ("xkb-keymap-layout-index", Value::from(layout)),
    ]);
    session.call_method("SetKeymap", &(options,)).await?;
    Ok(())
}

/// The serial of our keymap `text`. `None` for a keymap of the desktop's.
pub(crate) fn serial_of(text: &str) -> Option<u32> {
    let (_, rest) = text.split_once(&format!("xkb_symbols \"{NAME}"))?;
    rest.split_once('"')?.0.parse().ok()
}

/// The keys, by evdev code, that type nothing in any layout of `keymap`.
pub(crate) fn spare_keys(keymap: &xkb::Keymap) -> Vec<u16> {
    let types_nothing = |code: u32| {
        let key = xkb::Keycode::new(code);
        // The keymap's text names keys, and Xwayland takes no longer names than its own.
        keymap.key_get_name(key).is_some()
            && (0..keymap.num_layouts_for_key(key)).all(|layout| {
                (0..keymap.num_levels_for_key(key, layout))
                    .all(|level| keymap.key_get_syms_by_level(key, layout, level).is_empty())
            })
    };
    let first = keymap.min_keycode().raw().max(XKB_OFFSET + 1);
    let last = keymap.max_keycode().raw().min(LAST_KEY);
    (first..=last)
        .filter(|&code| types_nothing(code))
        .map(|code| (code - XKB_OFFSET) as u16)
        .collect()
}

/// The desktop's keymap `text` as our keymap `serial`, with `binds` on their keys. Both levels of
/// such a key hold the character, so neither Shift nor Caps Lock changes it.
pub(crate) fn with_binds(text: &str, serial: u32, binds: &[Bind]) -> Option<String> {
    use std::fmt::Write as _;
    let base = compile(text)?;
    let mut keys = String::new();
    for &(c, key) in binds {
        let name = base.key_get_name(xkb::Keycode::new(u32::from(key) + XKB_OFFSET))?;
        let sym = format!("U{:04X}", u32::from(c));
        let _ = writeln!(
            keys,
            "\tkey <{name}> {{ type= \"ALPHABETIC\", [ {sym}, {sym} ] }};"
        );
    }
    let (head, symbols) = text.split_once("xkb_symbols \"")?;
    let (_, symbols) = symbols.split_once('"')?;
    // The symbols are the last section: its end is the last but one `};`.
    let (map, _) = symbols
        .trim_end_matches(['\0', '\n', ' '])
        .rsplit_once("};")?;
    let (symbols, _) = map.rsplit_once("};")?;
    Some(format!(
        "{head}xkb_symbols \"{NAME}{serial}\"{symbols}{keys}}};\n\n}};\n"
    ))
}

/// The key that types `c` in `layout` by itself, with the modifier keys its level needs.
pub(crate) fn own_key(keymap: &xkb::Keymap, layout: u32, c: char) -> Option<(u16, Vec<u16>)> {
    let sym = text_keysym(u32::from(c))?;
    let first = keymap.min_keycode().raw().max(XKB_OFFSET + 1);
    let last = keymap.max_keycode().raw().min(LAST_KEY);
    (first..=last).find_map(|code| {
        let key = xkb::Keycode::new(code);
        (0..keymap.num_levels_for_key(key, layout)).find_map(|level| {
            let syms = keymap.key_get_syms_by_level(key, layout, level);
            if !matches!(syms, [one] if one.raw() == sym) {
                return None;
            }
            let mut masks = [0; 4];
            let ways = keymap.key_get_mods_for_level(key, layout, level, &mut masks);
            let held = (masks.iter().take(ways)).find_map(|&m| keys_for_mask(keymap, layout, m))?;
            Some(((code - XKB_OFFSET) as u16, held))
        })
    })
}

/// `bound` with `wanted` added, each on a key of `spare`. With no key left, the character typed
/// longest ago gives up its own; `true` when one did. `bound` is ordered by last use.
pub(crate) fn add_binds(bound: &[Bind], wanted: &[char], spare: &[u16]) -> (Vec<Bind>, bool) {
    let mut binds: Vec<Bind> = bound.to_vec();
    let mut took = false;
    // As many as fit: a longer text comes back for the rest once these are typed.
    for &c in wanted.iter().take(spare.len()) {
        if binds.iter().any(|(b, _)| *b == c) {
            continue;
        }
        let free = spare.iter().find(|k| !binds.iter().any(|(_, b)| b == *k));
        let key = match free {
            Some(&key) => key,
            None => {
                let oldest = binds.iter().position(|(b, _)| !wanted.contains(b));
                let Some(oldest) = oldest else { break };
                took = true;
                binds.remove(oldest).1
            }
        };
        binds.push((c, key));
    }
    (binds, took)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop keymap as Mutter's EIS server sends it.
    fn desktop(layouts: &str, variants: &str) -> String {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        let keymap =
            xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", layouts, variants, None, flags);
        keymap.unwrap().get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
    }

    /// What `key` types with `mods` depressed, in `layout`.
    fn typed(keymap: &xkb::Keymap, key: u16, mods: &[&str], layout: u32) -> String {
        let mut state = xkb::State::new(keymap);
        let mask = |name: &&str| 1 << keymap.mod_get_index(*name);
        state.update_mask(mods.iter().map(mask).sum(), 0, 0, 0, 0, layout);
        state.key_get_utf8(xkb::Keycode::new(u32::from(key) + XKB_OFFSET))
    }

    /// Each bound character comes out as itself under Shift and Caps Lock, in every layout, and
    /// every other key keeps what it typed.
    #[test]
    fn a_spare_key_types_its_character_under_any_modifier() {
        for layouts in ["us", "de", "fr", "ara", "th", "us,ru", "gb,gr,il,ara"] {
            let text = desktop(layouts, "");
            let own = compile(&text).unwrap();
            let spare = spare_keys(&own);
            assert!(spare.len() >= 10, "{layouts}: {} spare keys", spare.len());
            let wanted: Vec<char> = "éÉß你😀œ".chars().collect();
            let (binds, took) = add_binds(&[], &wanted, &spare);
            assert!(!took);
            let ours = with_binds(&text, 7, &binds).unwrap();
            assert_eq!((serial_of(&text), serial_of(&ours)), (None, Some(7)));
            let keymap = compile(&ours).unwrap();
            // Mutter sends our keymap back in its own words.
            let sent = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
            assert_eq!(serial_of(&sent), Some(7));
            for layout in 0..own.num_layouts() {
                for &(c, key) in &binds {
                    for mods in [&[][..], &["Shift"], &["Lock"], &["Shift", "Lock"]] {
                        let got = typed(&keymap, key, mods, layout);
                        assert_eq!(got, c.to_string(), "{layouts} {layout} {mods:?}");
                    }
                }
                for key in (1..=247).filter(|k| !binds.iter().any(|(_, b)| b == k)) {
                    for mods in [&[][..], &["Shift"], &["Mod5"]] {
                        let (new, old) = (&keymap, &own);
                        let new = typed(new, key, mods, layout);
                        assert_eq!(new, typed(old, key, mods, layout), "{layouts} key {key}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_character_of_the_layout_keeps_its_own_key() {
        let us = compile(&desktop("us", "")).unwrap();
        assert_eq!(own_key(&us, 0, 'a'), Some((30, vec![])));
        assert_eq!(own_key(&us, 0, 'A'), Some((30, vec![42])));
        assert_eq!(own_key(&us, 0, ' '), Some((57, vec![])));
        assert_eq!(own_key(&us, 0, 'é'), None);
        let de_ru = compile(&desktop("de,ru", "")).unwrap();
        assert_eq!(own_key(&de_ru, 0, '@'), Some((16, vec![100])));
        assert_eq!(own_key(&de_ru, 0, 'ж'), None);
        assert_eq!(own_key(&de_ru, 1, 'ж'), Some((39, vec![])));
    }

    #[test]
    fn a_full_keymap_gives_up_the_character_typed_longest_ago() {
        let bound = [('é', 1), ('ü', 2)];
        assert_eq!(
            add_binds(&bound, &['ü', 'ñ'], &[1, 2]),
            (vec![('ü', 2), ('ñ', 1)], true)
        );
        // More than fit: the first ones, and the caller comes back for the rest.
        let (binds, _) = add_binds(&bound, &['a', 'b', 'c'], &[1, 2]);
        assert_eq!(binds, [('a', 1), ('b', 2)]);
        assert_eq!(add_binds(&[], &['a'], &[]), (vec![], false));
    }
}
