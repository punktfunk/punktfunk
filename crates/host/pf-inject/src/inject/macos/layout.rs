//! The active keyboard layout, read for the one thing a key code can't say: which of
//! `kVK_ANSI_Grave` and `kVK_ISO_Section` it puts left of Z ([`iso_left_of_z`]).

use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long [`iso_left_of_z`] waits for the main thread, whose loop answers in under a
/// millisecond unless a display change blocks it.
const MAIN_ANSWER: Duration = Duration::from_millis(100);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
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
/// ([`crate::cgevent_plan::is_iso_key`]). Text Input Sources answers on the main thread alone;
/// with no answer in [`MAIN_ANSWER`] the last one stands.
pub(crate) fn iso_left_of_z() -> bool {
    static LAST: AtomicBool = AtomicBool::new(false);
    let (answer, heard) = std::sync::mpsc::channel();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let _ = answer.send(grave_types());
    });
    if let Ok(typed) = heard.recv_timeout(MAIN_ANSWER) {
        let iso = typed.is_some_and(crate::cgevent_plan::is_iso_key);
        LAST.store(iso, Ordering::Relaxed);
    }
    LAST.load(Ordering::Relaxed)
}

/// What the active layout types on `kVK_ANSI_Grave` with no modifier. `None` for a layout with
/// no key data. Main thread only.
fn grave_types() -> Option<char> {
    // SAFETY: called on the main thread. A Copy function answers a retained object or null.
    let source = unsafe { CFRetained::from_raw(TISCopyCurrentKeyboardLayoutInputSource()?) };
    // SAFETY: `source` is a live input source and the key a constant of the framework.
    let data = unsafe { TISGetInputSourceProperty(&source, kTISPropertyUnicodeKeyLayoutData) };
    // SAFETY: this property is a CFData or null, and `source` keeps it alive.
    let layout = unsafe { data.cast::<CFData>().as_ref() }?;
    const NO_DEAD_KEYS: u32 = 1;
    let (mut dead, mut len, mut out) = (0, 0, [0u16; 4]);
    // SAFETY: the data is a `UCKeyboardLayout` that outlives the call; the out pointers are
    // live locals and `out` has room for the 4 units it is said to hold.
    let status = unsafe {
        UCKeyTranslate(
            layout.byte_ptr().cast(),
            crate::cgevent_plan::KVK_GRAVE,
            0,
            0,
            LMGetKbdType().into(),
            NO_DEAD_KEYS,
            &mut dead,
            out.len(),
            &mut len,
            out.as_mut_ptr(),
        )
    };
    let typed = out.get(..len).filter(|_| status == 0)?;
    char::decode_utf16(typed.iter().copied()).next()?.ok()
}
