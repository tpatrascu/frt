//! A sync service that was taken over, for the tests of the broker. It never uses the network, and
//! asks all the time for the store of each database that it has ever seen, without waiting for an
//! answer. It asks for one that does not exist too, but only again after an answer: the broker closes
//! the channel of a service that leaves too many of its calls open, and then there is no attack left.
//!
//! With `--loses-channels`, it is a service that loses the channel to each store as soon as it has
//! it, and asks once for another one. It counts them in the file `attached` of its folder.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::BTreeSet;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Instant;

use frt_broker::sync_proto::SyncControlConfigureReply;
use frt_broker::sync_proto::sync_control::{Call, Event, Reply};
use frt_ipc::socket::RecvBorrow;
use frt_ipc::{ChannelMode, ChannelState, MAX_MESSAGE_BYTES, ProtocolEvent, Socket};

/// So many requests wait at most, because this process has little memory too.
const AT_ONCE: usize = 200;

const UNKNOWN: [u8; 32] = [0xEE; 32];

fn main() {
    // The broker keeps the other end. Nothing else has used this number.
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    let socket = Socket::from_owned_fd(fd, false).expect("handle 3 is no channel");
    let mut state = ChannelState::new(ChannelMode::AppToService, 1);
    let mut buffer = Box::new([0; MAX_MESSAGE_BYTES]);
    let mut known = BTreeSet::new();
    let mut has_answer = true;
    // The stores stay connected.
    let mut channels = Vec::new();
    let mut is_ready = false;
    let loses = std::env::args().any(|arg| arg == "--loses-channels");
    let mut attached = 0;
    loop {
        if is_ready && !loses && !state.has_pending_outbound() {
            let unknown = std::mem::take(&mut has_answer).then_some(&UNKNOWN);
            for database in unknown
                .into_iter()
                .chain(known.iter().cycle().take(AT_ONCE))
            {
                let need = Event::Need {
                    database: *database,
                };
                let (id, payload, handles) = need.encode(1).expect("it is short");
                (state.send_event(id, &payload, handles, false)).expect("there is room for it");
            }
        }
        state.flush_to_socket(&socket).expect("the broker reads");
        match socket.recv_into(&mut buffer) {
            Ok(RecvBorrow::Frame {
                header,
                payload,
                handles,
            }) => {
                let payload = payload.to_vec();
                let event = state.on_frame(header, payload, handles, Instant::now());
                let event = event.expect("the broker keeps to the protocol");
                let ProtocolEvent::IncomingCall {
                    call_id,
                    method,
                    payload,
                    handles,
                    ..
                } = event
                else {
                    continue;
                };
                let reply = match Call::decode(1, method, &payload, handles) {
                    Ok(Call::Configure { .. }) => {
                        is_ready = true;
                        Reply::Configure(SyncControlConfigureReply::Ok)
                    }
                    Ok(Call::Attach { database, channel }) if loses => {
                        drop(channel);
                        attached += 1;
                        std::fs::write("/sync/attached", format!("{attached}\n"))
                            .expect("it is its own folder");
                        let need = Event::Need { database };
                        let (id, payload, handles) = need.encode(1).expect("it is short");
                        (state.send_event(id, &payload, handles, false))
                            .expect("there is room for it");
                        Reply::Attach
                    }
                    Ok(Call::Attach { database, channel }) => {
                        known.insert(database);
                        channels.push(channel);
                        Reply::Attach
                    }
                    Ok(Call::SetPower { .. }) => Reply::SetPower,
                    Ok(Call::Unavailable { .. }) => {
                        has_answer = true;
                        Reply::Unavailable
                    }
                    Ok(Call::PairWait { .. }) => Reply::PairWait,
                    Ok(Call::PairWith { .. }) => Reply::PairWith,
                    Ok(Call::PairSay { .. }) => Reply::PairSay,
                    Ok(Call::PairEnd) => Reply::PairEnd,
                    Err(err) => panic!("an unknown call: {err:?}"),
                };
                let (_, payload, handles) = reply.encode(1).expect("it is short");
                (state.send_reply_final(call_id, &payload, handles)).expect("there is room for it");
            }
            Ok(RecvBorrow::WouldBlock) => wait(&socket, state.has_pending_outbound()),
            Ok(RecvBorrow::Closed) => return,
            Err(err) => panic!("the channel is broken: {err}"),
        }
    }
}

/// For something to read, or for room. If there is always room, it does not wait at all.
fn wait(socket: &Socket, sends: bool) {
    let mut poll = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN | if sends { libc::POLLOUT } else { 0 },
        revents: 0,
    };
    let time = if sends { 1_000 } else { 0 };
    unsafe { libc::poll(&mut poll, 1, time) };
}
