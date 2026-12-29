//! The sync service. It connects the devices of a space and carries their messages, but sees no
//! contents and has no keys of a space.
//!
//! [`links`] decides whom to connect, when, and what to pass on. It has no clock, no socket and no
//! process, so random runs can test pauses of 15 minutes without waiting. [`node`] does what it
//! says, with iroh. For that, [`endpoint`] opens the sockets, [`wire`] puts messages on streams,
//! and [`announce`] finds devices in the same local network.

mod addresses;
pub mod announce;
pub mod endpoint;
pub mod links;
pub mod news;
pub mod node;
mod wake;
pub mod wire;

#[cfg(test)]
mod links_tests;
