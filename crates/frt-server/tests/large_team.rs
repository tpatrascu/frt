//! The largest space, with the settings of the download: 1,000 devices behind one router.

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use frt_box::{
    ConnectionSecret, GetOutcome, HelloOutcome, PutOutcome, RegisterOutcome, ServerKey, SpaceList,
    SpaceTag, StreamId, StreamRef, reconnect_pause_ms,
};
use frt_server::client::MailboxClient;
use tokio::task::JoinSet;

mod program;
use program::{BUILT, Folder, Server, new_account, number, settings};

const DEVICES: usize = 1_000;
const TAG: SpaceTag = SpaceTag([0x77; 32]);

fn device(n: usize) -> ConnectionSecret {
    let mut seed = [0x32; 32];
    seed[..8].copy_from_slice(&(n as u64).to_le_bytes());
    ConnectionSecret::from_seed(seed)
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

fn memory_mb(server: &Server) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", server.child.id())).unwrap();
    let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u64>()
        .unwrap()
        / 1024
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_space_of_1000_devices_behind_one_router_is_served() {
    let folder = Folder::new("team");
    let (settings, port, monitoring) = settings(&folder);
    let server = Server::start(Path::new(BUILT), &settings);
    let code = new_account(&settings);
    let address = SocketAddr::from(([127, 0, 0, 1], port));

    let keys = (0..DEVICES).map(|n| device(n).public()).collect();
    let list = SpaceList::sign(&code.account_secret().unwrap(), TAG, 1, keys, None).unwrap();
    let client = MailboxClient::connect(&device(0), code.server_key, address)
        .await
        .unwrap();
    assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);
    client.close().await;
    let empty = memory_mb(&server);

    let first = connect_all(code.server_key, address).await;
    let one_each = memory_mb(&server);

    // One change reaches everybody else.
    let stream = StreamRef::numbered(StreamId::derive(TAG, "env", &[1]));
    let written = Instant::now();
    let mut reading = JoinSet::new();
    let (writer, readers): (Vec<_>, Vec<_>) = first.into_iter().partition(|(n, _)| *n == 0);
    for (_, client) in readers {
        reading.spawn(async move {
            let mut news = client.accept_news_stream().await.unwrap();
            let news = news.next().await.unwrap();
            assert_eq!((news.stream, news.last), (stream, 1));
            let told = written.elapsed();
            let mut attempts = 1;
            loop {
                match client.get(TAG, stream, 1, 1_000).await {
                    Ok(GetOutcome::Pieces(pieces)) => {
                        assert_eq!(pieces[0].bytes, b"one change");
                        break;
                    }
                    Ok(other) => panic!("{other:?}"),
                    // More calls than the account may make at once.
                    Err(_) => attempts += 1,
                }
            }
            (client, told, written.elapsed(), attempts)
        });
    }
    let writer = writer.into_iter().next().unwrap().1;
    let put = writer.put(TAG, stream, 1, b"one change".to_vec()).await;
    assert_eq!(put.unwrap(), PutOutcome::Ok);
    let mut first = vec![writer];
    let (mut all_told, mut all_have, mut attempts) = (Duration::ZERO, Duration::ZERO, 0);
    while let Some(read) = tokio::time::timeout(Duration::from_secs(60), reading.join_next())
        .await
        .expect("a device did not get the change")
    {
        let (client, told, has, tried) = read.unwrap();
        first.push(client);
        all_told = all_told.max(told);
        all_have = all_have.max(has);
        attempts += tried;
    }

    // The router restarts. All devices come back before the server notices that the old
    // connections are gone.
    let second = connect_all(code.server_key, address).await;
    let two_each = memory_mb(&server);
    for reason in ["connection_limit", "connection_rate"] {
        let refused = number(
            monitoring,
            &format!("frt_server_refused_total{{reason=\"{reason}\"}}"),
        );
        assert_eq!(refused, 0, "{reason}");
    }
    println!(
        "told after {} ms, all have it after {} ms with {attempts} calls; \
         memory: {empty} MB, {one_each} MB with {} connections, {two_each} MB with {}",
        all_told.as_millis(),
        all_have.as_millis(),
        first.len(),
        first.len() + second.len()
    );
    drop((first, second));
    tokio::task::spawn_blocking(move || server.stop())
        .await
        .unwrap();
}
