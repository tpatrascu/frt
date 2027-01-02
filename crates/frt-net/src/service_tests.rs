//! Two services within this computer. The test plays their brokers and stores.

use std::net::Ipv4Addr;
use std::time::{SystemTime, UNIX_EPOCH};

use frt_ipc::{ChannelFd, ChannelMode, ChannelPair, Handle};
use frt_sync::crypto::{DeviceSecret, InviteSecret, Nonce, PersonSecret, Signature};
use frt_sync::envelope::Envelope;
use frt_sync::identity::{DeviceCert, Invitation, JoinRequest, SpaceDatabase};
use frt_sync::message::{Changes, Have, JoinResponse, JoinStatus, Message, Preview};
use frt_sync::tx::Hash;

use super::*;
use crate::test_ports::free_port;

const DATABASE: [u8; 32] = [5; 32];
const SPACE: u64 = 7;
const TIME: Duration = Duration::from_secs(10);

struct Dir(PathBuf);

impl Dir {
    fn new(number: u8) -> Self {
        let name = format!("frt-net-service-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        write_key(&dir, number);
        Self(dir)
    }
}

fn write_key(dir: &Path, number: u8) {
    let mut bytes = [&CONNECTION[..], &[number; 32]].concat();
    bytes.extend_from_slice(blake3::hash(&bytes).as_bytes());
    fs::write(dir.join("connection"), bytes).unwrap();
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn device(number: u8) -> DeviceSecret {
    DeviceSecret::from_seed([number; 32])
}

fn key(number: u8) -> ConnectionKey {
    ConnectionSecret::from_seed([number; 32]).public()
}

fn contact(number: u8) -> Vec<u8> {
    let nowhere = address("192.0.2.1:9").unwrap();
    let contact = Contact::sign(&device(number), key(number), vec![nowhere], 1);
    contact.unwrap().encode()
}

/// The other end of a channel of the service.
struct End(Channel, VecDeque<ProtocolEvent>);

impl End {
    fn new(socket: Socket) -> Self {
        let mut end = Channel::new(socket, 1).unwrap();
        end.state = frt_ipc::ChannelState::new(ChannelMode::ServiceToApp, 1);
        Self(end, VecDeque::new())
    }

    async fn next(&mut self) -> Option<ProtocolEvent> {
        if let Some(early) = self.1.pop_front() {
            return Some(early);
        }
        loop {
            let said = timeout(TIME, self.0.next()).await;
            match said.expect("nothing happens") {
                Some(ProtocolEvent::HandshakeComplete { .. }) => {}
                said => return said,
            }
        }
    }

    /// Send what waits.
    async fn flush(&mut self) {
        while let Ok(Some(said)) = timeout(Duration::from_millis(1), self.0.next()).await {
            if !matches!(said, ProtocolEvent::HandshakeComplete { .. }) {
                self.1.push_back(said);
            }
        }
    }
}

struct Broker(End);

impl Broker {
    async fn call(&mut self, call: Call) -> Reply {
        let (method, payload, handles) = call.encode(1).unwrap();
        let state = &mut self.0.0.state;
        let id = state
            .start_call(method, false, 0, &payload, handles)
            .unwrap();
        loop {
            match self.0.next().await.unwrap() {
                ProtocolEvent::ReplyFinal {
                    call_id, payload, ..
                } if call_id == id => {
                    return Reply::decode(1, method, &payload, HandleSet::new()).unwrap();
                }
                ProtocolEvent::Event { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    async fn needed(&mut self) {
        loop {
            let said = self.0.next().await.unwrap();
            let ProtocolEvent::Event {
                event_id, payload, ..
            } = said
            else {
                panic!("{said:?}");
            };
            match ToBroker::decode(1, event_id, &payload, HandleSet::new()).unwrap() {
                ToBroker::Need { database } => {
                    assert_eq!(database, DATABASE);
                    return;
                }
                ToBroker::Addresses { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    /// A store opens. It is a member together with the device `other`.
    async fn attach(&mut self, other: u8) -> Store {
        let mut store = self.attach_empty().await;
        store.space(None, |store| {
            store.say(Out::Tags {
                tags: vec![[3; 32]],
            });
            store.say(Out::Partners {
                contacts: vec![contact(other)],
            });
        });
        store
    }

    /// A store without any space.
    async fn attach_empty(&mut self) -> Store {
        let (end, service) = ChannelPair::service_to_app().unwrap();
        let channel = ChannelFd::from_received(service.into_owned_fd()).unwrap();
        let attached = self.call(Call::Attach {
            database: DATABASE,
            channel,
        });
        assert_eq!(attached.await, Reply::Attach);
        let mut store = Store {
            end: End::new(end),
            follow: 0,
        };
        let (id, call) = store.next().await;
        assert_eq!(call, StoreCall::Follow);
        store.follow = id;
        store
    }
}

struct Store {
    end: End,
    follow: u32,
}

impl Store {
    fn space(&mut self, invited_until: Option<u64>, content: impl FnOnce(&mut Self)) {
        self.say(Out::SpaceBegins {
            space: SPACE,
            invited_until,
        });
        content(self);
        self.say(Out::SpaceEnds);
    }

    /// The device 1 has invited this one.
    async fn is_invited(&mut self) {
        self.space(None, |store| {
            store.say(Out::Host {
                device: device(1).public().0,
                connection: key(1).0,
                addresses: vec!["192.0.2.1:9".into()],
                joined: false,
            });
        });
        self.end.flush().await;
    }

    async fn answer_guest(&mut self, message: Message) {
        self.say(Out::Answer {
            space: SPACE,
            to: device(2).public().0,
            bytes: WireMessage::sign(&device(1), message).encode(),
            last: true,
        });
        self.end.flush().await;
    }

    /// The next call that is not about connections.
    async fn next_word(&mut self) -> (u32, StoreCall) {
        loop {
            match self.next().await {
                (id, StoreCall::Reached { .. }) => self.answer(id, StoreReply::Reached),
                (id, StoreCall::Lost { .. }) => self.answer(id, StoreReply::Lost),
                other => return other,
            }
        }
    }

    async fn lost(&mut self, other: u8) {
        let (id, call) = self.next().await;
        let device = device(other).public().0;
        assert_eq!(call, StoreCall::Lost { device });
        self.answer(id, StoreReply::Lost);
        self.end.flush().await;
    }

    fn say(&mut self, out: Out) {
        let (_, payload, handles) = StreamItem::Follow(out).encode(1).unwrap();
        let state = &mut self.end.0.state;
        assert!(
            state
                .send_stream_item(self.follow, &payload, handles)
                .unwrap()
        );
    }

    fn answer(&mut self, id: u32, reply: StoreReply) {
        let (_, payload, handles) = reply.encode(1).unwrap();
        let state = &mut self.end.0.state;
        assert!(state.send_reply_final(id, &payload, handles).unwrap());
    }

    /// The next call that is not about addresses.
    async fn next(&mut self) -> (u32, StoreCall) {
        loop {
            match self.end.next().await.expect("the service is gone") {
                ProtocolEvent::IncomingCall {
                    call_id,
                    method,
                    payload,
                    handles,
                    ..
                } => match StoreCall::decode(1, method, &payload, handles).unwrap() {
                    StoreCall::SetReachable { .. } => {
                        self.answer(call_id, StoreReply::SetReachable)
                    }
                    call => return (call_id, call),
                },
                ProtocolEvent::StreamCredit { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    async fn reached(&mut self, other: u8) {
        self.reached_for(other, None).await;
    }

    async fn reached_for(&mut self, other: u8, turn: Option<u64>) {
        let (id, call) = self.next().await;
        let device = device(other).public().0;
        assert_eq!(call, StoreCall::Reached { device, turn });
        self.answer(id, StoreReply::Reached);
    }

    /// Takes a whole message, after it had no room for `busy` times.
    async fn receive(&mut self, mut busy: usize) -> Vec<u8> {
        let mut all = Vec::new();
        loop {
            let (id, call) = self.next().await;
            let StoreCall::Deliver { bytes, last } = call else {
                panic!("{call:?}");
            };
            all.extend(bytes);
            let reply = if last && busy > 0 {
                busy -= 1;
                all.clear();
                SpaceSyncDeliverReply::Busy
            } else {
                SpaceSyncDeliverReply::Ok
            };
            let done = last && reply == SpaceSyncDeliverReply::Ok;
            self.answer(id, StoreReply::Deliver(reply));
            if done {
                self.end.flush().await;
                return all;
            }
        }
    }

    async fn send(&mut self, to: u8, bytes: &[u8]) {
        let count = bytes.chunks(PART_BYTES).count();
        for (at, part) in bytes.chunks(PART_BYTES).enumerate() {
            self.say(Out::Part {
                space: SPACE,
                to: device(to).public().0,
                bytes: part.to_vec(),
                last: at + 1 == count,
            });
            self.end.flush().await;
        }
    }
}

fn start(dir: &Dir, others: &[(u8, u16)]) -> (Broker, JoinHandle<io::Result<()>>) {
    let (broker, service) = ChannelPair::service_to_app().unwrap();
    let options = Options {
        dir: dir.0.clone(),
        scope: Scope::ThisComputer,
        instead: (others.iter())
            .map(|&(number, port)| (key(number), (Ipv4Addr::LOCALHOST, port).into()))
            .collect(),
        rules: short_pauses(),
        mail_rules: short_mail_pauses(),
    };
    let task = tokio::spawn(run(service, options));
    (Broker(End::new(broker)), task)
}

fn configure() -> Call {
    Call::Configure {
        announce: false,
        entered: None,
    }
}

fn have(from: u8, log_number: u64) -> Vec<u8> {
    let have = Have {
        space_tag: SpaceTag([3; 32]),
        term: 1,
        epoch: 1,
        said_ms: 0,
        log_number,
        log_hash: Hash([log_number as u8; 32]),
        row_hash: Hash([0; 32]),
        checkpoint: None,
        seen: BTreeMap::new(),
        contacts: BTreeMap::new(),
        cards: BTreeMap::new(),
        asks: false,
    };
    WireMessage::sign(&device(from), Message::Have(have)).encode()
}

/// Long enough for many parts.
fn long(from: u8) -> Vec<u8> {
    let envelope = Envelope {
        space_tag: SpaceTag([3; 32]),
        epoch: 1,
        from: device(from).public(),
        number: 1,
        count: 1,
        nonce: Nonce([3; 24]),
        body: vec![1; 900_000],
        sig: Signature([9; 64]),
    };
    let changes = Changes {
        space_tag: SpaceTag([3; 32]),
        envelopes: vec![envelope],
    };
    WireMessage::sign(&device(from), Message::Changes(changes)).encode()
}

#[tokio::test]
async fn messages_go_from_store_to_store_and_wake_up_one_that_sleeps() {
    let (one, two) = (Dir::new(1), Dir::new(2));
    let ports = [free_port(), free_port()];
    for (dir, port) in [(&one, ports[0]), (&two, ports[1])] {
        remember_port(&dir.0, port).unwrap();
    }
    // Only one of them can connect, or both do at the same time, and one connection replaces the
    // other.
    let (mut a, _a) = start(&one, &[]);
    let (mut b, b_task) = start(&two, &[(1, ports[0])]);
    // Nothing is possible before it has a configuration.
    let ok = Reply::Configure(SyncControlConfigureReply::Ok);
    assert_eq!(a.call(configure()).await, ok);
    assert_eq!(b.call(configure()).await, ok);
    assert_eq!(last_port(&one.0), Some(ports[0]));

    let mut at_a = a.attach(2).await;
    let mut at_b = b.attach(1).await;
    at_a.end.flush().await;
    at_b.end.flush().await;
    tokio::join!(at_a.reached(2), at_b.reached(1));
    let message = long(1);
    let (_, got) = tokio::join!(at_a.send(2, &message), at_b.receive(2));
    assert_eq!(got, message);

    // It ends in order, so only something new wakes it up again.
    let last = have(2, 4);
    at_b.say(Out::Have {
        space: SPACE,
        bytes: last.clone(),
        last: true,
    });
    let follow = at_b.follow;
    at_b.end
        .0
        .state
        .send_reply_final(follow, &[], HandleSet::new())
        .unwrap();
    // The service closes the channel when it has read everything.
    assert!(at_b.end.next().await.is_none());
    at_a.send(2, &have(1, 4)).await;
    at_a.send(2, &have(1, 5)).await;
    b.needed().await;
    let mut again = b.attach(1).await;
    again.end.flush().await;
    let (id, call) = again.next().await;
    assert!(matches!(call, StoreCall::Reached { .. }), "{call:?}");
    again.answer(id, StoreReply::Reached);
    assert_eq!(again.receive(0).await, have(1, 5));

    // This one crashes, and somebody is connected. The broker says that it does not start.
    drop(again);
    b.needed().await;
    let unavailable = Call::Unavailable { database: DATABASE };
    assert_eq!(b.call(unavailable).await, Reply::Unavailable);

    drop(b);
    timeout(TIME, b_task).await.unwrap().unwrap().unwrap();
    // The other side notices the farewell at once.
    let (_, call) = at_a.next().await;
    let device = device(2).public().0;
    assert_eq!(call, StoreCall::Lost { device });
}

#[tokio::test]
async fn a_stranger_is_refused_without_a_message_and_then_answered() {
    let (one, two) = (Dir::new(4), Dir::new(5));
    // Their keys are those of the devices 1 and 2.
    for (dir, number) in [(&one, 1), (&two, 2)] {
        write_key(&dir.0, number);
    }
    let port = free_port();
    remember_port(&one.0, port).unwrap();
    let (mut a, _a) = start(&one, &[]);
    let (mut b, _b) = start(&two, &[(1, port)]);
    a.call(configure()).await;
    b.call(configure()).await;
    let mut owner = a.attach_empty().await;
    let hour = SystemTime::now() + Duration::from_secs(3_600);
    let hour = hour.duration_since(UNIX_EPOCH).unwrap().as_secs();
    owner.space(Some(hour), |_| {});
    owner.end.flush().await;
    let mut guest = b.attach_empty().await;

    let person = PersonSecret::from_seed([2; 32]);
    let invitation = Invitation {
        space: SPACE,
        space_name: "Family".into(),
        owner_person: PersonSecret::from_seed([1; 32]).public(),
        owner_device: device(1).public(),
        connection: key(1),
        addresses: vec![],
        server: None,
        database: SpaceDatabase {
            publisher: [1; 32],
            app: "Tasks".into(),
            database: "tasks".into(),
            schema_hash: [2; 32],
            version: 1,
        },
        expires: hour,
        secret: InviteSecret::from_bytes([4; 32]),
    };
    let cert = DeviceCert::for_device(&person, &device(2));
    let request = JoinRequest::create(&invitation, &device(2), cert).unwrap();
    let request = WireMessage::sign(&device(2), Message::JoinRequest(request)).encode();
    let refused = JoinResponse {
        space: SPACE,
        status: JoinStatus::Refused,
        home: device(1).public(),
        key_package: None,
        checkpoint: None,
    };
    let preview = Preview {
        space: SPACE,
        members: 1,
        rows: 20,
    };

    guest.is_invited().await;
    // It is its turn to ask.
    guest.reached_for(1, Some(SPACE)).await;
    guest.send(1, &request).await;
    let asked =
        |(_, call)| matches!(call, StoreCall::Deliver { bytes, last: true } if bytes == request);
    let (id, call) = owner.next().await;
    owner.answer(id, StoreReply::Deliver(SpaceSyncDeliverReply::Ok));
    assert!(asked((id, call)));
    owner.answer_guest(Message::JoinResponse(refused)).await;
    // Only that it is refused, and not what the store has said about it.
    let (id, call) = guest.next_word().await;
    assert_eq!(call, StoreCall::Refused { space: SPACE });
    guest.answer(id, StoreReply::Refused);
    guest.say(Out::SpaceGone { space: SPACE });
    guest.end.flush().await;

    // With another invitation, for example.
    guest.is_invited().await;
    loop {
        let (id, call) = guest.next().await;
        let is_reached = matches!(call, StoreCall::Reached { .. });
        guest.answer(
            id,
            if is_reached {
                StoreReply::Reached
            } else {
                StoreReply::Lost
            },
        );
        if is_reached {
            break;
        }
    }
    guest.send(1, &request).await;
    let (id, call) = owner.next().await;
    owner.answer(id, StoreReply::Deliver(SpaceSyncDeliverReply::Ok));
    assert!(asked((id, call)));
    let preview = Message::Preview(preview);
    owner.answer_guest(preview.clone()).await;
    let (id, call) = guest.next_word().await;
    let bytes = WireMessage::sign(&device(1), preview).encode();
    assert_eq!(call, StoreCall::Deliver { bytes, last: true });
    guest.answer(id, StoreReply::Deliver(SpaceSyncDeliverReply::Ok));
}

#[tokio::test]
async fn connections_without_use_rest_on_battery_until_somebody_looks() {
    let (one, two) = (Dir::new(6), Dir::new(7));
    for (dir, number) in [(&one, 1), (&two, 2)] {
        write_key(&dir.0, number);
    }
    let port = free_port();
    remember_port(&one.0, port).unwrap();
    let (mut a, _a) = start(&one, &[]);
    let (mut b, _b) = start(&two, &[(1, port)]);
    a.call(configure()).await;
    b.call(configure()).await;
    let power = |battery, visible| Call::SetPower { battery, visible };
    // An app that somebody sees counts more than the battery.
    for broker in [&mut a, &mut b] {
        assert_eq!(broker.call(power(true, true)).await, Reply::SetPower);
    }
    let (mut at_a, mut at_b) = (a.attach(2).await, b.attach(1).await);
    at_a.end.flush().await;
    at_b.end.flush().await;
    tokio::join!(at_a.reached(2), at_b.reached(1));
    at_a.end.flush().await;
    at_b.end.flush().await;
    let quiet = Duration::from_millis(1_500);
    assert!(timeout(quiet, at_b.next()).await.is_err());

    for broker in [&mut a, &mut b] {
        broker.call(power(true, false)).await;
    }
    tokio::join!(at_a.lost(2), at_b.lost(1));
    assert!(timeout(quiet, at_b.next()).await.is_err());
    b.call(power(true, true)).await;
    tokio::join!(at_a.reached(2), at_b.reached(1));
}

#[tokio::test]
async fn a_store_that_breaks_the_rules_is_dropped() {
    let dir = Dir::new(3);
    let (mut broker, _task) = start(&dir, &[]);
    let refused = broker.call(Call::Configure {
        announce: false,
        entered: Some("127.0.0.1:1".into()),
    });
    assert!(matches!(
        refused.await,
        Reply::Configure(SyncControlConfigureReply::Refused { .. })
    ));
    broker.call(configure()).await;
    let nonsense = [
        Out::SpaceEnds,
        Out::Tags {
            tags: vec![[1; 32]],
        },
        Out::Have {
            space: SPACE,
            bytes: vec![1, 2, 3],
            last: true,
        },
    ];
    for out in nonsense {
        let mut store = broker.attach(4).await;
        store.say(out);
        assert!(store.end.next().await.is_none());
    }
    // The key is damaged.
    let path = dir.0.join("connection");
    let mut bytes = fs::read(&path).unwrap();
    bytes[20] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(connection_secret(&dir.0).is_err());
}
