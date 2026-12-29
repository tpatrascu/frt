//! The layout as the broker keeps it. To the broker, it is only bytes.

use crate::layout::{Direction, Node};

const VERSION: u8 = 1;
/// A little less than the broker takes.
const MAX_BYTES: usize = 60 * 1024;
const MAX_TEXT: usize = 256;
const MAX_WINDOWS: usize = 64;
const MAX_TABS: usize = 256;
const MAX_DEPTH: usize = 16;
/// Of the windows that the user has closed.
pub const MAX_CLOSED: usize = 8;

/// What was in a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub app: u64,
    pub kind: String,
    /// So that it can be shown before the app runs.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredWindow {
    pub size: (i32, i32),
    pub tabs: Vec<Node<Slot>>,
    pub active: usize,
}

impl StoredWindow {
    pub fn slots(&self) -> Vec<Slot> {
        let mut slots = Vec::new();
        for tab in &self.tabs {
            tab.filter_map(&mut |slot| {
                slots.push(slot.clone());
                Some(())
            });
        }
        slots
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stored {
    pub open: Vec<StoredWindow>,
    /// The last one first.
    pub closed: Vec<StoredWindow>,
}

impl Stored {
    pub fn encode(&self) -> Vec<u8> {
        let mut closed = self.closed.len().min(MAX_CLOSED);
        loop {
            let mut out = vec![VERSION];
            for windows in [&self.open[..], &self.closed[..closed]] {
                number(&mut out, windows.len());
                windows
                    .iter()
                    .for_each(|window| put_window(&mut out, window));
            }
            // Old windows are worth less than those that are open.
            if out.len() <= MAX_BYTES || closed == 0 {
                return out;
            }
            closed -= 1;
        }
    }

    /// Bytes that nobody understands are an empty layout: it is never worth an error message.
    pub fn decode(bytes: &[u8]) -> Self {
        Reader(bytes).stored().unwrap_or_default()
    }
}

fn number(out: &mut Vec<u8>, value: usize) {
    out.extend((value as u32).to_le_bytes());
}

fn text(out: &mut Vec<u8>, text: &str) {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    number(out, end);
    out.extend(&text.as_bytes()[..end]);
}

fn put_window(out: &mut Vec<u8>, window: &StoredWindow) {
    for value in [window.size.0, window.size.1] {
        number(out, value.max(0) as usize);
    }
    number(out, window.active);
    number(out, window.tabs.len());
    window.tabs.iter().for_each(|tab| put_node(out, tab));
}

fn put_node(out: &mut Vec<u8>, node: &Node<Slot>) {
    match node {
        Node::Pane(slot) => {
            out.push(0);
            out.extend(slot.app.to_le_bytes());
            text(out, &slot.kind);
            text(out, &slot.name);
        }
        Node::Split {
            direction,
            share,
            parts,
        } => {
            out.push(match direction {
                Direction::Across => 1,
                Direction::Down => 2,
            });
            out.extend(share.to_le_bytes());
            parts.iter().for_each(|part| put_node(out, part));
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (bytes, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*bytes)
    }

    fn number(&mut self, max: usize) -> Option<usize> {
        let value = u32::from_le_bytes(self.bytes()?) as usize;
        (value <= max).then_some(value)
    }

    fn text(&mut self) -> Option<String> {
        let length = self.number(MAX_TEXT)?;
        let (bytes, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn stored(mut self) -> Option<Stored> {
        let [VERSION] = self.bytes()? else {
            return None;
        };
        let stored = Stored {
            open: self.windows(MAX_WINDOWS)?,
            closed: self.windows(MAX_CLOSED)?,
        };
        self.0.is_empty().then_some(stored)
    }

    fn windows(&mut self, max: usize) -> Option<Vec<StoredWindow>> {
        let count = self.number(max)?;
        (0..count).map(|_| self.window()).collect()
    }

    fn window(&mut self) -> Option<StoredWindow> {
        let mut side = || self.number(1 << 20).map(|side| side as i32);
        let size = (side()?, side()?);
        let active = self.number(MAX_TABS)?;
        let count = self.number(MAX_TABS)?;
        let tabs: Option<Vec<_>> = (0..count).map(|_| self.node(0)).collect();
        Some(StoredWindow {
            size,
            tabs: tabs?,
            active,
        })
    }

    fn node(&mut self, depth: usize) -> Option<Node<Slot>> {
        let [kind] = self.bytes()?;
        let direction = match kind {
            0 => {
                return Some(Node::Pane(Slot {
                    app: u64::from_le_bytes(self.bytes()?),
                    kind: self.text()?,
                    name: self.text()?,
                }));
            }
            1 => Direction::Across,
            2 => Direction::Down,
            _ => return None,
        };
        let share = f32::from_le_bytes(self.bytes()?);
        if depth == MAX_DEPTH || !(0.0..=1.0).contains(&share) {
            return None;
        }
        Some(Node::Split {
            direction,
            share,
            parts: Box::new([self.node(depth + 1)?, self.node(depth + 1)?]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(app: u64) -> Node<Slot> {
        Node::Pane(Slot {
            app,
            kind: "tasks".into(),
            name: format!("Äpp {app}"),
        })
    }

    fn window(app: u64) -> StoredWindow {
        let split = Node::Split {
            direction: Direction::Down,
            share: 0.25,
            parts: Box::new([pane(app), pane(app + 1)]),
        };
        StoredWindow {
            size: (800, 600),
            tabs: vec![pane(app + 2), split],
            active: 1,
        }
    }

    #[test]
    fn a_layout_comes_back_as_it_was() {
        let stored = Stored {
            open: vec![window(1), window(10)],
            closed: vec![window(20)],
        };
        let bytes = stored.encode();
        assert_eq!(Stored::decode(&bytes), stored);
        let apps: Vec<_> = stored.open[0].slots().iter().map(|slot| slot.app).collect();
        assert_eq!(apps, [3, 1, 2]);
        // Cut or changed anywhere, it is another layout or none, and never a panic.
        for end in 0..bytes.len() {
            assert_eq!(Stored::decode(&bytes[..end]), Stored::default());
            for bit in 0..8 {
                let mut bad = bytes.clone();
                bad[end] ^= 1 << bit;
                Stored::decode(&bad);
            }
        }
    }

    #[test]
    fn closed_windows_make_space_for_open_ones() {
        let large = |app| {
            let mut slot = Slot {
                app,
                kind: "k".repeat(MAX_TEXT),
                name: "ä".repeat(MAX_TEXT),
            };
            slot.name.push('!');
            StoredWindow {
                size: (1, 1),
                tabs: vec![Node::Pane(slot); 30],
                active: 0,
            }
        };
        let stored = Stored {
            open: vec![large(1)],
            closed: (2..9).map(large).collect(),
        };
        let bytes = stored.encode();
        assert!(bytes.len() <= MAX_BYTES);
        let back = Stored::decode(&bytes);
        assert_eq!((back.open.len(), back.closed.len()), (1, 2));
        assert_eq!(back.closed[0].slots()[0].app, 2, "the last one goes first");
    }
}
