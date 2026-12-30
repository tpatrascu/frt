//! Tests of an app, as ordinary `cargo test`, without a window and without the broker.
//!
//! ```ignore
//! #[frt::test]
//! fn two_people_claim_the_same_task(t: &mut Test) -> frt::Result<()> {
//!     let (ana, bob) = t.two_devices("Project X");
//!     let id = TaskId { space: ana.space, id: 1 };
//!     ana.run(CreateTask { id, title: "Paint".into() })?;
//!     t.settle();
//!
//!     t.disconnect(&bob);
//!     ana.run(ClaimTask { id, me: ana.id })?;
//!     bob.run(ClaimTask { id, me: bob.id })?;
//!     t.connect(&bob);
//!     // Ana's device is the home, so she was first.
//!     assert_eq!(t.conflicts(&bob).len(), 1);
//!     Ok(())
//! }
//! ```
//!
//! **Each device has a real store** with real keys, and the devices exchange the real messages. Only
//! the network and the clock are not real: messages wait in a queue until the test lets time pass, for
//! example with [`Test::settle`]. Until then, a device shows older rows, as in real life.
//!
//! **A test with `#[frt::test]` runs 20 times.** Only the first run is as simple as that. In the others,
//! time passes between two lines or not, messages come later or twice, connections break for a moment,
//! stores end and start again, and clocks are wrong. If one of them fails, everything that is not
//! necessary for that is left out, and the message tells the rest as a story. See [`Test::shuffle`].
//!
//! At the end of a test with `#[frt::test]`, everybody is connected, and all devices of a space must
//! have the same rows. See [`Test::may_end_different`].

mod choice;
mod conflict;
mod device;
mod rights;
mod run;
mod shrink;
mod story;
mod test;
mod world;

pub use conflict::{Conflict, Reason};
pub use device::Device;
/// See `frt::test`.
pub use frt_app_macros::test;
pub use frt_store::own::Role;
pub use frt_store::sync::SpaceState;
pub use rights::OtherApp;
pub use test::Test;

/// Only for the code that the macros write.
#[doc(hidden)]
pub mod private {
    pub use crate::run::{Failure, Outcome, Setup, explain, find, once, run};
    pub use crate::story::Arrived;
    pub use crate::world::Database;
}
