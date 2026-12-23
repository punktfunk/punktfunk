//! What a compositor's keymap types on each key, for [`crate::InputInjector::typed_keys`].

use xkbcommon::xkb;

/// xkb keycodes are evdev + 8.
const XKB_OFFSET: u32 = 8;

/// The keymap a compositor sent as `size` bytes behind `fd`. `None` when it can't be read or
/// compiled. Read, not mapped: a file the compositor shrinks under a mapping would fault this
/// thread. From offset 0, whatever the descriptor's own position is.
pub(crate) fn read_keymap(fd: std::os::fd::OwnedFd, size: u32) -> Option<xkb::Keymap> {
    use std::os::unix::fs::FileExt as _;
    let mut text = vec![0; size as usize];
    std::fs::File::from(fd).read_exact_at(&mut text, 0).ok()?;
    // The file ends in a NUL the size counts.
    let text = String::from_utf8_lossy(&text);
    let text = text.trim_end_matches('\0').to_owned();
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let format = xkb::KEYMAP_FORMAT_TEXT_V1;
    xkb::Keymap::new_from_string(&ctx, text, format, xkb::KEYMAP_COMPILE_NO_FLAGS)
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
