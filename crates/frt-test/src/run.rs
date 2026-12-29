//! What `#[frt::test]` calls.

use std::fmt::Debug;

use crate::test::Test;
use crate::world::{Database, World};

/// A test, as the macro has seen it.
pub struct Setup {
    pub database: Database,
    /// The person whose device is the home, instead of the first one.
    pub home: Option<&'static str>,
}

/// What the function of a test returns.
pub trait Outcome {
    /// # Panics
    ///
    /// If it is an error.
    fn check(self);
}

impl Outcome for () {
    fn check(self) {}
}

impl<T: Outcome, E: Debug> Outcome for Result<T, E> {
    fn check(self) {
        match self {
            Ok(outcome) => outcome.check(),
            Err(err) => panic!("the test returned an error: {err:?}"),
        }
    }
}

/// # Panics
///
/// If the test fails.
pub fn run<T: Outcome>(setup: &Setup, test: fn(&mut Test) -> T) {
    let mut t = Test::with(World::new(&setup.database, setup.home));
    test(&mut t).check();
    t.finish();
}
