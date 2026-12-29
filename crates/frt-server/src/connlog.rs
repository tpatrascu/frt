//! Separate on-disk connection/IP metadata log and 30-day per-account daily counters (D9).
//!
//! Stored in `<data_dir>/connlog/`, completely isolated from `<data_dir>/mailbox/` so no IP
//! address or connection metadata ever enters the mailbox `fdb` tables.
//!
//! Retention & auto-pruning:
//! - Connection/IP events are written to daily segmented files (`conn-<day>.log`) and pruned both
//!   by deleting expired day segments and by atomically rewriting any boundary segment to drop
//!   entries with `ts_ms + retention_ms <= now_ms`.
//! - Per-account daily counters (`daily-<day>.log`) are retained for 30 days (configurable) and
//!   pruned automatically on startup, periodically, and on shutdown.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use frt_box::{AccountKey, ConnectionKey};

use crate::config::DEFAULT_DAILY_COUNTER_RETENTION_SECS;
use crate::setup::hex_encode;

const MS_PER_DAY: u64 = 24 * 60 * 60 * 1_000;

/// Kind of connection-log event written to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnEventKind {
    Connect,
    Disconnect,
    RejectedRateLimit,
    RejectedCap,
    CreateAccount,
    Register,
}

impl ConnEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ConnEventKind::Connect => "connect",
            ConnEventKind::Disconnect => "disconnect",
            ConnEventKind::RejectedRateLimit => "reject_rate",
            ConnEventKind::RejectedCap => "reject_cap",
            ConnEventKind::CreateAccount => "create_account",
            ConnEventKind::Register => "register",
        }
    }
}

/// One structured connection-metadata entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnEvent {
    pub ts_ms: u64,
    pub kind: ConnEventKind,
    pub peer_addr: SocketAddr,
    pub conn_key: Option<ConnectionKey>,
    pub account: Option<AccountKey>,
    pub detail: String,
}

/// Per-account counters accumulated for one UTC day (D9).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DailyAccountCounters {
    pub connections: u64,
    pub requests: u64,
    pub puts: u64,
    pub gets: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub refused: u64,
    pub rate_limited: u64,
}

impl DailyAccountCounters {
    fn add_assign(&mut self, other: &Self) {
        self.connections = self.connections.saturating_add(other.connections);
        self.requests = self.requests.saturating_add(other.requests);
        self.puts = self.puts.saturating_add(other.puts);
        self.gets = self.gets.saturating_add(other.gets);
        self.bytes_in = self.bytes_in.saturating_add(other.bytes_in);
        self.bytes_out = self.bytes_out.saturating_add(other.bytes_out);
        self.refused = self.refused.saturating_add(other.refused);
        self.rate_limited = self.rate_limited.saturating_add(other.rate_limited);
    }
}

/// Separate on-disk connection/IP log + 30-day per-account daily counters.
pub struct ConnLog {
    dir: PathBuf,
    retention_ms: u64,
    daily_retention_ms: u64,
    /// Pending daily counters in memory, flushed atomically to `daily-<day>.log`.
    daily: BTreeMap<u64, BTreeMap<[u8; 32], DailyAccountCounters>>,
    daily_dirty: bool,
}

impl ConnLog {
    /// Open or create the connection-log directory and load existing unexpired daily counters.
    pub fn open(dir: &Path, retention_ms: u64) -> io::Result<Self> {
        Self::open_with_daily_retention(
            dir,
            retention_ms,
            DEFAULT_DAILY_COUNTER_RETENTION_SECS.saturating_mul(1_000),
        )
    }

    pub fn open_with_daily_retention(
        dir: &Path,
        retention_ms: u64,
        daily_retention_ms: u64,
    ) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let mut log = Self {
            dir: dir.to_path_buf(),
            retention_ms,
            daily_retention_ms,
            daily: BTreeMap::new(),
            daily_dirty: false,
        };
        log.load_existing_daily()?;
        Ok(log)
    }

    /// Directory containing all connection-log and daily-counter files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Append one connection-metadata event to its daily segment file on disk.
    pub fn record_event(&mut self, event: &ConnEvent) -> io::Result<()> {
        let day = event.ts_ms / MS_PER_DAY;
        let path = self.event_file_path(day);
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let conn_str = event
            .conn_key
            .map(|k| hex_encode(&k.0))
            .unwrap_or_else(|| "-".to_owned());
        let acct_str = event
            .account
            .map(|k| hex_encode(&k.0))
            .unwrap_or_else(|| "-".to_owned());
        let clean_detail: String = event
            .detail
            .chars()
            .map(|c| {
                if c == '\n' || c == '\r' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        writeln!(
            file,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            event.ts_ms,
            event.kind.as_str(),
            event.peer_addr.ip(),
            event.peer_addr.port(),
            conn_str,
            acct_str,
            clean_detail
        )?;
        file.flush()?;
        Ok(())
    }

    /// Add to an account's daily counters for the UTC day of `ts_ms`.
    pub fn record_account_delta(
        &mut self,
        ts_ms: u64,
        account: AccountKey,
        delta: &DailyAccountCounters,
    ) {
        let day = ts_ms / MS_PER_DAY;
        let entry = self
            .daily
            .entry(day)
            .or_default()
            .entry(account.0)
            .or_default();
        entry.add_assign(delta);
        self.daily_dirty = true;
    }

    /// Flush dirty daily counter files to disk atomically.
    pub fn flush_daily(&mut self) -> io::Result<()> {
        if !self.daily_dirty {
            return Ok(());
        }
        for (&day, accounts) in &self.daily {
            let path = self.daily_file_path(day);
            let tmp = self.dir.join(format!(".daily-{day}.tmp"));
            let mut out = String::new();
            for (key, c) in accounts {
                out.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    hex_encode(key),
                    c.connections,
                    c.requests,
                    c.puts,
                    c.gets,
                    c.bytes_in,
                    c.bytes_out,
                    c.refused,
                    c.rate_limited
                ));
            }
            write_atomic(&tmp, &path, out.as_bytes())?;
        }
        self.daily_dirty = false;
        Ok(())
    }

    /// Prune all expired connection-log entries (`ts_ms + retention_ms <= now_ms`) and expired
    /// daily counter files (`day_end_ms + daily_retention_ms <= now_ms`).
    ///
    /// Returns `(pruned_event_lines, pruned_daily_files)`.
    pub fn prune(&mut self, now_ms: u64) -> io::Result<(usize, usize)> {
        let _ = self.flush_daily();
        let cutoff_ms = now_ms.saturating_sub(self.retention_ms);
        let cutoff_day = cutoff_ms / MS_PER_DAY;

        let mut pruned_lines = 0usize;
        let mut event_days = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if let Some(day) = parse_day_filename(name_str, "conn-", ".log") {
                event_days.push((day, entry.path()));
            }
        }
        event_days.sort_by_key(|(d, _)| *d);

        for (day, path) in event_days {
            if day < cutoff_day {
                // Entire segment is older than `cutoff_ms`: count lines and delete whole file.
                if let Ok(content) = fs::read_to_string(&path) {
                    pruned_lines += content.lines().count();
                }
                let _ = fs::remove_file(&path);
            } else if day == cutoff_day {
                // Boundary day segment: drop lines with `ts_ms <= cutoff_ms` (i.e.
                // `ts_ms + retention_ms <= now_ms`).
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };
                let mut kept = String::new();
                let mut dropped_here = 0usize;
                for line in content.lines() {
                    let ts_opt = line.split('\t').next().and_then(|s| s.parse::<u64>().ok());
                    if let Some(ts_ms) = ts_opt
                        && ts_ms.saturating_add(self.retention_ms) <= now_ms
                    {
                        dropped_here += 1;
                    } else if !line.is_empty() {
                        kept.push_str(line);
                        kept.push('\n');
                    }
                }
                if dropped_here > 0 {
                    pruned_lines += dropped_here;
                    if kept.is_empty() {
                        let _ = fs::remove_file(&path);
                    } else {
                        let tmp = self.dir.join(format!(".conn-{day}.tmp"));
                        write_atomic(&tmp, &path, kept.as_bytes())?;
                    }
                }
            }
        }

        // Prune expired daily counter files.
        let daily_cutoff_day = now_ms.saturating_sub(self.daily_retention_ms) / MS_PER_DAY;
        let mut pruned_daily = 0usize;
        let expired_days: Vec<u64> = self
            .daily
            .keys()
            .copied()
            .filter(|&d| d < daily_cutoff_day)
            .collect();
        for d in expired_days {
            self.daily.remove(&d);
            let _ = fs::remove_file(self.daily_file_path(d));
            pruned_daily += 1;
        }
        // Also remove any orphaned on-disk daily files older than cutoff.
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(s) = name.to_str()
                && let Some(day) = parse_day_filename(s, "daily-", ".log")
                && day < daily_cutoff_day
            {
                let _ = fs::remove_file(entry.path());
                pruned_daily += 1;
            }
        }

        Ok((pruned_lines, pruned_daily))
    }

    /// Read all currently retained connection-log lines across all segments (for inspection/tests).
    pub fn read_all_event_lines(&self) -> io::Result<Vec<String>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if let Some(s) = entry.file_name().to_str()
                && let Some(day) = parse_day_filename(s, "conn-", ".log")
            {
                files.push((day, entry.path()));
            }
        }
        files.sort_by_key(|(d, _)| *d);
        let mut lines = Vec::new();
        for (_, path) in files {
            let content = fs::read_to_string(path)?;
            for line in content.lines() {
                if !line.is_empty() {
                    lines.push(line.to_owned());
                }
            }
        }
        Ok(lines)
    }

    /// Snapshot currently retained daily counters for `account` summed across all retained days.
    pub fn account_totals(&self, account: AccountKey) -> DailyAccountCounters {
        let mut total = DailyAccountCounters::default();
        for day_map in self.daily.values() {
            if let Some(c) = day_map.get(&account.0) {
                total.add_assign(c);
            }
        }
        total
    }

    fn event_file_path(&self, day: u64) -> PathBuf {
        self.dir.join(format!("conn-{day:06}.log"))
    }

    fn daily_file_path(&self, day: u64) -> PathBuf {
        self.dir.join(format!("daily-{day:06}.log"))
    }

    fn load_existing_daily(&mut self) -> io::Result<()> {
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(s) = name.to_str() else {
                continue;
            };
            let Some(day) = parse_day_filename(s, "daily-", ".log") else {
                continue;
            };
            let Ok(content) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let day_map = self.daily.entry(day).or_default();
            for line in content.lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() != 9 {
                    continue;
                }
                let Some(key) = crate::setup::hex_decode_32(parts[0]) else {
                    continue;
                };
                let parse = |s: &str| s.parse::<u64>().unwrap_or(0);
                day_map.insert(
                    key,
                    DailyAccountCounters {
                        connections: parse(parts[1]),
                        requests: parse(parts[2]),
                        puts: parse(parts[3]),
                        gets: parse(parts[4]),
                        bytes_in: parse(parts[5]),
                        bytes_out: parse(parts[6]),
                        refused: parse(parts[7]),
                        rate_limited: parse(parts[8]),
                    },
                );
            }
        }
        Ok(())
    }
}

fn parse_day_filename(name: &str, prefix: &str, suffix: &str) -> Option<u64> {
    let mid = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    mid.parse::<u64>().ok()
}

fn write_atomic(tmp: &Path, dst: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = File::create(tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, dst)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn fresh_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(format!(
            "/var/tmp/frt-srv-connlog-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn connlog_records_and_prunes_expired_entries_and_daily_counters() {
        let dir = fresh_dir("prune");
        let retention_ms = 5_000; // 5 seconds
        let daily_retention_ms = 2 * MS_PER_DAY;
        let mut log =
            ConnLog::open_with_daily_retention(&dir, retention_ms, daily_retention_ms).unwrap();

        let acct = AccountKey([0x33; 32]);
        let old_day_ts = 10 * MS_PER_DAY + 1_000;
        let boundary_old_ts = 15 * MS_PER_DAY + 1_000;
        let fresh_ts = 15 * MS_PER_DAY + 7_000;

        for (ts, ip_last, label) in [
            (old_day_ts, 1, "very-old"),
            (boundary_old_ts, 2, "boundary-expired"),
            (fresh_ts, 3, "still-fresh"),
        ] {
            log.record_event(&ConnEvent {
                ts_ms: ts,
                kind: ConnEventKind::Connect,
                peer_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, ip_last)), 5000),
                conn_key: Some(ConnectionKey([ip_last; 32])),
                account: Some(acct),
                detail: label.into(),
            })
            .unwrap();
        }
        log.record_account_delta(
            old_day_ts,
            acct,
            &DailyAccountCounters {
                requests: 10,
                bytes_in: 500,
                ..Default::default()
            },
        );
        log.record_account_delta(
            fresh_ts,
            acct,
            &DailyAccountCounters {
                requests: 7,
                bytes_in: 300,
                ..Default::default()
            },
        );
        log.flush_daily().unwrap();

        // At now = fresh_ts + 2_000 (15*day + 9_000): cutoff = 15*day + 4_000.
        // `old_day_ts` and `boundary_old_ts` are expired; `fresh_ts` (15*day + 7_000) stays!
        let (pruned_lines, pruned_daily) = log.prune(fresh_ts + 2_000).unwrap();
        assert_eq!(pruned_lines, 2);
        assert_eq!(pruned_daily, 1);

        let remaining = log.read_all_event_lines().unwrap();
        assert_eq!(remaining.len(), 1);
        assert!(remaining[0].contains("198.51.100.3"));
        assert!(remaining[0].contains("still-fresh"));

        // Reopen and verify only fresh daily counters remain.
        let log2 =
            ConnLog::open_with_daily_retention(&dir, retention_ms, daily_retention_ms).unwrap();
        assert_eq!(log2.account_totals(acct).requests, 7);
        assert_eq!(log2.account_totals(acct).bytes_in, 300);

        // Advance past fresh_ts + retention_ms -> everything pruned and segment file removed!
        let mut log3 = log2;
        let (pruned2, _) = log3.prune(fresh_ts + retention_ms + 1).unwrap();
        assert_eq!(pruned2, 1);
        assert!(log3.read_all_event_lines().unwrap().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
