//! iroh does what [`crate::mailbox`] says: one connection to each server, with a stream for each
//! call, and one on which the server sends its news.
//!
//! Each connection has tasks of its own, which only report to the [`crate::node`]. Nothing that a
//! server sends is kept before its length is known to be allowed.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use frt_box::message::MAX_WIRE_RESPONSE_BYTES;
use frt_box::{ALPN, News, Request, Response};
use frt_sync::server::ServerKey;
use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointAddr, PublicKey, TransportAddr};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::mailbox::AskId;

/// An attempt is given up after so long.
const DIAL: Duration = Duration::from_secs(10);
/// A server that does not answer for so long is as good as gone. Large pieces take a while.
const ANSWER: Duration = Duration::from_secs(120);
/// The server sends its news on one stream after the other. More would only need memory.
const MAX_REPORTS: usize = 64;

/// What the tasks report. The number is that of the connection.
pub(crate) enum MailInput {
    Connected(ServerKey, u64, Connection),
    Answered(ServerKey, u64, AskId, Response),
    News(ServerKey, u64, News),
    /// The connection has ended, or there was none.
    Ended(ServerKey, u64),
}

struct Line {
    number: u64,
    connection: Option<Connection>,
    /// They end with it.
    tasks: JoinSet<()>,
}

/// All connections to servers.
pub(crate) struct Lines {
    lines: HashMap<ServerKey, Line>,
    number: u64,
    reports: mpsc::Sender<MailInput>,
    inputs: mpsc::Receiver<MailInput>,
}

impl Lines {
    pub(crate) fn new() -> Self {
        let (reports, inputs) = mpsc::channel(MAX_REPORTS);
        Self {
            lines: HashMap::new(),
            number: 0,
            reports,
            inputs,
        }
    }

    pub(crate) async fn next(&mut self) -> MailInput {
        let next = self.inputs.recv().await;
        next.expect("this has a sender too")
    }

    /// Without an endpoint or an address, it fails at once.
    pub(crate) fn connect(
        &mut self,
        server: ServerKey,
        endpoint: Option<Endpoint>,
        addresses: Vec<SocketAddr>,
    ) {
        self.number += 1;
        let (number, reports) = (self.number, self.reports.clone());
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let connection = timeout(DIAL, dial(server, endpoint, addresses)).await;
            let _ = reports
                .send(match connection {
                    Ok(Some(connection)) => MailInput::Connected(server, number, connection),
                    _ => MailInput::Ended(server, number),
                })
                .await;
        });
        let line = Line {
            number,
            connection: None,
            tasks,
        };
        self.lines.insert(server, line);
    }

    /// Whether this is about the last connection to this server.
    fn line(&mut self, server: ServerKey, number: u64) -> Option<&mut Line> {
        (self.lines.get_mut(&server)).filter(|line| line.number == number)
    }

    /// `false` if nobody waits for it anymore.
    pub(crate) fn connected(
        &mut self,
        server: ServerKey,
        number: u64,
        connection: Connection,
    ) -> bool {
        let reports = self.reports.clone();
        let Some(line) = self.line(server, number) else {
            return false;
        };
        line.connection = Some(connection.clone());
        line.tasks.spawn(async move {
            let _ = hear(server, number, &connection, &reports).await;
            connection.close(VarInt::from_u32(0), b"");
            let _ = reports.send(MailInput::Ended(server, number)).await;
        });
        true
    }

    pub(crate) fn is_current(&self, server: ServerKey, number: u64) -> bool {
        (self.lines.get(&server)).is_some_and(|line| line.number == number)
    }

    /// The tasks have reported that it has ended.
    pub(crate) fn forget(&mut self, server: ServerKey, number: u64) -> bool {
        let is_current = self.is_current(server, number);
        if is_current {
            self.lines.remove(&server);
        }
        is_current
    }

    pub(crate) fn ask(&mut self, server: ServerKey, ask: AskId, request: Box<Request>) {
        let reports = self.reports.clone();
        let Some(line) = self.lines.get_mut(&server) else {
            return;
        };
        while line.tasks.try_join_next().is_some() {}
        let number = line.number;
        let Some(connection) = line.connection.clone() else {
            return;
        };
        line.tasks.spawn(async move {
            let answer = timeout(ANSWER, call(&connection, &request)).await;
            let report = match answer {
                Ok(Ok(response)) => MailInput::Answered(server, number, ask, response),
                _ => {
                    connection.close(VarInt::from_u32(0), b"");
                    MailInput::Ended(server, number)
                }
            };
            let _ = reports.send(report).await;
        });
    }

    pub(crate) fn close(&mut self, server: ServerKey) {
        if let Some(connection) = (self.lines.remove(&server)).and_then(|line| line.connection) {
            connection.close(VarInt::from_u32(0), b"");
        }
    }

    /// The network is another one. Returns whose connections or attempts have ended.
    pub(crate) fn close_all(&mut self) -> Vec<ServerKey> {
        let servers: Vec<_> = self.lines.keys().copied().collect();
        for &server in &servers {
            self.close(server);
        }
        servers
    }
}

async fn dial(
    server: ServerKey,
    endpoint: Option<Endpoint>,
    addresses: Vec<SocketAddr>,
) -> Option<Connection> {
    let key = PublicKey::from_bytes(&server.0).ok()?;
    // Without an address, iroh would look for one.
    let addresses = (!addresses.is_empty()).then_some(addresses)?;
    let to = EndpointAddr::from_parts(key, addresses.into_iter().map(TransportAddr::Ip));
    endpoint?.connect(to, ALPN).await.ok()
}

async fn hear(
    server: ServerKey,
    number: u64,
    connection: &Connection,
    reports: &mpsc::Sender<MailInput>,
) -> io::Result<()> {
    loop {
        let mut stream = connection.accept_uni().await.map_err(io::Error::other)?;
        // As long as the node has much to do, nothing is read. Then the server drops the news and says
        // so.
        while let Some(response) = read(&mut stream).await? {
            let Response::News(news) = response else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let report = MailInput::News(server, number, news);
            reports.send(report).await.map_err(io::Error::other)?;
        }
    }
}

async fn call(connection: &Connection, request: &Request) -> io::Result<Response> {
    let (send, mut receive) = connection.open_bi().await.map_err(io::Error::other)?;
    // The server may answer without reading everything. Then only writing fails.
    let sent = write(send, request).await;
    match read(&mut receive).await? {
        Some(response) => Ok(response),
        None => Err(sent.err().unwrap_or(io::ErrorKind::UnexpectedEof.into())),
    }
}

async fn write(mut stream: SendStream, request: &Request) -> io::Result<()> {
    let bytes = request.encode();
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    (stream.write_all(&length.to_le_bytes()).await).map_err(io::Error::other)?;
    stream.write_all(&bytes).await.map_err(io::Error::other)?;
    stream.finish().map_err(io::Error::other)
}

/// `None` at the end of the stream.
async fn read(stream: &mut RecvStream) -> io::Result<Option<Response>> {
    let mut length = [0; 4];
    let mut has = 0;
    while has < length.len() {
        let read = stream.read(&mut length[has..]).await;
        match read.map_err(io::Error::other)? {
            Some(count) => has += count,
            None if has == 0 => return Ok(None),
            None => return Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > MAX_WIRE_RESPONSE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Not all at once, because the length is only what the server says.
    let mut bytes = Vec::new();
    while bytes.len() < length {
        let at = bytes.len();
        bytes.resize(length.min(at + 64 * 1024), 0);
        let part = stream.read_exact(&mut bytes[at..]).await;
        part.map_err(io::Error::other)?;
    }
    let response = Response::decode(&bytes);
    response
        .map(Some)
        .map_err(|err| io::Error::other(format!("{err:?}")))
}

#[cfg(test)]
mod tests {
    use frt_box::{PutOutcome, PutRequest, SpaceTag, StreamId, StreamRef};
    use iroh::{RelayMode, endpoint::presets};

    use super::*;

    async fn endpoint() -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap()
    }

    /// A server answers a large piece for a space that it does not know without reading it.
    #[tokio::test]
    async fn an_answer_counts_before_everything_is_sent() {
        let (server, device) = (endpoint().await, endpoint().await);
        let to = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
        let (connection, incoming) = tokio::join!(device.connect(to, ALPN), async {
            server.accept().await.unwrap().await.unwrap()
        });
        let connection = connection.unwrap();
        let tag = SpaceTag([1; 32]);
        let put = Request::Put(PutRequest {
            tag,
            stream: StreamRef::numbered(StreamId::derive(tag, "log", &[])),
            number: 1,
            bytes: vec![1; 4_000_000],
        });
        let unknown = Response::Put(PutOutcome::Unknown);
        let refuse = async {
            let (mut send, mut receive) = incoming.accept_bi().await.unwrap();
            receive.read_exact(&mut [0; 42]).await.unwrap();
            let bytes = unknown.encode();
            let length = bytes.len() as u32;
            send.write_all(&length.to_le_bytes()).await.unwrap();
            send.write_all(&bytes).await.unwrap();
            send.finish().unwrap();
            drop(receive);
            // The stream ends without an answer.
            let _ = incoming.accept_bi().await.unwrap();
        };
        let asked = async {
            assert_eq!(call(&connection, &put).await.unwrap(), unknown);
            assert!(call(&connection, &put).await.is_err());
        };
        let both = async { tokio::join!(refuse, asked) };
        timeout(Duration::from_secs(20), both).await.unwrap();
    }
}
