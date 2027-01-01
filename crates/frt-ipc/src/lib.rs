//! Typed, versioned IPC over `SOCK_SEQPACKET` Unix sockets and sealed shared memory.
//!
//! Two rules shape this crate:
//! - A service never blocks waiting on an app.
//! - A service never trusts bytes that an app can still modify.

#[cfg(feature = "arrow")]
pub mod arrow;
pub mod buffer;
pub mod channel;
#[path = "loop.rs"]
pub mod event_loop;
pub mod frame;
pub mod handle;
pub mod region;
pub mod socket;
pub mod staging;
pub mod transport;
pub mod wire;

#[cfg(feature = "arrow")]
pub use arrow::{
    ArrowIpcError, BatchDesc, BufferRef, ColumnDesc, PackedBatch, UnpackedBatch, data_type_of,
    pack_record_batch, pack_record_batch_in, unpack_record_batch,
};
pub use buffer::{
    BufferId, BufferPool, DEFAULT_MAX_BUFFER_POOL_BYTES, DEFAULT_MAX_BUFFERS, SealedBuffer,
    WritableBuffer,
};
pub use channel::{
    ChannelMode, ChannelState, CloseReason, DEFAULT_CALL_TIMEOUT, MAX_OPEN_CALLS,
    MAX_OUTBOUND_BYTES, MAX_OUTBOUND_HANDLES, ProtocolEvent,
};
pub use event_loop::{
    AppChannel, AppLoop, AppStream, ChannelId, IncomingCall, IncomingEvent, MAX_FRAMES_PER_ROUND,
    PendingCall, ServiceConfig, ServiceContext, ServiceHandle, ServiceHandler, ServiceLoop, Wait,
};
pub use frame::{
    CallError, Error, FLAG_CANCELLED, FLAG_END, FLAG_ERROR, FrameHeader, FrameKind, HEADER_LEN,
    Hello, MAX_HANDLES_PER_MESSAGE, MAX_MESSAGE_BYTES, MAX_PAYLOAD_BYTES, WIRE_VERSION,
};
pub use handle::{
    BufferFd, ChannelFd, FileFd, Handle, HandleError, HandleKind, HandleSet, RegionFd, StagingFd,
};
pub use region::{
    BatchId, BatchWriter, BufferSlice, DEDICATED_THRESHOLD_BYTES, DEFAULT_REGION_BYTES, GivenUp,
    Lane, MAX_GIVEN_UP_BYTES, MAX_POOL_BYTES, MappedRegion, NewRegion, REGION_ALIGN, RegionError,
    RegionId, RegionMap, RegionPool, RegionSlice, align_up,
};
pub use socket::{
    ChannelPair, ReceivedFrame, RecvBorrow, RecvError, RecvOutcome, SendError, Socket,
};
pub use staging::{
    DEFAULT_MAX_STAGING_AREAS, DEFAULT_MAX_STAGING_POOL_BYTES, StagingId, StagingPool,
    StagingSnapshot, WritableStaging, atomic_copy_to_vec,
};
pub use transport::{ClientStream, ClientTransport, TypedStream};
pub use wire::{
    Decoder, EncodeError, Encoder, HandleCursor, MAX_DEPTH, Malformed, Secret32, decode,
    decode_with_handles,
};

/// Coordinates unit-test `Command::spawn` (`fork`+`exec`) with in-process `F_SEAL_WRITE` tests
/// so another test thread cannot `fork()` during the brief window between `mmap(MAP_SHARED)` and
/// `madvise(MADV_DONTFORK)` and transiently inherit a writable VMA (which causes `EBUSY`).
#[cfg(test)]
pub(crate) static TEST_FORK_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());
