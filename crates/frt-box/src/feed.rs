//! What one connection still has to be told.
//!
//! A device sees the pieces of a tag in the order of their positions, beginning after its `List`.
//! It confirms a position only because it was told about everything up to there, so nothing may be
//! left out silently. If too much waits for it, it is told that too.
//!
//! Small pieces always come with their contents. If they came without them whenever an account has
//! no traffic left, each device would fetch each piece with a call of its own, just when there is
//! too much to do already.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::{ConnectionKey, MAX_NEWS_PIECE_BYTES, MAX_NEWS_PIECES, SpaceTag, StreamRef};

/// Whoever has more pieces waiting has to ask with `List` again.
pub const MAX_WAITING_PIECES: usize = 1_000;

/// Contents that wait for one connection. If more come, the tag with the most of them has to be
/// asked for with `List` again.
pub const MAX_WAITING_BYTES: usize = 1024 * 1024;

/// Contents in one message.
pub const MAX_BATCH_BYTES: usize = 256 * 1024;

const _: () = assert!(MAX_NEWS_PIECE_BYTES <= MAX_BATCH_BYTES);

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
    /// It is too large for the news.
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
    /// Something is missing, because too much was waiting or the device was not on the list for a
    /// while. It has not been told yet.
    Lost,
    /// Something is missing, and the device knows.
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

impl TagFeed {
    fn bytes(&self) -> usize {
        self.waiting.iter().map(bytes_of).sum()
    }

    /// How many pieces fit into a message with at most so many bytes of contents, and their bytes.
    fn batch(&self, most: usize) -> (usize, usize) {
        let mut sum = 0;
        let mut count = 0;
        for piece in self.waiting.iter().take(MAX_NEWS_PIECES) {
            if sum + bytes_of(piece) > most {
                break;
            }
            sum += bytes_of(piece);
            count += 1;
        }
        (count, sum)
    }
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
            self.waiting_bytes -= feed.bytes();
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
            self.lose(item.tag);
            return;
        }
        let told = match &item.bytes {
            _ if item.sender == self.device => Told::Own,
            Some(_) => Told::WithBytes,
            None => Told::Announced,
        };
        let piece = (Arc::clone(item), told);
        self.waiting_bytes += bytes_of(&piece);
        feed.position = item.position;
        feed.waiting.push_back(piece);
        // Not simply this one: a team that is too busy must not stop the news of another one.
        if self.waiting_bytes > MAX_WAITING_BYTES
            && let Some((&most, _)) = self.tags.iter().max_by_key(|(_, feed)| feed.bytes())
        {
            self.lose(most);
        }
    }

    /// The device was taken off the list of this tag. It may have come back since, so it has to ask with
    /// `List` again.
    pub fn cut_off(&mut self, tag: SpaceTag) {
        let state = self.tags.get(&tag).map(|feed| feed.state);
        if matches!(state, Some(State::Asked | State::Running)) {
            self.lose(tag);
        }
    }

    fn lose(&mut self, tag: SpaceTag) {
        if let Some(feed) = self.tags.get_mut(&tag) {
            self.waiting_bytes -= feed.bytes();
            feed.waiting = VecDeque::new();
            feed.state = State::Lost;
        }
    }

    /// A tag that has something to send, and how many bytes of contents the next message has. Not
    /// one of `except`: those wait for the traffic of their account.
    pub fn next(&self, except: &BTreeSet<SpaceTag>) -> Option<(SpaceTag, usize)> {
        let mut tags = self.tags.iter().filter(|(tag, _)| !except.contains(tag));
        tags.find_map(|(&tag, feed)| match feed.state {
            State::Lost => Some((tag, 0)),
            State::Running if !feed.waiting.is_empty() => {
                Some((tag, feed.batch(MAX_BATCH_BYTES).1))
            }
            _ => None,
        })
    }

    /// The next message of this tag, with at most so many bytes of contents.
    pub fn take(&mut self, tag: SpaceTag, most: usize) -> Option<Batch> {
        let feed = self.tags.get_mut(&tag)?;
        match feed.state {
            State::Lost => {
                feed.state = State::Ended;
                Some(Batch::Behind(tag))
            }
            State::Running => {
                let (count, bytes) = feed.batch(most);
                self.waiting_bytes -= bytes;
                let batch: Vec<_> = feed.waiting.drain(..count).collect();
                (!batch.is_empty()).then_some(Batch::Pieces(batch))
            }
            State::Asked | State::Ended => None,
        }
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
        item_of(TAG, position, sender, size)
    }

    fn item_of(tag: SpaceTag, position: u64, sender: ConnectionKey, size: usize) -> Arc<NewsItem> {
        Arc::new(NewsItem {
            tag,
            position,
            stream: StreamRef::numbered(StreamId([4; 32])),
            number: position,
            sender,
            size: size as u32,
            bytes: (size <= MAX_NEWS_PIECE_BYTES).then(|| vec![5; size]),
        })
    }

    fn take_any(feed: &mut Feed) -> Option<Batch> {
        let (tag, bytes) = feed.next(&BTreeSet::new())?;
        let batch = feed.take(tag, bytes);
        assert!(batch.is_some(), "there is something");
        batch
    }

    fn take(feed: &mut Feed) -> Vec<(u64, Told)> {
        match take_any(feed) {
            Some(Batch::Pieces(pieces)) => pieces.iter().map(|(i, t)| (i.position, *t)).collect(),
            Some(Batch::Behind(_)) => panic!("behind"),
            None => vec![],
        }
    }

    #[test]
    fn nothing_is_lost_or_told_twice_around_a_list() {
        let mut feed = Feed::new(BOB);
        feed.push(&item(1, ANA, 10));
        assert!(take_any(&mut feed).is_none(), "nobody has asked yet");

        let round = feed.ask(TAG);
        // Saved before the answer was made, and told after it. The answer contains 2 and not 3.
        feed.push(&item(2, ANA, 10));
        feed.push(&item(3, ANA, 10));
        assert!(take_any(&mut feed).is_none());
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
        assert!(take_any(&mut feed).is_none(), "the device was removed");
        assert_eq!(feed.waiting_bytes, 0);
    }

    #[test]
    fn a_device_that_was_off_the_list_is_told_and_begins_again_with_a_list() {
        let mut feed = Feed::new(BOB);
        // Somebody else can take it off a list that it has never asked for.
        feed.cut_off(TAG);
        assert!(take_any(&mut feed).is_none());
        for is_answered in [true, false] {
            let round = feed.ask(TAG);
            if is_answered {
                feed.start(TAG, round, Some(0));
                feed.push(&item(1, ANA, 10));
            }
            feed.cut_off(TAG);
            // It is on the list again. Position 2 was in between.
            feed.push(&item(3, ANA, 10));
            feed.start(TAG, round, Some(1));
            assert_eq!(take_any(&mut feed), Some(Batch::Behind(TAG)));
            feed.cut_off(TAG);
            assert!(take_any(&mut feed).is_none());
            assert_eq!(feed.waiting_bytes, 0);
        }
        let round = feed.ask(TAG);
        feed.start(TAG, round, Some(3));
        feed.push(&item(4, ANA, 10));
        assert!(matches!(take_any(&mut feed), Some(Batch::Pieces(p)) if p.len() == 1));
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
        assert_eq!(take_any(&mut feed), Some(Batch::Behind(TAG)));
        assert!(take_any(&mut feed).is_none());
        assert_eq!(feed.waiting_bytes, 0);
        feed.push(&item(2_000, ANA, 10));
        assert!(take_any(&mut feed).is_none());

        let new = feed.ask(TAG);
        feed.push(&item(2_001, ANA, 10));
        // The answer to a `List` from before the gap.
        feed.start(TAG, old, Some(3));
        assert!(take_any(&mut feed).is_none());
        feed.start(TAG, new, Some(2_000));
        assert_eq!(take(&mut feed), [(2_001, Told::WithBytes)]);
    }

    #[test]
    fn small_pieces_always_come_with_their_contents_in_several_messages() {
        let mut feed = Feed::new(BOB);
        let round = feed.ask(TAG);
        feed.start(TAG, round, Some(0));
        let all = (MAX_WAITING_BYTES / MAX_NEWS_PIECE_BYTES) as u64 - 1;
        for position in 1..=all {
            feed.push(&item(position, ANA, MAX_NEWS_PIECE_BYTES));
        }
        feed.push(&item(all + 1, ANA, MAX_NEWS_PIECE_BYTES + 1));
        feed.push(&item(all + 2, BOB, MAX_NEWS_PIECE_BYTES));
        // While they wait for traffic, nothing else of this tag is sent.
        assert_eq!(feed.next(&BTreeSet::from([TAG])), None);
        let mut told = Vec::new();
        while let Some((tag, bytes)) = feed.next(&BTreeSet::new()) {
            assert!(bytes <= MAX_BATCH_BYTES);
            // Arrives after the traffic was counted, so it comes with a later message.
            if told.is_empty() {
                feed.push(&item(all + 3, ANA, 10));
                let Some((_, same)) = feed.next(&BTreeSet::new()) else {
                    panic!("it is gone");
                };
                assert_eq!(same, bytes);
            }
            let Some(Batch::Pieces(pieces)) = feed.take(tag, bytes) else {
                panic!("behind");
            };
            assert_eq!(pieces.iter().map(bytes_of).sum::<usize>(), bytes);
            told.extend(pieces.iter().map(|(item, told)| (item.position, *told)));
        }
        let expected = (1..=all + 3).map(|position| match position - all.min(position) {
            1 => (position, Told::Announced),
            2 => (position, Told::Own),
            _ => (position, Told::WithBytes),
        });
        assert!(told.into_iter().eq(expected));
        assert_eq!(feed.waiting_bytes, 0);
    }

    #[test]
    fn a_busy_team_does_not_stop_the_news_of_another_one() {
        const OTHER: SpaceTag = SpaceTag([9; 32]);
        let mut feed = Feed::new(BOB);
        for tag in [TAG, OTHER] {
            let round = feed.ask(tag);
            feed.start(tag, round, Some(0));
        }
        let all = (MAX_WAITING_BYTES / MAX_NEWS_PIECE_BYTES) as u64;
        for position in 1..=all {
            feed.push(&item(position, ANA, MAX_NEWS_PIECE_BYTES));
        }
        // This is one byte too many, but the other team has used the space.
        feed.push(&item_of(OTHER, 1, ANA, 1));
        assert_eq!(feed.waiting_bytes, 1);
        assert_eq!(feed.next(&BTreeSet::from([TAG])), Some((OTHER, 1)));
        assert!(matches!(feed.take(OTHER, 1), Some(Batch::Pieces(p)) if p.len() == 1));
        assert_eq!(feed.take(TAG, 0), Some(Batch::Behind(TAG)));
        assert!(take_any(&mut feed).is_none());
    }
}
