//! End-to-end integration tests for `frt-server` (Phase B):
//! - First-start setup code + QR, `Register`, `Hello`, `Put`, `News`, `List`, `Get`, `Done`
//! - Single authorization gate, and whoever is in no space any more is disconnected at once
//! - Group-commit batching of concurrent `Put`s into shared `fdb` transactions
//! - Invite-only default vs. open self-registration with tight limits, per-IP rate limit, and global cap
//! - Live & offline `frt-server account new|list|limit|remove` (including interactive confirmation)
//! - Static verification that `frt-server` never uses public iroh servers

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use frt_box::{
    AccountLimits, AccountSecret, ConnectionSecret, CreateAccountOutcome, DoneOutcome, GetOutcome,
    HelloOutcome, ListOutcome, MAX_NEWS_PIECE_BYTES, News, NewsPiece, PutOutcome, RegisterOutcome,
    RegistrationPolicy, SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::RunningServer;
use frt_server::client::MailboxClient;
use frt_server::config::ServerConfig;
use frt_server::setup::{SetupCode, hex_encode};

const FRT_SERVER_BIN: &str = env!("CARGO_BIN_EXE_frt-server");

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

fn fresh_dir(tag: &str) -> PathBuf {
    let n = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(format!(
        "/var/tmp/frt-srv-it-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn local_config(dir: &Path) -> ServerConfig {
    ServerConfig {
        data_dir: dir.to_path_buf(),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        ..ServerConfig::default()
    }
}

#[tokio::test]
async fn end_to_end_protocol_news_auth_and_removal_disconnect() {
    let dir = fresh_dir("e2e");
    let cfg = local_config(&dir);
    let server = RunningServer::start_in_process(&cfg).await.unwrap();

    // First start must generate a valid setup code and QR code for the first admin account.
    let first = server.first_start.as_ref().expect("expected first_start");
    let decoded = SetupCode::decode(&first.encoded_code).unwrap();
    assert_eq!(decoded.server_key, server.server_key);
    assert!(first.qr_terminal.contains('█'));
    let acct = decoded.account_secret().expect("first account seed");
    assert_eq!(acct.public(), first.first_account_key);

    let ana_sec = ConnectionSecret::from_seed([11; 32]);
    let bob_sec = ConnectionSecret::from_seed([22; 32]);
    let outsider_sec = ConnectionSecret::from_seed([33; 32]);
    let ana = ana_sec.public();
    let bob = bob_sec.public();

    let tag1 = SpaceTag([0xa1; 32]);
    let tag2 = SpaceTag([0xa2; 32]);
    let stream = StreamRef::numbered(StreamId::derive(tag1, "env", &[1]));

    let c_ana = MailboxClient::connect(&ana_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();
    let c_bob = MailboxClient::connect(&bob_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();
    let c_out = MailboxClient::connect(&outsider_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();

    // Invite-only default refuses CreateAccount.
    let stranger_acct = AccountSecret::from_seed([99; 32]);
    assert_eq!(
        c_out
            .create_account(stranger_acct.public(), None)
            .await
            .unwrap(),
        CreateAccountOutcome::Refused
    );

    // Ana registers space tag1 for [ana, bob].
    let list1 = SpaceList::sign(&acct, tag1, 1, vec![ana, bob], None).unwrap();
    assert_eq!(c_ana.register(list1).await.unwrap(), RegisterOutcome::Ok);

    // Outsider receives Unknown for foreign tag1 and nonexistent tag2 identically.
    assert_eq!(c_out.hello(tag1).await.unwrap(), HelloOutcome::Unknown);
    assert_eq!(c_out.hello(tag2).await.unwrap(), HelloOutcome::Unknown);
    assert_eq!(
        c_out.list(tag1, vec![]).await.unwrap(),
        ListOutcome::Unknown
    );

    // Bob calls Hello -> Welcome with his loopback SocketAddr and SpaceLimits.
    match c_bob.hello(tag1).await.unwrap() {
        HelloOutcome::Welcome {
            your_addr, limits, ..
        } => {
            assert_eq!(your_addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
            assert_ne!(your_addr.port(), 0);
            assert_eq!(limits, AccountLimits::default().space_limits());
        }
        other => panic!("expected Welcome, got {other:?}"),
    }

    // Both ask what is there. From then on they get news.
    for client in [&c_ana, &c_bob] {
        assert_eq!(
            client.list(tag1, vec![]).await.unwrap(),
            ListOutcome::Streams {
                position: 0,
                streams: vec![]
            }
        );
    }

    // Bob starts waiting for the News while Ana puts piece #1.
    let news_handle = tokio::spawn({
        let conn = c_bob.connection().clone();
        async move {
            let mut recv = conn.accept_uni().await.unwrap();
            frt_server::wire::read_response(&mut recv).await.unwrap()
        }
    });

    assert_eq!(
        c_ana
            .put(tag1, stream, 1, b"opaque-ciphertext-1".to_vec())
            .await
            .unwrap(),
        PutOutcome::Ok
    );

    // Bob receives News for piece #1.
    let news_resp = tokio::time::timeout(Duration::from_secs(5), news_handle)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        news_resp,
        frt_box::Response::News(News::Pieces {
            tag: tag1,
            position: 1,
            pieces: vec![NewsPiece {
                stream,
                number: 1,
                size: 19,
                bytes: Some(b"opaque-ciphertext-1".to_vec()),
            }],
        })
    );
    // Ana gets only the position, because the piece is her own.
    let mut ana_news = c_ana.accept_news_stream().await.unwrap();
    let own = News::Pieces {
        tag: tag1,
        position: 1,
        pieces: vec![],
    };
    assert_eq!(ana_news.next().await.unwrap(), own);

    // Bob lists and gets it, and both confirm -> piece is deleted from shelf and fdb.
    let ListOutcome::Streams {
        position: 1,
        streams: ranges,
    } = c_bob.list(tag1, vec![]).await.unwrap()
    else {
        panic!("expected Streams");
    };
    assert_eq!(ranges.len(), 1);
    assert_eq!((ranges[0].first, ranges[0].last), (1, 1));

    let GetOutcome::Pieces(pieces) = c_bob.get(tag1, stream, 1, 65_536).await.unwrap() else {
        panic!("expected Pieces");
    };
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].bytes, b"opaque-ciphertext-1");

    assert_eq!(
        c_bob.done(tag1, 2).await.unwrap(),
        DoneOutcome::Refused,
        "there is no such position"
    );
    assert_eq!(c_bob.done(tag1, 1).await.unwrap(), DoneOutcome::Ok);
    assert_eq!(server.stats().await.unwrap().total_pieces, 1);
    assert_eq!(c_ana.done(tag1, 1).await.unwrap(), DoneOutcome::Ok);
    assert_eq!(server.stats().await.unwrap().total_pieces, 0);

    // Rotating to tag2 removing Bob disconnects Bob's open connection immediately!
    let list2 = SpaceList::sign(&acct, tag2, 2, vec![ana], Some(tag1)).unwrap();
    assert_eq!(c_ana.register(list2).await.unwrap(), RegisterOutcome::Ok);

    // Bob's existing QUIC connection is closed by the server.
    tokio::time::timeout(Duration::from_secs(3), c_bob.connection().closed())
        .await
        .expect("Bob's connection should be disconnected immediately on removal");

    // Reconnecting as Bob returns Unknown on both old and new tags.
    let c_bob2 = MailboxClient::connect(&bob_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();
    assert_eq!(c_bob2.hello(tag1).await.unwrap(), HelloOutcome::Unknown);
    assert_eq!(c_bob2.hello(tag2).await.unwrap(), HelloOutcome::Unknown);

    c_ana.close().await;
    c_bob.close().await;
    c_bob2.close().await;
    c_out.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

/// Large pieces are only announced, and come in order with the small ones. A device that was taken
/// off the list and comes back has to ask again, on the same connection.
#[tokio::test]
async fn news_of_large_pieces_and_after_coming_back() {
    let dir = fresh_dir("news");
    let cfg = local_config(&dir);
    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let code = &server.first_start.as_ref().unwrap().setup_code;
    let acct = code.account_secret().unwrap();
    let [ana, bob] = [1, 2].map(|n| ConnectionSecret::from_seed([n; 32]));
    let connect = async |secret| {
        MailboxClient::connect(secret, server.server_key, server.bound_addr)
            .await
            .unwrap()
    };
    let (c_ana, c_bob) = (connect(&ana).await, connect(&bob).await);
    let tag = SpaceTag([0xc1; 32]);
    let other = SpaceTag([0xc2; 32]);
    let register = async |tag, number, devices: &[&ConnectionSecret]| {
        let keys = devices.iter().map(|d| d.public()).collect();
        let list = SpaceList::sign(&acct, tag, number, keys, None).unwrap();
        c_ana.register(list).await.unwrap()
    };
    assert_eq!(register(tag, 1, &[&ana, &bob]).await, RegisterOutcome::Ok);
    assert_eq!(register(other, 1, &[&bob]).await, RegisterOutcome::Ok);
    assert!(matches!(
        c_bob.list(tag, vec![]).await.unwrap(),
        ListOutcome::Streams { position: 0, .. }
    ));

    let stream = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
    let put = async |number, size| {
        let put = c_ana
            .put(tag, stream, number, vec![number as u8; size])
            .await;
        assert_eq!(put.unwrap(), PutOutcome::Ok);
    };
    put(1, MAX_NEWS_PIECE_BYTES).await;
    put(2, MAX_NEWS_PIECE_BYTES + 1).await;
    put(3, 4_400_000).await;
    put(4, 10).await;
    let mut news = c_bob.accept_news_stream().await.unwrap();
    let mut told = Vec::new();
    while told.len() < 4 {
        let News::Pieces { pieces, .. } = news.next().await.unwrap() else {
            panic!("behind");
        };
        told.extend(pieces);
    }
    let with_bytes: Vec<_> = told.iter().map(|p| (p.number, p.bytes.is_some())).collect();
    assert_eq!(with_bytes, [(1, true), (2, false), (3, false), (4, true)]);
    assert_eq!(told[1].size as usize, MAX_NEWS_PIECE_BYTES + 1);

    // Bob is still in the other space, so he stays connected. He has to notice that he misses a piece.
    let eva = ConnectionSecret::from_seed([3; 32]);
    let outcome = register(tag, 2, &[&ana, &eva]).await;
    assert_eq!(outcome, RegisterOutcome::Added);
    put(5, 10).await;
    // Whoever has registered it knows now that somebody may lack something.
    let outcome = register(tag, 3, &[&ana, &bob, &eva]).await;
    assert_eq!(outcome, RegisterOutcome::Added);
    put(6, 10).await;
    let behind = tokio::time::timeout(Duration::from_secs(3), news.next()).await;
    assert_eq!(behind.unwrap().unwrap(), News::Behind { tag });
    let ListOutcome::Streams { position, .. } = c_bob.list(tag, vec![]).await.unwrap() else {
        panic!("he is on the list");
    };
    assert_eq!(position, 6);
    put(7, 10).await;
    let News::Pieces { pieces, .. } = news.next().await.unwrap() else {
        panic!("behind again");
    };
    assert_eq!(pieces.iter().map(|p| p.number).collect::<Vec<_>>(), [7]);

    c_ana.close().await;
    c_bob.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

/// Everybody can put any device on a list of their own, and take it off again.
#[tokio::test]
async fn another_account_cannot_end_the_connections_of_a_team() {
    let dir = fresh_dir("foreign");
    let cfg = local_config(&dir);
    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let code = &server.first_start.as_ref().unwrap().setup_code;
    let team = code.account_secret().unwrap();
    let foreign = AccountSecret::from_seed([9; 32]);
    (server.engine)
        .add_account(foreign.public(), None, AccountLimits::default())
        .await
        .unwrap();
    let [ana, bob, mallory] = [1, 2, 3].map(|n| ConnectionSecret::from_seed([n; 32]));
    let connect = async |secret| {
        MailboxClient::connect(secret, server.server_key, server.bound_addr)
            .await
            .unwrap()
    };
    let (c_ana, c_bob) = (connect(&ana).await, connect(&bob).await);
    let c_mallory = connect(&mallory).await;
    let [tag, theirs] = [0xd1, 0xd2].map(|n| SpaceTag([n; 32]));
    let list = SpaceList::sign(&team, tag, 1, vec![ana.public(), bob.public()], None).unwrap();
    assert_eq!(c_ana.register(list).await.unwrap(), RegisterOutcome::Ok);
    assert!(matches!(
        c_bob.list(tag, vec![]).await.unwrap(),
        ListOutcome::Streams { position: 0, .. }
    ));

    // Otherwise the server would end her own connection with her last space.
    let own = SpaceTag([0xd3; 32]);
    let list = SpaceList::sign(&foreign, own, 1, vec![mallory.public()], None).unwrap();
    assert_eq!(c_mallory.register(list).await.unwrap(), RegisterOutcome::Ok);
    for round in 0..3 {
        for devices in [vec![mallory.public(), bob.public()], vec![mallory.public()]] {
            let number = 2 * round + 3 - devices.len() as u64;
            // Bob comes back to a space that the server knows.
            let expected = match (round, devices.len()) {
                (1.., 2) => RegisterOutcome::Added,
                _ => RegisterOutcome::Ok,
            };
            let list = SpaceList::sign(&foreign, theirs, number, devices, None).unwrap();
            assert_eq!(c_mallory.register(list).await.unwrap(), expected);
        }
    }
    // Also if she gives up the whole space.
    let list = SpaceList::sign(&foreign, theirs, 9, vec![bob.public()], None).unwrap();
    let outcome = c_mallory.register(list).await.unwrap();
    assert_eq!(outcome, RegisterOutcome::Added);
    let list = SpaceList::sign(&foreign, theirs, 10, vec![], None).unwrap();
    assert_eq!(c_mallory.register(list).await.unwrap(), RegisterOutcome::Ok);

    let stream = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
    let put = c_ana.put(tag, stream, 1, vec![1; 10]).await;
    assert_eq!(put.unwrap(), PutOutcome::Ok);
    let mut news = c_bob.accept_news_stream().await.unwrap();
    let told = tokio::time::timeout(Duration::from_secs(3), news.next()).await;
    let News::Pieces {
        tag: of, pieces, ..
    } = told.unwrap().unwrap()
    else {
        panic!("behind");
    };
    assert_eq!((of, pieces.len()), (tag, 1));
    assert!(c_bob.connection().close_reason().is_none());

    for client in [c_ana, c_bob, c_mallory] {
        client.close().await;
    }
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn concurrent_puts_share_group_commit_transactions_and_survive_restart() {
    let dir = fresh_dir("groupcommit");
    let cfg = local_config(&dir);
    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let acct = server
        .first_start
        .as_ref()
        .unwrap()
        .setup_code
        .account_secret()
        .unwrap();

    let ana_sec = ConnectionSecret::from_seed([1; 32]);
    let bob_sec = ConnectionSecret::from_seed([2; 32]);
    let tag = SpaceTag([0xbb; 32]);
    let list = SpaceList::sign(
        &acct,
        tag,
        1,
        vec![ana_sec.public(), bob_sec.public()],
        None,
    )
    .unwrap();

    let client = std::sync::Arc::new(
        MailboxClient::connect(&ana_sec, server.server_key, server.bound_addr)
            .await
            .unwrap(),
    );
    assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);

    let commits_before = server.stats().await.unwrap().total_commits;
    let stream = StreamRef::numbered(StreamId::derive(tag, "env", &[9]));

    // Fire 24 concurrent Puts over parallel QUIC bi-streams so they arrive together and batch!
    let mut handles = Vec::new();
    for i in 1..=24u64 {
        let c = std::sync::Arc::clone(&client);
        handles.push(tokio::spawn(async move {
            let payload = vec![(i & 0xff) as u8; 512];
            let out = c.put(tag, stream, i, payload).await.unwrap();
            assert_eq!(out, PutOutcome::Ok);
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let stats_after = server.stats().await.unwrap();
    let commits_used = stats_after.total_commits - commits_before;
    assert_eq!(stats_after.total_pieces, 24);
    // Group commit MUST batch concurrent puts into strictly fewer commits than 24!
    assert!(
        commits_used < 24,
        "expected concurrent Puts to share fdb commits, but used {commits_used} commits for 24 puts"
    );

    let server_key = server.server_key;
    drop(client);
    server.shutdown().await;

    // Restart from disk and verify all 24 pieces survived!
    let server2 = RunningServer::start_in_process(&cfg).await.unwrap();
    assert_eq!(server2.server_key, server_key);
    assert_eq!(server2.stats().await.unwrap().total_pieces, 24);
    let c_bob = MailboxClient::connect(&bob_sec, server2.server_key, server2.bound_addr)
        .await
        .unwrap();
    let GetOutcome::Pieces(pieces) = c_bob.get(tag, stream, 1, 1_000_000).await.unwrap() else {
        panic!("expected Pieces after restart");
    };
    assert_eq!(pieces.len(), 24);
    for (idx, p) in pieces.iter().enumerate() {
        let num = (idx + 1) as u64;
        assert_eq!(p.number, num);
        assert_eq!(p.bytes, vec![(num & 0xff) as u8; 512]);
    }
    c_bob.close().await;
    server2.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn open_registration_enforces_tight_limits_ip_rate_and_global_cap() {
    let dir = fresh_dir("openreg");
    let mut cfg = local_config(&dir);
    cfg.registration = RegistrationPolicy {
        open_registration: true,
        open_limits: AccountLimits::open_registration(),
        max_open_accounts: 2,
        max_signups_per_ip_hour: 2,
    };

    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let dev_sec = ConnectionSecret::from_seed([55; 32]);
    let client = MailboxClient::connect(&dev_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();

    let a1 = AccountSecret::from_seed([101; 32]);
    let a2 = AccountSecret::from_seed([102; 32]);
    let a3 = AccountSecret::from_seed([103; 32]);

    assert_eq!(
        client.create_account(a1.public(), None).await.unwrap(),
        CreateAccountOutcome::Ok
    );
    assert_eq!(
        client
            .create_account(a2.public(), Some("open@example.com".into()))
            .await
            .unwrap(),
        CreateAccountOutcome::Ok
    );
    // 3rd signup hits the global/IP cap!
    assert_eq!(
        client.create_account(a3.public(), None).await.unwrap(),
        CreateAccountOutcome::LimitReached
    );

    // Verify open-registered account got tight limits (`250 MB` space limit, `32` keys/space).
    let tag = SpaceTag([0xcc; 32]);
    let list = SpaceList::sign(&a1, tag, 1, vec![dev_sec.public()], None).unwrap();
    assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);
    match client.hello(tag).await.unwrap() {
        HelloOutcome::Welcome { limits, .. } => {
            assert_eq!(limits, AccountLimits::open_registration().space_limits());
        }
        other => panic!("expected Welcome, got {other:?}"),
    }

    client.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_account_new_list_limit_remove_works_live_against_sandboxed_server() {
    let dir = fresh_dir("cli_live");

    // Start the REAL self-sandboxed `frt-server` binary!
    let mut child = Command::new(FRT_SERVER_BIN)
        .args([
            "run",
            "--data-dir",
            dir.to_str().unwrap(),
            "--bind",
            "127.0.0.1",
            "--port",
            "0",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn frt-server");

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut setup_code_str = None;
    let listening_addr: SocketAddr;
    let mut saw_qr = false;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "frt-server exited prematurely before LISTENING");
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("SETUP_CODE ") {
            setup_code_str = Some(rest.to_owned());
        }
        if trimmed.contains('█') {
            saw_qr = true;
        }
        if let Some(rest) = trimmed.strip_prefix("LISTENING ") {
            let addr_str = rest.split_whitespace().next().unwrap();
            listening_addr = addr_str.parse().unwrap();
            break;
        }
    }
    assert!(saw_qr, "first start must print QR code");
    let setup = SetupCode::decode(setup_code_str.as_deref().unwrap()).unwrap();
    assert_ne!(listening_addr.port(), 0);
    let first_acct_hex = hex_encode(&setup.account_secret().unwrap().public().0);

    // 1. Live `account new --key <hex> --contact ops@test.local`
    let acct2 = AccountSecret::from_seed([0x7a; 32]);
    let acct2_hex = hex_encode(&acct2.public().0);
    let out = Command::new(FRT_SERVER_BIN)
        .args([
            "account",
            "new",
            "--data-dir",
            dir.to_str().unwrap(),
            "--key",
            &acct2_hex,
            "--contact",
            "ops@test.local",
            "--max-spaces",
            "7",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "account new failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Live `account list` sees both the first-start account and acct2!
    let out = Command::new(FRT_SERVER_BIN)
        .args(["account", "list", "--data-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    let list_text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(list_text.contains(&first_acct_hex));
    assert!(list_text.contains(&acct2_hex));
    assert!(list_text.contains("spaces=0/7"));
    assert!(list_text.contains("contact=ops@test.local"));

    // 3. Live `account limit` updates acct2 limits.
    let out = Command::new(FRT_SERVER_BIN)
        .args([
            "account",
            "limit",
            &acct2_hex,
            "--data-dir",
            dir.to_str().unwrap(),
            "--max-spaces",
            "12",
            "--max-space-bytes",
            "123456789",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "account limit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(FRT_SERVER_BIN)
        .args(["account", "list", "--data-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    let list_text2 = String::from_utf8_lossy(&out.stdout);
    assert!(list_text2.contains("spaces=0/12"));
    assert!(list_text2.contains("space_limit=123456789"));

    // 4. Live `account remove` WITHOUT `--yes` shows summary and aborts on "no"!
    let mut rem_no = Command::new(FRT_SERVER_BIN)
        .args([
            "account",
            "remove",
            &acct2_hex,
            "--data-dir",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rem_no.stdin.take().unwrap().write_all(b"no\n").unwrap();
    let rem_no_out = rem_no.wait_with_output().unwrap();
    let rem_no_stdout = String::from_utf8_lossy(&rem_no_out.stdout);
    assert!(rem_no_out.status.success());
    assert!(rem_no_stdout.contains("About to permanently delete account:"));
    assert!(rem_no_stdout.contains("Active spaces:"));
    assert!(rem_no_stdout.contains("Stored bytes:"));
    assert!(rem_no_stdout.contains("Aborted"));

    // Account is still present!
    let out = Command::new(FRT_SERVER_BIN)
        .args(["account", "list", "--data-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains(&acct2_hex));

    // 5. Live `account remove` confirming "yes" deletes the account!
    let mut rem_yes = Command::new(FRT_SERVER_BIN)
        .args([
            "account",
            "remove",
            &acct2_hex,
            "--data-dir",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    rem_yes.stdin.take().unwrap().write_all(b"yes\n").unwrap();
    let rem_yes_out = rem_yes.wait_with_output().unwrap();
    assert!(rem_yes_out.status.success());
    assert!(String::from_utf8_lossy(&rem_yes_out.stdout).contains("REMOVED"));

    let out = Command::new(FRT_SERVER_BIN)
        .args(["account", "list", "--data-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    let after_remove = String::from_utf8_lossy(&out.stdout);
    assert!(!after_remove.contains(&acct2_hex));
    assert!(after_remove.contains(&first_acct_hex));

    // Cleanly stop server via SIGTERM and confirm offline `account list` works too.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "server SIGTERM exit failed: {status}");

    let out = Command::new(FRT_SERVER_BIN)
        .args(["account", "list", "--data-dir", dir.to_str().unwrap()])
        .output()
        .unwrap();
    let offline_list = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(offline_list.contains(&first_acct_hex));
    assert!(!offline_list.contains(&acct2_hex));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn server_source_never_uses_public_iroh_servers() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden_n0 = concat!("presets::", "N0");
    let forbidden_relay = concat!("RelayMode::", "Default");
    let mut files_checked = 0usize;

    fn walk(dir: &Path, forbidden_n0: &str, forbidden_relay: &str, count: &mut usize) {
        for entry in fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                walk(&p, forbidden_n0, forbidden_relay, count);
            } else if p.extension().is_some_and(|e| e == "rs") {
                *count += 1;
                let text = fs::read_to_string(&p).unwrap();
                assert!(
                    !text.contains(forbidden_n0),
                    "{} must never reference {forbidden_n0}",
                    p.display()
                );
                assert!(
                    !text.contains(forbidden_relay),
                    "{} must never reference {forbidden_relay}",
                    p.display()
                );
            }
        }
    }

    walk(&src_dir, forbidden_n0, forbidden_relay, &mut files_checked);
    assert!(files_checked >= 8);
}

#[tokio::test]
async fn mvcc_read_path_matches_for_device_competing_variants_and_superseded_transition() {
    let dir = fresh_dir("mvcc_semantics");
    let cfg = local_config(&dir);
    let server = RunningServer::start_in_process(&cfg).await.unwrap();
    let acct = server
        .first_start
        .as_ref()
        .unwrap()
        .setup_code
        .account_secret()
        .unwrap();

    let ana_sec = ConnectionSecret::from_seed([61; 32]);
    let bob_sec = ConnectionSecret::from_seed([62; 32]);
    let eva_sec = ConnectionSecret::from_seed([63; 32]);
    let (ana, bob, eva) = (ana_sec.public(), bob_sec.public(), eva_sec.public());

    let tag1 = SpaceTag([0xd1; 32]);
    let tag2 = SpaceTag([0xd2; 32]);
    let s_num = StreamRef::numbered(StreamId::derive(tag1, "env", &[1]));
    let s_wrap_bob = StreamRef::for_device(StreamId::derive(tag1, "wrap", &[2]), bob);
    let s_latest = StreamRef::latest(StreamId::derive(tag1, "contacts", &[3]));

    let c_ana = MailboxClient::connect(&ana_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();
    let c_bob = MailboxClient::connect(&bob_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();
    let c_eva = MailboxClient::connect(&eva_sec, server.server_key, server.bound_addr)
        .await
        .unwrap();

    let list1 = SpaceList::sign(&acct, tag1, 1, vec![ana, bob, eva], None).unwrap();
    assert_eq!(c_ana.register(list1).await.unwrap(), RegisterOutcome::Ok);

    // Two competing variants for number 1 (from Ana and Eva), one Latest, and one ForDevice(bob).
    assert_eq!(
        c_ana
            .put(tag1, s_num, 1, b"variant-ana".to_vec())
            .await
            .unwrap(),
        PutOutcome::Ok
    );
    assert_eq!(
        c_eva
            .put(tag1, s_num, 1, b"variant-eva".to_vec())
            .await
            .unwrap(),
        PutOutcome::Ok
    );
    assert_eq!(
        c_ana
            .put(tag1, s_latest, 1, b"contacts-v1".to_vec())
            .await
            .unwrap(),
        PutOutcome::Ok
    );
    assert_eq!(
        c_ana
            .put(tag1, s_latest, 2, b"contacts-v2".to_vec())
            .await
            .unwrap(),
        PutOutcome::Ok
    );
    assert_eq!(
        c_ana
            .put(tag1, s_wrap_bob, 1, b"bob-new-epoch-key".to_vec())
            .await
            .unwrap(),
        PutOutcome::Ok
    );

    // Eva must NOT see `ForDevice(bob)` in List or Get.
    let ListOutcome::Streams {
        streams: eva_ranges,
        ..
    } = c_eva.list(tag1, vec![]).await.unwrap()
    else {
        panic!("expected Streams for Eva");
    };
    assert!(!eva_ranges.iter().any(|r| r.stream == s_wrap_bob));
    let GetOutcome::Pieces(eva_wrap) = c_eva.get(tag1, s_wrap_bob, 1, 4096).await.unwrap() else {
        panic!("expected empty Pieces for Eva");
    };
    assert!(eva_wrap.is_empty());

    // Bob sees both competing variants for s_num #1, only contacts-v2 for s_latest, and his wrap!
    let GetOutcome::Pieces(bob_num) = c_bob.get(tag1, s_num, 1, 65_536).await.unwrap() else {
        panic!("expected Pieces");
    };
    assert_eq!(bob_num.len(), 2);
    let GetOutcome::Pieces(bob_latest) = c_bob.get(tag1, s_latest, 1, 65_536).await.unwrap() else {
        panic!("expected Pieces");
    };
    assert_eq!(bob_latest.len(), 1);
    assert_eq!(bob_latest[0].number, 2);
    assert_eq!(bob_latest[0].bytes, b"contacts-v2");

    // Epoch rotation replacing tag1 with tag2 (keeping [ana, bob], removing eva).
    let list2 = SpaceList::sign(&acct, tag2, 2, vec![ana, bob], Some(tag1)).unwrap();
    assert_eq!(c_ana.register(list2).await.unwrap(), RegisterOutcome::Ok);

    // Bob still fetches his wrap from superseded tag1!
    let GetOutcome::Pieces(bob_wrap) = c_bob.get(tag1, s_wrap_bob, 1, 65_536).await.unwrap() else {
        panic!("expected Bob's wrap on superseded tag1");
    };
    assert_eq!(bob_wrap.len(), 1);
    assert_eq!(bob_wrap[0].bytes, b"bob-new-epoch-key");

    // Once both Ana and Bob contact tag2, ancestor transition retires tag1 automatically!
    assert!(matches!(
        c_ana.hello(tag2).await.unwrap(),
        HelloOutcome::Welcome { .. }
    ));
    assert!(matches!(
        c_bob.hello(tag2).await.unwrap(),
        HelloOutcome::Welcome { .. }
    ));
    // Now tag1 is retired -> Unknown for both!
    assert_eq!(c_bob.hello(tag1).await.unwrap(), HelloOutcome::Unknown);
    assert_eq!(c_ana.hello(tag1).await.unwrap(), HelloOutcome::Unknown);

    c_ana.close().await;
    c_bob.close().await;
    c_eva.close().await;
    server.shutdown().await;
    let _ = fs::remove_dir_all(&dir);
}
