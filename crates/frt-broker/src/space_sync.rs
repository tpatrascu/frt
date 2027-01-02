//! The conversation of a store with the sync service.
//!
//! The store says something on the thread that writes, which must not wait. So everything goes into
//! a queue here, and from there to the service as fast as it gives credit. If the service does not
//! read, the queue has a limit. Then the channel is closed, and everything begins again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use frt_ipc::{ChannelId, HEADER_LEN, HandleSet, ServiceHandle};
use frt_store::outside::Stage;
use frt_store::store::Store;
use frt_store::sync::{Member, SyncEvent};
use frt_sync::contact::Address;
use frt_sync::crypto::DeviceKey;
use frt_sync::mail::MAX_MAIL_BYTES;

use crate::proto::store_control::Event;
use crate::proto::{AwayStage, MemberRecord};
use crate::sync_proto::Out;
use crate::sync_proto::space_sync::StreamItem;

/// What fits into one message of a channel together with everything around it.
const PART_BYTES: usize = 60 * 1024;
/// So many keys go into one message.
const MAX_KEYS: usize = 1_000;
/// What may wait for the service. A copy of a space comes in parts, only a few at a time.
const MAX_WAITING_BYTES: usize = 64 << 20;
/// The broker hears of messages at most this often.
const TAKEN_PAUSE: Duration = Duration::from_millis(100);
/// How long a store that ends finishes what it has begun, and then waits until the service has read
/// its last words. Before that, how long it waits for a service that is new. The broker gives it more
/// time than all of them together.
const FINISH: Duration = Duration::from_secs(3);
const FIRST_WORDS: Duration = Duration::from_secs(1);
const LAST_WORDS: Duration = Duration::from_secs(2);

enum Item {
    Out(Out),
    /// Sent up to `at`.
    Message {
        space: u64,
        to: To,
        bytes: Vec<u8>,
        at: usize,
    },
    /// The store ends in order.
    End,
}

#[derive(Debug, Clone, Copy)]
enum To {
    Partner(DeviceKey),
    /// It wants to join, and is not a partner yet.
    Stranger(DeviceKey),
    /// Whoever asks when the store does not run.
    Anybody,
    /// The mailbox of the space.
    Server,
}

impl Item {
    fn cost(&self) -> usize {
        match self {
            Item::Message { bytes, .. } => bytes.len(),
            // Contacts and tags have a few hundred bytes each.
            Item::Out(_) | Item::End => 1_024,
        }
    }
}

struct Inner {
    /// The channel of the service.
    channel: Option<ChannelId>,
    /// Its call that everything is said to.
    follow: Option<u32>,
    credit: i64,
    queue: VecDeque<Item>,
    waiting: usize,
    /// The broker knows that these have changed, and has not asked yet.
    changed: BTreeSet<u64>,
    taken: Option<Instant>,
    /// What the broker has to hear before the answer to `Open`.
    early: Option<Vec<Event>>,
    is_ending: bool,
    /// The service has asked for everything, and the store has begun to say it.
    is_greeted: bool,
    /// It is too late to ask.
    is_over: bool,
}

/// Shared by the thread that writes, the one of the channels, and the one that waits for the end.
pub(crate) struct Link {
    handle: ServiceHandle,
    broker: ChannelId,
    inner: Mutex<Inner>,
    closed: Condvar,
}

/// For [`Link::deliver`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Room {
    Open,
    /// The store takes nothing more.
    Ending,
}

/// Those that can be in a contact.
pub(crate) fn addresses(texts: &[String]) -> Vec<Address> {
    let parse = |text: &String| text.parse::<SocketAddr>().ok();
    let addresses = texts.iter().filter_map(parse);
    addresses
        .filter_map(|address| Address::new(address.ip(), address.port()))
        .collect()
}

impl Link {
    pub(crate) fn new(handle: ServiceHandle, broker: ChannelId) -> Arc<Self> {
        Arc::new(Self {
            handle,
            broker,
            inner: Mutex::new(Inner {
                channel: None,
                follow: None,
                credit: 0,
                queue: VecDeque::new(),
                waiting: 0,
                changed: BTreeSet::new(),
                taken: None,
                early: Some(vec![]),
                is_ending: false,
                is_greeted: false,
                is_over: false,
            }),
            closed: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Everything that the store has to say.
    pub(crate) fn on_event(&self, event: SyncEvent) {
        match event {
            SyncEvent::Message { space, out } => {
                let item = Item::Message {
                    space,
                    to: To::Partner(out.to),
                    bytes: out.message.encode(),
                    at: 0,
                };
                self.say([item]);
            }
            SyncEvent::Answer { space, to, message } => {
                self.say([Item::Message {
                    space,
                    to: To::Stranger(to),
                    bytes: message.encode(),
                    at: 0,
                }]);
            }
            SyncEvent::Mail { space, said } => {
                self.say([Item::Message {
                    space,
                    to: To::Server,
                    bytes: said.encode(),
                    at: 0,
                }]);
            }
            SyncEvent::ListWanted { space, list } => {
                self.tell_broker(Event::ListWanted {
                    space,
                    id: list.id,
                    server: list.server.encode(),
                    tag: list.tag.0,
                    replaces: list.replaces.map(|tag| tag.0),
                    number: list.number,
                    connections: list.connections.iter().map(|key| key.0).collect(),
                    adds_only: list.adds_only,
                });
            }
            SyncEvent::SignersWanted { space, due } => {
                self.tell_broker(Event::SignersWanted {
                    space,
                    server: due.server.encode(),
                    replaces: due.replaces,
                    owners: due.owners.iter().map(|owner| owner.0).collect(),
                });
            }
            SyncEvent::Spaces { all } => {
                let all: Vec<_> = all.into_iter().collect();
                let parts: Vec<_> = all.chunks(MAX_KEYS).collect();
                let mut items: Vec<_> = (parts.iter().enumerate())
                    .map(|(at, part)| Out::Spaces {
                        spaces: part.to_vec(),
                        last: at + 1 == parts.len(),
                    })
                    .collect();
                if items.is_empty() {
                    items.push(Out::Spaces {
                        spaces: vec![],
                        last: true,
                    });
                }
                self.say(items.into_iter().map(Item::Out));
            }
            SyncEvent::SpaceGone { space } => self.say([Item::Out(Out::SpaceGone { space })]),
            SyncEvent::Outside { space, stage } => {
                let stage = away_stage(stage);
                self.tell_broker(Event::Away { space, stage });
            }
            SyncEvent::Asked { request, .. } => {
                let request = request.encode();
                self.tell_broker(Event::JoinAsked { request });
            }
            SyncEvent::LeaveAsked { request, .. } => {
                let request = request.encode();
                self.tell_broker(Event::LeaveAsked { request });
            }
            SyncEvent::Partners {
                space,
                tags,
                contacts,
                removed,
                invited_until,
                host,
            } => {
                if self.lock().follow.is_none() {
                    return;
                }
                let mut items = vec![Out::SpaceBegins {
                    space,
                    invited_until,
                }];
                let tags: Vec<_> = tags.into_iter().map(|tag| tag.0).collect();
                items.extend(tags.chunks(MAX_KEYS).map(|tags| Out::Tags {
                    tags: tags.to_vec(),
                }));
                // Each has at most eight addresses, so this many always fit.
                let contacts: Vec<_> = contacts.into_values().map(|c| c.encode()).collect();
                items.extend(contacts.chunks(64).map(|contacts| Out::Partners {
                    contacts: contacts.to_vec(),
                }));
                items.extend(removed.into_iter().map(|gone| Out::Removed {
                    device: gone.device.0,
                    connection: gone.connection.map(|key| key.0),
                    notice: gone.notice.encode(),
                }));
                items.extend(host.map(|host| {
                    let texts = host.addresses.iter();
                    Out::Host {
                        device: host.device.0,
                        connection: host.connection.0,
                        addresses: texts
                            .map(|&address| SocketAddr::from(address).to_string())
                            .collect(),
                        joined: host.has_joined,
                    }
                }));
                items.push(Out::SpaceEnds);
                self.say(items.into_iter().map(Item::Out));
            }
            SyncEvent::Members {
                space,
                name,
                members,
                invited_until,
                has_server: server,
                is_removed: removed,
            } => {
                let parts = member_parts(&members);
                let count = parts.len();
                for (at, members) in parts.into_iter().enumerate() {
                    self.tell_broker(Event::Members {
                        space,
                        name: name.as_ref().map(ToString::to_string),
                        first: at == 0,
                        members,
                        last: at + 1 == count,
                        invited_until,
                        server,
                        removed,
                    });
                }
            }
            SyncEvent::State { space } => {
                if self.lock().changed.insert(space) {
                    self.tell_broker(Event::SpaceChanged { space });
                }
            }
            SyncEvent::Failed { space, reason } => {
                eprintln!("frt-store: exchange of space {space}: {reason}");
            }
        }
    }

    /// Somebody looks at the state of the space now.
    pub(crate) fn asked(&self, space: u64) {
        self.lock().changed.remove(&space);
    }

    /// The store is open. If the broker counted it as open without knowing its spaces, and then
    /// crashed, it would believe that there are none.
    pub(crate) fn opened(&self) -> Vec<Event> {
        self.lock().early.take().unwrap_or_default()
    }

    fn tell_broker(&self, event: Event) {
        if let Some(early) = &mut self.lock().early {
            return early.push(event);
        }
        if let Ok((id, payload, handles)) = event.encode(1) {
            (self.handle).send_event(self.broker, id, payload, handles, false);
        }
    }

    /// The service has a new channel. Returns the last one, if it is still open.
    pub(crate) fn open(&self, channel: ChannelId) -> Option<ChannelId> {
        let mut inner = self.lock();
        inner.forget();
        inner.channel.replace(channel)
    }

    pub(crate) fn is(&self, channel: ChannelId) -> bool {
        self.lock().channel == Some(channel)
    }

    /// Everything is said to this call from now on. `false` if there is one already.
    pub(crate) fn follow(&self, call: u32, credit: u32) -> bool {
        let mut inner = self.lock();
        if inner.follow.is_some() || inner.is_over {
            return false;
        }
        (inner.follow, inner.credit) = (Some(call), i64::from(credit));
        true
    }

    /// See `is_greeted`.
    pub(crate) fn greeted(&self) {
        self.lock().is_greeted = true;
        self.closed.notify_all();
    }

    pub(crate) fn credit(&self, call: u32, bytes: u32) {
        let mut inner = self.lock();
        if inner.follow == Some(call) {
            inner.credit += i64::from(bytes);
            self.send(&mut inner);
        }
    }

    /// `false` if another one has taken its place.
    pub(crate) fn closed(&self, channel: ChannelId) -> bool {
        let mut inner = self.lock();
        let was_last = inner.channel == Some(channel);
        if was_last {
            inner.channel = None;
            inner.forget();
            self.closed.notify_all();
        }
        was_last
    }

    /// Messages of others that are not taken now come again to the next store.
    pub(crate) fn room(&self) -> Room {
        if self.lock().is_ending {
            Room::Ending
        } else {
            Room::Open
        }
    }

    /// The broker lets the store run for as long as messages come.
    pub(crate) fn taken(&self) {
        let now = Instant::now();
        {
            let mut inner = self.lock();
            if (inner.taken).is_some_and(|last| now.duration_since(last) < TAKEN_PAUSE) {
                return;
            }
            inner.taken = Some(now);
        }
        self.tell_broker(Event::MessageTaken);
    }

    fn say(&self, items: impl IntoIterator<Item = Item>) {
        let mut inner = self.lock();
        if inner.follow.is_none() {
            // Nobody is connected, or the service begins again soon and then hears everything.
            return;
        }
        for item in items {
            inner.waiting += item.cost();
            inner.queue.push_back(item);
        }
        if inner.waiting > MAX_WAITING_BYTES {
            inner.forget();
            if let Some(channel) = inner.channel {
                self.handle.close_channel(channel);
            }
            return;
        }
        self.send(&mut inner);
    }

    fn send(&self, inner: &mut Inner) {
        let (Some(channel), Some(call)) = (inner.channel, inner.follow) else {
            return;
        };
        while inner.credit > 0 {
            let Some(item) = inner.queue.front_mut() else {
                return;
            };
            let (out, done) = match item {
                Item::Out(out) => (out.clone(), true),
                Item::Message {
                    space,
                    to,
                    bytes,
                    at,
                } => {
                    let end = bytes.len().min(*at + PART_BYTES);
                    let (part, last) = (bytes[*at..end].to_vec(), end == bytes.len());
                    *at = end;
                    let out = match to {
                        To::Partner(to) => Out::Part {
                            space: *space,
                            to: to.0,
                            bytes: part,
                            last,
                        },
                        To::Stranger(to) => Out::Answer {
                            space: *space,
                            to: to.0,
                            bytes: part,
                            last,
                        },
                        To::Anybody => Out::Have {
                            space: *space,
                            bytes: part,
                            last,
                        },
                        To::Server => Out::Mail {
                            space: *space,
                            bytes: part,
                            last,
                        },
                    };
                    (out, last)
                }
                Item::End => {
                    inner.forget();
                    let nothing = HandleSet::new();
                    self.handle.reply_final(channel, call, vec![], nothing);
                    return;
                }
            };
            if done {
                let item = inner.queue.pop_front().expect("just seen");
                inner.waiting -= item.cost();
            }
            let Ok((_, payload, handles)) = StreamItem::Follow(out).encode(1) else {
                // Nothing here is that long.
                inner.forget();
                self.handle.close_channel(channel);
                return;
            };
            inner.credit -= (HEADER_LEN + payload.len()) as i64;
            (self.handle).send_stream_item(channel, call, payload, handles);
        }
    }

    /// The broker wants the store to end. Nothing more is taken from now on.
    pub(crate) fn ends(&self) {
        self.lock().is_ending = true;
    }

    /// Finish what was begun, and leave what others ask for while the store does not run. Without
    /// that, the next contact starts the store again.
    pub(crate) fn say_goodbye(&self, store: &Store) {
        // The service may have got its channel just now. If it never heard which spaces there are, it
        // would not connect to anybody, and nobody would start the store again.
        let is_new = |inner: &mut Inner| inner.channel.is_some() && !inner.is_greeted;
        let waited = (self.closed).wait_timeout_while(self.lock(), FIRST_WORDS, is_new);
        let mut inner = waited.unwrap_or_else(|err| err.into_inner()).0;
        inner.is_over = true;
        if inner.follow.is_none() {
            return;
        }
        drop(inner);
        let is_followed = || self.lock().follow.is_some();
        store.hurry();
        let end = Instant::now() + FINISH;
        while !store.sync_is_quiet() && is_followed() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        let haves = store.last_haves().unwrap_or_else(|err| {
            eprintln!("frt-store: the last state of the spaces: {err}");
            BTreeMap::new()
        });
        let last = haves.into_iter().map(|(space, have)| Item::Message {
            space,
            to: To::Anybody,
            bytes: have.encode(),
            at: 0,
        });
        self.say(last.chain([Item::End]));
        // It closes the channel after the last word.
        let inner = self.lock();
        let still_open = |inner: &mut Inner| inner.channel.is_some();
        let _ = self
            .closed
            .wait_timeout_while(inner, LAST_WORDS, still_open);
    }
}

impl Inner {
    fn forget(&mut self) {
        self.follow = None;
        self.is_greeted = false;
        self.credit = 0;
        self.queue.clear();
        self.waiting = 0;
    }
}

fn away_stage(stage: Stage) -> AwayStage {
    match stage {
        Stage::Asking => AwayStage::Asking,
        Stage::Preview { members, rows } => AwayStage::Preview { members, rows },
        Stage::WaitingForHome => AwayStage::WaitingForHome,
        Stage::Copying { done, total } => AwayStage::Copying { done, total },
        Stage::Joined => AwayStage::Joined,
        Stage::Refused => AwayStage::Refused,
        Stage::Leaving { is_deleted } => AwayStage::Leaving {
            deleted: is_deleted,
        },
        Stage::Deleting => AwayStage::Deleting,
        Stage::Gone => AwayStage::Gone,
    }
}

/// The other end of it, in the broker.
pub(crate) fn stage(stage: AwayStage) -> Stage {
    match stage {
        AwayStage::Asking => Stage::Asking,
        AwayStage::Preview { members, rows } => Stage::Preview { members, rows },
        AwayStage::WaitingForHome => Stage::WaitingForHome,
        AwayStage::Copying { done, total } => Stage::Copying { done, total },
        AwayStage::Joined => Stage::Joined,
        AwayStage::Refused => Stage::Refused,
        AwayStage::Leaving { deleted } => Stage::Leaving {
            is_deleted: deleted,
        },
        AwayStage::Deleting => Stage::Deleting,
        AwayStage::Gone => Stage::Gone,
    }
}

fn member_parts(members: &[Member]) -> Vec<Vec<MemberRecord>> {
    let mut parts = vec![vec![]];
    let mut keys = 0;
    for member in members {
        let mut devices = member.devices.chunks(MAX_KEYS / 2);
        // Also somebody without a device.
        let mut next = Some(devices.next().unwrap_or(&[]));
        while let Some(devices_now) = next {
            // The person and the rest of the record take about as much as two devices, and the name up
            // to eight.
            let name = member.name.as_ref().map(ToString::to_string);
            let cost =
                devices_now.len() + 2 + name.as_ref().map_or(0, |name| name.len().div_ceil(32));
            if keys + cost > MAX_KEYS {
                parts.push(vec![]);
                keys = 0;
            }
            keys += cost;
            parts.last_mut().expect("never empty").push(MemberRecord {
                person: member.person.0,
                role: member.role.as_u16() as u8,
                name,
                devices: devices_now.iter().map(|device| device.0).collect(),
            });
            next = devices.next();
        }
    }
    parts
}

/// Puts a message of the service together. Much longer ones than allowed are refused.
#[derive(Default)]
pub(crate) struct Parts {
    bytes: Vec<u8>,
    is_too_long: bool,
}

impl Parts {
    /// Returns the message after its last part.
    pub(crate) fn add(&mut self, bytes: &[u8], last: bool) -> Option<Result<Vec<u8>, ()>> {
        if self.bytes.len() + bytes.len() > MAX_MAIL_BYTES {
            self.is_too_long = true;
            self.bytes = Vec::new();
        } else if !self.is_too_long {
            self.bytes.extend_from_slice(bytes);
        }
        if !last {
            return None;
        }
        let whole = std::mem::take(self);
        Some(if whole.is_too_long {
            Err(())
        } else {
            Ok(whole.bytes)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frt_store::own::Role;
    use frt_sync::crypto::PersonKey;
    use frt_sync::names::Name;

    #[test]
    fn long_lists_of_members_come_in_parts_that_fit() {
        let member = |person: u16, devices: u32| {
            let key = |n: u32| {
                let mut key = [0; 32];
                key[..4].copy_from_slice(&n.to_le_bytes());
                key
            };
            Member {
                person: PersonKey(key(person.into())),
                role: Role::Writer,
                name: Name::new(&"𝔸".repeat(64)).ok(),
                devices: (0..devices).map(|n| DeviceKey(key(n))).collect(),
            }
        };
        assert_eq!(member_parts(&[]), [vec![]]);
        let mut members: Vec<_> = (0..3_000).map(|person| member(person, 1)).collect();
        members.push(member(3_000, 4_096));
        members.push(member(3_001, 0));
        let parts = member_parts(&members);
        let mut count = (0, 0);
        for part in &parts {
            let event = Event::Members {
                space: 1,
                name: Some("𝔸".repeat(64)),
                first: true,
                members: part.clone(),
                last: false,
                invited_until: Some(1),
                server: true,
                removed: false,
            };
            assert!(event.encode(1).is_ok());
            count.0 += part.len();
            count.1 += part.iter().map(|m| m.devices.len()).sum::<usize>();
        }
        assert_eq!(count, (3_000 + 9 + 1, 3_000 + 4_096));
    }

    #[test]
    fn messages_that_are_too_long_are_refused_once() {
        let mut parts = Parts::default();
        assert_eq!(parts.add(&[1, 2], false), None);
        assert_eq!(parts.add(&[3], true), Some(Ok(vec![1, 2, 3])));
        let part = vec![0; 1 << 20];
        for _ in 0..MAX_MAIL_BYTES.div_ceil(1 << 20) + 3 {
            assert_eq!(parts.add(&part, false), None);
        }
        assert!(parts.bytes.len() <= MAX_MAIL_BYTES);
        assert_eq!(parts.add(&part, true), Some(Err(())));
        assert_eq!(parts.add(&[], true), Some(Ok(vec![])));
    }
}
