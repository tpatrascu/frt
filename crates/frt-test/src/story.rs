//! What has happened in a run, in words and for comparing two runs.

use std::cell::RefCell;
use std::fmt::Write;

use frt_sync::message::{Message, WireMessage};

/// A longer story shows only its end.
const MAX_LINES: usize = 40;

#[derive(Default)]
pub(crate) struct Story {
    lines: RefCell<Vec<Line>>,
    letters: RefCell<Vec<Arrived>>,
}

struct Line {
    who: String,
    what: String,
    /// What came of it, or what was special.
    note: String,
}

/// A message that has arrived. Two runs with the same seed have the same list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrived {
    pub at_ms: u64,
    pub from: String,
    pub to: String,
    /// Of everything in it that is not random, such as a key that is used once.
    pub hash: [u8; 32],
}

impl Story {
    pub fn add(&self, who: &str, what: impl Into<String>, note: impl Into<String>) {
        self.lines.borrow_mut().push(Line {
            who: who.into(),
            what: what.into(),
            note: note.into(),
        });
    }

    pub fn arrived(&self, at_ms: u64, (from, to): (&str, &str), message: &WireMessage) {
        self.letters.borrow_mut().push(Arrived {
            at_ms,
            from: from.into(),
            to: to.into(),
            hash: content(message),
        });
    }

    pub fn take_letters(&self) -> Vec<Arrived> {
        self.letters.take()
    }

    /// One line for each event, in columns.
    pub fn text(&self) -> String {
        let lines = self.lines.borrow();
        let width = |of: fn(&Line) -> &str, max: usize| {
            let widths = lines.iter().map(|line| of(line).chars().count());
            widths.filter(|width| *width <= max).max().unwrap_or(0)
        };
        let who = width(|line| &line.who, 20);
        let what = width(|line| &line.what, 72);
        let mut text = String::new();
        let left_out = lines.len().saturating_sub(MAX_LINES);
        if left_out > 0 {
            _ = writeln!(text, "  ({left_out} earlier lines are left out)");
        }
        for line in &lines[left_out..] {
            let line = format!("  {:who$}   {:what$}   {}", line.who, line.what, line.note);
            _ = writeln!(text, "{}", line.trim_end());
        }
        text
    }
}

/// A short name for a message, such as `log 2`.
pub(crate) fn name(message: &Message) -> String {
    let range = |first: u64, count: u64| match count {
        0 | 1 => first.to_string(),
        _ => format!("{first} to {}", first + count - 1),
    };
    match message {
        Message::Have(have) => format!("has log {}", have.log_number),
        Message::Changes(changes) => {
            let first = changes.envelopes.first().map_or(0, |first| first.number);
            let count = changes.envelopes.iter().map(|some| u64::from(some.count));
            format!("change {}", range(first, count.sum()))
        }
        Message::Entries(entries) => {
            let first = entries
                .batches
                .first()
                .map_or(0, |first| first.first_number);
            let items = entries.batches.iter().flat_map(|batch| &batch.entries);
            format!(
                "log {}",
                range(first, items.map(|item| u64::from(item.take)).sum())
            )
        }
        Message::KeyWrap(_) => "a new key".into(),
        Message::JoinRequest(_) => "asks to join".into(),
        Message::JoinResponse(_) => "answer to a join".into(),
        Message::RemovedNotice(_) => "is removed".into(),
        Message::Contacts(_) => "addresses".into(),
        Message::Cards(_) => "names".into(),
        Message::SnapshotRequest(_) => "asks for a copy".into(),
        Message::SnapshotPart(_) => "part of a copy".into(),
        Message::Preview(_) => "what the space is".into(),
        Message::LeaveRequest(_) => "wants to leave".into(),
    }
}

/// Changes are encrypted with a new random number each time. The hashes of the log are about what is
/// in them.
fn content(message: &WireMessage) -> [u8; 32] {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&message.from.0);
    bytes.extend_from_slice(name(&message.message).as_bytes());
    match &message.message {
        // It contains no signature of something that is random.
        Message::Have(have) => {
            let have = (
                (have.term, have.epoch, have.log_number),
                (have.log_hash, have.row_hash),
                (&have.seen, &have.contacts, &have.cards),
            );
            _ = write!(Text(&mut bytes), "{have:?}");
        }
        Message::Changes(changes) => {
            for envelope in &changes.envelopes {
                let size = envelope.body.len();
                let envelope = (
                    envelope.from,
                    envelope.epoch,
                    envelope.number,
                    envelope.count,
                );
                _ = write!(Text(&mut bytes), "{envelope:?} {size}");
            }
        }
        Message::Entries(entries) => {
            for batch in &entries.batches {
                let hashes = (batch.term, batch.before_hash, batch.after_hash);
                _ = write!(Text(&mut bytes), "{hashes:?}");
                for item in &batch.entries {
                    let envelope = &item.envelope;
                    let envelope = (envelope.from, envelope.epoch, envelope.number);
                    let part = (item.skip, item.take);
                    _ = write!(Text(&mut bytes), "{envelope:?} {part:?}");
                }
            }
        }
        // The name says enough. All of them contain something random.
        _ => {}
    }
    blake3::hash(&bytes).into()
}

/// Writes text into bytes.
struct Text<'a>(&'a mut Vec<u8>);

impl Write for Text<'_> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_story_has_columns_and_an_end() {
        let story = Story::default();
        story.add("Ana", "claim_task(id: 1)", "saved as 2");
        story.add("Ana -> Bob", "log 2", "arrives twice");
        story.add("Bob", "connects", "");
        let expected = "  \
  Ana          claim_task(id: 1)   saved as 2
  Ana -> Bob   log 2               arrives twice
  Bob          connects
";
        assert_eq!(story.text(), expected);
        for number in 0..MAX_LINES {
            story.add("Ana", number.to_string(), "");
        }
        let text = story.text();
        assert!(
            text.starts_with("  (3 earlier lines are left out)\n"),
            "{text}"
        );
        assert_eq!(text.lines().count(), MAX_LINES + 1);
    }
}
