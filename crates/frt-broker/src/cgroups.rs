//! A thread for everything that the loop writes to cgroup files.
//!
//! Such a write normally takes less than 0.1 ms. But it waits while systemd sets up or removes any
//! scope, measured up to 8 ms in step B3, and nobody would get an answer from the loop meanwhile.
//! All writes for one process happen in the order in which the loop has asked for them.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, SendError, Sender};
use std::thread::{self, JoinHandle};

use frt_sandbox::systemd::ScopedChild;

use crate::process::Process;

pub(crate) enum Order {
    Freeze(Arc<Process>, bool),
    /// The loop has noted the reason with [`Process::note_kill`].
    Kill(Arc<Process>),
    /// The last one that was noted with [`Process::note_weight`].
    Weight(Arc<Process>),
    /// Kill what is left in the scope of a process that has ended.
    Clean(ScopedChild),
}

impl Order {
    fn run(self) {
        let (process, what, result) = match self {
            Self::Freeze(p, true) => (p.clone(), "freezing", p.set_frozen(true)),
            Self::Freeze(p, false) => (p.clone(), "thawing", p.set_frozen(false)),
            Self::Kill(p) => (p.clone(), "killing", p.kill_now()),
            Self::Weight(p) => (p.clone(), "weight of", p.write_weight()),
            Self::Clean(child) => return drop(child),
        };
        if let Err(e) = result {
            eprintln!("frt-broker: {what} {}: {e}", process.unit_name());
        }
    }
}

pub(crate) struct Orders(Sender<Order>);

impl Orders {
    /// The thread ends after the last order, once nobody can send another one.
    pub fn spawn() -> io::Result<(Self, JoinHandle<()>)> {
        let (tx, orders) = mpsc::channel::<Order>();
        let thread = thread::Builder::new()
            .name("frt-cgroups".into())
            .spawn(move || orders.into_iter().for_each(Order::run))?;
        Ok((Self(tx), thread))
    }

    pub fn send(&self, order: Order) {
        // Late is better than never: an app must not go on because a thread is missing.
        if let Err(SendError(order)) = self.0.send(order) {
            order.run();
        }
    }
}
