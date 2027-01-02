//! Fair-use isolation tests (Phase B.5):
//! 1. Per-account open-connection caps isolate accounts cleanly.
//! 2. Account A exhausting 100% of its request, traffic, and in-flight shares does not slow down
//!    Account B by more than 10%.

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use frt_box::{
    AccountLimits, AccountSecret, ConnectionSecret, GetOutcome, HelloOutcome, PutOutcome,
    RegisterOutcome, SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::RunningServer;
use frt_server::client::MailboxClient;
use frt_server::config::{FairUseConfig, ServerConfig};
use tokio::sync::watch;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn fresh_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!(
        "/var/tmp/frt-srv-fair-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn open_connections_bucket_caps_account_a_without_affecting_account_b() {
    let dir = fresh_dir("conncap");
    let mut cfg = ServerConfig {
        data_dir: dir.clone(),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        ..ServerConfig::default()
    };
    cfg.fair_use = FairUseConfig {
        max_open_connections: 2,
        ..FairUseConfig::default()
    };

    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let acct_a = AccountSecret::from_seed([10; 32]);
    let acct_b = AccountSecret::from_seed([20; 32]);
    server
        .engine
        .add_account(acct_a.public(), None, AccountLimits::default())
        .await
        .unwrap();
    server
        .engine
        .add_account(acct_b.public(), None, AccountLimits::default())
        .await
        .unwrap();

    let a1 = ConnectionSecret::from_seed([11; 32]);
    let a2 = ConnectionSecret::from_seed([12; 32]);
    let a3 = ConnectionSecret::from_seed([13; 32]);
    let b1 = ConnectionSecret::from_seed([21; 32]);

    let tag_a = SpaceTag([0xaa; 32]);
    let tag_b = SpaceTag([0xbb; 32]);

    // Register spaces for Account A (3 devices) and Account B (1 device).
    let reg_client = MailboxClient::connect(&a1, server.server_key, server.bound_addr)
        .await
        .unwrap();
    assert_eq!(
        reg_client
            .register(
                SpaceList::sign(
                    &acct_a,
                    tag_a,
                    1,
                    vec![a1.public(), a2.public(), a3.public()],
                    None
                )
                .unwrap()
            )
            .await
            .unwrap(),
        RegisterOutcome::Ok
    );
    assert_eq!(
        reg_client
            .register(SpaceList::sign(&acct_b, tag_b, 1, vec![b1.public()], None).unwrap())
            .await
            .unwrap(),
        RegisterOutcome::Ok
    );
    reg_client.close().await;

    // Now Account A opens 2 connections (reaches max_open_connections = 2).
    let ca1 = MailboxClient::connect(&a1, server.server_key, server.bound_addr)
        .await
        .unwrap();
    let ca2 = MailboxClient::connect(&a2, server.server_key, server.bound_addr)
        .await
        .unwrap();
    // Ensure both are registered as live before opening the 3rd.
    assert!(ca1.hello(tag_a).await.is_ok());
    assert!(ca2.hello(tag_a).await.is_ok());

    // 3rd connection for Account A must be refused/closed by the server!
    let ca3 = MailboxClient::connect(&a3, server.server_key, server.bound_addr)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), ca3.connection().closed())
        .await
        .expect("3rd connection for Account A should be closed at max_open_connections=2");

    // Account B connects and works with zero issues!
    let cb1 = MailboxClient::connect(&b1, server.server_key, server.bound_addr)
        .await
        .unwrap();
    assert!(matches!(
        cb1.hello(tag_b).await.unwrap(),
        HelloOutcome::Welcome { .. }
    ));

    ca1.close().await;
    ca2.close().await;
    ca3.close().await;
    cb1.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

/// Any account can list any key. That must not keep the device from its own team.
#[tokio::test]
async fn a_full_account_does_not_lock_out_a_device_of_another_team() {
    let dir = fresh_dir("foreign");
    let mut cfg = ServerConfig {
        data_dir: dir.clone(),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        ..ServerConfig::default()
    };
    cfg.fair_use.max_open_connections = 2;
    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let [eve, mallory, bob] = [1, 2, 3].map(|n| ConnectionSecret::from_seed([n; 32]));
    let connect = async |device: &ConnectionSecret| {
        let client = MailboxClient::connect(device, server.server_key, server.bound_addr);
        client.await.unwrap()
    };
    let first = connect(&eve).await;
    for (seed, tag, keys) in [
        (
            10,
            TAG_A,
            vec![eve.public(), mallory.public(), bob.public()],
        ),
        (20, TAG_B, vec![bob.public()]),
    ] {
        let account = AccountSecret::from_seed([seed; 32]);
        let limits = AccountLimits::default();
        let added = server.engine.add_account(account.public(), None, limits);
        added.await.unwrap();
        let list = SpaceList::sign(&account, tag, 1, keys, None).unwrap();
        assert_eq!(first.register(list).await.unwrap(), RegisterOutcome::Ok);
    }
    first.close().await;
    let others = [connect(&eve).await, connect(&mallory).await];
    for other in &others {
        other.hello(TAG_A).await.unwrap();
    }
    let bob = connect(&bob).await;
    let hello = bob.hello(TAG_B).await.expect("Bob is locked out");
    assert!(matches!(hello, HelloOutcome::Welcome { .. }));
    bob.close().await;
    for other in others {
        other.close().await;
    }
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

/// Devices do not wait longer either.
#[tokio::test]
async fn a_call_ends_after_its_time() {
    let dir = fresh_dir("time");
    let mut cfg = ServerConfig {
        data_dir: dir.clone(),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        ..ServerConfig::default()
    };
    cfg.fair_use.longest_call = Duration::from_millis(300);
    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let device = ConnectionSecret::from_seed([1; 32]);
    let client = MailboxClient::connect(&device, server.server_key, server.bound_addr).await;
    let client = client.unwrap();
    let (mut send, mut recv) = client.connection().open_bi().await.unwrap();
    // 1,000 bytes are announced, and only 10 come.
    send.write_all(&1_000u32.to_le_bytes()).await.unwrap();
    send.write_all(&[1; 10]).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), recv.read(&mut [0; 10])).await;
    assert!(ended.expect("the server waits for more").is_err());
    // The connection is still good.
    assert!(client.hello(TAG_A).await.is_ok());
    client.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

/// A server with the two accounts A and B, each with one space and one connected device.
struct Shared {
    dir: PathBuf,
    server: RunningServer,
    a: Arc<MailboxClient>,
    b: MailboxClient,
}

const TAG_A: SpaceTag = SpaceTag([0x1a; 32]);
const TAG_B: SpaceTag = SpaceTag([0x1b; 32]);

fn stream(tag: SpaceTag) -> StreamRef {
    StreamRef::numbered(StreamId::derive(tag, "env", &[1]))
}

impl Shared {
    async fn start(name: &str) -> Self {
        let dir = fresh_dir(name);
        let mut cfg = ServerConfig {
            data_dir: dir.clone(),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            ..ServerConfig::default()
        };
        cfg.fair_use = FairUseConfig {
            requests_per_sec: 120,
            requests_burst: 20,
            bytes_per_sec: 512_000,
            bytes_burst: 64_000,
            max_in_flight_per_account: 2,
            ..FairUseConfig::default()
        };
        let server = RunningServer::start_in_process(&cfg).await.unwrap();
        let a = Self::join(&server, 31, TAG_A).await;
        let b = Self::join(&server, 32, TAG_B).await;
        let put = b.put(TAG_B, stream(TAG_B), 1, vec![0x55; 1024]).await;
        assert_eq!(put.unwrap(), PutOutcome::Ok);
        Self {
            dir,
            server,
            a: Arc::new(a),
            b,
        }
    }

    async fn join(server: &RunningServer, seed: u8, tag: SpaceTag) -> MailboxClient {
        let account = AccountSecret::from_seed([seed; 32]);
        server
            .engine
            .add_account(account.public(), None, AccountLimits::default())
            .await
            .unwrap();
        let device = ConnectionSecret::from_seed([seed + 10; 32]);
        let other = ConnectionSecret::from_seed([seed + 20; 32]);
        let client = MailboxClient::connect(&device, server.server_key, server.bound_addr)
            .await
            .unwrap();
        let keys = vec![device.public(), other.public()];
        let list = SpaceList::sign(&account, tag, 1, keys, None).unwrap();
        assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);
        client
    }

    async fn stop(self) {
        drop((self.a, self.b));
        self.server.shutdown().await;
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// What account A does during a round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flood {
    Nothing,
    /// The same flood against a server of its own.
    Elsewhere,
    Here,
}

const KINDS: [Flood; 3] = [Flood::Nothing, Flood::Elsewhere, Flood::Here];
/// Rounds of each kind.
const ROUNDS: usize = 24;
const CALLS_PER_ROUND: usize = 25;

fn median(mut latencies: Vec<Duration>) -> Duration {
    latencies.sort_unstable();
    latencies[latencies.len() / 2]
}

/// The slowdown that comes from sharing a server. The flood and the test itself also need this
/// computer, and that slows B down by more than 10% as soon as other programs keep it busy. So B is
/// compared with itself while the same flood goes to another server.
///
/// The rounds are short and take turns, so whatever else runs here meets all kinds alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_a_saturating_its_share_does_not_slow_down_account_b_over_10_percent() {
    let here = Shared::start("here").await;
    let elsewhere = Shared::start("elsewhere").await;

    // Account A tries to use up its requests, traffic and calls in flight with 4 tasks.
    let (flood, _) = watch::channel(Flood::Nothing);
    let mut flooders = Vec::new();
    for (place, client) in [(Flood::Here, &here.a), (Flood::Elsewhere, &elsewhere.a)] {
        for worker in 0..4u64 {
            let client = Arc::clone(client);
            let mut flood = flood.subscribe();
            flooders.push(tokio::spawn(async move {
                let (mut saved, mut limited) = (0u64, 0u64);
                let payload = vec![0xaa; 8 * 1024];
                while flood.wait_for(|f| *f == place).await.is_ok() {
                    let number = worker * 10_000 + saved + 1;
                    let put = client.put(TAG_A, stream(TAG_A), number, payload.clone());
                    match put.await.unwrap() {
                        PutOutcome::Ok => saved += 1,
                        PutOutcome::RateLimited => limited += 1,
                        other => panic!("account A: {other:?}"),
                    }
                }
                (place, saved, limited)
            }));
        }
    }

    // Account B stays within its own share.
    let mut latencies: [Vec<Duration>; 3] = Default::default();
    for round in 0..ROUNDS {
        for turn in 0..KINDS.len() {
            // Each kind comes first, second and last equally often.
            let kind = (round + turn) % KINDS.len();
            flood.send_replace(KINDS[kind]);
            // Until account A has used up its share, or its last calls are over.
            tokio::time::sleep(Duration::from_millis(100)).await;
            for _ in 0..CALLS_PER_ROUND {
                let asked = Instant::now();
                let got = here.b.get(TAG_B, stream(TAG_B), 1, 4096).await.unwrap();
                latencies[kind].push(asked.elapsed());
                assert!(matches!(got, GetOutcome::Pieces(ref v) if v.len() == 1));
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
    // `wait_for` still returns the last value after the end of the sender.
    flood.send_replace(Flood::Nothing);
    drop(flood);
    for flooder in flooders {
        let (place, saved, limited) = flooder.await.unwrap();
        assert!(
            saved > 0 && limited > 0,
            "account A did not use up its share: {place:?}, {saved} saved, {limited} refused"
        );
    }

    let [nothing, elsewhere_too, shared] = latencies.map(median);
    let slowdown = |before: Duration| (shared.as_secs_f64() / before.as_secs_f64() - 1.0) * 100.0;
    let report = format!(
        "B needs {shared:?} while A floods the same server, {elsewhere_too:?} while it floods \
         another one ({:+.1}%), and {nothing:?} without a flood ({:+.1}%)",
        slowdown(elsewhere_too),
        slowdown(nothing)
    );
    println!("{report}");
    assert!(slowdown(elsewhere_too) <= 10.0, "{report}");

    here.stop().await;
    elsewhere.stop().await;
}
