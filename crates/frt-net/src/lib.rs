//! The sync service: finds the devices of other members and connects to them.
//!
//! So far it consists of [`announce`], with which devices in the same local network find each
//! other. The rules for connections and iroh follow.

pub mod announce;
