//! Messages on the streams of one connection.
//!
//! A message is its length in four bytes, and then itself. Nobody reserves memory for a length
//! before [`crate::links`] has agreed to it, and what is not read stays with the sender.
//!
//! Each space has a stream for each direction, so its messages keep their order. Copies for new
//! devices have a stream of their own, and do not hold up small changes. A partner may only open
//! [`STREAMS`] at once. If two devices share more spaces, some spaces share a stream.
//!
//! Two lengths mean something else:
//!
//! - **0:** the answer to a request to join is no.
//! - **`u32::MAX`:** nothing more follows, and the sender waits until this was read. A connection
//!   that is closed throws away what the other side has not read yet, so whoever wants to close it
//!   says this first.

use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use frt_sync::message::{MAX_MESSAGE_BYTES, Message, WireMessage};
use iroh::TransportAddr;
use iroh::endpoint::{
    Connection, ConnectionError, LocalTransportAddr, ReadExactError, RecvStream, SendStream, VarInt,
};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::links::{DatabaseId, LinkId, MessageId};

/// The streams that a partner can open at once: for spaces, one for copies and one for a refusal.
pub const STREAMS: u32 = SPACE_STREAMS as u32 + 2;
const SPACE_STREAMS: usize = 6;
/// The number of the stream for copies, behind those for spaces.
const COPIES: usize = SPACE_STREAMS;

const REFUSED: u32 = 0;
const LAST: u32 = u32::MAX;

/// Connections end without a reason, except this one: whoever ends it saves energy, and comes back
/// by itself.
const RESTS: VarInt = VarInt::from_u32(2);
const NO_REASON: VarInt = VarInt::from_u32(0);
/// With this number, a receiver says that it has read everything up to [`LAST`].
const ALL_READ: VarInt = VarInt::from_u32(1);

/// A partner that takes nothing for this long is given up, if there is something for it.
const STALLED: Duration = Duration::from_secs(120);
/// So long at most, a connection stays open so that the other side can read the last messages.
const FAREWELL: Duration = Duration::from_secs(5);

/// The most bytes that wait for one partner. A single message always fits.
pub const MAX_WAITING: usize = 2 * MAX_MESSAGE_BYTES;
/// What a message costs at least, because there is a record of it too.
const MIN_COST: usize = 1_024;

/// A message on its way to a partner.
#[derive(Debug, Clone)]
pub struct Outgoing {
    bytes: Arc<Vec<u8>>,
    is_copy: bool,
}

impl Outgoing {
    pub fn new(message: &WireMessage) -> Self {
        Self {
            bytes: Arc::new(message.encode()),
            is_copy: matches!(message.message, Message::SnapshotPart(_)),
        }
    }

    pub fn cost(&self) -> usize {
        self.bytes.len().max(MIN_COST)
    }
}

#[derive(Debug)]
enum Frame {
    Message(Outgoing),
    Refused,
    Last,
}

/// The sending half of a connection.
#[derive(Debug)]
pub(crate) struct Streams {
    connection: Connection,
    /// Each is opened with its first message.
    open: [Option<mpsc::UnboundedSender<Frame>>; SPACE_STREAMS + 1],
    /// Which stream each space has.
    spaces: BTreeMap<(DatabaseId, u64), usize>,
    waiting: Arc<AtomicUsize>,
    writers: JoinSet<()>,
}

impl Streams {
    pub(crate) fn new(connection: Connection) -> Self {
        Self {
            connection,
            open: Default::default(),
            spaces: BTreeMap::new(),
            waiting: Arc::default(),
            writers: JoinSet::new(),
        }
    }

    /// Bytes that QUIC has not taken yet. It keeps some itself.
    pub(crate) fn waiting(&self) -> usize {
        self.waiting.load(Ordering::Relaxed)
    }

    /// Whether there is room for one more message.
    pub(crate) fn has_room(&self, message: &Outgoing) -> bool {
        let waiting = self.waiting();
        waiting == 0 || waiting + message.cost() <= MAX_WAITING
    }

    pub(crate) fn send(&mut self, about: (DatabaseId, u64), message: Outgoing) {
        let next = self.spaces.len() % SPACE_STREAMS;
        let number = if message.is_copy {
            COPIES
        } else {
            *self.spaces.entry(about).or_insert(next)
        };
        self.waiting.fetch_add(message.cost(), Ordering::Relaxed);
        if self.open[number].is_none() {
            self.open[number] = Some(self.start());
        }
        let stream = self.open[number].as_ref().expect("just opened");
        // If the stream is gone, so is the connection.
        let _ = stream.send(Frame::Message(message));
    }

    /// Say that somebody may not join.
    pub(crate) fn refuse(&mut self) {
        let stream = self.start();
        let _ = stream.send(Frame::Refused);
        let _ = stream.send(Frame::Last);
    }

    fn start(&mut self) -> mpsc::UnboundedSender<Frame> {
        while self.writers.try_join_next().is_some() {}
        let (sender, frames) = mpsc::unbounded_channel();
        let (connection, waiting) = (self.connection.clone(), Arc::clone(&self.waiting));
        self.writers.spawn(async move {
            if write_all(&connection, frames, &waiting).await.is_err() {
                connection.close(NO_REASON, b"");
            }
        });
        sender
    }

    /// Ends the connection as soon as the other side has read what was sent, or after a while.
    pub(crate) async fn close(self) {
        self.end(NO_REASON).await;
    }

    /// The same, and say that this side comes back by itself.
    pub(crate) async fn rest(self) {
        self.end(RESTS).await;
    }

    async fn end(mut self, reason: VarInt) {
        for stream in self.open.iter().flatten() {
            let _ = stream.send(Frame::Last);
        }
        let read = async { while self.writers.join_next().await.is_some() {} };
        let _ = timeout(FAREWELL, read).await;
        self.connection.close(reason, b"");
    }

    /// As if the network had failed: nobody was told.
    #[cfg(test)]
    pub(crate) fn cut_for_test(&self) {
        self.connection.close(NO_REASON, b"");
    }

    /// Whether it can still work with these addresses of this computer.
    pub(crate) fn can_use(&self, own: &HashSet<IpAddr>) -> bool {
        let paths = self.connection.paths();
        // Without a path, it ends by itself.
        paths.is_empty()
            || paths.iter().any(|path| match path.local_addr() {
                LocalTransportAddr::Ip(Some(ip)) => own.contains(&ip.to_canonical()),
                _ => true,
            })
    }

    /// Whether it stays within this computer.
    pub(crate) fn is_inside(&self) -> bool {
        let paths = self.connection.paths();
        !paths.is_empty()
            && paths.iter().all(|path| match path.remote_addr() {
                TransportAddr::Ip(address) => address.ip().to_canonical().is_loopback(),
                _ => false,
            })
    }

    /// Ends the connection now. What was sent may be lost.
    pub(crate) fn cut(self) {
        self.connection.close(NO_REASON, b"");
    }
}

pub(crate) fn says_that_it_rests(ended: &ConnectionError) -> bool {
    matches!(ended, ConnectionError::ApplicationClosed(close) if close.error_code == RESTS)
}

/// The connection cannot be used anymore.
struct Broken;

async fn write_all(
    connection: &Connection,
    mut frames: mpsc::UnboundedReceiver<Frame>,
    waiting: &AtomicUsize,
) -> Result<(), Broken> {
    let opened = timeout(STALLED, connection.open_uni()).await;
    let mut stream = opened.map_err(|_| Broken)?.map_err(|_| Broken)?;
    while let Some(frame) = frames.recv().await {
        match frame {
            Frame::Message(message) => {
                let length = u32::try_from(message.bytes.len()).expect("a few megabytes");
                write(&mut stream, &length.to_le_bytes()).await?;
                write(&mut stream, &message.bytes).await?;
                waiting.fetch_sub(message.cost(), Ordering::Relaxed);
            }
            Frame::Refused => write(&mut stream, &REFUSED.to_le_bytes()).await?,
            Frame::Last => {
                write(&mut stream, &LAST.to_le_bytes()).await?;
                // Ends when the other side says that it has read this, or with the connection.
                let _ = stream.stopped().await;
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Fails if nothing at all goes on for too long.
async fn write(stream: &mut SendStream, mut bytes: &[u8]) -> Result<(), Broken> {
    while !bytes.is_empty() {
        let written = timeout(STALLED, stream.write(bytes)).await;
        let written = written.map_err(|_| Broken)?.map_err(|_| Broken)?;
        bytes = &bytes[written..];
    }
    Ok(())
}

/// What a partner sends.
#[derive(Debug)]
pub(crate) enum Heard {
    /// It wants to send so many bytes. It is read once somebody gives it a number. If `room` is
    /// dropped, the stream is not read anymore.
    Offered {
        bytes: u32,
        room: oneshot::Sender<MessageId>,
    },
    Arrived {
        message: MessageId,
        content: Box<WireMessage>,
        bytes: Arc<Vec<u8>>,
    },
    Garbled(MessageId),
    /// The answer to a request to join is no.
    Refused,
}

type Listener = mpsc::Sender<(LinkId, Heard)>;

/// Reads all streams of a connection until it ends or this is dropped.
pub(crate) async fn read_all(connection: Connection, link: LinkId, listener: Listener) {
    let mut streams = JoinSet::new();
    while let Ok(stream) = connection.accept_uni().await {
        while streams.try_join_next().is_some() {}
        streams.spawn(read_stream(stream, link, listener.clone()));
    }
    // What is complete was already said. The rest is lost.
}

async fn read_stream(mut stream: RecvStream, link: LinkId, listener: Listener) {
    loop {
        let mut length = [0; 4];
        if stream.read_exact(&mut length).await.is_err() {
            return;
        }
        let length = u32::from_le_bytes(length);
        match length {
            REFUSED => {
                let _ = listener.send((link, Heard::Refused)).await;
            }
            LAST => {
                let _ = stream.stop(ALL_READ);
                return;
            }
            _ => {
                if read_message(&mut stream, length, link, &listener)
                    .await
                    .is_none()
                {
                    return;
                }
            }
        }
    }
}

/// `None` if nothing more should be read.
async fn read_message(
    stream: &mut RecvStream,
    bytes: u32,
    link: LinkId,
    listener: &Listener,
) -> Option<()> {
    let (room, granted) = oneshot::channel();
    let offer = Heard::Offered { bytes, room };
    listener.send((link, offer)).await.ok()?;
    let message = granted.await.ok()?;
    let mut content = vec![0; bytes as usize];
    let decoded = match stream.read_exact(&mut content).await {
        Ok(()) => WireMessage::decode(&content).ok(),
        Err(ReadExactError::FinishedEarly(_)) => None,
        // Then the connection is gone, and this message with it.
        Err(ReadExactError::ReadError(_)) => return None,
    };
    let Some(decoded) = decoded else {
        let _ = listener.send((link, Heard::Garbled(message))).await;
        return None;
    };
    let heard = Heard::Arrived {
        message,
        content: Box::new(decoded),
        bytes: Arc::new(content),
    };
    listener.send((link, heard)).await.ok()
}
