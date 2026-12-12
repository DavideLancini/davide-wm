//! The keymap the compositor sends, through libxkbcommon: keysyms, text and
//! modifiers for key codes.

use std::ffi::{c_char, c_void, CString};
use std::os::fd::{AsRawFd, OwnedFd};

type Ptr = *mut c_void;

#[link(name = "xkbcommon")]
extern "C" {
    fn xkb_context_new(flags: i32) -> Ptr;
    fn xkb_context_unref(ctx: Ptr);
    fn xkb_keymap_new_from_string(ctx: Ptr, s: *const c_char, format: i32, flags: i32) -> Ptr;
    fn xkb_keymap_unref(km: Ptr);
    fn xkb_keymap_mod_get_index(km: Ptr, name: *const c_char) -> u32;
    fn xkb_keymap_key_get_syms_by_level(km: Ptr, key: u32, layout: u32, level: u32, syms: *mut *const u32) -> i32;
    fn xkb_keymap_key_repeats(km: Ptr, key: u32) -> i32;
    fn xkb_state_new(km: Ptr) -> Ptr;
    fn xkb_state_unref(st: Ptr);
    fn xkb_state_update_mask(st: Ptr, depressed: u32, latched: u32, locked: u32, d_layout: u32, l_layout: u32, layout: u32) -> i32;
    fn xkb_state_serialize_mods(st: Ptr, components: i32) -> u32;
    fn xkb_state_key_get_one_sym(st: Ptr, key: u32) -> u32;
    fn xkb_state_key_get_utf32(st: Ptr, key: u32) -> u32;
}

const FORMAT_TEXT_V1: i32 = 1;
const MODS_EFFECTIVE: i32 = 1 << 3;
const MOD_INVALID: u32 = 0xffff_ffff;
/// Evdev codes are xkb codes minus 8.
const OFFSET: u32 = 8;

pub mod mods {
    pub const SHIFT: u32 = 1 << 0;
    pub const CTRL: u32 = 1 << 1;
    pub const ALT: u32 = 1 << 2;
}

pub struct Keyboard {
    ctx: Ptr,
    keymap: Ptr,
    state: Ptr,
    /// Indices of Shift, Control and Mod1, as the `mods` bits.
    index: [u32; 3],
}

impl Keyboard {
    /// The keymap from the compositor's fd.
    pub fn from_fd(fd: OwnedFd, size: usize) -> Option<Keyboard> {
        let map = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_PRIVATE, fd.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            return None;
        }
        let ctx = unsafe { xkb_context_new(0) };
        let keymap = if ctx.is_null() { std::ptr::null_mut() } else { unsafe { xkb_keymap_new_from_string(ctx, map.cast(), FORMAT_TEXT_V1, 0) } };
        unsafe { libc::munmap(map, size) };
        if keymap.is_null() {
            if !ctx.is_null() {
                unsafe { xkb_context_unref(ctx) };
            }
            return None;
        }
        let state = unsafe { xkb_state_new(keymap) };
        let index = ["Shift", "Control", "Mod1"].map(|n| {
            let c = CString::new(n).unwrap();
            unsafe { xkb_keymap_mod_get_index(keymap, c.as_ptr()) }
        });
        Some(Keyboard { ctx, keymap, state, index })
    }

    pub fn update(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        unsafe { xkb_state_update_mask(self.state, depressed, latched, locked, 0, 0, group) };
    }

    /// Shift, Ctrl and Alt as `mods` bits.
    pub fn bind_mods(&self) -> u32 {
        let effective = unsafe { xkb_state_serialize_mods(self.state, MODS_EFFECTIVE) };
        self.index.iter().enumerate().filter(|(_, idx)| **idx != MOD_INVALID && effective & (1 << **idx) != 0).fold(0, |m, (bit, _)| m | 1 << bit)
    }

    /// Keysym with the current modifiers applied (Shift gives `E`).
    pub fn sym(&self, code: u32) -> u32 {
        unsafe { xkb_state_key_get_one_sym(self.state, code + OFFSET) }
    }

    /// The character the key types with the current modifiers, if any.
    pub fn text(&self, code: u32) -> Option<char> {
        char::from_u32(unsafe { xkb_state_key_get_utf32(self.state, code + OFFSET) }).filter(|c| *c != '\0')
    }

    /// Keysym of the key at layout 0, level 0 (ignores Shift).
    pub fn base_sym(&self, code: u32) -> Option<u32> {
        let mut syms: *const u32 = std::ptr::null();
        let n = unsafe { xkb_keymap_key_get_syms_by_level(self.keymap, code + OFFSET, 0, 0, &mut syms) };
        (n > 0).then(|| unsafe { *syms })
    }

    pub fn repeats(&self, code: u32) -> bool {
        unsafe { xkb_keymap_key_repeats(self.keymap, code + OFFSET) != 0 }
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        unsafe {
            xkb_state_unref(self.state);
            xkb_keymap_unref(self.keymap);
            xkb_context_unref(self.ctx);
        }
    }
}
