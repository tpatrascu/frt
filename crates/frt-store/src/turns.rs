//! Who has the next turn on the thread that writes.
//!
//! Turns are fair by the time that they take, not by their number. Otherwise three apps with batches
//! of half a second would make everybody else wait for all three of them, again and again.
//!
//! Everybody has an account of the time that they have used. The next turn goes to whoever would
//! have used the least after it, if it takes as long as their long ones did lately. So an app with
//! short batches only waits for the one that is running, and one with long batches still gets its
//! turn once the others have used as much time.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::grant::AppId;

/// Whoever wants to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    /// Changes from other devices, and spaces.
    Sync,
    /// Changes no rows, but must not meet a transaction.
    Housekeeping,
    App(AppId),
    /// Only has a turn while nobody else waits.
    Preview(AppId),
}

impl Source {
    /// Otherwise an app could hold up the others twice, with a preview and a batch.
    fn account(self) -> Self {
        match self {
            Source::Preview(app) => Source::App(app),
            other => other,
        }
    }
}

/// With each turn, a long one from before counts by one part in so many less.
const FORGET: u32 = 32;

#[derive(Debug, Clone, Copy, Default)]
struct Account {
    used: Duration,
    /// What the next turn could take.
    expected: Duration,
    /// Decides between equal ones.
    last_turn: u64,
}

#[derive(Debug)]
pub(crate) struct Turns {
    /// No turn counts for more. If one takes longer, the disk is slow, and whoever had it can do
    /// nothing about that. Hostile apps that only compute would never pay for the disk.
    longest: Duration,
    accounts: BTreeMap<Source, Account>,
    /// The least that anybody who waited had used at the last turn. Whoever comes begins with at least
    /// this, so nobody can save up time by not writing.
    now: Duration,
    count: u64,
}

impl Turns {
    pub(crate) fn new(longest: Duration) -> Self {
        Self {
            longest,
            accounts: BTreeMap::new(),
            now: Duration::ZERO,
            count: 0,
        }
    }

    /// Somebody begins to wait, or waits for one more turn.
    pub(crate) fn wait(&mut self, source: Source) {
        let account = self.accounts.entry(source.account()).or_default();
        account.used = account.used.max(self.now);
    }

    /// Choose the next one of those who wait. [`Self::end`] must follow.
    pub(crate) fn next(&mut self, waiting: impl Iterator<Item = Source> + Clone) -> Option<Source> {
        let account = |source: Source| {
            let account = self.accounts.get(&source.account());
            account.copied().unwrap_or_default()
        };
        let is_preview = |source: &Source| matches!(source, Source::Preview(_));
        let next = waiting.clone().min_by_key(|source| {
            let account = account(*source);
            let ends = account.used + account.expected;
            (is_preview(source), ends, account.last_turn)
        })?;
        // A preview can wait for ever, and must not hold back the time for all others.
        let count = waiting.filter(|source| is_preview(source) == is_preview(&next));
        let least = count.map(|source| account(source).used).min();
        self.now = self.now.max(least.unwrap_or_default());
        self.wait(next);
        self.count += 1;
        if let Some(account) = self.accounts.get_mut(&next.account()) {
            account.last_turn = self.count;
        }
        Some(next)
    }

    pub(crate) fn end(&mut self, source: Source, took: Duration) {
        let took = took.min(self.longest);
        if let Some(account) = self.accounts.get_mut(&source.account()) {
            account.used += took;
            let before = account.expected - account.expected / FORGET;
            account.expected = before.max(took);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    const MODEST: Source = Source::App(AppId(1));

    fn hostile(no: u64) -> Source {
        Source::App(AppId(10 + no))
    }

    /// Runs turns, each of which takes a fixed time. Whoever is in `always` waits again at once.
    /// Returns what the modest app has waited for each of its batches, one every 100 ms. They take
    /// `batch`, and the one with this number takes 5 s.
    fn play(always: &[(Source, Duration)], batch: Duration, slow: usize) -> Vec<Duration> {
        let mut turns = Turns::new(ms(500));
        let (mut now, mut comes) = (Duration::ZERO, Duration::ZERO);
        let mut waited = Vec::new();
        always.iter().for_each(|(source, _)| turns.wait(*source));
        while now < ms(120_000) {
            if comes <= now {
                turns.wait(MODEST);
            }
            let modest = (comes <= now).then_some(MODEST);
            let waiting = always.iter().map(|(source, _)| *source).chain(modest);
            let Some(source) = turns.next(waiting) else {
                now = comes;
                continue;
            };
            let took = if source == MODEST {
                waited.push(now - comes);
                let took = if waited.len() == slow {
                    ms(5_000)
                } else {
                    batch
                };
                comes = now + took + ms(100);
                took
            } else {
                let took = always.iter().find(|(other, _)| *other == source);
                took.map_or(Duration::ZERO, |(_, took)| *took)
            };
            now += took;
            turns.end(source, took);
            turns.wait(source);
        }
        waited
    }

    #[test]
    fn short_batches_wait_only_for_the_running_one() {
        for count in 1..20 {
            let always: Vec<_> = (0..count).map(|no| (hostile(no), ms(500))).collect();
            let waited = play(&always, ms(3), usize::MAX);
            // At first, nobody knows who is hostile.
            let known = &waited[waited.len().min(1)..];
            assert!(known.len() > 100, "{count}: {waited:?}");
            let longest = known.iter().max();
            assert!(longest <= Some(&ms(500)), "{count}: {longest:?}");
        }
    }

    #[test]
    fn a_slow_disk_costs_no_more_than_the_longest_turn() {
        let always = [0, 1, 2].map(|no| (hostile(no), ms(500)));
        let waited = play(&always, ms(20), 50);
        assert!(waited.len() > 150, "{waited:?}");
        // One batch of each hostile app, and one more until its own long one counts for less.
        assert!(waited[50] <= ms(1_500), "{waited:?}");
        assert!(waited[51] <= ms(1_000), "{waited:?}");
        assert!(
            waited[52..].iter().all(|time| *time <= ms(500)),
            "{waited:?}"
        );
    }

    #[test]
    fn everybody_gets_the_same_time() {
        let always = [
            (hostile(0), ms(500)),
            (hostile(1), ms(20)),
            (hostile(2), ms(1)),
        ];
        let mut turns = Turns::new(ms(500));
        let mut used = [Duration::ZERO; 3];
        always.iter().for_each(|(source, _)| turns.wait(*source));
        for _ in 0..50_000 {
            let source = turns
                .next(always.iter().map(|(source, _)| *source))
                .unwrap();
            let no = always
                .iter()
                .position(|(other, _)| *other == source)
                .unwrap();
            turns.end(source, always[no].1);
            turns.wait(source);
            used[no] += always[no].1;
        }
        let (least, most) = (used.iter().min().unwrap(), used.iter().max().unwrap());
        assert!(*most - *least <= ms(1_000), "{used:?}");
        assert!(*least > ms(10_000), "{used:?}");
    }

    /// Also not by only sending batches for a short time.
    #[test]
    fn nobody_saves_up_time() {
        let mut turns = Turns::new(ms(500));
        turns.wait(hostile(0));
        for _ in 0..100 {
            turns.next([hostile(0)].into_iter());
            turns.end(hostile(0), ms(100));
            turns.wait(hostile(0));
        }
        // Comes for the first time, or after a long pause.
        turns.wait(MODEST);
        let mut own = 0;
        while turns.next([hostile(0), MODEST].into_iter()) == Some(MODEST) {
            turns.end(MODEST, ms(100));
            turns.wait(MODEST);
            own += 1;
        }
        assert!((1..=2).contains(&own), "{own}");
    }

    #[test]
    fn a_preview_uses_the_time_of_its_app_and_comes_last() {
        let mut turns = Turns::new(ms(500));
        let preview = Source::Preview(AppId(10));
        turns.wait(preview);
        turns.wait(MODEST);
        assert_eq!(turns.next([preview, MODEST].into_iter()), Some(MODEST));
        turns.end(MODEST, ms(400));
        turns.wait(MODEST);
        assert_eq!(turns.next([preview, MODEST].into_iter()), Some(MODEST));
        turns.end(MODEST, ms(1));
        assert_eq!(turns.next([preview].into_iter()), Some(preview));
        turns.end(preview, ms(500));
        // Now a batch of the app comes after those of the others.
        let batch = Source::App(AppId(10));
        turns.wait(batch);
        turns.wait(MODEST);
        assert_eq!(turns.next([batch, MODEST].into_iter()), Some(MODEST));
    }

    /// An app that has made a large import is not at a disadvantage for ever.
    #[test]
    fn long_turns_are_forgotten() {
        let mut turns = Turns::new(ms(500));
        turns.wait(MODEST);
        for took in [vec![ms(500)], vec![ms(1); 200]].concat() {
            turns.next([MODEST].into_iter());
            turns.end(MODEST, took);
        }
        assert!(turns.accounts[&MODEST].expected < ms(5));
    }
}
