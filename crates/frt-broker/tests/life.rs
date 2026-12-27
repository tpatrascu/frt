//! The rules for stores, with an invented clock.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use Action::*;
use frt_broker::life::{Action, Phase, Rules, StoreLife};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, atomic::AtomicU64},
    time::{Duration, Instant},
};

const MS: Duration = Duration::from_millis(1);
const SEC: Duration = Duration::from_secs(1);

fn life() -> StoreLife<u32> {
    StoreLife::new(Rules::default(), Arc::new(AtomicU64::new(0)))
}

#[test]
fn pauses_grow_and_only_a_healthy_minute_ends_them() {
    let mut life = life();
    let mut now = Instant::now();
    for seconds in [0, 1, 2, 4, 8, 16, 32, 60, 60, 60] {
        // A successful start alone does not begin the count again.
        let run = life.run() + 1;
        assert_eq!(life.request(1, now + 90 * SEC, now), [Start(run)]);
        assert_eq!(life.ready(run, now), [Serve(run, 1)]);
        now += 59 * SEC;
        assert_eq!(life.closed(run, now), []);
        assert_eq!(life.ended(run, "crash", now), []);
        // Nobody waits, so nothing is due.
        assert_eq!(life.next_due(), None);
        if seconds > 0 {
            assert_eq!(life.request(2, now + 90 * SEC, now), []);
            now += seconds * SEC;
            assert_eq!(life.next_due(), Some(now));
            assert_eq!(life.tick(now - MS), []);
            assert_eq!(life.withdraw(|w| *w == 2), [2]);
        }
    }
    assert_eq!(life.failures(), 10);
    let run = life.run() + 1;
    assert_eq!(life.request(1, now + SEC, now), [Start(run)]);
    life.ready(run, now);
    now += 60 * SEC;
    // Waiting requests start it again at once.
    assert_eq!(life.closed(run, now), []);
    assert_eq!(life.request(2, now + SEC, now), []);
    assert_eq!(life.ended(run, "crash", now), [Start(run + 1)]);
    assert_eq!(life.failures(), 1);
    assert_eq!(life.last_failure(), Some("crash"));
}

#[test]
fn an_idle_store_stops_without_counting_as_a_failure() {
    let mut life = life();
    let mut now = Instant::now();
    life.request(1, now + SEC, now);
    life.ready(1, now);
    life.used(1, true, now);
    assert_eq!(life.next_due(), None);
    now += 1000 * SEC;
    life.used(1, false, now);
    life.used(1, false, now + SEC);
    assert_eq!(life.next_due(), Some(now + 120 * SEC));
    now += 119 * SEC;
    assert_eq!(life.request(2, now + SEC, now), [Serve(1, 2)]);
    now += 119 * SEC;
    assert_eq!(life.tick(now), []);
    now += SEC;
    assert_eq!(life.tick(now), [Stop(1)]);
    // The old process still has the files open.
    assert_eq!(life.request(3, now + 30 * SEC, now), []);
    assert_eq!(life.closed(1, now), []);
    now += SEC;
    assert_eq!(life.ended(1, "", now), [Start(2)]);
    assert_eq!((life.failures(), life.last_failure()), (0, None));
}

#[test]
fn a_failed_start_answers_everybody_and_keeps_its_reason() {
    let mut life = life();
    let now = Instant::now();
    assert_eq!(life.request(1, now + 30 * SEC, now), [Start(1)]);
    assert_eq!(life.request(2, now + 30 * SEC, now), []);
    let refused = life.failed(1, "damaged".into());
    assert_eq!(refused, [Refuse(1), Refuse(2)]);
    // Too late: this start is over.
    assert_eq!(life.ready(1, now), []);
    assert_eq!(life.request(3, now + 30 * SEC, now), []);
    assert_eq!(life.phase(), Phase::Stopping);
    assert_eq!(life.ended(1, "exit 1", now), [Start(2)]);
    assert_eq!(life.last_failure(), Some("damaged"));
    // Reports of the first start do not reach the second.
    assert_eq!(life.failed(1, "old".into()), []);
    assert_eq!(life.ended(1, "old", now), []);
    assert_eq!(life.ended(2, "exit 2", now), [Refuse(3)]);
    assert_eq!(life.last_failure(), Some("it ended while starting"));
}

/// The whole history, from which every rule is checked again in the simplest way.
#[derive(Default)]
struct Model {
    waiting: BTreeMap<u32, Instant>,
    /// Processes that have not ended. A failed start can go without one.
    alive: BTreeSet<u64>,
    /// Of the current store: its number and since when it has been ready.
    ready: Option<(u64, Instant)>,
    /// Failures since the last healthy time.
    failures: u32,
    not_before: Option<Instant>,
    used: bool,
    last_use: Option<Instant>,
}

impl Model {
    fn apply(&mut self, actions: Vec<Action<u32>>, now: Instant) {
        for action in actions {
            match action {
                Start(run) => {
                    assert!(self.alive.is_empty(), "two processes for one database");
                    assert!(self.not_before.is_none_or(|t| t <= now), "pause too short");
                    assert!(!self.waiting.is_empty(), "nobody waits");
                    self.alive.insert(run);
                }
                Stop(run) => {
                    assert!(!self.used);
                    let (ready, since) = self.ready.take().unwrap();
                    assert_eq!(ready, run);
                    assert!(now - self.last_use.unwrap() >= 120 * SEC);
                    self.count(since, now);
                }
                Serve(run, who) => {
                    assert_eq!(self.ready.unwrap().0, run);
                    assert!(self.alive.contains(&run));
                    self.waiting.remove(&who).expect("answered twice");
                    self.last_use = Some(now);
                }
                Refuse(who) => {
                    self.waiting.remove(&who).expect("answered twice");
                }
            }
        }
    }
    fn count(&mut self, since: Instant, now: Instant) {
        if now - since >= 60 * SEC {
            self.failures = 0;
        }
    }
    fn failure(&mut self, now: Instant) {
        self.failures += 1;
        let seconds = match self.failures {
            1 => 0,
            n if n < 8 => 1 << (n - 2),
            _ => 60,
        };
        self.not_before = Some(now + seconds * SEC);
    }
}

/// SplitMix64.
fn random(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *seed;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[test]
fn random_events_follow_the_model() {
    let mut seen = [0u32; 4];
    for mut seed in 0..2_000u64 {
        let mut life = life();
        let mut model = Model::default();
        let mut now = Instant::now();
        // Whether the current store has failed. Its process may still run.
        let mut broken = false;
        for who in 0..300 {
            // An event at a random time, but never later than what is due.
            let step = [0, 1, 40, 700, 20_000, 90_000][random(&mut seed) as usize % 6];
            let then = now + (random(&mut seed) % (step + 1)) as u32 * MS;
            now = life.next_due().map_or(then, |due| then.min(due.max(now)));
            let actions = life.tick(now);
            model.apply(actions, now);

            let old = random(&mut seed).is_multiple_of(8);
            let run = life.run().saturating_sub(old.into());
            let current = !old && model.alive.contains(&run);
            let actions = match random(&mut seed) % 9 {
                0..=2 => {
                    let until = now + (random(&mut seed) % 40_000) as u32 * MS;
                    model.waiting.insert(who, until);
                    life.request(who, until, now)
                }
                3 | 4 => {
                    if life.phase() == Phase::Starting && !old {
                        model.ready = Some((run, now));
                        model.used = false;
                        model.last_use = Some(now);
                        broken = false;
                    }
                    life.ready(run, now)
                }
                5 => {
                    if life.phase() == Phase::Starting && !old {
                        broken = true;
                    }
                    life.failed(run, "failed".into())
                }
                6 if current && matches!(life.phase(), Phase::Starting | Phase::Running) => {
                    if let Some((_, since)) = model.ready.take() {
                        model.count(since, now);
                    }
                    if random(&mut seed).is_multiple_of(2) {
                        broken = true;
                        life.closed(run, now)
                    } else {
                        model.alive.remove(&run);
                        model.failure(now);
                        life.ended(run, "ended", now)
                    }
                }
                7 if current && life.phase() == Phase::Stopping => {
                    model.alive.remove(&run);
                    if std::mem::take(&mut broken) {
                        model.failure(now);
                    } else {
                        model.not_before = None;
                    }
                    life.ended(run, "ended", now)
                }
                8 if model.ready.is_some_and(|(r, _)| r == run) => {
                    let used = random(&mut seed).is_multiple_of(2);
                    if used || model.used {
                        model.last_use = Some(now);
                    }
                    model.used = used;
                    life.used(run, used, now);
                    vec![]
                }
                _ => {
                    let who = model.waiting.keys().next().copied();
                    let gone = life.withdraw(|w| Some(*w) == who);
                    assert_eq!(gone.first().copied(), who);
                    if let Some(who) = who {
                        model.waiting.remove(&who);
                    }
                    vec![]
                }
            };
            model.apply(actions, now);

            seen[life.phase() as usize] += 1;
            assert_eq!(life.failures(), model.failures);
            let running = life.phase() == Phase::Running;
            assert_eq!(running, model.ready.is_some());
            assert!(!running || model.waiting.is_empty());
            // Everybody gets an answer in time, and nothing else wakes up the broker.
            let answer = model.waiting.values().min().copied();
            let idle = (running && !model.used).then(|| model.last_use.unwrap() + 120 * SEC);
            let start = (life.phase() == Phase::Stopped && answer.is_some())
                .then_some(model.not_before)
                .flatten();
            let due = [answer, idle, start].into_iter().flatten().min();
            assert_eq!(life.next_due(), due);
        }
    }
    assert!(seen.iter().all(|&n| n > 10_000), "{seen:?}");
}
