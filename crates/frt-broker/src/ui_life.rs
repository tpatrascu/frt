//! When the UI service is started. Pure, as [`crate::life`]: events and times go in, and a decision
//! comes out.

use std::time::{Duration, Instant};

/// Its exit code if there is no desktop that it can work with.
pub const NO_DESKTOP: i32 = 3;

const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// Who ran for this long has not failed at its start, so the next pause is short again.
const RAN_WELL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nobody needs a window.
    Idle,
    Running {
        since: Instant,
    },
    Pause {
        until: Instant,
    },
    /// Trying again does not help. Only a new wish of the user does.
    NoDesktop,
}

#[derive(Debug)]
pub struct UiLife {
    state: State,
    next_pause: Duration,
}

impl Default for UiLife {
    fn default() -> Self {
        Self {
            state: State::Idle,
            next_pause: FIRST_PAUSE,
        }
    }
}

impl UiLife {
    /// The user opens a window. Returns true if the service is to be started for it now.
    pub fn wanted(&mut self, now: Instant) -> bool {
        let starts = matches!(self.state, State::Idle | State::NoDesktop);
        if starts {
            self.state = State::Running { since: now };
        }
        starts
    }

    /// It has ended, with this code. Without one, a signal has ended it.
    pub fn ended(&mut self, code: Option<i32>, needed: bool, now: Instant) {
        let State::Running { since } = self.state else {
            return;
        };
        if now.duration_since(since) >= RAN_WELL {
            self.next_pause = FIRST_PAUSE;
        }
        self.state = if code == Some(NO_DESKTOP) {
            State::NoDesktop
        } else if needed {
            let until = now + self.next_pause;
            self.next_pause = (self.next_pause * 2).min(LONGEST_PAUSE);
            State::Pause { until }
        } else {
            State::Idle
        };
    }

    /// Returns true if a pause is over and the service is to be started now.
    pub fn tick(&mut self, now: Instant) -> bool {
        let is_over = matches!(self.state, State::Pause { until } if until <= now);
        if is_over {
            self.state = State::Running { since: now };
        }
        is_over
    }

    /// When to call [`tick`](Self::tick) again.
    pub fn next(&self) -> Option<Instant> {
        match self.state {
            State::Pause { until } => Some(until),
            _ => None,
        }
    }

    pub fn has_no_desktop(&self) -> bool {
        self.state == State::NoDesktop
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRASHED: Option<i32> = None;

    #[test]
    fn it_starts_with_the_first_window_and_only_once() {
        let now = Instant::now();
        let mut life = UiLife::default();
        assert!(!life.tick(now));
        assert!(life.wanted(now));
        assert!(!life.wanted(now));
    }

    #[test]
    fn pauses_grow_until_it_has_run_well() {
        let mut now = Instant::now();
        let mut life = UiLife::default();
        life.wanted(now);
        let mut pauses = Vec::new();
        for _ in 0..11 {
            life.ended(CRASHED, true, now);
            let until = life.next().unwrap();
            assert!(!life.tick(until - Duration::from_millis(1)));
            // Another window does not make the pause shorter.
            assert!(!life.wanted(now));
            pauses.push((until - now).as_millis());
            now = until;
            assert!(life.tick(now));
        }
        let expected = [
            100, 200, 400, 800, 1_600, 3_200, 6_400, 12_800, 25_600, 30_000, 30_000,
        ];
        assert_eq!(pauses, expected);
        now += RAN_WELL;
        life.ended(CRASHED, true, now);
        assert_eq!(life.next(), Some(now + FIRST_PAUSE));
    }

    #[test]
    fn without_a_desktop_only_the_user_starts_it_again() {
        let now = Instant::now();
        let mut life = UiLife::default();
        life.wanted(now);
        life.ended(Some(NO_DESKTOP), true, now);
        assert!(life.has_no_desktop());
        assert_eq!(life.next(), None);
        assert!(!life.tick(now + LONGEST_PAUSE));
        assert!(life.wanted(now));
    }

    #[test]
    fn nobody_starts_it_for_no_window() {
        let now = Instant::now();
        let mut life = UiLife::default();
        life.wanted(now);
        life.ended(Some(0), false, now);
        assert_eq!(life.next(), None);
        assert!(life.wanted(now));
    }
}
