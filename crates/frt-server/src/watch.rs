//! Numbers for monitoring, in the text format of Prometheus, on a port of this computer only.
//!
//! They say how much there is, and never whose it is. An account appears as a number that
//! `frt-server account list` also shows, and never with its key or contact. Every user of this
//! computer can read them.

use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use frt_box::{
    AccountKey, AccountSummary, CreateAccountOutcome, DoneOutcome, GetOutcome, HelloOutcome,
    ListOutcome, PutOutcome, RegisterOutcome, Response,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::engine::{EngineStats, ShelfEngine, now_ms};
use crate::node::ConnectionRegistry;

/// With open registration there can be thousands of accounts. Only those that store most are listed.
pub const MAX_LISTED_ACCOUNTS: usize = 100;

/// A request for the numbers is one line and a few headers.
const MAX_HTTP_REQUEST_BYTES: usize = 8 * 1024;
/// For reading the request, collecting the numbers and sending them.
const HTTP_TIME: Duration = Duration::from_secs(5);

const DOMAIN_ACCOUNT_NUMBER: &str = "frt v1 server account number";

/// Why a connection or a call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Too many new connections from one address.
    ConnectionRate,
    /// Too many open connections: of an address, of an account, or altogether.
    ConnectionLimit,
    /// The account or the device has sent too much in a short time.
    RateLimited,
    /// The space does not exist, or the device is not on its list. The server does not tell which.
    Unknown,
    /// A list with a wrong signature or number, or a new account although this is not allowed.
    Refused,
    /// An account has too many spaces or a space too many devices, or there are too many accounts.
    LimitReached,
    /// The storage is full of things that may not be deleted.
    Full,
    /// Not a valid message, or a piece that is too large.
    Malformed,
}

impl Refusal {
    const ALL: [Self; 8] = [
        Self::ConnectionRate,
        Self::ConnectionLimit,
        Self::RateLimited,
        Self::Unknown,
        Self::Refused,
        Self::LimitReached,
        Self::Full,
        Self::Malformed,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::ConnectionRate => "connection_rate",
            Self::ConnectionLimit => "connection_limit",
            Self::RateLimited => "rate_limited",
            Self::Unknown => "unknown",
            Self::Refused => "refused",
            Self::LimitReached => "limit_reached",
            Self::Full => "full",
            Self::Malformed => "malformed",
        }
    }

    /// The refusal in an answer, if it is one.
    pub fn of(response: &Response) -> Option<Self> {
        match response {
            Response::CreateAccount(CreateAccountOutcome::Refused)
            | Response::Register(
                RegisterOutcome::Refused | RegisterOutcome::Unlisted | RegisterOutcome::Outdated(_),
            )
            | Response::Put(PutOutcome::Refused)
            | Response::Done(DoneOutcome::Refused) => Some(Self::Refused),
            Response::CreateAccount(CreateAccountOutcome::LimitReached)
            | Response::Register(RegisterOutcome::LimitReached) => Some(Self::LimitReached),
            Response::Hello(HelloOutcome::Unknown)
            | Response::List(ListOutcome::Unknown)
            | Response::Put(PutOutcome::Unknown)
            | Response::Get(GetOutcome::Unknown)
            | Response::Done(DoneOutcome::Unknown) => Some(Self::Unknown),
            Response::Put(PutOutcome::Full) => Some(Self::Full),
            Response::Put(PutOutcome::TooLarge) => Some(Self::Malformed),
            Response::Put(PutOutcome::RateLimited) => Some(Self::RateLimited),
            Response::CreateAccount(CreateAccountOutcome::Ok)
            | Response::Register(RegisterOutcome::Ok | RegisterOutcome::Added)
            | Response::Hello(HelloOutcome::Welcome { .. })
            | Response::List(ListOutcome::Streams { .. })
            | Response::Put(PutOutcome::Ok)
            | Response::Get(GetOutcome::Pieces(_))
            | Response::Done(DoneOutcome::Ok)
            | Response::News(_) => None,
        }
    }
}

/// How often something was refused since the start.
#[derive(Debug, Default)]
pub struct Refusals([AtomicU64; Refusal::ALL.len()]);

impl Refusals {
    pub fn count(&self, refusal: Refusal) {
        self.0[refusal as usize].fetch_add(1, Ordering::Relaxed);
    }

    pub fn get(&self, refusal: Refusal) -> u64 {
        self.0[refusal as usize].load(Ordering::Relaxed)
    }
}

/// The number of an account in monitoring. It stays the same, and nobody gets the key from it.
pub fn account_number(key: AccountKey) -> u64 {
    let hash = blake3::derive_key(DOMAIN_ACCOUNT_NUMBER, &key.0);
    let mut bytes = [0u8; 8];
    bytes[..5].copy_from_slice(&hash[..5]);
    u64::from_le_bytes(bytes)
}

/// What the numbers are made of.
pub struct Snapshot {
    pub started_ms: u64,
    pub now_ms: u64,
    pub stats: EngineStats,
    pub devices_connected: usize,
    pub devices_registered: usize,
    pub accounts: Vec<AccountSummary>,
}

/// The text for Prometheus.
pub fn render(snapshot: &Snapshot, refusals: &Refusals) -> String {
    let mut out = String::new();
    let mut number = |name: &str, kind: &str, help: &str, value: u64| {
        let _ = writeln!(
            out,
            "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {value}"
        );
    };
    let stats = &snapshot.stats;
    number(
        "frt_server_start_time_seconds",
        "gauge",
        "When the server was started, in seconds since 1970.",
        snapshot.started_ms / 1_000,
    );
    number(
        "frt_server_devices_connected",
        "gauge",
        "Devices with an open connection.",
        snapshot.devices_connected as u64,
    );
    number(
        "frt_server_devices_registered",
        "gauge",
        "Devices on the list of at least one space.",
        snapshot.devices_registered as u64,
    );
    number(
        "frt_server_accounts",
        "gauge",
        "Accounts.",
        stats.account_count as u64,
    );
    number(
        "frt_server_spaces",
        "gauge",
        "Spaces that use this server.",
        u64::from(stats.total_active_spaces),
    );
    number(
        "frt_server_pieces",
        "gauge",
        "Stored pieces that not all devices have collected.",
        stats.total_pieces as u64,
    );
    number(
        "frt_server_stored_bytes",
        "gauge",
        "Size of these pieces.",
        stats.total_bytes_used,
    );
    number(
        "frt_server_oldest_piece_age_seconds",
        "gauge",
        "Age of the oldest of these pieces, 0 if there is none.",
        stats
            .oldest_piece_ms
            .map_or(0, |ms| snapshot.now_ms.saturating_sub(ms) / 1_000),
    );
    number(
        "frt_server_commits_total",
        "counter",
        "Writes to the disk since the start.",
        stats.total_commits,
    );

    out.push_str(
        "# HELP frt_server_refused_total Refused connections and calls since the start.\n",
    );
    out.push_str("# TYPE frt_server_refused_total counter\n");
    for refusal in Refusal::ALL {
        let _ = writeln!(
            out,
            "frt_server_refused_total{{reason=\"{}\"}} {}",
            refusal.label(),
            refusals.get(refusal)
        );
    }

    let mut accounts: Vec<(u64, &AccountSummary)> = snapshot
        .accounts
        .iter()
        .map(|account| (account_number(account.key), account))
        .collect();
    accounts.sort_by_key(|(number, account)| (std::cmp::Reverse(account.bytes_used), *number));
    accounts.truncate(MAX_LISTED_ACCOUNTS);
    let mut per_account = |name: &str, help: &str, value: fn(&AccountSummary) -> u64| {
        let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
        for (number, account) in &accounts {
            let _ = writeln!(out, "{name}{{account=\"{number}\"}} {}", value(account));
        }
    };
    per_account(
        "frt_server_account_stored_bytes",
        "Stored bytes of the accounts that store most.",
        |account| account.bytes_used,
    );
    per_account(
        "frt_server_account_limit_bytes",
        "How many bytes this account may store.",
        |account| account.limits.max_bytes,
    );
    per_account(
        "frt_server_account_spaces",
        "Spaces of this account.",
        |account| u64::from(account.active_spaces),
    );
    out
}

/// Answers requests for the numbers.
pub struct Monitor {
    pub started_ms: u64,
    pub engine: ShelfEngine,
    pub registry: Arc<ConnectionRegistry>,
    pub refusals: Arc<Refusals>,
}

impl Monitor {
    async fn numbers(&self) -> Result<String, String> {
        let stats = self.engine.stats().await?;
        let accounts = self.engine.list_accounts().await?;
        let devices_registered = self.engine.bindings().read().unwrap().registered_devices();
        let snapshot = Snapshot {
            started_ms: self.started_ms,
            now_ms: now_ms(),
            stats,
            devices_connected: self.registry.device_count(),
            devices_registered,
            accounts,
        };
        Ok(render(&snapshot, &self.refusals))
    }

    async fn answer(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut request = Vec::new();
        let mut part = [0u8; 1024];
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let n = stream.read(&mut part).await?;
            if n == 0 || request.len() + n > MAX_HTTP_REQUEST_BYTES {
                return Ok(());
            }
            request.extend_from_slice(&part[..n]);
        }
        let (status, body) = if request.starts_with(b"GET /metrics ") {
            match self.numbers().await {
                Ok(numbers) => ("200 OK", numbers),
                Err(e) => ("503 Service Unavailable", format!("{e}\n")),
            }
        } else {
            ("404 Not Found", "The numbers are at /metrics\n".to_owned())
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.shutdown().await
    }

    /// One request after the other, so that nobody can make the server collect numbers all the time
    /// on several processors.
    pub async fn serve(self, listener: TcpListener, mut shutdown: watch::Receiver<bool>) {
        let mut failures = 0u32;
        while !*shutdown.borrow() {
            tokio::select! {
                _ = shutdown.changed() => {}
                accepted = listener.accept() => match accepted {
                    Ok((mut stream, _)) => {
                        failures = 0;
                        tokio::select! {
                            _ = shutdown.changed() => {}
                            _ = tokio::time::timeout(HTTP_TIME, self.answer(&mut stream)) => {}
                        }
                    }
                    // For example if there are too many open files. Without a pause, this loop would
                    // use a whole processor.
                    Err(_) => {
                        failures += 1;
                        let pause = Duration::from_millis(u64::from(failures.min(10)) * 100);
                        tokio::time::sleep(pause).await;
                    }
                }
            }
        }
    }
}

/// Opens the port for monitoring. Never for other computers.
pub async fn bind(port: u16) -> Result<(TcpListener, SocketAddr), String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("open the port for monitoring, {addr}: {e}"))?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("address of the port for monitoring: {e}"))?;
    Ok((listener, bound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use frt_box::{AccountLimits, AccountOrigin};

    fn account(n: u64) -> AccountSummary {
        let mut key = [0u8; 32];
        key[..8].copy_from_slice(&n.to_le_bytes());
        AccountSummary {
            key: AccountKey(key),
            contact: Some(format!("person{n}@example.com")),
            limits: AccountLimits::default(),
            origin: AccountOrigin::Admin,
            created_at_ms: 0,
            active_spaces: 2,
            bytes_used: n,
            numbered_bytes: n,
            protected_bytes: 0,
        }
    }

    fn snapshot(accounts: Vec<AccountSummary>, oldest_piece_ms: Option<u64>) -> Snapshot {
        Snapshot {
            started_ms: 5_000,
            now_ms: 100_000,
            stats: EngineStats {
                total_commits: 9,
                total_ops_committed: 9,
                total_pieces: 3,
                total_bytes_used: 42,
                total_active_spaces: 2,
                oldest_piece_ms,
                account_count: accounts.len(),
            },
            devices_connected: 4,
            devices_registered: 6,
            accounts,
        }
    }

    #[test]
    fn the_numbers_have_no_key_and_no_contact() {
        let refusals = Refusals::default();
        refusals.count(Refusal::Unknown);
        refusals.count(Refusal::Unknown);
        let text = render(&snapshot(vec![account(7)], Some(40_000)), &refusals);
        let number = account_number(account(7).key);
        for line in [
            "frt_server_devices_connected 4".to_owned(),
            "frt_server_devices_registered 6".to_owned(),
            "frt_server_oldest_piece_age_seconds 60".to_owned(),
            "frt_server_refused_total{reason=\"unknown\"} 2".to_owned(),
            "frt_server_refused_total{reason=\"full\"} 0".to_owned(),
            format!("frt_server_account_stored_bytes{{account=\"{number}\"}} 7"),
        ] {
            assert!(
                text.lines().any(|l| l == line),
                "{line} is missing in:\n{text}"
            );
        }
        assert!(!text.contains('@'));
        assert!(!text.contains(&crate::setup::hex_encode(&account(7).key.0)));
    }

    #[test]
    fn without_pieces_the_oldest_one_has_no_age() {
        let text = render(&snapshot(Vec::new(), None), &Refusals::default());
        assert!(text.contains("\nfrt_server_oldest_piece_age_seconds 0\n"));
    }

    #[test]
    fn only_the_accounts_that_store_most_are_listed() {
        let accounts = (0..250).map(account).collect();
        let text = render(&snapshot(accounts, None), &Refusals::default());
        let listed: Vec<u64> = text
            .lines()
            .filter(|l| l.starts_with("frt_server_account_stored_bytes{"))
            .map(|l| l.rsplit(' ').next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(listed, (150..250).rev().collect::<Vec<u64>>());
        assert!(text.contains("\nfrt_server_accounts 250\n"));
    }
}
