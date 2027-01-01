//! The UI service: the only program that talks to the desktop.
//!
//! Apps draw into its buffers and say where each layer goes. It checks all of that, since an app can
//! be hostile, and moves the layers itself while the user scrolls.

mod access;
mod ask;
mod asking;
pub mod carry;
pub mod chrome;
pub mod clock;
pub mod desk;
pub mod elements;
pub mod field;
pub mod fonts;
mod input;
pub mod keys;
pub mod layout;
pub mod newest;
pub mod pane;
pub mod place;
mod popup;
pub mod prompt;
pub mod qr;
mod screen;
pub mod scroll;
pub mod service;
mod settings;
mod sharing;
mod still;
pub mod stored;
mod typing;
pub mod words;

/// From `interfaces/pane.frt`. The app has the other end.
#[allow(clippy::all, dead_code, unreachable_pub)]
pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_pane.rs"));
}

/// From `crates/frt-broker/interfaces/shell.frt`. The broker has the other end.
#[allow(clippy::all, dead_code, unreachable_pub)]
pub mod shell_proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_shell.rs"));
}
