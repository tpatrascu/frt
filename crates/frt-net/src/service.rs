//! The sync service as a process: it connects [`Node`] with the stores and the broker.
//!
//! The broker has one channel with it, and each open store another one. There is a task for each
//! store, so a store that is busy holds up no other one. The service saves nothing but its port.
//! What it knows about spaces comes from the stores, so each has to be opened once after a start.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frt_ipc::{Error as IpcError, HEADER_LEN, HandleSet, ProtocolEvent, Socket};
use frt_sync::contact::{Address, Contact, MAX_ADDRESSES};
use frt_sync::crypto::{ConnectionKey, ConnectionSecret, DeviceKey, SpaceTag};
use frt_sync::mail::{MAX_MAIL_BYTES, ToMail};
use frt_sync::message::{MAX_MESSAGE_BYTES, WireMessage};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};

use crate::announce::Scope;
use crate::channel::Channel;
use crate::links::{DatabaseId, Ending, MessageId, Partner, Removed, Rules, Space, Voice};
use crate::mailbox::{MailRules, Place, ServerState};
use crate::node::{Event, Node, Settings};
use crate::pairing::PairingEvent;
use crate::proto::space_sync::{self, Call as StoreCall, Reply as StoreReply, StreamItem};
use crate::proto::sync_control::{self, Call, Event as ToBroker, Reply};
use crate::proto::{Out, SpaceSyncDeliverReply, SpaceSyncMailReply, SyncControlConfigureReply};

/// What fits into one message of a channel together with everything around it.
const PART_BYTES: usize = 60 * 1024;
/// So many parts of a message are on their way to a store at the same time.
const MAX_PARTS: usize = 4;
/// Fewer than a channel allows, so that no call fails because of the number.
const MAX_CALLS: usize = 24;
/// What a store may send before this side has handled it.
const WINDOW: u32 = 256 * 1024;
/// A store that has no room gets the message again after this time.
const BUSY_PAUSE: Duration = Duration::from_millis(50);
/// A store has ended before the next one opens, so its channel must be closed.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// The most of each kind that a store can say about a space. There are fewer devices in one.
const MAX_LISTED: usize = 16_384;

const CONNECTION: &[u8; 8] = b"FRTCONN\0";
const KEY_FILE_BYTES: usize = 8 + 32 + 32;

/// Where the service is, and for tests, whom it can find.
pub struct Options {
    /// Has the key of the connections, which the broker has made, and the last port.
    pub dir: PathBuf,
    pub scope: Scope,
    pub instead: HashMap<ConnectionKey, SocketAddr>,
    pub rules: Rules,
    pub mail_rules: MailRules,
}

/// The same for the mailbox.
#[must_use]
pub fn short_mail_pauses() -> MailRules {
    MailRules {
        pause_ms: 20,
        longest_pause_ms: 200,
        help_ms: (200, 600),
        probe_ms: 400,
        later_ms: 20,
        look_ms: 200,
        spreads: false,
        ..MailRules::default()
    }
}

/// For tests that interrupt something all the time.
#[must_use]
pub fn short_pauses() -> Rules {
    Rules {
        pause_ms: 20,
        longest_pause_ms: 200,
        refresh_ms: 100,
        start_ms: 20,
        idle_ms: 500,
        ..Rules::default()
    }
}

fn connection_secret(dir: &Path) -> io::Result<ConnectionSecret> {
    let bytes = fs::read(dir.join("connection"))?;
    let content = (bytes.len() == KEY_FILE_BYTES)
        .then(|| bytes.split_at(KEY_FILE_BYTES - 32))
        .filter(|(content, hash)| blake3::hash(content).as_bytes() == hash)
        .and_then(|(content, _)| content.strip_prefix(CONNECTION));
    let seed = content.and_then(|seed| seed.try_into().ok());
    seed.map(ConnectionSecret::from_seed)
        .ok_or_else(|| io::Error::other("the key of the connections is damaged"))
}

/// The last one, if it is known. Without it, others need new contacts, which is no harm.
fn last_port(dir: &Path) -> Option<u16> {
    let text = fs::read_to_string(dir.join("port")).ok()?;
    text.trim().parse().ok()
}

fn remember_port(dir: &Path, port: u16) -> io::Result<()> {
    if last_port(dir) == Some(port) {
        return Ok(());
    }
    let new = dir.join("port.new");
    fs::write(&new, format!("{port}\n"))?;
    fs::rename(new, dir.join("port"))
}

fn address(text: &str) -> Option<Address> {
    let address: SocketAddr = text.parse().ok()?;
    Address::new(address.ip(), address.port())
}

fn texts(addresses: &[Address]) -> Vec<String> {
    let text = |&address| SocketAddr::from(address).to_string();
    addresses.iter().map(text).collect()
}

/// An open store.
struct Store {
    orders: mpsc::UnboundedSender<Order>,
    task: JoinHandle<()>,
}

/// What a store has to hear, in this order.
enum Order {
    Reachable(Arc<Vec<String>>),
    /// With the space whose turn it is, if the device is its host.
    Reached(DeviceKey, Option<u64>),
    Lost(DeviceKey),
    Refused(u64),
    Deliver(MessageId, Arc<Vec<u8>>),
    /// About the mailbox of this space.
    Mail(u64, Vec<u8>),
}

struct Service {
    options: Options,
    broker: Channel,
    own: ConnectionKey,
    secret: Option<ConnectionSecret>,
    node: Option<Arc<Node>>,
    events: Option<mpsc::UnboundedReceiver<Event>>,
    /// [`DatabaseId`] is the place in `names`.
    numbers: HashMap<[u8; 32], DatabaseId>,
    names: Vec<[u8; 32]>,
    stores: HashMap<DatabaseId, Store>,
    /// How others can reach this computer, once that is known.
    addresses: Option<Arc<Vec<String>>>,
    /// Whether to save energy.
    saves: bool,
}

/// Works until the broker closes the channel. Must be called within a tokio runtime with time and
/// network.
pub async fn run(broker: Socket, options: Options) -> io::Result<()> {
    let secret = connection_secret(&options.dir)?;
    let mut service = Service {
        options,
        broker: Channel::new(broker, sync_control::VERSION)?,
        own: secret.public(),
        secret: Some(secret),
        node: None,
        events: None,
        numbers: HashMap::new(),
        names: Vec::new(),
        stores: HashMap::new(),
        addresses: None,
        saves: false,
    };
    loop {
        let happens = async {
            match &mut service.events {
                Some(events) => events.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            said = service.broker.next() => match said {
                Some(ProtocolEvent::IncomingCall { call_id, method, payload, handles, .. }) => {
                    service.on_call(call_id, method, &payload, handles).await;
                }
                Some(_) => {}
                None => break,
            },
            event = happens => match event {
                Some(event) => service.on_event(event).await,
                None => return Err(io::Error::other("the node has ended")),
            },
        }
    }
    service.close().await;
    Ok(())
}

impl Service {
    fn tell(&mut self, event: &ToBroker) {
        if let Ok((id, payload, handles)) = event.encode(sync_control::VERSION) {
            // If this fails, the channel is closed, and the loop sees it.
            let _ = self.broker.state.send_event(id, &payload, handles, false);
        }
    }

    async fn on_call(&mut self, id: u32, method: u16, payload: &[u8], handles: HandleSet) {
        let reply = match Call::decode(sync_control::VERSION, method, payload, handles) {
            Ok(Call::Configure { announce, entered }) => {
                let done = self.configure(announce, entered.as_deref()).await;
                Some(Reply::Configure(match done {
                    Ok(()) => SyncControlConfigureReply::Ok,
                    Err(reason) => SyncControlConfigureReply::Refused { reason },
                }))
            }
            Ok(Call::Attach { database, channel }) => Socket::from_channel_fd(channel, false)
                .and_then(|socket| self.attach(database, socket))
                .ok()
                .map(|()| Reply::Attach),
            Ok(Call::SetPower { battery, visible }) => {
                self.saves = battery && !visible;
                if let Some(node) = &self.node {
                    node.set_saving(self.saves).await;
                }
                Some(Reply::SetPower)
            }
            Ok(Call::Unavailable { database }) => {
                if let (Some(node), Some(&database)) = (&self.node, self.numbers.get(&database)) {
                    node.ended(database, Ending::Crashed).await;
                }
                Some(Reply::Unavailable)
            }
            Ok(Call::PairWait { promise }) => {
                if let Some(node) = &self.node {
                    node.wait_for_pair(promise).await;
                }
                Some(Reply::PairWait)
            }
            Ok(Call::PairWith {
                connection,
                addresses,
                promise,
            }) => {
                let addresses = addresses.iter().filter_map(|text| address(text));
                let addresses = addresses.take(MAX_ADDRESSES).collect();
                if let Some(node) = &self.node {
                    (node.pair(ConnectionKey(connection), addresses, promise)).await;
                }
                Some(Reply::PairWith)
            }
            Ok(Call::PairSay { message }) => {
                if let Some(node) = &self.node {
                    node.say_to_pair(message).await;
                }
                Some(Reply::PairSay)
            }
            Ok(Call::PairEnd) => {
                if let Some(node) = &self.node {
                    node.end_pair().await;
                }
                Some(Reply::PairEnd)
            }
            Err(_) => None,
        };
        let encoded = reply.and_then(|reply| reply.encode(sync_control::VERSION).ok());
        let state = &mut self.broker.state;
        let _ = match encoded {
            Some((_, payload, handles)) => state.send_reply_final(id, &payload, handles),
            None => state.send_reply_error(id, IpcError::Invalid),
        };
    }

    async fn configure(&mut self, announce: bool, entered: Option<&str>) -> Result<(), String> {
        let entered = match entered {
            Some(text) => Some(address(text).ok_or("this is not an address for others")?),
            None => None,
        };
        if let Some(node) = &self.node {
            node.set_announcing(announce).await;
            node.set_entered(entered).await;
            return Ok(());
        }
        let secret = self.secret.take().ok_or("the network did not start")?;
        let settings = Settings {
            port: last_port(&self.options.dir),
            announce,
            entered,
            scope: self.options.scope,
            instead: std::mem::take(&mut self.options.instead),
            rules: self.options.rules,
            mail_rules: self.options.mail_rules,
            ..Settings::new(secret)
        };
        let started = Node::start(settings).await;
        let (node, events) = started.map_err(|err| format!("cannot open a port: {err}"))?;
        self.remember(node.port());
        node.set_saving(self.saves).await;
        self.node = Some(Arc::new(node));
        self.events = Some(events);
        Ok(())
    }

    fn remember(&mut self, port: u16) {
        if let Err(err) = remember_port(&self.options.dir, port) {
            let reason = format!("cannot save the port: {err}");
            self.tell(&ToBroker::Failed { reason });
        }
    }

    fn attach(&mut self, name: [u8; 32], socket: Socket) -> io::Result<()> {
        let node = self.node.clone();
        let node = node.ok_or_else(|| io::Error::other("not configured"))?;
        let database = *self.numbers.entry(name).or_insert_with(|| {
            self.names.push(name);
            DatabaseId(self.names.len() as u64 - 1)
        });
        let channel = Channel::new(socket, space_sync::VERSION)?;
        let (orders, receiver) = mpsc::unbounded_channel();
        if let Some(addresses) = &self.addresses {
            let _ = orders.send(Order::Reachable(Arc::clone(addresses)));
        }
        let before = self.stores.remove(&database);
        let talk = Talk::new(channel, database, node, self.own);
        let task = tokio::spawn(async move {
            if let Some(Store { orders, mut task }) = before {
                let ends = timeout(LAST_WORDS, &mut task).await;
                if ends.is_err() {
                    task.abort();
                    talk.node.ended(database, Ending::Crashed).await;
                }
                drop(orders);
            }
            talk.run(receiver).await;
        });
        self.stores.insert(database, Store { orders, task });
        Ok(())
    }

    async fn on_event(&mut self, event: Event) {
        let (database, order) = match event {
            Event::Start(database) => {
                let database = self.names[database.0 as usize];
                self.tell(&ToBroker::Need { database });
                return;
            }
            Event::Deliver {
                message,
                database,
                bytes,
            } => (database, Order::Deliver(message, bytes)),
            Event::Reached(voice) => (voice.database, Order::Reached(voice.device, None)),
            Event::Turn(voice) => {
                let turn = Some(voice.space);
                (voice.database, Order::Reached(voice.device, turn))
            }
            Event::Lost(voice) => (voice.database, Order::Lost(voice.device)),
            Event::Addresses(addresses) => {
                let addresses = Arc::new(texts(&addresses));
                self.addresses = Some(Arc::clone(&addresses));
                for store in self.stores.values() {
                    let _ = store.orders.send(Order::Reachable(Arc::clone(&addresses)));
                }
                let addresses = addresses.to_vec();
                self.tell(&ToBroker::Addresses { addresses });
                return;
            }
            Event::Port(port) => {
                self.remember(port);
                return;
            }
            Event::Refused(voice) => (voice.database, Order::Refused(voice.space)),
            Event::Mail(place, said) => (place.database, Order::Mail(place.space, said.encode())),
            Event::Server(place, state) => return self.tell_server(place, state),
            Event::Pairing(event) => {
                self.tell(&match event {
                    PairingEvent::Reached(key) => ToBroker::PairReached { connection: key.0 },
                    PairingEvent::Heard(message) => ToBroker::PairHeard { message },
                    PairingEvent::Lost => ToBroker::PairLost,
                });
                return;
            }
            Event::Failed(reason) => {
                self.tell(&ToBroker::Failed { reason });
                return;
            }
        };
        // If the store has just ended, the next one gets everything that it needs.
        if let Some(store) = self.stores.get(&database) {
            let _ = store.orders.send(order);
        }
    }

    fn tell_server(&mut self, place: Place, state: ServerState) {
        let Some(node) = &self.node else {
            return;
        };
        let unix = SystemTime::now().duration_since(UNIX_EPOCH);
        let unix = unix.map_or(0, |since| since.as_millis() as u64);
        let now = node.now();
        let last_contact_ms =
            (state.last_contact).map(|at| unix - now.saturating_sub(at).min(unix));
        self.tell(&ToBroker::Server {
            database: self.names[place.database.0 as usize],
            space: place.space,
            reachable: state.reachable,
            known: state.known,
            last_contact_ms,
            used_bytes: state.used_bytes,
        });
    }

    /// The others can still read what was sent.
    async fn close(&mut self) {
        for (_, store) in self.stores.drain() {
            store.task.abort();
            let _ = store.task.await;
        }
        if let Some(node) = self.node.take().and_then(Arc::into_inner) {
            node.close().await;
        }
    }
}

/// What is on its way to a store.
#[derive(Debug, Clone, Copy)]
enum What {
    Message(MessageId),
    Mail(u64),
}

/// A message on its way to a store.
struct Sending {
    what: What,
    bytes: Arc<Vec<u8>>,
    /// Everything before is on its way.
    at: usize,
    /// Calls without an answer, except the last one.
    parts: HashSet<u32>,
    last: Option<u32>,
    /// The store had no room, so all of it goes again at this time.
    again: Option<Instant>,
}

impl Sending {
    fn new(what: What, bytes: Arc<Vec<u8>>) -> Self {
        Self {
            what,
            bytes,
            at: 0,
            parts: HashSet::new(),
            last: None,
            again: None,
        }
    }
}

/// The conversation with an open store.
struct Talk {
    channel: Channel,
    database: DatabaseId,
    node: Arc<Node>,
    own: ConnectionKey,
    queue: VecDeque<Order>,
    sending: Option<Sending>,
    /// The number of the space that the store is talking about.
    space: Option<(u64, Space)>,
    /// The part of the list of all spaces that is here.
    spaces: BTreeSet<u64>,
    part: Vec<u8>,
    haves: BTreeMap<u64, Arc<WireMessage>>,
    /// Calls that tell the store of a device, and have no answer yet.
    telling: HashMap<u32, DeviceKey>,
    /// See [`Ending::InOrder`].
    heard_of: BTreeSet<DeviceKey>,
    /// Handled since the store last got credit for it.
    handled: u32,
}

/// The store does not keep to the interface, or is gone.
struct Broken;

impl Talk {
    fn new(channel: Channel, database: DatabaseId, node: Arc<Node>, own: ConnectionKey) -> Self {
        Self {
            channel,
            database,
            node,
            own,
            queue: VecDeque::new(),
            sending: None,
            space: None,
            spaces: BTreeSet::new(),
            part: Vec::new(),
            haves: BTreeMap::new(),
            telling: HashMap::new(),
            heard_of: BTreeSet::new(),
            handled: 0,
        }
    }

    async fn run(mut self, mut orders: mpsc::UnboundedReceiver<Order>) {
        self.node.opened(self.database).await;
        let ending = match self.talk(&mut orders).await {
            Ok(()) => Ending::InOrder {
                haves: std::mem::take(&mut self.haves),
                heard_of: std::mem::take(&mut self.heard_of),
            },
            Err(Broken) => Ending::Crashed,
        };
        self.node.ended(self.database, ending).await;
    }

    async fn talk(&mut self, orders: &mut mpsc::UnboundedReceiver<Order>) -> Result<(), Broken> {
        let follow = (self.channel.state)
            .start_call(
                space_sync::METHOD_FOLLOW,
                true,
                WINDOW,
                &self.encode(&StoreCall::Follow)?,
                HandleSet::new(),
            )
            .map_err(|_| Broken)?;
        loop {
            self.send_more()?;
            let again = self.sending.as_ref().and_then(|sending| sending.again);
            tokio::select! {
                said = self.channel.next() => match said.ok_or(Broken)? {
                    ProtocolEvent::ReplyItem { call_id, payload, .. } if call_id == follow => {
                        self.on_out(&payload).await?;
                        self.give_credit(follow, payload.len())?;
                    }
                    ProtocolEvent::ReplyFinal { call_id, .. } if call_id == follow => return Ok(()),
                    ProtocolEvent::ReplyFinal { call_id, payload, .. } => {
                        self.on_answer(call_id, &payload).await?;
                    }
                    ProtocolEvent::HandshakeComplete { .. } => {}
                    _ => return Err(Broken),
                },
                // It ends together with the service.
                Some(order) = orders.recv() => self.queue.push_back(order),
                () = sleep_until(again.unwrap_or_else(Instant::now)), if again.is_some() => {
                    let sending = self.sending.as_mut().expect("it has a time");
                    (sending.again, sending.at) = (None, 0);
                }
            }
        }
    }

    fn encode(&self, call: &StoreCall) -> Result<Vec<u8>, Broken> {
        let encoded = call.encode(space_sync::VERSION).map_err(|_| Broken)?;
        Ok(encoded.1)
    }

    fn call(&mut self, call: &StoreCall) -> Result<u32, Broken> {
        let (method, payload, _) = call.encode(space_sync::VERSION).map_err(|_| Broken)?;
        self.channel.call(method, &payload).ok_or(Broken)
    }

    /// Everything for which there is room. A message holds up what comes after it.
    fn send_more(&mut self) -> Result<(), Broken> {
        while self.channel.state.active_outbound_count() < MAX_CALLS {
            if let Some(sending) = &mut self.sending {
                if sending.again.is_some()
                    || sending.last.is_some()
                    || sending.parts.len() >= MAX_PARTS
                {
                    return Ok(());
                }
                let end = sending.bytes.len().min(sending.at + PART_BYTES);
                let bytes = sending.bytes[sending.at..end].to_vec();
                let last = end == sending.bytes.len();
                sending.at = end;
                let call = match sending.what {
                    What::Message(_) => StoreCall::Deliver { bytes, last },
                    What::Mail(space) => StoreCall::Mail { space, bytes, last },
                };
                let id = self.call(&call)?;
                let sending = self.sending.as_mut().expect("it is still there");
                if last {
                    sending.last = Some(id);
                } else {
                    sending.parts.insert(id);
                }
                continue;
            }
            let Some(order) = self.queue.pop_front() else {
                return Ok(());
            };
            if let Order::Reached(device, _) | Order::Lost(device) = order {
                self.telling.retain(|_, told| *told != device);
                self.heard_of.remove(&device);
            }
            let reached = match order {
                Order::Reached(device, _) => Some(device),
                _ => None,
            };
            let call = match order {
                Order::Reachable(addresses) => StoreCall::SetReachable {
                    connection: self.own.0,
                    addresses: addresses.to_vec(),
                },
                Order::Reached(device, turn) => StoreCall::Reached {
                    device: device.0,
                    turn,
                },
                Order::Lost(device) => StoreCall::Lost { device: device.0 },
                Order::Refused(space) => StoreCall::Refused { space },
                Order::Deliver(message, bytes) => {
                    self.sending = Some(Sending::new(What::Message(message), bytes));
                    continue;
                }
                Order::Mail(space, bytes) => {
                    self.sending = Some(Sending::new(What::Mail(space), Arc::new(bytes)));
                    continue;
                }
            };
            let id = self.call(&call)?;
            self.telling.extend(reached.map(|device| (id, device)));
        }
        Ok(())
    }

    async fn on_answer(&mut self, id: u32, payload: &[u8]) -> Result<(), Broken> {
        if let Some(device) = self.telling.remove(&id) {
            self.heard_of.insert(device);
            return Ok(());
        }
        let Some(sending) = &mut self.sending else {
            return Ok(());
        };
        if sending.last != Some(id) {
            sending.parts.remove(&id);
            return Ok(());
        }
        let what = sending.what;
        let method = match what {
            What::Message(_) => space_sync::METHOD_DELIVER,
            What::Mail(_) => space_sync::METHOD_MAIL,
        };
        let reply = StoreReply::decode(space_sync::VERSION, method, payload, HandleSet::new());
        match reply {
            // While this waits, its bytes count, so nobody reads more from its connection.
            Ok(
                StoreReply::Deliver(SpaceSyncDeliverReply::Busy)
                | StoreReply::Mail(SpaceSyncMailReply::Busy),
            ) => {
                sending.last = None;
                sending.again = Some(Instant::now() + BUSY_PAUSE);
            }
            Ok(StoreReply::Deliver(_) | StoreReply::Mail(_)) => {
                self.sending = None;
                if let What::Message(message) = what {
                    self.node.taken(message, self.database).await;
                }
            }
            _ => return Err(Broken),
        }
        Ok(())
    }

    fn give_credit(&mut self, follow: u32, payload: usize) -> Result<(), Broken> {
        self.handled += (HEADER_LEN + payload) as u32;
        if self.handled >= WINDOW / 2 {
            let handled = std::mem::take(&mut self.handled);
            let given = self.channel.state.send_credit(follow, handled);
            given.map_err(|_| Broken)?;
        }
        Ok(())
    }

    /// Returns the message once it is complete.
    fn add(&mut self, bytes: &[u8], last: bool) -> Result<Option<WireMessage>, Broken> {
        let bytes = self.add_up_to(MAX_MESSAGE_BYTES, bytes, last)?;
        let message = bytes.map(|bytes| WireMessage::decode(&bytes));
        message.transpose().map_err(|_| Broken)
    }

    fn add_up_to(
        &mut self,
        most: usize,
        bytes: &[u8],
        last: bool,
    ) -> Result<Option<Vec<u8>>, Broken> {
        if self.part.len() + bytes.len() > most {
            return Err(Broken);
        }
        self.part.extend_from_slice(bytes);
        Ok(last.then(|| std::mem::take(&mut self.part)))
    }

    async fn on_out(&mut self, payload: &[u8]) -> Result<(), Broken> {
        let method = space_sync::METHOD_FOLLOW;
        let item = StreamItem::decode(space_sync::VERSION, method, payload, HandleSet::new());
        let StreamItem::Follow(out) = item.map_err(|_| Broken)?;
        match out {
            Out::SpaceBegins {
                space,
                invited_until,
            } => {
                let invited_until = invited_until.and_then(|until| self.time_of(until));
                let new = Space {
                    invited_until,
                    ..Space::default()
                };
                self.space = Some((space, new));
            }
            Out::Tags { tags } => {
                let (_, space) = self.space.as_mut().ok_or(Broken)?;
                space.tags.extend(tags.into_iter().map(SpaceTag));
                if space.tags.len() > MAX_LISTED {
                    return Err(Broken);
                }
            }
            Out::Partners { contacts } => {
                let (_, space) = self.space.as_mut().ok_or(Broken)?;
                for contact in contacts {
                    let contact = Contact::decode(&contact).map_err(|_| Broken)?;
                    // The store has checked it too, so this only fails if the store is broken.
                    space
                        .partners
                        .push(Partner::new(&contact).map_err(|_| Broken)?);
                }
                if space.partners.len() > MAX_LISTED {
                    return Err(Broken);
                }
            }
            Out::Removed {
                device,
                connection,
                notice,
            } => {
                let (_, space) = self.space.as_mut().ok_or(Broken)?;
                let notice = WireMessage::decode(&notice).map_err(|_| Broken)?;
                space.removed.push(Removed {
                    device: DeviceKey(device),
                    connection: connection.map(ConnectionKey),
                    notice: Arc::new(notice),
                });
                if space.removed.len() > MAX_LISTED {
                    return Err(Broken);
                }
            }
            Out::Host {
                device,
                connection,
                addresses,
                joined,
            } => {
                let (_, space) = self.space.as_mut().ok_or(Broken)?;
                space.has_joined = joined;
                if addresses.len() > MAX_ADDRESSES {
                    return Err(Broken);
                }
                let addresses = addresses.iter().filter_map(|text| address(text));
                space.host = Some(Partner::host(
                    DeviceKey(device),
                    ConnectionKey(connection),
                    addresses.collect(),
                ));
            }
            Out::Spaces { spaces, last } => {
                self.spaces.extend(spaces);
                if self.spaces.len() > MAX_LISTED {
                    return Err(Broken);
                }
                if last {
                    let all = std::mem::take(&mut self.spaces);
                    self.node.keep_spaces(self.database, all).await;
                }
            }
            Out::SpaceGone { space } => self.node.remove_space(self.database, space).await,
            Out::SpaceEnds => {
                let (number, space) = self.space.take().ok_or(Broken)?;
                self.node.set_space(self.database, number, space).await;
            }
            Out::Part {
                space,
                to,
                bytes,
                last,
            } => {
                if let Some(message) = self.add(&bytes, last)? {
                    let to = Voice {
                        database: self.database,
                        space,
                        device: DeviceKey(to),
                    };
                    self.node.send(to, &message).await;
                }
            }
            Out::Answer {
                space,
                to,
                bytes,
                last,
            } => {
                if let Some(message) = self.add(&bytes, last)? {
                    let to = Voice {
                        database: self.database,
                        space,
                        device: DeviceKey(to),
                    };
                    self.node.answered(to, Arc::new(message)).await;
                }
            }
            Out::Mail { space, bytes, last } => {
                if let Some(bytes) = self.add_up_to(MAX_MAIL_BYTES, &bytes, last)? {
                    let said = ToMail::decode(&bytes).map_err(|_| Broken)?;
                    let database = self.database;
                    self.node.mail(Place { database, space }, said).await;
                }
            }
            Out::Have { space, bytes, last } => {
                if let Some(message) = self.add(&bytes, last)? {
                    self.haves.insert(space, Arc::new(message));
                }
            }
        }
        Ok(())
    }

    /// The rules have a clock of their own. `None` if the time is over.
    fn time_of(&self, unix_secs: u64) -> Option<u64> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let left = Duration::from_secs(unix_secs).checked_sub(now)?;
        Some(self.node.now().saturating_add(left.as_millis() as u64))
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
