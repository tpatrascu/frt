//! Events of which only the newest one counts.
//!
//! The channel sends such an event once, and drops all others until it is told to go on. That is
//! right for "something has changed", but these have values: an app that heard only the first of two
//! sizes would keep the wrong one. So the newest value waits here until the app has reacted.

#[derive(Debug)]
pub struct Newest<T> {
    waits: Option<T>,
    last: Option<T>,
    /// The app has not reacted to the last one yet.
    sent: bool,
}

impl<T> Default for Newest<T> {
    fn default() -> Self {
        Self {
            waits: None,
            last: None,
            sent: false,
        }
    }
}

impl<T: Clone + PartialEq> Newest<T> {
    pub fn set(&mut self, value: T) {
        self.waits = Some(value);
    }

    /// The app has called, so it has read what was sent before.
    pub fn reacted(&mut self) {
        self.sent = false;
    }

    /// What is to be sent now.
    pub fn take(&mut self) -> Option<T> {
        if self.sent {
            return None;
        }
        let value = self.waits.take()?;
        // An app does nothing about a value that it has already. It would never react, and never hear
        // of another one.
        if self.last.as_ref() == Some(&value) {
            return None;
        }
        self.sent = true;
        self.last = Some(value.clone());
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_that_the_app_has_is_not_sent_again() {
        let mut size = Newest::default();
        size.set(1);
        assert_eq!(size.take(), Some(1));
        // While the app is busy, it changes and changes back.
        size.set(2);
        size.set(1);
        assert_eq!(size.take(), None);
        size.reacted();
        assert_eq!(size.take(), None);
        size.set(3);
        assert_eq!(size.take(), Some(3));
    }

    #[test]
    fn the_newest_value_always_arrives() {
        let mut size = Newest::default();
        size.set(1);
        assert_eq!(size.take(), Some(1));
        size.set(2);
        size.set(3);
        assert_eq!(size.take(), None);
        size.reacted();
        assert_eq!(size.take(), Some(3));
        size.reacted();
        assert_eq!(size.take(), None);
    }
}
