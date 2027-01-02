//! `iroh` QUIC server endpoint (`ALPN frt/box/1`), active connection registry, `News`
//! streams, and fair-use enforcement at the network boundary.
//!
//! Uses `iroh::endpoint::presets::Minimal` with `RelayMode::Disabled` and no address lookup so
//! zero public iroh servers are ever contacted.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frt_box::feed::{Batch, Feed, Told};
use frt_box::message::{MAX_WIRE_REQUEST_BYTES, MAX_WIRE_RESPONSE_BYTES};
use frt_box::{
    ALPN, AccountKey, AccountOrigin, ConnectionKey, CutOff, ListOutcome, MAX_LIST_STREAMS, News,
    NewsNotice, NewsPiece, PutOutcome, Request, Response, ServerSecret, StreamRange,
};
use iroh::endpoint::{
    Connection, IncomingAddr, QuicTransportConfig, RecvStream, SendStream, VarInt, presets,
};
use iroh::{Endpoint, RelayMode, SecretKey};
use tokio::sync::{Notify, OwnedSemaphorePermit, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::config::ServerConfig;
use crate::connlog::{ConnEvent, ConnEventKind};
use crate::engine::{ShelfEngine, SideEffectSink, now_ms};
use crate::fair::{FairUse, IpAcceptError, IpConnGuard, Room, Rooms, take_memory};
use crate::watch::{Refusal, Refusals};
use crate::wire::{self, FrameError};

/// Maximum time a non-`Put` call will pace on its own async task when an account hits its bucket.
const MAX_FAIR_PACE_WAIT: Duration = Duration::from_millis(250);

/// The largest request that belongs to no account yet. The list of the largest space fits.
const MOST_OF_STRANGER: usize = 256 * 1024;

/// So much can be on its way to a device. With a round trip of 200 ms, that is enough for 20 MB per
/// second.
const SEND_WINDOW: u64 = 4 << 20;

/// So much can come of a single request before the server reads it. A connection has room for twice
/// that of all its calls. Otherwise, those that wait for memory could stop the one that has it: the
/// device hears that there is room again only when an eighth of it is free.
const STREAM_WINDOW: u32 = 512 * 1024;

/// The largest answer to a `List`.
const LIST_BYTES: u64 = (MAX_LIST_STREAMS * size_of::<StreamRange>()) as u64;

/// What one connection still has to be told.
struct NewsQueue {
    feed: Mutex<Feed>,
    notify: Notify,
}

impl NewsQueue {
    fn new(device: ConnectionKey) -> Self {
        Self {
            feed: Mutex::new(Feed::new(device)),
            notify: Notify::new(),
        }
    }
}

struct ActiveConn {
    id: u64,
    conn: Connection,
    news: Arc<NewsQueue>,
    memory: Memory,
}

/// Memory for one large request and one large answer at a time, on all connections of a device
/// together.
#[derive(Clone)]
struct Memory {
    rooms: Rooms,
    /// For requests that belong to no account.
    stranger: Room,
}

impl Memory {
    fn new() -> Self {
        Self {
            rooms: Rooms {
                requests: Room::new(MAX_WIRE_REQUEST_BYTES),
                answers: Room::new(MAX_WIRE_RESPONSE_BYTES),
            },
            stranger: Room::new(MOST_OF_STRANGER),
        }
    }
}

/// Active connection registry implementing [`SideEffectSink`] for post-commit `News` and evictions.
#[derive(Default)]
pub struct ConnectionRegistry {
    next_id: AtomicU64,
    by_key: Mutex<HashMap<ConnectionKey, Vec<ActiveConn>>>,
}

impl ConnectionRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn insert(&self, key: ConnectionKey, conn: Connection) -> (u64, Arc<NewsQueue>, Memory) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let news = Arc::new(NewsQueue::new(key));
        let mut guard = self.by_key.lock().unwrap();
        let list = guard.entry(key).or_default();
        let memory = match list.first() {
            Some(other) => other.memory.clone(),
            None => Memory::new(),
        };
        // Bound simultaneous connections from the same device key to at most 4 (evict oldest).
        if list.len() >= 4 {
            let oldest = list.remove(0);
            oldest.conn.close(VarInt::from_u32(4), b"replaced");
        }
        list.push(ActiveConn {
            id,
            conn,
            news: Arc::clone(&news),
            memory: memory.clone(),
        });
        (id, news, memory)
    }

    fn remove(&self, key: ConnectionKey, id: u64) {
        let mut guard = self.by_key.lock().unwrap();
        if let Some(list) = guard.get_mut(&key) {
            list.retain(|c| c.id != id);
            if list.is_empty() {
                guard.remove(&key);
            }
        }
    }

    /// Number of currently active connections.
    pub fn active_count(&self) -> usize {
        self.by_key.lock().unwrap().values().map(Vec::len).sum()
    }

    /// Number of devices with at least one connection.
    pub fn device_count(&self) -> usize {
        self.by_key.lock().unwrap().len()
    }

    /// Close all active connections on server shutdown.
    pub fn close_all(&self) {
        let mut guard = self.by_key.lock().unwrap();
        for (_, list) in guard.drain() {
            for active in list {
                active.conn.close(VarInt::from_u32(0), b"shutdown");
            }
        }
    }
}

impl SideEffectSink for ConnectionRegistry {
    fn on_news(&self, notice: NewsNotice) {
        let guard = self.by_key.lock().unwrap();
        let connected = notice.recipients.iter().filter_map(|key| guard.get(key));
        for active in connected.flatten() {
            active.news.feed.lock().unwrap().push(&notice.item);
            active.news.notify.notify_one();
        }
    }

    fn on_disconnect_all(&self) {
        let all: Vec<_> = self.by_key.lock().unwrap().drain().collect();
        for active in all.into_iter().flat_map(|(_, list)| list) {
            active.conn.close(VarInt::from_u32(6), b"restarted");
        }
    }

    fn on_cut_off(&self, cut_off: &CutOff) {
        let mut to_close = Vec::new();
        {
            let mut guard = self.by_key.lock().unwrap();
            for (key, tag) in &cut_off.news {
                for active in guard.get(key).into_iter().flatten() {
                    active.news.feed.lock().unwrap().cut_off(*tag);
                    active.news.notify.notify_one();
                }
            }
            for key in &cut_off.devices {
                if let Some(list) = guard.remove(key) {
                    to_close.extend(list);
                }
            }
        }
        for active in to_close {
            active.conn.close(VarInt::from_u32(3), b"removed");
        }
    }
}

/// Bind an `iroh` QUIC server [`Endpoint`] on `cfg.bind_addr()` using `ALPN frt/box/1`.
///
/// Never uses public iroh relays or address lookups (`presets::Minimal` + `RelayMode::Disabled`).
pub async fn bind_endpoint(
    secret: &ServerSecret,
    cfg: &ServerConfig,
) -> Result<(Endpoint, SocketAddr), String> {
    let iroh_secret = SecretKey::from_bytes(&secret.to_seed());
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(cfg.fair_use.max_concurrent_bidi_streams))
        .max_concurrent_uni_streams(VarInt::from_u32(4))
        // Until the device has shown that it is on a list.
        .receive_window(VarInt::from_u32(MOST_OF_STRANGER as u32))
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .send_window(SEND_WINDOW)
        .build();

    let endpoint = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr(cfg.bind_addr())
        .map_err(|e| format!("invalid bind address {}: {e}", cfg.bind_addr()))?
        .relay_mode(RelayMode::Disabled)
        .clear_address_lookup()
        .secret_key(iroh_secret)
        .alpns(vec![ALPN.to_vec()])
        .transport_config(transport)
        .bind()
        .await
        .map_err(|e| format!("failed to bind iroh endpoint on {}: {e}", cfg.bind_addr()))?;

    let bound = endpoint
        .bound_sockets()
        .into_iter()
        .next()
        .ok_or_else(|| "iroh endpoint reported zero bound sockets".to_owned())?;
    Ok((endpoint, bound))
}

/// Run the main accept loop until `shutdown` fires.
pub async fn serve_endpoint(
    endpoint: Endpoint,
    engine: ShelfEngine,
    fair: FairUse,
    registry: Arc<ConnectionRegistry>,
    refusals: Arc<Refusals>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            incoming_opt = endpoint.accept() => {
                let Some(incoming) = incoming_opt else {
                    break;
                };
                let peer_addr = match incoming.remote_addr() {
                    IncomingAddr::Ip(addr) => addr,
                    _ => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
                };
                let ip_guard = match fair.try_accept_ip(peer_addr.ip()) {
                    Ok(g) => g,
                    Err(err) => {
                        let (kind, refusal) = match err {
                            IpAcceptError::RateLimited => {
                                (ConnEventKind::RejectedRateLimit, Refusal::ConnectionRate)
                            }
                            IpAcceptError::IpCapReached | IpAcceptError::GlobalCapReached => {
                                (ConnEventKind::RejectedCap, Refusal::ConnectionLimit)
                            }
                        };
                        refusals.count(refusal);
                        engine.record_conn_event(ConnEvent {
                            ts_ms: now_ms(),
                            kind,
                            peer_addr,
                            conn_key: None,
                            account: None,
                            detail: format!("{err:?}"),
                        });
                        incoming.refuse();
                        continue;
                    }
                };

                let engine_c = engine.clone();
                let fair_c = fair.clone();
                let registry_c = Arc::clone(&registry);
                let refusals_c = Arc::clone(&refusals);
                let shutdown_c = shutdown.clone();
                tokio::spawn(async move {
                    let Ok(conn) = incoming.await else {
                        return;
                    };
                    handle_connection(
                        conn, peer_addr, ip_guard, engine_c, fair_c, registry_c, refusals_c,
                        shutdown_c,
                    )
                    .await;
                });
            }
        }
    }

    registry.close_all();
    endpoint.close().await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    conn: Connection,
    initial_peer_addr: SocketAddr,
    mut ip_guard: IpConnGuard,
    engine: ShelfEngine,
    fair: FairUse,
    registry: Arc<ConnectionRegistry>,
    refusals: Arc<Refusals>,
    mut shutdown: watch::Receiver<bool>,
) {
    let conn_key = ConnectionKey(*conn.remote_id().as_bytes());
    let peer_addr = current_peer_addr(&conn, initial_peer_addr);

    // Acquire per-account (or unregistered) open-connection cap.
    let authorizing_accounts = {
        let guard = engine.bindings().read().unwrap();
        guard.accounts_for_key(conn_key)
    };
    if !authorizing_accounts.is_empty() {
        ip_guard.registered();
    }
    let Some(_acct_conn_guard) = fair.try_acquire_account_conns(&authorizing_accounts) else {
        refusals.count(Refusal::ConnectionLimit);
        engine.record_conn_event(ConnEvent {
            ts_ms: now_ms(),
            kind: ConnEventKind::RejectedCap,
            peer_addr,
            conn_key: Some(conn_key),
            account: authorizing_accounts.first().map(|(a, _)| *a),
            detail: "account_open_connections_cap".into(),
        });
        conn.close(VarInt::from_u32(2), b"connection limit");
        return;
    };

    engine.record_conn_event(ConnEvent {
        ts_ms: now_ms(),
        kind: ConnEventKind::Connect,
        peer_addr,
        conn_key: Some(conn_key),
        account: authorizing_accounts.first().map(|(a, _)| *a),
        detail: "connected".into(),
    });

    let (reg_id, news_queue, memory) = registry.insert(conn_key, conn.clone());

    let news_task = tokio::spawn(run_news_sender(
        conn.clone(),
        conn_key,
        Arc::clone(&news_queue),
        engine.clone(),
        fair.clone(),
    ));

    let calls = Calls {
        device: conn_key,
        engine: engine.clone(),
        fair,
        refusals,
        news: news_queue,
        memory,
    };
    let mut is_stranger = true;
    loop {
        if is_stranger && calls.is_registered() {
            is_stranger = false;
            let streams = calls.fair.config().max_concurrent_bidi_streams;
            conn.set_receive_window(VarInt::from_u32(streams.saturating_mul(2 * STREAM_WINDOW)));
        }
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    conn.close(VarInt::from_u32(0), b"shutdown");
                    break;
                }
            }
            bi = conn.accept_bi() => {
                let Ok((mut send, mut recv)) = bi else {
                    break;
                };
                let addr = current_peer_addr(&conn, peer_addr);
                let calls = calls.clone();
                tokio::spawn(async move {
                    let longest = calls.fair.config().longest_call;
                    let answer = calls.answer(&mut send, &mut recv, addr);
                    if timeout(longest, answer).await.is_err() {
                        let _ = send.reset(VarInt::from_u32(7));
                    }
                });
            }
        }
    }

    news_task.abort();
    registry.remove(conn_key, reg_id);

    engine.record_conn_event(ConnEvent {
        ts_ms: now_ms(),
        kind: ConnEventKind::Disconnect,
        peer_addr: current_peer_addr(&conn, peer_addr),
        conn_key: Some(conn_key),
        account: authorizing_accounts.first().map(|(a, _)| *a),
        detail: "closed".into(),
    });
}

async fn run_news_sender(
    conn: Connection,
    device: ConnectionKey,
    queue: Arc<NewsQueue>,
    engine: ShelfEngine,
    fair: FairUse,
) {
    let mut uni: Option<SendStream> = None;
    // Tags whose account has no traffic left. The others go on meanwhile.
    let mut without_traffic = BTreeSet::new();
    let mut waiting = JoinSet::new();
    let authorized = |tag| {
        let bindings = engine.bindings().read().unwrap();
        bindings.authorized_account(device, tag)
    };
    loop {
        let paid = match waiting.try_join_next() {
            Some(paid) => Some(paid),
            None => {
                let next = queue.feed.lock().unwrap().next(&without_traffic);
                if let Some((tag, bytes)) = next {
                    if let Some((account, origin)) = authorized(tag)
                        && !fair.try_take_news_bytes(account, origin, bytes)
                    {
                        let fair = fair.clone();
                        without_traffic.insert(tag);
                        waiting.spawn(async move {
                            fair.take_news_bytes(account, origin, bytes).await;
                            (tag, bytes)
                        });
                        continue;
                    }
                    Some(Ok((tag, bytes)))
                } else {
                    tokio::select! {
                        Some(paid) = waiting.join_next() => Some(paid),
                        _ = queue.notify.notified() => None,
                    }
                }
            }
        };
        let (tag, bytes) = match paid {
            Some(Ok(paid)) => paid,
            Some(Err(_)) => return,
            None => continue,
        };
        without_traffic.remove(&tag);
        let Some(batch) = queue.feed.lock().unwrap().take(tag, bytes) else {
            continue;
        };
        let news = match batch {
            Batch::Behind(tag) => News::Behind { tag },
            Batch::Pieces(pieces) => {
                // No longer on the list.
                if authorized(tag).is_none() {
                    continue;
                }
                let Some((last, _)) = pieces.last() else {
                    continue;
                };
                News::Pieces {
                    tag,
                    position: last.position,
                    pieces: pieces
                        .iter()
                        .filter(|(_, told)| *told != Told::Own)
                        .map(|(item, _)| NewsPiece {
                            stream: item.stream,
                            number: item.number,
                            size: item.size,
                            bytes: item.bytes.clone(),
                        })
                        .collect(),
                }
            }
        };
        if uni.is_none() {
            match conn.open_uni().await {
                Ok(s) => uni = Some(s),
                Err(_) => return,
            }
        }
        let stream = uni.as_mut().unwrap();
        if wire::write_news_frame(stream, &Response::News(news))
            .await
            .is_err()
        {
            return;
        }
    }
}

/// What the calls of a connection need.
#[derive(Clone)]
struct Calls {
    device: ConnectionKey,
    engine: ShelfEngine,
    fair: FairUse,
    refusals: Arc<Refusals>,
    news: Arc<NewsQueue>,
    memory: Memory,
}

impl Calls {
    /// Whether the device is on the list of a space.
    fn is_registered(&self) -> bool {
        let bindings = self.engine.bindings().read().unwrap();
        !bindings.accounts_for_key(self.device).is_empty()
    }

    async fn room_for_answer(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        bytes: u64,
    ) -> Vec<OwnedSemaphorePermit> {
        let of_account = self.fair.rooms_of(account, origin).answers;
        let rooms = [
            &self.memory.rooms.answers,
            &of_account,
            &self.fair.rooms.answers,
        ];
        take_memory(rooms, bytes).await
    }

    async fn answer(&self, send: &mut SendStream, recv: &mut RecvStream, peer_addr: SocketAddr) {
        let Self {
            device: caller,
            engine,
            fair,
            refusals,
            news,
            memory,
        } = self;
        let caller = *caller;
        let malformed = |err, send: &mut SendStream| {
            // A connection that ended in the middle of a message is not refused.
            if !matches!(err, FrameError::Io(_)) {
                refusals.count(Refusal::Malformed);
            }
            let _ = send.reset(VarInt::from_u32(1));
        };
        let begun = match wire::Begun::read(recv).await {
            Ok(begun) => begun,
            Err(err) => return malformed(err, send),
        };
        let wire_in_bytes = begun.size();
        let of_space = begun.tag().and_then(|tag| {
            let bindings = engine.bindings().read().unwrap();
            bindings.authorized_account(caller, tag)
        });
        let request_room = match of_space {
            Some((account, origin)) => {
                let of_account = fair.rooms_of(account, origin).requests;
                let rooms = [&memory.rooms.requests, &of_account, &fair.rooms.requests];
                take_memory(rooms, wire_in_bytes).await
            }
            None if wire_in_bytes <= MOST_OF_STRANGER as u64 => {
                vec![memory.stranger.take(wire_in_bytes).await]
            }
            None => {
                let Some(answer) = begun.unknown() else {
                    return malformed(FrameError::TooLarge(wire_in_bytes as usize), send);
                };
                refusals.count(Refusal::Unknown);
                let _ = wire::write_response(send, answer).await;
                return;
            }
        };
        let request = match begun.finish(recv).await {
            Ok(request) => request,
            Err(err) => return malformed(err, send),
        };

        // Determine fair-use account attribution using the engine's read-only authorized bindings
        // (never leaks tag existence: unauthorized or foreign tags map to `None`, identical to missing).
        let fair_acct: Option<(AccountKey, AccountOrigin)> = {
            let guard = engine.bindings().read().unwrap();
            match &request {
                Request::CreateAccount(_) => None,
                Request::Register(list) => guard
                    .account_origin(list.account)
                    .map(|o| (list.account, o)),
                Request::Hello(r) => guard.authorized_account(caller, r.tag),
                Request::List(r) => guard.authorized_account(caller, r.tag),
                Request::Put(r) => guard.authorized_account(caller, r.tag),
                Request::Get(r) => guard.authorized_account(caller, r.tag),
                Request::Done(r) => guard.authorized_account(caller, r.tag),
            }
        };

        let is_put = matches!(request, Request::Put(_));

        // Enforce per-account request + inbound traffic buckets BEFORE touching the writer thread!
        match fair_acct {
            Some((acct, origin)) => {
                if let Err(wait) = fair.try_take_account_request(acct, origin, wire_in_bytes) {
                    engine.record_rate_limited(acct);
                    if is_put {
                        refusals.count(Refusal::RateLimited);
                        // Gently pace abusive Put flooders before replying RateLimited so a tight
                        // retry loop cannot burn QUIC/TLS CPU on other accounts' cores.
                        tokio::time::sleep(wait.min(Duration::from_millis(25))).await;
                        let _ = wire::write_response(send, Response::Put(PutOutcome::RateLimited))
                            .await;
                        return;
                    }
                    // Non-Put calls pace gently in their own async task without touching the writer.
                    tokio::time::sleep(wait.min(MAX_FAIR_PACE_WAIT)).await;
                    if fair
                        .try_take_account_request(acct, origin, wire_in_bytes)
                        .is_err()
                    {
                        refusals.count(Refusal::RateLimited);
                        let _ = send.reset(VarInt::from_u32(5));
                        return;
                    }
                }
            }
            None => {
                if let Err(wait) = fair.try_take_anon_request(peer_addr.ip()) {
                    tokio::time::sleep(wait.min(MAX_FAIR_PACE_WAIT)).await;
                    if fair.try_take_anon_request(peer_addr.ip()).is_err() {
                        refusals.count(Refusal::RateLimited);
                        let _ = send.reset(VarInt::from_u32(5));
                        return;
                    }
                }
            }
        }

        let mut room = None;
        if let (Request::List(_), Some((account, origin))) = (&request, fair_acct) {
            room = Some(self.room_for_answer(account, origin, LIST_BYTES).await);
        }

        // Acquire per-account in-flight writer permit so no account can flood the writer queue while
        // still allowing legitimate in-quota concurrent Puts to pipeline and share a group commit.
        let in_flight = fair.acquire_in_flight(fair_acct).await;

        // Pieces that are saved from here on wait, until it is known whether the answer contains them.
        let asked = match &request {
            Request::List(r) => Some((r.tag, news.feed.lock().unwrap().ask(r.tag))),
            _ => None,
        };

        let answer = match engine
            .ask(
                caller,
                peer_addr,
                request,
                wire_in_bytes,
                fair_acct.map(|(a, _)| a),
            )
            .await
        {
            Ok(answer) => answer,
            Err(_) => {
                let _ = send.reset(VarInt::from_u32(6));
                return;
            }
        };
        // Others of the account may go on, however long this device takes to read its answer.
        drop((in_flight, request_room));
        if let Some((account, origin, bytes)) = answer.contents() {
            room = Some(self.room_for_answer(account, origin, bytes).await);
        }
        let Ok(output) = engine.read(answer) else {
            let _ = send.reset(VarInt::from_u32(6));
            return;
        };

        if let (Some((tag, round)), Response::List(answer)) = (asked, &output.response) {
            let position = match answer {
                ListOutcome::Streams { position, .. } => Some(*position),
                ListOutcome::Unknown => None,
            };
            news.feed.lock().unwrap().start(tag, round, position);
            news.notify.notify_one();
        }

        if let Some(refusal) = Refusal::of(&output.response) {
            refusals.count(refusal);
        }

        // Debit outbound traffic bytes (e.g. `Get` pieces) against the owning account's traffic bucket.
        if output.outbound_bytes > 0
            && let Some((acct, origin)) = output.account
        {
            fair.debit_account_outbound_bytes(acct, origin, output.outbound_bytes);
        }

        let _ = wire::write_response(send, output.response).await;
        drop(room);
    }
}

fn current_peer_addr(conn: &Connection, fallback: SocketAddr) -> SocketAddr {
    for path in conn.paths().iter() {
        if path.is_selected()
            && let iroh::TransportAddr::Ip(addr) = path.remote_addr()
        {
            return *addr;
        }
    }
    for path in conn.paths().iter() {
        if let iroh::TransportAddr::Ip(addr) = path.remote_addr() {
            return *addr;
        }
    }
    fallback
}
