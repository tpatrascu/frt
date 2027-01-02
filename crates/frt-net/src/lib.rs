//! The sync service. It connects the devices of a space and carries their messages, but sees no
//! contents and has no keys of a space.
//!
//! [`links`] decides whom to connect, when, and what to pass on. It has no clock, no socket and no
//! process, so random runs can test pauses of 15 minutes without waiting. [`node`] does what it
//! says, with iroh. For that, [`endpoint`] opens the sockets, [`wire`] puts messages on streams,
//! and [`announce`] finds devices in the same local network. [`service`] connects all of it with the
//! stores and the broker, which are other processes. [`mailbox`] decides the same for the servers of
//! spaces, which keep encrypted pieces for devices that are off. [`pairing`] is for two devices that meet for the
//! first time.

mod addresses;
pub mod announce;
mod channel;
pub mod endpoint;
pub mod links;
mod mail_line;
pub mod mailbox;
mod network;
pub mod news;
pub mod node;
pub mod pairing;
pub mod service;
#[cfg(test)]
mod test_ports;
mod wake;
pub mod wire;

#[allow(clippy::all, dead_code)]
mod proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_sync.rs"));
}

#[cfg(test)]
mod links_tests;
