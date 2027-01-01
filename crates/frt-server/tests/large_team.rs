//! The largest space, with the settings of the download: 1,000 devices behind one router, and 10
//! changes per second.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use frt_box::{
    CONFIRM_EVERY_MS, ConnectionSecret, DoneOutcome, GetOutcome, HelloOutcome, ListOutcome, News,
    PutOutcome, RegisterOutcome, ServerKey, SpaceList, SpaceTag, StreamId, StreamRef,
    first_confirm_ms, reconnect_pause_ms,
};
use frt_server::client::MailboxClient;
use frt_server::setup::SetupCode;
use tokio::sync::watch;
use tokio::task::JoinSet;

mod program;
use program::{BUILT, Folder, Server, new_account, number, settings};

const DEVICES: usize = 1_000;
/// The first devices write, and take turns.
const AUTHORS: usize = 10;
const PIECE_BYTES: usize = 1_000;
const TAG: SpaceTag = SpaceTag([0x77; 32]);
const OTHER_TAG: SpaceTag = SpaceTag([0x78; 32]);

/// A build without optimization cannot keep up with itself, so there it is only a short run.
const QUICK: bool = cfg!(debug_assertions);
const CHANGES: usize = if QUICK { 30 } else { 300 };
const BETWEEN_CHANGES: Duration = Duration::from_millis(100);

fn device(n: usize) -> ConnectionSecret {
    let mut seed = [0x32; 32];
    seed[..8].copy_from_slice(&(n as u64).to_le_bytes());
    ConnectionSecret::from_seed(seed)
}

fn stream(author: usize) -> StreamRef {
    StreamRef::numbered(StreamId::derive(TAG, "env", &[author as u8]))
}

fn piece(author: usize, number: u64) -> Vec<u8> {
    let mut bytes = vec![author as u8; PIECE_BYTES];
    bytes[..8].copy_from_slice(&number.to_le_bytes());
    bytes
}

/// All devices connect as after an update of the server. Each makes only one attempt.
async fn connect_all(server: ServerKey, address: SocketAddr) -> Vec<(usize, MailboxClient)> {
    let mut connecting = JoinSet::new();
    for n in 0..DEVICES {
        connecting.spawn(async move {
            let pause = reconnect_pause_ms(getrandom::u32().unwrap());
            tokio::time::sleep(Duration::from_millis(pause)).await;
            let client = MailboxClient::connect(&device(n), server, address).await?;
            match client.hello(TAG).await? {
                HelloOutcome::Welcome { .. } => Ok((n, client)),
                other => Err(format!("{other:?}")),
            }
        });
    }
    let (mut connected, mut failed) = (Vec::new(), Vec::new());
    while let Some(result) = connecting.join_next().await {
        match result.unwrap() {
            Ok(client) => connected.push(client),
            Err(error) => failed.push(error),
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {DEVICES} devices were not served, for example: {}",
        failed.len(),
        failed[0]
    );
    connected
}

fn proc_number(server: &Server, file: &str, name: &str) -> u64 {
    let text = std::fs::read_to_string(format!("/proc/{}/{file}", server.child.id())).unwrap();
    let line = text.lines().find(|l| l.starts_with(name)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn memory_mb(server: &Server) -> u64 {
    proc_number(server, "status", "VmRSS:") / 1024
}

async fn register(code: &SetupCode, address: SocketAddr, tag: SpaceTag, devices: usize) {
    let keys = (0..devices).map(|n| device(n).public()).collect();
    let list = SpaceList::sign(&code.account_secret().unwrap(), tag, 1, keys, None).unwrap();
    let client = MailboxClient::connect(&device(0), code.server_key, address)
        .await
        .unwrap();
    assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);
    client.close().await;
}

/// What the devices do together.
#[derive(Default)]
struct Team {
    calls: AtomicU64,
    /// Calls that were answered neither with what was asked for nor with `Ok`.
    refused: AtomicU64,
    fetched: AtomicU64,
    /// How often a device has got a change.
    got: AtomicU64,
}

/// One device: takes every change, and confirms every 30 s and before it goes.
async fn take_part(
    n: usize,
    client: Arc<MailboxClient>,
    team: Arc<Team>,
    begin: Instant,
    mut over: watch::Receiver<bool>,
) -> Vec<Duration> {
    let listed = client.list(TAG, vec![]).await.unwrap();
    let ListOutcome::Streams {
        position: mut has,
        streams,
    } = listed
    else {
        panic!("{listed:?}");
    };
    assert!(streams.is_empty());
    let (mut confirmed, mut numbers) = (has, [0u64; AUTHORS]);
    let mut delays = Vec::new();
    let confirm = async |has: u64, confirmed: &mut u64| {
        if has > *confirmed {
            team.calls.fetch_add(1, Ordering::Relaxed);
            match client.done(TAG, has).await {
                Ok(DoneOutcome::Ok) => *confirmed = has,
                _ => drop(team.refused.fetch_add(1, Ordering::Relaxed)),
            }
        }
    };
    let first = Duration::from_millis(first_confirm_ms(getrandom::u32().unwrap()));
    let every = Duration::from_millis(CONFIRM_EVERY_MS);
    let mut due = tokio::time::interval_at((begin + first).into(), every);
    let mut news = client.accept_news_stream().await.unwrap();
    // `next` must not be cancelled in the middle of a message.
    let (sender, mut incoming) = tokio::sync::mpsc::unbounded_channel();
    let reading = tokio::spawn(async move {
        while let Ok(news) = news.next().await {
            if sender.send((news, Instant::now())).is_err() {
                return;
            }
        }
    });
    loop {
        tokio::select! {
            _ = due.tick() => confirm(has, &mut confirmed).await,
            _ = async { over.wait_for(|over| *over).await.map(drop) } => break,
            Some((news, at)) = incoming.recv() => {
                let News::Pieces { position, pieces, .. } = news else {
                    panic!("device {n} is behind");
                };
                assert!(position > has);
                has = position;
                for got in pieces {
                    let author = (0..AUTHORS).find(|&a| stream(a) == got.stream).unwrap();
                    assert_eq!(got.number, numbers[author] + 1, "a change was left out");
                    numbers[author] = got.number;
                    let bytes = match got.bytes {
                        Some(bytes) => bytes,
                        None => {
                            team.calls.fetch_add(1, Ordering::Relaxed);
                            team.fetched.fetch_add(1, Ordering::Relaxed);
                            match client.get(TAG, got.stream, got.number, 10_000).await {
                                Ok(GetOutcome::Pieces(pieces)) => pieces[0].bytes.clone(),
                                other => panic!("{other:?}"),
                            }
                        }
                    };
                    assert_eq!(bytes, piece(author, got.number));
                    let change = (got.number as u32 - 1) * AUTHORS as u32 + author as u32;
                    team.got.fetch_add(1, Ordering::Relaxed);
                    delays.push(at.saturating_duration_since(begin + BETWEEN_CHANGES * change));
                }
            }
        }
    }
    let own = if n < AUTHORS { CHANGES / AUTHORS } else { 0 };
    assert_eq!(delays.len(), CHANGES - own, "device {n} misses changes");
    // Devices do not all go in the same second.
    tokio::time::sleep(Duration::from_millis(
        getrandom::u32().unwrap() as u64 % 5_000,
    ))
    .await;
    confirm(has, &mut confirmed).await;
    assert_eq!(confirmed, has);
    reading.abort();
    delays
}

fn median(mut latencies: Vec<Duration>) -> Duration {
    latencies.sort_unstable();
    latencies[latencies.len() / 2]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_space_of_1000_devices_behind_one_router_is_served() {
    let folder = Folder::new("team");
    let (team_settings, port, monitoring) = settings(&folder);
    let server = Server::start(Path::new(BUILT), &team_settings);
    let code = new_account(&team_settings);
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    register(&code, address, TAG, DEVICES).await;
    let empty = memory_mb(&server);

    // Another account on this server, and the same on a server of its own, see `fair_use.rs`.
    let other_folder = Folder::new("other");
    let (other_settings, other_port, _) = settings(&other_folder);
    let other_server = Server::start(Path::new(BUILT), &other_settings);
    let other_address = SocketAddr::from(([127, 0, 0, 1], other_port));
    let mut others = Vec::new();
    for (settings, address) in [(&other_settings, other_address), (&team_settings, address)] {
        let code = new_account(settings);
        let key = ConnectionSecret::from_seed([0x99; 32]);
        let partner = ConnectionSecret::from_seed([0x98; 32]).public();
        let keys = vec![key.public(), partner];
        let list = SpaceList::sign(&code.account_secret().unwrap(), OTHER_TAG, 1, keys, None);
        let client = MailboxClient::connect(&key, code.server_key, address)
            .await
            .unwrap();
        let registered = client.register(list.unwrap()).await.unwrap();
        assert_eq!(registered, RegisterOutcome::Ok);
        others.push(client);
    }

    let connected = connect_all(code.server_key, address).await;
    let one_each = memory_mb(&server);
    let mut first: Vec<Option<Arc<MailboxClient>>> = vec![None; DEVICES];
    for (n, client) in connected {
        first[n] = Some(Arc::new(client));
    }
    let first: Vec<_> = first.into_iter().map(Option::unwrap).collect();

    // All ask what is new before the first change. That takes 2 s with 500 calls per second.
    let team = Arc::new(Team::default());
    let begin = Instant::now() + Duration::from_secs(5);
    let (over, is_over) = watch::channel(false);
    let mut devices = JoinSet::new();
    for (n, client) in first.iter().enumerate() {
        let (client, team, over) = (Arc::clone(client), Arc::clone(&team), is_over.clone());
        devices.spawn(async move {
            tokio::time::sleep(Duration::from_millis(4 * n as u64)).await;
            take_part(n, client, team, begin, over).await
        });
    }

    let written_before = proc_number(&server, "io", "write_bytes:");
    let other_account = tokio::spawn(async move {
        tokio::time::sleep_until(begin.into()).await;
        let mut latencies: [Vec<Duration>; 2] = Default::default();
        let end = begin + BETWEEN_CHANGES * CHANGES as u32;
        let other_stream = StreamRef::numbered(StreamId::derive(OTHER_TAG, "env", &[1]));
        let mut number = 0;
        while Instant::now() < end {
            number += 1;
            for turn in 0..2 {
                // Each comes first equally often.
                let place = (number as usize + turn) % 2;
                let asked = Instant::now();
                let put = others[place].put(OTHER_TAG, other_stream, number, vec![1; 1_000]);
                assert_eq!(put.await.unwrap(), PutOutcome::Ok);
                let got = others[place]
                    .get(OTHER_TAG, other_stream, number, 4_096)
                    .await;
                assert!(matches!(got, Ok(GetOutcome::Pieces(p)) if p.len() == 1));
                latencies[place].push(asked.elapsed());
                tokio::time::sleep(Duration::from_millis(7)).await;
            }
        }
        // Later, the team needs every connection that one address may have.
        for other in others {
            other.close().await;
        }
        (latencies.map(median), number)
    });

    for change in 0..CHANGES {
        let at = begin + BETWEEN_CHANGES * change as u32;
        tokio::time::sleep_until(at.into()).await;
        let (author, number) = (change % AUTHORS, (change / AUTHORS) as u64 + 1);
        team.calls.fetch_add(1, Ordering::Relaxed);
        let put = first[author].put(TAG, stream(author), number, piece(author, number));
        match put.await {
            Ok(PutOutcome::Ok) => {}
            other => panic!("change {change}: {other:?}"),
        }
    }
    let took = begin.elapsed();
    let calls_per_second = team.calls.load(Ordering::Relaxed) as f64 / took.as_secs_f64();
    let written_mb = (proc_number(&server, "io", "write_bytes:") - written_before) / 1_000_000;
    let busy = memory_mb(&server);
    let ([alone, shared], other_pieces) = other_account.await.unwrap();
    let all = (CHANGES * (DEVICES - 1)) as u64;
    let waiting = Instant::now();
    while team.got.load(Ordering::Relaxed) < all && waiting.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // All go. Whoever has not got everything until now panics.
    over.send_replace(true);
    let mut delays = Vec::new();
    while let Some(device) = devices.join_next().await {
        delays.extend(device.unwrap());
    }
    delays.sort_unstable();
    let (half, longest) = (delays[delays.len() / 2], delays[delays.len() - 1]);
    let left = number(monitoring, "frt_server_pieces");

    // The router restarts. All devices come back before the server notices that the old
    // connections are gone.
    let second = connect_all(code.server_key, address).await;
    let two_each = memory_mb(&server);
    let slowdown = (shared.as_secs_f64() / alone.as_secs_f64() - 1.0) * 100.0;
    println!(
        "{CHANGES} changes to {DEVICES} devices in {:.1} s: half of them after {half:?}, all after \
         {longest:?}; {calls_per_second:.1} calls per second, {} fetched, {written_mb} MB written. \
         Another account needs {shared:?}, and {alone:?} on a server of its own ({slowdown:+.1}%). \
         Memory: {empty} MB, {one_each} MB with {DEVICES} connections, {busy} MB after the \
         changes, {two_each} MB with {} connections",
        took.as_secs_f64(),
        team.fetched.load(Ordering::Relaxed),
        first.len() + second.len()
    );

    for reason in [
        "connection_limit",
        "connection_rate",
        "rate_limited",
        "refused",
    ] {
        let refused = number(
            monitoring,
            &format!("frt_server_refused_total{{reason=\"{reason}\"}}"),
        );
        assert_eq!(refused, 0, "{reason}");
    }
    assert_eq!(team.refused.load(Ordering::Relaxed), 0);
    // In the other account, nobody confirms.
    assert_eq!(left, other_pieces, "pieces that everybody has confirmed");
    if !QUICK {
        assert!(
            longest <= Duration::from_secs(1),
            "a change took {longest:?}"
        );
        assert!(calls_per_second <= 60.0);
        // If other programs keep the computer busy, a few milliseconds are more than 10%.
        assert!(
            slowdown <= 10.0 || shared <= alone + Duration::from_millis(5),
            "{slowdown:.1}%"
        );
    }
    drop((first, second));
    tokio::task::spawn_blocking(move || {
        server.stop();
        other_server.stop();
    })
    .await
    .unwrap();
}
