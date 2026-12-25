//! Typed, versioned IPC over `SOCK_SEQPACKET` Unix sockets and sealed shared memory.
//!
//! Two rules shape this crate:
//! - A service never blocks waiting on an app.
//! - A service never trusts bytes that an app can still modify.

pub mod channel;
#[path = "loop.rs"]
pub mod event_loop;
pub mod frame;
pub mod handle;
pub mod socket;
pub mod transport;
pub mod wire;

pub use channel::{
    ChannelMode, ChannelState, CloseReason, DEFAULT_CALL_TIMEOUT, MAX_OPEN_CALLS,
    MAX_OUTBOUND_BYTES, MAX_OUTBOUND_HANDLES, ProtocolEvent,
};
pub use event_loop::{
    AppChannel, AppLoop, AppStream, ChannelId, IncomingCall, IncomingEvent, ServiceConfig,
    ServiceContext, ServiceHandle, ServiceHandler, ServiceLoop,
};
pub use frame::{
    CallError, Error, FLAG_CANCELLED, FLAG_END, FLAG_ERROR, FrameHeader, FrameKind, HEADER_LEN,
    Hello, MAX_HANDLES_PER_MESSAGE, MAX_MESSAGE_BYTES, MAX_PAYLOAD_BYTES, WIRE_VERSION,
};
pub use handle::{
    BufferFd, ChannelFd, FileFd, Handle, HandleError, HandleKind, HandleSet, RegionFd, StagingFd,
};
pub use socket::{
    ChannelPair, ReceivedFrame, RecvBorrow, RecvError, RecvOutcome, SendError, Socket,
};
pub use transport::{ClientStream, ClientTransport, TypedStream};
pub use wire::{
    Decoder, EncodeError, Encoder, HandleCursor, MAX_DEPTH, Malformed, decode, decode_with_handles,
};
