//! Phase B Exit Check (`plans/server_o1_plan.md#6-b--the-server-program`):
//!
//! Five OS processes on one computer:
//! 1. `frt-server` running inside its self-locked `Profile::Server` sandbox
//! 2. `frt-box-client` for Ana Kowalski
//! 3. `frt-box-client` for Bob Novak
//! 4. and 5. the same two devices once more, which save what the other one sends, and then confirm
//!    it
//!
//! The server process is killed with `SIGKILL` **200 times** while pieces arrive from both Ana and
//! Bob. Afterwards:
//! 1. Every single piece acknowledged with `PutOutcome::Ok` is present and byte-exact, or the other
//!    device has saved it. Pieces that both have confirmed are gone.
//! 2. A recursive byte/text search over the entire `<data_dir>/mailbox/` folder finds ZERO names,
//!    titles, person keys (raw or hex), or IP addresses (`127.0.0.1`).
//! 3. Connection metadata and IP addresses exist in the separate `<data_dir>/connlog/` folder, and
//!    expired entries are pruned automatically once the configured retention window elapses.

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use frt_box::{ConnectionSecret, RegisterOutcome, SpaceList, SpaceTag};
use frt_server::client::MailboxClient;
use frt_server::setup::{SetupCode, hex_encode};

const FRT_SERVER_BIN: &str = env!("CARGO_BIN_EXE_frt-server");
const FRT_CLIENT_BIN: &str = env!("CARGO_BIN_EXE_frt-box-client");

fn pick_free_udp_port() -> u16 {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.local_addr().unwrap().port()
}

struct ServerProc {
    child: Child,
    addr: SocketAddr,
    setup_code: Option<SetupCode>,
}

fn spawn_server(data_dir: &Path, port: u16, retention_secs: u64) -> ServerProc {
    let mut child = Command::new(FRT_SERVER_BIN)
        .args([
            "run",
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--conn-log-retention-secs",
            &retention_secs.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn frt-server");

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut setup_code = None;
    let addr = loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "frt-server exited before printing LISTENING");
        let trimmed = line.trim();
        if let Some(code_str) = trimmed.strip_prefix("SETUP_CODE ") {
            setup_code = Some(SetupCode::decode(code_str).unwrap());
        }
        if let Some(rest) = trimmed.strip_prefix("LISTENING ") {
            let addr_str = rest.split_whitespace().next().unwrap();
            break addr_str.parse::<SocketAddr>().unwrap();
        }
    };
    // Drain stdout in background so server never blocks on a full pipe.
    thread::spawn(move || {
        let mut discard = String::new();
        while reader.read_line(&mut discard).unwrap_or(0) > 0 {
            discard.clear();
        }
    });

    ServerProc {
        child,
        addr,
        setup_code,
    }
}

fn count_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn collect_all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            collect_all_files(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

#[test]
fn five_processes_200_sigkills_preserves_every_ok_piece_hides_plaintext_and_prunes_connlog() {
    let base = PathBuf::from(format!("/var/tmp/frt-srv-200kills-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("server_data");
    fs::create_dir_all(&data_dir).unwrap();

    let port = pick_free_udp_port();
    let retention_secs = 2u64;

    // 1. First start of real sandboxed frt-server process.
    let mut srv = spawn_server(&data_dir, port, retention_secs);
    let setup = srv
        .setup_code
        .take()
        .expect("first start must output setup code");
    let server_key = setup.server_key;
    let acct_secret = setup.account_secret().expect("first account seed");
    let server_key_hex = hex_encode(&server_key.0);

    // 2. Register a shared space for Ana and Bob using the first-start account.
    let ana_conn_seed = [0x11; 32];
    let bob_conn_seed = [0x22; 32];
    let ana_secret = ConnectionSecret::from_seed(ana_conn_seed);
    let bob_secret = ConnectionSecret::from_seed(bob_conn_seed);
    let tag = SpaceTag([0x5e; 32]);
    let enc_key = [0x77; 32];
    // Distinct synthetic person keys that must NEVER appear in mailbox/ (raw or hex).
    let ana_person_key = [0xd1; 32];
    let bob_person_key = [0xd2; 32];
    let ana_person_hex = hex_encode(&ana_person_key);
    let bob_person_hex = hex_encode(&bob_person_key);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let c = MailboxClient::connect(&ana_secret, server_key, srv.addr)
            .await
            .unwrap();
        let list = SpaceList::sign(
            &acct_secret,
            tag,
            1,
            vec![ana_secret.public(), bob_secret.public()],
            None,
        )
        .unwrap();
        assert_eq!(c.register(list).await.unwrap(), RegisterOutcome::Ok);
        c.close().await;
    });

    // 3. Launch Process #2 (Ana) and Process #3 (Bob) blasting encrypted pieces!
    let stop_file = base.join("stop");
    let ana_log = base.join("ana_confirmed.log");
    let bob_log = base.join("bob_confirmed.log");

    let mut ana_proc = Command::new(FRT_CLIENT_BIN)
        .args([
            "--mode",
            "blast",
            "--server-key",
            &server_key_hex,
            "--server-addr",
            &srv.addr.to_string(),
            "--conn-seed",
            &hex_encode(&ana_conn_seed),
            "--tag",
            &hex_encode(&tag.0),
            "--enc-key",
            &hex_encode(&enc_key),
            "--sender-name",
            "Ana Kowalski",
            "--person-key-hex",
            &ana_person_hex,
            "--stream-disc",
            "1",
            "--stop-file",
            stop_file.to_str().unwrap(),
            "--confirmed-log",
            ana_log.to_str().unwrap(),
        ])
        .spawn()
        .expect("spawn Ana client process");

    let mut bob_proc = Command::new(FRT_CLIENT_BIN)
        .args([
            "--mode",
            "blast",
            "--server-key",
            &server_key_hex,
            "--server-addr",
            &srv.addr.to_string(),
            "--conn-seed",
            &hex_encode(&bob_conn_seed),
            "--tag",
            &hex_encode(&tag.0),
            "--enc-key",
            &hex_encode(&enc_key),
            "--sender-name",
            "Bob Novak",
            "--person-key-hex",
            &bob_person_hex,
            "--stream-disc",
            "2",
            "--stop-file",
            stop_file.to_str().unwrap(),
            "--confirmed-log",
            bob_log.to_str().unwrap(),
        ])
        .spawn()
        .expect("spawn Bob client process");

    // Each device also collects what the other one sends.
    let (ana_saved, bob_saved) = (base.join("ana_saved.log"), base.join("bob_saved.log"));
    let collectors: Vec<Child> = [
        (ana_conn_seed, "Bob Novak", &bob_person_hex, "2", &ana_saved),
        (
            bob_conn_seed,
            "Ana Kowalski",
            &ana_person_hex,
            "1",
            &bob_saved,
        ),
    ]
    .into_iter()
    .map(|(seed, sender, person, disc, saved)| {
        Command::new(FRT_CLIENT_BIN)
            .args(["--mode", "collect", "--server-key", &server_key_hex])
            .args(["--server-addr", &srv.addr.to_string()])
            .args(["--conn-seed", &hex_encode(&seed)])
            .args(["--tag", &hex_encode(&tag.0)])
            .args(["--enc-key", &hex_encode(&enc_key)])
            .args(["--sender-name", sender, "--person-key-hex", person])
            .args(["--stream-disc", disc])
            .args(["--stop-file", stop_file.to_str().unwrap()])
            .args(["--saved-log", saved.to_str().unwrap()])
            .spawn()
            .expect("spawn collecting client")
    })
    .collect();

    // 4. SIGKILL and restart `frt-server` 200 times while Ana and Bob are actively writing!
    const KILLS: usize = 200;
    for round in 0..KILLS {
        let before = count_lines(&ana_log) + count_lines(&bob_log);
        // Wait for at least one new confirmation to arrive on even rounds (proving active
        // reconnect + durable commit across restarts), and kill quickly mid-flight on odd rounds!
        let wait_limit = Duration::from_millis(if round % 3 == 0 { 250 } else { 40 });
        let deadline = Instant::now() + wait_limit;
        while Instant::now() < deadline {
            if count_lines(&ana_log) + count_lines(&bob_log) > before {
                // Wait a few ms so the next Put is in flight when SIGKILL hits.
                thread::sleep(Duration::from_millis(4));
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }

        srv.child.kill().expect("SIGKILL frt-server");
        let _ = srv.child.wait();

        srv = spawn_server(&data_dir, port, retention_secs);
    }

    // Let clients land one final burst on the 201st server instance, then stop both clients.
    thread::sleep(Duration::from_millis(120));
    fs::write(&stop_file, b"stop").unwrap();
    let ana_status = ana_proc.wait().unwrap();
    let bob_status = bob_proc.wait().unwrap();
    assert!(ana_status.success(), "Ana client failed: {ana_status}");
    assert!(bob_status.success(), "Bob client failed: {bob_status}");
    for mut collector in collectors {
        assert!(collector.wait().unwrap().success(), "a collector failed");
    }

    let ana_confirmed = count_lines(&ana_log);
    let bob_confirmed = count_lines(&bob_log);
    eprintln!(
        "200 SIGKILL exit check: Ana confirmed={ana_confirmed}, Bob confirmed={bob_confirmed}"
    );
    assert!(
        ana_confirmed >= 20 && bob_confirmed >= 20,
        "expected substantial confirmed pieces from both Ana ({ana_confirmed}) and Bob ({bob_confirmed})"
    );

    // 5. Verify EVERY confirmed piece from both Ana and Bob is intact on the server!
    let mut still_there = 0;
    for (name, conn_seed, person_hex, disc, log_path, saved) in [
        (
            "Ana Kowalski",
            ana_conn_seed,
            &ana_person_hex,
            "1",
            &ana_log,
            &bob_saved,
        ),
        (
            "Bob Novak",
            bob_conn_seed,
            &bob_person_hex,
            "2",
            &bob_log,
            &ana_saved,
        ),
    ] {
        let out = Command::new(FRT_CLIENT_BIN)
            .args([
                "--mode",
                "verify",
                "--server-key",
                &server_key_hex,
                "--server-addr",
                &srv.addr.to_string(),
                "--conn-seed",
                &hex_encode(&conn_seed),
                "--tag",
                &hex_encode(&tag.0),
                "--enc-key",
                &hex_encode(&enc_key),
                "--sender-name",
                name,
                "--person-key-hex",
                person_hex,
                "--stream-disc",
                disc,
                "--verify-file",
                log_path.to_str().unwrap(),
                "--saved-log",
                saved.to_str().unwrap(),
            ])
            .output()
            .expect("run verify client");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stdout.contains("VERIFY_OK"),
            "verify failed for {name}: status={} stdout={stdout:?} stderr={stderr:?}",
            out.status
        );
        let fetched = stdout.trim().rsplit_once("fetched=").unwrap().1;
        still_there += fetched.parse::<usize>().unwrap();
    }
    let (ana_has, bob_has) = (count_lines(&ana_saved), count_lines(&bob_saved));
    eprintln!("saved by Ana {ana_has}, by Bob {bob_has}, still on the server {still_there}");
    assert!(ana_has >= 20 && bob_has >= 20, "too little was collected");
    assert!(
        still_there < (ana_confirmed + bob_confirmed) / 2,
        "pieces that both have confirmed are still there"
    );

    // 6. Verify separate `connlog/` recorded IP metadata, and wait > retention_secs for automatic
    //    pruning to clear expired connection-log entries!
    let connlog_dir = data_dir.join("connlog");
    let mut conn_files_before = Vec::new();
    collect_all_files(&connlog_dir, &mut conn_files_before);
    let saw_ip_in_connlog = conn_files_before.iter().any(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("conn-"))
            && fs::read_to_string(p)
                .map(|s| s.contains("127.0.0.1"))
                .unwrap_or(false)
    });
    assert!(
        saw_ip_in_connlog,
        "expected separate connlog/ to record 127.0.0.1 connection metadata"
    );

    // Wait for retention_secs (2s) + one automatic maintenance tick (2s) with zero active clients.
    thread::sleep(Duration::from_millis(4_500));

    // Gracefully stop the server via SIGTERM (also flushes & prunes on exit).
    unsafe {
        libc::kill(srv.child.id() as libc::pid_t, libc::SIGTERM);
    }
    let exit_st = srv.child.wait().unwrap();
    assert!(
        exit_st.success(),
        "final SIGTERM shutdown failed: {exit_st}"
    );

    // Confirm all expired `conn-*.log` entries were automatically pruned!
    let mut conn_files_after = Vec::new();
    collect_all_files(&connlog_dir, &mut conn_files_after);
    let remaining_conn_lines: usize = conn_files_after
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("conn-"))
        })
        .map(|p| count_lines(p))
        .sum();
    assert_eq!(
        remaining_conn_lines, 0,
        "expired connection-log entries must be pruned automatically, found {remaining_conn_lines} lines left"
    );

    // 7. Recursive byte & text search over `<data_dir>/mailbox/` finds ZERO names, titles,
    //    person keys (raw or hex), or IP addresses!
    let mailbox_dir = data_dir.join("mailbox");
    let mut mailbox_files = Vec::new();
    collect_all_files(&mailbox_dir, &mut mailbox_files);
    assert!(
        !mailbox_files.is_empty(),
        "expected mailbox fdb files to exist"
    );

    let forbidden_strings = [
        "ana",
        "bob",
        "kowalski",
        "novak",
        "confidential",
        "quarterly",
        "budget",
        "127.0.0.1",
        ana_person_hex.as_str(),
        bob_person_hex.as_str(),
    ];
    for file in &mailbox_files {
        let raw = fs::read(file).unwrap();
        let lower: Vec<u8> = raw.iter().map(u8::to_ascii_lowercase).collect();
        for needle in &forbidden_strings {
            assert!(
                !contains_subslice(&lower, needle.as_bytes()),
                "FORBIDDEN TEXT `{needle}` FOUND IN MAILBOX FILE {}",
                file.display()
            );
        }
        assert!(
            !contains_subslice(&raw, &ana_person_key),
            "FORBIDDEN RAW ANA PERSON KEY FOUND IN {}",
            file.display()
        );
        assert!(
            !contains_subslice(&raw, &bob_person_key),
            "FORBIDDEN RAW BOB PERSON KEY FOUND IN {}",
            file.display()
        );
    }

    let _ = fs::remove_dir_all(&base);
}
