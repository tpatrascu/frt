//! Per-device flood protection and fair scheduling.
//!
//! A compromised active device can try to flood the home or peers with rapid envelopes, oversized
//! messages, or huge backlogs. Each active device gets its own independent token buckets (for
//! messages, envelopes, and bytes) and in-flight byte cap; excess traffic from a flooding device
//! is dropped cleanly without stopping the space or starving honest devices.
//!
//! Time is supplied explicitly in milliseconds (`now_ms`) so simulations are 100% deterministic.

use std::collections::{BTreeMap, VecDeque};

use crate::crypto::DeviceKey;
use crate::message::MESSAGE_LIMIT;

/// Limits enforced per remote device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FloodConfig {
    /// Sustained wire messages allowed per device per second.
    pub messages_per_sec: u32,
    /// Burst capacity of wire messages per device.
    pub message_burst: u32,
    /// Sustained envelopes allowed per device per second.
    pub envelopes_per_sec: u32,
    /// Burst capacity of envelopes per device.
    pub envelope_burst: u32,
    /// Sustained wire bytes allowed per device per second.
    pub bytes_per_sec: u64,
    /// Burst capacity of wire bytes per device.
    pub byte_burst: u64,
    /// Maximum unconfirmed bytes queued in flight for one device.
    pub max_in_flight_bytes: usize,
    /// Maximum changes accepted from one device in a single exchange round (`Changes` message).
    pub max_changes_per_round: usize,
}

impl Default for FloodConfig {
    fn default() -> Self {
        Self {
            messages_per_sec: 64,
            message_burst: 128,
            envelopes_per_sec: 32,
            envelope_burst: 64,
            bytes_per_sec: 4 * 1024 * 1024,
            byte_burst: 32 * 1024 * 1024,
            max_in_flight_bytes: 16 * 1024 * 1024,
            max_changes_per_round: MESSAGE_LIMIT.count,
        }
    }
}

/// Outcome of checking a device's quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloodDecision {
    Allow,
    Drop(FloodReason),
}

/// Why a message or item from a device was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloodReason {
    MessageRate,
    EnvelopeRate,
    ByteRate,
    TooManyChangesInRound,
    InFlightBytesExceeded,
}

/// Cumulative counters for one remote device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceFloodStats {
    pub allowed_messages: u64,
    pub dropped_messages: u64,
    pub allowed_bytes: u64,
    pub dropped_bytes: u64,
}

/// Integer fixed-point token bucket (units scaled by 1,000 for millisecond precision).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bucket {
    /// Available tokens * 1,000.
    milli_tokens: u128,
    /// Capacity * 1,000.
    capacity: u128,
    /// Refill rate in tokens per second (equals milli-tokens per millisecond).
    rate_per_sec: u128,
    last_ms: u64,
}

impl Bucket {
    fn new(burst: u64, rate_per_sec: u64, now_ms: u64) -> Self {
        let capacity = u128::from(burst) * 1_000;
        Self {
            milli_tokens: capacity,
            capacity,
            rate_per_sec: u128::from(rate_per_sec),
            last_ms: now_ms,
        }
    }

    fn refill(&mut self, now_ms: u64) {
        if now_ms > self.last_ms {
            let elapsed = u128::from(now_ms - self.last_ms);
            let added = elapsed.saturating_mul(self.rate_per_sec);
            self.milli_tokens = self.milli_tokens.saturating_add(added).min(self.capacity);
            self.last_ms = now_ms;
        }
    }

    fn can_take(&mut self, amount: u64, now_ms: u64) -> bool {
        self.refill(now_ms);
        let cost = u128::from(amount).saturating_mul(1_000);
        self.milli_tokens >= cost
    }

    fn take(&mut self, amount: u64, now_ms: u64) {
        self.refill(now_ms);
        let cost = u128::from(amount).saturating_mul(1_000);
        self.milli_tokens = self.milli_tokens.saturating_sub(cost);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceState {
    messages: Bucket,
    envelopes: Bucket,
    bytes: Bucket,
    in_flight_bytes: usize,
    stats: DeviceFloodStats,
}

impl DeviceState {
    fn new(cfg: FloodConfig, now_ms: u64) -> Self {
        Self {
            messages: Bucket::new(
                u64::from(cfg.message_burst),
                u64::from(cfg.messages_per_sec),
                now_ms,
            ),
            envelopes: Bucket::new(
                u64::from(cfg.envelope_burst),
                u64::from(cfg.envelopes_per_sec),
                now_ms,
            ),
            bytes: Bucket::new(cfg.byte_burst, cfg.bytes_per_sec, now_ms),
            in_flight_bytes: 0,
            stats: DeviceFloodStats::default(),
        }
    }
}

/// Per-device flood guard attached to a [`Session`](crate::exchange::Session).
#[derive(Debug, Clone)]
pub struct FloodGuard {
    config: FloodConfig,
    now_ms: u64,
    devices: BTreeMap<DeviceKey, DeviceState>,
}

impl Default for FloodGuard {
    fn default() -> Self {
        Self::new(FloodConfig::default())
    }
}

impl FloodGuard {
    pub fn new(config: FloodConfig) -> Self {
        Self {
            config,
            now_ms: 0,
            devices: BTreeMap::new(),
        }
    }

    pub fn config(&self) -> FloodConfig {
        self.config
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = now_ms.max(self.now_ms);
    }

    pub fn advance_ms(&mut self, delta_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
    }

    /// Remove tracking state for a device (e.g. after it has been revoked).
    pub fn forget(&mut self, device: DeviceKey) {
        self.devices.remove(&device);
    }

    /// Inspect cumulative statistics for a remote device.
    pub fn stats(&self, device: DeviceKey) -> DeviceFloodStats {
        self.devices
            .get(&device)
            .map(|d| d.stats)
            .unwrap_or_default()
    }

    /// Check and consume quotas for one authenticated incoming wire message from `device`.
    ///
    /// Call this ONLY after verifying the message's Ed25519 signature and confirming `device` is
    /// an active member device, so an attacker cannot drain an honest device's quota with forged
    /// packets.
    pub fn check_message(
        &mut self,
        device: DeviceKey,
        wire_bytes: usize,
        envelopes: usize,
        changes: usize,
    ) -> FloodDecision {
        let now_ms = self.now_ms;
        let cfg = self.config;
        let state = self
            .devices
            .entry(device)
            .or_insert_with(|| DeviceState::new(cfg, now_ms));

        if changes > cfg.max_changes_per_round {
            state.stats.dropped_messages += 1;
            state.stats.dropped_bytes += wire_bytes as u64;
            return FloodDecision::Drop(FloodReason::TooManyChangesInRound);
        }
        if !state.messages.can_take(1, now_ms) {
            state.stats.dropped_messages += 1;
            state.stats.dropped_bytes += wire_bytes as u64;
            return FloodDecision::Drop(FloodReason::MessageRate);
        }
        if envelopes > 0 && !state.envelopes.can_take(envelopes as u64, now_ms) {
            state.stats.dropped_messages += 1;
            state.stats.dropped_bytes += wire_bytes as u64;
            return FloodDecision::Drop(FloodReason::EnvelopeRate);
        }
        let byte_cost = (wire_bytes as u64).min(cfg.byte_burst);
        if wire_bytes as u64 > cfg.byte_burst && !state.bytes.can_take(cfg.byte_burst, now_ms)
            || !state.bytes.can_take(byte_cost, now_ms)
        {
            state.stats.dropped_messages += 1;
            state.stats.dropped_bytes += wire_bytes as u64;
            return FloodDecision::Drop(FloodReason::ByteRate);
        }

        // All buckets permit this message: debit atomically.
        state.messages.take(1, now_ms);
        if envelopes > 0 {
            state.envelopes.take(envelopes as u64, now_ms);
        }
        state.bytes.take(byte_cost, now_ms);
        state.stats.allowed_messages += 1;
        state.stats.allowed_bytes += wire_bytes as u64;
        FloodDecision::Allow
    }

    /// Check and consume the share of the author of changes that somebody else has brought. Call this
    /// only for changes that are new here and have its signature, or others could use it up by
    /// repeating them.
    pub fn check_author(
        &mut self,
        author: DeviceKey,
        bytes: usize,
        envelopes: usize,
    ) -> FloodDecision {
        let (now_ms, cfg) = (self.now_ms, self.config);
        let state = self
            .devices
            .entry(author)
            .or_insert_with(|| DeviceState::new(cfg, now_ms));
        let cost = (bytes as u64).min(cfg.byte_burst);
        let reason = if !state.envelopes.can_take(envelopes as u64, now_ms) {
            FloodReason::EnvelopeRate
        } else if !state.bytes.can_take(cost, now_ms) {
            FloodReason::ByteRate
        } else {
            state.envelopes.take(envelopes as u64, now_ms);
            state.bytes.take(cost, now_ms);
            return FloodDecision::Allow;
        };
        state.stats.dropped_bytes += bytes as u64;
        FloodDecision::Drop(reason)
    }

    /// Reserve unconfirmed in-flight bytes for `device`. Returns `Drop(InFlightBytesExceeded)` if
    /// adding `bytes` would exceed `max_in_flight_bytes` (unless currently at 0 so a single valid
    /// change always fits).
    pub fn reserve_in_flight(&mut self, device: DeviceKey, bytes: usize) -> FloodDecision {
        let now_ms = self.now_ms;
        let cfg = self.config;
        let state = self
            .devices
            .entry(device)
            .or_insert_with(|| DeviceState::new(cfg, now_ms));
        if state.in_flight_bytes > 0
            && state.in_flight_bytes.saturating_add(bytes) > cfg.max_in_flight_bytes
        {
            state.stats.dropped_messages += 1;
            state.stats.dropped_bytes += bytes as u64;
            return FloodDecision::Drop(FloodReason::InFlightBytesExceeded);
        }
        state.in_flight_bytes = state.in_flight_bytes.saturating_add(bytes);
        FloodDecision::Allow
    }

    /// Release confirmed or dropped in-flight bytes for `device`.
    pub fn release_in_flight(&mut self, device: DeviceKey, bytes: usize) {
        if let Some(state) = self.devices.get_mut(&device) {
            state.in_flight_bytes = state.in_flight_bytes.saturating_sub(bytes);
        }
    }

    pub fn in_flight_bytes(&self, device: DeviceKey) -> usize {
        self.devices
            .get(&device)
            .map(|d| d.in_flight_bytes)
            .unwrap_or(0)
    }
}

/// Fair round-robin queue across devices with a per-device byte cap.
///
/// Guarantees that a flooding device with a deep backlog never starves honest devices waiting to
/// have their changes ordered or relayed.
#[derive(Debug, Clone)]
pub struct FairQueue<T> {
    max_bytes_per_device: usize,
    queues: BTreeMap<DeviceKey, VecDeque<(T, usize)>>,
    bytes: BTreeMap<DeviceKey, usize>,
    order: VecDeque<DeviceKey>,
}

impl<T> FairQueue<T> {
    pub fn new(max_bytes_per_device: usize) -> Self {
        Self {
            max_bytes_per_device,
            queues: BTreeMap::new(),
            bytes: BTreeMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Enqueue `item` of size `item_bytes` for `device`. Returns `Err(item)` if `device` would
    /// exceed `max_bytes_per_device` (when it already has queued items).
    pub fn push(&mut self, device: DeviceKey, item: T, item_bytes: usize) -> Result<(), T> {
        let used = self.bytes.get(&device).copied().unwrap_or(0);
        if used > 0 && used.saturating_add(item_bytes) > self.max_bytes_per_device {
            return Err(item);
        }
        let q = self.queues.entry(device).or_default();
        if q.is_empty() {
            self.order.push_back(device);
        }
        q.push_back((item, item_bytes));
        self.bytes.insert(device, used.saturating_add(item_bytes));
        Ok(())
    }

    /// Pop the next item in strict round-robin order across devices with pending items.
    pub fn pop_next(&mut self) -> Option<(DeviceKey, T)> {
        while let Some(device) = self.order.pop_front() {
            let Some(q) = self.queues.get_mut(&device) else {
                continue;
            };
            if let Some((item, item_bytes)) = q.pop_front() {
                if let Some(used) = self.bytes.get_mut(&device) {
                    *used = used.saturating_sub(item_bytes);
                }
                if !q.is_empty() {
                    self.order.push_back(device);
                } else {
                    self.queues.remove(&device);
                    self.bytes.remove(&device);
                }
                return Some((device, item));
            }
        }
        None
    }

    pub fn is_empty(&self) -> bool {
        self.queues.is_empty()
    }

    pub fn len(&self) -> usize {
        self.queues.values().map(VecDeque::len).sum()
    }

    pub fn queued_bytes(&self, device: DeviceKey) -> usize {
        self.bytes.get(&device).copied().unwrap_or(0)
    }

    pub fn drop_device(&mut self, device: DeviceKey) {
        self.queues.remove(&device);
        self.bytes.remove(&device);
        self.order.retain(|d| *d != device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_buckets_limit_flooder_without_affecting_honest_device() {
        let cfg = FloodConfig {
            messages_per_sec: 10,
            message_burst: 5,
            envelopes_per_sec: 4,
            envelope_burst: 3,
            bytes_per_sec: 1_000,
            byte_burst: 2_000,
            max_in_flight_bytes: 1_500,
            max_changes_per_round: 10,
        };
        let mut guard = FloodGuard::new(cfg);
        let flooder = DeviceKey::from_u64_id(1);
        let honest = DeviceKey::from_u64_id(2);

        // Flooder burns its envelope burst of 3 immediately.
        for _ in 0..3 {
            assert_eq!(
                guard.check_message(flooder, 100, 1, 1),
                FloodDecision::Allow
            );
        }
        assert_eq!(
            guard.check_message(flooder, 100, 1, 1),
            FloodDecision::Drop(FloodReason::EnvelopeRate)
        );
        // Honest device has its own independent bucket and succeeds immediately.
        assert_eq!(guard.check_message(honest, 100, 1, 1), FloodDecision::Allow);

        // After 250 ms, 4 env/sec refills 1 envelope token.
        guard.advance_ms(250);
        assert_eq!(
            guard.check_message(flooder, 100, 1, 1),
            FloodDecision::Allow
        );
        assert_eq!(
            guard.check_message(flooder, 100, 1, 1),
            FloodDecision::Drop(FloodReason::EnvelopeRate)
        );

        // Too many changes in one round is refused immediately.
        guard.advance_ms(5_000);
        assert_eq!(
            guard.check_message(flooder, 100, 1, 11),
            FloodDecision::Drop(FloodReason::TooManyChangesInRound)
        );

        // Byte rate limit enforced independently.
        assert_eq!(
            guard.check_message(flooder, 1_500, 0, 0),
            FloodDecision::Allow
        );
        assert_eq!(
            guard.check_message(flooder, 1_000, 0, 0),
            FloodDecision::Drop(FloodReason::ByteRate)
        );

        assert!(guard.stats(flooder).dropped_messages >= 4);
        assert_eq!(guard.stats(honest).dropped_messages, 0);
    }

    #[test]
    fn fair_queue_serves_honest_devices_round_robin_and_caps_backlog() {
        let mut q = FairQueue::new(300);
        let flooder = DeviceKey::from_u64_id(1);
        let ana = DeviceKey::from_u64_id(2);
        let bob = DeviceKey::from_u64_id(3);

        // Flooder pushes 3 items (300 bytes), 4th is rejected by byte cap.
        assert!(q.push(flooder, "f1", 100).is_ok());
        assert!(q.push(flooder, "f2", 100).is_ok());
        assert!(q.push(flooder, "f3", 100).is_ok());
        assert_eq!(q.push(flooder, "f4", 100), Err("f4"));

        // Honest devices enqueue cleanly.
        assert!(q.push(ana, "a1", 50).is_ok());
        assert!(q.push(bob, "b1", 50).is_ok());
        assert!(q.push(ana, "a2", 50).is_ok());

        // Strict round-robin interleaving: flooder never monopolizes the queue.
        let mut drained = Vec::new();
        while let Some((_, item)) = q.pop_next() {
            drained.push(item);
        }
        assert_eq!(drained, vec!["f1", "a1", "b1", "f2", "a2", "f3"]);
        assert!(q.is_empty());
    }
}
