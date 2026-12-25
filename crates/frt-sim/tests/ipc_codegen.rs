//! Integration tests for `frt-ipc-gen` generated code:
//! - `SampleV1 <-> SampleV2 <-> SampleV3` interoperability in every pair and direction
//! - Version negotiation, default filling, rejecting newer wire features, local `NotSupported`
//! - Mirrors of `Database`, `LiveGroup`, `Broker`, and `Connector`

use std::cell::Cell;
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use frt_ipc::frame::{decode_error_payload, encode_error_payload};
use frt_ipc::handle::{Handle, REGION_REQUIRED_SEALS, RegionFd, add_seals, create_memfd};
use frt_ipc::{
    CallError, ChannelPair, ClientStream, ClientTransport, Error, FLAG_END, FrameHeader, FrameKind,
    HandleSet, Hello, Malformed, RecvOutcome, Socket,
};

#[path = "../src/ipc_fixtures.rs"]
mod ipc_fixtures;

use ipc_fixtures::{sample_v1, sample_v2, sample_v3};

/// Simple synchronous `ClientTransport` over a real `SOCK_SEQPACKET` socket that also counts how
/// many packets it actually sent (to prove `NotSupported` returns without touching the socket).
struct SyncClient {
    sock: Socket,
    negotiated: u16,
    next_call: Cell<u32>,
    sent_frames: Arc<AtomicU64>,
}

struct SyncStream {
    negotiated: u16,
    items: std::vec::IntoIter<(Vec<u8>, HandleSet)>,
}

impl ClientStream for SyncStream {
    fn negotiated_version(&self) -> u16 {
        self.negotiated
    }

    fn next_raw(&mut self) -> Result<Option<(Vec<u8>, HandleSet)>, CallError> {
        Ok(self.items.next())
    }

    fn grant_credit(&mut self, _bytes: u32) -> Result<(), CallError> {
        Ok(())
    }

    fn cancel(&mut self) -> Result<(), CallError> {
        Ok(())
    }
}

fn recv_blocking(sock: &Socket) -> Result<Option<frt_ipc::ReceivedFrame>, frt_ipc::RecvError> {
    loop {
        match sock.recv_frame()? {
            RecvOutcome::Frame(f) => return Ok(Some(f)),
            RecvOutcome::Closed => return Ok(None),
            RecvOutcome::WouldBlock => thread::yield_now(),
        }
    }
}

impl SyncClient {
    fn handshake(sock: Socket, local_version: u16) -> Self {
        let hello = Hello {
            interface_version: local_version,
        }
        .encode()
        .unwrap();
        sock.send_frame(FrameHeader::hello(), &hello, &[]).unwrap();
        let peer_frame = recv_blocking(&sock).unwrap().expect("peer hello");
        assert_eq!(peer_frame.header.kind, FrameKind::Hello);
        let peer_hello = Hello::decode(&peer_frame.payload).unwrap();
        Self {
            sock,
            negotiated: local_version.min(peer_hello.interface_version),
            next_call: Cell::new(1),
            sent_frames: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl ClientTransport for SyncClient {
    type Stream = SyncStream;

    fn negotiated_version(&self) -> u16 {
        self.negotiated
    }

    fn call_unary(
        &self,
        method: u16,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<(Vec<u8>, HandleSet), CallError> {
        let call_id = self.next_call.get();
        self.next_call.set(call_id + 1);
        let (raw, count) = handles.as_raw_fds();
        self.sock
            .send_frame(
                FrameHeader::call(method, call_id, count as u8, 0),
                &payload,
                &raw[..count],
            )
            .map_err(|_| CallError::Service(Error::Closed))?;
        self.sent_frames.fetch_add(1, Ordering::Relaxed);
        let Some(reply) =
            recv_blocking(&self.sock).map_err(|_| CallError::Service(Error::Closed))?
        else {
            return Err(CallError::Service(Error::Closed));
        };
        if reply.header.is_error() {
            let err = decode_error_payload(&reply.payload).unwrap_or(Error::Closed);
            return Err(CallError::Service(err));
        }
        if reply.header.is_cancelled() {
            return Err(CallError::Cancelled);
        }
        Ok((reply.payload, reply.handles))
    }

    fn call_stream(
        &self,
        method: u16,
        initial_credit: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<Self::Stream, CallError> {
        let call_id = self.next_call.get();
        self.next_call.set(call_id + 1);
        let (raw, count) = handles.as_raw_fds();
        self.sock
            .send_frame(
                FrameHeader::call(method, call_id, count as u8, initial_credit),
                &payload,
                &raw[..count],
            )
            .map_err(|_| CallError::Service(Error::Closed))?;
        self.sent_frames.fetch_add(1, Ordering::Relaxed);
        let mut items = Vec::new();
        loop {
            let Some(reply) =
                recv_blocking(&self.sock).map_err(|_| CallError::Service(Error::Closed))?
            else {
                return Err(CallError::Service(Error::Closed));
            };
            if reply.header.is_error() {
                let err = decode_error_payload(&reply.payload).unwrap_or(Error::Closed);
                return Err(CallError::Service(err));
            }
            if reply.header.is_end() {
                break;
            }
            items.push((reply.payload, reply.handles));
        }
        Ok(SyncStream {
            negotiated: self.negotiated,
            items: items.into_iter(),
        })
    }
}

struct ServerV1;
impl sample_v1::sample::Server for ServerV1 {
    fn echo(
        &mut self,
        item: sample_v1::SampleItem,
        choice: sample_v1::SampleChoice,
    ) -> Result<sample_v1::SampleItem, Error> {
        let suffix = match choice {
            sample_v1::SampleChoice::Empty => "empty".into(),
            sample_v1::SampleChoice::Number(n) => format!("n={n}"),
        };
        Ok(sample_v1::SampleItem {
            id: item.id + 1,
            name: format!("{}:{suffix}", item.name),
        })
    }

    fn list_items(
        &mut self,
        limit: u32,
        sink: &mut dyn FnMut(sample_v1::SampleItem) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for i in 0..limit {
            sink(sample_v1::SampleItem {
                id: u64::from(i),
                name: format!("v1-{i}"),
            })?;
        }
        Ok(())
    }
}

struct ServerV2;
impl sample_v2::sample::Server for ServerV2 {
    fn echo(
        &mut self,
        item: sample_v2::SampleItem,
        choice: sample_v2::SampleChoice,
    ) -> Result<sample_v2::SampleItem, Error> {
        let suffix = match choice {
            sample_v2::SampleChoice::Empty => "empty".into(),
            sample_v2::SampleChoice::Number(n) => format!("n={n}"),
            sample_v2::SampleChoice::Label { tag } => format!("tag={tag}"),
        };
        Ok(sample_v2::SampleItem {
            id: item.id + 1,
            name: format!("{}:{suffix}", item.name),
            priority: item.priority,
            note: item.note,
        })
    }

    fn list_items(
        &mut self,
        limit: u32,
        prefix: String,
        sink: &mut dyn FnMut(sample_v2::SampleItem) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for i in 0..limit {
            sink(sample_v2::SampleItem {
                id: u64::from(i),
                name: format!("{prefix}v2-{i}"),
                priority: 10,
                note: None,
            })?;
        }
        Ok(())
    }

    fn ping(&mut self, seq: u64) -> Result<u64, Error> {
        Ok(seq + 100)
    }
}

struct ServerV3;
impl sample_v3::sample::Server for ServerV3 {
    fn echo(
        &mut self,
        item: sample_v3::SampleItem,
        choice: sample_v3::SampleChoice,
    ) -> Result<sample_v3::SampleItem, Error> {
        let suffix = match choice {
            sample_v3::SampleChoice::Empty => "empty".into(),
            sample_v3::SampleChoice::Number(n) => format!("n={n}"),
            sample_v3::SampleChoice::Label { tag, weight } => format!("tag={tag}:{weight}"),
            sample_v3::SampleChoice::Hash(h) => format!("hash={}", h[0]),
        };
        Ok(sample_v3::SampleItem {
            id: item.id + 1,
            name: format!("{}:{suffix}", item.name),
            priority: item.priority,
            note: item.note,
            active: item.active,
        })
    }

    fn list_items(
        &mut self,
        limit: u32,
        prefix: String,
        sink: &mut dyn FnMut(sample_v3::SampleItem) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for i in 0..limit {
            sink(sample_v3::SampleItem {
                id: u64::from(i),
                name: format!("{prefix}v3-{i}"),
                priority: 10,
                note: None,
                active: true,
            })?;
        }
        Ok(())
    }

    fn ping(&mut self, seq: u64) -> Result<u64, Error> {
        Ok(seq + 100)
    }

    fn attach(
        &mut self,
        _id: u64,
        region: Option<RegionFd>,
    ) -> Result<sample_v3::SampleAttachReply, Error> {
        match region {
            Some(r) => Ok(sample_v3::SampleAttachReply::Accepted { size: r.size() }),
            None => Ok(sample_v3::SampleAttachReply::Denied),
        }
    }
}

fn spawn_server(server_ver: u16, sock: Socket) -> thread::JoinHandle<Result<(), Malformed>> {
    thread::spawn(move || {
        let hello = Hello {
            interface_version: server_ver,
        }
        .encode()
        .unwrap();
        sock.send_frame(FrameHeader::hello(), &hello, &[]).unwrap();
        let peer_frame = recv_blocking(&sock).unwrap().expect("client hello");
        let peer_hello = Hello::decode(&peer_frame.payload)?;
        let negotiated = server_ver.min(peer_hello.interface_version);

        let mut s1 = ServerV1;
        let mut s2 = ServerV2;
        let mut s3 = ServerV3;

        while let Some(frame) = recv_blocking(&sock).unwrap() {
            assert_eq!(frame.header.kind, FrameKind::Call);
            let call_id = frame.header.call;
            let method_id = frame.header.method;
            let mut on_item = |bytes: Vec<u8>, handles: HandleSet| -> Result<(), Error> {
                let (raw, count) = handles.as_raw_fds();
                sock.send_frame(
                    FrameHeader::reply(method_id, call_id, count as u8, 0),
                    &bytes,
                    &raw[..count],
                )
                .map_err(|_| Error::Closed)
            };
            let dispatched = match server_ver {
                1 => sample_v1::sample::dispatch_call(
                    &mut s1,
                    negotiated,
                    method_id,
                    &frame.payload,
                    frame.handles,
                    &mut on_item,
                ),
                2 => sample_v2::sample::dispatch_call(
                    &mut s2,
                    negotiated,
                    method_id,
                    &frame.payload,
                    frame.handles,
                    &mut on_item,
                ),
                3 => sample_v3::sample::dispatch_call(
                    &mut s3,
                    negotiated,
                    method_id,
                    &frame.payload,
                    frame.handles,
                    &mut on_item,
                ),
                _ => unreachable!(),
            };
            match dispatched {
                Err(malformed) => {
                    drop(sock);
                    return Err(malformed);
                }
                Ok(Ok((bytes, handles))) => {
                    let (raw, count) = handles.as_raw_fds();
                    sock.send_frame(
                        FrameHeader::reply(method_id, call_id, count as u8, FLAG_END),
                        &bytes,
                        &raw[..count],
                    )
                    .unwrap();
                }
                Ok(Err(err)) => {
                    let payload = encode_error_payload(err);
                    sock.send_frame(FrameHeader::reply_error(method_id, call_id), &payload, &[])
                        .unwrap();
                }
            }
        }
        Ok(())
    })
}

fn make_region(size: u64) -> RegionFd {
    let fd = create_memfd(c"test-sample-reg", size).unwrap();
    add_seals(fd.as_fd(), REGION_REQUIRED_SEALS).unwrap();
    RegionFd::from_received(fd).unwrap()
}

#[test]
fn sample_v1_v2_v3_matrix_works_in_every_pair_and_direction() {
    for server_ver in [1u16, 2, 3] {
        // --- Client V1 talking to server V1 / V2 / V3 ---
        {
            let (srv_sock, cli_sock) = ChannelPair::service_to_service().unwrap();
            let handle = spawn_server(server_ver, srv_sock);
            let client = sample_v1::sample::Client::new(SyncClient::handshake(cli_sock, 1));
            assert_eq!(client.negotiated_version(), 1);
            let out = client
                .echo(
                    sample_v1::SampleItem {
                        id: 41,
                        name: "hi".into(),
                    },
                    sample_v1::SampleChoice::Number(7),
                )
                .unwrap();
            assert_eq!(out.id, 42);
            assert_eq!(out.name, "hi:n=7");
            let mut stream = client.list_items(2, 4096).unwrap();
            assert_eq!(stream.next_item().unwrap().unwrap().id, 0);
            assert_eq!(stream.next_item().unwrap().unwrap().id, 1);
            assert!(stream.next_item().unwrap().is_none());
            drop(client);
            handle.join().unwrap().unwrap();
        }

        // --- Client V2 talking to server V1 / V2 / V3 ---
        {
            let (srv_sock, cli_sock) = ChannelPair::service_to_service().unwrap();
            let handle = spawn_server(server_ver, srv_sock);
            let transport = SyncClient::handshake(cli_sock, 2);
            let sent = Arc::clone(&transport.sent_frames);
            let client = sample_v2::sample::Client::new(transport);
            let expected_ver = 2.min(server_ver);
            assert_eq!(client.negotiated_version(), expected_ver);

            // Base Echo with default v2 fields works against every server version.
            let out = client
                .echo(
                    sample_v2::SampleItem {
                        id: 10,
                        name: "ok".into(),
                        priority: 10,
                        note: None,
                    },
                    sample_v2::SampleChoice::Empty,
                )
                .unwrap();
            assert_eq!(out.id, 11);
            assert_eq!(out.priority, 10);
            assert_eq!(out.note, None);

            if expected_ver == 1 {
                // Using a v2 method, union case, or non-default v2 field MUST return NotSupported
                // locally without sending a single frame over the socket.
                let before = sent.load(Ordering::Relaxed);
                assert_eq!(client.ping(5), Err(CallError::NotSupported));
                assert_eq!(
                    client.echo(
                        sample_v2::SampleItem {
                            id: 1,
                            name: "x".into(),
                            priority: 99, // non-default @since 2
                            note: None,
                        },
                        sample_v2::SampleChoice::Empty,
                    ),
                    Err(CallError::NotSupported)
                );
                assert_eq!(
                    client.echo(
                        sample_v2::SampleItem {
                            id: 1,
                            name: "x".into(),
                            priority: 10,
                            note: Some("new".into()), // present optional @since 2
                        },
                        sample_v2::SampleChoice::Empty,
                    ),
                    Err(CallError::NotSupported)
                );
                assert_eq!(
                    client.echo(
                        sample_v2::SampleItem {
                            id: 1,
                            name: "x".into(),
                            priority: 10,
                            note: None,
                        },
                        sample_v2::SampleChoice::Label { tag: "t".into() }, // @since 2 case
                    ),
                    Err(CallError::NotSupported)
                );
                assert_eq!(
                    sent.load(Ordering::Relaxed),
                    before,
                    "NotSupported must not send on the socket"
                );
            } else {
                // On v2+, v2 features succeed end-to-end.
                assert_eq!(client.ping(5), Ok(105));
                let out = client
                    .echo(
                        sample_v2::SampleItem {
                            id: 1,
                            name: "v2".into(),
                            priority: 99,
                            note: Some("note".into()),
                        },
                        sample_v2::SampleChoice::Label { tag: "lbl".into() },
                    )
                    .unwrap();
                assert_eq!(out.priority, 99);
                assert_eq!(out.note.as_deref(), Some("note"));
                assert!(out.name.starts_with("v2:tag=lbl"));
            }
            drop(client);
            handle.join().unwrap().unwrap();
        }

        // --- Client V3 talking to server V1 / V2 / V3 ---
        {
            let (srv_sock, cli_sock) = ChannelPair::service_to_service().unwrap();
            let handle = spawn_server(server_ver, srv_sock);
            let transport = SyncClient::handshake(cli_sock, 3);
            let sent = Arc::clone(&transport.sent_frames);
            let client = sample_v3::sample::Client::new(transport);
            let expected_ver = 3.min(server_ver);
            assert_eq!(client.negotiated_version(), expected_ver);

            // Base Echo with default v2/v3 fields works against V1, V2, and V3.
            let out = client
                .echo(
                    sample_v3::SampleItem {
                        id: 20,
                        name: "base".into(),
                        priority: 10,
                        note: None,
                        active: true,
                    },
                    sample_v3::SampleChoice::Number(-3),
                )
                .unwrap();
            assert_eq!(out.id, 21);
            assert_eq!(out.priority, 10);
            assert_eq!(out.note, None);
            assert!(out.active);

            if expected_ver < 3 {
                let before = sent.load(Ordering::Relaxed);
                // v3 method with handle -> NotSupported locally
                assert_eq!(
                    client.attach(1, Some(make_region(4096))),
                    Err(CallError::NotSupported)
                );
                // v3 defaulted field set to non-default `false` -> NotSupported locally
                assert_eq!(
                    client.echo(
                        sample_v3::SampleItem {
                            id: 1,
                            name: "x".into(),
                            priority: 10,
                            note: None,
                            active: false,
                        },
                        sample_v3::SampleChoice::Empty,
                    ),
                    Err(CallError::NotSupported)
                );
                // v3 union case Hash -> NotSupported locally
                assert_eq!(
                    client.echo(
                        sample_v3::SampleItem {
                            id: 1,
                            name: "x".into(),
                            priority: 10,
                            note: None,
                            active: true,
                        },
                        sample_v3::SampleChoice::Hash([9; 32]),
                    ),
                    Err(CallError::NotSupported)
                );
                if expected_ver == 2 {
                    // v3 defaulted field inside v2 union case Label -> NotSupported locally
                    assert_eq!(
                        client.echo(
                            sample_v3::SampleItem {
                                id: 1,
                                name: "x".into(),
                                priority: 10,
                                note: None,
                                active: true,
                            },
                            sample_v3::SampleChoice::Label {
                                tag: "ok".into(),
                                weight: 7, // non-default @since 3
                            },
                        ),
                        Err(CallError::NotSupported)
                    );
                }
                assert_eq!(sent.load(Ordering::Relaxed), before);
            } else {
                // Full v3 <-> v3 including handle<region>, inline sum reply, and v3 fields!
                assert_eq!(
                    client.attach(1, Some(make_region(8192))),
                    Ok(sample_v3::SampleAttachReply::Accepted { size: 8192 })
                );
                assert_eq!(
                    client.attach(2, None),
                    Ok(sample_v3::SampleAttachReply::Denied)
                );
                let out = client
                    .echo(
                        sample_v3::SampleItem {
                            id: 5,
                            name: "v3".into(),
                            priority: 77,
                            note: Some("full".into()),
                            active: false,
                        },
                        sample_v3::SampleChoice::Hash([0xab; 32]),
                    )
                    .unwrap();
                assert!(!out.active);
                assert_eq!(out.name, "v3:hash=171");
            }
            drop(client);
            handle.join().unwrap().unwrap();
        }
    }
}

#[test]
fn hostile_newer_wire_payload_on_v1_channel_is_rejected() {
    // Craft raw v2 payloads and send them over a v1-negotiated channel to a v3 server.
    // The server MUST reject every feature above negotiated version 1 with Malformed!

    // 1. v2 method Ping sent on v1 channel
    let (srv_sock, cli_sock) = ChannelPair::service_to_service().unwrap();
    let handle = spawn_server(3, srv_sock);
    let client = SyncClient::handshake(cli_sock, 1);
    let (method_id, bytes, _) = sample_v3::sample::Call::Ping { seq: 1 }.encode(2).unwrap();
    client
        .sock
        .send_frame(FrameHeader::call(method_id, 1, 0, 0), &bytes, &[])
        .unwrap();
    drop(client);
    assert_eq!(
        handle.join().unwrap(),
        Err(Malformed::FeatureAboveVersion {
            required: 2,
            negotiated: 1
        })
    );

    // 2. v2 field encoded inside Echo on v1 channel (extra bytes inside SampleItem record)
    let (srv_sock, cli_sock) = ChannelPair::service_to_service().unwrap();
    let handle = spawn_server(3, srv_sock);
    let client = SyncClient::handshake(cli_sock, 1);
    let (method_id, bytes, _) = sample_v3::sample::Call::Echo {
        item: sample_v3::SampleItem {
            id: 1,
            name: "a".into(),
            priority: 55,
            note: None,
            active: true,
        },
        choice: sample_v3::SampleChoice::Empty,
    }
    .encode(2)
    .unwrap();
    client
        .sock
        .send_frame(FrameHeader::call(method_id, 1, 0, 0), &bytes, &[])
        .unwrap();
    drop(client);
    assert_eq!(handle.join().unwrap(), Err(Malformed::BytesLeftOver));

    // 3. v2 union case Label encoded inside Echo on v1 channel
    let (srv_sock, cli_sock) = ChannelPair::service_to_service().unwrap();
    let handle = spawn_server(3, srv_sock);
    let client = SyncClient::handshake(cli_sock, 1);
    let (method_id, bytes, _) = sample_v3::sample::Call::Echo {
        item: sample_v3::SampleItem {
            id: 1,
            name: "a".into(),
            priority: 10,
            note: None,
            active: true,
        },
        choice: sample_v3::SampleChoice::Label {
            tag: "x".into(),
            weight: 1,
        },
    }
    .encode(2)
    .unwrap();
    // Notice SampleItem was encoded at v2 above, so re-encode SampleItem at v1 and only Label at v2!
    let mut enc = frt_ipc::Encoder::new();
    enc.write_record(|enc| {
        sample_v1::SampleItem {
            id: 1,
            name: "a".into(),
        }
        .encode_for(1, enc)?;
        sample_v2::SampleChoice::Label { tag: "x".into() }.encode_for(2, enc)
    })
    .unwrap();
    let _ = bytes;
    client
        .sock
        .send_frame(FrameHeader::call(method_id, 1, 0, 0), enc.bytes(), &[])
        .unwrap();
    drop(client);
    assert_eq!(
        handle.join().unwrap(),
        Err(Malformed::FeatureAboveVersion {
            required: 2,
            negotiated: 1
        })
    );
}
