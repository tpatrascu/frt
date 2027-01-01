//! Local Unix-socket admin server and client for live and offline `frt-server account ...`
//! management.
//!
//! The listening socket `<data_dir>/admin.sock` (mode `0600`) is bound BEFORE `apply_server_sandbox`
//! so the running server can accept admin commands via `accept4` without ever permitting
//! `socket(AF_UNIX)` inside `Profile::Server`. If no server is currently running, the CLI falls
//! back cleanly to opening `<data_dir>/mailbox/` directly via `MailboxDisk`.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdUnixListener, UnixStream as StdUnixStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use frt_box::{AccountKey, AccountLimits, AccountOrigin, AccountSummary, RegistrationPolicy};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
use tokio::net::UnixListener;
use tokio::sync::watch;

use crate::config::ServerConfig;
use crate::disk::MailboxDisk;
use crate::engine::{ShelfEngine, now_ms};
use crate::fair::FairUse;
use crate::setup::{SetupCode, hex_decode_32, hex_encode, load_server_key};

const MAX_ADMIN_LINE_BYTES: usize = 8_192;

/// Bind `<data_dir>/admin.sock` with mode `0600` before sandboxing.
///
/// If an existing socket file is live (another `frt-server` is running on this data folder),
/// refuses startup with `AddrInUse`. If it is stale (left behind by a `SIGKILL`), unlinks it
/// cleanly and binds a fresh listener.
pub fn bind_admin_socket(path: &Path) -> io::Result<StdUnixListener> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        match StdUnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!(
                        "another frt-server is already running on {}",
                        path.display()
                    ),
                ));
            }
            Err(_) => {
                let _ = fs::remove_file(path);
            }
        }
    }
    let listener = StdUnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Serve local admin commands from a pre-bound `StdUnixListener` until `shutdown` fires.
pub async fn serve_admin_socket(
    std_listener: StdUnixListener,
    engine: ShelfEngine,
    fair: FairUse,
    public_code: SetupCode,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(listener) = UnixListener::from_std(std_listener) else {
        return;
    };
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                let engine_c = engine.clone();
                let fair_c = fair.clone();
                let code_c = public_code.clone();
                tokio::spawn(async move {
                    handle_admin_conn(stream, engine_c, fair_c, code_c).await;
                });
            }
        }
    }
}

async fn handle_admin_conn(
    stream: tokio::net::UnixStream,
    engine: ShelfEngine,
    fair: FairUse,
    public_code: SetupCode,
) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = TokioBufReader::new(read_half);
    let mut line = String::new();
    let Ok(n) = reader.read_line(&mut line).await else {
        return;
    };
    if n == 0 || n > MAX_ADMIN_LINE_BYTES {
        return;
    }
    let response = execute_live_line(line.trim(), &engine, &fair, &public_code).await;
    let _ = write_half.write_all(response.as_bytes()).await;
    let _ = write_half.write_all(b"\nEND\n").await;
    let _ = write_half.shutdown().await;
}

async fn execute_live_line(
    line: &str,
    engine: &ShelfEngine,
    fair: &FairUse,
    public_code: &SetupCode,
) -> String {
    let parts: Vec<&str> = line.split('\t').collect();
    match parts.as_slice() {
        ["CODE"] => match public_code.encode() {
            Ok(code) => format!("OK\n{code}"),
            Err(e) => format!("ERR\t{e}"),
        },
        ["LIST"] => match engine.list_accounts().await {
            Ok(list) => {
                let mut out = String::from("OK");
                for s in list {
                    out.push('\n');
                    out.push_str(&encode_summary_line(&s));
                }
                out
            }
            Err(e) => format!("ERR\t{e}"),
        },
        ["GET", key_hex] => {
            let Some(raw) = hex_decode_32(key_hex) else {
                return "ERR\tinvalid account key".into();
            };
            match engine.account_summary(AccountKey(raw)).await {
                Ok(Some(s)) => format!("OK\n{}", encode_summary_line(&s)),
                Ok(None) => "ERR\taccount not found".into(),
                Err(e) => format!("ERR\t{e}"),
            }
        }
        ["NEW", key_hex, contact_enc, limits_enc] => {
            let Some(raw) = hex_decode_32(key_hex) else {
                return "ERR\tinvalid account key".into();
            };
            let contact = if *contact_enc == "-" {
                None
            } else {
                Some((*contact_enc).to_owned())
            };
            let Some(limits) = decode_limits(limits_enc) else {
                return "ERR\tinvalid limits".into();
            };
            match engine.add_account(AccountKey(raw), contact, limits).await {
                Ok(()) => "OK".into(),
                Err(e) => format!("ERR\t{e}"),
            }
        }
        ["LIMIT", key_hex, limits_enc] => {
            let Some(raw) = hex_decode_32(key_hex) else {
                return "ERR\tinvalid account key".into();
            };
            let Some(limits) = decode_limits(limits_enc) else {
                return "ERR\tinvalid limits".into();
            };
            match engine.set_account_limits(AccountKey(raw), limits).await {
                Ok(()) => "OK".into(),
                Err(e) => format!("ERR\t{e}"),
            }
        }
        ["REMOVE", key_hex] => {
            let Some(raw) = hex_decode_32(key_hex) else {
                return "ERR\tinvalid account key".into();
            };
            let acct = AccountKey(raw);
            match engine.remove_account(acct).await {
                Ok(()) => {
                    fair.remove_account(acct);
                    "OK".into()
                }
                Err(e) => format!("ERR\t{e}"),
            }
        }
        _ => "ERR\tunknown admin command".into(),
    }
}

fn encode_limits(l: &AccountLimits) -> String {
    format!(
        "{},{},{},{},{},{},{}",
        l.max_bytes,
        l.max_space_bytes,
        l.max_spaces,
        l.max_keys_per_space,
        l.max_streams_per_space,
        l.max_pieces_per_device_hour,
        l.max_bytes_per_device_hour
    )
}

fn decode_limits(s: &str) -> Option<AccountLimits> {
    let p: Vec<&str> = s.split(',').collect();
    if p.len() != 7 {
        return None;
    }
    Some(AccountLimits {
        max_bytes: p[0].parse().ok()?,
        max_space_bytes: p[1].parse().ok()?,
        max_spaces: p[2].parse().ok()?,
        max_keys_per_space: p[3].parse().ok()?,
        max_streams_per_space: p[4].parse().ok()?,
        max_pieces_per_device_hour: p[5].parse().ok()?,
        max_bytes_per_device_hour: p[6].parse().ok()?,
    })
}

fn encode_summary_line(s: &AccountSummary) -> String {
    let origin = match s.origin {
        AccountOrigin::Admin => "admin",
        AccountOrigin::OpenRegistration => "open",
    };
    let contact = s.contact.as_deref().unwrap_or("-");
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        hex_encode(&s.key.0),
        origin,
        contact,
        encode_limits(&s.limits),
        s.created_at_ms,
        s.active_spaces,
        s.bytes_used,
        s.numbered_bytes,
        s.protected_bytes,
    )
}

fn decode_summary_line(line: &str) -> Option<AccountSummary> {
    let p: Vec<&str> = line.split('\t').collect();
    if p.len() != 9 {
        return None;
    }
    let key = AccountKey(hex_decode_32(p[0])?);
    let origin = match p[1] {
        "admin" => AccountOrigin::Admin,
        "open" => AccountOrigin::OpenRegistration,
        _ => return None,
    };
    let contact = if p[2] == "-" {
        None
    } else {
        Some(p[2].to_owned())
    };
    let limits = decode_limits(p[3])?;
    Some(AccountSummary {
        key,
        contact,
        limits,
        origin,
        created_at_ms: p[4].parse().ok()?,
        active_spaces: p[5].parse().ok()?,
        bytes_used: p[6].parse().ok()?,
        numbered_bytes: p[7].parse().ok()?,
        protected_bytes: p[8].parse().ok()?,
    })
}

/// Try executing an admin command against a live `frt-server` via `admin.sock`.
/// Returns `Ok(Some(lines))` if the live server answered, `Ok(None)` if no live server is running.
fn try_live_rpc(sock_path: &Path, req_line: &str) -> Result<Option<Vec<String>>, String> {
    let Ok(mut stream) = StdUnixStream::connect(sock_path) else {
        return Ok(None);
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    writeln!(stream, "{req_line}").map_err(|e| format!("admin write failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("admin flush failed: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("admin read failed: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "END" {
            break;
        }
        lines.push(trimmed.to_owned());
    }
    if lines.is_empty() {
        return Err("empty reply from live server".into());
    }
    if let Some(err) = lines[0].strip_prefix("ERR\t") {
        return Err(err.to_owned());
    }
    if lines[0] != "OK" {
        return Err(format!("unexpected admin reply: {}", lines[0]));
    }
    Ok(Some(lines[1..].to_vec()))
}

/// How long a command waits for a server that is just starting.
const START_TIME: Duration = Duration::from_secs(5);

/// `systemctl start` and `docker run` return before the server is ready, and the next command comes
/// directly afterwards. Whoever can also use the folder without a server does not wait.
pub fn wait_for_server(data_dir: &Path) {
    let end = Instant::now() + START_TIME;
    while StdUnixStream::connect(data_dir.join("admin.sock")).is_err()
        && usable_offline(data_dir).is_err()
        && Instant::now() < end
    {
        thread::sleep(Duration::from_millis(50));
    }
}

/// The mailbox in `data_dir`, while no server runs there.
///
/// Files that another user creates in it could stop the server from starting. So this is only for the
/// user to whom the folder belongs. With `systemd`, that user exists only while the server runs.
fn open_offline(data_dir: &Path) -> Result<MailboxDisk, String> {
    usable_offline(data_dir)?;
    MailboxDisk::open(&data_dir.join("mailbox")).map_err(|e| e.to_string())
}

fn usable_offline(data_dir: &Path) -> Result<(), String> {
    let folder = data_dir.display();
    let key = data_dir.join("server.key");
    match fs::metadata(&key) {
        Ok(found) if found.uid() == unsafe { libc::geteuid() } => Ok(()),
        Ok(_) => Err(format!(
            "the server is not running, and {folder} belongs to another user. Start it first"
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(format!(
            "there is no server in {folder}. Name its folder with --config or --data-dir, or \
                 start it once"
        )),
        Err(e) => Err(format!("{}: {e}", key.display())),
    }
}

/// The key and the addresses of the server, for the code of a new account. A running server knows
/// best where it listens.
pub fn cli_public_code(data_dir: &Path, cfg: &ServerConfig) -> Result<SetupCode, String> {
    if let Some(lines) = try_live_rpc(&data_dir.join("admin.sock"), "CODE")? {
        let line = lines.first().ok_or("the server sent no code")?;
        return SetupCode::decode(line).map_err(|e| e.to_string());
    }
    let secret =
        load_server_key(&cfg.server_key_path()).map_err(|e| format!("read server.key: {e}"))?;
    Ok(SetupCode {
        server_key: secret.public(),
        addresses: cfg.addresses(cfg.bind_addr()),
        account_seed: None,
    })
}

/// Add an account either via live `admin.sock` or directly against `<data_dir>/mailbox/`.
pub fn cli_add_account(
    data_dir: &Path,
    key: AccountKey,
    contact: Option<String>,
    limits: AccountLimits,
) -> Result<(), String> {
    let sock = data_dir.join("admin.sock");
    let contact_wire = contact.as_deref().unwrap_or("-");
    let cmd = format!(
        "NEW\t{}\t{}\t{}",
        hex_encode(&key.0),
        contact_wire,
        encode_limits(&limits)
    );
    if try_live_rpc(&sock, &cmd)?.is_some() {
        return Ok(());
    }
    let mut disk = open_offline(data_dir)?;
    let mut shelf = disk
        .load_shelf(RegistrationPolicy::default())
        .map_err(|e| e.to_string())?;
    let ops = shelf
        .add_account(key, contact, limits, now_ms())
        .map_err(|e| e.to_string())?;
    disk.commit_ops(&ops).map_err(|e| e.to_string())?;
    disk.checkpoint().map_err(|e| e.to_string())?;
    Ok(())
}

/// List all accounts via live `admin.sock` or offline `MailboxDisk`.
pub fn cli_list_accounts(data_dir: &Path) -> Result<Vec<AccountSummary>, String> {
    let sock = data_dir.join("admin.sock");
    if let Some(lines) = try_live_rpc(&sock, "LIST")? {
        return lines
            .iter()
            .map(|l| decode_summary_line(l).ok_or_else(|| format!("corrupt summary line: {l}")))
            .collect();
    }
    let disk = open_offline(data_dir)?;
    let shelf = disk
        .load_shelf(RegistrationPolicy::default())
        .map_err(|e| e.to_string())?;
    Ok(shelf.list_accounts())
}

/// Inspect one account summary via live `admin.sock` or offline `MailboxDisk`.
pub fn cli_get_account(data_dir: &Path, key: AccountKey) -> Result<Option<AccountSummary>, String> {
    let sock = data_dir.join("admin.sock");
    let cmd = format!("GET\t{}", hex_encode(&key.0));
    match try_live_rpc(&sock, &cmd) {
        Ok(Some(lines)) => {
            let line = lines
                .first()
                .ok_or_else(|| "missing account summary".to_owned())?;
            return decode_summary_line(line)
                .map(Some)
                .ok_or_else(|| format!("corrupt summary line: {line}"));
        }
        Err(e) if e == "account not found" => return Ok(None),
        Err(e) => return Err(e),
        Ok(None) => {}
    }
    let disk = open_offline(data_dir)?;
    let shelf = disk
        .load_shelf(RegistrationPolicy::default())
        .map_err(|e| e.to_string())?;
    Ok(shelf.account_summary(key))
}

/// Update limits for an existing account via live `admin.sock` or offline `MailboxDisk`.
pub fn cli_set_limits(
    data_dir: &Path,
    key: AccountKey,
    limits: AccountLimits,
) -> Result<(), String> {
    let sock = data_dir.join("admin.sock");
    let cmd = format!("LIMIT\t{}\t{}", hex_encode(&key.0), encode_limits(&limits));
    if try_live_rpc(&sock, &cmd)?.is_some() {
        return Ok(());
    }
    let mut disk = open_offline(data_dir)?;
    let mut shelf = disk
        .load_shelf(RegistrationPolicy::default())
        .map_err(|e| e.to_string())?;
    let res = shelf
        .set_account_limits(key, limits, now_ms())
        .map_err(|e| e.to_string())?;
    disk.commit_ops(&res.disk_ops).map_err(|e| e.to_string())?;
    disk.checkpoint().map_err(|e| e.to_string())?;
    Ok(())
}

/// Delete an account and all of its spaces and pieces via live `admin.sock` or offline `MailboxDisk`.
pub fn cli_remove_account(data_dir: &Path, key: AccountKey) -> Result<(), String> {
    let sock = data_dir.join("admin.sock");
    let cmd = format!("REMOVE\t{}", hex_encode(&key.0));
    if try_live_rpc(&sock, &cmd)?.is_some() {
        return Ok(());
    }
    let mut disk = open_offline(data_dir)?;
    let mut shelf = disk
        .load_shelf(RegistrationPolicy::default())
        .map_err(|e| e.to_string())?;
    let res = shelf.remove_account(key).map_err(|e| e.to_string())?;
    disk.commit_ops(&res.disk_ops).map_err(|e| e.to_string())?;
    disk.checkpoint().map_err(|e| e.to_string())?;
    Ok(())
}
