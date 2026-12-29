//! The sync service. It connects the devices of a space and carries their messages, but sees no
//! contents and has no keys of a space.
//!
//! [`announce`] finds devices in the same local network. [`links`] decides whom to connect, when,
//! and what to pass on. It has no clock, no socket and no process, so random runs can test pauses
//! of 15 minutes without waiting. The connections themselves, with iroh, follow.

pub mod announce;
pub mod links;
pub mod news;

#[cfg(test)]
mod links_tests;
