//! When a picture will probably be seen.

/// What is known about the screen of a window. All times are those of the desktop, in nanoseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Clock {
    /// The last time that a picture was seen.
    seen: u64,
    /// From one picture to the next. Zero if it is not known.
    refresh: u64,
}

impl Clock {
    pub fn seen(&mut self, at: u64, refresh: u32) {
        (self.seen, self.refresh) = (at, refresh.into());
    }

    /// For something that is drawn now. Zero if nobody knows.
    ///
    /// The desktop puts its picture together a few milliseconds before it is seen. So whatever begins
    /// in the last quarter comes with the next picture but one.
    pub fn next(&self, now: u64) -> u64 {
        if self.refresh == 0 {
            return 0;
        }
        let ready = now + self.refresh / 4;
        let passed = ready.saturating_sub(self.seen).div_ceil(self.refresh);
        self.seen + passed.max(1) * self.refresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_seen_at_the_next_refresh_that_it_can_reach() {
        let mut clock = Clock::default();
        assert_eq!(clock.next(5), 0, "nothing is known");
        clock.seen(1_000, 100);
        for (now, expected) in [
            (1_000, 1_100),
            (1_075, 1_100),
            (1_076, 1_200),
            // Nothing was drawn for long.
            (9_010, 9_100),
            // The clocks do not agree.
            (500, 1_100),
        ] {
            assert_eq!(clock.next(now), expected, "{now}");
        }
    }
}
