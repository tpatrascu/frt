//! Devices in the same local network find each other.
//!
//! Each device sends a small signed packet to a multicast address, in every local network that it
//! is in. It contains the connection key and a port. The address is the one that the packet came
//! from, so a packet cannot direct anybody to a computer outside of this network.
//!
//! Every interface has a socket of its own, which names it for sending and receiving. So this needs
//! no default route, unlike `iroh-mdns-address-lookup`, which finds nobody without one.
//!
//! **What a signature is worth here:** nobody can announce a key that they do not have. Somebody in
//! the same network can repeat a packet from another address, though. That costs one attempt to
//! connect, which fails because the other side does not have the key.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::Arc;
use std::time::Duration;

use frt_sync::crypto::{ConnectionKey, ConnectionSecret, DOMAIN_ANNOUNCEMENT, Signature};
use netwatch::interfaces::{IpNet, State};
use socket2::{Domain, Protocol, SockFilter, SockRef, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until};

use crate::network::Changes;

/// The groups of mDNS, but with a port of our own. Switches always pass on `224.0.0.x`, while they
/// drop other groups if they believe that nobody listens.
const GROUP_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const GROUP_V6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
const PORT: u16 = 47_271;

/// After a start or a change of network, a device announces itself often and asks for answers.
pub const ASKING: Duration = Duration::from_secs(30);
/// The pause while asking. Nobody sends more often than this, whatever others ask.
pub const OFTEN: Duration = Duration::from_secs(1);
/// The pause afterwards.
pub const RARELY: Duration = Duration::from_secs(30);
/// The pause while saving energy, as long as that between two connections then. Each time wakes up
/// this device and all others in the network. Whoever looks for this device asks, and gets an answer
/// anyway.
pub const SAVING: Duration = Duration::from_secs(5 * 60);
/// Answers wait up to this long, so that not everybody answers at the same moment.
const MAX_ANSWER_DELAY_MS: u64 = 100;

/// More signatures per second are not checked. One takes well below a millisecond.
const MAX_CHECKS_PER_SECOND: u32 = 100;

const MAGIC: [u8; 8] = *b"frtnear1";
const SIGNED_BYTES: usize = 8 + 1 + 32 + 2;
const PACKET_BYTES: usize = SIGNED_BYTES + 64;

/// "Here I am, at this port."
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Announcement {
    key: ConnectionKey,
    port: u16,
    /// Whoever knows the sender should announce itself soon.
    ask: bool,
}

impl Announcement {
    fn sign(secret: &ConnectionSecret, port: u16, ask: bool) -> [u8; PACKET_BYTES] {
        let mut packet = [0; PACKET_BYTES];
        packet[..8].copy_from_slice(&MAGIC);
        packet[8] = ask.into();
        packet[9..41].copy_from_slice(&secret.public().0);
        packet[41..43].copy_from_slice(&port.to_le_bytes());
        let signature = secret.sign(DOMAIN_ANNOUNCEMENT, &packet[..SIGNED_BYTES]);
        packet[SIGNED_BYTES..].copy_from_slice(&signature.0);
        packet
    }

    /// Reads a packet without checking its signature.
    fn read(packet: &[u8]) -> Option<Self> {
        let packet: &[u8; PACKET_BYTES] = packet.try_into().ok()?;
        if packet[..8] != MAGIC {
            return None;
        }
        let ask = match packet[8] {
            0 => false,
            1 => true,
            _ => return None,
        };
        let key = ConnectionKey(packet[9..41].try_into().ok()?);
        let port = u16::from_le_bytes([packet[41], packet[42]]);
        (port != 0).then_some(Self { key, port, ask })
    }

    /// Whether the owner of the key has signed this `packet`, from which `self` was read.
    fn is_signed(&self, packet: &[u8]) -> bool {
        let Ok(signature) = packet[SIGNED_BYTES..].try_into() else {
            return false;
        };
        self.key
            .verify(
                DOMAIN_ANNOUNCEMENT,
                &packet[..SIGNED_BYTES],
                &Signature(signature),
            )
            .is_ok()
    }
}

/// When to announce in one network.
#[derive(Debug, Clone, Copy)]
struct Pace {
    ask_until: Instant,
    last: Option<Instant>,
    next: Instant,
    /// The pause when it does not ask.
    pause: Duration,
}

impl Pace {
    fn start(now: Instant) -> Self {
        Self {
            ask_until: now + ASKING,
            last: None,
            next: now,
            pause: RARELY,
        }
    }

    fn asks(&self, now: Instant) -> bool {
        now < self.ask_until
    }

    fn sent(&mut self, now: Instant) {
        self.last = Some(now);
        self.next = now + if self.asks(now) { OFTEN } else { self.pause };
    }

    fn save(&mut self, saves: bool, now: Instant) {
        self.pause = if saves { SAVING } else { RARELY };
        if !saves {
            // The last one can be minutes ago.
            self.asked(now, Duration::ZERO);
        }
    }

    /// Somebody asked. The answer is an ordinary announcement that comes earlier.
    fn asked(&mut self, now: Instant, delay: Duration) {
        let earliest = self.last.map_or(now, |last| last + OFTEN);
        self.next = self.next.min(earliest.max(now + delay));
    }
}

/// Limits how many signatures are checked.
struct Checks {
    second: Instant,
    left: u32,
}

impl Checks {
    fn allow(&mut self, now: Instant) -> bool {
        if now >= self.second + Duration::from_secs(1) {
            self.second = now;
            self.left = MAX_CHECKS_PER_SECOND;
        }
        let allowed = self.left > 0;
        self.left = self.left.saturating_sub(1);
        allowed
    }
}

/// One network that this device is in, for one kind of address.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Network {
    V4 {
        name: String,
        address: Ipv4Addr,
        prefix: u8,
    },
    /// All link-local addresses of an interface.
    V6 { name: String, index: u32 },
}

impl Network {
    fn name(&self) -> &str {
        match self {
            Network::V4 { name, .. } | Network::V6 { name, .. } => name,
        }
    }

    fn group(&self) -> SocketAddr {
        match self {
            Network::V4 { .. } => SocketAddrV4::new(GROUP_V4, PORT).into(),
            Network::V6 { index, .. } => SocketAddrV6::new(GROUP_V6, PORT, 0, *index).into(),
        }
    }

    /// Whether a sender is in this network.
    fn contains(&self, sender: IpAddr) -> bool {
        match (self, sender) {
            (
                Network::V4 {
                    address, prefix, ..
                },
                IpAddr::V4(sender),
            ) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(*prefix))
                    .unwrap_or_default();
                sender.to_bits() & mask == address.to_bits() & mask
            }
            (Network::V6 { .. }, IpAddr::V6(sender)) => sender.is_unicast_link_local(),
            _ => false,
        }
    }

    /// A socket that sends to this network and receives only what comes from it.
    fn open(&self) -> io::Result<UdpSocket> {
        let group = self.group();
        let socket = Socket::new(
            Domain::for_address(group),
            Type::DGRAM.nonblocking(),
            Some(Protocol::UDP),
        )?;
        // Several users of one computer can each have a service.
        socket.set_reuse_address(true)?;
        match self {
            Network::V4 { address, .. } => {
                // Bound to the group, it receives nothing that was sent to this computer alone.
                socket.bind(&group.into())?;
                // Otherwise it would also receive what other sockets have joined elsewhere.
                socket.set_multicast_all_v4(false)?;
                socket.join_multicast_v4(&GROUP_V4, address)?;
                socket.set_multicast_if_v4(address)?;
                socket.set_multicast_ttl_v4(1)?;
            }
            Network::V6 { index, .. } => {
                socket.set_only_v6(true)?;
                socket.bind(&group.into())?;
                socket.set_multicast_all_v6(false)?;
                socket.join_multicast_v6(&GROUP_V6, *index)?;
                socket.set_multicast_if_v6(*index)?;
                socket.set_multicast_hops_v6(1)?;
            }
        }
        UdpSocket::from_std(socket.into())
    }
}

/// The kernel takes no longer programs.
const MAX_FILTER: usize = libc::BPF_MAXINSNS as usize;

/// A program for the kernel that lets only announcements of these devices through. Otherwise this
/// computer would wake up for each announcement of a stranger, and for its own, only to ignore it.
///
/// It compares only the first 4 bytes of the key, so everything that gets through still has to be
/// checked. `None` if there are too many devices.
fn filter(known: &HashSet<ConnectionKey>) -> Option<Vec<SockFilter>> {
    /// The kernel counts from the header of UDP.
    const KEY: u32 = 8 + 9;
    let does = |code: u32, otherwise: u8, value: u32| {
        let code = u16::try_from(code).expect("a small number");
        SockFilter::new(code, 0, otherwise, value)
    };
    let (load, compare, end) = (
        libc::BPF_LD | libc::BPF_W | libc::BPF_ABS,
        libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
        libc::BPF_RET | libc::BPF_K,
    );
    // A packet that is too short for this is dropped.
    let mut program = vec![does(load, 0, KEY)];
    for key in known {
        let first = key.0.first_chunk().expect("32 bytes");
        // If it is another one, skip the line that lets the packet through.
        program.push(does(compare, 1, u32::from_be_bytes(*first)));
        program.push(does(end, 0, u32::MAX));
    }
    program.push(does(end, 0, 0));
    (program.len() <= MAX_FILTER).then_some(program)
}

/// Packets that are already waiting still arrive.
fn let_through(socket: &UdpSocket, known: &HashSet<ConnectionKey>) {
    let socket = SockRef::from(socket);
    // It only saves energy, so it also works without.
    let _ = match filter(known) {
        Some(program) => socket.attach_filter(&program),
        None => socket.detach_filter(),
    };
}

/// Containers, virtual machines and tunnels. There are no devices of other people behind them, or
/// not in a local network.
pub(crate) fn is_virtual(interface: &str) -> bool {
    const PREFIXES: [&str; 13] = [
        "docker",
        "br-",
        "veth",
        "virbr",
        "vnet",
        "podman",
        "cni",
        "lxc",
        "lxdbr",
        "tun",
        "wg",
        "tailscale",
        "ppp",
    ];
    PREFIXES.iter().any(|prefix| interface.starts_with(prefix))
}

/// Where to announce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// In every local network.
    LocalNetworks,
    /// Only within this computer, for tests.
    ThisComputer,
}

fn networks(state: &State, scope: Scope) -> BTreeSet<Network> {
    let mut found = BTreeSet::new();
    for interface in state.interfaces.values() {
        if !interface.is_up() || is_virtual(interface.name()) {
            continue;
        }
        let name = interface.name().to_owned();
        for net in interface.addrs() {
            if net.addr().is_loopback() != (scope == Scope::ThisComputer) {
                continue;
            }
            match net {
                IpNet::V4(net) => {
                    found.insert(Network::V4 {
                        name: name.clone(),
                        address: net.addr(),
                        prefix: net.prefix_len(),
                    });
                }
                // A tentative address cannot send yet. It is usable about a second later.
                IpNet::V6 {
                    net,
                    scope_id,
                    flags,
                } if net.addr().is_unicast_link_local()
                    && scope_id != 0
                    && !flags.tentative
                    && !flags.duplicated =>
                {
                    found.insert(Network::V6 {
                        name: name.clone(),
                        index: scope_id,
                    });
                }
                IpNet::V6 { .. } => {}
            }
        }
    }
    found
}

/// The ports at which this device accepts connections: at IPv4 addresses, and at link-local IPv6
/// addresses, which have sockets of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    pub v4: Option<u16>,
    pub v6: Option<u16>,
}

#[derive(Debug)]
pub enum Event {
    /// A known device has announced itself, at this address. Comes with every announcement.
    Found {
        key: ConnectionKey,
        address: SocketAddr,
    },
    /// Announcing does not work in one network. Comes once, until it has worked again.
    Failed { interface: String, error: io::Error },
}

enum Command {
    Know(HashSet<ConnectionKey>),
    Save(bool),
    Restart,
}

/// Announces this device and listens for others, until it is dropped.
#[derive(Debug)]
pub struct Announcer {
    commands: mpsc::UnboundedSender<Command>,
    _task: JoinSet<()>,
}

impl Announcer {
    /// Must be called within a tokio runtime.
    ///
    /// Only devices in `known` are reported and get answers. If nobody reads `events`, they are
    /// dropped.
    pub fn start(
        secret: ConnectionSecret,
        ports: Ports,
        known: HashSet<ConnectionKey>,
        scope: Scope,
        events: mpsc::Sender<Event>,
    ) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let mut task = JoinSet::new();
        task.spawn(run(secret, ports, known, scope, events, receiver));
        Self {
            commands,
            _task: task,
        }
    }

    /// Replaces the devices that are reported and get answers.
    pub fn know(&self, devices: HashSet<ConnectionKey>) {
        let _ = self.commands.send(Command::Know(devices));
    }

    /// Whether to save energy: then it announces itself only every five minutes.
    pub fn save(&self, saves: bool) {
        let _ = self.commands.send(Command::Save(saves));
    }

    /// Asks again, as after a start. A change of network does this by itself, sleep does not.
    pub fn restart(&self) {
        let _ = self.commands.send(Command::Restart);
    }
}

struct Open {
    /// `None` until the socket could be opened.
    socket: Option<Arc<UdpSocket>>,
    /// Hands over what the socket receives. Ends with this value.
    _receiver: JoinSet<()>,
    pace: Pace,
    failing: bool,
}

type Packet = (Network, SocketAddr, Vec<u8>);

fn open(
    network: &Network,
    now: Instant,
    packets: &mpsc::Sender<Packet>,
) -> (Open, Option<io::Error>) {
    let mut receiver = JoinSet::new();
    let (socket, error) = match network.open() {
        Ok(socket) => (Some(Arc::new(socket)), None),
        Err(error) => (None, Some(error)),
    };
    if let Some(socket) = socket.clone() {
        receiver.spawn(receive(network.clone(), socket, packets.clone()));
    }
    let open = Open {
        socket,
        _receiver: receiver,
        pace: Pace::start(now),
        failing: error.is_some(),
    };
    (open, error)
}

async fn receive(network: Network, socket: Arc<UdpSocket>, packets: mpsc::Sender<Packet>) {
    // One byte more, so that a packet that is too long does not look like a valid one.
    let mut buffer = [0; PACKET_BYTES + 1];
    loop {
        match socket.recv_from(&mut buffer).await {
            Ok((length, sender)) => {
                let packet = (network.clone(), sender, buffer[..length].to_vec());
                if packets.send(packet).await.is_err() {
                    return;
                }
            }
            // For example because the interface is down. Do not try without a pause.
            Err(_) => sleep(OFTEN).await,
        }
    }
}

fn answer_delay() -> Duration {
    let random = getrandom::u64().unwrap_or_default();
    Duration::from_millis(random % (MAX_ANSWER_DELAY_MS + 1))
}

async fn run(
    secret: ConnectionSecret,
    ports: Ports,
    mut known: HashSet<ConnectionKey>,
    scope: Scope,
    events: mpsc::Sender<Event>,
    mut commands: mpsc::UnboundedReceiver<Command>,
) {
    let (packet_sender, mut packets) = mpsc::channel::<Packet>(64);
    let mut open_networks: BTreeMap<Network, Open> = BTreeMap::new();
    let mut checks = Checks {
        second: Instant::now(),
        left: MAX_CHECKS_PER_SECOND,
    };
    // Without it, changes are noticed with the next announcement.
    let mut changes = Changes::new().await.ok();
    // Looks for networks as often as it announces, since addresses can take a while to be usable.
    let mut look = Pace::start(Instant::now());

    loop {
        let now = Instant::now();
        if look.next <= now {
            look.sent(now);
            let current = networks(&State::new().await, scope);
            open_networks.retain(|network, _| current.contains(network));
            for network in current {
                if open_networks
                    .get(&network)
                    .is_some_and(|n| n.socket.is_some())
                {
                    continue;
                }
                let before = open_networks.remove(&network);
                let (mut new, error) = open(&network, now, &packet_sender);
                new.pace.pause = look.pause;
                if let Some(before) = before {
                    // Still the same attempt, so do not ask for longer.
                    new.pace.ask_until = before.pace.ask_until;
                    new.failing = before.failing;
                }
                if let Some(error) = error {
                    report(&events, &network, error, &mut new.failing);
                }
                if let Some(socket) = &new.socket {
                    let_through(socket, &known);
                }
                open_networks.insert(network, new);
            }
        }

        for (network, open) in &mut open_networks {
            if open.pace.next > now {
                continue;
            }
            let ask = open.pace.asks(now);
            open.pace.sent(now);
            let port = match network {
                Network::V4 { .. } => ports.v4,
                Network::V6 { .. } => ports.v6,
            };
            let (Some(port), Some(socket)) = (port, &open.socket) else {
                continue;
            };
            let packet = Announcement::sign(&secret, port, ask);
            match socket.send_to(&packet, network.group()).await {
                Ok(_) => open.failing = false,
                Err(error) => report(&events, network, error, &mut open.failing),
            }
        }

        let wake = open_networks
            .values()
            .map(|open| open.pace.next)
            .fold(look.next, Instant::min);
        tokio::select! {
            () = sleep_until(wake) => {}
            changed = async {
                match &mut changes {
                    Some(changes) => changes.next().await.is_some(),
                    None => std::future::pending().await,
                }
            } => {
                if changed {
                    restart(&mut look, &mut open_networks);
                } else {
                    changes = None;
                }
            }
            command = commands.recv() => match command {
                Some(Command::Know(devices)) => {
                    known = devices;
                    for socket in open_networks.values().filter_map(|open| open.socket.as_ref()) {
                        let_through(socket, &known);
                    }
                }
                Some(Command::Save(saves)) => {
                    let now = Instant::now();
                    look.save(saves, now);
                    for open in open_networks.values_mut() {
                        open.pace.save(saves, now);
                    }
                }
                Some(Command::Restart) => restart(&mut look, &mut open_networks),
                None => return,
            },
            Some((network, sender, packet)) = packets.recv() => {
                let now = Instant::now();
                let Some(open) = open_networks.get_mut(&network) else { continue };
                let Some(announcement) = Announcement::read(&packet) else { continue };
                if !known.contains(&announcement.key)
                    || !network.contains(sender.ip())
                    || !checks.allow(now)
                    || !announcement.is_signed(&packet)
                {
                    continue;
                }
                if announcement.ask {
                    open.pace.asked(now, answer_delay());
                }
                let mut address = sender;
                address.set_port(announcement.port);
                let _ = events.try_send(Event::Found { key: announcement.key, address });
            }
        }
    }
}

/// Asks in all networks again. Also in those that look the same, because a cable can lead somewhere
/// else now.
fn restart(look: &mut Pace, open_networks: &mut BTreeMap<Network, Open>) {
    *look = Pace {
        pause: look.pause,
        ..Pace::start(Instant::now())
    };
    for open in open_networks.values_mut() {
        open.pace = *look;
    }
}

fn report(events: &mpsc::Sender<Event>, network: &Network, error: io::Error, failing: &mut bool) {
    let interface = network.name().to_owned();
    // Not marked as reported if nobody could read it.
    if !*failing && events.try_send(Event::Failed { interface, error }).is_ok() {
        *failing = true;
    }
}

#[cfg(test)]
#[path = "announce_tests.rs"]
mod tests;
