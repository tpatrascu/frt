//! The thread that follows changes must always end when it is closed.

use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use crate::follow::Follower;
use crate::test_store::{TempDir, open};

const REPEATS: usize = 10_000;

/// Start and close the thread many times. `before` runs just before closing it.
fn close_often(before: impl Fn(&Follower, usize) + Send + 'static) {
    let dir = TempDir::new();
    let store = open(dir.path());
    let (own, reader) = (
        Arc::clone(store.shared_own()),
        Arc::clone(store.shared_reader()),
    );
    let (sender, receiver) = channel();
    // A thread that hangs cannot be ended, so another one must notice it.
    std::thread::spawn(move || {
        for count in 0..REPEATS {
            let follower = Follower::start(Arc::clone(&own), Arc::clone(&reader)).unwrap();
            before(&follower, count);
            follower.close();
            let _ = sender.send(count);
        }
    });
    for count in 0..REPEATS {
        let ended = receiver.recv_timeout(Duration::from_secs(10));
        assert_eq!(ended, Ok(count), "it does not end");
    }
}

#[test]
fn closing_is_never_missed_while_others_wake_the_thread() {
    close_often(|follower, count| {
        // Long enough for the thread to begin, and different each time, so that closing meets it at
        // different moments. No wake-up may follow, because it would hide that closing was missed.
        let time = Duration::from_micros(count as u64 % 200);
        let begin = Instant::now();
        while begin.elapsed() < time {
            follower.wake().wake();
        }
    });
}

#[test]
fn a_thread_that_has_just_begun_can_be_closed() {
    close_often(|_, _| ());
}
