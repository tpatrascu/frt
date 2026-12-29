//! Makes a run that fails as short as possible.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// More than these are first made fewer.
const TRY_EACH: usize = 100;

/// Leave out as much of `all` as possible, as long as the run still fails. `still_fails` gets what a
/// run may use, and returns what it has really used if it fails.
///
/// Most failures need only one disturbance, so each is tried alone first. Then it leaves out one half,
/// then smaller parts. In the end, each remaining one is necessary by itself, unless the time was over
/// before. The second value says whether it was not. Without anything, the run does not fail.
///
/// Several runs are tried at the same time, but the result does not depend on which is faster.
pub(crate) fn shorten<K: Copy + Ord + Send + Sync>(
    mut all: BTreeSet<K>,
    until: Instant,
    still_fails: impl Fn(&BTreeSet<K>) -> Option<BTreeSet<K>> + Sync,
) -> (BTreeSet<K>, bool) {
    let mut tried_each = false;
    let mut parts = 2;
    while all.len() > 1 {
        if !tried_each && all.len() <= TRY_EACH {
            tried_each = true;
            let each: Vec<_> = all.iter().map(|key| BTreeSet::from([*key])).collect();
            match first(&each, until, &still_fails) {
                Err(TimeOver) => return (all, false),
                Ok(Some((at, _))) => return (each[at].clone(), true),
                Ok(None) => {}
            }
        }
        let list: Vec<_> = all.iter().copied().collect();
        let size = list.len().div_ceil(parts);
        let without = |part: &[K]| {
            all.iter()
                .filter(|key| !part.contains(key))
                .copied()
                .collect()
        };
        let rests: Vec<BTreeSet<K>> = list.chunks(size).map(without).collect();
        match first(&rests, until, &still_fails) {
            Err(TimeOver) => return (all, false),
            Ok(Some((at, used))) => {
                all = used.intersection(&rests[at]).copied().collect();
                // The parts keep about their size.
                parts = parts.saturating_sub(1).max(2);
            }
            Ok(None) if size == 1 => break,
            Ok(None) => parts = (parts * 2).min(list.len()),
        }
    }
    (all, true)
}

struct TimeOver;

/// The first of these that still fails, and what it has used.
fn first<K: Send + Sync>(
    all: &[BTreeSet<K>],
    until: Instant,
    still_fails: &(impl Fn(&BTreeSet<K>) -> Option<BTreeSet<K>> + Sync),
) -> Result<Option<(usize, BTreeSet<K>)>, TimeOver> {
    let next = AtomicUsize::new(0);
    let found: Mutex<Option<(usize, BTreeSet<K>)>> = Mutex::new(None);
    let work = || {
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            // Those before it were all begun, so nothing later is needed.
            let has_earlier = || {
                let found = found.lock().expect("no thread has panicked");
                found.as_ref().is_some_and(|(found, _)| *found < at)
            };
            if at >= all.len() || has_earlier() {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(TimeOver);
            }
            if let Some(used) = still_fails(&all[at])
                && !has_earlier()
            {
                *found.lock().expect("no thread has panicked") = Some((at, used));
            }
        }
    };
    // Other tests also want to go on.
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = threads.min(8).min(all.len());
    let in_time = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let results = threads.into_iter().map(|thread| thread.join());
        let results = results.map(|result| result.expect("a run that fails is caught"));
        results.collect::<Result<(), _>>()
    });
    let found = found.into_inner().expect("no thread has panicked");
    match (found, in_time) {
        // Possibly not the first one, but shorter in any case.
        (Some(found), _) => Ok(Some(found)),
        (None, Ok(())) => Ok(None),
        (None, Err(over)) => Err(over),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn exactly_the_necessary_ones_remain() {
        for necessary in [
            &[0][..],
            &[299],
            &[3, 4],
            &[0, 150, 299],
            &[1, 2, 3, 5, 8, 13, 21, 34, 55, 89],
        ] {
            let tries = AtomicUsize::new(0);
            let (found, finished) = shorten((0..300).collect(), later(), |some| {
                tries.fetch_add(1, Ordering::Relaxed);
                let fails = necessary.iter().all(|key| some.contains(key));
                fails.then(|| some.clone())
            });
            assert!(finished);
            assert_eq!(found, necessary.iter().copied().collect());
            let tries = tries.into_inner();
            assert!(tries < 450, "{tries} tries for {necessary:?}");
        }
    }

    /// Two that can replace each other: one of them is enough, and always the same.
    #[test]
    fn one_of_two_reasons_is_enough() {
        for slow in [7, 40] {
            let (found, _) = shorten((0..64).collect(), later(), |some: &BTreeSet<i32>| {
                if some.contains(&slow) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                (some.contains(&7) || some.contains(&40)).then(|| some.clone())
            });
            assert_eq!(found, [7].into());
        }
    }

    #[test]
    fn what_a_run_has_not_used_is_left_out_at_once() {
        let tries = AtomicUsize::new(0);
        let (found, _) = shorten((0..1_000).collect(), later(), |some: &BTreeSet<i32>| {
            tries.fetch_add(1, Ordering::Relaxed);
            some.contains(&500).then(|| [500].into())
        });
        assert_eq!(found, [500].into());
        let tries = tries.into_inner();
        assert!(tries < 5, "{tries}");
    }

    #[test]
    fn it_ends_when_the_time_is_over() {
        let (found, finished) = shorten((0..10).collect(), Instant::now(), |_: &BTreeSet<i32>| {
            panic!("there is no time")
        });
        assert_eq!((found.len(), finished), (10, false));
    }
}
