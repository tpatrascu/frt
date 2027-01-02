//! The real program in its sandbox, with the settings of the download.

// Not every test file uses everything.
#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use frt_server::setup::SetupCode;

pub const BUILT: &str = env!("CARGO_BIN_EXE_frt-server");

pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("/var/tmp/frt-srv-op-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Server {
    pub child: Child,
    /// What it printed until it was ready.
    pub printed: String,
}

impl Server {
    pub fn start(program: &Path, settings: &Path) -> Self {
        let mut command = Command::new(program);
        command.stderr(Stdio::null());
        Self::start_as(command, settings)
    }

    pub fn start_as(mut command: Command, settings: &Path) -> Self {
        let mut child = command
            .arg("run")
            .arg("--config")
            .arg(settings)
            .arg("--no-setup-code")
            .stdout(Stdio::piped())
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
    pub fn stop(mut self) {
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
pub fn settings(folder: &Folder) -> (PathBuf, u16, u16) {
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
    let text = include_str!("../../frt-server.conf")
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

pub fn run(args: &[&str], input: &str) -> Output {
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

pub fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

pub fn new_account(settings: &Path) -> SetupCode {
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

pub fn http(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

pub fn number(port: u16, name: &str) -> u64 {
    let answer = http(port, "GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    answer
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("{name} is missing in {answer}"))
        .parse()
        .unwrap()
}
