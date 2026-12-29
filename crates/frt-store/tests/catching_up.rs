//! How long an app waits while the changes of another device arrive. A test of its own, because
//! nothing else should run next to it.

mod stores;

use std::time::{Duration, Instant};

use frt_store::batch::{ChangeBatch, Submitted};
use frt_store::own::Role;
use frt_sync::message::MAX_MESSAGE_BYTES;

use stores::*;

const ENTRIES: u64 = 10_000;

fn at(times: &[Duration], percent: usize) -> Duration {
    times[(times.len() * percent / 100).min(times.len() - 1)]
}

/// An app that saves a change every 5 ms, with every commit safely on disk. `waiting` own changes
/// are there before the first entry arrives.
fn catch_up(waiting: u64) -> Vec<Duration> {
    let mut world = World::empty(0);
    world.fast = false;
    world.add_device();
    world.add_device();
    world.add_space(SPACE, &[Role::Writer]);
    // Each of them is a change with its own signature, as if somebody had worked for weeks.
    let app = world.devices[0].app();
    let saving: Vec<_> = (0..ENTRIES)
        .map(|id| {
            let steps = vec![insert(SPACE, id, "a task with a title of usual length")];
            loop {
                match app.submit(
                    2,
                    id + 1,
                    ChangeBatch {
                        steps: steps.clone(),
                    },
                ) {
                    Ok(pending) => return pending,
                    // So many can wait.
                    Err(_) => std::thread::sleep(Duration::from_micros(500)),
                }
            }
        })
        .collect();
    for pending in saving {
        assert!(matches!(pending.wait(), Ok(Submitted::Committed { .. })));
    }
    for id in 0..waiting {
        world.commit(1, vec![insert(SPACE, 100_000 + id, "waits")]);
    }
    world.link(0, 1);

    let mut waited = Vec::new();
    let begin = Instant::now();
    std::thread::scope(|scope| {
        let app = world.devices[1].app.take().unwrap();
        let (sender, stop) = std::sync::mpsc::channel::<()>();
        let working = scope.spawn(move || {
            let mut waited = Vec::new();
            for id in 0.. {
                let begin = Instant::now();
                let steps = vec![insert(SPACE, 200_000 + id, "meanwhile")];
                let saved = app.submit(3, id + 1, ChangeBatch { steps }).unwrap().wait();
                assert!(
                    matches!(saved, Ok(Submitted::Committed { .. })),
                    "{saved:?}"
                );
                waited.push(begin.elapsed());
                if stop.recv_timeout(Duration::from_millis(5)).is_ok() {
                    break;
                }
            }
            waited
        });
        // Not `settle`, which waits until the app is quiet too.
        loop {
            while let Some(letter) = world.wire.pop_front() {
                assert!(letter.bytes.len() <= MAX_MESSAGE_BYTES);
                world.deliver(&letter);
            }
            let there = world.store(1).space_state(SPACE).unwrap();
            if there.confirmed_through > waiting {
                break;
            }
            assert!(begin.elapsed() < Duration::from_secs(100), "{there:?}");
            world.pass(5);
        }
        sender.send(()).unwrap();
        waited = working.join().unwrap();
    });
    let took = begin.elapsed();
    waited.sort();
    let [median, p95, p99, longest] = [50, 95, 99, 100].map(|percent| at(&waited, percent));
    println!(
        "{waiting} own changes: {ENTRIES} entries in {took:.2?}, {} batches of the app: median \
         {median:.1?}, 95 % {p95:.1?}, 99 % {p99:.1?}, longest {longest:.1?}",
        waited.len()
    );
    waited
}

#[test]
#[cfg_attr(debug_assertions, ignore = "only means something with optimization")]
fn an_app_waits_at_most_150_ms_while_10_000_entries_arrive() {
    for waiting in [0, 1_000] {
        let waited = catch_up(waiting);
        assert!(at(&waited, 99) <= Duration::from_millis(150));
    }
}
