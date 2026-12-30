//! The rules for stores and apps, with an invented clock.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use Action::*;
use frt_broker::life::{
    Action, AppAction, AppLife, AppPhase, Phase, Rules, StoreLife, SyncAction, SyncLife,
    longest_hidden,
};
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
fn a_message_keeps_a_store_open_that_nobody_else_uses() {
    let mut life = life();
    let begin = Instant::now();
    life.request(1, begin + SEC, begin);
    life.ready(1, begin);
    life.used(1, false, begin);
    life.touched(1, begin + 100 * SEC);
    // Not an earlier one, and not a store with a channel.
    life.touched(0, begin + 110 * SEC);
    assert_eq!(life.next_due(), Some(begin + 220 * SEC));
    assert_eq!(life.tick(begin + 219 * SEC), []);
    life.used(1, true, begin + 219 * SEC);
    life.touched(1, begin + 220 * SEC);
    assert_eq!(life.next_due(), None);
    life.used(1, false, begin + 300 * SEC);
    assert_eq!(life.tick(begin + 420 * SEC), [Stop(1)]);
}

#[test]
fn the_sync_service_runs_while_it_is_wanted() {
    let mut sync = SyncLife::new(Rules::default(), Arc::new(AtomicU64::new(0)));
    let mut now = Instant::now();
    assert_eq!(sync.want(false, now), []);
    assert_eq!(sync.want(true, now), [SyncAction::Start(1)]);
    // Asking again changes nothing.
    assert_eq!(sync.want(true, now), []);
    // It cannot begin, so it starts again: at once, and later with the pauses of a store.
    assert_eq!(sync.failed(1, "no key".into(), now), []);
    assert_eq!(sync.ended(1, "", now), [SyncAction::Start(2)]);
    assert_eq!(sync.life().failure_of(1), Some("no key"));
    assert_eq!(sync.closed(2, now), []);
    assert_eq!(sync.ended(2, "crashed", now), []);
    assert_eq!(sync.next_due(), Some(now + SEC));
    now += SEC;
    assert_eq!(sync.tick(now), [SyncAction::Start(3)]);
    assert_eq!(sync.ready(3, now), []);
    // Then it stays, however long nothing happens.
    assert_eq!(sync.next_due(), None);
    now += 1_000 * SEC;
    assert_eq!(sync.closed(3, now), []);
    assert_eq!(sync.ended(3, "crashed", now), [SyncAction::Start(4)]);
    assert_eq!(sync.ready(4, now), []);

    // When nobody is left, others have time to hear of it.
    assert_eq!(sync.want(false, now), []);
    assert_eq!(sync.tick(now + 119 * SEC), []);
    assert_eq!(sync.want(true, now + 119 * SEC), []);
    now += 200 * SEC;
    assert_eq!(sync.want(false, now), []);
    now += 120 * SEC;
    assert_eq!(sync.tick(now), [SyncAction::Stop(4)]);
    // Wanted again before its process has ended.
    assert_eq!(sync.want(true, now), []);
    assert_eq!(sync.want(false, now), []);
    assert_eq!(sync.want(true, now), []);
    assert_eq!(sync.ended(4, "", now), [SyncAction::Start(5)]);
    // Not wanted while it starts: it still begins, and then ends after a while.
    assert_eq!(sync.want(false, now), []);
    assert_eq!(sync.ready(5, now), []);
    assert_eq!(sync.tick(now + 120 * SEC), [SyncAction::Stop(5)]);
    assert_eq!(sync.ended(5, "", now + 121 * SEC), []);
    assert_eq!(sync.life().phase(), Phase::Stopped);
    assert_eq!(sync.next_due(), None);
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

fn app() -> AppLife {
    AppLife::new(100 * MS, 10 * SEC, false)
}

#[test]
fn an_app_is_suspended_frozen_and_shown_again() {
    use AppAction::*;
    let now = Instant::now();
    let mut app = app();
    assert_eq!(app.phase(), AppPhase::Starting);
    assert_eq!(app.connected(now), []);
    assert_eq!(app.set_visible(true, now), []);
    assert_eq!(app.next_due(), None);

    // The deadline counts from the first request to hide.
    assert_eq!(app.set_visible(false, now), [Suspend(1)]);
    assert_eq!(app.set_visible(false, now + 50 * MS), []);
    assert_eq!(app.next_due(), Some(now + 100 * MS));
    assert_eq!(app.tick(now + 99 * MS), []);
    assert_eq!(app.tick(now + 100 * MS), [Freeze]);
    // Too late, but the app may have sent it before.
    assert_eq!(app.ready(1), []);
    assert_eq!((app.phase(), app.next_due()), (AppPhase::Frozen, None));
    assert_eq!(app.set_visible(false, now), []);
    assert_eq!(app.set_visible(true, now), [Thaw, Resume]);

    // An answer to the first request does not count for the second.
    assert_eq!(app.set_visible(false, now), [Suspend(2)]);
    assert_eq!(app.set_visible(true, now), [Resume]);
    assert_eq!(app.set_visible(false, now), [Suspend(3)]);
    assert_eq!(app.ready(2), []);
    assert_eq!(app.phase(), AppPhase::Suspending);
    assert_eq!(app.ready(3), [Freeze]);
}

#[test]
fn an_app_hidden_while_it_starts_is_suspended_once_it_can_save() {
    use AppAction::*;
    let now = Instant::now();
    let mut quick = app();
    assert_eq!(quick.set_visible(false, now), []);
    assert_eq!(quick.connected(now), [Suspend(1)]);

    let mut shown = app();
    assert_eq!(shown.set_visible(false, now), []);
    assert_eq!(shown.set_visible(true, now), []);
    assert_eq!(shown.next_due(), None);
    assert_eq!(shown.connected(now), []);
    assert_eq!(shown.phase(), AppPhase::Running);

    // Otherwise an app could avoid being frozen by never connecting.
    let mut mute = app();
    assert_eq!(mute.set_visible(false, now), []);
    assert_eq!(mute.set_visible(false, now + SEC), []);
    assert_eq!(mute.tick(now + 10 * SEC), [Freeze]);
    assert_eq!(mute.set_visible(true, now), [Thaw]);
    assert_eq!(mute.phase(), AppPhase::Starting);
    assert_eq!(mute.set_visible(false, now), []);
    assert_eq!(mute.tick(now + 10 * SEC), [Freeze]);
    // Its message was already on the way.
    assert_eq!(mute.connected(now), []);
    assert_eq!(mute.set_visible(true, now), [Thaw, Resume]);
}

#[test]
fn an_app_can_save_before_it_ends_unless_it_is_frozen() {
    use AppAction::*;
    let now = Instant::now();
    let mut slow = app();
    slow.connected(now);
    slow.set_visible(false, now);
    assert_eq!(slow.stop(now + 90 * MS), [Stop(2)]);
    // The answer to `Suspend`.
    assert_eq!(slow.ready(1), []);
    assert_eq!(slow.stop(now + 95 * MS), []);
    assert_eq!(slow.set_visible(true, now), []);
    assert_eq!(slow.set_visible(false, now), []);
    assert_eq!(slow.next_due(), Some(now + 190 * MS));
    assert_eq!(slow.tick(now + 190 * MS), [Kill]);
    assert_eq!((slow.ready(2), slow.next_due()), (vec![], None));

    let mut quick = app();
    quick.connected(now);
    assert_eq!(quick.stop(now), [Stop(1)]);
    assert_eq!(quick.ready(1), [Kill]);
    assert_eq!(quick.ready(1), []);

    let mut frozen = app();
    frozen.connected(now);
    frozen.set_visible(false, now);
    frozen.ready(1);
    assert_eq!(frozen.stop(now), [Kill]);
    assert_eq!(frozen.phase(), AppPhase::Stopping);
    assert_eq!(frozen.set_visible(true, now), []);
}

/// What the app and the kernel see. The rules are checked again from this alone.
#[test]
fn random_events_never_leave_a_hidden_app_running() {
    use AppAction::*;
    let mut seen = [0u32; 6];
    for mut seed in 0..2_000u64 {
        let mut life = app();
        let mut now = Instant::now();
        let (mut connected, mut visible, mut frozen, mut killed) = (false, true, false, false);
        // The last request to save that still counts, whether it was to end, and its deadline.
        let mut asked: Option<(u64, bool, Instant)> = None;
        let mut last_number = 0;
        let mut stopping = false;
        // Since when a hidden app has been able to run without a request to save.
        let mut mute_since: Option<Instant> = None;
        for _ in 0..200 {
            let step = [0, 1, 40, 150, 12_000][random(&mut seed) as usize % 5];
            let then = now + (random(&mut seed) % (step + 1)) as u32 * MS;
            now = life.next_due().map_or(then, |due| then.min(due.max(now)));
            let mut ready = None;
            let actions = match random(&mut seed) % 8 {
                0 => {
                    connected = true;
                    life.connected(now)
                }
                1..=4 => {
                    visible = random(&mut seed).is_multiple_of(2);
                    life.set_visible(visible, now)
                }
                5 | 6 => {
                    let old = random(&mut seed) % 2;
                    ready = asked.filter(|(n, ..)| old == 0 && *n == last_number);
                    life.ready(last_number.saturating_sub(old))
                }
                _ if random(&mut seed).is_multiple_of(16) => {
                    let first = !std::mem::replace(&mut stopping, true);
                    let actions = life.stop(now);
                    let expected = match (first, frozen) {
                        (false, _) => vec![],
                        (true, true) => vec![Kill],
                        (true, false) => vec![Stop(last_number + 1)],
                    };
                    assert_eq!(actions, expected);
                    actions
                }
                _ => vec![],
            };
            for actions in [actions, life.tick(now)] {
                for action in actions {
                    assert!(!killed);
                    let due = asked.is_some_and(|(.., until)| until <= now);
                    match action {
                        Suspend(n) | Stop(n) => {
                            assert!(!frozen && n == last_number + 1);
                            assert!(connected || action == Stop(n));
                            last_number = n;
                            asked = Some((n, action == Stop(n), now + 100 * MS));
                        }
                        Resume => {
                            assert!(visible && connected && !frozen && !stopping);
                            asked = None;
                        }
                        Thaw => {
                            assert!(visible && std::mem::take(&mut frozen));
                        }
                        Freeze => {
                            assert!(!visible && !frozen && !stopping);
                            let mute = mute_since.is_some_and(|t| now >= t + 10 * SEC);
                            assert!(ready.is_some() || due || (asked.is_none() && mute));
                            frozen = true;
                            asked = None;
                        }
                        SetLow(_) => panic!("no right to go on"),
                        Kill => {
                            assert!(stopping && (frozen || ready.is_some() || due));
                            killed = true;
                            asked = None;
                        }
                    }
                }
            }
            seen[life.phase() as usize] += 1;
            // What must be true after every event.
            assert!(asked.is_none_or(|(.., until)| until > now), "too late");
            assert!(!stopping || killed || asked.is_some_and(|(_, stop, _)| stop));
            if !stopping {
                assert!(!visible || !frozen);
                assert!(
                    visible || frozen || !connected || asked.is_some(),
                    "runs hidden"
                );
            }
            let mute = !visible && !connected && !frozen && !stopping;
            mute_since = mute.then(|| mute_since.unwrap_or(now));
            let due = asked.map(|(.., until)| until);
            assert_eq!(life.next_due(), due.or(mute_since.map(|t| t + 10 * SEC)));
        }
    }
    assert_eq!(seen[AppPhase::Background as usize], 0);
    seen[AppPhase::Background as usize] = u32::MAX;
    assert!(seen.iter().all(|&n| n > 5_000), "{seen:?}");
}

#[test]
fn an_app_with_the_right_goes_on_in_the_background() {
    use AppAction::*;
    let now = Instant::now();
    let new = || AppLife::new(100 * MS, 10 * SEC, true);
    let mut app = new();
    // Its share is small at once, not only when it has connected.
    assert_eq!(app.set_visible(false, now), [SetLow(true)]);
    assert_eq!(app.next_due(), None);
    assert_eq!(app.connected(now), []);
    assert_eq!(app.phase(), AppPhase::Background);
    assert_eq!(app.set_visible(false, now), []);
    assert_eq!((app.next_due(), app.frozen_since()), (None, None));
    assert_eq!(app.set_visible(true, now), [SetLow(false)]);
    assert_eq!(app.set_visible(true, now), []);
    assert_eq!(app.phase(), AppPhase::Running);
    assert_eq!(app.set_visible(false, now), [SetLow(true)]);
    assert_eq!(app.stop(now), [Stop(1)]);
    assert_eq!(app.set_visible(true, now), []);
    assert_eq!(app.ready(1), [Kill]);
}

#[test]
fn memory_comes_from_the_frozen_app_that_was_hidden_first() {
    let now = Instant::now();
    let mut apps: Vec<_> = (0..5).map(|_| app()).collect();
    apps.push(AppLife::new(100 * MS, 10 * SEC, true));
    let mut hide = |i: usize, at: u32, saved: bool| {
        apps[i].connected(now);
        apps[i].set_visible(false, now + at * MS);
        if saved {
            apps[i].ready(1);
        }
    };
    // Hidden first, but still saving.
    hide(0, 1, false);
    // Shown again and hidden once more, so not the first any more.
    hide(1, 2, true);
    hide(2, 5, true);
    hide(3, 4, true);
    hide(5, 3, true);
    apps[1].set_visible(true, now + 10 * MS);
    apps[1].set_visible(false, now + 11 * MS);
    apps[1].ready(2);
    let mut left: BTreeMap<_, _> = (0u64..).zip(&apps).collect();
    let mut order = vec![];
    while let Some(id) = longest_hidden(left.iter().map(|(&id, &app)| (id, app))) {
        order.push(id);
        left.remove(&id);
    }
    assert_eq!(order, [3, 2, 1]);
}

#[test]
fn random_crashes_match_the_full_history() {
    use frt_broker::life::{Crashes, Restart};
    for mut seed in 0..2_000 {
        let mut history = Vec::new();
        let mut crashes = Crashes::default();
        let mut now = Instant::now();
        let mut locked = false;
        for _ in 0..200 {
            now += [0, 1, 29, 30, 59, 60, 61][random(&mut seed) as usize % 7] * SEC;
            if random(&mut seed).is_multiple_of(9) {
                history.clear();
                locked = false;
                crashes.opened();
            }
            history.push(now);
            locked |= history.iter().filter(|&&t| t + 60 * SEC > now).count() >= 3;
            let visible = random(&mut seed).is_multiple_of(2);
            let background = random(&mut seed).is_multiple_of(3);
            let expected = match (locked, visible, background) {
                (true, ..) => Restart::StayClosed,
                (false, false, false) => Restart::WhenShown,
                _ => Restart::Now,
            };
            assert_eq!(crashes.crashed(now, visible, background), expected);
        }
    }
}
