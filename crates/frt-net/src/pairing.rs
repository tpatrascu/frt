//! The connection on which two devices of the same person meet for the first time.
//!
//! Neither knows the other one yet, so this has nothing to do with spaces and [`crate::links`]. The
//! new device waits for somebody who knows the promise of its code, and the old one connects. Then both
//! pass on the messages of their brokers, see `frt_sync::pairing`. What they say and whom to believe
//! is decided there. This part only keeps strangers away who have never seen the code.
//!
//! Each side has one stream. A message is its length in four bytes, and then itself. The first one of
//! the old device is the promise, and the new one answers with an empty one.

use std::time::Duration;

use frt_sync::crypto::{ConnectionKey, ct_eq_32};
use frt_sync::pairing::MAX_PAIRING_BYTES;
use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;

pub const ALPN: &[u8] = b"frt/pair/1";

/// Whoever connects has to show within this time that it knows the code.
const PROOF: Duration = Duration::from_secs(5);
/// So many can try it at the same time.
const MAX_TRYING: usize = 8;
/// How often the old device tries to reach the new one.
const ATTEMPTS: usize = 3;
/// So long the other side can take to read the last messages.
const FAREWELL: Duration = Duration::from_secs(5);
/// More messages do not wait for the network. There is one for each space.
const MAX_WAITING: usize = 4_096;

/// What happens on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingEvent {
    /// The device with this key is there.
    Reached(ConnectionKey),
    Heard(Vec<u8>),
    /// The connection has ended, or nobody could be reached.
    Lost,
}

/// What the tasks report, with the number of the attempt that they belong to.
pub(crate) enum PairingInput {
    /// Somebody has connected and knows the promise.
    Proven(u64, Connection, RecvStream),
    Event(u64, PairingEvent),
}

type Inputs = mpsc::Sender<PairingInput>;

/// At most one pairing at a time.
#[derive(Default)]
pub(crate) struct Pairing {
    /// Of the current attempt. Whatever comes from an earlier one counts no longer.
    number: u64,
    promise: Option<[u8; 32]>,
    trying: JoinSet<()>,
    talk: Option<(mpsc::Sender<Vec<u8>>, JoinSet<()>)>,
    /// Talks that end when the other side has read everything.
    farewells: JoinSet<()>,
}

impl Pairing {
    /// Wait for somebody who knows this promise.
    pub fn wait(&mut self, promise: [u8; 32]) {
        self.end();
        self.promise = Some(promise);
    }

    /// Connect to the device that has shown this promise.
    pub fn begin(
        &mut self,
        connect: impl Future<Output = Option<Connection>> + Send + 'static,
        promise: [u8; 32],
        inputs: Inputs,
    ) {
        self.end();
        let number = self.number;
        self.talk(number, inputs, async move {
            let connection = connect.await?;
            let mut to = connection.open_uni().await.ok()?;
            write(&mut to, &promise).await?;
            let mut from = connection.accept_uni().await.ok()?;
            read(&mut from).await?;
            Some((connection, to, from))
        });
    }

    /// `message` goes to the other side, if there is one.
    pub fn send(&mut self, message: Vec<u8>) {
        if let Some((to, _)) = &self.talk {
            // If it is full, somebody does not read, and the connection ends soon.
            _ = to.try_send(message);
        }
    }

    /// What was sent still arrives, but nothing is heard of it anymore.
    pub fn end(&mut self) {
        self.number += 1;
        self.promise = None;
        self.trying = JoinSet::new();
        while self.farewells.try_join_next().is_some() {}
        if let Some((to, mut task)) = self.talk.take() {
            drop(to);
            self.farewells.spawn(async move {
                let _ = timeout(FAREWELL, task.join_next()).await;
            });
        }
    }

    /// Waits for the last messages.
    pub async fn close(&mut self) {
        self.end();
        while self.farewells.join_next().await.is_some() {}
    }

    /// A stranger has connected.
    pub fn accepted(&mut self, connection: Connection, inputs: Inputs) {
        while self.trying.try_join_next().is_some() {}
        let Some(promise) = self.promise.filter(|_| self.trying.len() < MAX_TRYING) else {
            connection.close(VarInt::from_u32(0), &[]);
            return;
        };
        let number = self.number;
        self.trying.spawn(async move {
            let prove = async {
                let mut from = connection.accept_uni().await.ok()?;
                let said: [u8; 32] = read(&mut from).await?.try_into().ok()?;
                ct_eq_32(&said, &promise).then_some(from)
            };
            match timeout(PROOF, prove).await {
                Ok(Some(from)) => {
                    let proven = PairingInput::Proven(number, connection, from);
                    let _ = inputs.send(proven).await;
                }
                _ => connection.close(VarInt::from_u32(0), &[]),
            }
        });
    }

    /// Returns what the host has to hear.
    pub fn on_input(&mut self, input: PairingInput, inputs: Inputs) -> Option<PairingEvent> {
        match input {
            PairingInput::Proven(number, connection, from) => {
                // Only the first one. Everybody else has to read another code.
                if number != self.number || self.promise.take().is_none() {
                    connection.close(VarInt::from_u32(0), &[]);
                    return None;
                }
                self.talk(number, inputs, async move {
                    let mut to = connection.open_uni().await.ok()?;
                    // The other side sees the stream only when something is on it.
                    write(&mut to, &[]).await?;
                    Some((connection, to, from))
                });
                None
            }
            PairingInput::Event(number, event) => (number == self.number).then_some(event),
        }
    }

    fn talk(
        &mut self,
        number: u64,
        inputs: Inputs,
        open: impl Future<Output = Option<(Connection, SendStream, RecvStream)>> + Send + 'static,
    ) {
        let (sender, messages) = mpsc::channel(MAX_WAITING);
        let mut task = JoinSet::new();
        task.spawn(async move {
            let tell = Tell { number, inputs };
            if let Some((connection, to, from)) = open.await {
                let key = ConnectionKey(*connection.remote_id().as_bytes());
                tell.tell(PairingEvent::Reached(key)).await;
                pass_on(to, from, messages, &tell).await;
                connection.close(VarInt::from_u32(0), &[]);
            }
            tell.tell(PairingEvent::Lost).await;
        });
        self.talk = Some((sender, task));
    }
}

struct Tell {
    number: u64,
    inputs: Inputs,
}

impl Tell {
    async fn tell(&self, event: PairingEvent) {
        let input = PairingInput::Event(self.number, event);
        let _ = self.inputs.send(input).await;
    }
}

/// Until one of the two sides ends.
async fn pass_on(
    mut to: SendStream,
    mut from: RecvStream,
    mut messages: mpsc::Receiver<Vec<u8>>,
    tell: &Tell,
) {
    let write_all = async {
        while let Some(message) = messages.recv().await {
            write(&mut to, &message).await?;
        }
        to.finish().ok()?;
        // Until the other side has everything.
        to.stopped().await.ok()
    };
    let read_all = async {
        while let Some(bytes) = read(&mut from).await {
            tell.tell(PairingEvent::Heard(bytes)).await;
        }
    };
    tokio::pin!(write_all);
    tokio::select! {
        _ = &mut write_all => {}
        () = read_all => {
            // The other side has said everything. This one may still have to.
            let _ = timeout(FAREWELL, write_all).await;
        }
    }
}

async fn write(to: &mut SendStream, message: &[u8]) -> Option<()> {
    let length = u32::try_from(message.len()).ok()?;
    to.write_all(&length.to_le_bytes()).await.ok()?;
    to.write_all(message).await.ok()
}

async fn read(from: &mut RecvStream) -> Option<Vec<u8>> {
    let mut length = [0; 4];
    from.read_exact(&mut length).await.ok()?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_PAIRING_BYTES {
        return None;
    }
    let mut message = vec![0; length];
    from.read_exact(&mut message).await.ok()?;
    Some(message)
}

/// Try it a few times, because the first packets can get lost.
pub(crate) async fn attempts<F>(mut connect: impl FnMut() -> F) -> Option<Connection>
where
    F: Future<Output = Option<Connection>>,
{
    for _ in 0..ATTEMPTS {
        if let Some(connection) = connect().await {
            return Some(connection);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    None
}
