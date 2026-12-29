//! Which key types a character on a keyboard layout. KWin hands the layout out as text (kwin.rs); xkbcommon reads it.

use std::ffi::{c_char, c_int, c_void};
use std::ptr;

#[link(name = "xkbcommon")]
unsafe extern "C" {
    fn xkb_context_new(flags: c_int) -> *mut c_void;
    fn xkb_context_unref(context: *mut c_void);
    fn xkb_keymap_new_from_buffer(context: *mut c_void, text: *const c_char, len: usize, format: c_int, flags: c_int) -> *mut c_void;
    fn xkb_keymap_unref(keymap: *mut c_void);
    fn xkb_keymap_min_keycode(keymap: *mut c_void) -> u32;
    fn xkb_keymap_max_keycode(keymap: *mut c_void) -> u32;
    fn xkb_keymap_num_levels_for_key(keymap: *mut c_void, key: u32, layout: u32) -> u32;
    fn xkb_keymap_key_get_syms_by_level(keymap: *mut c_void, key: u32, layout: u32, level: u32, syms: *mut *const u32) -> c_int;
    fn xkb_keysym_to_utf32(sym: u32) -> u32;
    fn xkb_utf32_to_keysym(ucs: u32) -> u32;
}

const TEXT_V1: c_int = 1;
/// xkb counts the keys from here on; the kernel from 0.
const FIRST: u32 = 8;
/// The last one X11 has room for. Beyond it are the keys of phones and remote controls, digits among them.
const LAST: u32 = 255;

/// The key symbol a character is.
pub fn symbol(c: char) -> u32 {
    unsafe { xkb_utf32_to_keysym(c as u32) }
}

struct Keymap {
    context: *mut c_void,
    keymap: *mut c_void,
}

impl Keymap {
    fn read(text: &[u8]) -> Option<Keymap> {
        // Without the zero byte it may end with
        let text = text.strip_suffix(&[0]).unwrap_or(text);
        unsafe {
            let context = xkb_context_new(0);
            if context.is_null() {
                return None;
            }
            let keymap = xkb_keymap_new_from_buffer(context, text.as_ptr().cast(), text.len(), TEXT_V1, 0);
            let k = Keymap { context, keymap };
            (!k.keymap.is_null()).then_some(k)
        }
    }

    /// The key (the kernel's number) that types `c`, the one that needs the fewest others held if there are several.
    fn key(&self, c: char) -> Option<u32> {
        let mut best: Option<(u32, u32)> = None;
        unsafe {
            for key in xkb_keymap_min_keycode(self.keymap).max(FIRST)..=xkb_keymap_max_keycode(self.keymap).min(LAST) {
                // The first layout: which of several is in use KWin tells only the window in front
                for level in 0..xkb_keymap_num_levels_for_key(self.keymap, key, 0) {
                    let mut syms = ptr::null();
                    let n = xkb_keymap_key_get_syms_by_level(self.keymap, key, 0, level, &mut syms);
                    if n == 1 && xkb_keysym_to_utf32(*syms) == c as u32 && best.is_none_or(|(l, _)| level < l) {
                        best = Some((level, key - FIRST));
                    }
                }
            }
        }
        best.map(|(_, key)| key)
    }
}

impl Drop for Keymap {
    fn drop(&mut self) {
        unsafe {
            if !self.keymap.is_null() {
                xkb_keymap_unref(self.keymap);
            }
            xkb_context_unref(self.context);
        }
    }
}

/// The key that types `c` on the layout in `text`, as the kernel numbers it.
pub fn key(text: &[u8], c: char) -> Option<u32> {
    Keymap::read(text)?.key(c)
}

#[cfg(test)]
pub mod tests {
    use std::ffi::{CStr, CString};

    use super::*;

    unsafe extern "C" {
        fn xkb_keymap_new_from_names(context: *mut c_void, names: *const [*const c_char; 5], flags: c_int) -> *mut c_void;
        fn xkb_keymap_get_as_string(keymap: *mut c_void, format: c_int) -> *mut c_char;
    }

    /// A layout as KWin would hand it out.
    pub fn layout(name: &str) -> Vec<u8> {
        let name = CString::new(name).unwrap();
        unsafe {
            let context = xkb_context_new(0);
            let keymap = xkb_keymap_new_from_names(context, &[ptr::null(), ptr::null(), name.as_ptr(), ptr::null(), ptr::null()], 0);
            let k = Keymap { context, keymap };
            assert!(!k.keymap.is_null(), "the layouts (xkeyboard-config) are installed");
            let text = xkb_keymap_get_as_string(k.keymap, TEXT_V1);
            let copy = CStr::from_ptr(text).to_bytes_with_nul().to_vec();
            libc::free(text.cast());
            copy
        }
    }

    #[test]
    fn a_character_is_where_the_layout_has_it() {
        let (tr, us, fr) = (layout("tr"), layout("us"), layout("fr"));
        // On a Turkish keyboard i is where a US one has the apostrophe, and ı is where that has i
        assert_eq!((key(&tr, 'i'), key(&tr, 'ı'), key(&tr, 'ş'), key(&tr, 'c')), (Some(40), Some(23), Some(39), Some(46)));
        assert_eq!((key(&us, 'i'), key(&us, 'ş'), key(&us, '/'), key(&us, '?')), (Some(23), None, Some(53), Some(53)));
        assert_eq!((key(&fr, 'a'), key(&fr, '1')), (Some(16), Some(2)));
        assert_eq!(key(b"no layout", 'a'), None);
    }

    #[test]
    fn symbols() {
        assert_eq!((symbol('a'), symbol('ğ'), symbol('€')), (0x61, 0x2bb, 0x20ac));
        assert_eq!(symbol('안'), 0x0100_0000 + '안' as u32);
    }
}
