//! What disturbs a run, chosen by its seed.
//!
//! Each choice depends only on the seed, on what it is about, and on how often the same was asked
//! before. So a run can be repeated, and leaving out one disturbance changes the others as little as
//! possible.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

/// More would only make a run long. A test also has to come to rest.
const MAX_DISTURBANCES: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Kind {
    /// Time passes before the next line of the test.
    Pass,
    /// A message needs longer, so others can be faster.
    Delay,
    /// A message arrives twice.
    Repeat,
    /// The connection breaks before a message arrives. It and all others on their way are lost.
    Break,
    /// A store ends after a message and starts again.
    Restart,
    /// All messages to a device need longer.
    Slow,
    /// The clock of a device is wrong.
    Clock,
}

/// How likely each kind is in thousandths: in a run that disturbs a little, more, or a lot.
const CHANCES: [(Kind, [u64; 3]); 7] = [
    (Kind::Pass, [200, 500, 900]),
    (Kind::Delay, [100, 300, 700]),
    (Kind::Repeat, [30, 100, 300]),
    (Kind::Break, [20, 60, 150]),
    (Kind::Restart, [20, 60, 150]),
    (Kind::Slow, [200, 500, 800]),
    (Kind::Clock, [300, 600, 1_000]),
];

/// A device, or a message from one to another.
pub(crate) type About = (usize, usize);

/// One disturbance: its kind, whom it is about, and how often this was asked before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Key {
    pub kind: Kind,
    pub about: About,
    pub count: u32,
}

pub(crate) struct Choices {
    seed: u64,
    /// Nothing is disturbed before.
    pub active: Cell<bool>,
    /// While a run is made shorter, everything else is left out.
    only: Option<BTreeSet<Key>>,
    asked: RefCell<BTreeMap<(Kind, About), u32>>,
    made: RefCell<BTreeSet<Key>>,
}

impl Choices {
    /// `None` is the simple run.
    pub fn new(seed: Option<u32>, active: bool, only: Option<BTreeSet<Key>>) -> Self {
        let only = match seed {
            Some(_) => only,
            None => Some(BTreeSet::new()),
        };
        Self {
            seed: seed.unwrap_or_default().into(),
            active: Cell::new(active),
            only,
            asked: RefCell::default(),
            made: RefCell::default(),
        }
    }

    /// Whether this happens now. If it does, the number says how much, or how long.
    pub fn ask(&self, kind: Kind, about: About) -> Option<Amount> {
        if !self.active.get() {
            return None;
        }
        let count = {
            let mut asked = self.asked.borrow_mut();
            let count = asked.entry((kind, about)).or_default();
            *count += 1;
            *count
        };
        let key = Key { kind, about, count };
        if self.only.as_ref().is_some_and(|only| !only.contains(&key))
            || self.made.borrow().len() >= MAX_DISTURBANCES
        {
            return None;
        }
        let about = [about.0 as u64, about.1 as u64, u64::from(count)];
        let mut random = [kind as u64, about[0], about[1], about[2]]
            .into_iter()
            .fold(mix(self.seed), |hash, next| mix(hash ^ next));
        if random % 1_000 >= self.chance(kind) {
            return None;
        }
        random = mix(random);
        self.made.borrow_mut().insert(key);
        Some(Amount(random))
    }

    /// Most runs disturb only a little, and leave out some kinds completely. A run with everything
    /// would hide mistakes that need something to work.
    fn chance(&self, kind: Kind) -> u64 {
        let random = mix(mix(self.seed ^ 0xc4a2_c351) ^ kind as u64) % 100;
        let chances = CHANCES.iter().find(|(other, _)| *other == kind);
        let chances = chances.expect("each kind has chances").1;
        match random {
            0..35 => 0,
            35..70 => chances[0],
            70..90 => chances[1],
            _ => chances[2],
        }
    }

    pub fn made(&self) -> BTreeSet<Key> {
        self.made.borrow().clone()
    }
}

/// How much, from the random number of a choice.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Amount(u64);

impl Amount {
    /// Up to about four seconds, mostly much less, because the store has timers of 50 ms to 60 s.
    pub fn ms(self) -> u64 {
        let size = 1 << (self.0 % 12);
        size + (self.0 >> 8) % size
    }

    /// Up to a day, in both directions.
    pub fn clock_ms(self) -> i64 {
        const DAY: u64 = 24 * 60 * 60 * 1_000;
        let ms = i64::try_from(self.0 % (2 * DAY + 1)).unwrap_or_default();
        ms - DAY as i64
    }
}

/// The seed of a run. It depends on nothing else, so everybody has the same runs.
pub(crate) fn seed_of(test: &str, run: u32) -> u32 {
    let hash = test
        .bytes()
        .fold(0, |hash, byte| mix(hash ^ u64::from(byte)));
    (mix(hash ^ (u64::from(run) << 8)) >> 32) as u32
}

/// The end of splitmix64.
fn mix(value: u64) -> u64 {
    let value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [Kind; 7] = [
        Kind::Pass,
        Kind::Delay,
        Kind::Repeat,
        Kind::Break,
        Kind::Restart,
        Kind::Slow,
        Kind::Clock,
    ];

    fn ask_all(choices: &Choices) -> Vec<Option<u64>> {
        let all = (0..2_000).map(|no| (KINDS[no % 7], (no / 7 % 3, no / 21 % 3)));
        all.map(|(kind, about)| choices.ask(kind, about).map(Amount::ms))
            .collect()
    }

    #[test]
    fn the_same_seed_chooses_the_same() {
        let of = |seed| ask_all(&Choices::new(Some(seed), true, None));
        assert_eq!(of(7), of(7));
        assert!((0..50).filter(|&seed| of(seed) != of(seed + 1)).count() > 45);
    }

    #[test]
    fn the_simple_run_and_the_time_before_have_no_disturbance() {
        for choices in [
            Choices::new(None, true, None),
            Choices::new(Some(3), false, None),
        ] {
            assert!(ask_all(&choices).iter().all(Option::is_none));
            assert!(choices.made().is_empty());
        }
    }

    /// Otherwise a run could not be made shorter step by step.
    #[test]
    fn leaving_one_out_changes_no_other() {
        let mut compared = 0;
        for seed in 0..30 {
            let all = Choices::new(Some(seed), true, None);
            let expected = ask_all(&all);
            let mut some = all.made();
            if some.len() >= MAX_DISTURBANCES {
                continue;
            }
            let Some(left_out) = some.iter().nth(some.len() / 2).copied() else {
                continue;
            };
            some.remove(&left_out);
            let found = Choices::new(Some(seed), true, Some(some.clone()));
            let found_all = ask_all(&found);
            let different = expected.iter().zip(&found_all).filter(|(a, b)| a != b);
            assert_eq!(different.count(), 1);
            assert_eq!(found.made(), some);
            compared += 1;
        }
        assert!(compared > 10, "{compared}");
    }

    #[test]
    fn most_runs_disturb_only_a_little() {
        let count = |seed| {
            let choices = Choices::new(Some(seed), true, None);
            // As many questions as a small test has.
            for no in 0..70 {
                _ = choices.ask(KINDS[no % 7], (no / 7 % 3, 0));
            }
            choices.made().len()
        };
        let mut counts: Vec<_> = (0..500).map(count).collect();
        counts.sort_unstable();
        assert!(counts[250] <= 12, "the median is {}", counts[250]);
        assert!(counts[480] >= 15, "only {} in the worst", counts[480]);
        // Each kind occurs, and is missing in some runs.
        for kind in KINDS {
            let chances = (0..200).map(|seed| Choices::new(Some(seed), true, None).chance(kind));
            let without = chances.filter(|chance| *chance == 0).count();
            assert!((40..100).contains(&without), "{kind:?}: {without}");
        }
    }

    #[test]
    fn amounts_have_a_limit() {
        for random in (0..10_000).map(mix) {
            let amount = Amount(random);
            assert!((1..4_096).contains(&amount.ms()));
            assert!(amount.clock_ms().abs() <= 86_400_000);
        }
    }
}
