//! Lightweight async `iroh` mailbox client (`ALPN frt/box/1`) for tests and CLI tooling.
//!
//! Uses `presets::Minimal` with `RelayMode::Disabled` and direct IP addresses only, never
//! contacting any public iroh server.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use frt_box::{
    ALPN, AccountKey, ConnectionSecret, CreateAccountOutcome, CreateAccountRequest, DoneOutcome,
    DoneRequest, GetOutcome, GetRequest, HelloOutcome, HelloRequest, ListOutcome, ListRequest,
    News, PutOutcome, PutRequest, RegisterOutcome, Request, Response, ServerKey, SpaceList,
    SpaceTag, StreamRef,
};
use iroh::endpoint::{Connection, RecvStream, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, TransportAddr};

use crate::wire;

/// Connected client session to a mailbox server over `ALPN frt/box/1`.
pub struct MailboxClient {
    endpoint: Endpoint,
    conn: Connection,
}

impl MailboxClient {
    /// Connect directly to `server_addr` verifying the server's `ServerKey`.
    pub async fn connect(
        conn_secret: &ConnectionSecret,
        server_key: ServerKey,
        server_addr: SocketAddr,
    ) -> Result<Self, String> {
        let bind_ip = match server_addr.ip() {
            IpAddr::V4(ip) if ip.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            IpAddr::V6(ip) if ip.is_loopback() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        };
        let iroh_secret = SecretKey::from_bytes(&conn_secret.to_seed());
        let endpoint = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr(SocketAddr::new(bind_ip, 0))
            .map_err(|e| format!("client bind addr error: {e}"))?
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .secret_key(iroh_secret)
            .bind()
            .await
            .map_err(|e| format!("client endpoint bind failed: {e}"))?;

        let server_id = EndpointId::from_bytes(&server_key.0)
            .map_err(|e| format!("invalid server key: {e}"))?;
        let target = EndpointAddr::new(server_id).with_ip_addr(server_addr);
        let conn = endpoint
            .connect(target, ALPN)
            .await
            .map_err(|e| format!("connect to {server_addr} failed: {e}"))?;
        Ok(Self { endpoint, conn })
    }

    /// Underlying `iroh::Connection`.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Raw request/response RPC over a fresh bidirectional QUIC stream.
    pub async fn rpc(&self, req: &Request) -> Result<Response, String> {
        let (mut send, mut recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| format!("open_bi failed: {e}"))?;
        // The server may answer without reading everything. Then only writing fails.
        let sent = wire::write_request(&mut send, req).await;
        let answer = wire::read_response(&mut recv).await;
        answer.map_err(|err| match sent {
            Ok(()) => err.to_string(),
            Err(sent) => format!("{sent}, and {err}"),
        })
    }

    pub async fn create_account(
        &self,
        account_key: AccountKey,
        contact: Option<String>,
    ) -> Result<CreateAccountOutcome, String> {
        match self
            .rpc(&Request::CreateAccount(CreateAccountRequest {
                account_key,
                contact,
            }))
            .await?
        {
            Response::CreateAccount(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn register(&self, list: SpaceList) -> Result<RegisterOutcome, String> {
        match self.rpc(&Request::Register(list)).await? {
            Response::Register(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn hello(&self, tag: SpaceTag) -> Result<HelloOutcome, String> {
        match self.rpc(&Request::Hello(HelloRequest { tag })).await? {
            Response::Hello(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn list(
        &self,
        tag: SpaceTag,
        have: Vec<(StreamRef, u64)>,
    ) -> Result<ListOutcome, String> {
        match self.rpc(&Request::List(ListRequest { tag, have })).await? {
            Response::List(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn put(
        &self,
        tag: SpaceTag,
        stream: StreamRef,
        number: u64,
        bytes: Vec<u8>,
    ) -> Result<PutOutcome, String> {
        match self
            .rpc(&Request::Put(PutRequest {
                tag,
                stream,
                number,
                bytes,
            }))
            .await?
        {
            Response::Put(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn get(
        &self,
        tag: SpaceTag,
        stream: StreamRef,
        from: u64,
        max_bytes: u32,
    ) -> Result<GetOutcome, String> {
        match self
            .rpc(&Request::Get(GetRequest {
                tag,
                stream,
                from,
                max_bytes,
            }))
            .await?
        {
            Response::Get(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    /// Confirm that this device has everything up to `position`, from `List` or `News`.
    pub async fn done(&self, tag: SpaceTag, position: u64) -> Result<DoneOutcome, String> {
        match self
            .rpc(&Request::Done(DoneRequest { tag, position }))
            .await?
        {
            Response::Done(out) => Ok(out),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    /// Accept the stream with the `News`. They begin after a `List`.
    pub async fn accept_news_stream(&self) -> Result<NewsReceiver, String> {
        let recv = self
            .conn
            .accept_uni()
            .await
            .map_err(|e| format!("accept_uni failed: {e}"))?;
        Ok(NewsReceiver { recv })
    }

    /// Close the connection and underlying iroh endpoint cleanly.
    pub async fn close(self) {
        self.conn.close(iroh::endpoint::VarInt::from_u32(0), b"bye");
        self.endpoint.close().await;
    }
}

/// Receiver for `News` frames pushed by `frt-server`.
pub struct NewsReceiver {
    recv: RecvStream,
}

impl NewsReceiver {
    pub async fn next(&mut self) -> Result<News, String> {
        match wire::read_response(&mut self.recv).await {
            Ok(Response::News(n)) => Ok(n),
            Ok(other) => Err(format!("unexpected frame on news stream: {other:?}")),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Ensure `TransportAddr` helper stays used cleanly.
#[allow(dead_code)]
fn _addr_check(a: SocketAddr) -> TransportAddr {
    TransportAddr::Ip(a)
}
