//! The questions to the user. Pure, as [`crate::life`]: calls and times go in, and answers come out.
//!
//! At most one question is open, the oldest one. It stays the same until it is answered or gone, also
//! if the UI service ends in between.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::names::fit;
use crate::shell_proto::{Choice, Prompt, PromptKind};

/// Nobody has read a question that is so new. A click in this time was meant for something else.
pub const TOO_EARLY: Duration = Duration::from_millis(500);

struct Waiting<W> {
    prompt: Prompt,
    who: W,
    /// When this UI service got it.
    since: Option<Instant>,
}

/// `W` is whoever waits for an answer.
pub struct Asks<W> {
    /// Numbers are never used again.
    last: u64,
    waiting: VecDeque<Waiting<W>>,
}

/// What comes of an answer.
#[derive(Debug, PartialEq)]
pub enum Answered<W> {
    Done(W, Choice),
    /// The question stays open.
    TooEarly,
    /// It was answered already, or nobody asks it anymore.
    Gone,
    /// It allows something that was not asked for. The question stays open.
    Wrong,
}

impl<W> Default for Asks<W> {
    fn default() -> Self {
        Self {
            last: 0,
            waiting: VecDeque::new(),
        }
    }
}

impl<W> Asks<W> {
    /// Returns the number of the question, which replaces the one in `prompt`. Long names are cut.
    /// `None` if it does not fit into a message even then.
    pub fn add(&mut self, mut prompt: Prompt, who: W) -> Option<u64> {
        prompt.number = self.last + 1;
        if !fit(&mut prompt) {
            return None;
        }
        self.last += 1;
        self.waiting.push_back(Waiting {
            prompt,
            who,
            since: None,
        });
        Some(self.last)
    }

    /// The number of the open question.
    pub fn open(&self) -> Option<u64> {
        self.waiting.front().map(|waiting| waiting.prompt.number)
    }

    /// The UI service gets the open question.
    pub fn hand_out(&mut self, now: Instant) -> Option<&Prompt> {
        let open = self.waiting.front_mut()?;
        open.since.get_or_insert(now);
        Some(&open.prompt)
    }

    pub fn answer(&mut self, number: u64, choice: Choice, now: Instant) -> Answered<W> {
        let Some(open) = self.waiting.front() else {
            return Answered::Gone;
        };
        if open.prompt.number != number {
            return Answered::Gone;
        }
        if let Choice::Allow { spaces } = &choice {
            let is_early = |since: Instant| now.duration_since(since) < TOO_EARLY;
            // Nobody can answer a question that this UI service does not have.
            if open.since.is_none_or(is_early) {
                return Answered::TooEarly;
            }
            if !offers(&open.prompt.kind, spaces) {
                return Answered::Wrong;
            }
        }
        match self.waiting.pop_front() {
            Some(open) => Answered::Done(open.who, choice),
            None => Answered::Gone,
        }
    }

    /// Nobody waits for the answer anymore.
    pub fn withdraw(&mut self, number: u64) -> Option<W> {
        let mut all = self.waiting.iter();
        let at = all.position(|waiting| waiting.prompt.number == number)?;
        self.waiting.remove(at).map(|waiting| waiting.who)
    }

    /// The UI service has ended. The next one shows the question in a new window, and so the time to
    /// read it begins again.
    pub fn taken_back(&mut self) {
        if let Some(open) = self.waiting.front_mut() {
            open.since = None;
        }
    }

    /// The broker ends.
    pub fn clear(&mut self) {
        self.waiting.clear();
    }
}

/// Whether the user could choose these spaces. If there are any, at least one is needed, because an
/// empty list must never be taken for all of them.
fn offers(kind: &PromptKind, chosen: &[u64]) -> bool {
    match kind {
        PromptKind::Item { spaces, .. } => {
            let is_offered = |id| spaces.iter().any(|space| space.id == id);
            chosen.is_empty() == spaces.is_empty() && chosen.iter().all(|&id| is_offered(id))
        }
        PromptKind::Grows { .. } => chosen.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::{app_name, person_name, space_name};
    use frt_sync::crypto::PersonKey;

    fn item(spaces: &[u64]) -> Prompt {
        let spaces = spaces.iter().map(|&id| space_name("tasks", id));
        Prompt {
            number: 0,
            app: app_name(1, "Tasks"),
            launch: 1,
            kind: PromptKind::Item {
                needs: "read history".into(),
                spaces: spaces.collect(),
            },
            reason: None,
            paths: vec![],
            more: 0,
        }
    }

    fn allow(spaces: &[u64]) -> Choice {
        let spaces = spaces.to_vec();
        Choice::Allow { spaces }
    }

    #[test]
    fn the_oldest_question_stays_open_until_it_is_answered() {
        let now = Instant::now();
        let mut asks = Asks::default();
        assert_eq!(asks.hand_out(now), None);
        let numbers = ["a", "b", "c"].map(|who| asks.add(item(&[]), who).unwrap());
        assert_eq!(numbers, [1, 2, 3]);
        assert_eq!(asks.open(), Some(1));
        // An answer to another question does not count for this one.
        for number in [0, 2, 9] {
            assert_eq!(asks.answer(number, Choice::Deny, now), Answered::Gone);
        }
        assert_eq!(asks.hand_out(now).unwrap().number, 1);
        assert_eq!(asks.hand_out(now).unwrap().number, 1);
        // A no is never too early.
        let done = Answered::Done("a", Choice::Deny);
        assert_eq!(asks.answer(1, Choice::Deny, now), done);
        assert_eq!(asks.answer(1, Choice::Deny, now), Answered::Gone);
        // One that is gone does not come up, and its number does not come again.
        assert_eq!(asks.withdraw(2), Some("b"));
        assert_eq!(asks.withdraw(2), None);
        assert_eq!(asks.open(), Some(3));
        assert_eq!(asks.withdraw(3), Some("c"));
        assert_eq!(asks.open(), None);
        assert_eq!(asks.add(item(&[]), "d"), Some(4));
    }

    #[test]
    fn nobody_can_allow_what_they_have_not_read() {
        let start = Instant::now();
        let mut asks = Asks::default();
        asks.add(item(&[]), ());
        asks.add(item(&[]), ());
        // Nobody has it yet, however long it waits.
        let mut now = start + 9 * TOO_EARLY;
        assert_eq!(asks.answer(1, allow(&[]), now), Answered::TooEarly);
        asks.hand_out(now);
        now += TOO_EARLY / 2;
        // Fetching it again does not begin anew.
        asks.hand_out(now);
        assert_eq!(asks.answer(1, allow(&[]), now), Answered::TooEarly);
        // A new window does.
        asks.taken_back();
        asks.hand_out(now);
        now += TOO_EARLY - Duration::from_millis(1);
        assert_eq!(asks.answer(1, allow(&[]), now), Answered::TooEarly);
        now += Duration::from_millis(1);
        let done = Answered::Done((), allow(&[]));
        assert_eq!(asks.answer(1, allow(&[]), now), done);
        // The time of the first question does not count for the second one.
        asks.hand_out(now);
        assert_eq!(asks.answer(2, allow(&[]), now), Answered::TooEarly);
        let done = Answered::Done((), Choice::Close);
        assert_eq!(asks.answer(2, Choice::Close, now), done);
    }

    #[test]
    fn only_what_was_offered_can_be_allowed() {
        let person = person_name(&PersonKey([1; 32]));
        let grows = Prompt {
            kind: PromptKind::Grows {
                space: space_name("tasks", 4),
                who: person,
                own: true,
            },
            ..item(&[])
        };
        for (prompt, chosen, is_right) in [
            (item(&[4, 5]), &[5][..], true),
            (item(&[4, 5]), &[4, 5], true),
            (item(&[4, 5]), &[4, 6], false),
            (item(&[4, 5]), &[], false),
            (item(&[]), &[4], false),
            (item(&[]), &[], true),
            (grows.clone(), &[4], false),
            (grows, &[], true),
        ] {
            let now = Instant::now();
            let mut asks = Asks::default();
            asks.add(prompt, ());
            asks.hand_out(now);
            let answered = asks.answer(1, allow(chosen), now + TOO_EARLY);
            match is_right {
                true => assert_eq!(answered, Answered::Done((), allow(chosen))),
                false => {
                    assert_eq!(answered, Answered::Wrong);
                    assert_eq!(asks.open(), Some(1));
                }
            }
        }
    }
}
