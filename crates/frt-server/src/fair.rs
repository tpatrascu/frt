//! Per-account and per-IP fair-use buckets (Phase B.5).
//!
//! Enforces three independent buckets per account:
//! 1. **Traffic** (inbound + outbound bytes per second, token bucket)
//! 2. **Requests** (calls per second, token bucket)
//! 3. **Open connections** (hard concurrency cap with RAII guard)
//!
//! Plus per-account in-flight writer concurrency permits and per-IP connection rate/concurrency
//! caps so one account using 100% of its share cannot slow down another account by more than 10%.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use frt_box::{AccountKey, AccountOrigin};
use tokio::sync::{Mutex as TurnMutex, OwnedSemaphorePermit, Semaphore};

use crate::config::FairUseConfig;

const MAX_IP_TRACKERS: usize = 65_536;

/// Normalized IP bucket key: IPv4 `/32` or IPv6 `/64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IpBucketKey {
    V4([u8; 4]),
    V6Prefix([u8; 8]),
}

impl From<IpAddr> for IpBucketKey {
    fn from(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => IpBucketKey::V4(v4.octets()),
            IpAddr::V6(v6) => {
                let octets = v6.octets();
                let mut prefix = [0u8; 8];
                prefix.copy_from_slice(&octets[..8]);
                IpBucketKey::V6Prefix(prefix)
            }
        }
    }
}

/// Exact integer token bucket measured in nanoseconds (`tokens_ns = tokens * 1_000_000_000`).
#[derive(Debug, Clone)]
struct RateBucket {
    /// Less than nothing after something that could not be refused anymore.
    scaled_tokens: i128,
    rate_per_sec: u64,
    burst: u64,
    last: Instant,
}

const NS_PER_SEC: i128 = 1_000_000_000;

impl RateBucket {
    fn new(rate_per_sec: u64, burst: u64, now: Instant) -> Self {
        let cap = i128::from(burst.max(1)) * NS_PER_SEC;
        Self {
            scaled_tokens: cap,
            rate_per_sec: rate_per_sec.max(1),
            burst: burst.max(1),
            last: now,
        }
    }

    fn capacity(&self) -> i128 {
        i128::from(self.burst) * NS_PER_SEC
    }

    fn refill(&mut self, rate_per_sec: u64, burst: u64, now: Instant) {
        self.rate_per_sec = rate_per_sec.max(1);
        self.burst = burst.max(1);
        let cap = self.capacity();
        if self.scaled_tokens > cap {
            self.scaled_tokens = cap;
        }
        if now > self.last {
            let elapsed_ns = now.duration_since(self.last).as_nanos() as i128;
            let added = elapsed_ns.saturating_mul(i128::from(self.rate_per_sec));
            self.scaled_tokens = self.scaled_tokens.saturating_add(added).min(cap);
            self.last = now;
        }
    }

    /// Whether `amount` is there and `leave` stays, or how long that takes.
    fn has(
        &mut self,
        amount: u64,
        leave: u64,
        (rate_per_sec, burst): (u64, u64),
        now: Instant,
    ) -> Result<(), Duration> {
        self.refill(rate_per_sec, burst, now);
        // A piece that is larger than everything that can ever be there only needs a full bucket.
        let needed = i128::from(amount.saturating_add(leave).min(self.burst)) * NS_PER_SEC;
        if self.scaled_tokens >= needed {
            return Ok(());
        }
        let missing = (needed - self.scaled_tokens) as u128;
        let wait_ns = missing.div_ceil(u128::from(self.rate_per_sec));
        let wait_ms = (wait_ns.min(u128::from(u64::MAX)) as u64).div_ceil(1_000_000);
        Err(Duration::from_millis(wait_ms.max(1)))
    }

    /// Consume `amount`, also if it is more than there is.
    fn debit(&mut self, amount: u64) {
        let cost = i128::from(amount).saturating_mul(NS_PER_SEC);
        self.scaled_tokens = self.scaled_tokens.saturating_sub(cost);
    }

    /// Consume `amount` if it is there, or say how long that takes.
    fn try_take(
        &mut self,
        amount: u64,
        rate_per_sec: u64,
        burst: u64,
        now: Instant,
    ) -> Result<(), Duration> {
        self.has(amount, 0, (rate_per_sec, burst), now)?;
        self.debit(amount);
        Ok(())
    }

    fn is_idle_full(&mut self, now: Instant) -> bool {
        self.refill(self.rate_per_sec, self.burst, now);
        self.scaled_tokens >= self.capacity()
    }
}

/// Memory for what is on its way. Who waits first is first.
#[derive(Clone)]
pub struct Room {
    kb: u32,
    free: Arc<Semaphore>,
}

impl Room {
    pub fn new(bytes: usize) -> Self {
        let kb = u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX);
        let free = Arc::new(Semaphore::new(kb as usize));
        Self { kb, free }
    }

    /// What is larger than all of it waits until nothing else is there.
    pub async fn take(&self, bytes: u64) -> OwnedSemaphorePermit {
        let kb = u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX);
        let permit = Arc::clone(&self.free).acquire_many_owned(kb.min(self.kb));
        permit.await.expect("never closed")
    }

    /// Without waiting.
    pub fn try_take(&self, bytes: u64) -> Option<OwnedSemaphorePermit> {
        let kb = u32::try_from(bytes.div_ceil(1024)).ok()?;
        Arc::clone(&self.free).try_acquire_many_owned(kb).ok()
    }
}

/// Memory for the requests to the server and for its answers.
#[derive(Clone)]
pub struct Rooms {
    pub requests: Room,
    pub answers: Room,
}

/// Wait until there is memory in all three rooms, in the order device, account, all. So a device that
/// does not go on uses up its own room first, then that of its account, and never that of all.
pub async fn take_memory(rooms: [&Room; 3], bytes: u64) -> Vec<OwnedSemaphorePermit> {
    let mut taken = Vec::with_capacity(rooms.len());
    for room in rooms {
        taken.push(room.take(bytes).await);
    }
    taken
}

struct AccountBuckets {
    requests: RateBucket,
    bytes: RateBucket,
    open_connections: u32,
    in_flight: Arc<Semaphore>,
    rooms: Rooms,
    /// Whoever holds it is the next one that gets traffic for what the server sends.
    traffic_turn: Arc<TurnMutex<()>>,
    /// Whoever holds it is the next one whose call is served.
    call_turn: Arc<TurnMutex<()>>,
}

/// What an address uses that belongs to no account.
struct AddressBuckets {
    requests: RateBucket,
    bytes: RateBucket,
}

struct IpState {
    new_conns: RateBucket,
    open_connections: u32,
    /// Of these, the ones that have not shown a key that is on a list.
    strangers: u32,
}

struct FairUseInner {
    accounts: HashMap<AccountKey, AccountBuckets>,
    ips: BTreeMap<IpBucketKey, IpState>,
    addresses: HashMap<IpBucketKey, AddressBuckets>,
    total_connections: u32,
    unregistered_connections: u32,
    anon_in_flight: Arc<Semaphore>,
}

/// Shared fair-use controller enforcing per-IP and per-account buckets.
#[derive(Clone)]
pub struct FairUse {
    cfg: FairUseConfig,
    inner: Arc<Mutex<FairUseInner>>,
    /// For all accounts together.
    pub rooms: Rooms,
}

/// Result of attempting to accept a new incoming connection from an IP.
#[derive(Debug)]
pub enum IpAcceptError {
    RateLimited,
    IpCapReached,
    GlobalCapReached,
}

/// RAII guard releasing the IP + global connection count when dropped.
pub struct IpConnGuard {
    fair: FairUse,
    ip_key: IpBucketKey,
    stranger: bool,
}

impl IpConnGuard {
    /// The device has proved a key that is on a list, so it no longer counts as a stranger.
    pub fn registered(&mut self) {
        if std::mem::take(&mut self.stranger) {
            let mut inner = self.fair.inner.lock().unwrap();
            if let Some(st) = inner.ips.get_mut(&self.ip_key) {
                st.strangers = st.strangers.saturating_sub(1);
            }
        }
    }
}

impl Drop for IpConnGuard {
    fn drop(&mut self) {
        let mut inner = self.fair.inner.lock().unwrap();
        inner.total_connections = inner.total_connections.saturating_sub(1);
        if let Some(st) = inner.ips.get_mut(&self.ip_key) {
            st.open_connections = st.open_connections.saturating_sub(1);
            if self.stranger {
                st.strangers = st.strangers.saturating_sub(1);
            }
        }
    }
}

/// RAII guard releasing per-account (or unregistered) open-connection slots when dropped.
pub struct AccountConnGuard {
    fair: FairUse,
    accounts: Vec<AccountKey>,
    unregistered: bool,
}

impl Drop for AccountConnGuard {
    fn drop(&mut self) {
        let mut inner = self.fair.inner.lock().unwrap();
        if self.unregistered {
            inner.unregistered_connections = inner.unregistered_connections.saturating_sub(1);
        }
        for acct in &self.accounts {
            if let Some(b) = inner.accounts.get_mut(acct) {
                b.open_connections = b.open_connections.saturating_sub(1);
            }
        }
    }
}

impl FairUse {
    pub fn new(cfg: FairUseConfig) -> Self {
        Self {
            cfg,
            inner: Arc::new(Mutex::new(FairUseInner {
                accounts: HashMap::new(),
                ips: BTreeMap::new(),
                addresses: HashMap::new(),
                total_connections: 0,
                unregistered_connections: 0,
                anon_in_flight: Arc::new(Semaphore::new(cfg.max_in_flight_per_account.max(2))),
            })),
            rooms: Rooms {
                requests: Room::new(cfg.memory_for_requests),
                answers: Room::new(cfg.memory_for_answers),
            },
        }
    }

    pub fn config(&self) -> FairUseConfig {
        self.cfg
    }

    /// Check per-IP new-connection rate, per-IP concurrency cap, and global connection cap.
    pub fn try_accept_ip(&self, ip: IpAddr) -> Result<IpConnGuard, IpAcceptError> {
        let now = Instant::now();
        let ip_key = IpBucketKey::from(ip);
        let mut inner = self.inner.lock().unwrap();

        if inner.total_connections >= self.cfg.max_total_connections {
            return Err(IpAcceptError::GlobalCapReached);
        }

        if inner.ips.len() >= MAX_IP_TRACKERS && !inner.ips.contains_key(&ip_key) {
            inner
                .ips
                .retain(|_, s| s.open_connections > 0 || !s.new_conns.is_idle_full(now));
            if inner.ips.len() >= MAX_IP_TRACKERS
                && let Some(k) = inner.ips.keys().next().copied()
            {
                inner.ips.remove(&k);
            }
        }

        let rate = u64::from(self.cfg.new_conns_per_ip_sec);
        let burst = u64::from(self.cfg.new_conns_per_ip_burst);
        let state = inner.ips.entry(ip_key).or_insert_with(|| IpState {
            new_conns: RateBucket::new(rate, burst, now),
            open_connections: 0,
            strangers: 0,
        });

        if state.open_connections >= self.cfg.max_conns_per_ip
            || state.strangers >= self.cfg.max_strangers_per_ip
        {
            return Err(IpAcceptError::IpCapReached);
        }
        if state.new_conns.try_take(1, rate, burst, now).is_err() {
            return Err(IpAcceptError::RateLimited);
        }

        state.open_connections += 1;
        state.strangers += 1;
        inner.total_connections += 1;

        Ok(IpConnGuard {
            fair: self.clone(),
            ip_key,
            stranger: true,
        })
    }

    /// Acquire an open-connection slot in each account that lists the device and has room, or one
    /// unregistered slot if the device is not yet on any space list.
    ///
    /// One account with room is enough. Nobody is asked before an account lists a device, so a full
    /// one could otherwise lock out the devices of others.
    pub fn try_acquire_account_conns(
        &self,
        accounts: &[(AccountKey, AccountOrigin)],
    ) -> Option<AccountConnGuard> {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();

        if accounts.is_empty() {
            if inner.unregistered_connections >= self.cfg.max_unregistered_connections {
                return None;
            }
            inner.unregistered_connections += 1;
            return Some(AccountConnGuard {
                fair: self.clone(),
                accounts: Vec::new(),
                unregistered: true,
            });
        }

        let mut held = Vec::new();
        for &(acct, origin) in accounts {
            let b = self.account_buckets_mut(&mut inner, acct, origin, now);
            if b.open_connections < self.max_open_connections_for(origin) {
                b.open_connections += 1;
                held.push(acct);
            }
        }

        (!held.is_empty()).then(|| AccountConnGuard {
            fair: self.clone(),
            accounts: held,
            unregistered: false,
        })
    }

    /// Take one request of an account if there is also traffic for `bytes`, or say how long that takes.
    /// The traffic itself is taken with [`FairUse::charge_account`], as the bytes come.
    pub fn try_take_request(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        bytes: u64,
    ) -> Result<(), Duration> {
        let now = Instant::now();
        let (req_rate, req_burst, byte_rate, byte_burst) = self.rates_for(origin);
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, now);
        let requests = b.requests.has(1, 0, (req_rate, req_burst), now);
        let traffic = b.bytes.has(bytes, 0, (byte_rate, byte_burst), now);
        // The longer wait of both.
        let wait = requests.err().max(traffic.err());
        match wait {
            Some(wait) => Err(wait),
            None => {
                b.requests.debit(1);
                Ok(())
            }
        }
    }

    /// Wait for that. Who waits first is first, so one device with many calls does not keep the
    /// others waiting.
    pub async fn take_request(&self, account: AccountKey, origin: AccountOrigin, bytes: u64) {
        let turn = self.turn(account, origin, |b| &b.call_turn);
        let _turn = turn.lock().await;
        while let Err(wait) = self.try_take_request(account, origin, bytes) {
            tokio::time::sleep(wait).await;
        }
    }

    /// Take traffic of an account for what has come, or for what nobody has asked about before it was
    /// known. There may not be enough. Then everything else waits until it is paid.
    pub fn charge_account(&self, account: AccountKey, origin: AccountOrigin, bytes: u64) {
        let now = Instant::now();
        let (_, _, rate, burst) = self.rates_for(origin);
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, now);
        b.bytes.refill(rate, burst, now);
        b.bytes.debit(bytes);
    }

    /// Take the traffic for so many bytes of contents that the server sends, if nobody else waits for
    /// it and there is enough. Otherwise, [`FairUse::take_traffic`] waits.
    pub fn try_take_traffic(&self, account: AccountKey, origin: AccountOrigin, bytes: u64) -> bool {
        if bytes == 0 {
            return true;
        }
        let turn = self.turn(account, origin, |b| &b.traffic_turn);
        let Ok(_turn) = turn.try_lock() else {
            return false;
        };
        bytes <= self.most_at_once(origin) && self.take_part(account, origin, bytes).is_ok()
    }

    /// Wait until the account has traffic for so many bytes of contents, and take it.
    ///
    /// Who waits first is first. So all devices of a busy team get their news equally late.
    pub async fn take_traffic(&self, account: AccountKey, origin: AccountOrigin, bytes: u64) {
        let turn = self.turn(account, origin, |b| &b.traffic_turn);
        let _turn = turn.lock().await;
        let mut left = bytes;
        while left > 0 {
            let part = left.min(self.most_at_once(origin));
            match self.take_part(account, origin, part) {
                Ok(()) => left -= part,
                Err(wait) => tokio::time::sleep(wait).await,
            }
        }
    }

    fn turn(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        which: fn(&AccountBuckets) -> &Arc<TurnMutex<()>>,
    ) -> Arc<TurnMutex<()>> {
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, Instant::now());
        Arc::clone(which(b))
    }

    /// A quarter stays for calls. Otherwise what the server sends would take all of it, and the
    /// devices could not bring anything new.
    fn most_at_once(&self, origin: AccountOrigin) -> u64 {
        let (_, _, _, burst) = self.rates_for(origin);
        (burst - burst / 4).max(1)
    }

    fn take_part(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        bytes: u64,
    ) -> Result<(), Duration> {
        let now = Instant::now();
        let (_, _, rate, burst) = self.rates_for(origin);
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, now);
        b.bytes.has(bytes, burst / 4, (rate, burst), now)?;
        b.bytes.debit(bytes);
        Ok(())
    }

    /// Take one request that belongs to no account (this protects against guessing tags, and against
    /// floods of `Register` and `CreateAccount`), if there is also traffic for `bytes`.
    pub fn try_take_anon_request(&self, ip: IpAddr, bytes: u64) -> Result<(), Duration> {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        let [requests, traffic] = self.anon_rates();
        let b = self.address_buckets_mut(&mut inner, ip, now);
        let wait = (b.requests.has(1, 0, requests, now).err())
            .max(b.bytes.has(bytes, 0, traffic, now).err());
        match wait {
            Some(wait) => Err(wait),
            None => {
                b.requests.debit(1);
                Ok(())
            }
        }
    }

    /// Take traffic of an address for what has come and belongs to no account. Returns how long it
    /// takes until that is paid.
    pub fn charge_address(&self, ip: IpAddr, bytes: u64) -> Duration {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        let [_, traffic] = self.anon_rates();
        let b = self.address_buckets_mut(&mut inner, ip, now);
        b.bytes.refill(traffic.0, traffic.1, now);
        b.bytes.debit(bytes);
        b.bytes.has(0, 0, traffic, now).err().unwrap_or_default()
    }

    /// Rate and burst of the requests and of the bytes that belong to no account.
    fn anon_rates(&self) -> [(u64, u64); 2] {
        let rate = u64::from(self.cfg.open_requests_per_sec.clamp(5, 50));
        let burst = u64::from(self.cfg.open_requests_burst.clamp(5, 30));
        [
            (rate, burst),
            (self.cfg.open_bytes_per_sec, self.cfg.open_bytes_burst),
        ]
    }

    fn address_buckets_mut<'a>(
        &self,
        inner: &'a mut FairUseInner,
        ip: IpAddr,
        now: Instant,
    ) -> &'a mut AddressBuckets {
        let key = IpBucketKey::from(ip);
        if inner.addresses.len() >= MAX_IP_TRACKERS && !inner.addresses.contains_key(&key) {
            (inner.addresses)
                .retain(|_, b| !b.requests.is_idle_full(now) || !b.bytes.is_idle_full(now));
        }
        let [requests, bytes] = self.anon_rates();
        inner
            .addresses
            .entry(key)
            .or_insert_with(|| AddressBuckets {
                requests: RateBucket::new(requests.0, requests.1, now),
                bytes: RateBucket::new(bytes.0, bytes.1, now),
            })
    }

    /// Acquire a per-account in-flight writer permit so no single account can saturate the writer
    /// queue ahead of other accounts.
    pub async fn acquire_in_flight(
        &self,
        account: Option<(AccountKey, AccountOrigin)>,
    ) -> OwnedSemaphorePermit {
        let sem = {
            let now = Instant::now();
            let mut inner = self.inner.lock().unwrap();
            match account {
                Some((acct, origin)) => Arc::clone(
                    &self
                        .account_buckets_mut(&mut inner, acct, origin, now)
                        .in_flight,
                ),
                None => Arc::clone(&inner.anon_in_flight),
            }
        };
        sem.acquire_owned()
            .await
            .expect("fair-use semaphore is never closed")
    }

    /// Memory for the requests and answers of an account.
    pub fn rooms_of(&self, account: AccountKey, origin: AccountOrigin) -> Rooms {
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, Instant::now());
        b.rooms.clone()
    }

    /// Remove per-account state after `RemoveAccount`.
    pub fn remove_account(&self, account: AccountKey) {
        let mut inner = self.inner.lock().unwrap();
        inner.accounts.remove(&account);
    }

    /// Current total open connections across the server.
    pub fn total_open_connections(&self) -> u32 {
        self.inner.lock().unwrap().total_connections
    }

    fn rates_for(&self, origin: AccountOrigin) -> (u64, u64, u64, u64) {
        match origin {
            AccountOrigin::Admin => (
                u64::from(self.cfg.requests_per_sec),
                u64::from(self.cfg.requests_burst),
                self.cfg.bytes_per_sec,
                self.cfg.bytes_burst,
            ),
            AccountOrigin::OpenRegistration => (
                u64::from(self.cfg.open_requests_per_sec),
                u64::from(self.cfg.open_requests_burst),
                self.cfg.open_bytes_per_sec,
                self.cfg.open_bytes_burst,
            ),
        }
    }

    fn max_open_connections_for(&self, origin: AccountOrigin) -> u32 {
        match origin {
            AccountOrigin::Admin => self.cfg.max_open_connections,
            AccountOrigin::OpenRegistration => self.cfg.open_max_open_connections,
        }
    }

    fn account_buckets_mut<'a>(
        &self,
        inner: &'a mut FairUseInner,
        account: AccountKey,
        origin: AccountOrigin,
        now: Instant,
    ) -> &'a mut AccountBuckets {
        let (req_rate, req_burst, byte_rate, byte_burst) = self.rates_for(origin);
        let max_in_flight = self.cfg.max_in_flight_per_account;
        let share = match origin {
            AccountOrigin::Admin => 4,
            AccountOrigin::OpenRegistration => 16,
        };
        inner
            .accounts
            .entry(account)
            .or_insert_with(|| AccountBuckets {
                requests: RateBucket::new(req_rate, req_burst, now),
                bytes: RateBucket::new(byte_rate, byte_burst, now),
                open_connections: 0,
                in_flight: Arc::new(Semaphore::new(max_in_flight)),
                rooms: Rooms {
                    requests: Room::new(self.cfg.memory_for_requests / share),
                    answers: Room::new(self.cfg.memory_for_answers / share),
                },
                traffic_turn: Arc::default(),
                call_turn: Arc::default(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn account_buckets_isolate_two_accounts() {
        let cfg = FairUseConfig {
            requests_per_sec: 10,
            requests_burst: 5,
            bytes_per_sec: 1_000,
            bytes_burst: 1_000,
            max_open_connections: 2,
            ..FairUseConfig::default()
        };
        let fair = FairUse::new(cfg);
        let a = AccountKey([1; 32]);
        let b = AccountKey([2; 32]);

        // Account A exhausts its open-connection cap (2).
        let g1 = fair
            .try_acquire_account_conns(&[(a, AccountOrigin::Admin)])
            .unwrap();
        let g2 = fair
            .try_acquire_account_conns(&[(a, AccountOrigin::Admin)])
            .unwrap();
        assert!(
            fair.try_acquire_account_conns(&[(a, AccountOrigin::Admin)])
                .is_none()
        );
        // Account B is unaffected!
        let _gb = fair
            .try_acquire_account_conns(&[(b, AccountOrigin::Admin)])
            .unwrap();
        drop(g1);
        drop(g2);
        // After dropping, Account A can connect again.
        let _g3 = fair
            .try_acquire_account_conns(&[(a, AccountOrigin::Admin)])
            .unwrap();

        // Account A exhausts its request burst (5).
        for _ in 0..5 {
            assert!(fair.try_take_request(a, AccountOrigin::Admin, 10).is_ok());
        }
        assert!(fair.try_take_request(a, AccountOrigin::Admin, 10).is_err());
        // Account B still has its full request and byte burst!
        assert!(fair.try_take_request(b, AccountOrigin::Admin, 500).is_ok());
    }

    #[test]
    fn a_full_account_does_not_lock_out_the_devices_of_others() {
        const ADMIN: AccountOrigin = AccountOrigin::Admin;
        let fair = FairUse::new(FairUseConfig {
            max_open_connections: 2,
            ..FairUseConfig::default()
        });
        let [full, team] = [1, 2].map(|n| (AccountKey([n; 32]), ADMIN));
        let take = |accounts: &[_]| fair.try_acquire_account_conns(accounts);
        let first = take(&[full]).unwrap();
        let _second = take(&[full]).unwrap();
        assert!(take(&[full]).is_none());
        // A device of both accounts counts only where there is room.
        let both = take(&[full, team]).unwrap();
        let _last = take(&[team, full]).unwrap();
        assert!(take(&[full, team]).is_none());
        drop(both);
        assert!(take(&[full]).is_none());
        drop((first, take(&[team]).unwrap()));
        assert!(take(&[full]).is_some() && take(&[team]).is_some());
    }

    #[tokio::test]
    async fn news_wait_in_turn_and_leave_traffic_for_calls() {
        const ADMIN: AccountOrigin = AccountOrigin::Admin;
        let cfg = FairUseConfig {
            bytes_per_sec: 100_000,
            bytes_burst: 40_000,
            ..FairUseConfig::default()
        };
        let fair = FairUse::new(cfg);
        let (a, b) = (AccountKey([1; 32]), AccountKey([2; 32]));
        let begin = Instant::now();
        assert!(fair.try_take_traffic(a, ADMIN, 30_000));
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut waiting = tokio::task::JoinSet::new();
        for n in 0..10 {
            let (fair, order) = (fair.clone(), Arc::clone(&order));
            waiting.spawn(async move {
                fair.take_traffic(a, ADMIN, 2_000).await;
                order.lock().unwrap().push(n);
            });
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        // Nobody gets ahead of them, but nothing to pay for has nothing to wait for.
        assert!(!fair.try_take_traffic(a, ADMIN, 1));
        assert!(fair.try_take_traffic(a, ADMIN, 0));
        // Calls are still served, and so is another account.
        assert!(fair.try_take_request(a, ADMIN, 5_000).is_ok());
        fair.charge_account(a, ADMIN, 5_000);
        assert!(fair.try_take_traffic(b, ADMIN, 30_000));
        while waiting.join_next().await.is_some() {}
        assert_eq!(*order.lock().unwrap(), (0..10).collect::<Vec<_>>());
        // 20,000 bytes of news and 5,000 of the call.
        assert!(begin.elapsed() >= Duration::from_millis(250));
        // More than there can ever be at once. It costs all of it.
        let begin = Instant::now();
        fair.take_traffic(a, ADMIN, 90_000).await;
        assert!(begin.elapsed() >= Duration::from_millis(600));
    }

    #[test]
    fn what_was_not_there_is_paid_later() {
        const ADMIN: AccountOrigin = AccountOrigin::Admin;
        let fair = FairUse::new(FairUseConfig {
            bytes_per_sec: 1_000,
            bytes_burst: 2_000,
            open_bytes_per_sec: 1_000,
            open_bytes_burst: 2_000,
            ..FairUseConfig::default()
        });
        let about = |wait: Duration, secs: u64| {
            let secs = Duration::from_secs(secs);
            assert!(
                wait <= secs && wait + Duration::from_millis(500) > secs,
                "{wait:?}"
            );
        };
        let account = AccountKey([1; 32]);
        // Larger than everything that can be there.
        assert!(fair.try_take_request(account, ADMIN, 9_000).is_ok());
        fair.charge_account(account, ADMIN, 9_000);
        about(fair.try_take_request(account, ADMIN, 0).unwrap_err(), 7);
        assert!(!fair.try_take_traffic(account, ADMIN, 1));

        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert!(fair.try_take_anon_request(ip, 9_000).is_ok());
        assert_eq!(fair.charge_address(ip, 1_500), Duration::ZERO);
        about(fair.charge_address(ip, 4_500), 4);
        about(fair.try_take_anon_request(ip, 1_000).unwrap_err(), 5);
    }

    #[test]
    fn ip_bucket_caps_new_and_concurrent_connections() {
        let cfg = FairUseConfig {
            new_conns_per_ip_sec: 5,
            new_conns_per_ip_burst: 3,
            max_conns_per_ip: 2,
            ..FairUseConfig::default()
        };
        let fair = FairUse::new(cfg);
        let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10));
        let g1 = fair.try_accept_ip(ip).unwrap();
        let g2 = fair.try_accept_ip(ip).unwrap();
        assert!(matches!(
            fair.try_accept_ip(ip),
            Err(IpAcceptError::IpCapReached)
        ));
        drop(g1);
        let _g3 = fair.try_accept_ip(ip).unwrap();
        drop(g2);
        assert!(matches!(
            fair.try_accept_ip(ip),
            Err(IpAcceptError::RateLimited)
        ));
    }

    #[test]
    fn strangers_cannot_take_the_connections_of_a_team_behind_the_same_router() {
        let cfg = FairUseConfig {
            max_conns_per_ip: 4,
            max_strangers_per_ip: 2,
            ..FairUseConfig::default()
        };
        let fair = FairUse::new(cfg);
        let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10));
        let mut team = Vec::new();
        for _ in 0..2 {
            let mut device = fair.try_accept_ip(ip).unwrap();
            device.registered();
            device.registered();
            team.push(device);
        }
        let stranger = fair.try_accept_ip(ip).unwrap();
        let _second = fair.try_accept_ip(ip).unwrap();
        // The limit of the address is reached.
        assert!(fair.try_accept_ip(ip).is_err());
        // A device leaves, but its place is not for a third stranger.
        team.pop();
        assert!(matches!(
            fair.try_accept_ip(ip),
            Err(IpAcceptError::IpCapReached)
        ));
        drop(stranger);
        fair.try_accept_ip(ip).unwrap().registered();
    }
}
