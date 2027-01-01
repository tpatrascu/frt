//! What one connection still has to be told.
//!
//! A device sees the pieces of a tag in the order of their positions, beginning after its `List`.
//! It confirms a position only because it was told about everything up to there, so nothing may be
//! left out silently. If it is too slow, it is told that too.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::{ConnectionKey, MAX_NEWS_PIECES, SpaceTag, StreamRef};

/// Whoever has more pieces waiting has to ask with `List` again.
pub const MAX_WAITING_PIECES: usize = 1_000;

/// Contents that wait for one connection. What comes on top is only announced.
pub const MAX_WAITING_BYTES: usize = 256 * 1024;

/// A stored piece, as it is told to others. All connections share one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItem {
    pub tag: SpaceTag,
    pub position: u64,
    pub stream: StreamRef,
    pub number: u64,
    pub sender: ConnectionKey,
    pub size: u32,
    /// Only up to [`MAX_NEWS_PIECE_BYTES`](crate::MAX_NEWS_PIECE_BYTES).
    pub bytes: Option<Vec<u8>>,
}

/// How a piece is told to this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// It is its own, so only the position counts.
    Own,
    Announced,
    WithBytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Batch {
    /// Never empty, and all of one tag.
    Pieces(Vec<(Arc<NewsItem>, Told)>),
    Behind(SpaceTag),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The answer to `List` is not known yet. Everything waits.
    Asked,
    Running,
    /// Too slow, and not told yet.
    Lost,
    /// Too slow, and told.
    Ended,
}

#[derive(Debug)]
struct TagFeed {
    state: State,
    /// Changes when the feed begins again, so that the answer to an older `List` does not start it.
    round: u64,
    /// Everything up to here is known to the device, or waits in `waiting`.
    position: u64,
    waiting: VecDeque<(Arc<NewsItem>, Told)>,
}

/// The news of one connection.
#[derive(Debug)]
pub struct Feed {
    device: ConnectionKey,
    tags: BTreeMap<SpaceTag, TagFeed>,
    rounds: u64,
    waiting_bytes: usize,
}

impl Feed {
    pub fn new(device: ConnectionKey) -> Self {
        Self {
            device,
            tags: BTreeMap::new(),
            rounds: 0,
            waiting_bytes: 0,
        }
    }

    /// Before the server works on a `List`. Otherwise a piece that arrives meanwhile would be
    /// neither in the answer nor in the news. The result is for [`Feed::start`].
    pub fn ask(&mut self, tag: SpaceTag) -> u64 {
        if let Some(feed) = self.tags.get(&tag)
            && matches!(feed.state, State::Asked | State::Running)
        {
            return feed.round;
        }
        self.rounds += 1;
        self.tags.insert(
            tag,
            TagFeed {
                state: State::Asked,
                round: self.rounds,
                position: 0,
                waiting: VecDeque::new(),
            },
        );
        self.rounds
    }

    /// The `List` was answered with `position`, or with `Unknown`.
    pub fn start(&mut self, tag: SpaceTag, round: u64, position: Option<u64>) {
        let Some(feed) = self.tags.get_mut(&tag) else {
            return;
        };
        if feed.round != round || !matches!(feed.state, State::Asked | State::Running) {
            return;
        }
        let Some(position) = position else {
            self.waiting_bytes -= feed.waiting.iter().map(bytes_of).sum::<usize>();
            self.tags.remove(&tag);
            return;
        };
        feed.state = State::Running;
        feed.position = feed.position.max(position);
        while let Some(first) = feed.waiting.front()
            && first.0.position <= position
        {
            self.waiting_bytes -= bytes_of(first);
            feed.waiting.pop_front();
        }
    }

    /// A piece was saved. They come in the order of their positions.
    pub fn push(&mut self, item: &Arc<NewsItem>) {
        let Some(feed) = self.tags.get_mut(&item.tag) else {
            return;
        };
        if matches!(feed.state, State::Lost | State::Ended) || item.position <= feed.position {
            return;
        }
        if feed.waiting.len() >= MAX_WAITING_PIECES {
            self.waiting_bytes -= feed.waiting.iter().map(bytes_of).sum::<usize>();
            feed.waiting = VecDeque::new();
            feed.state = State::Lost;
            return;
        }
        let told = match &item.bytes {
            _ if item.sender == self.device => Told::Own,
            Some(bytes) if self.waiting_bytes + bytes.len() <= MAX_WAITING_BYTES => {
                self.waiting_bytes += bytes.len();
                Told::WithBytes
            }
            _ => Told::Announced,
        };
        feed.position = item.position;
        feed.waiting.push_back((Arc::clone(item), told));
    }

    /// What to send next.
    pub fn take(&mut self) -> Option<Batch> {
        for (&tag, feed) in &mut self.tags {
            match feed.state {
                State::Lost => {
                    feed.state = State::Ended;
                    return Some(Batch::Behind(tag));
                }
                State::Running if !feed.waiting.is_empty() => {
                    let count = feed.waiting.len().min(MAX_NEWS_PIECES);
                    let batch: Vec<_> = feed.waiting.drain(..count).collect();
                    self.waiting_bytes -= batch.iter().map(bytes_of).sum::<usize>();
                    return Some(Batch::Pieces(batch));
                }
                _ => {}
            }
        }
        None
    }
}

fn bytes_of((item, told): &(Arc<NewsItem>, Told)) -> usize {
    match (told, &item.bytes) {
        (Told::WithBytes, Some(bytes)) => bytes.len(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamId;

    const TAG: SpaceTag = SpaceTag([1; 32]);
    const ANA: ConnectionKey = ConnectionKey([2; 32]);
    const BOB: ConnectionKey = ConnectionKey([3; 32]);

    fn item(position: u64, sender: ConnectionKey, size: usize) -> Arc<NewsItem> {
        Arc::new(NewsItem {
            tag: TAG,
            position,
            stream: StreamRef::numbered(StreamId([4; 32])),
            number: position,
            sender,
            size: size as u32,
            bytes: Some(vec![5; size]),
        })
    }

    fn take(feed: &mut Feed) -> Vec<(u64, Told)> {
        match feed.take() {
            Some(Batch::Pieces(pieces)) => pieces.iter().map(|(i, t)| (i.position, *t)).collect(),
            Some(Batch::Behind(_)) => panic!("behind"),
            None => vec![],
        }
    }

    #[test]
    fn nothing_is_lost_or_told_twice_around_a_list() {
        let mut feed = Feed::new(BOB);
        feed.push(&item(1, ANA, 10));
        assert!(feed.take().is_none(), "nobody has asked yet");

        let round = feed.ask(TAG);
        // Saved before the answer was made, and told after it. The answer contains 2 and not 3.
        feed.push(&item(2, ANA, 10));
        feed.push(&item(3, ANA, 10));
        assert!(feed.take().is_none());
        feed.start(TAG, round, Some(2));
        feed.push(&item(2, ANA, 10));
        feed.push(&item(4, BOB, 10));
        assert_eq!(
            take(&mut feed),
            [(3, Told::WithBytes), (4, Told::Own)],
            "the own piece only moves the position"
        );
        assert_eq!(feed.waiting_bytes, 0);

        // Asking again while news are running changes nothing.
        let again = feed.ask(TAG);
        feed.push(&item(5, ANA, 10));
        feed.start(TAG, again, Some(4));
        assert_eq!(take(&mut feed), [(5, Told::WithBytes)]);

        feed.push(&item(6, ANA, 10));
        feed.start(TAG, again, None);
        assert!(feed.take().is_none(), "the device was removed");
        assert_eq!(feed.waiting_bytes, 0);
    }

    #[test]
    fn a_slow_device_is_told_and_begins_again_with_a_list() {
        let mut feed = Feed::new(BOB);
        let old = feed.ask(TAG);
        feed.start(TAG, old, Some(0));
        for position in 1..=MAX_WAITING_PIECES as u64 + 5 {
            feed.push(&item(position, ANA, 1_000));
            assert!(feed.waiting_bytes <= MAX_WAITING_BYTES);
        }
        assert_eq!(feed.take(), Some(Batch::Behind(TAG)));
        assert!(feed.take().is_none());
        assert_eq!(feed.waiting_bytes, 0);
        feed.push(&item(2_000, ANA, 10));
        assert!(feed.take().is_none());

        let new = feed.ask(TAG);
        feed.push(&item(2_001, ANA, 10));
        // The answer to a `List` from before the gap.
        feed.start(TAG, old, Some(3));
        assert!(feed.take().is_none());
        feed.start(TAG, new, Some(2_000));
        assert_eq!(take(&mut feed), [(2_001, Told::WithBytes)]);
    }

    #[test]
    fn only_contents_are_left_out_if_too_many_bytes_wait() {
        let mut feed = Feed::new(BOB);
        let round = feed.ask(TAG);
        feed.start(TAG, round, Some(0));
        let size = MAX_WAITING_BYTES / 2;
        for position in 1..=3 {
            feed.push(&item(position, ANA, size));
        }
        assert_eq!(
            take(&mut feed),
            [
                (1, Told::WithBytes),
                (2, Told::WithBytes),
                (3, Told::Announced)
            ]
        );
        feed.push(&item(4, ANA, size));
        assert_eq!(take(&mut feed), [(4, Told::WithBytes)]);
    }
}
