//! 16-byte IPC frame header, flags, handshake payload and fixed wire errors.
//!
//! Layout (16 bytes, little-endian, at most [`MAX_MESSAGE_BYTES`] including header):
//! ```text
//! byte 0      version   u8     always 1 (wire framing version)
//! byte 1      kind      u8     0=Hello | 1=Call | 2=Reply | 3=Event | 4=Cancel | 5=Credit
//! byte 2..4   method    u16    method or event ID (0 for Hello / Cancel / Credit)
//! byte 4..8   call      u32    0 for Hello / Event; strictly increasing 1..=u32::MAX otherwise
//! byte 8      handles   u8     exact count of attached SCM_RIGHTS FDs (0..=16)
//! byte 9      flags     u8     bit 0=END, bit 1=ERROR, bit 2=CANCELLED (Reply only; rest 0)
//! byte 10..12 reserved  u16    always 0
//! byte 12..16 credit    u32    initial stream credit on Call, delta (>0) on Credit, 0 otherwise
//! ```

use std::fmt;

use crate::wire::Malformed;

/// Size of the fixed frame header in bytes.
pub const HEADER_LEN: usize = 16;
/// Maximum total message size on the wire, including the 16-byte header (`D1`).
pub const MAX_MESSAGE_BYTES: usize = 65_536;
/// Maximum payload bytes following the 16-byte header.
pub const MAX_PAYLOAD_BYTES: usize = MAX_MESSAGE_BYTES - HEADER_LEN;
/// Maximum attached `SCM_RIGHTS` file descriptors per message (`D1`).
pub const MAX_HANDLES_PER_MESSAGE: usize = 16;
/// Wire framing version (`D2`).
pub const WIRE_VERSION: u8 = 1;

/// Marks the final `Reply` frame of a call or stream.
pub const FLAG_END: u8 = 1 << 0;
/// Marks an error `Reply` (requires `FLAG_END`, mutually exclusive with `FLAG_CANCELLED`).
pub const FLAG_ERROR: u8 = 1 << 1;
/// Marks a cancelled `Reply` (requires `FLAG_END`, mutually exclusive with `FLAG_ERROR`, `D3`).
pub const FLAG_CANCELLED: u8 = 1 << 2;

const ALL_FLAGS: u8 = FLAG_END | FLAG_ERROR | FLAG_CANCELLED;

/// Kind of a framed message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    Hello = 0,
    Call = 1,
    Reply = 2,
    Event = 3,
    Cancel = 4,
    Credit = 5,
}

impl FrameKind {
    pub fn from_u8(raw: u8) -> Result<Self, Malformed> {
        match raw {
            0 => Ok(Self::Hello),
            1 => Ok(Self::Call),
            2 => Ok(Self::Reply),
            3 => Ok(Self::Event),
            4 => Ok(Self::Cancel),
            5 => Ok(Self::Credit),
            other => Err(Malformed::UnknownFrameKind(other)),
        }
    }
}

/// Fixed 10-variant wire error enum (section 2 of `specs/frt_ipc.md`, matching `frt-store::Answer`).
///
/// Carries no free text so services cannot leak hidden information across capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Error {
    Denied = 0,
    NotFound = 1,
    Invalid = 2,
    Busy = 3,
    Conflict = 4,
    TooLarge = 5,
    Timeout = 6,
    Revoked = 7,
    Closed = 8,
    Internal = 9,
}

impl Error {
    pub fn from_u8(raw: u8) -> Result<Self, Malformed> {
        match raw {
            0 => Ok(Self::Denied),
            1 => Ok(Self::NotFound),
            2 => Ok(Self::Invalid),
            3 => Ok(Self::Busy),
            4 => Ok(Self::Conflict),
            5 => Ok(Self::TooLarge),
            6 => Ok(Self::Timeout),
            7 => Ok(Self::Revoked),
            8 => Ok(Self::Closed),
            9 => Ok(Self::Internal),
            other => Err(Malformed::InvalidErrorCode(other)),
        }
    }

    pub fn to_u8(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

/// Error returned to an IPC caller.
///
/// `NotSupported` is local-only (returned without sending anything when a call uses a feature
/// above the negotiated interface version); `Cancelled` corresponds to `FLAG_CANCELLED` (`D3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallError {
    Service(Error),
    NotSupported,
    Cancelled,
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(err) => write!(f, "IPC error: {err}"),
            Self::NotSupported => write!(f, "IPC error: not supported by negotiated version"),
            Self::Cancelled => write!(f, "IPC error: call cancelled"),
        }
    }
}

impl std::error::Error for CallError {}

impl From<Error> for CallError {
    fn from(err: Error) -> Self {
        Self::Service(err)
    }
}

/// Handshake payload carried in a `Hello` frame (`D2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    pub interface_version: u16,
}

impl Hello {
    pub const ENCODED_LEN: usize = 2;

    pub fn encode(self) -> Result<[u8; 2], Malformed> {
        if self.interface_version == 0 {
            return Err(Malformed::UnsupportedInterfaceVersion(0));
        }
        Ok(self.interface_version.to_le_bytes())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() < Self::ENCODED_LEN {
            return Err(Malformed::Truncated);
        }
        if bytes.len() > Self::ENCODED_LEN {
            return Err(Malformed::BytesLeftOver);
        }
        let version = u16::from_le_bytes([bytes[0], bytes[1]]);
        if version == 0 {
            return Err(Malformed::UnsupportedInterfaceVersion(0));
        }
        Ok(Self {
            interface_version: version,
        })
    }
}

/// Decoded 16-byte IPC frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub kind: FrameKind,
    pub method: u16,
    pub call: u32,
    pub handles: u8,
    pub flags: u8,
    pub credit: u32,
}

impl FrameHeader {
    pub fn hello() -> Self {
        Self {
            kind: FrameKind::Hello,
            method: 0,
            call: 0,
            handles: 0,
            flags: 0,
            credit: 0,
        }
    }

    pub fn call(method: u16, call: u32, handles: u8, initial_credit: u32) -> Self {
        Self {
            kind: FrameKind::Call,
            method,
            call,
            handles,
            flags: 0,
            credit: initial_credit,
        }
    }

    pub fn reply(method: u16, call: u32, handles: u8, flags: u8) -> Self {
        Self {
            kind: FrameKind::Reply,
            method,
            call,
            handles,
            flags,
            credit: 0,
        }
    }

    pub fn reply_error(method: u16, call: u32) -> Self {
        Self::reply(method, call, 0, FLAG_END | FLAG_ERROR)
    }

    pub fn reply_cancelled(method: u16, call: u32) -> Self {
        Self::reply(method, call, 0, FLAG_END | FLAG_CANCELLED)
    }

    pub fn event(event_id: u16, handles: u8) -> Self {
        Self {
            kind: FrameKind::Event,
            method: event_id,
            call: 0,
            handles,
            flags: 0,
            credit: 0,
        }
    }

    pub fn cancel(call: u32) -> Self {
        Self {
            kind: FrameKind::Cancel,
            method: 0,
            call,
            handles: 0,
            flags: 0,
            credit: 0,
        }
    }

    pub fn credit(call: u32, delta: u32) -> Self {
        Self {
            kind: FrameKind::Credit,
            method: 0,
            call,
            handles: 0,
            flags: 0,
            credit: delta,
        }
    }

    pub fn is_end(&self) -> bool {
        (self.flags & FLAG_END) != 0
    }

    pub fn is_error(&self) -> bool {
        (self.flags & FLAG_ERROR) != 0
    }

    pub fn is_cancelled(&self) -> bool {
        (self.flags & FLAG_CANCELLED) != 0
    }

    /// Validate all structural invariants of this header.
    pub fn validate(&self) -> Result<(), Malformed> {
        if usize::from(self.handles) > MAX_HANDLES_PER_MESSAGE {
            return Err(Malformed::TooManyHandles(self.handles));
        }
        if (self.flags & !ALL_FLAGS) != 0 {
            return Err(Malformed::InvalidFlags(self.flags));
        }
        match self.kind {
            FrameKind::Hello => {
                if self.method != 0 {
                    return Err(Malformed::InvalidMethodId(self.method));
                }
                if self.call != 0 {
                    return Err(Malformed::InvalidCallId(self.call));
                }
                if self.handles != 0 {
                    return Err(Malformed::UnexpectedHandles);
                }
                if self.flags != 0 {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
                if self.credit != 0 {
                    return Err(Malformed::UnexpectedCredit(self.credit));
                }
            }
            FrameKind::Call => {
                if self.call == 0 {
                    return Err(Malformed::InvalidCallId(0));
                }
                if self.flags != 0 {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
            }
            FrameKind::Reply => {
                if self.call == 0 {
                    return Err(Malformed::InvalidCallId(0));
                }
                if self.credit != 0 {
                    return Err(Malformed::UnexpectedCredit(self.credit));
                }
                let is_err = self.is_error();
                let is_cancel = self.is_cancelled();
                if is_err && is_cancel {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
                if (is_err || is_cancel) && !self.is_end() {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
                if (is_err || is_cancel) && self.handles != 0 {
                    return Err(Malformed::UnexpectedHandles);
                }
            }
            FrameKind::Event => {
                if self.call != 0 {
                    return Err(Malformed::InvalidCallId(self.call));
                }
                if self.flags != 0 {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
                if self.credit != 0 {
                    return Err(Malformed::UnexpectedCredit(self.credit));
                }
            }
            FrameKind::Cancel => {
                if self.method != 0 {
                    return Err(Malformed::InvalidMethodId(self.method));
                }
                if self.call == 0 {
                    return Err(Malformed::InvalidCallId(0));
                }
                if self.handles != 0 {
                    return Err(Malformed::UnexpectedHandles);
                }
                if self.flags != 0 {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
                if self.credit != 0 {
                    return Err(Malformed::UnexpectedCredit(self.credit));
                }
            }
            FrameKind::Credit => {
                if self.method != 0 {
                    return Err(Malformed::InvalidMethodId(self.method));
                }
                if self.call == 0 {
                    return Err(Malformed::InvalidCallId(0));
                }
                if self.handles != 0 {
                    return Err(Malformed::UnexpectedHandles);
                }
                if self.flags != 0 {
                    return Err(Malformed::InvalidFlags(self.flags));
                }
                if self.credit == 0 {
                    return Err(Malformed::ZeroCredit);
                }
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<[u8; HEADER_LEN], Malformed> {
        self.validate()?;
        let mut out = [0u8; HEADER_LEN];
        out[0] = WIRE_VERSION;
        out[1] = self.kind as u8;
        out[2..4].copy_from_slice(&self.method.to_le_bytes());
        out[4..8].copy_from_slice(&self.call.to_le_bytes());
        out[8] = self.handles;
        out[9] = self.flags;
        // out[10..12] reserved = 0
        out[12..16].copy_from_slice(&self.credit.to_le_bytes());
        Ok(out)
    }

    pub fn decode(bytes: [u8; HEADER_LEN]) -> Result<Self, Malformed> {
        if bytes[0] != WIRE_VERSION {
            return Err(Malformed::UnsupportedWireVersion(bytes[0]));
        }
        let kind = FrameKind::from_u8(bytes[1])?;
        let method = u16::from_le_bytes([bytes[2], bytes[3]]);
        let call = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let handles = bytes[8];
        let flags = bytes[9];
        let reserved = u16::from_le_bytes([bytes[10], bytes[11]]);
        if reserved != 0 {
            return Err(Malformed::NonZeroReserved(reserved));
        }
        let credit = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let header = Self {
            kind,
            method,
            call,
            handles,
            flags,
            credit,
        };
        header.validate()?;
        Ok(header)
    }
}

/// Encode a wire [`Error`] payload (1 byte) for `Reply(END | ERROR)`.
pub fn encode_error_payload(err: Error) -> [u8; 1] {
    [err.to_u8()]
}

/// Decode a wire [`Error`] payload from `Reply(END | ERROR)`.
pub fn decode_error_payload(bytes: &[u8]) -> Result<Error, Malformed> {
    if bytes.is_empty() {
        return Err(Malformed::Truncated);
    }
    if bytes.len() > 1 {
        return Err(Malformed::BytesLeftOver);
    }
    Error::from_u8(bytes[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_headers_round_trip() {
        let cases = [
            FrameHeader::hello(),
            FrameHeader::call(3, 1, 0, 0),
            FrameHeader::call(7, 42, 2, 65_536),
            FrameHeader::reply(3, 1, 0, 0),
            FrameHeader::reply(3, 1, 1, FLAG_END),
            FrameHeader::reply_error(3, 1),
            FrameHeader::reply_cancelled(3, 1),
            FrameHeader::event(5, 1),
            FrameHeader::cancel(9),
            FrameHeader::credit(9, 4096),
        ];
        for h in cases {
            let encoded = h.encode().unwrap();
            assert_eq!(FrameHeader::decode(encoded), Ok(h));
        }
    }

    #[test]
    fn invalid_header_fields_are_rejected() {
        let base = FrameHeader::call(1, 1, 0, 0).encode().unwrap();

        // Wrong wire version.
        let mut bad = base;
        bad[0] = 2;
        assert_eq!(
            FrameHeader::decode(bad),
            Err(Malformed::UnsupportedWireVersion(2))
        );

        // Unknown kind.
        let mut bad = base;
        bad[1] = 6;
        assert_eq!(
            FrameHeader::decode(bad),
            Err(Malformed::UnknownFrameKind(6))
        );

        // Non-zero reserved bytes.
        let mut bad = base;
        bad[10] = 1;
        assert_eq!(FrameHeader::decode(bad), Err(Malformed::NonZeroReserved(1)));

        // Unknown flag bit.
        let mut bad = FrameHeader::reply(1, 1, 0, FLAG_END).encode().unwrap();
        bad[9] |= 1 << 3;
        assert_eq!(
            FrameHeader::decode(bad),
            Err(Malformed::InvalidFlags(FLAG_END | (1 << 3)))
        );

        // Flags on non-Reply.
        let mut bad = base;
        bad[9] = FLAG_END;
        assert_eq!(
            FrameHeader::decode(bad),
            Err(Malformed::InvalidFlags(FLAG_END))
        );

        // ERROR without END.
        let mut bad = FrameHeader::reply(1, 1, 0, FLAG_END).encode().unwrap();
        bad[9] = FLAG_ERROR;
        assert_eq!(
            FrameHeader::decode(bad),
            Err(Malformed::InvalidFlags(FLAG_ERROR))
        );

        // ERROR + CANCELLED mutually exclusive.
        let mut bad = FrameHeader::reply(1, 1, 0, FLAG_END).encode().unwrap();
        bad[9] = FLAG_END | FLAG_ERROR | FLAG_CANCELLED;
        assert_eq!(
            FrameHeader::decode(bad),
            Err(Malformed::InvalidFlags(
                FLAG_END | FLAG_ERROR | FLAG_CANCELLED
            ))
        );

        // Handles on ERROR reply.
        let mut bad = FrameHeader::reply_error(1, 1).encode().unwrap();
        bad[8] = 1;
        assert_eq!(FrameHeader::decode(bad), Err(Malformed::UnexpectedHandles));

        // Too many handles (> 16).
        let mut bad = base;
        bad[8] = 17;
        assert_eq!(FrameHeader::decode(bad), Err(Malformed::TooManyHandles(17)));

        // Call ID 0 on Call / Reply / Cancel / Credit.
        let mut bad = base;
        bad[4..8].fill(0);
        assert_eq!(FrameHeader::decode(bad), Err(Malformed::InvalidCallId(0)));

        // Non-zero call ID on Hello / Event.
        let mut bad = FrameHeader::hello().encode().unwrap();
        bad[4] = 1;
        assert_eq!(FrameHeader::decode(bad), Err(Malformed::InvalidCallId(1)));

        // Zero credit on Credit frame.
        let mut bad = FrameHeader::credit(1, 100).encode().unwrap();
        bad[12..16].fill(0);
        assert_eq!(FrameHeader::decode(bad), Err(Malformed::ZeroCredit));
    }

    #[test]
    fn hello_and_error_payloads() {
        assert_eq!(
            Hello {
                interface_version: 0
            }
            .encode(),
            Err(Malformed::UnsupportedInterfaceVersion(0))
        );
        let b = Hello {
            interface_version: 3,
        }
        .encode()
        .unwrap();
        assert_eq!(
            Hello::decode(&b),
            Ok(Hello {
                interface_version: 3
            })
        );
        assert_eq!(
            Hello::decode(&[0, 0]),
            Err(Malformed::UnsupportedInterfaceVersion(0))
        );
        assert_eq!(Hello::decode(&[1]), Err(Malformed::Truncated));
        assert_eq!(Hello::decode(&[1, 0, 0]), Err(Malformed::BytesLeftOver));

        for raw in 0..=9u8 {
            let err = Error::from_u8(raw).unwrap();
            assert_eq!(decode_error_payload(&encode_error_payload(err)), Ok(err));
        }
        assert_eq!(
            decode_error_payload(&[10]),
            Err(Malformed::InvalidErrorCode(10))
        );
        assert_eq!(decode_error_payload(&[]), Err(Malformed::Truncated));
        assert_eq!(decode_error_payload(&[0, 0]), Err(Malformed::BytesLeftOver));
    }
}
