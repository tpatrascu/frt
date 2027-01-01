//! Canonical little-endian wire encoder and decoder.
//!
//! Follows section 3.1 and section 4 of `specs/frt_ipc.md`:
//! - Every value has a single canonical encoding; the decoder rejects any deviation.
//! - Every length is checked against remaining bytes before allocating.
//! - Nesting depth (`record`, `[T]`, `T?`, union) is bounded at [`MAX_DEPTH`] (8).
//! - Attached handles must be consumed in strict canonical order (`0, 1, ...`), matching their
//!   declared kind, with none unused and none referenced twice.

use std::fmt;
use std::os::fd::OwnedFd;

use crate::frame::{MAX_HANDLES_PER_MESSAGE, MAX_PAYLOAD_BYTES};
use crate::handle::{Handle, HandleKind, HandleSet};

/// Maximum nesting depth of composite wire values (`record`, `[T]`, `T?`, union).
pub const MAX_DEPTH: usize = 8;

/// Why a wire frame or message payload is malformed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    TooLarge,
    Truncated,
    BytesLeftOver,
    TooDeep,
    InvalidBool(u8),
    InvalidOptionTag(u8),
    InvalidText,
    UnknownCase(u16),
    UnknownMethod(u16),
    UnknownEvent(u16),
    UnsupportedWireVersion(u8),
    UnsupportedInterfaceVersion(u16),
    UnknownFrameKind(u8),
    NonZeroReserved(u16),
    InvalidFlags(u8),
    InvalidCallId(u32),
    InvalidMethodId(u16),
    ZeroCredit,
    UnexpectedCredit(u32),
    /// More of a stream than the receiver has allowed.
    NoCredit(u32),
    TooManyHandles(u8),
    UnexpectedHandles,
    HandleCountMismatch {
        header: u8,
        received: usize,
    },
    InvalidHandleIndex(u8),
    DuplicateHandleIndex(u8),
    HandleOrder {
        expected: u8,
        got: u8,
    },
    UnusedHandles(usize),
    InvalidHandle(HandleKind),
    InvalidErrorCode(u8),
    MessageTruncated,
    HandlesTruncated,
    FeatureAboveVersion {
        required: u16,
        negotiated: u16,
    },
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed IPC message: {self:?}")
    }
}

impl std::error::Error for Malformed {}

/// Why encoding an outgoing value failed locally before sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    TooLarge,
    TooManyHandles,
    TooDeep,
    NotSupported,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IPC encode error: {self:?}")
    }
}

impl std::error::Error for EncodeError {}

/// Secret bytes, such as the seed of a key. On the wire, they are like any 32 bytes, but nobody
/// sees them by printing a message or a record.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret32(pub [u8; 32]);

impl fmt::Debug for Secret32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret32(<redacted>)")
    }
}

/// Canonical wire encoder for message payloads and attached handles.
#[derive(Debug)]
pub struct Encoder {
    buf: Vec<u8>,
    handles: HandleSet,
    depth: usize,
    max_bytes: usize,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    pub fn new() -> Self {
        Self::with_max_bytes(MAX_PAYLOAD_BYTES)
    }

    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            handles: HandleSet::new(),
            depth: 0,
            max_bytes,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn handles_len(&self) -> usize {
        self.handles.len()
    }

    pub fn into_parts(self) -> (Vec<u8>, HandleSet) {
        (self.buf, self.handles)
    }

    fn reserve_bytes(&mut self, additional: usize) -> Result<(), EncodeError> {
        let new_len = self
            .buf
            .len()
            .checked_add(additional)
            .ok_or(EncodeError::TooLarge)?;
        if new_len > self.max_bytes {
            return Err(EncodeError::TooLarge);
        }
        Ok(())
    }

    fn push_slice(&mut self, bytes: &[u8]) -> Result<(), EncodeError> {
        self.reserve_bytes(bytes.len())?;
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn enter_depth(&mut self) -> Result<(), EncodeError> {
        if self.depth >= MAX_DEPTH {
            return Err(EncodeError::TooDeep);
        }
        self.depth += 1;
        Ok(())
    }

    pub fn write_bool(&mut self, value: bool) -> Result<(), EncodeError> {
        self.push_slice(&[u8::from(value)])
    }

    pub fn write_u8(&mut self, value: u8) -> Result<(), EncodeError> {
        self.push_slice(&[value])
    }

    pub fn write_u16(&mut self, value: u16) -> Result<(), EncodeError> {
        self.push_slice(&value.to_le_bytes())
    }

    pub fn write_u32(&mut self, value: u32) -> Result<(), EncodeError> {
        self.push_slice(&value.to_le_bytes())
    }

    pub fn write_u64(&mut self, value: u64) -> Result<(), EncodeError> {
        self.push_slice(&value.to_le_bytes())
    }

    pub fn write_i32(&mut self, value: i32) -> Result<(), EncodeError> {
        self.push_slice(&value.to_le_bytes())
    }

    pub fn write_i64(&mut self, value: i64) -> Result<(), EncodeError> {
        self.push_slice(&value.to_le_bytes())
    }

    pub fn write_f32(&mut self, value: f32) -> Result<(), EncodeError> {
        self.push_slice(&value.to_bits().to_le_bytes())
    }

    pub fn write_f64(&mut self, value: f64) -> Result<(), EncodeError> {
        self.push_slice(&value.to_bits().to_le_bytes())
    }

    pub fn write_fixed_bytes<const N: usize>(
        &mut self,
        bytes: &[u8; N],
    ) -> Result<(), EncodeError> {
        self.push_slice(bytes)
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), EncodeError> {
        let len = u32::try_from(bytes.len()).map_err(|_| EncodeError::TooLarge)?;
        self.reserve_bytes(4 + bytes.len())?;
        self.buf.extend_from_slice(&len.to_le_bytes());
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    pub fn write_text(&mut self, text: &str) -> Result<(), EncodeError> {
        self.write_bytes(text.as_bytes())
    }

    /// Attach a typed handle and emit its canonical `u8` index.
    pub fn write_handle<H: Handle>(&mut self, handle: H) -> Result<(), EncodeError> {
        if self.handles.len() >= MAX_HANDLES_PER_MESSAGE {
            return Err(EncodeError::TooManyHandles);
        }
        self.reserve_bytes(1)?;
        let idx = self
            .handles
            .push(handle.into_owned_fd())
            .map_err(|_| EncodeError::TooManyHandles)?;
        self.buf.push(idx);
        Ok(())
    }

    /// Write a length-prefixed record (`u32` byte length, then fields).
    pub fn write_record(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        self.enter_depth()?;
        let res = self.write_length_prefixed(f);
        self.depth -= 1;
        res
    }

    /// Write a union (`u16` case number, then a length-prefixed record).
    ///
    /// Counts as a single nesting level.
    pub fn write_union(
        &mut self,
        case: u16,
        f: impl FnOnce(&mut Self) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        self.enter_depth()?;
        let res = (|| {
            self.write_u16(case)?;
            self.write_length_prefixed(f)
        })();
        self.depth -= 1;
        res
    }

    /// Write an optional value (`0` for `None`, `1` followed by the value for `Some`).
    pub fn write_option<T>(
        &mut self,
        value: Option<T>,
        f: impl FnOnce(&mut Self, T) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        self.enter_depth()?;
        let res = match value {
            None => self.write_u8(0),
            Some(inner) => {
                self.write_u8(1)?;
                f(self, inner)
            }
        };
        self.depth -= 1;
        res
    }

    /// Write a list (`u32` element count, then elements in order).
    pub fn write_list<I>(
        &mut self,
        items: I,
        mut f: impl FnMut(&mut Self, I::Item) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError>
    where
        I: IntoIterator,
        I::IntoIter: ExactSizeIterator,
    {
        self.enter_depth()?;
        let iter = items.into_iter();
        let res = (|| {
            let count = u32::try_from(iter.len()).map_err(|_| EncodeError::TooLarge)?;
            self.write_u32(count)?;
            for item in iter {
                f(self, item)?;
            }
            Ok(())
        })();
        self.depth -= 1;
        res
    }

    fn write_length_prefixed(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<(), EncodeError>,
    ) -> Result<(), EncodeError> {
        self.reserve_bytes(4)?;
        let len_pos = self.buf.len();
        self.buf.extend_from_slice(&[0; 4]);
        let start = self.buf.len();
        f(self)?;
        let body_len = self.buf.len() - start;
        let len_u32 = u32::try_from(body_len).map_err(|_| EncodeError::TooLarge)?;
        self.buf[len_pos..len_pos + 4].copy_from_slice(&len_u32.to_le_bytes());
        Ok(())
    }
}

/// Tracks attached handles during decoding to guarantee single, ordered, complete consumption.
#[derive(Debug)]
pub struct HandleCursor {
    handles: HandleSet,
    next: usize,
}

impl HandleCursor {
    pub fn new(handles: HandleSet) -> Self {
        Self { handles, next: 0 }
    }

    /// Claim the next handle at canonical index `idx`.
    pub fn take_next(&mut self, idx: u8) -> Result<OwnedFd, Malformed> {
        let idx_usize = usize::from(idx);
        if idx_usize >= self.handles.len() {
            return Err(Malformed::InvalidHandleIndex(idx));
        }
        if idx_usize < self.next {
            return Err(Malformed::DuplicateHandleIndex(idx));
        }
        if idx_usize != self.next {
            return Err(Malformed::HandleOrder {
                expected: self.next as u8,
                got: idx,
            });
        }
        self.next += 1;
        self.handles
            .take(idx_usize)
            .ok_or(Malformed::DuplicateHandleIndex(idx))
    }

    /// Verify that every attached handle has been claimed.
    pub fn finish(&self) -> Result<(), Malformed> {
        let unused = self.handles.len().saturating_sub(self.next);
        if unused == 0 {
            Ok(())
        } else {
            Err(Malformed::UnusedHandles(unused))
        }
    }
}

/// Canonical wire decoder for untrusted message payloads.
pub struct Decoder<'a, 'h> {
    bytes: &'a [u8],
    handles: &'h mut HandleCursor,
    depth: usize,
}

impl<'a, 'h> Decoder<'a, 'h> {
    pub fn new(bytes: &'a [u8], handles: &'h mut HandleCursor) -> Self {
        Self {
            bytes,
            handles,
            depth: 0,
        }
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len()
    }

    pub fn depth(&self) -> usize {
        self.depth
    }

    fn enter_depth(&self) -> Result<usize, Malformed> {
        let next = self.depth + 1;
        if next > MAX_DEPTH {
            Err(Malformed::TooDeep)
        } else {
            Ok(next)
        }
    }

    pub fn read_array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let (array, rest) = self.bytes.split_first_chunk().ok_or(Malformed::Truncated)?;
        self.bytes = rest;
        Ok(*array)
    }

    pub fn read_bool(&mut self) -> Result<bool, Malformed> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(Malformed::InvalidBool(other)),
        }
    }

    pub fn read_u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.read_array::<1>()?[0])
    }

    pub fn read_u16(&mut self) -> Result<u16, Malformed> {
        Ok(u16::from_le_bytes(self.read_array()?))
    }

    pub fn read_u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.read_array()?))
    }

    pub fn read_u64(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from_le_bytes(self.read_array()?))
    }

    pub fn read_i32(&mut self) -> Result<i32, Malformed> {
        Ok(i32::from_le_bytes(self.read_array()?))
    }

    pub fn read_i64(&mut self) -> Result<i64, Malformed> {
        Ok(i64::from_le_bytes(self.read_array()?))
    }

    pub fn read_f32(&mut self) -> Result<f32, Malformed> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    pub fn read_f64(&mut self) -> Result<f64, Malformed> {
        Ok(f64::from_bits(self.read_u64()?))
    }

    pub fn read_fixed_bytes<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        self.read_array()
    }

    pub fn read_bytes_slice(&mut self) -> Result<&'a [u8], Malformed> {
        let len = self.read_u32()? as usize;
        let (slice, rest) = self
            .bytes
            .split_at_checked(len)
            .ok_or(Malformed::Truncated)?;
        self.bytes = rest;
        Ok(slice)
    }

    pub fn read_bytes(&mut self) -> Result<Vec<u8>, Malformed> {
        Ok(self.read_bytes_slice()?.to_vec())
    }

    pub fn read_text(&mut self) -> Result<String, Malformed> {
        let slice = self.read_bytes_slice()?;
        let text = std::str::from_utf8(slice).map_err(|_| Malformed::InvalidText)?;
        Ok(text.to_owned())
    }

    /// Claim and validate the next handle of kind `H`.
    pub fn read_handle<H: Handle>(&mut self) -> Result<H, Malformed> {
        let idx = self.read_u8()?;
        let fd = self.handles.take_next(idx)?;
        H::from_received(fd).map_err(|_| Malformed::InvalidHandle(H::KIND))
    }

    /// Decode a length-prefixed record and verify zero bytes remain inside it.
    pub fn read_record<T>(
        &mut self,
        f: impl FnOnce(&mut Decoder<'a, '_>) -> Result<T, Malformed>,
    ) -> Result<T, Malformed> {
        let next_depth = self.enter_depth()?;
        let len = self.read_u32()? as usize;
        let (rec_bytes, rest) = self
            .bytes
            .split_at_checked(len)
            .ok_or(Malformed::Truncated)?;
        self.bytes = rest;
        let mut sub = Decoder {
            bytes: rec_bytes,
            handles: self.handles,
            depth: next_depth,
        };
        let value = f(&mut sub)?;
        sub.end()?;
        Ok(value)
    }

    /// Decode a union (`u16` case + length-prefixed record) as a single nesting level.
    pub fn read_union<T>(
        &mut self,
        f: impl FnOnce(u16, &mut Decoder<'a, '_>) -> Result<T, Malformed>,
    ) -> Result<T, Malformed> {
        let next_depth = self.enter_depth()?;
        let case = self.read_u16()?;
        let len = self.read_u32()? as usize;
        let (rec_bytes, rest) = self
            .bytes
            .split_at_checked(len)
            .ok_or(Malformed::Truncated)?;
        self.bytes = rest;
        let mut sub = Decoder {
            bytes: rec_bytes,
            handles: self.handles,
            depth: next_depth,
        };
        let value = f(case, &mut sub)?;
        sub.end()?;
        Ok(value)
    }

    /// Decode an optional value (`0` -> `None`, `1` -> `Some`).
    pub fn read_option<T>(
        &mut self,
        f: impl FnOnce(&mut Decoder<'a, '_>) -> Result<T, Malformed>,
    ) -> Result<Option<T>, Malformed> {
        let next_depth = self.enter_depth()?;
        match self.read_u8()? {
            0 => Ok(None),
            1 => {
                let mut sub = Decoder {
                    bytes: self.bytes,
                    handles: self.handles,
                    depth: next_depth,
                };
                let value = f(&mut sub)?;
                self.bytes = sub.bytes;
                Ok(Some(value))
            }
            tag => Err(Malformed::InvalidOptionTag(tag)),
        }
    }

    /// Decode a list (`u32` count, then elements), checking `count <= remaining / min_element_size`
    /// before allocating.
    pub fn read_list<T>(
        &mut self,
        min_element_size: usize,
        mut f: impl FnMut(&mut Decoder<'a, '_>) -> Result<T, Malformed>,
    ) -> Result<Vec<T>, Malformed> {
        let next_depth = self.enter_depth()?;
        let count = self.read_u32()? as usize;
        let min_size = min_element_size.max(1);
        if count > self.bytes.len() / min_size {
            return Err(Malformed::Truncated);
        }
        let mut out = Vec::with_capacity(count);
        let mut sub = Decoder {
            bytes: self.bytes,
            handles: self.handles,
            depth: next_depth,
        };
        for _ in 0..count {
            out.push(f(&mut sub)?);
        }
        self.bytes = sub.bytes;
        Ok(out)
    }

    /// Verify zero bytes remain in the current buffer or record.
    pub fn end(&self) -> Result<(), Malformed> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(Malformed::BytesLeftOver)
        }
    }

    /// Verify zero bytes remain AND every attached handle was consumed.
    pub fn finish(&self) -> Result<(), Malformed> {
        self.end()?;
        self.handles.finish()
    }
}

/// Decode a payload with attached handles, enforcing exact consumption of bytes and handles.
pub fn decode_with_handles<T>(
    bytes: &[u8],
    handles: HandleSet,
    f: impl FnOnce(&mut Decoder<'_, '_>) -> Result<T, Malformed>,
) -> Result<T, Malformed> {
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(Malformed::TooLarge);
    }
    let mut cursor = HandleCursor::new(handles);
    let mut dec = Decoder::new(bytes, &mut cursor);
    let value = f(&mut dec)?;
    dec.finish()?;
    Ok(value)
}

/// Decode a payload without attached handles, enforcing zero trailing bytes.
pub fn decode<T>(
    bytes: &[u8],
    f: impl FnOnce(&mut Decoder<'_, '_>) -> Result<T, Malformed>,
) -> Result<T, Malformed> {
    decode_with_handles(bytes, HandleSet::new(), f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handle::{
        BUFFER_WRITABLE_SEALS, REGION_REQUIRED_SEALS, RegionFd, add_seals, create_memfd,
    };
    use std::os::fd::AsFd;

    #[derive(Debug, Clone)]
    struct AllTypes {
        flag: bool,
        a: u8,
        b: u16,
        c: u32,
        d: u64,
        e: i32,
        f: i64,
        g: f32,
        h: f64,
        hash: [u8; 32],
        text: String,
        raw: Vec<u8>,
        opt: Option<u32>,
        list: Vec<u16>,
        choice: Choice,
    }

    #[derive(Debug, Clone)]
    enum Choice {
        Empty,
        Pair(u32, String),
    }

    impl AllTypes {
        fn encode(&self, enc: &mut Encoder) -> Result<(), EncodeError> {
            enc.write_record(|enc| {
                enc.write_bool(self.flag)?;
                enc.write_u8(self.a)?;
                enc.write_u16(self.b)?;
                enc.write_u32(self.c)?;
                enc.write_u64(self.d)?;
                enc.write_i32(self.e)?;
                enc.write_i64(self.f)?;
                enc.write_f32(self.g)?;
                enc.write_f64(self.h)?;
                enc.write_fixed_bytes(&self.hash)?;
                enc.write_text(&self.text)?;
                enc.write_bytes(&self.raw)?;
                enc.write_option(self.opt, |enc, v| enc.write_u32(v))?;
                enc.write_list(&self.list, |enc, &v| enc.write_u16(v))?;
                match &self.choice {
                    Choice::Empty => enc.write_union(0, |_| Ok(())),
                    Choice::Pair(n, s) => enc.write_union(1, |enc| {
                        enc.write_u32(*n)?;
                        enc.write_text(s)
                    }),
                }
            })
        }

        fn decode(dec: &mut Decoder<'_, '_>) -> Result<Self, Malformed> {
            dec.read_record(|dec| {
                Ok(Self {
                    flag: dec.read_bool()?,
                    a: dec.read_u8()?,
                    b: dec.read_u16()?,
                    c: dec.read_u32()?,
                    d: dec.read_u64()?,
                    e: dec.read_i32()?,
                    f: dec.read_i64()?,
                    g: dec.read_f32()?,
                    h: dec.read_f64()?,
                    hash: dec.read_fixed_bytes()?,
                    text: dec.read_text()?,
                    raw: dec.read_bytes()?,
                    opt: dec.read_option(|dec| dec.read_u32())?,
                    list: dec.read_list(2, |dec| dec.read_u16())?,
                    choice: dec.read_union(|case, dec| match case {
                        0 => Ok(Choice::Empty),
                        1 => Ok(Choice::Pair(dec.read_u32()?, dec.read_text()?)),
                        other => Err(Malformed::UnknownCase(other)),
                    })?,
                })
            })
        }
    }

    #[test]
    fn round_trip_every_wire_type() {
        let sample = AllTypes {
            flag: true,
            a: 0xab,
            b: 0x1234,
            c: 0xdead_beef,
            d: u64::MAX,
            e: i32::MIN,
            f: -42,
            g: f32::from_bits(0x7fc0_1234), // non-canonical NaN bit pattern preserved
            h: -0.0,
            hash: [7u8; 32],
            text: "hello äöü 🦀".into(),
            raw: vec![0, 1, 2, 255],
            opt: Some(99),
            list: vec![1, 2, 3, 4],
            choice: Choice::Pair(7, "world".into()),
        };
        let mut enc = Encoder::new();
        sample.encode(&mut enc).unwrap();
        let (bytes, handles) = enc.into_parts();
        assert!(handles.is_empty());

        let decoded = decode(&bytes, AllTypes::decode).unwrap();
        let mut enc2 = Encoder::new();
        decoded.encode(&mut enc2).unwrap();
        assert_eq!(enc2.bytes(), bytes.as_slice());
        assert_eq!(decoded.g.to_bits(), sample.g.to_bits());
        assert_eq!(decoded.h.to_bits(), sample.h.to_bits());
    }

    #[test]
    fn depth_8_succeeds_and_depth_9_fails() {
        // Recursive nested records: depth N wraps a single u8 at the leaf.
        fn encode_nested(depth: usize) -> Vec<u8> {
            // Build raw bytes directly so we can craft depth 9 too.
            let mut cur = vec![42u8];
            for _ in 0..depth {
                let mut next = Vec::with_capacity(4 + cur.len());
                next.extend_from_slice(&(cur.len() as u32).to_le_bytes());
                next.extend_from_slice(&cur);
                cur = next;
            }
            cur
        }

        fn decode_nested(
            dec: &mut Decoder<'_, '_>,
            remaining_levels: usize,
        ) -> Result<u8, Malformed> {
            if remaining_levels == 0 {
                dec.read_u8()
            } else {
                dec.read_record(|dec| decode_nested(dec, remaining_levels - 1))
            }
        }

        let d8 = encode_nested(8);
        assert_eq!(decode(&d8, |dec| decode_nested(dec, 8)), Ok(42));

        let d9 = encode_nested(9);
        assert_eq!(
            decode(&d9, |dec| decode_nested(dec, 9)),
            Err(Malformed::TooDeep)
        );

        // Encoder also enforces depth 8.
        fn enc_rec(enc: &mut Encoder, levels: usize) -> Result<(), EncodeError> {
            if levels == 0 {
                enc.write_u8(1)
            } else {
                enc.write_record(|enc| enc_rec(enc, levels - 1))
            }
        }
        let mut e8 = Encoder::new();
        enc_rec(&mut e8, 8).unwrap();
        let mut e9 = Encoder::new();
        assert_eq!(enc_rec(&mut e9, 9), Err(EncodeError::TooDeep));
    }

    #[test]
    fn trailing_bytes_invalid_bool_utf8_and_claimed_list_rejected() {
        let mut enc = Encoder::new();
        enc.write_record(|enc| enc.write_bool(true)).unwrap();
        let bytes = enc.bytes().to_vec();

        // Trailing byte after record.
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(
            decode(&extra, |dec| dec.read_record(|dec| dec.read_bool())),
            Err(Malformed::BytesLeftOver)
        );

        // Trailing byte inside record.
        let inner_extra = [2u8, 0, 0, 0, 1, 0];
        assert_eq!(
            decode(&inner_extra, |dec| dec.read_record(|dec| dec.read_bool())),
            Err(Malformed::BytesLeftOver)
        );

        // Invalid bool value.
        let bad_bool = [1u8, 0, 0, 0, 2];
        assert_eq!(
            decode(&bad_bool, |dec| dec.read_record(|dec| dec.read_bool())),
            Err(Malformed::InvalidBool(2))
        );

        // Invalid UTF-8.
        let bad_utf8 = [2u8, 0, 0, 0, 0xff, 0xfe];
        assert_eq!(
            decode(&bad_utf8, |dec| dec.read_text()),
            Err(Malformed::InvalidText)
        );

        // Claimed huge list count without backing bytes must fail immediately without OOM.
        let huge_list = [0xff, 0xff, 0xff, 0x7f, 1, 2, 3, 4];
        assert_eq!(
            decode(&huge_list, |dec| dec.read_list(1, |dec| dec.read_u8())),
            Err(Malformed::Truncated)
        );
    }

    #[test]
    fn handles_require_exact_once_canonical_consumption_and_kind() {
        let make_region = || {
            let fd = create_memfd(c"wire-reg", 4096).unwrap();
            add_seals(fd.as_fd(), REGION_REQUIRED_SEALS).unwrap();
            RegionFd::from_received(fd).unwrap()
        };

        let mut enc = Encoder::new();
        enc.write_record(|enc| {
            enc.write_handle(make_region())?;
            enc.write_handle(make_region())
        })
        .unwrap();
        let (bytes, handles) = enc.into_parts();
        assert_eq!(handles.len(), 2);

        // Normal decode succeeds.
        let (r1, r2) = decode_with_handles(&bytes, handles, |dec| {
            dec.read_record(|dec| {
                Ok((
                    dec.read_handle::<RegionFd>()?,
                    dec.read_handle::<RegionFd>()?,
                ))
            })
        })
        .unwrap();
        assert_eq!(r1.size(), 4096);
        assert_eq!(r2.size(), 4096);

        // Duplicate handle index [0, 0] with 2 handles fails.
        let mut dup_handles = HandleSet::new();
        dup_handles.push(make_region().into_owned_fd()).unwrap();
        dup_handles.push(make_region().into_owned_fd()).unwrap();
        let dup_bytes = [2u8, 0, 0, 0, 0, 0];
        assert_eq!(
            decode_with_handles(&dup_bytes, dup_handles, |dec| {
                dec.read_record(|dec| {
                    Ok((
                        dec.read_handle::<RegionFd>()?,
                        dec.read_handle::<RegionFd>()?,
                    ))
                })
            })
            .unwrap_err(),
            Malformed::DuplicateHandleIndex(0)
        );

        // Out-of-order handle index [1, 0] fails.
        let mut ooo_handles = HandleSet::new();
        ooo_handles.push(make_region().into_owned_fd()).unwrap();
        ooo_handles.push(make_region().into_owned_fd()).unwrap();
        let ooo_bytes = [2u8, 0, 0, 0, 1, 0];
        assert_eq!(
            decode_with_handles(&ooo_bytes, ooo_handles, |dec| {
                dec.read_record(|dec| {
                    Ok((
                        dec.read_handle::<RegionFd>()?,
                        dec.read_handle::<RegionFd>()?,
                    ))
                })
            })
            .unwrap_err(),
            Malformed::HandleOrder {
                expected: 0,
                got: 1,
            }
        );

        // Unconsumed extra handle fails.
        let mut extra_handles = HandleSet::new();
        extra_handles.push(make_region().into_owned_fd()).unwrap();
        extra_handles.push(make_region().into_owned_fd()).unwrap();
        let one_bytes = [1u8, 0, 0, 0, 0];
        assert_eq!(
            decode_with_handles(&one_bytes, extra_handles, |dec| {
                dec.read_record(|dec| dec.read_handle::<RegionFd>())
            })
            .unwrap_err(),
            Malformed::UnusedHandles(1)
        );

        // Wrong handle kind fails (buffer without F_SEAL_FUTURE_WRITE passed as RegionFd).
        let buf_fd = create_memfd(c"wire-buf", 4096).unwrap();
        add_seals(buf_fd.as_fd(), BUFFER_WRITABLE_SEALS).unwrap();
        let mut wrong_handles = HandleSet::new();
        wrong_handles.push(buf_fd).unwrap();
        assert_eq!(
            decode_with_handles(&one_bytes, wrong_handles, |dec| {
                dec.read_record(|dec| dec.read_handle::<RegionFd>())
            })
            .unwrap_err(),
            Malformed::InvalidHandle(HandleKind::Region)
        );
    }

    #[test]
    fn single_byte_mutations_are_canonical_and_never_panic() {
        let sample = AllTypes {
            flag: true,
            a: 1,
            b: 2,
            c: 3,
            d: 4,
            e: -5,
            f: -6,
            g: 1.5,
            h: -2.25,
            hash: [9; 32],
            text: "abc".into(),
            raw: vec![10, 20],
            opt: Some(7),
            list: vec![1, 2],
            choice: Choice::Pair(8, "xy".into()),
        };
        let mut enc = Encoder::new();
        sample.encode(&mut enc).unwrap();
        let bytes = enc.bytes().to_vec();

        for len in 0..bytes.len() {
            assert!(decode(&bytes[..len], AllTypes::decode).is_err());
        }
        for at in 0..bytes.len() {
            for val in [0u8, 1, 2, 127, 255] {
                let mut mutated = bytes.clone();
                mutated[at] = val;
                if let Ok(other) = decode(&mutated, AllTypes::decode) {
                    let mut re = Encoder::new();
                    other.encode(&mut re).unwrap();
                    assert_eq!(re.bytes(), mutated.as_slice());
                }
            }
        }
    }
}
