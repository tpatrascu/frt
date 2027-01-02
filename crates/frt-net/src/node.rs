//! iroh does what [`crate::links`] says.
//!
//! One task has all state: it asks the rules what to do, and does it. Everything that waits for the
//! network has a task of its own, and only reports to it. So no partner can hold up another one.
//!
//! The host, which knows the stores and the broker, calls [`Node`] and gets an [`Event`] for
//! everything that it has to do.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use frt_sync::contact::{Address, MAX_ADDRESSES};
use frt_sync::crypto::{ConnectionKey, ConnectionSecret};
use frt_sync::mail::{FromMail, ToMail};
use frt_sync::message::WireMessage;
use iroh::endpoint::Connection;
use iroh::{EndpointAddr, PublicKey, TransportAddr};
use netwatch::interfaces::State;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};

use crate::addresses::{self, OwnAddresses, Settling};
use crate::announce::{self, Announcer, Scope};
use crate::endpoint::{self, ALPN, Opened, SILENCE, is_link_local};
use crate::links::{Action, DatabaseId, Ending, LinkId, Links, MessageId, Rules, Space, Voice};
use crate::mail_line::{Lines, MailInput};
use crate::mailbox::{MailAction, MailRules, Mailbox, Place, ServerState};
use crate::network::Changes;
use crate::pairing::{self, Pairing, PairingEvent, PairingInput};
use crate::wake::Wake;
use crate::wire::{Heard, Outgoing, Streams, read_all, says_that_it_rests};

/// The most bytes that wait for all partners together.
const MAX_WAITING_FOR_ALL: usize = 64_000_000;

/// Whoever connects has to prove its key within this time.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// The most that are doing it at the same time. More are ignored.
const MAX_HANDSHAKES: usize = 64;
/// From so many on, they first have to show that they are at the address that they claim.
const FEW_HANDSHAKES: usize = 16;

/// An address that somebody has announced is forgotten if it is not announced again. They come
/// every 30 s.
const NEAR: Duration = Duration::from_secs(100);

/// After a change of network, look again a few times: the kernel first checks for a second or two
/// that nobody else has an IPv6 address, and does not say when it is done.
const LOOKS: u32 = 10;
const LOOK_PAUSE: Duration = Duration::from_secs(1);

/// An endpoint is given up without a farewell after this time.
const CLOSING: Duration = Duration::from_secs(1);

pub struct Settings {
    pub secret: ConnectionSecret,
    pub rules: Rules,
    pub mail_rules: MailRules,
    /// Use this port if it is free. Whoever remembers [`Node::port`] for the next time keeps the
    /// contacts that others have.
    pub port: Option<u16>,
    /// Whether to find devices in the local network, and to be found there.
    pub announce: bool,
    /// One that the user knows, for example of the router.
    pub entered: Option<Address>,
    pub scope: Scope,
    /// For tests: where these really are. A contact cannot name an address within this computer.
    #[doc(hidden)]
    pub instead: HashMap<ConnectionKey, SocketAddr>,
}

impl Settings {
    pub fn new(secret: ConnectionSecret) -> Self {
        Self {
            secret,
            rules: Rules::default(),
            mail_rules: MailRules::default(),
            port: None,
            announce: true,
            entered: None,
            scope: Scope::LocalNetworks,
            instead: HashMap::new(),
        }
    }
}

/// What the host has to do.
#[derive(Debug)]
pub enum Event {
    /// See [`Action::Start`].
    Start(DatabaseId),
    /// See [`Action::Deliver`]. The bytes are a [`WireMessage`].
    Deliver {
        message: MessageId,
        database: DatabaseId,
        bytes: Arc<Vec<u8>>,
    },
    /// See [`Action::Reached`].
    Reached(Voice),
    /// The same for the host of a space. Only this space may ask it something now.
    Turn(Voice),
    /// See [`Action::Lost`].
    Lost(Voice),
    /// Tell the stores that this device can be reached here from now on.
    Addresses(Vec<Address>),
    /// This port is used from now on instead of [`Node::port`].
    Port(u16),
    /// See [`Action::Refused`].
    Refused(Voice),
    /// Say this to the store, which is open. See [`crate::mailbox`].
    Mail(Place, FromMail),
    /// The time of the last contact is that of [`Node::now`].
    Server(Place, ServerState),
    /// See [`crate::pairing`].
    Pairing(PairingEvent),
    /// Something does not work at the moment. It is tried again.
    Failed(String),
}

enum Command {
    Opened(DatabaseId),
    Ended(DatabaseId, Ending),
    SetSpace(DatabaseId, u64, Space),
    RemoveSpace(DatabaseId, u64),
    KeepSpaces(DatabaseId, BTreeSet<u64>),
    RemoveDatabase(DatabaseId),
    Taken(MessageId, DatabaseId),
    Answered(Voice, Arc<WireMessage>),
    Send(Voice, Outgoing),
    Mail(Place, Box<ToMail>),
    SetAnnouncing(bool),
    SetEntered(Option<Address>),
    SetSaving(bool),
    Slept(Duration),
    WaitForPair([u8; 32]),
    Pair {
        to: ConnectionKey,
        addresses: Vec<Address>,
        promise: [u8; 32],
    },
    SayToPair(Vec<u8>),
    EndPair,
    Close(oneshot::Sender<()>),
    #[cfg(test)]
    Cut,
    #[cfg(test)]
    Look(oneshot::Sender<tests::Seen>),
    /// The computer has only these addresses.
    #[cfg(test)]
    Have(HashSet<IpAddr>),
}

/// All connections of this computer. They end when it is dropped.
///
/// The calls wait while the node has much to do. They belong to those of [`Links`] with the same
/// names.
#[derive(Debug)]
pub struct Node {
    commands: mpsc::Sender<Command>,
    port: u16,
    start: Instant,
    _task: JoinSet<()>,
}

impl Node {
    /// Must be called within a tokio runtime with time and network.
    pub async fn start(settings: Settings) -> io::Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let own = OwnAddresses::of(&State::new().await);
        let opened = endpoint::open(
            &settings.secret,
            settings.port,
            &wanted(&own, settings.scope),
            settings.scope,
        )
        .await?;
        let port = opened.port;
        // How many events wait is limited by the rules: they come from connections, stores and
        // messages, and each of these has its limit.
        let (events, host) = mpsc::unbounded_channel();
        let (commands, receiver) = mpsc::channel(64);
        let mut task = JoinSet::new();
        let worker = Worker::new(settings, own, opened, events);
        let start = worker.start;
        task.spawn(worker.run(receiver));
        let node = Self {
            commands,
            port,
            start,
            _task: task,
        };
        Ok((node, host))
    }

    /// For all addresses that are not link-local.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The time of [`Space::invited_until`].
    pub fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    async fn tell(&self, command: Command) {
        // It ends only with this value.
        let _ = self.commands.send(command).await;
    }

    pub async fn opened(&self, database: DatabaseId) {
        self.tell(Command::Opened(database)).await;
    }

    pub async fn ended(&self, database: DatabaseId, ending: Ending) {
        self.tell(Command::Ended(database, ending)).await;
    }

    pub async fn set_space(&self, database: DatabaseId, number: u64, space: Space) {
        self.tell(Command::SetSpace(database, number, space)).await;
    }

    pub async fn remove_space(&self, database: DatabaseId, number: u64) {
        self.tell(Command::RemoveSpace(database, number)).await;
    }

    /// See [`Links::keep_spaces`].
    pub async fn keep_spaces(&self, database: DatabaseId, all: BTreeSet<u64>) {
        self.tell(Command::KeepSpaces(database, all)).await;
    }

    pub async fn remove_database(&self, database: DatabaseId) {
        self.tell(Command::RemoveDatabase(database)).await;
    }

    pub async fn taken(&self, message: MessageId, database: DatabaseId) {
        self.tell(Command::Taken(message, database)).await;
    }

    pub async fn answered(&self, to: Voice, response: Arc<WireMessage>) {
        self.tell(Command::Answered(to, response)).await;
    }

    /// Sends a message of a store. It is lost if the device is not connected, or if the connection
    /// ends. Then [`Event::Lost`] follows, or [`Event::Reached`] comes again.
    pub async fn send(&self, to: Voice, message: &WireMessage) {
        self.tell(Command::Send(to, Outgoing::new(message))).await;
    }

    /// What a store says about the mailbox of a space.
    pub async fn mail(&self, place: Place, said: ToMail) {
        self.tell(Command::Mail(place, Box::new(said))).await;
    }

    /// See [`Settings::announce`].
    pub async fn set_announcing(&self, announce: bool) {
        self.tell(Command::SetAnnouncing(announce)).await;
    }

    /// See [`Settings::entered`].
    pub async fn set_entered(&self, address: Option<Address>) {
        self.tell(Command::SetEntered(address)).await;
    }

    /// See [`Links::set_saving`].
    pub async fn set_saving(&self, saves: bool) {
        self.tell(Command::SetSaving(saves)).await;
    }

    /// Wait for a new connection of somebody who knows this promise.
    pub async fn wait_for_pair(&self, promise: [u8; 32]) {
        self.tell(Command::WaitForPair(promise)).await;
    }

    /// Connect to the device that has shown a code with this promise.
    pub async fn pair(&self, to: ConnectionKey, addresses: Vec<Address>, promise: [u8; 32]) {
        let pair = Command::Pair {
            to,
            addresses,
            promise,
        };
        self.tell(pair).await;
    }

    pub async fn say_to_pair(&self, message: Vec<u8>) {
        self.tell(Command::SayToPair(message)).await;
    }

    /// What was said before still arrives. Nothing more is heard of it.
    pub async fn end_pair(&self) {
        self.tell(Command::EndPair).await;
    }

    /// The computer has slept for so long. The node usually notices that by itself.
    pub async fn slept(&self, time: Duration) {
        self.tell(Command::Slept(time)).await;
    }

    /// Ends all connections, but lets the others read what was sent.
    pub async fn close(self) {
        let (sender, closed) = oneshot::channel();
        self.tell(Command::Close(sender)).await;
        let _ = closed.await;
    }
}

/// Link-local addresses need sockets, but not in tests within this computer.
fn wanted(own: &OwnAddresses, scope: Scope) -> Vec<endpoint::LinkLocal> {
    match scope {
        Scope::LocalNetworks => own.link_local.clone(),
        Scope::ThisComputer => Vec::new(),
    }
}

/// What tasks of connections and attempts report.
enum Input {
    Connected(LinkId, Connection),
    Failed(LinkId),
    Accepted(Connection),
    /// Whether the other side comes back by itself.
    Closed(LinkId, bool),
    /// Somebody has connected to become a pair.
    Stranger(Connection),
}

struct Open {
    streams: Streams,
    /// Reads, and waits for the end.
    _tasks: JoinSet<()>,
}

type BoxFuture<T> = std::pin::Pin<Box<dyn Future<Output = T> + Send>>;

/// Both ends, since the tasks that send into it come and go.
type Inbox<T> = (mpsc::Sender<T>, mpsc::Receiver<T>);

struct Worker {
    settings: Settings,
    links: Links,
    mailbox: Mailbox,
    lines: Lines,
    /// Times of the rules count from here.
    start: Instant,
    events: mpsc::UnboundedSender<Event>,

    /// `None` if it could not be opened again.
    opened: Option<Opened>,
    /// To use the same one again.
    port: u16,
    /// The link-local addresses for which it was tried to open sockets.
    tried: Vec<endpoint::LinkLocal>,
    accepting: JoinSet<()>,
    dials: HashMap<LinkId, JoinSet<()>>,
    open: HashMap<LinkId, Open>,
    /// Connections that end as soon as the others have read everything.
    farewells: JoinSet<()>,
    pairing: Pairing,
    pairs: Inbox<PairingInput>,
    inputs: Inbox<Input>,
    heard: Inbox<(LinkId, Heard)>,
    /// Messages that wait for [`Action::Read`].
    rooms: HashMap<MessageId, (LinkId, oneshot::Sender<MessageId>)>,
    /// Messages that a store may still need.
    held: HashMap<MessageId, Arc<Vec<u8>>>,

    announcer: Option<Announcer>,
    /// See [`Links::set_saving`].
    saves: bool,
    found: Inbox<announce::Event>,
    known: HashSet<ConnectionKey>,
    /// Where others have announced themselves, and when.
    near: HashMap<ConnectionKey, BTreeMap<SocketAddr, Instant>>,

    own: OwnAddresses,
    /// See [`addresses::outside`].
    outside: HashSet<IpAddr>,
    contact: Settling<Vec<Address>>,
    looks_left: u32,
    next_look: Instant,
}

impl Worker {
    fn new(
        settings: Settings,
        own: OwnAddresses,
        opened: Opened,
        events: mpsc::UnboundedSender<Event>,
    ) -> Self {
        let scope = settings.scope;
        let seed = getrandom::u64().unwrap_or_default();
        let links = Links::new(settings.rules, settings.secret.public(), seed);
        let mailbox = Mailbox::new(settings.mail_rules, seed.rotate_left(32));
        let now = Instant::now();
        Self {
            settings,
            links,
            mailbox,
            lines: Lines::new(),
            start: now,
            events,
            port: opened.port,
            tried: wanted(&own, scope),
            opened: Some(opened),
            accepting: JoinSet::new(),
            dials: HashMap::new(),
            open: HashMap::new(),
            farewells: JoinSet::new(),
            pairing: Pairing::default(),
            pairs: mpsc::channel(16),
            inputs: mpsc::channel(256),
            heard: mpsc::channel(256),
            rooms: HashMap::new(),
            held: HashMap::new(),
            announcer: None,
            saves: false,
            found: mpsc::channel(64),
            known: HashSet::new(),
            near: HashMap::new(),
            own,
            outside: HashSet::new(),
            contact: Settling::new(),
            looks_left: LOOKS,
            next_look: now + LOOK_PAUSE,
        }
    }

    fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn tell(&self, event: Event) {
        // If the host is gone, this ends soon too.
        let _ = self.events.send(event);
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        let mut changes = match Changes::new().await {
            Ok(changes) => Some(changes),
            Err(error) => {
                self.tell(Event::Failed(format!("cannot watch the network: {error}")));
                None
            }
        };
        let mut wake = Wake::new().ok();
        self.accept();
        self.announce();
        self.see_contact();

        loop {
            let sleep = sleep_until(self.next_due());
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Close(done)) => {
                        self.close().await;
                        let _ = done.send(());
                        return;
                    }
                    Some(command) => self.on_command(command).await,
                    None => return,
                },
                Some(input) = self.inputs.1.recv() => {
                    if matches!(input, Input::Closed(..)) {
                        self.hear_the_rest();
                    }
                    self.on_input(input);
                }
                Some((link, heard)) = self.heard.1.recv() => self.on_heard(link, heard),
                input = self.lines.next() => self.on_mail(input),
                Some(event) = self.found.1.recv() => self.on_found(event),
                Some(input) = self.pairs.1.recv() => {
                    let inputs = self.pairs.0.clone();
                    if let Some(event) = self.pairing.on_input(input, inputs) {
                        self.tell(Event::Pairing(event));
                    }
                }
                changed = async {
                    match &mut changes {
                        Some(changes) => changes.next().await.is_some(),
                        None => std::future::pending().await,
                    }
                } => {
                    if changed {
                        self.look_often();
                        self.look().await;
                    } else {
                        changes = None;
                    }
                }
                slept = async {
                    match &mut wake {
                        Some(wake) => wake.next().await,
                        None => std::future::pending().await,
                    }
                } => match slept {
                    Ok(time) => self.on_slept(time).await,
                    Err(_) => wake = None,
                },
                Some(_) = self.farewells.join_next() => {}
                () = sleep => self.on_time().await,
            }
        }
    }

    // Time.

    fn next_due(&self) -> Instant {
        // Nothing has to happen by itself then, so any time is right.
        const LATER: Duration = Duration::from_secs(24 * 60 * 60);
        let rules = self.links.next_due();
        let rules = rules.map(|ms| self.start + Duration::from_millis(ms));
        let look = (self.looks_left > 0).then_some(self.next_look);
        let mail = self.mailbox.next_tick(self.now());
        let mail = mail.map(|ms| self.start + Duration::from_millis(ms));
        [rules, mail, look, self.contact.due()]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or_else(|| Instant::now() + LATER)
    }

    async fn on_time(&mut self) {
        let now = Instant::now();
        if self.looks_left > 0 && self.next_look <= now {
            self.look().await;
        }
        if let Some(addresses) = self.contact.take(now) {
            self.tell(Event::Addresses(addresses));
        }
        let actions = self.links.tick(self.now());
        self.act(actions);
        let actions = self.mailbox.tick(self.now());
        self.act_mail(actions);
    }

    // The host.

    async fn on_command(&mut self, command: Command) {
        let now = self.now();
        let mail = match &command {
            &Command::Opened(database) => self.mailbox.opened(database, now),
            &Command::Ended(database, _) => self.mailbox.closed(database, now),
            &Command::RemoveSpace(database, space) => {
                self.mailbox.remove_space(Place { database, space }, now)
            }
            Command::KeepSpaces(database, all) => self.mailbox.keep_spaces(*database, all, now),
            &Command::RemoveDatabase(database) => {
                self.mailbox.keep_spaces(database, &BTreeSet::new(), now)
            }
            &Command::SetSaving(saves) => self.mailbox.set_saving(saves, now),
            _ => vec![],
        };
        let actions = match command {
            Command::Mail(place, said) => {
                let actions = self.mailbox.on_store(place, *said, now);
                return self.act_mail(actions);
            }
            Command::Opened(database) => self.links.opened(database, now),
            Command::Ended(database, ending) => self.links.ended(database, ending, now),
            Command::SetSpace(database, number, space) => {
                self.links.set_space(database, number, space, now)
            }
            Command::RemoveSpace(database, number) => {
                self.links.remove_space(database, number, now)
            }
            Command::KeepSpaces(database, all) => self.links.keep_spaces(database, &all, now),
            Command::RemoveDatabase(database) => self.links.remove_database(database, now),
            Command::Taken(message, database) => {
                let actions = self.links.taken(message, database, now);
                self.forget_unless_held(message);
                actions
            }
            Command::Answered(to, response) => self.links.answered(to, response, now),
            Command::Send(to, message) => {
                if let Some(link) = self.links.link_to(to) {
                    self.links.said(link, to);
                    self.send(link, (to.database, to.space), message);
                }
                vec![]
            }
            Command::SetAnnouncing(announce) => {
                self.settings.announce = announce;
                self.announce();
                vec![]
            }
            Command::SetEntered(address) => {
                self.settings.entered = address;
                self.see_contact();
                vec![]
            }
            Command::SetSaving(saves) => {
                self.saves = saves;
                if let Some(announcer) = &self.announcer {
                    announcer.save(saves);
                }
                self.links.set_saving(saves, now)
            }
            Command::Slept(time) => {
                self.on_slept(time).await;
                vec![]
            }
            Command::WaitForPair(promise) => {
                self.pairing.wait(promise);
                vec![]
            }
            Command::Pair {
                to,
                addresses,
                promise,
            } => {
                self.pair(to, &addresses, promise);
                vec![]
            }
            Command::SayToPair(message) => {
                self.pairing.send(message);
                vec![]
            }
            Command::EndPair => {
                self.pairing.end();
                vec![]
            }
            Command::Close(_) => unreachable!("the loop has ended"),
            #[cfg(test)]
            Command::Cut => {
                for open in self.open.values() {
                    open.streams.cut_for_test();
                }
                vec![]
            }
            #[cfg(test)]
            Command::Look(sender) => {
                let _ = sender.send(self.seen());
                vec![]
            }
            #[cfg(test)]
            Command::Have(usable) => {
                self.give_up_without(&usable, false);
                vec![]
            }
        };
        self.act(actions);
        self.act_mail(mail);
        let known = self.links.known();
        if known != self.known {
            self.near.retain(|key, _| known.contains(key));
            if let Some(announcer) = &self.announcer {
                announcer.know(known.clone());
            }
            self.known = known;
        }
    }

    // The rules.

    fn act(&mut self, actions: Vec<Action>) {
        let mut todo = VecDeque::from(self.links.for_stores(actions));
        while let Some(action) = todo.pop_front() {
            match action {
                Action::Dial {
                    link,
                    to,
                    addresses,
                } => self.dial(link, to, &addresses),
                Action::Close(link) => {
                    self.dials.remove(&link);
                    if let Some(open) = self.forget_link(link) {
                        self.farewells.spawn(open.streams.close());
                    }
                }
                Action::Rest(link) => {
                    if let Some(open) = self.forget_link(link) {
                        self.farewells.spawn(open.streams.rest());
                    }
                }
                Action::Send {
                    link,
                    about,
                    message,
                } => self.send(link, about, Outgoing::new(&message)),
                Action::Refuse(link) => {
                    if let Some(open) = self.open.get_mut(&link) {
                        open.streams.refuse();
                    }
                }
                Action::Read(message) => {
                    if let Some((_, room)) = self.rooms.remove(&message) {
                        // Otherwise its connection has just ended.
                        let _ = room.send(message);
                    }
                }
                Action::Deliver { message, database } => {
                    if let Some(bytes) = self.held.get(&message) {
                        self.tell(Event::Deliver {
                            message,
                            database,
                            bytes: Arc::clone(bytes),
                        });
                    }
                }
                Action::Drop(message) => drop(self.held.remove(&message)),
                Action::Start(database) => self.tell(Event::Start(database)),
                Action::Reached(voice) if self.links.is_host(voice) => {
                    self.tell(Event::Turn(voice));
                }
                Action::Reached(voice) => self.tell(Event::Reached(voice)),
                Action::Lost(voice) => self.tell(Event::Lost(voice)),
                Action::Refused(voice) => self.tell(Event::Refused(voice)),
            }
        }
    }

    // Servers.

    fn act_mail(&mut self, actions: Vec<MailAction>) {
        for action in actions {
            match action {
                MailAction::Connect { server, addresses } => {
                    let addresses = self.server_addresses(ConnectionKey(server.0), &addresses);
                    let endpoint = self.opened.as_ref().map(|opened| opened.endpoint.clone());
                    self.lines.connect(server, endpoint, addresses);
                }
                MailAction::Close(server) => self.lines.close(server),
                MailAction::Ask {
                    server,
                    ask,
                    request,
                } => self.lines.ask(server, ask, request),
                MailAction::Tell { place, said } => self.tell(Event::Mail(place, said)),
                MailAction::Want(database) => {
                    let actions = self.links.needs_store(database, self.now());
                    self.act(actions);
                }
                MailAction::State { place, state } => self.tell(Event::Server(place, state)),
            }
        }
    }

    /// Only those that are IP addresses. Asking for a name would tell somebody else who is connected
    /// with whom.
    fn server_addresses(&self, server: ConnectionKey, addresses: &[String]) -> Vec<SocketAddr> {
        if let Some(instead) = self.settings.instead.get(&server) {
            return vec![*instead];
        }
        if self.settings.scope == Scope::ThisComputer {
            return vec![];
        }
        let addresses = addresses.iter().filter_map(|text| text.parse().ok());
        addresses.collect()
    }

    fn on_mail(&mut self, input: MailInput) {
        let now = self.now();
        let actions = match input {
            MailInput::Connected(server, number, connection) => {
                match self.lines.connected(server, number, connection) {
                    true => self.mailbox.connected(server, now),
                    false => vec![],
                }
            }
            MailInput::Answered(server, number, ask, response) => {
                match self.lines.is_current(server, number) {
                    true => self.mailbox.answered(ask, response, now),
                    false => vec![],
                }
            }
            MailInput::News(server, number, news) => match self.lines.is_current(server, number) {
                true => self.mailbox.news(server, news, now),
                false => vec![],
            },
            MailInput::Ended(server, number) => match self.lines.forget(server, number) {
                true => self.mailbox.ended(server, now),
                false => vec![],
            },
        };
        self.act_mail(actions);
    }

    /// The network is another one, or the computer has slept. These connections do not work anymore.
    fn connect_servers_again(&mut self) {
        for server in self.lines.close_all() {
            let actions = self.mailbox.ended(server, self.now());
            self.act_mail(actions);
        }
        let actions = self.mailbox.try_again(self.now());
        self.act_mail(actions);
    }

    /// The rest of its tasks ends with the returned value.
    fn forget_link(&mut self, link: LinkId) -> Option<Open> {
        self.rooms.retain(|_, (of, _)| *of != link);
        self.open.remove(&link)
    }

    fn forget_unless_held(&mut self, message: MessageId) {
        if !self.links.holds(message) {
            self.held.remove(&message);
        }
    }

    fn dial(&mut self, link: LinkId, to: ConnectionKey, addresses: &[Address]) {
        let connect = self.connect(to, addresses, ALPN);
        let inputs = self.inputs.0.clone();
        let mut task = JoinSet::new();
        task.spawn(async move {
            let result = match connect().await {
                Some(connection) => Input::Connected(link, connection),
                None => Input::Failed(link),
            };
            let _ = inputs.send(result).await;
        });
        self.dials.insert(link, task);
    }

    /// What it takes to connect to somebody, as often as it is called.
    fn connect(
        &self,
        to: ConnectionKey,
        addresses: &[Address],
        alpn: &'static [u8],
    ) -> impl Fn() -> BoxFuture<Option<Connection>> + Send + Sync + use<> {
        let addresses = self.real_addresses(to, addresses);
        let endpoint = self.opened.as_ref().map(|opened| opened.endpoint.clone());
        move || {
            let (addresses, endpoint) = (addresses.clone(), endpoint.clone());
            Box::pin(async move {
                let key = PublicKey::from_bytes(&to.0).ok()?;
                // Without an address, iroh would look for one.
                let addresses = (!addresses.is_empty()).then_some(addresses)?;
                let to =
                    EndpointAddr::from_parts(key, addresses.into_iter().map(TransportAddr::Ip));
                endpoint?.connect(to, alpn).await.ok()
            })
        }
    }

    fn pair(&mut self, to: ConnectionKey, addresses: &[Address], promise: [u8; 32]) {
        let connect = self.connect(to, addresses, pairing::ALPN);
        let inputs = self.pairs.0.clone();
        (self.pairing).begin(pairing::attempts(connect), promise, inputs);
    }

    /// A link-local address needs its interface, which only an announcement can tell.
    fn real_addresses(&self, to: ConnectionKey, addresses: &[Address]) -> Vec<SocketAddr> {
        if let Some(instead) = self.settings.instead.get(&to) {
            return vec![*instead];
        }
        if self.settings.scope == Scope::ThisComputer {
            // Tests must not send anything to anybody else.
            return vec![];
        }
        let near = self.near.get(&to);
        let real = |address: &Address| {
            if !is_link_local(address.ip()) {
                return Some(SocketAddr::from(*address));
            }
            let is_same =
                |near: &&SocketAddr| (near.ip(), near.port()) == (address.ip(), address.port());
            near?.keys().find(is_same).copied()
        };
        addresses.iter().filter_map(real).collect()
    }

    /// Whoever does not read what it gets loses its connection, so that the store begins again
    /// later. Otherwise more and more would wait here.
    fn send(&mut self, link: LinkId, about: (DatabaseId, u64), message: Outgoing) {
        let Some(open) = self.open.get_mut(&link) else {
            return;
        };
        if !open.streams.has_room(&message) {
            self.give_up(link);
            return;
        }
        open.streams.send(about, message);
        self.links.sent(link, self.now());
        let waiting = |open: &Open| open.streams.waiting();
        if self.open.values().map(waiting).sum::<usize>() > MAX_WAITING_FOR_ALL {
            let slowest = self.open.iter().max_by_key(|(_, open)| waiting(open));
            let slowest = slowest.map(|(&link, _)| link);
            self.give_up(slowest.expect("somebody waits"));
        }
    }

    /// This side ends a connection, but not because of the rules.
    fn give_up(&mut self, link: LinkId) {
        if let Some(open) = self.forget_link(link) {
            open.streams.cut();
        }
        let actions = self.links.closed(link, self.now());
        self.act(actions);
    }

    // The network.

    fn accept(&mut self) {
        self.accepting = JoinSet::new();
        if let Some(opened) = &self.opened {
            let (endpoint, inputs) = (opened.endpoint.clone(), self.inputs.0.clone());
            self.accepting.spawn(accept_all(endpoint, inputs));
        }
    }

    fn on_input(&mut self, input: Input) {
        let now = self.now();
        let actions = match input {
            Input::Connected(link, connection) => {
                self.dials.remove(&link);
                self.use_connection(link, connection);
                self.links.connected(link, now)
            }
            Input::Failed(link) => {
                self.dials.remove(&link);
                self.links.closed(link, now)
            }
            Input::Accepted(connection) => {
                let key = ConnectionKey(*connection.remote_id().as_bytes());
                let (link, actions) = self.links.accepted(key, now);
                self.use_connection(link, connection);
                actions
            }
            Input::Stranger(connection) => {
                let inputs = self.pairs.0.clone();
                self.pairing.accepted(connection, inputs);
                return;
            }
            Input::Closed(link, rests) => {
                self.forget_link(link);
                if rests {
                    self.links.rested(link, now)
                } else {
                    self.links.closed(link, now)
                }
            }
        };
        self.act(actions);
    }

    fn use_connection(&mut self, link: LinkId, connection: Connection) {
        let mut tasks = JoinSet::new();
        tasks.spawn(read_all(connection.clone(), link, self.heard.0.clone()));
        let (ended, inputs) = (connection.clone(), self.inputs.0.clone());
        tasks.spawn(async move {
            let rests = says_that_it_rests(&ended.closed().await);
            let _ = inputs.send(Input::Closed(link, rests)).await;
        });
        let open = Open {
            streams: Streams::new(connection),
            _tasks: tasks,
        };
        self.open.insert(link, open);
    }

    /// What has arrived before a connection ended can still wait in the other queue. The sender believes
    /// that it was read, and it can be a last word like the notice of a removal.
    fn hear_the_rest(&mut self) {
        for _ in 0..self.heard.1.len() {
            if let Ok((link, heard)) = self.heard.1.try_recv() {
                self.on_heard(link, heard);
            }
        }
    }

    fn on_heard(&mut self, link: LinkId, heard: Heard) {
        let now = self.now();
        let actions = match heard {
            Heard::Offered { bytes, room } => {
                let (message, actions) = self.links.offered(link, bytes.into(), now);
                if let Some(message) = message {
                    self.rooms.insert(message, (link, room));
                }
                actions
            }
            Heard::Arrived {
                message,
                content,
                bytes,
            } => {
                self.held.insert(message, bytes);
                let actions = self.links.arrived(message, &content, now);
                self.act(actions);
                self.forget_unless_held(message);
                return;
            }
            Heard::Garbled(message) => self.links.garbled(message, now),
            Heard::Refused => self.links.refused(link, now),
        };
        self.act(actions);
    }

    // Finding each other.

    /// Begins to announce, with the ports of now. Or stops it.
    fn announce(&mut self) {
        self.announcer = None;
        if let Some(opened) = self.opened.as_ref().filter(|_| self.settings.announce) {
            let announcer = Announcer::start(
                self.settings.secret.clone(),
                opened.ports(),
                self.known.clone(),
                self.settings.scope,
                self.found.0.clone(),
            );
            announcer.save(self.saves);
            self.announcer = Some(announcer);
        }
    }

    fn on_found(&mut self, event: announce::Event) {
        let (key, address) = match event {
            announce::Event::Found { key, address } => (key, address),
            announce::Event::Failed { interface, error } => {
                let text = format!("cannot announce this device in {interface}: {error}");
                self.tell(Event::Failed(text));
                return;
            }
        };
        if !self.known.contains(&key) {
            return;
        }
        // The rules want all of them each time. If they got only the last one, somebody with two
        // addresses would seem to move all the time.
        let now = Instant::now();
        let near = self.near.entry(key).or_default();
        near.insert(address, now);
        near.retain(|_, last| *last + NEAR > now);
        if near.len() > MAX_ADDRESSES {
            // Anybody can repeat an announcement from other addresses.
            let oldest = near.iter().min_by_key(|(_, last)| **last);
            let oldest = oldest.map(|(address, _)| *address);
            near.remove(&oldest.expect("there are several"));
        }
        let addresses = near.keys().filter_map(|near| {
            // It has to be a possible address, even if another one is used instead.
            Address::new(near.ip(), near.port())
        });
        let actions = (self.links).announced(key, addresses.collect(), self.now());
        self.act(actions);
    }

    // The own addresses.

    fn look_often(&mut self) {
        self.looks_left = LOOKS;
        self.next_look = Instant::now();
    }

    /// Ends the connections that need another address of this computer. They are over anyway, but it
    /// would take up to 14 s to notice. Later, their end would also count as a failure, and the next
    /// attempt would have to wait.
    ///
    /// If an address that leads to others `has_gone`, all connections to others end. iroh drops only
    /// the path with that address, and keeps the connection if it has another path, for example with
    /// IPv6. But then nothing may arrive for up to 18 s, and the dropped path cannot be seen anymore.
    /// A new connection needs a fraction of a second.
    fn give_up_without(&mut self, usable: &HashSet<IpAddr>, has_gone: bool) {
        let is_over =
            |open: &Open| !open.streams.can_use(usable) || has_gone && !open.streams.is_inside();
        let over = self.open.iter().filter(|(_, open)| is_over(open));
        let over: Vec<LinkId> = over.map(|(&link, _)| link).collect();
        for link in over {
            self.give_up(link);
        }
    }

    async fn look(&mut self) {
        self.looks_left = self.looks_left.saturating_sub(1);
        self.next_look = Instant::now() + LOOK_PAUSE;
        let state = State::new().await;
        let outside = addresses::outside(&state);
        let has_gone = !self.outside.is_subset(&outside);
        self.outside = outside;
        self.give_up_without(&addresses::all(&state), has_gone);
        let own = OwnAddresses::of(&state);
        let has_changed = own != self.own;
        self.own = own;
        let wanted = wanted(&self.own, self.settings.scope);
        // One that does not work now will not work later. Trying again would end all connections.
        if self.opened.is_none() || wanted.iter().any(|local| !self.tried.contains(local)) {
            self.open_again(wanted).await;
        }
        if has_changed {
            self.near.clear();
            let actions = self.links.network_changed(self.now());
            self.act(actions);
            let actions = self.mailbox.try_again(self.now());
            self.act_mail(actions);
        }
        self.see_contact();
    }

    fn see_contact(&mut self) {
        if let Some(opened) = &self.opened {
            let contact = self.own.contact(opened, self.settings.entered);
            self.contact.see(contact, Instant::now());
        }
    }

    /// There is a new link-local address, and iroh cannot add a socket. All connections end, and
    /// begin again a second later. That is rare, and the network has just changed anyway.
    async fn open_again(&mut self, link_local: Vec<endpoint::LinkLocal>) {
        self.announcer = None;
        self.accepting = JoinSet::new();
        let mut links: Vec<LinkId> = self.dials.drain().map(|(link, _)| link).collect();
        links.extend(self.open.drain().map(|(link, _)| link));
        self.rooms.clear();
        if let Some(opened) = self.opened.take() {
            // It goes on in the background. Whoever stops it in the middle does not get the port back.
            let closing = tokio::spawn(async move { opened.endpoint.close().await });
            let _ = timeout(CLOSING, closing).await;
        }
        let (secret, scope) = (&self.settings.secret, self.settings.scope);
        match endpoint::open_again(secret, self.port, &link_local, scope).await {
            Ok(opened) => {
                if opened.link_local.len() < link_local.len() {
                    let text = "not all link-local addresses can be used".to_owned();
                    self.tell(Event::Failed(text));
                }
                if self.port != opened.port {
                    self.port = opened.port;
                    self.tell(Event::Port(self.port));
                }
                self.opened = Some(opened);
            }
            Err(error) => {
                self.tell(Event::Failed(format!("cannot open a port: {error}")));
                self.looks_left = self.looks_left.max(1);
            }
        }
        self.tried = link_local;
        for link in links {
            let actions = self.links.closed(link, self.now());
            self.act(actions);
        }
        self.accept();
        self.announce();
        self.connect_servers_again();
    }

    async fn on_slept(&mut self, time: Duration) {
        if time >= SILENCE {
            // The others have given up these connections. Waiting to notice it here takes as long
            // again.
            let links: Vec<LinkId> = self.open.keys().copied().collect();
            for link in links {
                self.give_up(link);
            }
        }
        if let Some(opened) = &self.opened {
            opened.endpoint.network_change().await;
        }
        if time >= SILENCE {
            self.connect_servers_again();
        }
        if let Some(announcer) = &self.announcer {
            announcer.restart();
        }
        self.near.clear();
        let actions = self.links.network_changed(self.now());
        self.act(actions);
        self.look_often();
    }

    async fn close(mut self) {
        self.announcer = None;
        self.accepting = JoinSet::new();
        self.dials.clear();
        for (_, open) in self.open.drain() {
            self.farewells.spawn(open.streams.close());
        }
        while self.farewells.join_next().await.is_some() {}
        self.pairing.close().await;
        self.lines.close_all();
        if let Some(opened) = &self.opened {
            let _ = timeout(CLOSING, opened.endpoint.close()).await;
        }
    }
}

/// Everybody can connect. Who may say anything is decided when they have proven their key.
async fn accept_all(endpoint: iroh::Endpoint, inputs: mpsc::Sender<Input>) {
    let mut handshakes = JoinSet::new();
    while let Some(incoming) = endpoint.accept().await {
        while handshakes.try_join_next().is_some() {}
        if handshakes.len() >= MAX_HANDSHAKES {
            incoming.ignore();
            continue;
        }
        if handshakes.len() >= FEW_HANDSHAKES && !incoming.remote_addr_validated() {
            // It comes again with the right answer.
            let _ = incoming.retry();
            continue;
        }
        let inputs = inputs.clone();
        handshakes.spawn(async move {
            if let Ok(Ok(connection)) = timeout(HANDSHAKE, incoming).await {
                let input = if connection.alpn() == pairing::ALPN {
                    Input::Stranger(connection)
                } else {
                    Input::Accepted(connection)
                };
                let _ = inputs.send(input).await;
            }
        });
    }
}

#[cfg(test)]
#[path = "node_tests.rs"]
mod tests;
