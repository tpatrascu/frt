//! A team sends more than its account may. Its news come later, but with their contents. Otherwise
//! each device would fetch each change with a call of its own, and most of these would be refused.

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frt_box::{
    ConnectionSecret, DoneOutcome, ListOutcome, MAX_NEWS_PIECE_BYTES, News, PutOutcome,
    RegisterOutcome, SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::client::MailboxClient;
use frt_server::setup::SetupCode;
use tokio::task::JoinSet;

mod program;
use program::{BUILT, Folder, Server, new_account, number, settings};

const DEVICES: u8 = 21;
const CHANGES: u64 = 25;
const PIECE_BYTES: usize = MAX_NEWS_PIECE_BYTES;
const TRAFFIC_PER_SEC: u64 = 1_000_000;
/// The news may use three quarters of it.
const TRAFFIC_AT_ONCE: u64 = 4_000_000;
const TEAM: SpaceTag = SpaceTag([0x77; 32]);
const OTHER: SpaceTag = SpaceTag([0x78; 32]);

fn device(n: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([n + 1; 32])
}

fn stream(tag: SpaceTag, n: u64) -> StreamRef {
    StreamRef::numbered(StreamId::derive(tag, "env", &[n as u8]))
}

fn piece(change: u64) -> Vec<u8> {
    vec![change as u8; PIECE_BYTES]
}

async fn connect(n: u8, code: &SetupCode, address: SocketAddr) -> MailboxClient {
    MailboxClient::connect(&device(n), code.server_key, address)
        .await
        .unwrap()
}

async fn register(code: &SetupCode, address: SocketAddr, tag: SpaceTag, devices: &[u8]) {
    let keys = devices.iter().map(|&n| device(n).public()).collect();
    let list = SpaceList::sign(&code.account_secret().unwrap(), tag, 1, keys, None).unwrap();
    let client = connect(devices[0], code, address).await;
    assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);
    client.close().await;
}

async fn begin_news(client: &MailboxClient, tag: SpaceTag) {
    let listed = client.list(tag, vec![]).await.unwrap();
    assert!(
        matches!(&listed, ListOutcome::Streams { streams, .. } if streams.is_empty()),
        "{listed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn news_wait_for_traffic_and_keep_their_contents() {
    let folder = Folder::new("busy");
    let (settings, port, monitoring) = settings(&folder);
    let mut file = OpenOptions::new().append(true).open(&settings).unwrap();
    writeln!(file, "fair_use_bytes_per_sec = {TRAFFIC_PER_SEC}").unwrap();
    writeln!(file, "fair_use_bytes_burst = {TRAFFIC_AT_ONCE}").unwrap();
    let server = Server::start(Path::new(BUILT), &settings);
    let code = new_account(&settings);
    let other_code = new_account(&settings);
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    // All are in both teams. Only the author of the other one is not in the busy one.
    let all: Vec<_> = (0..DEVICES).collect();
    register(&code, address, TEAM, &all).await;
    register(&other_code, address, OTHER, &[&[100], &all[1..]].concat()).await;

    let author = Arc::new(connect(0, &code, address).await);
    let other_author = connect(100, &code, address).await;
    let mut devices = JoinSet::new();
    for n in 1..DEVICES {
        let client = connect(n, &code, address).await;
        begin_news(&client, TEAM).await;
        begin_news(&client, OTHER).await;
        devices.spawn(async move {
            let mut news = client.accept_news_stream().await.unwrap();
            let (mut has, mut last, mut other) = (0, None, None);
            let mut seen = BTreeSet::new();
            while has < CHANGES || other.is_none() {
                let next = tokio::time::timeout(Duration::from_secs(20), news.next());
                let News::Pieces {
                    tag,
                    position,
                    pieces,
                } = next.await.expect("no news").unwrap()
                else {
                    panic!("device {n} is behind");
                };
                if tag == OTHER {
                    other = Some(Instant::now());
                    continue;
                }
                for got in pieces {
                    has += 1;
                    let bytes = got.bytes.expect("without its contents");
                    let change = u64::from(bytes[0]);
                    assert_eq!(bytes, piece(change));
                    assert_eq!(got.stream, stream(TEAM, change));
                    assert!(seen.insert(change), "twice");
                }
                assert_eq!(position, has);
                last = Some(Instant::now());
            }
            assert_eq!(client.done(TEAM, has).await.unwrap(), DoneOutcome::Ok);
            client.close().await;
            (last.unwrap(), other.unwrap())
        });
    }

    let begin = Instant::now();
    // All at once, so that the server saves them together. Otherwise a slow disk would spread them.
    let mut puts = JoinSet::new();
    for change in 1..=CHANGES {
        let author = Arc::clone(&author);
        puts.spawn(async move {
            author
                .put(TEAM, stream(TEAM, change), 1, piece(change))
                .await
        });
    }
    while let Some(put) = puts.join_next().await {
        assert_eq!(put.unwrap().unwrap(), PutOutcome::Ok);
    }
    let put = other_author.put(OTHER, stream(OTHER, 1), 1, vec![1; 1_000]);
    assert_eq!(put.await.unwrap(), PutOutcome::Ok);
    let saved = begin.elapsed();
    let other_begin = Instant::now();
    let (mut last, mut other) = (begin, other_begin);
    while let Some(device) = devices.join_next().await {
        let (at, other_at) = device.unwrap();
        last = last.max(at);
        other = other.max(other_at);
    }
    let (took, other) = (last - begin, other - other_begin);
    println!(
        "all changes saved after {saved:?} and on all devices after {took:?}, and the other team's \
         after {other:?}"
    );

    let sent = (DEVICES as u64 - 1) * CHANGES * PIECE_BYTES as u64;
    let least = (sent - TRAFFIC_AT_ONCE * 3 / 4) as f64 / TRAFFIC_PER_SEC as f64;
    let least = Duration::from_secs_f64(least);
    assert!(took >= least, "more than the account may send: {took:?}");
    assert!(
        other < least / 3,
        "{other:?} for a team that is not busy itself"
    );
    let refused = number(
        monitoring,
        "frt_server_refused_total{reason=\"rate_limited\"}",
    );
    assert_eq!(refused, 0);
    tokio::task::spawn_blocking(move || server.stop())
        .await
        .unwrap();
}
