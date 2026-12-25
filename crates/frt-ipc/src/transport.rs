//! Transport traits shared between generated IPC clients and runtime channel implementations.

use std::marker::PhantomData;

use crate::frame::{CallError, Error};
use crate::handle::HandleSet;
use crate::wire::{Decoder, Malformed, decode_with_handles};

/// Client-side transport implemented by channel clients (e.g. `epoll`-backed channels or direct
/// test transports).
pub trait ClientTransport {
    type Stream: ClientStream;

    /// Interface version negotiated during the `Hello` handshake (`min(local, peer)`).
    fn negotiated_version(&self) -> u16;

    /// Issue a unary call and return the raw reply payload and attached handles.
    fn call_unary(
        &self,
        method: u16,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<(Vec<u8>, HandleSet), CallError>;

    /// Issue a streaming call with `initial_credit` bytes of flow-control credit.
    fn call_stream(
        &self,
        method: u16,
        initial_credit: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<Self::Stream, CallError>;
}

/// Active client-side stream handle for receiving streamed reply items.
pub trait ClientStream {
    fn negotiated_version(&self) -> u16;

    /// Wait for the next raw item frame, returning `Ok(None)` when the stream finishes cleanly.
    fn next_raw(&mut self) -> Result<Option<(Vec<u8>, HandleSet)>, CallError>;

    /// Grant additional byte credit to the service (`bytes > 0`).
    fn grant_credit(&mut self, bytes: u32) -> Result<(), CallError>;

    /// Request early cancellation of the stream.
    fn cancel(&mut self) -> Result<(), CallError>;
}

/// Typed wrapper around a [`ClientStream`] produced by generated clients.
pub struct TypedStream<S, T> {
    inner: S,
    decode: fn(u16, &mut Decoder<'_, '_>) -> Result<T, Malformed>,
    _marker: PhantomData<T>,
}

impl<S: ClientStream, T> TypedStream<S, T> {
    pub fn new(inner: S, decode: fn(u16, &mut Decoder<'_, '_>) -> Result<T, Malformed>) -> Self {
        Self {
            inner,
            decode,
            _marker: PhantomData,
        }
    }

    pub fn negotiated_version(&self) -> u16 {
        self.inner.negotiated_version()
    }

    /// Receive and decode the next typed stream item.
    pub fn next_item(&mut self) -> Result<Option<T>, CallError> {
        let Some((payload, handles)) = self.inner.next_raw()? else {
            return Ok(None);
        };
        let ver = self.inner.negotiated_version();
        let decode = self.decode;
        let item = decode_with_handles(&payload, handles, |dec| decode(ver, dec))
            .map_err(|_| CallError::Service(Error::Closed))?;
        Ok(Some(item))
    }

    pub fn grant_credit(&mut self, bytes: u32) -> Result<(), CallError> {
        self.inner.grant_credit(bytes)
    }

    pub fn cancel(&mut self) -> Result<(), CallError> {
        self.inner.cancel()
    }
}
