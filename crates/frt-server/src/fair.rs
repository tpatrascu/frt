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
    scaled_tokens: u128,
    rate_per_sec: u64,
    burst: u64,
    last: Instant,
}

const NS_PER_SEC: u128 = 1_000_000_000;

impl RateBucket {
    fn new(rate_per_sec: u64, burst: u64, now: Instant) -> Self {
        let cap = u128::from(burst.max(1)) * NS_PER_SEC;
        Self {
            scaled_tokens: cap,
            rate_per_sec: rate_per_sec.max(1),
            burst: burst.max(1),
            last: now,
        }
    }

    fn capacity(&self) -> u128 {
        u128::from(self.burst) * NS_PER_SEC
    }

    fn refill(&mut self, rate_per_sec: u64, burst: u64, now: Instant) {
        self.rate_per_sec = rate_per_sec.max(1);
        self.burst = burst.max(1);
        let cap = self.capacity();
        if self.scaled_tokens > cap {
            self.scaled_tokens = cap;
        }
        if now > self.last {
            let elapsed_ns = now.duration_since(self.last).as_nanos();
            let added = elapsed_ns.saturating_mul(u128::from(self.rate_per_sec));
            self.scaled_tokens = self.scaled_tokens.saturating_add(added).min(cap);
            self.last = now;
        }
    }

    /// Try to consume `amount` immediately; returns `Ok(())` or `Err(wait_duration)`.
    fn try_take(
        &mut self,
        amount: u64,
        rate_per_sec: u64,
        burst: u64,
        now: Instant,
    ) -> Result<(), Duration> {
        self.refill(rate_per_sec, burst, now);
        // Clamp a single huge piece to `burst` so one legitimate 4.5 MB piece is never permanently
        // impossible when `burst >= piece`, while still draining the bucket to zero.
        let effective = amount.min(self.burst);
        let cost = u128::from(effective).saturating_mul(NS_PER_SEC);
        if self.scaled_tokens >= cost {
            self.scaled_tokens -= cost;
            Ok(())
        } else {
            let deficit = cost - self.scaled_tokens;
            let wait_ns = deficit.div_ceil(u128::from(self.rate_per_sec));
            let wait_ms = (wait_ns.min(u128::from(u64::MAX)) as u64).div_ceil(1_000_000);
            Err(Duration::from_millis(wait_ms.max(1)))
        }
    }

    /// Consume `amount` only if at least `leave` stays, and say how long that takes otherwise.
    fn try_take_leaving(
        &mut self,
        amount: u64,
        leave: u64,
        rate_per_sec: u64,
        burst: u64,
        now: Instant,
    ) -> Result<(), Duration> {
        self.refill(rate_per_sec, burst, now);
        let scale = |n: u64| u128::from(n).saturating_mul(NS_PER_SEC);
        // With a very small limit, a message could otherwise wait forever.
        let amount = amount.min(self.burst.saturating_sub(leave));
        let needed = scale(amount).saturating_add(scale(leave));
        if self.scaled_tokens < needed {
            let wait_ns = (needed - self.scaled_tokens).div_ceil(u128::from(self.rate_per_sec));
            let wait_ms = (wait_ns.min(u128::from(u64::MAX)) as u64).div_ceil(1_000_000);
            return Err(Duration::from_millis(wait_ms.max(1)));
        }
        self.scaled_tokens -= scale(amount);
        Ok(())
    }

    /// Consume `amount` post-hoc (e.g. outbound response bytes), clamping at 0 without failing.
    fn debit_saturating(&mut self, amount: u64, rate_per_sec: u64, burst: u64, now: Instant) {
        self.refill(rate_per_sec, burst, now);
        let cost = u128::from(amount).saturating_mul(NS_PER_SEC);
        self.scaled_tokens = self.scaled_tokens.saturating_sub(cost);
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
    /// Whoever holds it is the next one that gets traffic for its news.
    news_turn: Arc<TurnMutex<()>>,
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
    anon_requests: HashMap<IpBucketKey, RateBucket>,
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
                anon_requests: HashMap::new(),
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

    /// Check and consume an account's request bucket + inbound traffic byte bucket.
    ///
    /// Returns `Ok(())` immediately if allowed, or `Err(wait)` indicating how long the caller
    /// should wait (or reject as `RateLimited`) before this account has tokens again.
    pub fn try_take_account_request(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        inbound_bytes: u64,
    ) -> Result<(), Duration> {
        let now = Instant::now();
        let (req_rate, req_burst, byte_rate, byte_burst) = self.rates_for(origin);
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, now);

        // Check both buckets before mutating either so failed attempts don't drain the other.
        let mut req_copy = b.requests.clone();
        let mut byte_copy = b.bytes.clone();
        let req_res = req_copy.try_take(1, req_rate, req_burst, now);
        let byte_res = if inbound_bytes > 0 {
            byte_copy.try_take(inbound_bytes, byte_rate, byte_burst, now)
        } else {
            Ok(())
        };

        match (req_res, byte_res) {
            (Ok(()), Ok(())) => {
                b.requests = req_copy;
                b.bytes = byte_copy;
                Ok(())
            }
            (Err(w1), Err(w2)) => Err(w1.max(w2)),
            (Err(w), Ok(())) | (Ok(()), Err(w)) => Err(w),
        }
    }

    /// Debit outbound traffic bytes (e.g. `Get` response payload) against an account's traffic
    /// bucket so heavy readers are also rate-limited by their traffic share.
    pub fn debit_account_outbound_bytes(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        outbound_bytes: u64,
    ) {
        if outbound_bytes == 0 {
            return;
        }
        let now = Instant::now();
        let (_, _, byte_rate, byte_burst) = self.rates_for(origin);
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, now);
        b.bytes
            .debit_saturating(outbound_bytes, byte_rate, byte_burst, now);
    }

    /// Take the traffic for news with so many bytes of contents, if nobody else waits for it and
    /// there is enough. Otherwise, [`FairUse::take_news_bytes`] waits.
    pub fn try_take_news_bytes(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        bytes: usize,
    ) -> bool {
        if bytes == 0 {
            return true;
        }
        let turn = self.news_turn(account, origin);
        let Ok(_turn) = turn.try_lock() else {
            return false;
        };
        self.news_bytes(account, origin, bytes).is_ok()
    }

    /// Wait until the account has traffic for news with so many bytes of contents, and take it.
    ///
    /// Who waits first is first. So all devices of a busy team get their news equally late.
    pub async fn take_news_bytes(&self, account: AccountKey, origin: AccountOrigin, bytes: usize) {
        let turn = self.news_turn(account, origin);
        let _turn = turn.lock().await;
        while let Err(wait) = self.news_bytes(account, origin, bytes) {
            tokio::time::sleep(wait).await;
        }
    }

    fn news_turn(&self, account: AccountKey, origin: AccountOrigin) -> Arc<TurnMutex<()>> {
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, Instant::now());
        Arc::clone(&b.news_turn)
    }

    /// A quarter stays for calls. Otherwise the news would take all of it, and the devices could
    /// not bring anything new.
    fn news_bytes(
        &self,
        account: AccountKey,
        origin: AccountOrigin,
        bytes: usize,
    ) -> Result<(), Duration> {
        let now = Instant::now();
        let (_, _, byte_rate, byte_burst) = self.rates_for(origin);
        let mut inner = self.inner.lock().unwrap();
        let b = self.account_buckets_mut(&mut inner, account, origin, now);
        b.bytes
            .try_take_leaving(bytes as u64, byte_burst / 4, byte_rate, byte_burst, now)
    }

    /// Check anonymous/unregistered request rate per IP (protects against tag guessing or
    /// unauthenticated `Register`/`CreateAccount` floods).
    pub fn try_take_anon_request(&self, ip: IpAddr) -> Result<(), Duration> {
        let now = Instant::now();
        let ip_key = IpBucketKey::from(ip);
        let rate = u64::from(self.cfg.open_requests_per_sec.clamp(5, 50));
        let burst = u64::from(self.cfg.open_requests_burst.clamp(5, 30));
        let mut inner = self.inner.lock().unwrap();
        if inner.anon_requests.len() >= MAX_IP_TRACKERS
            && !inner.anon_requests.contains_key(&ip_key)
        {
            inner.anon_requests.retain(|_, b| !b.is_idle_full(now));
        }
        let b = inner
            .anon_requests
            .entry(ip_key)
            .or_insert_with(|| RateBucket::new(rate, burst, now));
        b.try_take(1, rate, burst, now)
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
                news_turn: Arc::default(),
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
            assert!(
                fair.try_take_account_request(a, AccountOrigin::Admin, 10)
                    .is_ok()
            );
        }
        assert!(
            fair.try_take_account_request(a, AccountOrigin::Admin, 10)
                .is_err()
        );
        // Account B still has its full request and byte burst!
        assert!(
            fair.try_take_account_request(b, AccountOrigin::Admin, 500)
                .is_ok()
        );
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
        assert!(fair.try_take_news_bytes(a, ADMIN, 30_000));
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut waiting = tokio::task::JoinSet::new();
        for n in 0..10 {
            let (fair, order) = (fair.clone(), Arc::clone(&order));
            waiting.spawn(async move {
                fair.take_news_bytes(a, ADMIN, 2_000).await;
                order.lock().unwrap().push(n);
            });
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        // Nobody gets ahead of them, but nothing to pay for has nothing to wait for.
        assert!(!fair.try_take_news_bytes(a, ADMIN, 1));
        assert!(fair.try_take_news_bytes(a, ADMIN, 0));
        // Calls are still served, and so is another account.
        assert!(fair.try_take_account_request(a, ADMIN, 5_000).is_ok());
        assert!(fair.try_take_news_bytes(b, ADMIN, 30_000));
        while waiting.join_next().await.is_some() {}
        assert_eq!(*order.lock().unwrap(), (0..10).collect::<Vec<_>>());
        // 20,000 bytes of news and 5,000 of the call.
        assert!(begin.elapsed() >= Duration::from_millis(250));
        // More than there can ever be.
        let all = fair.take_news_bytes(a, ADMIN, 1_000_000);
        tokio::time::timeout(Duration::from_secs(10), all)
            .await
            .unwrap();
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
