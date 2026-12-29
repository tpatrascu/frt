//! Fair-use isolation tests (Phase B.5):
//! 1. Per-account open-connection caps isolate accounts cleanly.
//! 2. Account A exhausting 100% of its request, traffic, and in-flight shares does not slow down
//!    Account B by more than 10%.

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use frt_box::{
    AccountLimits, AccountSecret, ConnectionSecret, GetOutcome, PutOutcome, RegisterOutcome,
    SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::RunningServer;
use frt_server::client::MailboxClient;
use frt_server::config::{FairUseConfig, ServerConfig};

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
        new_conns_per_ip_sec: 100,
        new_conns_per_ip_burst: 100,
        max_conns_per_ip: 64,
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
        frt_box::HelloOutcome::Welcome { .. }
    ));

    ca1.close().await;
    ca2.close().await;
    ca3.close().await;
    cb1.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn account_a_saturating_its_share_does_not_slow_down_account_b_over_10_percent() {
    let dir = fresh_dir("isolation");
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
        max_open_connections: 16,
        max_in_flight_per_account: 2,
        new_conns_per_ip_sec: 100,
        new_conns_per_ip_burst: 100,
        max_conns_per_ip: 64,
        ..FairUseConfig::default()
    };

    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let acct_a = AccountSecret::from_seed([31; 32]);
    let acct_b = AccountSecret::from_seed([32; 32]);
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

    let a_dev1 = ConnectionSecret::from_seed([41; 32]);
    let a_dev2 = ConnectionSecret::from_seed([42; 32]);
    let b_dev1 = ConnectionSecret::from_seed([51; 32]);
    let b_dev2 = ConnectionSecret::from_seed([52; 32]);

    let tag_a = SpaceTag([0x1a; 32]);
    let tag_b = SpaceTag([0x1b; 32]);
    let stream_a = StreamRef::numbered(StreamId::derive(tag_a, "env", &[1]));
    let stream_b = StreamRef::numbered(StreamId::derive(tag_b, "env", &[1]));

    let ca = Arc::new(
        MailboxClient::connect(&a_dev1, server.server_key, server.bound_addr)
            .await
            .unwrap(),
    );
    let cb = Arc::new(
        MailboxClient::connect(&b_dev1, server.server_key, server.bound_addr)
            .await
            .unwrap(),
    );

    assert_eq!(
        ca.register(
            SpaceList::sign(
                &acct_a,
                tag_a,
                1,
                vec![a_dev1.public(), a_dev2.public()],
                None
            )
            .unwrap()
        )
        .await
        .unwrap(),
        RegisterOutcome::Ok
    );
    assert_eq!(
        cb.register(
            SpaceList::sign(
                &acct_b,
                tag_b,
                1,
                vec![b_dev1.public(), b_dev2.public()],
                None
            )
            .unwrap()
        )
        .await
        .unwrap(),
        RegisterOutcome::Ok
    );

    // Seed a piece for Account B to fetch during its steady workload.
    assert_eq!(
        cb.put(tag_b, stream_b, 1, vec![0x55; 1024]).await.unwrap(),
        PutOutcome::Ok
    );

    // Warm up QUIC + tokio paths.
    for _ in 0..10 {
        assert!(matches!(
            cb.get(tag_b, stream_b, 1, 4096).await.unwrap(),
            GetOutcome::Pieces(_)
        ));
    }

    // Measure Account B's baseline p50 / total elapsed time for 60 steady `Get` calls (within its
    // 120 req/s share, paced gently every 12 ms so B never hits its own bucket).
    let measure_b = |client: Arc<MailboxClient>| async move {
        let mut latencies = Vec::with_capacity(60);
        for _ in 0..60 {
            let t0 = Instant::now();
            let res = client.get(tag_b, stream_b, 1, 4096).await.unwrap();
            let dt = t0.elapsed();
            assert!(matches!(res, GetOutcome::Pieces(ref v) if v.len() == 1));
            latencies.push(dt);
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        latencies.sort_unstable();
        latencies[latencies.len() / 2]
    };

    let baseline_median = measure_b(Arc::clone(&cb)).await;

    // Now unleash Account A flooding at full blast across 4 concurrent tasks trying to exhaust
    // 100% of its request, traffic, and in-flight shares!
    let stop_a = Arc::new(AtomicBool::new(false));
    let a_ok = Arc::new(AtomicU64::new(0));
    let a_limited = Arc::new(AtomicU64::new(0));
    let mut flooders = Vec::new();
    for worker in 0..4u64 {
        let client = Arc::clone(&ca);
        let stop = Arc::clone(&stop_a);
        let ok_cnt = Arc::clone(&a_ok);
        let lim_cnt = Arc::clone(&a_limited);
        flooders.push(tokio::spawn(async move {
            let mut seq = worker * 10_000 + 1;
            let payload = vec![0xaa; 8 * 1024];
            while !stop.load(Ordering::Relaxed) {
                match client.put(tag_a, stream_a, seq, payload.clone()).await {
                    Ok(PutOutcome::Ok) => {
                        ok_cnt.fetch_add(1, Ordering::Relaxed);
                        seq += 1;
                    }
                    Ok(PutOutcome::RateLimited) => {
                        lim_cnt.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => break,
                }
            }
        }));
    }

    // Let Account A saturate its buckets before measuring Account B.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let under_load_median = measure_b(Arc::clone(&cb)).await;

    stop_a.store(true, Ordering::Relaxed);
    for h in flooders {
        let _ = h.await;
    }

    let ok_a = a_ok.load(Ordering::Relaxed);
    let lim_a = a_limited.load(Ordering::Relaxed);
    eprintln!(
        "fair-use measurement: B baseline_p50={baseline_median:?}, B under_A_load_p50={under_load_median:?}, A ok={ok_a}, A rate_limited={lim_a}"
    );
    assert!(ok_a > 0, "Account A should have used its share");
    assert!(
        lim_a > 0,
        "Account A flood should have tripped its fair-use rate limit"
    );

    // Check <= 10% slowdown (allow tiny 200 µs floor for sub-millisecond loopback timer jitter).
    let max_allowed = baseline_median
        .mul_f64(1.10)
        .max(baseline_median + Duration::from_micros(250));
    assert!(
        under_load_median <= max_allowed,
        "Account B slowed down by more than 10%: baseline={baseline_median:?}, under_load={under_load_median:?}, max_allowed={max_allowed:?}"
    );

    drop(ca);
    drop(cb);
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}
