//! Pure protocol types, wire encoding, signed space lists, and mailbox shelf rules for `frt-server`.
//!
//! This crate has no clock, no disk I/O, no network I/O, and no dependency on `frt-sync` or
//! `frt-store`. Every mailbox server decision takes explicit inputs (the call, caller identity,
//! and timestamp in milliseconds) and returns an answer alongside disk operations to commit.

pub mod account;
pub mod feed;
pub mod message;
pub mod setup;
pub mod shelf;

use std::fmt;

/// QUIC ALPN for the mailbox protocol between a device and `frt-server`.
pub const ALPN: &[u8] = b"frt/box/1";

/// Maximum payload bytes of a single stored piece, matching `frt-sync`'s `MAX_MESSAGE_BYTES`.
pub const MAX_MESSAGE_BYTES: usize = 4_000_000 + 512 * 1024;

/// Maximum competing variants kept for the same `(stream, number)` (one per uploading device).
pub const MAX_VARIANTS_PER_NUMBER: usize = 3;

/// Maximum combined payload bytes a single `Get` response may carry.
///
/// Sized to `MAX_VARIANTS_PER_NUMBER * MAX_MESSAGE_BYTES` so a caller can always fetch every
/// competing variant of a single sequence number in one call.
pub const MAX_GET_BYTES: usize = MAX_VARIANTS_PER_NUMBER * MAX_MESSAGE_BYTES;

/// Maximum retention period for any piece or superseded tag on the shelf (30 days in ms).
pub const MAX_RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

/// Retention period in whole seconds (30 days).
pub const MAX_RETENTION_SECS: u32 = 30 * 24 * 60 * 60;

/// After the server has ended a connection, a device waits up to this long before it connects again.
/// Otherwise all devices would come back in the same moment after each update of the server, and it
/// would refuse most of them.
pub const MAX_RECONNECT_PAUSE_MS: u64 = 30_000;

/// The pause before the next attempt to connect, from a random number. Each attempt needs a new one.
pub const fn reconnect_pause_ms(random: u32) -> u64 {
    (MAX_RECONNECT_PAUSE_MS * random as u64) >> 32
}

/// A device confirms what it has saved every 30 seconds, if there is something new, and before it ends
/// the connection. 1,000 devices then make 33 calls per second, however many changes there are.
pub const CONFIRM_EVERY_MS: u64 = 30_000;

/// When the 30 seconds of a device begin, from a random number. Otherwise all devices that came back
/// at the same time would also confirm at the same time.
pub const fn first_confirm_ms(random: u32) -> u64 {
    (CONFIRM_EVERY_MS * random as u64) >> 32
}

/// Pieces up to this size are sent along with the news. Larger ones are only announced.
pub const MAX_NEWS_PIECE_BYTES: usize = 16 * 1024;

/// How many pieces one [`News`] may contain.
pub const MAX_NEWS_PIECES: usize = 256;

/// One hour in milliseconds, used for per-device and per-IP hourly rate limits.
pub const HOUR_MS: u64 = 60 * 60 * 1_000;

/// Maximum UTF-8 byte length of an account contact string.
pub const MAX_CONTACT_BYTES: usize = 256;

/// Hard wire upper bound on keys in a single `SpaceList`.
pub const MAX_LIST_KEYS: usize = 4_096;

/// Hard wire upper bound on `(stream, have_number)` pairs in a `List` request.
pub const MAX_LIST_HAVE: usize = 8_192;

/// Hard wire upper bound on stream summaries returned by a `List` response.
pub const MAX_LIST_STREAMS: usize = 8_192;

/// Hard wire upper bound on pieces returned by a single `Get` response.
pub const MAX_GET_PIECES: usize = 4_096;

/// Maximum number of unexpired superseded tags retained simultaneously for a single logical space.
pub const MAX_SUPERSEDED_PER_SPACE: usize = 64;

/// Domain separation label for deriving an account seed from `(owner_seed, server_key)`.
pub const DOMAIN_ACCOUNT_SEED: &str = "frt v1 box account seed";
/// Domain separation label for Ed25519 signatures over a [`account::SpaceList`].
pub const DOMAIN_SPACE_LIST: &str = "frt v1 box space list";
/// Domain separation label for the signature by which an account lets a key sign the lists of a space.
pub const DOMAIN_FIRST_SIGNER: &str = "frt v1 box first signer";
/// Domain separation label for the signature by which such a key names the one that replaces it.
pub const DOMAIN_NEXT_SIGNER: &str = "frt v1 box next signer";
/// The most keys that can have signed the lists of a space, one after the other.
pub const MAX_SIGNERS: usize = 64;
/// The most spaces with such keys that an account can ever have had. The server never forgets them, or a
/// key that was replaced would count again.
pub const MAX_CHAINS: usize = 1_024;
/// Domain separation label for deriving opaque 32-byte [`StreamId`]s.
pub const DOMAIN_STREAM_ID: &str = "frt v1 box stream id";

/// Ed25519 public key of a mailbox account on one server.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountKey(pub [u8; 32]);

/// Ed25519 public key identifying a mailbox server.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerKey(pub [u8; 32]);

/// Ed25519 public key of a device's sync connection (iroh node identity).
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionKey(pub [u8; 32]);

/// Hidden 32-byte epoch-bound routing tag of a space.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceTag(pub [u8; 32]);

/// Random-looking 32-byte stream name computed from the space tag and stream purpose.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(pub [u8; 32]);

/// Ed25519 signature (64 bytes).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Signature(pub [u8; 64]);

impl Default for Signature {
    fn default() -> Self {
        Self([0u8; 64])
    }
}

impl StreamId {
    /// Derive an opaque 32-byte stream name from a space tag, purpose label, and discriminator.
    ///
    /// Uses BLAKE3 key derivation so neither the author's key nor the stream's role is visible
    /// in the resulting bytes. But whoever knows the tag, as the server does, can try them. So this is
    /// only for tests and checks. Real devices make the names from a key that only members have, see
    /// `frt_sync::mail::NamesKey`.
    pub fn derive(tag: SpaceTag, purpose: &str, discriminator: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(DOMAIN_STREAM_ID);
        hasher.update(&tag.0);
        let purpose_len = u32::try_from(purpose.len()).expect("purpose length fits in u32");
        hasher.update(&purpose_len.to_le_bytes());
        hasher.update(purpose.as_bytes());
        let disc_len = u32::try_from(discriminator.len()).expect("discriminator fits in u32");
        hasher.update(&disc_len.to_le_bytes());
        hasher.update(discriminator);
        Self(*hasher.finalize().as_bytes())
    }
}

/// How the mailbox retains and evicts pieces in a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StreamKind {
    /// Numbered sequence of pieces (envelopes of an author, or log of a term).
    /// Deleted once all keys on the tag's list have confirmed its position with `Done`, after 30
    /// days, or when evicted oldest-first at the space or account byte quota.
    Numbered,
    /// Only the newest piece per uploading device is kept (contacts, receipts, name cards).
    /// Protected from quota eviction. Deleted once all keys on the tag's list have said `Done`
    /// or after 30 days.
    Latest,
    /// Pieces addressed to a single device (e.g. its wrapped epoch key after a change of members).
    /// Visible only to `target`, protected from quota eviction, and deleted as soon as `target`
    /// says `Done`, is removed from the space, or after 30 days.
    ForDevice(ConnectionKey),
}

impl StreamKind {
    /// Whether this stream kind is protected from quota eviction.
    pub const fn is_protected(self) -> bool {
        !matches!(self, StreamKind::Numbered)
    }

    /// The sole recipient if this stream is addressed to a single device.
    pub const fn recipient(self) -> Option<ConnectionKey> {
        match self {
            StreamKind::ForDevice(target) => Some(target),
            StreamKind::Numbered | StreamKind::Latest => None,
        }
    }
}

/// Full identity of a stream inside a space tag.
///
/// Pairing the opaque [`StreamId`] with [`StreamKind`] guarantees that a hostile member cannot
/// pre-create a stream under another kind (e.g. `Latest` instead of `Numbered`) to hijack or
/// corrupt an honest member's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamRef {
    pub id: StreamId,
    pub kind: StreamKind,
}

impl StreamRef {
    pub const fn new(id: StreamId, kind: StreamKind) -> Self {
        Self { id, kind }
    }

    pub const fn numbered(id: StreamId) -> Self {
        Self {
            id,
            kind: StreamKind::Numbered,
        }
    }

    pub const fn latest(id: StreamId) -> Self {
        Self {
            id,
            kind: StreamKind::Latest,
        }
    }

    pub const fn for_device(id: StreamId, target: ConnectionKey) -> Self {
        Self {
            id,
            kind: StreamKind::ForDevice(target),
        }
    }
}

fn fmt_short_hex(f: &mut fmt::Formatter<'_>, name: &str, bytes: &[u8]) -> fmt::Result {
    write!(f, "{name}(")?;
    for b in bytes.iter().take(6) {
        write!(f, "{b:02x}")?;
    }
    write!(f, "..)")
}

impl fmt::Debug for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "AccountKey", &self.0)
    }
}

impl fmt::Debug for ServerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "ServerKey", &self.0)
    }
}

impl fmt::Debug for ConnectionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "ConnectionKey", &self.0)
    }
}

impl fmt::Debug for SpaceTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "SpaceTag", &self.0)
    }
}

impl fmt::Debug for StreamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "StreamId", &self.0)
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "Signature", &self.0)
    }
}

pub use account::{
    AccountError, AccountLimits, AccountOrigin, AccountRecord, AccountSecret, ConnectionSecret,
    CryptoError, CurrentSigner, NextSigner, RegistrationPolicy, ServerSecret, SpaceLimits,
    SpaceList, SpaceListError, validate_contact, validate_ed25519_public,
};
pub use feed::{Feed, NewsItem};
pub use message::{
    CreateAccountOutcome, CreateAccountRequest, DoneOutcome, DoneRequest, GetOutcome, GetRequest,
    HelloOutcome, HelloRequest, ListOutcome, ListRequest, Malformed, News, NewsPiece, Piece,
    PutOutcome, PutRequest, RegisterOutcome, Request, Response, StreamRange,
};
pub use shelf::{
    AccountSummary, CallResult, Contents, CutOff, DiskOp, DoneRecord, Found, NewsNotice,
    PieceRecord, PutResult, RegisterResult, Shelf, ShelfLoadError, SpaceRecord,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_come_back_spread_over_the_whole_pause() {
        assert_eq!(reconnect_pause_ms(0), 0);
        assert_eq!(
            reconnect_pause_ms(u32::MAX / 2 + 1),
            MAX_RECONNECT_PAUSE_MS / 2
        );
        assert_eq!(reconnect_pause_ms(u32::MAX), MAX_RECONNECT_PAUSE_MS - 1);
        assert_eq!(first_confirm_ms(0), 0);
        assert_eq!(first_confirm_ms(u32::MAX), CONFIRM_EVERY_MS - 1);
    }
}
