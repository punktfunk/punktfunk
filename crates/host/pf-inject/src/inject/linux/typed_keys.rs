//! What a compositor's keymap types on each key, for [`crate::InputInjector::typed_keys`], and
//! the keys that type a character.

use xkbcommon::xkb;

/// xkb keycodes are evdev + 8.
pub(crate) const XKB_OFFSET: u32 = 8;

/// The text of the keymap a compositor sent as `size` bytes behind `fd`. Read, not mapped: a file
/// the compositor shrinks under a mapping would fault this thread. From offset 0, whatever the
/// descriptor's own position is.
pub(crate) fn keymap_text(fd: std::os::fd::OwnedFd, size: u32) -> Option<String> {
    use std::os::unix::fs::FileExt as _;
    let mut text = vec![0; size as usize];
    std::fs::File::from(fd).read_exact_at(&mut text, 0).ok()?;
    // The file ends in a NUL the size counts.
    let text = String::from_utf8_lossy(&text);
    Some(text.trim_end_matches('\0').to_owned())
}

/// The keymap of `text`. `None` when it doesn't compile.
pub(crate) fn compile(text: &str) -> Option<xkb::Keymap> {
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let format = xkb::KEYMAP_FORMAT_TEXT_V1;
    xkb::Keymap::new_from_string(&ctx, text.to_owned(), format, xkb::KEYMAP_COMPILE_NO_FLAGS)
}

/// The keymap a compositor sent as `size` bytes behind `fd`. `None` when it can't be read or
/// compiled.
pub(crate) fn read_keymap(fd: std::os::fd::OwnedFd, size: u32) -> Option<xkb::Keymap> {
    compile(&keymap_text(fd, size)?)
}

/// What each typing key, by its US position, types unshifted in `layout`. A dead key types
/// nothing by itself.
pub(crate) fn typed_keys(keymap: &xkb::Keymap, layout: u32) -> Vec<(u8, char)> {
    let types = |vk: u8| {
        let evdev = crate::keymap::vk_to_evdev(vk)?;
        let key = xkb::Keycode::new(u32::from(evdev) + XKB_OFFSET);
        let sym = keymap.key_get_syms_by_level(key, layout, 0).first()?;
        let c = char::from_u32(xkb::keysym_to_utf32(*sym)).filter(|c| *c != '\0')?;
        Some((vk, c))
    };
    crate::keymap::typing_vks().filter_map(types).collect()
}

/// The keysym that types `cp`. `None` for a control character (Enter and Tab ride the VK path).
pub(crate) fn text_keysym(cp: u32) -> Option<u32> {
    char::from_u32(cp).filter(|c| !c.is_control())?;
    let sym = xkb::utf32_to_keysym(cp).raw();
    (sym != xkb::keysyms::KEY_NoSymbol).then_some(sym)
}

/// The keys a layout or its options may make a level chooser, as evdev codes: Left Shift,
/// Right Alt, Right Ctrl, Left Alt, both Meta keys, Menu, Caps Lock and the 102nd key.
pub(crate) const LEVEL_KEYS: [u16; 9] = [42, 100, 97, 56, 125, 126, 127, 58, 86];

/// The [`LEVEL_KEYS`] that set the modifiers `need` in `layout`, none for an empty mask. `None`
/// when no key sets one of them.
pub(crate) fn keys_for_mask(keymap: &xkb::Keymap, layout: u32, mut need: u32) -> Option<Vec<u16>> {
    let mut keys = Vec::new();
    for key in LEVEL_KEYS {
        if need == 0 {
            break;
        }
        // What this key alone does to a fresh state: a plain modifier key depresses its
        // modifiers and latches or locks nothing.
        let mut state = xkb::State::new(keymap);
        state.update_mask(0, 0, 0, 0, 0, layout);
        let code = xkb::Keycode::new(u32::from(key) + XKB_OFFSET);
        state.update_key(code, xkb::KeyDirection::Down);
        let down = state.serialize_mods(xkb::STATE_MODS_DEPRESSED);
        let kept = state.serialize_mods(xkb::STATE_MODS_LATCHED | xkb::STATE_MODS_LOCKED);
        if down != 0 && down & !need == 0 && kept == 0 {
            keys.push(key);
            need &= !down;
        }
    }
    (need == 0).then_some(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_is_looked_up_in_the_layout_in_force() {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        let Some(map) =
            xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", "us,de,fr", "", None, flags)
        else {
            eprintln!("no xkb data on this box — skipped");
            return;
        };
        let place = |layout, vk| crate::keymap::key_by_character(vk, &typed_keys(&map, layout));
        let (z, y, a, q, one) = (0x5A, 0x59, 0x41, 0x51, 0x31);
        assert_eq!([place(0, z), place(0, a)], [z, a], "us");
        assert_eq!([place(1, z), place(1, y), place(1, a)], [y, z, a], "de");
        assert_eq!([place(2, a), place(2, q), place(2, one)], [q, a, one], "fr");
    }
}
