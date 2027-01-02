//! Canonical wire encoding and strict decoding for mailbox protocol calls (`ALPN frt/box/1`).
//!
//! Every message has a single canonical little-endian representation. Decoders verify outer wire
//! bounds, element counts against remaining bytes before allocating, canonical ordering, and exact
//! record boundaries with zero recursion. Any deviation is refused as [`Malformed`].

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::account::{NextSigner, SpaceLimits, SpaceList, validate_contact};
use crate::{
    AccountKey, ConnectionKey, MAX_CONTACT_BYTES, MAX_GET_BYTES, MAX_GET_PIECES, MAX_LIST_HAVE,
    MAX_LIST_KEYS, MAX_LIST_STREAMS, MAX_MESSAGE_BYTES, MAX_NEWS_PIECE_BYTES, MAX_NEWS_PIECES,
    MAX_SIGNERS, MAX_VARIANTS_PER_NUMBER, Signature, SpaceTag, StreamId, StreamKind, StreamRef,
};

/// Maximum wire bytes of any single encoded client [`Request`].
pub const MAX_WIRE_REQUEST_BYTES: usize = MAX_MESSAGE_BYTES + 256 * 1024;

/// Maximum wire bytes of any single encoded server [`Response`].
pub const MAX_WIRE_RESPONSE_BYTES: usize = MAX_GET_BYTES + 256 * 1024;

const LENGTH: usize = 4;
const CASE: usize = 2;
const NUMBER: usize = 8;
const KEY_LEN: usize = 32;
const SIG_LEN: usize = 64;
const MIN_STREAM_REF: usize = KEY_LEN + 1;

/// Why a mailbox wire message is invalid or non-canonical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    TooLarge,
    Truncated,
    BytesLeftOver,
    UnknownMessage(u16),
    UnknownCase(u16),
    InvalidOptionTag(u8),
    InvalidText,
    InvalidContact,
    EmptyPayload,
    WrongNumber(u64),
    WrongCount(usize),
    WrongLength,
    KeyOrder,
    StreamOrder,
    SelfReplacement,
    InvalidLimits,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed mailbox message: {self:?}")
    }
}

impl std::error::Error for Malformed {}

/// Client-to-server mailbox request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    CreateAccount(CreateAccountRequest),
    Register(SpaceList),
    Hello(HelloRequest),
    List(ListRequest),
    Put(PutRequest),
    Get(GetRequest),
    Done(DoneRequest),
}

/// Request to self-register an account when open registration is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAccountRequest {
    pub account_key: AccountKey,
    pub contact: Option<String>,
}

/// Request to identify a space tag and receive the caller's public address and space limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloRequest {
    pub tag: SpaceTag,
}

/// Request listing streams that have pieces newer than `have`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    pub tag: SpaceTag,
    /// Known streams and highest known piece number for each, strictly sorted by [`StreamRef`].
    pub have: Vec<(StreamRef, u64)>,
}

/// Request storing one opaque piece at `(tag, stream, number)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutRequest {
    pub tag: SpaceTag,
    pub stream: StreamRef,
    pub number: u64,
    pub bytes: Vec<u8>,
}

/// Request fetching stored pieces starting at `from` up to `max_bytes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GetRequest {
    pub tag: SpaceTag,
    pub stream: StreamRef,
    pub from: u64,
    pub max_bytes: u32,
}

/// Confirms that the device has everything up to `position`, in all streams of the tag.
///
/// The position comes from the answer to [`ListRequest`], or from [`News`]. A device never saves it:
/// each connection begins with a `List`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoneRequest {
    pub tag: SpaceTag,
    pub position: u64,
}

/// Server-to-client response or coalesced event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    CreateAccount(CreateAccountOutcome),
    Register(RegisterOutcome),
    Hello(HelloOutcome),
    List(ListOutcome),
    Put(PutOutcome),
    Get(GetOutcome),
    Done(DoneOutcome),
    News(News),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateAccountOutcome {
    Ok,
    Refused,
    LimitReached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterOutcome {
    Ok,
    /// The same, and the server already knew the space by this name, but not all of these devices.
    /// They do not get what the others have confirmed before, so somebody has to bring it again.
    Added,
    Refused,
    /// This key may sign, but the last list had this number, which is not lower. Perhaps whoever signed
    /// it knows more.
    Outdated(u64),
    LimitReached,
    /// The list for the next name has a device that is not in the list for the name before it, so this
    /// device could not fetch the key for the next one. Perhaps another computer of the account has
    /// sent an older list meanwhile. Nothing has changed: register the old name again first.
    Unlisted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloOutcome {
    Unknown,
    Welcome {
        your_addr: SocketAddr,
        limits: SpaceLimits,
        /// What the pieces of this space need now, against `limits.max_space_bytes`.
        used_bytes: u64,
        /// When the server has first heard of this name. Another time than before means that it has
        /// lost everything since then, however high its positions are.
        began_ms: u64,
    },
}

/// Summary of the range of piece numbers currently stored in a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRange {
    pub stream: StreamRef,
    pub first: u64,
    pub last: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListOutcome {
    Unknown,
    Streams {
        /// The position of the newest piece of this tag, or 0 if there was none yet. Whoever has
        /// all of `streams` may confirm it. The news of this connection begin after it.
        position: u64,
        streams: Vec<StreamRange>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutOutcome {
    Ok,
    /// There is no room in streams that are never evicted, for now: the space or the account has too
    /// much there, or this device more than its share. The same piece can be taken later.
    Full,
    TooLarge,
    RateLimited,
    Refused,
    Unknown,
}

/// One stored piece returned by `Get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub number: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetOutcome {
    Unknown,
    Pieces(Vec<Piece>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoneOutcome {
    Ok,
    /// There is no such position yet.
    Refused,
    Unknown,
}

/// What the server sends without being asked, in the order of the positions, after a `List`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// With these pieces, and those of the news before, the device has been told about everything
    /// up to `position` that concerns it.
    Pieces {
        tag: SpaceTag,
        position: u64,
        /// Empty if the pieces came from this device.
        pieces: Vec<NewsPiece>,
    },
    /// Too much was waiting for the device. There are no more news of this tag until its next `List`.
    Behind { tag: SpaceTag },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsPiece {
    pub stream: StreamRef,
    pub number: u64,
    pub size: u32,
    /// Left out if there are more than [`MAX_NEWS_PIECE_BYTES`]. Then the device needs a `Get`.
    pub bytes: Option<Vec<u8>>,
}

struct Writer(Vec<u8>);

impl Writer {
    fn byte(&mut self, v: u8) {
        self.0.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn length(&mut self, len: usize) {
        let v = u32::try_from(len).expect("encoded length fits in u32");
        self.u32(v);
    }

    fn bytes(&mut self, data: &[u8]) {
        self.0.extend_from_slice(data);
    }

    fn blob(&mut self, data: &[u8]) {
        self.length(data.len());
        self.bytes(data);
    }

    fn stream_ref(&mut self, s: StreamRef) {
        self.bytes(&s.id.0);
        match s.kind {
            StreamKind::Numbered => self.byte(0),
            StreamKind::Latest => self.byte(1),
            StreamKind::ForDevice(target) => {
                self.byte(2);
                self.bytes(&target.0);
            }
        }
    }

    fn socket_addr(&mut self, addr: SocketAddr) {
        match addr.ip() {
            IpAddr::V4(v4) => {
                self.byte(0);
                self.bytes(&v4.octets());
            }
            IpAddr::V6(v6) => {
                self.byte(1);
                self.bytes(&v6.octets());
            }
        }
        self.u16(addr.port());
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let (arr, rest) = self.0.split_first_chunk().ok_or(Malformed::Truncated)?;
        self.0 = rest;
        Ok(*arr)
    }

    fn byte(&mut self) -> Result<u8, Malformed> {
        let [b] = self.array()?;
        Ok(b)
    }

    fn u16(&mut self) -> Result<u16, Malformed> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn length(&mut self) -> Result<usize, Malformed> {
        let len = self.u32()?;
        usize::try_from(len).map_err(|_| Malformed::Truncated)
    }

    fn record(&mut self) -> Result<Reader<'a>, Malformed> {
        let len = self.length()?;
        let (body, rest) = self.0.split_at_checked(len).ok_or(Malformed::Truncated)?;
        self.0 = rest;
        Ok(Reader(body))
    }

    fn blob(&mut self) -> Result<&'a [u8], Malformed> {
        Ok(self.record()?.0)
    }

    fn list<T>(
        &mut self,
        max_count: usize,
        min_elem_len: usize,
        mut read_elem: impl FnMut(&mut Self) -> Result<T, Malformed>,
    ) -> Result<Vec<T>, Malformed> {
        let count = self.length()?;
        if count > max_count {
            return Err(Malformed::WrongCount(count));
        }
        if count > self.0.len() / min_elem_len {
            return Err(Malformed::Truncated);
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(read_elem(self)?);
        }
        Ok(out)
    }

    fn stream_ref(&mut self) -> Result<StreamRef, Malformed> {
        let id = StreamId(self.array()?);
        let kind = match self.byte()? {
            0 => StreamKind::Numbered,
            1 => StreamKind::Latest,
            2 => StreamKind::ForDevice(ConnectionKey(self.array()?)),
            other => return Err(Malformed::UnknownCase(u16::from(other))),
        };
        Ok(StreamRef { id, kind })
    }

    fn socket_addr(&mut self) -> Result<SocketAddr, Malformed> {
        let ip = match self.byte()? {
            0 => IpAddr::V4(Ipv4Addr::from(self.array::<4>()?)),
            1 => IpAddr::V6(Ipv6Addr::from(self.array::<16>()?)),
            other => return Err(Malformed::UnknownCase(u16::from(other))),
        };
        let port = self.u16()?;
        Ok(SocketAddr::new(ip, port))
    }

    fn end(&self) -> Result<(), Malformed> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Malformed::BytesLeftOver)
        }
    }
}

fn check_piece_number(n: u64) -> Result<u64, Malformed> {
    if n == 0 || n == u64::MAX {
        Err(Malformed::WrongNumber(n))
    } else {
        Ok(n)
    }
}

fn wrap_union(case: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Writer(Vec::with_capacity(CASE + LENGTH + body.len()));
    out.u16(case);
    out.length(body.len());
    out.bytes(body);
    out.0
}

/// The beginning of a [`Request`], which says whom it is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Head {
    /// `CreateAccount` and `Register`. Nobody has checked yet whether the account agrees.
    Account(AccountKey),
    List(SpaceTag),
    Put(SpaceTag),
    /// All other calls for a space. They are never large.
    Small(SpaceTag),
}

impl Request {
    /// So many bytes at the beginning are enough for [`Request::head`].
    pub const HEAD: usize = CASE + LENGTH + KEY_LEN;

    /// What is known of a request before the rest of it has come.
    pub fn head(bytes: &[u8]) -> Option<Head> {
        let mut input = Reader(bytes);
        let case = input.u16().ok()?;
        input.length().ok()?;
        let key = input.array().ok()?;
        match case {
            0 | 1 => Some(Head::Account(AccountKey(key))),
            3 => Some(Head::List(SpaceTag(key))),
            4 => Some(Head::Put(SpaceTag(key))),
            2 | 5 | 6 => Some(Head::Small(SpaceTag(key))),
            _ => None,
        }
    }

    /// Encode this request into its canonical wire representation.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Writer(Vec::new());
        let case = match self {
            Request::CreateAccount(req) => {
                body.bytes(&req.account_key.0);
                match &req.contact {
                    Some(text) => {
                        body.byte(1);
                        body.blob(text.as_bytes());
                    }
                    None => body.byte(0),
                }
                0u16
            }
            Request::Register(list) => {
                body.bytes(&list.account.0);
                body.length(list.signers.len());
                for signer in &list.signers {
                    body.bytes(&signer.key.0);
                    body.bytes(&signer.sig.0);
                }
                body.bytes(&list.tag.0);
                body.u64(list.number);
                body.length(list.keys.len());
                for key in &list.keys {
                    body.bytes(&key.0);
                }
                match list.replaces {
                    Some(old) => {
                        body.byte(1);
                        body.bytes(&old.0);
                    }
                    None => body.byte(0),
                }
                body.byte(u8::from(list.adds_only));
                body.bytes(&list.sig.0);
                1u16
            }
            Request::Hello(req) => {
                body.bytes(&req.tag.0);
                2u16
            }
            Request::List(req) => {
                body.bytes(&req.tag.0);
                body.length(req.have.len());
                for &(stream, number) in &req.have {
                    body.stream_ref(stream);
                    body.u64(number);
                }
                3u16
            }
            Request::Put(req) => {
                body.bytes(&req.tag.0);
                body.stream_ref(req.stream);
                body.u64(req.number);
                body.blob(&req.bytes);
                4u16
            }
            Request::Get(req) => {
                body.bytes(&req.tag.0);
                body.stream_ref(req.stream);
                body.u64(req.from);
                body.u32(req.max_bytes);
                5u16
            }
            Request::Done(req) => {
                body.bytes(&req.tag.0);
                body.u64(req.position);
                6u16
            }
        };
        wrap_union(case, &body.0)
    }

    /// Strictly decode an untrusted wire request, checking bounds before allocating.
    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_WIRE_REQUEST_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let case = input.u16()?;
        let mut body = input.record()?;
        input.end()?;
        let req = match case {
            0 => Request::CreateAccount(decode_create_account(&mut body)?),
            1 => Request::Register(decode_space_list(&mut body)?),
            2 => Request::Hello(HelloRequest {
                tag: SpaceTag(body.array()?),
            }),
            3 => Request::List(decode_list_request(&mut body)?),
            4 => Request::Put(decode_put_request(&mut body)?),
            5 => Request::Get(decode_get_request(&mut body)?),
            6 => Request::Done(decode_done_request(&mut body)?),
            other => return Err(Malformed::UnknownMessage(other)),
        };
        body.end()?;
        Ok(req)
    }
}

fn decode_create_account(body: &mut Reader<'_>) -> Result<CreateAccountRequest, Malformed> {
    let account_key = AccountKey(body.array()?);
    let contact = match body.byte()? {
        0 => None,
        1 => {
            let raw = body.blob()?;
            if raw.len() > MAX_CONTACT_BYTES {
                return Err(Malformed::InvalidContact);
            }
            let text = str::from_utf8(raw).map_err(|_| Malformed::InvalidText)?;
            validate_contact(Some(text)).map_err(|_| Malformed::InvalidContact)?;
            Some(text.to_owned())
        }
        other => return Err(Malformed::InvalidOptionTag(other)),
    };
    Ok(CreateAccountRequest {
        account_key,
        contact,
    })
}

fn decode_space_list(body: &mut Reader<'_>) -> Result<SpaceList, Malformed> {
    let account = AccountKey(body.array()?);
    let signers = body.list(MAX_SIGNERS, KEY_LEN + SIG_LEN, |r| {
        let key = AccountKey(r.array()?);
        let sig = Signature(r.array::<SIG_LEN>()?);
        Ok(NextSigner { key, sig })
    })?;
    let tag = SpaceTag(body.array()?);
    let number = check_piece_number(body.u64()?)?;
    let keys = body.list(MAX_LIST_KEYS, KEY_LEN, |r| Ok(ConnectionKey(r.array()?)))?;
    for pair in keys.windows(2) {
        if pair[0] >= pair[1] {
            return Err(Malformed::KeyOrder);
        }
    }
    let replaces = match body.byte()? {
        0 => None,
        1 => {
            let old = SpaceTag(body.array()?);
            if old == tag {
                return Err(Malformed::SelfReplacement);
            }
            Some(old)
        }
        other => return Err(Malformed::InvalidOptionTag(other)),
    };
    let adds_only = match body.byte()? {
        0 => false,
        1 => true,
        other => return Err(Malformed::InvalidOptionTag(other)),
    };
    let sig = Signature(body.array::<SIG_LEN>()?);
    Ok(SpaceList {
        account,
        signers,
        tag,
        number,
        keys,
        replaces,
        adds_only,
        sig,
    })
}

fn decode_list_request(body: &mut Reader<'_>) -> Result<ListRequest, Malformed> {
    let tag = SpaceTag(body.array()?);
    let have = body.list(MAX_LIST_HAVE, MIN_STREAM_REF + NUMBER, |r| {
        let stream = r.stream_ref()?;
        let number = r.u64()?;
        if number == u64::MAX {
            return Err(Malformed::WrongNumber(number));
        }
        Ok((stream, number))
    })?;
    for pair in have.windows(2) {
        if pair[0].0 >= pair[1].0 {
            return Err(Malformed::StreamOrder);
        }
    }
    Ok(ListRequest { tag, have })
}

fn decode_put_request(body: &mut Reader<'_>) -> Result<PutRequest, Malformed> {
    let tag = SpaceTag(body.array()?);
    let stream = body.stream_ref()?;
    let number = check_piece_number(body.u64()?)?;
    let payload = body.blob()?;
    if payload.is_empty() {
        return Err(Malformed::EmptyPayload);
    }
    if payload.len() > MAX_MESSAGE_BYTES {
        return Err(Malformed::TooLarge);
    }
    Ok(PutRequest {
        tag,
        stream,
        number,
        bytes: payload.to_vec(),
    })
}

fn decode_get_request(body: &mut Reader<'_>) -> Result<GetRequest, Malformed> {
    let tag = SpaceTag(body.array()?);
    let stream = body.stream_ref()?;
    let from = check_piece_number(body.u64()?)?;
    let max_bytes = body.u32()?;
    if max_bytes == 0 {
        return Err(Malformed::WrongLength);
    }
    if max_bytes as usize > MAX_GET_BYTES {
        return Err(Malformed::TooLarge);
    }
    Ok(GetRequest {
        tag,
        stream,
        from,
        max_bytes,
    })
}

fn decode_done_request(body: &mut Reader<'_>) -> Result<DoneRequest, Malformed> {
    let tag = SpaceTag(body.array()?);
    let position = check_piece_number(body.u64()?)?;
    Ok(DoneRequest { tag, position })
}

impl Response {
    /// Encode this response or event into its canonical wire representation.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Writer(Vec::new());
        let case = match self {
            Response::CreateAccount(outcome) => {
                body.byte(match outcome {
                    CreateAccountOutcome::Ok => 0,
                    CreateAccountOutcome::Refused => 1,
                    CreateAccountOutcome::LimitReached => 2,
                });
                0u16
            }
            Response::Register(outcome) => {
                let case = match outcome {
                    RegisterOutcome::Ok => 0,
                    RegisterOutcome::Refused => 1,
                    RegisterOutcome::LimitReached => 2,
                    RegisterOutcome::Added => 3,
                    RegisterOutcome::Unlisted => 4,
                    RegisterOutcome::Outdated(_) => 5,
                };
                body.byte(case);
                if let RegisterOutcome::Outdated(number) = outcome {
                    body.u64(*number);
                }
                1u16
            }
            Response::Hello(outcome) => {
                match outcome {
                    HelloOutcome::Unknown => body.byte(0),
                    HelloOutcome::Welcome {
                        your_addr,
                        limits,
                        used_bytes,
                        began_ms,
                    } => {
                        body.byte(1);
                        body.socket_addr(*your_addr);
                        body.u32(limits.max_piece_bytes);
                        body.u64(limits.max_space_bytes);
                        body.u32(limits.max_pieces_per_hour);
                        body.u64(limits.max_bytes_per_hour);
                        body.u32(limits.retention_secs);
                        body.u64(*used_bytes);
                        body.u64(*began_ms);
                    }
                }
                2u16
            }
            Response::List(outcome) => {
                match outcome {
                    ListOutcome::Unknown => body.byte(0),
                    ListOutcome::Streams { position, streams } => {
                        body.byte(1);
                        body.u64(*position);
                        body.length(streams.len());
                        for range in streams {
                            body.stream_ref(range.stream);
                            body.u64(range.first);
                            body.u64(range.last);
                        }
                    }
                }
                3u16
            }
            Response::Put(outcome) => {
                body.byte(match outcome {
                    PutOutcome::Ok => 0,
                    PutOutcome::Full => 1,
                    PutOutcome::TooLarge => 2,
                    PutOutcome::RateLimited => 3,
                    PutOutcome::Refused => 4,
                    PutOutcome::Unknown => 5,
                });
                4u16
            }
            Response::Get(outcome) => {
                match outcome {
                    GetOutcome::Unknown => body.byte(0),
                    GetOutcome::Pieces(pieces) => {
                        body.byte(1);
                        body.length(pieces.len());
                        for piece in pieces {
                            body.u64(piece.number);
                            body.blob(&piece.bytes);
                        }
                    }
                }
                5u16
            }
            Response::Done(outcome) => {
                body.byte(match outcome {
                    DoneOutcome::Ok => 0,
                    DoneOutcome::Refused => 1,
                    DoneOutcome::Unknown => 2,
                });
                6u16
            }
            Response::News(news) => {
                match news {
                    News::Behind { tag } => {
                        body.byte(0);
                        body.bytes(&tag.0);
                    }
                    News::Pieces {
                        tag,
                        position,
                        pieces,
                    } => {
                        body.byte(1);
                        body.bytes(&tag.0);
                        body.u64(*position);
                        body.length(pieces.len());
                        for piece in pieces {
                            body.stream_ref(piece.stream);
                            body.u64(piece.number);
                            body.u32(piece.size);
                            match &piece.bytes {
                                Some(bytes) => {
                                    body.byte(1);
                                    // Its length is `size`.
                                    body.bytes(bytes);
                                }
                                None => body.byte(0),
                            }
                        }
                    }
                }
                7u16
            }
        };
        wrap_union(case, &body.0)
    }

    /// Strictly decode an untrusted wire response or event, checking bounds before allocating.
    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_WIRE_RESPONSE_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let case = input.u16()?;
        let mut body = input.record()?;
        input.end()?;
        let resp = match case {
            0 => Response::CreateAccount(match body.byte()? {
                0 => CreateAccountOutcome::Ok,
                1 => CreateAccountOutcome::Refused,
                2 => CreateAccountOutcome::LimitReached,
                other => return Err(Malformed::UnknownCase(u16::from(other))),
            }),
            1 => Response::Register(match body.byte()? {
                0 => RegisterOutcome::Ok,
                1 => RegisterOutcome::Refused,
                2 => RegisterOutcome::LimitReached,
                3 => RegisterOutcome::Added,
                4 => RegisterOutcome::Unlisted,
                5 => RegisterOutcome::Outdated(check_piece_number(body.u64()?)?),
                other => return Err(Malformed::UnknownCase(u16::from(other))),
            }),
            2 => Response::Hello(decode_hello_outcome(&mut body)?),
            3 => Response::List(decode_list_outcome(&mut body)?),
            4 => Response::Put(match body.byte()? {
                0 => PutOutcome::Ok,
                1 => PutOutcome::Full,
                2 => PutOutcome::TooLarge,
                3 => PutOutcome::RateLimited,
                4 => PutOutcome::Refused,
                5 => PutOutcome::Unknown,
                other => return Err(Malformed::UnknownCase(u16::from(other))),
            }),
            5 => Response::Get(decode_get_outcome(&mut body)?),
            6 => Response::Done(match body.byte()? {
                0 => DoneOutcome::Ok,
                1 => DoneOutcome::Refused,
                2 => DoneOutcome::Unknown,
                other => return Err(Malformed::UnknownCase(u16::from(other))),
            }),
            7 => Response::News(decode_news(&mut body)?),
            other => return Err(Malformed::UnknownMessage(other)),
        };
        body.end()?;
        Ok(resp)
    }
}

fn decode_hello_outcome(body: &mut Reader<'_>) -> Result<HelloOutcome, Malformed> {
    match body.byte()? {
        0 => Ok(HelloOutcome::Unknown),
        1 => {
            let your_addr = body.socket_addr()?;
            let max_piece_bytes = body.u32()?;
            let max_space_bytes = body.u64()?;
            let max_pieces_per_hour = body.u32()?;
            let max_bytes_per_hour = body.u64()?;
            let retention_secs = body.u32()?;
            if max_piece_bytes == 0
                || max_piece_bytes as usize > MAX_MESSAGE_BYTES
                || max_space_bytes == 0
                || max_pieces_per_hour == 0
                || max_bytes_per_hour == 0
                || retention_secs == 0
            {
                return Err(Malformed::InvalidLimits);
            }
            Ok(HelloOutcome::Welcome {
                your_addr,
                limits: SpaceLimits {
                    max_piece_bytes,
                    max_space_bytes,
                    max_pieces_per_hour,
                    max_bytes_per_hour,
                    retention_secs,
                },
                used_bytes: body.u64()?,
                began_ms: body.u64()?,
            })
        }
        other => Err(Malformed::UnknownCase(u16::from(other))),
    }
}

fn decode_list_outcome(body: &mut Reader<'_>) -> Result<ListOutcome, Malformed> {
    match body.byte()? {
        0 => Ok(ListOutcome::Unknown),
        1 => {
            let position = body.u64()?;
            if position == u64::MAX {
                return Err(Malformed::WrongNumber(position));
            }
            let streams = body.list(MAX_LIST_STREAMS, MIN_STREAM_REF + 2 * NUMBER, |r| {
                let stream = r.stream_ref()?;
                let first = check_piece_number(r.u64()?)?;
                let last = check_piece_number(r.u64()?)?;
                if first > last {
                    return Err(Malformed::WrongNumber(first));
                }
                Ok(StreamRange {
                    stream,
                    first,
                    last,
                })
            })?;
            for pair in streams.windows(2) {
                if pair[0].stream >= pair[1].stream {
                    return Err(Malformed::StreamOrder);
                }
            }
            Ok(ListOutcome::Streams { position, streams })
        }
        other => Err(Malformed::UnknownCase(u16::from(other))),
    }
}

fn decode_news(body: &mut Reader<'_>) -> Result<News, Malformed> {
    match body.byte()? {
        0 => Ok(News::Behind {
            tag: SpaceTag(body.array()?),
        }),
        1 => {
            let tag = SpaceTag(body.array()?);
            let position = check_piece_number(body.u64()?)?;
            let min = MIN_STREAM_REF + NUMBER + LENGTH + 1;
            let pieces = body.list(MAX_NEWS_PIECES, min, |r| {
                let stream = r.stream_ref()?;
                let number = check_piece_number(r.u64()?)?;
                let size = r.u32()?;
                if size == 0 {
                    return Err(Malformed::EmptyPayload);
                }
                if size as usize > MAX_MESSAGE_BYTES {
                    return Err(Malformed::TooLarge);
                }
                let bytes = match r.byte()? {
                    0 => None,
                    1 if size as usize > MAX_NEWS_PIECE_BYTES => return Err(Malformed::TooLarge),
                    1 => {
                        let (bytes, rest) =
                            r.0.split_at_checked(size as usize)
                                .ok_or(Malformed::Truncated)?;
                        r.0 = rest;
                        Some(bytes.to_vec())
                    }
                    other => return Err(Malformed::InvalidOptionTag(other)),
                };
                Ok(NewsPiece {
                    stream,
                    number,
                    size,
                    bytes,
                })
            })?;
            Ok(News::Pieces {
                tag,
                position,
                pieces,
            })
        }
        other => Err(Malformed::UnknownCase(u16::from(other))),
    }
}

fn decode_get_outcome(body: &mut Reader<'_>) -> Result<GetOutcome, Malformed> {
    match body.byte()? {
        0 => Ok(GetOutcome::Unknown),
        1 => {
            let pieces = body.list(MAX_GET_PIECES, NUMBER + LENGTH + 1, |r| {
                let number = check_piece_number(r.u64()?)?;
                let payload = r.blob()?;
                if payload.is_empty() {
                    return Err(Malformed::EmptyPayload);
                }
                if payload.len() > MAX_MESSAGE_BYTES {
                    return Err(Malformed::TooLarge);
                }
                Ok(Piece {
                    number,
                    bytes: payload.to_vec(),
                })
            })?;
            let mut total_bytes = 0usize;
            let mut prev_number = 0u64;
            let mut same_count = 0usize;
            for piece in &pieces {
                total_bytes = total_bytes
                    .checked_add(piece.bytes.len())
                    .ok_or(Malformed::TooLarge)?;
                if total_bytes > MAX_GET_BYTES {
                    return Err(Malformed::TooLarge);
                }
                if piece.number < prev_number {
                    return Err(Malformed::WrongNumber(piece.number));
                }
                if piece.number == prev_number {
                    same_count += 1;
                    if same_count > MAX_VARIANTS_PER_NUMBER {
                        return Err(Malformed::WrongCount(same_count));
                    }
                } else {
                    prev_number = piece.number;
                    same_count = 1;
                }
            }
            Ok(GetOutcome::Pieces(pieces))
        }
        other => Err(Malformed::UnknownCase(u16::from(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{AccountLimits, AccountSecret, ConnectionSecret};

    fn sample_requests() -> Vec<Request> {
        let [acct, first, second] = [1, 11, 12].map(|n| AccountSecret::from_seed([n; 32]));
        let signers = vec![
            NextSigner::first(&acct, first.public()),
            NextSigner::after(&first, second.public()),
        ];
        let k1 = ConnectionSecret::from_seed([2; 32]).public();
        let k2 = ConnectionSecret::from_seed([3; 32]).public();
        let tag = SpaceTag([4; 32]);
        let old = SpaceTag([5; 32]);
        let s1 = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
        let s2 = StreamRef::latest(StreamId::derive(tag, "contacts", &[2]));
        let s3 = StreamRef::for_device(StreamId::derive(tag, "wrap", &[3]), k1);
        let mut have = vec![(s1, 0), (s2, 4), (s3, 2)];
        have.sort_by_key(|(s, _)| *s);
        vec![
            Request::CreateAccount(CreateAccountRequest {
                account_key: acct.public(),
                contact: None,
            }),
            Request::CreateAccount(CreateAccountRequest {
                account_key: acct.public(),
                contact: Some("ops@example.com".into()),
            }),
            Request::Register(SpaceList::sign(&acct, tag, 7, vec![k1, k2], Some(old)).unwrap()),
            Request::Register(
                SpaceList::sign_as(
                    acct.public(),
                    signers,
                    &second,
                    tag,
                    8,
                    vec![k1],
                    None,
                    true,
                )
                .unwrap(),
            ),
            Request::Hello(HelloRequest { tag }),
            Request::List(ListRequest { tag, have }),
            Request::Put(PutRequest {
                tag,
                stream: s1,
                number: 18,
                bytes: vec![1, 2, 3, 4],
            }),
            Request::Get(GetRequest {
                tag,
                stream: s3,
                from: 1,
                max_bytes: 65_536,
            }),
            Request::Done(DoneRequest { tag, position: 18 }),
        ]
    }

    fn sample_responses() -> Vec<Response> {
        let k1 = ConnectionSecret::from_seed([2; 32]).public();
        let tag = SpaceTag([4; 32]);
        let s1 = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
        let s2 = StreamRef::for_device(StreamId::derive(tag, "wrap", &[2]), k1);
        let mut ranges = vec![
            StreamRange {
                stream: s1,
                first: 3,
                last: 18,
            },
            StreamRange {
                stream: s2,
                first: 2,
                last: 2,
            },
        ];
        ranges.sort_by_key(|r| r.stream);
        vec![
            Response::CreateAccount(CreateAccountOutcome::Ok),
            Response::CreateAccount(CreateAccountOutcome::Refused),
            Response::CreateAccount(CreateAccountOutcome::LimitReached),
            Response::Register(RegisterOutcome::Ok),
            Response::Register(RegisterOutcome::Refused),
            Response::Register(RegisterOutcome::LimitReached),
            Response::Register(RegisterOutcome::Added),
            Response::Register(RegisterOutcome::Unlisted),
            Response::Register(RegisterOutcome::Outdated(77)),
            Response::Hello(HelloOutcome::Unknown),
            Response::Hello(HelloOutcome::Welcome {
                your_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)), 4433),
                limits: AccountLimits::default().space_limits(),
                used_bytes: 0,
                began_ms: 1_700,
            }),
            Response::Hello(HelloOutcome::Welcome {
                your_addr: SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
                    4433,
                ),
                limits: AccountLimits::open_registration().space_limits(),
                used_bytes: 12_345,
                began_ms: 1_700,
            }),
            Response::List(ListOutcome::Unknown),
            Response::List(ListOutcome::Streams {
                position: 20,
                streams: ranges,
            }),
            Response::List(ListOutcome::Streams {
                position: 0,
                streams: vec![],
            }),
            Response::Put(PutOutcome::Ok),
            Response::Put(PutOutcome::Full),
            Response::Put(PutOutcome::TooLarge),
            Response::Put(PutOutcome::RateLimited),
            Response::Put(PutOutcome::Refused),
            Response::Put(PutOutcome::Unknown),
            Response::Get(GetOutcome::Unknown),
            Response::Get(GetOutcome::Pieces(vec![
                Piece {
                    number: 1,
                    bytes: vec![9, 8, 7],
                },
                Piece {
                    number: 1,
                    bytes: vec![6, 5],
                },
                Piece {
                    number: 2,
                    bytes: vec![4],
                },
            ])),
            Response::Done(DoneOutcome::Ok),
            Response::Done(DoneOutcome::Refused),
            Response::Done(DoneOutcome::Unknown),
            Response::News(News::Behind { tag }),
            Response::News(News::Pieces {
                tag,
                position: 41,
                pieces: vec![],
            }),
            Response::News(News::Pieces {
                tag,
                position: 42,
                pieces: vec![
                    NewsPiece {
                        stream: s1,
                        number: 19,
                        size: 3,
                        bytes: Some(vec![7, 8, 9]),
                    },
                    NewsPiece {
                        stream: s2,
                        number: 3,
                        size: 2_000_000,
                        bytes: None,
                    },
                ],
            }),
        ]
    }

    #[test]
    fn every_request_and_response_round_trips_canonically() {
        for req in sample_requests() {
            let bytes = req.encode();
            let decoded = Request::decode(&bytes).unwrap();
            assert_eq!(decoded, req);
            assert_eq!(decoded.encode(), bytes);
            for len in 0..bytes.len() {
                assert!(Request::decode(&bytes[..len]).is_err());
            }
            let mut extra = bytes.clone();
            extra.push(0);
            assert_eq!(Request::decode(&extra), Err(Malformed::BytesLeftOver));
        }

        for resp in sample_responses() {
            let bytes = resp.encode();
            let decoded = Response::decode(&bytes).unwrap();
            assert_eq!(decoded, resp);
            assert_eq!(decoded.encode(), bytes);
            for len in 0..bytes.len() {
                assert!(Response::decode(&bytes[..len]).is_err());
            }
            let mut extra = bytes.clone();
            extra.push(0);
            assert_eq!(Response::decode(&extra), Err(Malformed::BytesLeftOver));
        }
    }

    #[test]
    fn non_canonical_and_limit_violating_messages_are_refused() {
        // Empty payload in Put.
        let bad_put = Request::Put(PutRequest {
            tag: SpaceTag([1; 32]),
            stream: StreamRef::numbered(StreamId([2; 32])),
            number: 1,
            bytes: vec![],
        });
        assert_eq!(
            Request::decode(&bad_put.encode()),
            Err(Malformed::EmptyPayload)
        );

        // Piece number 0 or u64::MAX.
        for bad_num in [0, u64::MAX] {
            let req = Request::Done(DoneRequest {
                tag: SpaceTag([1; 32]),
                position: bad_num,
            });
            assert_eq!(
                Request::decode(&req.encode()),
                Err(Malformed::WrongNumber(bad_num))
            );
        }

        // Four variants for the same number in Get response.
        let four = Response::Get(GetOutcome::Pieces(
            (0..4)
                .map(|b| Piece {
                    number: 5,
                    bytes: vec![b],
                })
                .collect(),
        ));
        assert_eq!(
            Response::decode(&four.encode()),
            Err(Malformed::WrongCount(4))
        );

        // Unsorted keys in Register.
        let k1 = ConnectionKey([1; 32]);
        let k2 = ConnectionKey([2; 32]);
        let bad_list = Request::Register(SpaceList {
            account: AccountKey([3; 32]),
            signers: vec![],
            tag: SpaceTag([4; 32]),
            number: 1,
            keys: vec![k2, k1],
            replaces: None,
            adds_only: false,
            sig: Signature([0; 64]),
        });
        assert_eq!(
            Request::decode(&bad_list.encode()),
            Err(Malformed::KeyOrder)
        );

        // Control char in contact.
        let bad_contact = Request::CreateAccount(CreateAccountRequest {
            account_key: AccountKey([1; 32]),
            contact: Some("a\nb".into()),
        });
        assert_eq!(
            Request::decode(&bad_contact.encode()),
            Err(Malformed::InvalidContact)
        );

        // First > last in List response.
        let bad_range = Response::List(ListOutcome::Streams {
            position: 1,
            streams: vec![StreamRange {
                stream: StreamRef::numbered(StreamId([1; 32])),
                first: 10,
                last: 9,
            }],
        });
        assert_eq!(
            Response::decode(&bad_range.encode()),
            Err(Malformed::WrongNumber(10))
        );

        // Contents in the news that are too large for it, or empty.
        for (size, expected) in [
            (MAX_NEWS_PIECE_BYTES + 1, Malformed::TooLarge),
            (0, Malformed::EmptyPayload),
        ] {
            let news = Response::News(News::Pieces {
                tag: SpaceTag([1; 32]),
                position: 1,
                pieces: vec![NewsPiece {
                    stream: StreamRef::numbered(StreamId([2; 32])),
                    number: 1,
                    size: size as u32,
                    bytes: Some(vec![1; size]),
                }],
            });
            assert_eq!(Response::decode(&news.encode()), Err(expected));
        }
    }
}
