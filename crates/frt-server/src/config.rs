//! Server configuration: 8 operator settings with sensible defaults plus fair-use tuning.
//!
//! Reads a simple line-oriented `key = value` file (zero external parser dependencies) and
//! supports CLI overrides.

use std::fmt;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

use frt_box::account::{DEFAULT_MAX_KEYS_PER_SPACE, OPEN_MAX_KEYS_PER_SPACE};
use frt_box::{AccountLimits, RegistrationPolicy, validate_contact};

/// Default UDP/TCP port for `frt-server`.
pub const DEFAULT_PORT: u16 = 4433;

/// Default connection-log retention window: 30 days in seconds (D9).
pub const DEFAULT_CONN_LOG_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;

/// Default per-account daily counter retention window: 30 days in seconds (D9).
pub const DEFAULT_DAILY_COUNTER_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;

/// Connections for each device of a full space. When a router restarts, all devices behind it come
/// back before the server notices that their old connections are gone.
const CONNECTIONS_PER_DEVICE: u32 = 2;

/// Per-account and per-IP fair-use limits (Phase B.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FairUseConfig {
    /// Sustained requests per second per standard (admin-created) account.
    pub requests_per_sec: u32,
    /// Burst requests permitted per standard account.
    pub requests_burst: u32,
    /// Sustained traffic bytes per second (inbound + outbound) per standard account.
    pub bytes_per_sec: u64,
    /// Burst traffic bytes permitted per standard account.
    pub bytes_burst: u64,
    /// Maximum concurrent open connections per standard account.
    pub max_open_connections: u32,
    /// Sustained requests per second per open-registration account (tighter, D5).
    pub open_requests_per_sec: u32,
    /// Burst requests per open-registration account.
    pub open_requests_burst: u32,
    /// Sustained traffic bytes per second per open-registration account.
    pub open_bytes_per_sec: u64,
    /// Burst traffic bytes per open-registration account.
    pub open_bytes_burst: u64,
    /// Maximum concurrent open connections per open-registration account.
    pub open_max_open_connections: u32,
    /// Maximum concurrent in-flight disk-engine requests per account (prevents queue monopolizing).
    pub max_in_flight_per_account: usize,
    /// Maximum new connections per second per client IP (IPv4 `/32` or IPv6 `/64`).
    pub new_conns_per_ip_sec: u32,
    /// Burst new connections per client IP.
    pub new_conns_per_ip_burst: u32,
    /// Maximum concurrent connections per client IP.
    pub max_conns_per_ip: u32,
    /// Of these, how many may belong to devices that are on no list, or have not yet shown their key.
    /// Without this smaller limit, one address could use up `max_unregistered_connections`.
    pub max_strangers_per_ip: u32,
    /// Maximum total concurrent connections server-wide.
    pub max_total_connections: u32,
    /// Maximum concurrent anonymous/unregistered connections (for `CreateAccount` / `Register`).
    pub max_unregistered_connections: u32,
    /// Maximum concurrent QUIC bidirectional streams per connection, so the calls of a device at the
    /// same time. More would only wait for `max_in_flight_per_account`.
    pub max_concurrent_bidi_streams: u32,
    /// Whoever does not take the answer within this time does not get it. Devices do not wait longer.
    pub longest_call: Duration,
    /// Memory for requests that have not come completely. A single account gets only a part of it.
    pub memory_for_requests: usize,
    /// Memory for answers that are not sent yet. A single account gets only a part of it.
    pub memory_for_answers: usize,
}

impl Default for FairUseConfig {
    fn default() -> Self {
        Self {
            requests_per_sec: 500,
            requests_burst: 250,
            bytes_per_sec: 20_000_000,
            bytes_burst: 20_000_000,
            max_open_connections: CONNECTIONS_PER_DEVICE * DEFAULT_MAX_KEYS_PER_SPACE,
            open_requests_per_sec: 100,
            open_requests_burst: 60,
            open_bytes_per_sec: 4_000_000,
            open_bytes_burst: 8_000_000,
            open_max_open_connections: CONNECTIONS_PER_DEVICE * OPEN_MAX_KEYS_PER_SPACE,
            max_in_flight_per_account: 16,
            // A full space behind one router comes back within `MAX_RECONNECT_PAUSE_MS`, which is
            // 33 per second on average.
            new_conns_per_ip_sec: 50,
            new_conns_per_ip_burst: 100,
            max_conns_per_ip: CONNECTIONS_PER_DEVICE * DEFAULT_MAX_KEYS_PER_SPACE,
            max_strangers_per_ip: 128,
            max_total_connections: 16_384,
            max_unregistered_connections: 256,
            max_concurrent_bidi_streams: 16,
            longest_call: Duration::from_secs(120),
            memory_for_requests: 128_000_000,
            memory_for_answers: 256_000_000,
        }
    }
}

/// Complete configuration for `frt-server`.
///
/// Covers all eight operator settings (folder, port, name, limits, contact, monitoring port,
/// registration mode, connection-log retention) plus bind address and fair-use parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Server data folder containing `server.key`, `mailbox/`, `connlog/`, and `admin.sock`.
    pub data_dir: PathBuf,
    /// Local IP address to bind the UDP/TCP sockets on.
    pub bind_ip: IpAddr,
    /// UDP port for the mailbox QUIC endpoint (0 picks an ephemeral port in tests).
    pub port: u16,
    /// The name or address under which devices reach this computer, without a port.
    pub name: Option<String>,
    /// Optional explicit advertised addresses included in first-start setup codes.
    pub advertised_addrs: Vec<String>,
    /// Optional operator contact address (e.g. `ops@example.com`).
    pub contact: Option<String>,
    /// TCP port for monitoring, only on this computer (0: none).
    pub monitoring_port: u16,
    /// Default limits for admin-created accounts (first start and `account new`).
    pub default_limits: AccountLimits,
    /// Invite-only (default) or open self-registration policy (D5).
    pub registration: RegistrationPolicy,
    /// Retention window for the separate on-disk connection/IP log in seconds (default: 30 days).
    pub conn_log_retention_secs: u64,
    /// Fair-use token buckets and connection caps.
    pub fair_use: FairUseConfig,
    /// Maximum commits between automatic `fdb` checkpoints (0 disables periodic checkpoints).
    pub checkpoint_every_commits: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("frt-server-data"),
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            name: None,
            advertised_addrs: Vec::new(),
            contact: None,
            monitoring_port: 0,
            default_limits: AccountLimits::default(),
            registration: RegistrationPolicy::default(),
            conn_log_retention_secs: DEFAULT_CONN_LOG_RETENTION_SECS,
            fair_use: FairUseConfig::default(),
            checkpoint_every_commits: 256,
        }
    }
}

impl ServerConfig {
    /// Local socket address to bind the mailbox QUIC endpoint on.
    pub fn bind_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_ip, self.port)
    }

    /// The addresses that a code contains, for a server that listens at `bound`.
    ///
    /// Without a name it is the address of this computer in its network. That is right in an office,
    /// and wrong behind a router or in a container.
    pub fn addresses(&self, mut bound: SocketAddr) -> Vec<String> {
        if !self.advertised_addrs.is_empty() {
            return self.advertised_addrs.clone();
        }
        if let Some(name) = &self.name {
            return vec![match name.parse::<IpAddr>() {
                Ok(ip) => SocketAddr::new(ip, bound.port()).to_string(),
                Err(_) => format!("{name}:{}", bound.port()),
            }];
        }
        if bound.ip().is_unspecified()
            && let Some(ip) = address_in_network(bound.ip())
        {
            bound.set_ip(ip);
        }
        vec![bound.to_string()]
    }

    /// Directory holding the three `fdb` mailbox tables (never stores IPs or connection logs).
    pub fn mailbox_dir(&self) -> PathBuf {
        self.data_dir.join("mailbox")
    }

    /// Separate directory holding auto-pruned connection/IP logs and 30-day daily counters (D9).
    pub fn connlog_dir(&self) -> PathBuf {
        self.data_dir.join("connlog")
    }

    /// Path to the server's persistent Ed25519 secret seed (`0600`).
    pub fn server_key_path(&self) -> PathBuf {
        self.data_dir.join("server.key")
    }

    /// Path to the local admin Unix socket (`0600`) for live `frt-server account ...` commands.
    pub fn admin_socket_path(&self) -> PathBuf {
        self.data_dir.join("admin.sock")
    }

    /// Connection-log retention window in milliseconds.
    pub fn conn_log_retention_ms(&self) -> u64 {
        self.conn_log_retention_secs.saturating_mul(1_000)
    }

    /// Validate all configured limits and optional strings.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.default_limits
            .validate()
            .map_err(|_| ConfigError::InvalidValue {
                key: "limits".into(),
                detail: "default account limits must be non-zero and within wire bounds".into(),
            })?;
        self.registration
            .open_limits
            .validate()
            .map_err(|_| ConfigError::InvalidValue {
                key: "open_limits".into(),
                detail: "open-registration limits must be non-zero and within wire bounds".into(),
            })?;
        validate_contact(self.contact.as_deref()).map_err(|_| ConfigError::InvalidValue {
            key: "contact".into(),
            detail: "contact must be non-empty, <= 256 bytes, with no control characters".into(),
        })?;
        if let Some(name) = &self.name
            && name.parse::<IpAddr>().is_err()
            && (name.is_empty()
                || name.len() > 253
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
        {
            return Err(ConfigError::InvalidValue {
                key: "name".into(),
                detail: "expected a name like box.example.com or an address, without a port".into(),
            });
        }
        if self.fair_use.max_in_flight_per_account == 0
            || self.fair_use.max_concurrent_bidi_streams == 0
            || self.fair_use.max_total_connections == 0
        {
            return Err(ConfigError::InvalidValue {
                key: "fair_use".into(),
                detail: "fair-use concurrency limits must be non-zero".into(),
            });
        }
        Ok(())
    }

    /// Parse configuration from a `key = value` text string on top of defaults.
    pub fn parse_str(text: &str) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        for (idx, raw_line) in text.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                return Err(ConfigError::Syntax {
                    line: line_no,
                    detail: "expected `key = value`".into(),
                });
            };
            let key = raw_key.trim();
            let val = unquote(raw_val.trim());
            match key {
                "folder" | "data_dir" => cfg.data_dir = PathBuf::from(val),
                "bind_ip" | "bind" => {
                    cfg.bind_ip = val.parse().map_err(|_| ConfigError::InvalidValue {
                        key: key.into(),
                        detail: format!("invalid IP address `{val}`"),
                    })?;
                }
                "port" => cfg.port = parse_u16(key, &val)?,
                "name" => {
                    cfg.name = if val.is_empty() { None } else { Some(val) };
                }
                "advertised_addrs" => {
                    cfg.advertised_addrs = val
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
                "contact" => {
                    cfg.contact = if val.is_empty() { None } else { Some(val) };
                }
                "monitoring_port" => cfg.monitoring_port = parse_u16(key, &val)?,
                "open_registration" => cfg.registration.open_registration = parse_bool(key, &val)?,
                "max_open_accounts" => cfg.registration.max_open_accounts = parse_u32(key, &val)?,
                "max_signups_per_ip_hour" => {
                    cfg.registration.max_signups_per_ip_hour = parse_u32(key, &val)?;
                }
                "conn_log_retention_days" => {
                    let days = parse_u64(key, &val)?;
                    cfg.conn_log_retention_secs = days.saturating_mul(24 * 60 * 60);
                }
                "conn_log_retention_secs" => {
                    cfg.conn_log_retention_secs = parse_u64(key, &val)?;
                }
                "max_account_bytes" => cfg.default_limits.max_bytes = parse_u64(key, &val)?,
                "max_space_bytes" => cfg.default_limits.max_space_bytes = parse_u64(key, &val)?,
                "max_spaces" => cfg.default_limits.max_spaces = parse_u32(key, &val)?,
                "max_keys_per_space" => {
                    cfg.default_limits.max_keys_per_space = parse_u32(key, &val)?;
                }
                "max_streams_per_space" => {
                    cfg.default_limits.max_streams_per_space = parse_u32(key, &val)?;
                }
                "max_pieces_per_device_hour" => {
                    cfg.default_limits.max_pieces_per_device_hour = parse_u32(key, &val)?;
                }
                "max_bytes_per_device_hour" => {
                    cfg.default_limits.max_bytes_per_device_hour = parse_u64(key, &val)?;
                }
                "open_max_account_bytes" => {
                    cfg.registration.open_limits.max_bytes = parse_u64(key, &val)?;
                }
                "open_max_space_bytes" => {
                    cfg.registration.open_limits.max_space_bytes = parse_u64(key, &val)?;
                }
                "open_max_spaces" => {
                    cfg.registration.open_limits.max_spaces = parse_u32(key, &val)?;
                }
                "fair_use_requests_per_sec" => {
                    cfg.fair_use.requests_per_sec = parse_u32(key, &val)?;
                }
                "fair_use_requests_burst" => cfg.fair_use.requests_burst = parse_u32(key, &val)?,
                "fair_use_bytes_per_sec" => cfg.fair_use.bytes_per_sec = parse_u64(key, &val)?,
                "fair_use_bytes_burst" => cfg.fair_use.bytes_burst = parse_u64(key, &val)?,
                "fair_use_max_open_connections" => {
                    cfg.fair_use.max_open_connections = parse_u32(key, &val)?;
                }
                "fair_use_new_conns_per_ip_sec" => {
                    cfg.fair_use.new_conns_per_ip_sec = parse_u32(key, &val)?;
                }
                "fair_use_max_conns_per_ip" => {
                    cfg.fair_use.max_conns_per_ip = parse_u32(key, &val)?;
                }
                other => {
                    return Err(ConfigError::UnknownKey {
                        line: line_no,
                        key: other.into(),
                    });
                }
            }
        }
        cfg.validate()?;
        Ok(cfg)
    }

    /// Load configuration from a file on disk.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_str(&text)
    }
}

/// The address that this computer uses towards others. Nothing is sent for it: a UDP socket that
/// connects only chooses its address. The ones it connects to are reserved for documentation.
fn address_in_network(any: IpAddr) -> Option<IpAddr> {
    let other: IpAddr = match any {
        IpAddr::V4(_) => Ipv4Addr::new(192, 0, 2, 1).into(),
        IpAddr::V6(_) => Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(),
    };
    let socket = UdpSocket::bind((any, 0)).ok()?;
    socket.connect((other, 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

fn unquote(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        raw[1..raw.len() - 1].to_owned()
    } else {
        raw.to_owned()
    }
}

fn parse_u16(key: &str, val: &str) -> Result<u16, ConfigError> {
    val.parse().map_err(|_| ConfigError::InvalidValue {
        key: key.into(),
        detail: format!("expected u16, got `{val}`"),
    })
}

fn parse_u32(key: &str, val: &str) -> Result<u32, ConfigError> {
    val.parse().map_err(|_| ConfigError::InvalidValue {
        key: key.into(),
        detail: format!("expected u32, got `{val}`"),
    })
}

fn parse_u64(key: &str, val: &str) -> Result<u64, ConfigError> {
    val.parse().map_err(|_| ConfigError::InvalidValue {
        key: key.into(),
        detail: format!("expected u64, got `{val}`"),
    })
}

fn parse_bool(key: &str, val: &str) -> Result<bool, ConfigError> {
    match val {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => Err(ConfigError::InvalidValue {
            key: key.into(),
            detail: format!("expected boolean, got `{val}`"),
        }),
    }
}

#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Syntax {
        line: usize,
        detail: String,
    },
    UnknownKey {
        line: usize,
        key: String,
    },
    InvalidValue {
        key: String,
        detail: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io { path, source } => {
                write!(f, "failed to read config {}: {source}", path.display())
            }
            ConfigError::Syntax { line, detail } => {
                write!(f, "config syntax error on line {line}: {detail}")
            }
            ConfigError::UnknownKey { line, key } => {
                write!(f, "unknown config key `{key}` on line {line}")
            }
            ConfigError::InvalidValue { key, detail } => {
                write!(f, "invalid config value for `{key}`: {detail}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_eight_operator_settings_and_rejects_unknown_keys() {
        let text = r#"
            # Sample server config
            folder = "/var/lib/frt-box"
            bind_ip = "127.0.0.1"
            port = 5443
            name = "box.example.com"
            contact = "ops@example.com"
            monitoring_port = 9101
            open_registration = true
            max_open_accounts = 500
            max_signups_per_ip_hour = 3
            conn_log_retention_days = 14
            max_space_bytes = 500000000
        "#;
        let cfg = ServerConfig::parse_str(text).unwrap();
        assert_eq!(cfg.data_dir, PathBuf::from("/var/lib/frt-box"));
        assert_eq!(cfg.bind_ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(cfg.port, 5443);
        assert_eq!(cfg.name.as_deref(), Some("box.example.com"));
        assert_eq!(cfg.contact.as_deref(), Some("ops@example.com"));
        assert_eq!(cfg.monitoring_port, 9101);
        assert!(cfg.registration.open_registration);
        assert_eq!(cfg.registration.max_open_accounts, 500);
        assert_eq!(cfg.registration.max_signups_per_ip_hour, 3);
        assert_eq!(cfg.conn_log_retention_secs, 14 * 86_400);
        assert_eq!(cfg.default_limits.max_space_bytes, 500_000_000);

        assert!(ServerConfig::parse_str("bogus_key = 1").is_err());
    }

    /// The file in the download has the eight settings, each with its default.
    #[test]
    fn the_settings_file_has_eight_settings_with_their_defaults() {
        let text = include_str!("../frt-server.conf");
        let mut cfg = ServerConfig::parse_str(text).unwrap();
        assert_eq!(cfg.data_dir, PathBuf::from("/var/lib/frt-server"));
        cfg.data_dir = ServerConfig::default().data_dir;
        assert_eq!(cfg, ServerConfig::default());
        let settings = text
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .count();
        assert_eq!(settings, 8);
    }

    #[test]
    fn a_code_contains_an_address_that_others_can_reach() {
        let any: SocketAddr = "0.0.0.0:4433".parse().unwrap();
        let named = |name: &str| ServerConfig {
            name: Some(name.into()),
            ..ServerConfig::default()
        };
        assert_eq!(
            named("box.example.com").addresses(any),
            ["box.example.com:4433"]
        );
        assert_eq!(named("203.0.113.5").addresses(any), ["203.0.113.5:4433"]);
        assert_eq!(named("2001:db8::5").addresses(any), ["[2001:db8::5]:4433"]);
        for wrong in ["box.example.com:4433", "a b", "http://box"] {
            assert!(named(wrong).validate().is_err(), "{wrong}");
        }
        let local: SocketAddr = "127.0.0.1:4433".parse().unwrap();
        assert_eq!(ServerConfig::default().addresses(local), ["127.0.0.1:4433"]);
        // A computer without a network has no better one.
        if address_in_network(any.ip()).is_some() {
            assert_ne!(ServerConfig::default().addresses(any), ["0.0.0.0:4433"]);
        }
    }
}
