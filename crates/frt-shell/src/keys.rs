//! The keyboard. The desktop only sends numbers of keys and a map, and `libxkbcommon` of the system
//! knows what they mean.

use std::ffi::{CStr, CString, c_char};
use std::ptr::NonNull;

use xkbcommon_dl as xkb;
use xkbcommon_dl::{XkbCommon, XkbCommonCompose};

use crate::proto::Modifiers;

/// The numbers of the desktop begin here for the library.
const FIRST_KEY: u32 = 8;
const ACTIVE: xkb::xkb_state_component = xkb::xkb_state_component::XKB_STATE_MODS_EFFECTIVE;

/// What a key does now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Key {
    /// As the web calls it: what it writes, or for example `Enter`.
    pub name: String,
    /// What it writes.
    pub text: Option<String>,
    /// The Latin letter or digit on it, whatever the user writes with it. For shortcuts.
    pub letter: Option<char>,
}

/// Accents that are typed before their letter.
struct Compose {
    library: &'static XkbCommonCompose,
    table: NonNull<xkb::xkb_compose_table>,
    state: NonNull<xkb::xkb_compose_state>,
}

struct Map {
    library: &'static XkbCommon,
    map: NonNull<xkb::xkb_keymap>,
    state: NonNull<xkb::xkb_state>,
}

pub struct Keys {
    library: &'static XkbCommon,
    context: NonNull<xkb::xkb_context>,
    compose: Option<Compose>,
    map: Option<Map>,
    modifiers: Modifiers,
}

// SAFETY: the objects of the library count their owners without a lock, and all of these owners are in
// here. So they only ever move to another thread together, and none stays behind.
unsafe impl Send for Keys {}

impl Keys {
    /// Load the library, and how accents are typed. After the service has locked itself, that is no
    /// longer possible.
    pub fn load() -> Option<Self> {
        let library = xkb::xkbcommon_option()?;
        // SAFETY: the library is loaded, and the result is checked.
        let context =
            unsafe { (library.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_FLAGS) };
        let context = NonNull::new(context)?;
        // SAFETY: the context exists. The library would write to the terminal otherwise.
        unsafe {
            (library.xkb_context_set_log_level)(
                context.as_ptr(),
                xkb::xkb_log_level::XKB_LOG_LEVEL_CRITICAL,
            );
        }
        Some(Self {
            library,
            context,
            compose: Compose::load(context),
            map: None,
            modifiers: NONE,
        })
    }

    /// The map that the desktop has sent. Returns false if it cannot be read, and then the old one stays.
    pub fn set_map(&mut self, text: &[u8]) -> bool {
        let text = text.split(|byte| *byte == 0).next().unwrap_or_default();
        // SAFETY: the context exists, and `text` lives until the call returns.
        let map = unsafe {
            (self.library.xkb_keymap_new_from_buffer)(
                self.context.as_ptr(),
                text.as_ptr().cast(),
                text.len(),
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        let Some(map) = NonNull::new(map) else {
            return false;
        };
        // SAFETY: the map exists.
        let state = unsafe { (self.library.xkb_state_new)(map.as_ptr()) };
        let Some(state) = NonNull::new(state) else {
            // SAFETY: nobody else has it.
            unsafe { (self.library.xkb_keymap_unref)(map.as_ptr()) };
            return false;
        };
        self.map = Some(Map {
            library: self.library,
            map,
            state,
        });
        self.modifiers = NONE;
        self.forget();
        true
    }

    pub fn set_modifiers(&mut self, down: u32, latched: u32, locked: u32, layout: u32) {
        let Some(map) = &self.map else { return };
        // SAFETY: the state exists, and the library accepts any numbers.
        unsafe {
            (self.library.xkb_state_update_mask)(
                map.state.as_ptr(),
                down,
                latched,
                locked,
                0,
                0,
                layout,
            );
        }
        self.modifiers = Modifiers {
            shift: map.has(c"Shift"),
            control: map.has(c"Control"),
            alt: map.has(c"Mod1"),
            logo: map.has(c"Mod4"),
        };
    }

    pub fn modifiers(&self) -> Modifiers {
        self.modifiers.clone()
    }

    /// Forget an accent that waits for its letter.
    pub fn forget(&mut self) {
        if let Some(compose) = &self.compose {
            // SAFETY: the state exists.
            unsafe { (compose.library.xkb_compose_state_reset)(compose.state.as_ptr()) };
        }
    }

    /// Whether the key goes on while it is down.
    pub fn repeats(&self, key: u32) -> bool {
        self.map.as_ref().is_some_and(|map| {
            // SAFETY: the map exists.
            unsafe { (map.library.xkb_keymap_key_repeats)(map.map.as_ptr(), key + FIRST_KEY) != 0 }
        })
    }

    pub fn pressed(&mut self, key: u32) -> Key {
        let mut found = self.released(key);
        let Some(map) = &self.map else { return found };
        let mut text = map.text(key);
        if let Some(compose) = &self.compose {
            use xkb::xkb_compose_status::{
                XKB_COMPOSE_CANCELLED, XKB_COMPOSE_COMPOSED, XKB_COMPOSE_COMPOSING,
            };
            // SAFETY: the state exists.
            let status = unsafe {
                (compose.library.xkb_compose_state_feed)(compose.state.as_ptr(), map.symbol(key));
                (compose.library.xkb_compose_state_get_status)(compose.state.as_ptr())
            };
            match status {
                XKB_COMPOSE_COMPOSING => {
                    text = None;
                    if !is_modifier(map.symbol(key)) {
                        found.name = "Dead".into();
                    }
                }
                XKB_COMPOSE_COMPOSED => {
                    text = compose.text();
                    if let Some(text) = &text {
                        found.name.clone_from(text);
                    }
                    self.forget();
                }
                XKB_COMPOSE_CANCELLED => {
                    text = None;
                    // An app that goes by the name must not write it either.
                    found.name = "Unidentified".into();
                    self.forget();
                }
                _ => {}
            }
        }
        // With one of these it is a shortcut.
        let is_shortcut = self.modifiers.control || self.modifiers.alt || self.modifiers.logo;
        found.text = text.filter(|text| !is_shortcut && !text.chars().any(char::is_control));
        found
    }

    /// The same without its text, which only counts when it goes down.
    pub fn released(&self, key: u32) -> Key {
        let Some(map) = &self.map else {
            return Key::default();
        };
        Key {
            name: map.name(key),
            text: None,
            letter: map.letter(key),
        }
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        // SAFETY: the context exists, and what was made with it has counted itself.
        unsafe { (self.library.xkb_context_unref)(self.context.as_ptr()) };
    }
}

impl Map {
    fn symbol(&self, key: u32) -> u32 {
        // SAFETY: the state exists, and an unknown key has no symbol.
        unsafe { (self.library.xkb_state_key_get_one_sym)(self.state.as_ptr(), key + FIRST_KEY) }
    }

    fn character(&self, symbol: u32) -> Option<char> {
        // SAFETY: this needs nothing but the number.
        let number = unsafe { (self.library.xkb_keysym_to_utf32)(symbol) };
        char::from_u32(number).filter(|it| *it != '\0' && !it.is_control())
    }

    fn has(&self, modifier: &CStr) -> bool {
        // SAFETY: the state exists, and the name ends with a zero.
        unsafe {
            (self.library.xkb_state_mod_name_is_active)(
                self.state.as_ptr(),
                modifier.as_ptr(),
                ACTIVE,
            ) > 0
        }
    }

    fn text(&self, key: u32) -> Option<String> {
        read_text(|to, length| {
            // SAFETY: the state exists, and `to` has space for `length` bytes.
            unsafe {
                (self.library.xkb_state_key_get_utf8)(
                    self.state.as_ptr(),
                    key + FIRST_KEY,
                    to,
                    length,
                )
            }
        })
    }

    fn name(&self, key: u32) -> String {
        let symbol = self.symbol(key);
        if let Some(name) = name_of(symbol) {
            return name.into();
        }
        let character = self.character(symbol);
        character.map_or("Unidentified".into(), String::from)
    }

    /// In the layout that is used now, or in another one that has Latin letters.
    fn letter(&self, key: u32) -> Option<char> {
        let key = key + FIRST_KEY;
        // SAFETY: the state and the map exist.
        let (now, all) = unsafe {
            (
                (self.library.xkb_state_key_get_layout)(self.state.as_ptr(), key),
                (self.library.xkb_keymap_num_layouts_for_key)(self.map.as_ptr(), key),
            )
        };
        let symbol = |layout| {
            let mut symbols = std::ptr::null();
            // SAFETY: the map exists. It keeps the symbols, and there is at least one if it says so.
            unsafe {
                let count = (self.library.xkb_keymap_key_get_syms_by_level)(
                    self.map.as_ptr(),
                    key,
                    layout,
                    0,
                    &mut symbols,
                );
                (count > 0).then(|| *symbols)
            }
        };
        let layouts = (0..all).filter(|layout| *layout != now);
        let mut layouts = (now < all).then_some(now).into_iter().chain(layouts);
        layouts.find_map(|layout| {
            let letter = self.character(symbol(layout)?)?;
            letter
                .is_ascii_alphanumeric()
                .then(|| letter.to_ascii_lowercase())
        })
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: both exist, and nobody else has them.
        unsafe {
            (self.library.xkb_state_unref)(self.state.as_ptr());
            (self.library.xkb_keymap_unref)(self.map.as_ptr());
        }
    }
}

impl Compose {
    fn load(context: NonNull<xkb::xkb_context>) -> Option<Self> {
        let library = xkb::xkbcommon_compose_option()?;
        let language = ["LC_ALL", "LC_CTYPE", "LANG"].into_iter();
        let mut language = language.filter_map(|name| std::env::var(name).ok());
        let language = language.find(|it| !it.is_empty());
        // Without a language there would be no accents at all.
        let language = language.filter(|it| it != "C" && it != "POSIX");
        let language = CString::new(language.unwrap_or("en_US.UTF-8".into())).ok()?;
        // SAFETY: the context exists, the text ends with a zero, and the results are checked.
        unsafe {
            let table = (library.xkb_compose_table_new_from_locale)(
                context.as_ptr(),
                language.as_ptr(),
                xkb::xkb_compose_compile_flags::XKB_COMPOSE_COMPILE_NO_FLAGS,
            );
            let table = NonNull::new(table)?;
            let state = (library.xkb_compose_state_new)(
                table.as_ptr(),
                xkb::xkb_compose_state_flags::XKB_COMPOSE_STATE_NO_FLAGS,
            );
            let Some(state) = NonNull::new(state) else {
                (library.xkb_compose_table_unref)(table.as_ptr());
                return None;
            };
            Some(Self {
                library,
                table,
                state,
            })
        }
    }

    fn text(&self) -> Option<String> {
        read_text(|to, length| {
            // SAFETY: the state exists, and `to` has space for `length` bytes.
            unsafe { (self.library.xkb_compose_state_get_utf8)(self.state.as_ptr(), to, length) }
        })
    }
}

impl Drop for Compose {
    fn drop(&mut self) {
        // SAFETY: both exist, and nobody else has them.
        unsafe {
            (self.library.xkb_compose_state_unref)(self.state.as_ptr());
            (self.library.xkb_compose_table_unref)(self.table.as_ptr());
        }
    }
}

pub const NONE: Modifiers = Modifiers {
    shift: false,
    control: false,
    alt: false,
    logo: false,
};

/// Texts of keys are short. A longer one is cut by the library, and then it is no text.
fn read_text(read: impl FnOnce(*mut c_char, usize) -> i32) -> Option<String> {
    let mut bytes = [0u8; 64];
    let length = usize::try_from(read(bytes.as_mut_ptr().cast(), bytes.len())).ok()?;
    let text = std::str::from_utf8(bytes.get(..length)?).ok()?;
    (!text.is_empty()).then(|| text.to_owned())
}

/// Shift, control and the like, and those that choose another layout.
fn is_modifier(symbol: u32) -> bool {
    matches!(symbol, 0xffe1..=0xffee | 0xfe01..=0xfe13 | 0xff7e | 0xff7f)
}

/// The names of the web for keys that write nothing.
fn name_of(symbol: u32) -> Option<&'static str> {
    const FUNCTIONS: [&str; 24] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14",
        "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    Some(match symbol {
        0xff08 => "Backspace",
        0xff09 | 0xff89 | 0xfe20 => "Tab",
        0xff0d | 0xff8d => "Enter",
        0xff13 => "Pause",
        0xff14 => "ScrollLock",
        0xff1b => "Escape",
        0xff20 => "Compose",
        0xff50 | 0xff95 => "Home",
        0xff51 | 0xff96 => "ArrowLeft",
        0xff52 | 0xff97 => "ArrowUp",
        0xff53 | 0xff98 => "ArrowRight",
        0xff54 | 0xff99 => "ArrowDown",
        0xff55 | 0xff9a => "PageUp",
        0xff56 | 0xff9b => "PageDown",
        0xff57 | 0xff9c => "End",
        0xff61 => "PrintScreen",
        0xff63 | 0xff9e => "Insert",
        0xff67 => "ContextMenu",
        0xff7f => "NumLock",
        0xffff | 0xff9f => "Delete",
        0xffbe..=0xffd5 => FUNCTIONS[(symbol - 0xffbe) as usize],
        0xffe1 | 0xffe2 => "Shift",
        0xffe3 | 0xffe4 => "Control",
        0xffe5 => "CapsLock",
        0xffe7..=0xffea => "Alt",
        0xffeb | 0xffec => "Meta",
        0xfe03 | 0xff7e => "AltGraph",
        // Accents that wait for their letter.
        0xfe50..=0xfe93 => "Dead",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A map of the system. What the desktop sends is the same text.
    fn keys(layouts: &str) -> Keys {
        let mut keys = Keys::load().expect("libxkbcommon is installed");
        let layouts = CString::new(layouts).unwrap();
        let names = xkb::xkb_rule_names {
            rules: c"evdev".as_ptr(),
            model: c"pc105".as_ptr(),
            layout: layouts.as_ptr(),
            variant: c"".as_ptr(),
            options: c"".as_ptr(),
        };
        // SAFETY: the context exists, and the names live until the end of the function.
        let text = unsafe {
            let map = (keys.library.xkb_keymap_new_from_names)(
                keys.context.as_ptr(),
                &names,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            );
            assert!(!map.is_null(), "there is no such layout");
            let text = (keys.library.xkb_keymap_get_as_string)(
                map,
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
            );
            let copy = CStr::from_ptr(text).to_bytes_with_nul().to_vec();
            libc::free(text as *mut _);
            (keys.library.xkb_keymap_unref)(map);
            copy
        };
        assert!(keys.set_map(&text));
        keys
    }

    // As Linux counts them.
    const Q: u32 = 16;
    const T: u32 = 20;
    const E: u32 = 18;
    const ENTER: u32 = 28;
    const SHIFT: u32 = 42;
    const LEFT: u32 = 105;
    /// Left of backspace. In German, an accent.
    const ACCENT: u32 = 13;
    // Bits of modifiers.
    const SHIFTED: u32 = 1;
    const CONTROL: u32 = 4;
    const ALT_GRAPH: u32 = 128;

    fn text(keys: &mut Keys, key: u32) -> Option<String> {
        keys.pressed(key).text
    }

    #[test]
    fn keys_have_names_and_texts() {
        let mut keys = keys("us");
        let q = keys.pressed(Q);
        assert_eq!((q.name.as_str(), q.text.as_deref()), ("q", Some("q")));
        assert_eq!(keys.released(Q).text, None);
        keys.set_modifiers(SHIFTED, 0, 0, 0);
        assert!(keys.modifiers().shift);
        assert_eq!(keys.pressed(Q).name, "Q");
        assert_eq!(text(&mut keys, Q).as_deref(), Some("Q"));
        keys.set_modifiers(0, 0, 0, 0);
        for (key, name) in [(ENTER, "Enter"), (SHIFT, "Shift"), (LEFT, "ArrowLeft")] {
            let key = keys.pressed(key);
            assert_eq!((key.name.as_str(), key.text), (name, None));
        }
        assert!(keys.repeats(Q) && !keys.repeats(SHIFT));
    }

    #[test]
    fn a_shortcut_writes_nothing() {
        let mut keys = keys("us");
        keys.set_modifiers(CONTROL, 0, 0, 0);
        let key = keys.pressed(T);
        assert!(keys.modifiers().control);
        assert_eq!((key.name.as_str(), key.text), ("t", None));
        assert_eq!(key.letter, Some('t'));
    }

    #[test]
    fn shortcuts_work_with_letters_that_are_not_latin() {
        let mut keys = keys("us,ru");
        keys.set_modifiers(0, 0, 0, 1);
        let key = keys.pressed(T);
        assert_eq!(key.text.as_deref(), Some("е"));
        assert_eq!(key.letter, Some('t'));
    }

    #[test]
    fn an_accent_waits_for_its_letter() {
        let mut keys = keys("de");
        let accent = keys.pressed(ACCENT);
        assert_eq!((accent.name.as_str(), accent.text), ("Dead", None));
        let e = keys.pressed(E);
        assert_eq!((e.name.as_str(), e.text.as_deref()), ("é", Some("é")));
        assert_eq!(text(&mut keys, E).as_deref(), Some("e"));
        // Nothing has an accent and is a q.
        keys.pressed(ACCENT);
        assert_eq!(text(&mut keys, Q), None);
        assert_eq!(text(&mut keys, Q).as_deref(), Some("q"));
        // With the third level of the key.
        keys.set_modifiers(ALT_GRAPH, 0, 0, 0);
        assert_eq!(text(&mut keys, E).as_deref(), Some("€"));
    }

    #[test]
    fn what_is_no_map_changes_nothing() {
        let mut keys = keys("us");
        assert!(!keys.set_map(b"nothing"));
        assert!(!keys.set_map(b""));
        assert_eq!(text(&mut keys, Q).as_deref(), Some("q"));
    }
}
