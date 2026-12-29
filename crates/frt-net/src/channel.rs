//! One end of an [`frt_ipc`] channel in the runtime of the service.
//!
//! [`ServiceLoop`](frt_ipc::ServiceLoop) and [`AppLoop`](frt_ipc::AppLoop) have a thread of their
//! own. Here, everything happens on the only thread, next to the network.

use std::io;
use std::time::Instant;

use frt_ipc::socket::RecvBorrow;
use frt_ipc::{ChannelMode, ChannelState, HandleSet, MAX_MESSAGE_BYTES, ProtocolEvent, Socket};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

pub(crate) struct Channel {
    socket: AsyncFd<Socket>,
    pub state: ChannelState,
    buffer: Box<[u8; MAX_MESSAGE_BYTES]>,
}

impl Channel {
    /// Must be called within the runtime. This end never sends handles.
    pub(crate) fn new(socket: Socket, version: u16) -> io::Result<Self> {
        // SAFETY: a `Socket` owns its handle, and keeps the same one until it is dropped.
        let socket = unsafe { AsyncFd::register(socket) }?;
        Ok(Self {
            socket,
            state: ChannelState::new(ChannelMode::AppToService, version),
            buffer: Box::new([0; MAX_MESSAGE_BYTES]),
        })
    }

    /// Sends what waits, and returns the next thing that the other side says. `None` if the channel
    /// is closed. Nothing is lost if somebody stops waiting for this.
    pub(crate) async fn next(&mut self) -> Option<ProtocolEvent> {
        loop {
            self.state.flush_to_socket(self.socket.get_ref()).ok()?;
            match self.socket.get_ref().recv_into(&mut self.buffer) {
                Ok(RecvBorrow::Frame {
                    header,
                    payload,
                    handles,
                }) => {
                    let payload = payload.to_vec();
                    let event = self
                        .state
                        .on_frame(header, payload, handles, Instant::now());
                    return event.ok();
                }
                Ok(RecvBorrow::WouldBlock) => {}
                Ok(RecvBorrow::Closed) | Err(_) => return None,
            }
            let interest = if self.state.has_pending_outbound() {
                Interest::READABLE | Interest::WRITABLE
            } else {
                Interest::READABLE
            };
            // This can be about something that was already read. Then the next round waits.
            self.socket.ready(interest).await.ok()?.clear_ready();
        }
    }

    /// Begin a call without handles. `None` if the channel is closed.
    pub(crate) fn call(&mut self, method: u16, payload: &[u8]) -> Option<u32> {
        let handles = HandleSet::new();
        self.state
            .start_call(method, false, 0, payload, handles)
            .ok()
    }
}
