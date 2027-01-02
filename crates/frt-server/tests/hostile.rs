//! Devices that keep to the protocol, but take no answers and finish no requests.

use std::fs::OpenOptions;
use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frt_box::{
    AccountKey, AccountLimits, AccountSecret, ConnectionKey, ConnectionSecret,
    CreateAccountRequest, GetOutcome, GetRequest, HelloRequest, MAX_GET_BYTES, PutOutcome,
    PutRequest, RegisterOutcome, Request, ServerKey, SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::RunningServer;
use frt_server::client::MailboxClient;
use frt_server::config::ServerConfig;
use frt_server::wire;
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey};
use tokio::task::JoinSet;
use tokio::time::timeout;

mod program;
use program::{BUILT, Folder, Server, new_account, settings};

const TAG: SpaceTag = SpaceTag([1; 32]);
/// So many calls can a connection have at the same time.
const CALLS: usize = 16;
/// Far less than the time after which the server gives up a call.
const SOON: Duration = Duration::from_secs(10);

fn secret(seed: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([seed; 32])
}

fn key(seed: u8) -> ConnectionKey {
    secret(seed).public()
}

fn stream() -> StreamRef {
    StreamRef::numbered(StreamId::derive(TAG, "log", &[]))
}

/// A server with one account.
struct Place {
    server: Server,
    address: SocketAddr,
    server_key: ServerKey,
    account: AccountSecret,
    _folder: Folder,
}

impl Place {
    fn new(name: &str) -> Self {
        Self::with(name, "")
    }

    fn with(name: &str, more_settings: &str) -> Self {
        let folder = Folder::new(name);
        let (settings, port, _) = settings(&folder);
        let mut file = OpenOptions::new().append(true).open(&settings).unwrap();
        file.write_all(more_settings.as_bytes()).unwrap();
        let server = Server::start(Path::new(BUILT), &settings);
        let code = new_account(&settings);
        Self {
            server,
            address: format!("127.0.0.1:{port}").parse().unwrap(),
            server_key: code.server_key,
            account: code.account_secret().unwrap(),
            _folder: folder,
        }
    }

    async fn connect(&self, seed: u8) -> MailboxClient {
        let secret = secret(seed);
        let connected = MailboxClient::connect(&secret, self.server_key, self.address);
        connected.await.unwrap()
    }

    fn list(
        &self,
        number: u64,
        tag: SpaceTag,
        seeds: &[u8],
        before: Option<SpaceTag>,
    ) -> SpaceList {
        let keys = seeds.iter().map(|&seed| key(seed)).collect();
        SpaceList::sign(&self.account, tag, number, keys, before).unwrap()
    }

    /// How much memory the server has now, without files.
    fn memory(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.server.child.id()));
        let status = status.unwrap();
        let line = status.lines().find(|line| line.starts_with("RssAnon:"));
        let kb = line.unwrap().split_whitespace().nth(1).unwrap();
        kb.parse::<u64>().unwrap() * 1024
    }

    async fn connect_hostile(&self, seed: u8) -> Hostile {
        // It allows the server to send nothing at all on a stream.
        let transport = QuicTransportConfig::builder()
            .stream_receive_window(VarInt::from_u32(0))
            .build();
        let endpoint = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .relay_mode(RelayMode::Disabled)
            .clear_address_lookup()
            .secret_key(SecretKey::from_bytes(&secret(seed).to_seed()))
            .transport_config(transport)
            .bind()
            .await
            .unwrap();
        let server = EndpointId::from_bytes(&self.server_key.0).unwrap();
        let to = EndpointAddr::new(server).with_ip_addr(self.address);
        let connection = endpoint.connect(to, frt_box::ALPN).await.unwrap();
        Hostile {
            _endpoint: endpoint,
            connection,
            unread: Vec::new(),
        }
    }
}

struct Hostile {
    _endpoint: Endpoint,
    connection: Connection,
    unread: Vec<RecvStream>,
}

impl Hostile {
    async fn ask(&mut self, request: &Request, times: usize) {
        for _ in 0..times {
            let opened = timeout(SOON, self.connection.open_bi()).await;
            let (mut send, recv) = opened.unwrap().unwrap();
            wire::write_request(&mut send, request).await.unwrap();
            self.unread.push(recv);
        }
        // Until the server has worked on all of them.
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_that_nobody_reads_block_nobody() {
    let place = Place::new("unread");
    let bob = place.connect(2).await;
    let registered = bob.register(place.list(1, TAG, &[1, 2], None)).await;
    assert_eq!(registered.unwrap(), RegisterOutcome::Ok);

    let mut mallory = place.connect_hostile(1).await;
    let hello = Request::Hello(HelloRequest { tag: TAG });
    mallory.ask(&hello, CALLS).await;
    let put = timeout(SOON, bob.put(TAG, stream(), 1, vec![1; 100])).await;
    assert_eq!(put.expect("a teammate waits").unwrap(), PutOutcome::Ok);
    // Nobody could remove Mallory otherwise.
    let without = place.list(2, SpaceTag([2; 32]), &[2], Some(TAG));
    let registered = timeout(SOON, bob.register(without)).await;
    assert_eq!(
        registered.expect("the owner waits").unwrap(),
        RegisterOutcome::Ok
    );

    // Those without an account share something too.
    let mut stranger = place.connect_hostile(3).await;
    let create = |seed| CreateAccountRequest {
        account_key: AccountSecret::from_seed([seed; 32]).public(),
        contact: None,
    };
    stranger
        .ask(&Request::CreateAccount(create(50)), CALLS)
        .await;
    let account: AccountKey = create(51).account_key;
    let other = place.connect(4).await;
    let created = timeout(SOON, other.create_account(account, None)).await;
    created.expect("another stranger waits").unwrap();
    place.server.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_that_nobody_reads_take_little_memory() {
    const PIECE: usize = 4_000_000;
    let place = Place::new("unread-memory");
    let bob = place.connect(2).await;
    let registered = bob.register(place.list(1, TAG, &[1, 2], None)).await;
    assert_eq!(registered.unwrap(), RegisterOutcome::Ok);
    for number in 1..=3 {
        let put = bob.put(TAG, stream(), number, vec![number as u8; PIECE]);
        assert_eq!(put.await.unwrap(), PutOutcome::Ok);
    }

    let before = place.memory();
    let get = Request::Get(GetRequest {
        tag: TAG,
        stream: stream(),
        from: 1,
        max_bytes: MAX_GET_BYTES as u32,
    });
    let mut connections = Vec::new();
    for _ in 0..4 {
        let mut mallory = place.connect_hostile(1).await;
        mallory.ask(&get, CALLS).await;
        connections.push(mallory);
    }
    let more = place.memory().saturating_sub(before);
    println!("{more} bytes more for 64 answers of 12 MB");
    assert!(more < 60_000_000, "{more} bytes more");

    let get = timeout(SOON, bob.get(TAG, stream(), 1, MAX_GET_BYTES as u32)).await;
    let GetOutcome::Pieces(pieces) = get.expect("a teammate waits").unwrap() else {
        panic!("nothing");
    };
    assert_eq!(pieces.len(), 3);
    place.server.stop();
}

/// Each announces a large request, and sends all of it except for the last byte.
#[tokio::test(flavor = "multi_thread")]
async fn unfinished_requests_take_little_memory() {
    let place = Place::new("unfinished");
    let bob = place.connect(2).await;
    let registered = bob.register(place.list(1, TAG, &[1, 2], None)).await;
    assert_eq!(registered.unwrap(), RegisterOutcome::Ok);

    let before = place.memory();
    let foreign = SpaceTag([7; 32]);
    let mut connections = Vec::new();
    let mut sending = JoinSet::new();
    // Mallory is in the team, and the others are in none.
    for (seed, tag) in [
        (1, TAG),
        (1, TAG),
        (1, TAG),
        (1, TAG),
        (3, foreign),
        (4, foreign),
    ] {
        let hostile = place.connect_hostile(seed).await;
        let put = Request::Put(PutRequest {
            tag,
            stream: stream(),
            number: 1,
            bytes: vec![1; 4_500_000],
        });
        // The size is right for a small request, and wrong for what it says.
        let create = Request::CreateAccount(CreateAccountRequest {
            account_key: AccountSecret::from_seed([50; 32]).public(),
            contact: None,
        });
        let mut large = create.encode();
        large.resize(4_500_000, 0);
        for bytes in [put.encode(), large] {
            let bytes = Arc::new(bytes);
            for _ in 0..CALLS / 2 {
                let opened = timeout(SOON, hostile.connection.open_bi()).await;
                let (mut send, recv) = opened.unwrap().unwrap();
                let bytes = Arc::clone(&bytes);
                sending.spawn(async move {
                    let length = bytes.len() as u32;
                    let _ = send.write_all(&length.to_le_bytes()).await;
                    let _ = send.write_all(&bytes[..bytes.len() - 1]).await;
                    std::future::pending::<()>().await;
                    drop((send, recv));
                });
            }
        }
        connections.push(hostile);
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let more = place.memory().saturating_sub(before);
    println!("{more} bytes more for 96 requests of 4.5 MB");
    assert!(more < 60_000_000, "{more} bytes more");

    // Everybody else goes on.
    let put = timeout(SOON, bob.put(TAG, stream(), 2, vec![2; 4_500_000])).await;
    assert_eq!(put.expect("a teammate waits").unwrap(), PutOutcome::Ok);
    let other = place.connect(5).await;
    let key = AccountSecret::from_seed([51; 32]).public();
    let created = timeout(SOON, other.create_account(key, None)).await;
    created.expect("another stranger waits").unwrap();
    place.server.stop();
}

/// The server answers a large request for an unknown space without reading it.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_was_removed_hears_it_for_large_pieces_too() {
    let place = Place::new("foreign");
    let eve = place.connect(3).await;
    for bytes in [100, 4_500_000] {
        let put = timeout(SOON, eve.put(TAG, stream(), 1, vec![1; bytes])).await;
        assert_eq!(put.unwrap().unwrap(), PutOutcome::Unknown, "{bytes}");
    }
    // The connection is still good, and large pieces may come as soon as the space is registered.
    let registered = eve.register(place.list(1, TAG, &[3], None)).await;
    assert_eq!(registered.unwrap(), RegisterOutcome::Ok);
    let put = eve.put(TAG, stream(), 1, vec![1; 4_500_000]).await;
    assert_eq!(put.unwrap(), PutOutcome::Ok);
    place.server.stop();
}

/// They wait for each other, but what waits must not take the line of what is read.
///
/// A busy computer may need long for 88 MB, but one that hangs needs two minutes, until the calls end.
#[tokio::test(flavor = "multi_thread")]
async fn large_pieces_of_one_device_do_not_stop_each_other() {
    let traffic = "fair_use_bytes_per_sec = 400000000\nfair_use_bytes_burst = 400000000\n";
    let place = Place::with("parallel", traffic);
    let bob = Arc::new(place.connect(2).await);
    let registered = bob.register(place.list(1, TAG, &[1, 2], None)).await;
    assert_eq!(registered.unwrap(), RegisterOutcome::Ok);
    let mut tasks = JoinSet::new();
    for number in 1..=20 {
        let bob = Arc::clone(&bob);
        tasks.spawn(async move { bob.put(TAG, stream(), number, vec![1; 4_400_000]).await });
    }
    let all = async {
        while let Some(put) = tasks.join_next().await {
            assert_eq!(put.unwrap().unwrap(), PutOutcome::Ok);
        }
    };
    timeout(6 * SOON, all)
        .await
        .expect("they wait for each other");
    place.server.stop();
}

/// Each account may move so much per second, and so much at once. It is far less than what a server
/// can do that was built without optimizations.
const TRAFFIC: u64 = MB;
const AT_ONCE: u64 = 5 * MB;
const MB: u64 = 1_000_000;

#[tokio::test(flavor = "multi_thread")]
async fn downloads_keep_to_the_traffic_of_the_account() {
    let traffic = format!("fair_use_bytes_per_sec = {TRAFFIC}\nfair_use_bytes_burst = {AT_ONCE}\n");
    let place = Place::with("downloads", &traffic);
    let ana = Arc::new(place.connect(1).await);
    let bob = place.connect(2).await;
    let registered = bob.register(place.list(1, TAG, &[1, 2], None)).await;
    assert_eq!(registered.unwrap(), RegisterOutcome::Ok);
    let put = bob.put(TAG, stream(), 1, vec![1; MB as usize]).await;
    assert_eq!(put.unwrap(), PutOutcome::Ok);

    let begin = Instant::now();
    let end = begin + Duration::from_secs(5);
    let mut tasks = JoinSet::new();
    for _ in 0..8 {
        let ana = Arc::clone(&ana);
        tasks.spawn(async move {
            let mut got = 0;
            loop {
                let get = ana.get(TAG, stream(), 1, MAX_GET_BYTES as u32);
                let Ok(answer) = tokio::time::timeout_at(end.into(), get).await else {
                    return got;
                };
                let GetOutcome::Pieces(pieces) = answer.expect("Ana is cut off") else {
                    panic!("nothing");
                };
                got += pieces.iter().map(|it| it.bytes.len() as u64).sum::<u64>();
            }
        });
    }
    // A part of the traffic stays for what the others bring.
    for number in 1..=40 {
        let small = StreamRef::numbered(StreamId::derive(TAG, "small", &[]));
        let put = bob.put(TAG, small, number, vec![2; 4_000]).await;
        assert_eq!(put.unwrap(), PutOutcome::Ok, "{number}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut got = 0;
    while let Some(part) = tasks.join_next().await {
        got += part.unwrap();
    }
    println!("{got} bytes in {:?}", begin.elapsed());
    // A quarter of what is there at once is not for downloads.
    assert!(got <= AT_ONCE * 3 / 4 + 5 * TRAFFIC, "{got} bytes");
    assert!(got >= 5 * MB, "only {got} bytes");
    place.server.stop();
}

/// What the server refuses needs its line too.
#[tokio::test(flavor = "multi_thread")]
async fn refused_uploads_keep_to_the_traffic() {
    const SECONDS: u64 = 4;
    let put = |tag| {
        let bytes = vec![1; 4_400_000];
        let (stream, number) = (stream(), 1);
        #[rustfmt::skip]
        let put = Request::Put(PutRequest { tag, stream, number, bytes });
        put.encode()
    };
    let damaged = |mut bytes: Vec<u8>| {
        *bytes.last_mut().unwrap() = 2;
        bytes.push(0);
        bytes
    };
    let create = Request::CreateAccount(CreateAccountRequest {
        account_key: AccountSecret::from_seed([50; 32]).public(),
        contact: None,
    });
    let mut large = create.encode();
    large.resize(4_400_000, 0);
    let mut small = create.encode();
    small.resize(200_000, 0);
    // It says itself that it is larger than any request.
    let huge = [&u32::MAX.to_le_bytes()[..], &[1; 500_000]].concat();
    // Whatever the account or the address pays for, and nothing of both.
    let kinds = [
        ("too much for the account", put(TAG), 2),
        ("damaged", damaged(put(TAG)), 2),
        ("unknown space", put(SpaceTag([7; 32])), 1),
        ("no such request", large, 1),
        ("no such small request", small, 1),
        ("huge", huge, 1),
    ];
    let mut tests = JoinSet::new();
    for (at, (name, mut bytes, payers)) in kinds.into_iter().enumerate() {
        if name != "huge" {
            bytes = [&(bytes.len() as u32).to_le_bytes()[..], &bytes].concat();
        }
        tests.spawn(async move {
            let folder = Folder::new(&format!("refused-{at}"));
            let mut config = ServerConfig {
                data_dir: folder.join("data"),
                bind_ip: [127, 0, 0, 1].into(),
                port: 0,
                ..ServerConfig::default()
            };
            config.fair_use.bytes_per_sec = TRAFFIC;
            config.fair_use.bytes_burst = AT_ONCE;
            config.fair_use.open_bytes_per_sec = TRAFFIC;
            config.fair_use.open_bytes_burst = AT_ONCE;
            let server = RunningServer::start_in_process(&config).await.unwrap();
            let account = AccountSecret::from_seed([9; 32]);
            let limits = AccountLimits::default();
            let added = server.engine.add_account(account.public(), None, limits);
            added.await.unwrap();
            let secret = secret(1);
            let mallory = MailboxClient::connect(&secret, server.server_key, server.bound_addr);
            let mallory = mallory.await.unwrap();
            let list = SpaceList::sign(&account, TAG, 1, vec![key(1)], None).unwrap();
            assert_eq!(mallory.register(list).await.unwrap(), RegisterOutcome::Ok);
            let end = Instant::now() + Duration::from_secs(SECONDS);
            let bytes = Arc::new(bytes);
            let mut tasks = JoinSet::new();
            for _ in 0..16 {
                let (bytes, connection) = (Arc::clone(&bytes), mallory.connection().clone());
                let flood = async move {
                    loop {
                        let (mut send, mut recv) = connection.open_bi().await.unwrap();
                        let _ = send.write_all(&bytes).await;
                        let _ = send.finish();
                        let _ = wire::read_response(&mut recv).await;
                    }
                };
                tasks.spawn(tokio::time::timeout_at(end.into(), flood));
            }
            while let Some(task) = tasks.join_next().await {
                task.unwrap().unwrap_err();
            }
            let sent = mallory.connection().stats().udp_tx.bytes;
            println!("{name}: {sent} bytes");
            // At once, in this time, and what is on its way. QUIC adds a little.
            let most = payers * (AT_ONCE + SECONDS * TRAFFIC) + CALLS as u64 * 512 * 1024 + MB;
            assert!(sent <= most, "{name}: {sent} bytes, and not {most}");
            mallory.close().await;
            server.shutdown().await;
        });
    }
    while let Some(test) = tests.join_next().await {
        test.unwrap();
    }
}
