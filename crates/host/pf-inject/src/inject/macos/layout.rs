//! The active keyboard layout, read for what a key code can't say: which of `kVK_ANSI_Grave`
//! and `kVK_ISO_Section` it puts left of Z ([`iso_left_of_z`]), what each key types
//! ([`typed_keys`]), and which key types a character ([`stroke`]).

use crate::cgevent_plan::{is_iso_key, mac_key, on_layout, Stroke, KVK_GRAVE};
use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long [`on_main`] waits for the main thread, whose loop answers in under a
/// millisecond unless a display change blocks it.
const MAIN_ANSWER: Duration = Duration::from_millis(100);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    fn TISCopyCurrentKeyboardInputSource() -> Option<NonNull<CFType>>;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> Option<NonNull<CFType>>;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        max: usize,
        len: *mut usize,
        out: *mut u16,
    ) -> i32;
}

/// Whether the active layout has its ISO key, the one left of Z, on `kVK_ANSI_Grave`
/// ([`crate::cgevent_plan::is_iso_key`]). With no answer the last one stands.
pub(crate) fn iso_left_of_z() -> bool {
    static LAST: AtomicBool = AtomicBool::new(false);
    if let Some(iso) = on_main(|| Some(active()?.iso())) {
        LAST.store(iso, Ordering::Relaxed);
    }
    LAST.load(Ordering::Relaxed)
}

/// What each typing key, by its US position, types unshifted under the active layout.
pub(crate) fn typed_keys() -> Vec<(u8, char)> {
    on_main(|| Some(active()?.typed_keys())).unwrap_or_default()
}

/// The key that types `c` under the active layout. `None` for a character no single key types,
/// and while an input method is active: it would take the key as its own spelling, and it has no
/// key data to look `c` up in.
pub(crate) fn stroke(c: char) -> Option<Stroke> {
    on_main(move || {
        // SAFETY: called on the main thread. A Copy function answers a retained object or null.
        let source = unsafe { CFRetained::from_raw(TISCopyCurrentKeyboardInputSource()?) };
        Layout::of(&source)?.stroke(c)
    })
}

/// Ask on the main thread, the only one Text Input Sources answers on. `None` with no answer in
/// [`MAIN_ANSWER`].
fn on_main<T: Send + 'static>(ask: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let (answer, heard) = std::sync::mpsc::channel();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let _ = answer.send(ask());
    });
    heard.recv_timeout(MAIN_ANSWER).ok().flatten()
}

/// The active layout. Main thread only.
fn active() -> Option<Layout> {
    // SAFETY: called on the main thread. A Copy function answers a retained object or null.
    let source = unsafe { CFRetained::from_raw(TISCopyCurrentKeyboardLayoutInputSource()?) };
    Layout::of(&source)
}

/// Every stroke of the typing area, the fewest modifiers first, then those of the two keys only a
/// Japanese keyboard has. The keypad is left out: a terminal reads its keys as commands.
fn typing_strokes() -> impl Iterator<Item = Stroke> {
    [0x00..=KVK_GRAVE, 0x5D..=0x5E]
        .into_iter()
        .flat_map(|codes| {
            [(false, false), (true, false), (false, true), (true, true)]
                .into_iter()
                .flat_map(move |(shift, option)| {
                    codes.clone().map(move |code| Stroke {
                        code,
                        shift,
                        option,
                    })
                })
        })
}

/// An input source's key data, a `UCKeyboardLayout`.
struct Layout(CFRetained<CFData>);

impl Layout {
    /// `None` for a source with no key data. Main thread only.
    fn of(source: &CFType) -> Option<Layout> {
        // SAFETY: `source` is a live input source and the key a constant of the framework.
        let data = unsafe { TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) };
        let data = NonNull::new(data.cast::<CFData>().cast_mut())?;
        // SAFETY: this property is a CFData, alive while `source` is; retained past it here.
        Some(Layout(unsafe { CFRetained::retain(data) }))
    }

    /// Whether the key left of Z is on [`KVK_GRAVE`].
    fn iso(&self) -> bool {
        self.types(KVK_GRAVE).is_some_and(is_iso_key)
    }

    fn typed_keys(&self) -> Vec<(u8, char)> {
        let iso = self.iso();
        crate::keymap::typing_vks()
            .filter_map(|vk| Some((vk, self.types(on_layout(mac_key(vk)?, || iso))?)))
            .collect()
    }

    fn stroke(&self, c: char) -> Option<Stroke> {
        // SAFETY: takes nothing and returns a byte.
        self.stroke_on(c, unsafe { LMGetKbdType() })
    }

    /// [`Self::stroke`] on a keyboard of type `keyboard`.
    fn stroke_on(&self, c: char, keyboard: u8) -> Option<Stroke> {
        let wanted = c.to_string();
        typing_strokes().find(|&key| self.press(key, keyboard, 0).as_ref() == Some(&wanted))
    }

    /// What the key `code` types with no modifier; a dead key, its accent.
    fn types(&self, code: u16) -> Option<char> {
        // SAFETY: takes nothing and returns a byte.
        self.types_on(code, unsafe { LMGetKbdType() })
    }

    /// [`Self::types`] on a keyboard of type `keyboard`: some layouts move the ISO key by it.
    fn types_on(&self, code: u16, keyboard: u8) -> Option<char> {
        const NO_DEAD_KEYS: u32 = 1;
        let key = Stroke {
            code,
            shift: false,
            option: false,
        };
        self.press(key, keyboard, NO_DEAD_KEYS)?.chars().next()
    }

    /// What `key` types alone. A dead key types nothing, unless `options` say its accent.
    fn press(&self, key: Stroke, keyboard: u8, options: u32) -> Option<String> {
        /// Carbon's `shiftKey` and `optionKey`, shifted right by 8 as `UCKeyTranslate` reads them.
        const SHIFT: u32 = 0x02;
        const OPTION: u32 = 0x08;
        let modifiers = u32::from(key.shift) * SHIFT + u32::from(key.option) * OPTION;
        let (mut dead, mut len, mut out) = (0, 0, [0u16; 4]);
        // SAFETY: the data is a `UCKeyboardLayout` that outlives the call; the out pointers are
        // live locals and `out` has room for the 4 units it is said to hold.
        let status = unsafe {
            UCKeyTranslate(
                self.0.byte_ptr().cast(),
                key.code,
                0,
                modifiers,
                keyboard.into(),
                options,
                &mut dead,
                out.len(),
                &mut len,
                out.as_mut_ptr(),
            )
        };
        let typed = out.get(..len).filter(|_| status == 0)?;
        String::from_utf16(typed).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CFArray, CFDictionary};

    unsafe extern "C" {
        static kTISPropertyInputSourceID: &'static CFString;
        fn TISCreateInputSourceList(filter: &CFDictionary, all: bool) -> Option<NonNull<CFArray>>;
    }

    /// The layout of an input source macOS ships, installed or not; `None` for an input method.
    fn layout_of(name: &str) -> Option<Layout> {
        /// Text Input Sources crashes under two threads, and tests run on several.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let id = CFString::from_str(name);
        // SAFETY: a constant of the framework.
        let key = unsafe { kTISPropertyInputSourceID };
        let named = CFDictionary::<CFString, CFString>::from_slices(&[key], &[&id]);
        // SAFETY: a Create function answers a retained array of input sources or null.
        let found = unsafe {
            CFRetained::from_raw(TISCreateInputSourceList(named.as_opaque(), true).unwrap())
        };
        // SAFETY: the list holds input sources, which are CFTypes.
        let found = unsafe { found.cast_unchecked::<CFType>() };
        Layout::of(&found.get(0).expect(name))
    }

    fn shipped(name: &str) -> Layout {
        layout_of(&format!("com.apple.keylayout.{name}")).expect(name)
    }

    /// What macOS itself types must be what a PC keyboard prints on the key each VK names. A
    /// table checked only against the client's would pass with both wrong the same way.
    #[test]
    fn each_vk_is_the_key_that_prints_its_character() {
        const ISO: u8 = 41;
        let printed: [(&str, &[(u8, char)]); 7] = [
            (
                "German",
                &[
                    (0xE2, '<'),
                    (0xC0, '^'),
                    (0x59, 'z'),
                    (0xDC, '#'),
                    (0xBD, 'ß'),
                ],
            ),
            (
                "Italian-Pro",
                &[(0xE2, '<'), (0xC0, '\\'), (0xBA, 'ò'), (0xDC, 'ù')],
            ),
            (
                "French-PC",
                &[(0xE2, '<'), (0xC0, '²'), (0x41, 'q'), (0xBA, 'm')],
            ),
            ("Spanish-ISO", &[(0xE2, '<'), (0xC0, 'º'), (0xBA, 'ñ')]),
            ("Hungarian", &[(0xE2, 'í'), (0xC0, '0'), (0x59, 'z')]),
            ("RussianWin", &[(0xE2, ']'), (0xC0, 'ё'), (0x51, 'й')]),
            ("US", &[(0xC0, '`'), (0xDC, '\\'), (0x59, 'y'), (0xBA, ';')]),
        ];
        for (name, keys) in printed {
            let layout = shipped(name);
            let iso = layout.types_on(KVK_GRAVE, ISO).is_some_and(is_iso_key);
            for &(vk, want) in keys {
                let code = on_layout(mac_key(vk).unwrap(), || iso);
                assert_eq!(
                    layout.types_on(code, ISO),
                    Some(want),
                    "{name} VK {vk:#04x}"
                );
            }
        }
    }

    /// A German Mac's own keys; none for an accent behind a dead key, a composed letter or an
    /// emoji.
    #[test]
    fn a_character_has_the_key_that_types_it() {
        const ISO: u8 = 41;
        let key = |code, shift, option| {
            Some(Stroke {
                code,
                shift,
                option,
            })
        };
        let german = shipped("German");
        for (c, want) in [
            (' ', key(0x31, false, false)),
            ('z', key(0x10, false, false)),
            ('Z', key(0x10, true, false)),
            ('ß', key(0x1B, false, false)),
            ('<', key(KVK_GRAVE, false, false)),
            ('@', key(0x25, false, true)),
            ('\\', key(0x1A, true, true)),
            ('*', key(0x1E, true, false)),
            ('^', None),
            ('é', None),
            ('\u{1F600}', None),
        ] {
            assert_eq!(german.stroke_on(c, ISO), want, "{c:?}");
        }
        for name in ["US", "ABC"] {
            let layout = shipped(name);
            for c in ' '..='~' {
                assert!(layout.stroke_on(c, ISO).is_some(), "{name} {c:?}");
            }
        }
        assert_eq!(shipped("US").stroke_on('_', ISO), key(0x1B, true, false));
    }

    /// An input method has no key data, which is how [`stroke`] tells it from a layout.
    #[test]
    fn an_input_method_has_no_layout() {
        for id in [
            "com.apple.inputmethod.SCIM.ITABC",
            "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese",
            "com.apple.inputmethod.Korean.2SetKorean",
        ] {
            assert!(layout_of(id).is_none(), "{id}");
        }
    }
}
