//! The keyboard. The desktop only sends numbers of keys and a map, and `libxkbcommon` of the system
//! knows what they mean.

/// Load the library. After the service has locked itself, that is no longer possible.
pub fn load() -> bool {
    xkbcommon_dl::xkbcommon_option().is_some()
}
