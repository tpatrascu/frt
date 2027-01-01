//! Phase E: installing, updating and monitoring, with the real program in its sandbox.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use frt_box::{
    ConnectionSecret, GetOutcome, PutOutcome, RegisterOutcome, ServerKey, SpaceList, SpaceTag,
    StreamId, StreamRef, reconnect_pause_ms,
};
use frt_server::client::MailboxClient;
use frt_server::setup::SetupCode;

const BUILT: &str = env!("CARGO_BIN_EXE_frt-server");

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("/var/tmp/frt-srv-op-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    /// What it printed until it was ready.
    printed: String,
}

impl Server {
    fn start(program: &Path, settings: &Path) -> Self {
        let mut child = Command::new(program)
            .arg("run")
            .arg("--config")
            .arg(settings)
            .arg("--no-setup-code")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut printed = String::new();
        loop {
            let line = lines.next().expect("the server ended").unwrap();
            printed.push_str(&line);
            printed.push('\n');
            if line.starts_with("LISTENING ") {
                break;
            }
        }
        Self { child, printed }
    }

    /// As `systemctl stop` does it.
    fn stop(mut self) {
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Settings as in the download, for a server on free ports of this computer.
fn settings(folder: &Folder) -> (PathBuf, u16, u16) {
    let port = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let monitoring = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let text = include_str!("../frt-server.conf")
        .replace("/var/lib/frt-server", folder.join("data").to_str().unwrap())
        .replace("port = 4433", &format!("port = {port}"))
        .replace("name =\n", "name = localhost\n")
        .replace(
            "monitoring_port = 0",
            &format!("monitoring_port = {monitoring}"),
        );
    let path = folder.join("frt-server.conf");
    fs::write(&path, text + "bind_ip = 127.0.0.1\n").unwrap();
    (path, port, monitoring)
}

fn run(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(BUILT)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end without reading.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn new_account(settings: &Path) -> SetupCode {
    let output = run(
        &[
            "account",
            "new",
            "--config",
            settings.to_str().unwrap(),
            "--contact",
            "ana@example.com",
        ],
        "",
    );
    assert!(output.status.success(), "{}", text(&output));
    let printed = text(&output);
    let code = printed
        .lines()
        .find_map(|l| l.strip_prefix("SETUP_CODE "))
        .expect("no code");
    SetupCode::decode(code).unwrap()
}

fn http(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

fn number(port: u16, name: &str) -> u64 {
    let answer = http(port, "GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    answer
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("{name} is missing in {answer}"))
        .parse()
        .unwrap()
}

/// The steps of `docs/server.md`: start the service, create an account, check, look at the numbers.
#[test]
fn a_new_server_works_as_the_documentation_says() {
    let folder = Folder::new("install");
    let (settings, port, monitoring) = settings(&folder);
    let server = Server::start(Path::new(BUILT), &settings);
    assert!(
        !server.printed.contains("frt-server-1:"),
        "the output of a service is kept in a log, so no code may be in it"
    );
    assert!(server.printed.contains("There is no account yet"));
    assert_eq!(number(monitoring, "frt_server_accounts"), 0);

    let code = new_account(&settings);
    assert_eq!(code.addresses, [format!("localhost:{port}")]);

    // Twice, because the second check finds the space that the first one has removed.
    for _ in 0..2 {
        let checked = run(&["check"], &code.encode().unwrap());
        assert!(
            checked.status.success() && text(&checked).ends_with("The server works.\n"),
            "{}",
            text(&checked)
        );
    }
    assert_eq!(number(monitoring, "frt_server_accounts"), 1);
    assert_eq!(number(monitoring, "frt_server_spaces"), 0);
    assert_eq!(number(monitoring, "frt_server_pieces"), 0);
    assert_eq!(number(monitoring, "frt_server_devices_registered"), 0);

    // An account of another server.
    let mut foreign = code.clone();
    foreign.account_seed = Some([9; 32]);
    let checked = run(&["check", &foreign.encode().unwrap()], "");
    assert!(!checked.status.success());
    assert!(text(&checked).contains("does not accept the account"));
    assert_eq!(
        number(monitoring, "frt_server_refused_total{reason=\"refused\"}"),
        1
    );

    let key = frt_server::setup::hex_encode(&code.account_secret().unwrap().public().0);
    let numbers = http(monitoring, "GET /metrics HTTP/1.1\r\n\r\n");
    assert!(!numbers.contains(&key) && !numbers.contains("ana@example.com"));
    let listed = text(&run(
        &["account", "list", "--config", settings.to_str().unwrap()],
        "",
    ));
    let account = listed
        .split('\t')
        .find_map(|part| part.strip_prefix("number="))
        .unwrap();
    assert!(numbers.contains(&format!("{{account=\"{account}\"}}")));

    assert!(http(monitoring, "GET / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404 "));
    server.stop();
}

/// The commands on the page follow each other directly, and `systemctl` does not wait.
#[test]
fn an_account_can_be_created_while_the_server_is_still_starting() {
    let folder = Folder::new("early");
    let (settings, ..) = settings(&folder);
    let account = {
        let settings = settings.clone();
        std::thread::spawn(move || new_account(&settings))
    };
    std::thread::sleep(Duration::from_millis(500));
    let server = Server::start(Path::new(BUILT), &settings);
    account.join().unwrap();
    server.stop();
}

/// Otherwise a wrong folder would give a code for a server that does not exist.
#[test]
fn an_account_is_only_created_for_a_server_that_was_started() {
    let folder = Folder::new("wrong");
    let data = folder.join("data");
    let output = run(
        &["account", "new", "--data-dir", data.to_str().unwrap()],
        "",
    );
    assert!(!output.status.success());
    assert!(
        text(&output).contains("there is no server in"),
        "{}",
        text(&output)
    );
    assert!(!data.exists());
}

const DEVICES: usize = 100;

/// What the devices share.
struct Shared {
    server: ServerKey,
    address: SocketAddr,
    tag: SpaceTag,
    stop: AtomicBool,
    /// Counts the devices that have saved something since this was set to 0.
    saved: [AtomicUsize; 2],
    updated: AtomicBool,
}

fn random() -> u32 {
    getrandom::u32().unwrap()
}

fn device(n: usize) -> ConnectionSecret {
    let mut seed = [0x31; 32];
    seed[..8].copy_from_slice(&(n as u64).to_le_bytes());
    ConnectionSecret::from_seed(seed)
}

fn stream(tag: SpaceTag, n: usize) -> StreamRef {
    StreamRef::numbered(StreamId::derive(tag, "env", &(n as u64).to_le_bytes()))
}

fn piece(n: usize, number: u64) -> Vec<u8> {
    format!("piece {number} of device {n}").into_bytes()
}

/// Writes until it is stopped, and returns the number of the last piece that the server confirmed.
async fn write(shared: Arc<Shared>, n: usize) -> u64 {
    // The server accepts 20 new connections per second from one address.
    tokio::time::sleep(Duration::from_millis(70 * n as u64)).await;
    let key = device(n);
    let mut confirmed = 0;
    let mut client: Option<MailboxClient> = None;
    let mut counted = [false; 2];
    while !shared.stop.load(Ordering::SeqCst) {
        let Some(open) = &client else {
            let connecting = MailboxClient::connect(&key, shared.server, shared.address);
            match tokio::time::timeout(Duration::from_secs(5), connecting).await {
                Ok(Ok(open)) => client = Some(open),
                _ => pause().await,
            }
            continue;
        };
        let number = confirmed + 1;
        let put = open.put(shared.tag, stream(shared.tag, n), number, piece(n, number));
        match tokio::time::timeout(Duration::from_secs(5), put).await {
            Ok(Ok(PutOutcome::Ok)) => {
                confirmed = number;
                let phase = usize::from(shared.updated.load(Ordering::SeqCst));
                if !std::mem::replace(&mut counted[phase], true) {
                    shared.saved[phase].fetch_add(1, Ordering::SeqCst);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Ok(Ok(PutOutcome::RateLimited)) => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Ok(Ok(other)) => panic!("device {n}: {other:?}"),
            // The server ended. Whether it has saved the piece is not known, so it is sent again.
            _ => {
                client.take().unwrap().close().await;
                pause().await;
            }
        }
    }
    if let Some(open) = client {
        open.close().await;
    }
    confirmed
}

async fn pause() {
    tokio::time::sleep(Duration::from_millis(reconnect_pause_ms(random()))).await;
}

async fn wait_for(what: &str, seconds: u64, mut reached: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !reached() {
        assert!(Instant::now() < end, "{what} took more than {seconds} s");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The exit check of phase E: stop, replace, start, while 100 devices are writing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_update_while_100_devices_are_writing_loses_nothing() {
    let folder = Folder::new("update");
    let (settings, port, monitoring) = settings(&folder);
    let program = folder.join("frt-server");
    fs::copy(BUILT, &program).unwrap();
    let server = Server::start(&program, &settings);
    let code = new_account(&settings);

    let shared = Arc::new(Shared {
        server: code.server_key,
        address: SocketAddr::from(([127, 0, 0, 1], port)),
        tag: SpaceTag([0x5a; 32]),
        stop: AtomicBool::new(false),
        saved: [AtomicUsize::new(0), AtomicUsize::new(0)],
        updated: AtomicBool::new(false),
    });
    let reader = device(DEVICES);
    let keys = (0..=DEVICES).map(|n| device(n).public()).collect();
    let list = SpaceList::sign(&code.account_secret().unwrap(), shared.tag, 1, keys, None).unwrap();
    let client = MailboxClient::connect(&reader, shared.server, shared.address)
        .await
        .unwrap();
    assert_eq!(client.register(list).await.unwrap(), RegisterOutcome::Ok);
    client.close().await;

    let writers: Vec<_> = (0..DEVICES)
        .map(|n| tokio::spawn(write(Arc::clone(&shared), n)))
        .collect();
    wait_for("the first pieces of all devices", 40, || {
        shared.saved[0].load(Ordering::SeqCst) == DEVICES
    })
    .await;

    // Stop, replace, start. The new file takes the place of the old one, as `install` does it.
    tokio::task::spawn_blocking(move || server.stop())
        .await
        .unwrap();
    shared.updated.store(true, Ordering::SeqCst);
    let stopped = Instant::now();
    let new = folder.join("frt-server.new");
    fs::copy(BUILT, &new).unwrap();
    fs::rename(&new, &program).unwrap();
    let server = Server::start(&program, &settings);
    let down = stopped.elapsed();

    wait_for("the return of all devices", 75, || {
        shared.saved[1].load(Ordering::SeqCst) == DEVICES
    })
    .await;
    let back = stopped.elapsed();
    assert_eq!(
        number(
            monitoring,
            "frt_server_refused_total{reason=\"connection_rate\"}"
        ),
        0,
        "the devices came back at the same time"
    );
    shared.stop.store(true, Ordering::SeqCst);
    let mut confirmed = Vec::new();
    for writer in writers {
        confirmed.push(writer.await.unwrap());
    }

    let client = MailboxClient::connect(&reader, shared.server, shared.address)
        .await
        .unwrap();
    for (n, &last) in confirmed.iter().enumerate() {
        let mut found = BTreeMap::new();
        loop {
            let from = found.last_key_value().map_or(1, |(number, _)| number + 1);
            let got = client
                .get(shared.tag, stream(shared.tag, n), from, 1_000_000)
                .await;
            let GetOutcome::Pieces(pieces) = got.unwrap() else {
                panic!("the server does not know the reader");
            };
            if pieces.is_empty() {
                break;
            }
            found.extend(pieces.into_iter().map(|p| (p.number, p.bytes)));
        }
        for number in 1..=last {
            assert_eq!(
                found.get(&number),
                Some(&piece(n, number)),
                "device {n}, {number}"
            );
        }
    }
    client.close().await;
    println!(
        "{} pieces of {DEVICES} devices, the server was away for {} ms, all were back after {:.1} s",
        confirmed.iter().sum::<u64>(),
        down.as_millis(),
        back.as_secs_f64()
    );
    tokio::task::spawn_blocking(move || server.stop())
        .await
        .unwrap();
}
