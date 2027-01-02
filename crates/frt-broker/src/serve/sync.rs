//! The part of the loop for the sync service: it runs while a space has a second device, and hears
//! once from each store that has such a space. After that, it asks for the stores that it needs.

use std::collections::HashSet;

use frt_store::outside::Stage;

use super::*;
use crate::life::{SyncAction, SyncLife};
use crate::proto::store_control::Event as StoreEvent;
use crate::proto::{MemberRecord, NetworkRecord};
use crate::sharing::{WantedList, WantedSigners};
use crate::space_sync;
use crate::spaces::{self, Contacted, Directory, Space, SpaceEvent};
use crate::sync_proto::SyncControlConfigureReply;
use crate::sync_proto::sync_control::{Call, Event, METHOD_CONFIGURE, Reply};

/// So many stores open only for the service at the same time.
const MAX_GREETINGS: usize = 4;
/// A store that failed this often in a row says nothing until somebody else needs it.
const MAX_FAILURES: u32 = 8;
/// Between two channels to the same store, if the service has lost one while the store runs.
const CHANNEL_PAUSE: Duration = Duration::from_secs(1);
/// More members of a space are not kept.
const MAX_MEMBERS: usize = 65_536;
/// So long can two devices take to become a pair. Without an end, a code that the user has forgotten
/// would keep the service running.
const PAIRING: Duration = Duration::from_secs(15 * 60);
/// Longer than anybody waits.
const FAR: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// What the loop knows about it at the start.
#[derive(Clone)]
pub(crate) struct SyncSettings {
    pub directory: Arc<Directory>,
    pub network: NetworkRecord,
}

/// What decides how much energy the service may use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Power {
    /// The computer runs on its battery.
    pub battery: bool,
    /// The user sees an app that uses a shared space.
    pub visible: bool,
}

/// What the worker wants from the connection with another device of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairOrder {
    /// Wait for somebody who knows this promise.
    Wait([u8; 32]),
    With {
        connection: [u8; 32],
        addresses: Vec<String>,
        promise: [u8; 32],
    },
    Say(Vec<u8>),
    End,
}

/// What it hears about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairNews {
    /// The device with this key is there.
    Reached([u8; 32]),
    Heard(Vec<u8>),
    /// Nothing more comes.
    Lost,
}

/// How far the service is with it.
enum PairStage {
    /// It does not run yet.
    Waiting(PairOrder),
    /// It has the call with this number. What it says before the answer belongs to an earlier talk.
    Begun(u32),
    Open,
}

struct Pair {
    number: u64,
    stage: PairStage,
    until: Instant,
}

struct Channel {
    run: u64,
    socket: Socket,
    state: ChannelState,
    epoll_out_armed: bool,
    /// Which calls are a `Configure`.
    configures: Vec<u32>,
    /// By then it must have answered the first `Configure`.
    until: Option<Instant>,
}

/// What the loop knows about the service.
pub(super) struct Sync {
    pub life: SyncLife,
    pub directory: Arc<Directory>,
    network: NetworkRecord,
    power: Power,
    channel: Option<Channel>,
    /// The store of each database that the service has a channel to, or had last. It has heard from
    /// these since its start.
    attached: HashMap<DatabaseId, (u64, Instant)>,
    /// The service has lost the channel to these soon after it got it, and gets another one then.
    lost: HashMap<DatabaseId, Instant>,
    /// Stores that open only so that the service hears from them.
    greeting: HashSet<DatabaseId>,
    /// The service waits for an answer about these.
    needed: HashSet<DatabaseId>,
    /// How others can reach this computer. `None` until the service has found out.
    addresses: Option<Vec<String>>,
    /// Who waits for the addresses, and until when.
    asking: Vec<(Instant, Response<Vec<String>>)>,
    /// When the next invitation ends.
    recheck: Option<Instant>,
    /// Lists of members of which more is to come.
    partial: HashMap<(DatabaseId, u64), Vec<MemberRecord>>,
    pair: Option<Pair>,
    /// What each running store knows about whether somebody sees its apps.
    visible: HashMap<u64, bool>,
}

impl Sync {
    pub fn new(settings: SyncSettings, times: &Times, numbers: Arc<AtomicU64>) -> Self {
        Self {
            life: SyncLife::new(times.stores, numbers),
            directory: settings.directory,
            network: settings.network,
            power: Power::default(),
            channel: None,
            attached: HashMap::new(),
            lost: HashMap::new(),
            greeting: HashSet::new(),
            needed: HashSet::new(),
            addresses: None,
            asking: Vec::new(),
            // Look at the list at the start.
            recheck: Some(Instant::now()),
            partial: HashMap::new(),
            pair: None,
            visible: HashMap::new(),
        }
    }

    pub fn has_channel(&self, run: u64) -> bool {
        self.channel.as_ref().is_some_and(|ch| ch.run == run)
    }

    fn is_ready(&self) -> bool {
        self.life.life().phase() == Phase::Running
    }

    pub fn next_due(&self) -> Option<Instant> {
        let asking = self.asking.iter().map(|(until, _)| *until);
        let channel = self.channel.as_ref();
        let own = [
            self.pair.as_ref().map(|pair| pair.until),
            self.life.next_due(),
            self.recheck,
            channel.and_then(|channel| channel.until),
        ];
        let lost = self.lost.values().copied();
        asking.chain(lost).chain(own.into_iter().flatten()).min()
    }
}

/// So long until the next look at the list. The end comes from a store, also through the file, and a
/// store that was taken over can name one that no clock can express. A day is enough, because the
/// loop then looks again.
fn wait_for_end(end: u64, now_secs: u64) -> Duration {
    const DAY: u64 = 24 * 60 * 60;
    Duration::from_secs(end.saturating_sub(now_secs).min(DAY))
}

/// `false` if the channel is broken.
fn flush(ep: RawFd, channel: &mut Channel) -> bool {
    if channel.state.is_closed()
        || channel.state.flush_to_socket(&channel.socket).is_err()
        || channel.state.is_closed()
    {
        return false;
    }
    let want_out = channel.state.has_pending_outbound();
    if want_out != channel.epoll_out_armed {
        let token = KIND_SYNC_CH | channel.run;
        epoll_mod(ep, channel.socket.as_raw_fd(), token, want_out);
        channel.epoll_out_armed = want_out;
    }
    true
}

impl Loop {
    /// The list of members is different, or time has passed.
    pub(super) fn sync_changed(&mut self, now: Instant) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        let now_secs = now_unix_secs();
        let (shared, next_end) = {
            let spaces = sync.directory.lock();
            (spaces.shared(now_secs), spaces.next_end(now_secs))
        };
        sync.recheck = next_end.map(|end| now + wait_for_end(end, now_secs));
        let wanted = !shared.is_empty() || !sync.asking.is_empty() || sync.pair.is_some();
        let actions = sync.life.want(wanted, now);
        self.act_sync(actions);
        self.greet(now);
    }

    /// Let the service hear from each store that has a shared space.
    fn greet(&mut self, now: Instant) {
        let Some(sync) = self.sync.as_ref().filter(|sync| sync.is_ready()) else {
            return;
        };
        let shared = sync.directory.lock().shared(now_unix_secs());
        let news: Vec<_> = (shared.into_iter())
            .filter(|db| !sync.attached.contains_key(db) && !sync.greeting.contains(db))
            .filter(|db| {
                let life = self.lives.get(db);
                life.is_none_or(|life| life.failures() < MAX_FAILURES)
            })
            .collect();
        for db in news {
            let life = self.lives.get(&db);
            if let Some(run) = life
                .filter(|l| l.phase() == Phase::Running)
                .map(|l| l.run())
            {
                self.attach_sync(db, run);
                continue;
            }
            let sync = self.sync.as_mut().expect("seen before");
            if sync.greeting.len() < MAX_GREETINGS {
                sync.greeting.insert(db);
                self.need_store(db, Waiter::Sync, now + FAR, now);
            }
        }
    }

    pub(super) fn act_sync(&mut self, actions: Vec<SyncAction>) {
        for action in actions {
            match action {
                SyncAction::Start(run) => self.tell(Work::StartSync { run }),
                SyncAction::Stop(run) => self.close(Who::Sync(run)),
            }
        }
    }

    pub(super) fn tick_sync(&mut self, now: Instant) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        if let Some(pair) = sync.pair.take_if(|pair| pair.until <= now) {
            self.end_pair(&pair, now);
        }
        let Some(sync) = &mut self.sync else {
            return;
        };
        for (_, reply) in sync.asking.extract_if(.., |(until, _)| *until <= now) {
            // Whoever wants to know them can also come without, in the same local network.
            let _ = reply.send(Ok(sync.addresses.clone().unwrap_or_default()));
        }
        let again: Vec<_> = (sync.lost.extract_if(|_, at| *at <= now))
            .map(|(db, _)| db)
            .collect();
        for db in again {
            self.service_needs(db, now);
        }
        if (self.sync.as_ref()).is_some_and(|sync| sync.recheck.is_some_and(|at| at <= now)) {
            self.sync_changed(now);
        }
        let Some(sync) = &mut self.sync else {
            return;
        };
        let late = (sync.channel.as_ref())
            .filter(|channel| channel.until.is_some_and(|until| until <= now))
            .map(|channel| channel.run);
        let actions = sync.life.tick(now);
        self.act_sync(actions);
        if let Some(run) = late {
            self.sync_failed(run, "it does not begin".into());
        }
    }

    /// A store has a channel to the service from here on. Its last one belonged to an earlier store,
    /// or is lost. If this is not possible and the service waits for it, it hears of that.
    pub(super) fn attach_sync(&mut self, db: DatabaseId, run: u64) {
        let Some(sync) = self.sync.as_mut().filter(|sync| sync.is_ready()) else {
            return;
        };
        sync.greeting.remove(&db);
        let is_needed = sync.needed.remove(&db);
        sync.lost.remove(&db);
        if sync.attached.get(&db).is_some_and(|(of, _)| *of == run) {
            return;
        }
        if !self.connect_store(db, run) && is_needed {
            // It asks again after a pause. Without an answer, it would wait forever.
            self.call_sync(Call::Unavailable { database: db });
        }
    }

    fn connect_store(&mut self, db: DatabaseId, run: u64) -> bool {
        // As with apps, neither the service nor the store can send handles to the other.
        let Ok((store_end, sync_end)) = ChannelPair::service_to_app() else {
            return false;
        };
        let ends = [store_end, sync_end].map(|end| ChannelFd::from_received(end.into_owned_fd()));
        let [Ok(store_end), Ok(sync_end)] = ends else {
            return false;
        };
        if !self.call_store(run, StoreControlCall::AddSync { channel: store_end }) {
            return false;
        }
        let attach = Call::Attach {
            database: db,
            channel: sync_end,
        };
        if let Some(sync) = &mut self.sync {
            sync.attached.insert(db, (run, Instant::now()));
        }
        // It must not end before the service has heard everything.
        if let Some(life) = self.lives.get_mut(&db) {
            life.touched(run, Instant::now());
        }
        self.call_sync(attach);
        true
    }

    /// Nobody waits for the answer, and it does not count as use of the store.
    fn call_store(&mut self, run: u64, call: StoreControlCall) -> bool {
        let Some(store) = self.stores.get_mut(&run) else {
            return false;
        };
        let Ok((method, bytes, handles)) = call.encode(1) else {
            return false;
        };
        (store.state)
            .start_call(method, false, 0, &bytes, handles)
            .is_ok()
            && flush_store_channel(self.ep, run, store)
    }

    /// Returns the number of the call, if the service has got it.
    fn call_sync(&mut self, call: Call) -> Option<u32> {
        let channel = (self.sync.as_mut()).and_then(|sync| sync.channel.as_mut())?;
        let sent = call.encode(1).ok().and_then(|(method, bytes, handles)| {
            let id = channel.state.start_call(method, false, 0, &bytes, handles);
            id.ok().map(|id| (method, id))
        });
        if let Some((METHOD_CONFIGURE, id)) = sent {
            channel.configures.push(id);
        }
        if sent.is_none() || !flush(self.ep, channel) {
            let run = channel.run;
            self.close(Who::Sync(run));
            return None;
        }
        sent.map(|(_, id)| id)
    }

    pub(super) fn pair(&mut self, number: u64, order: PairOrder) {
        let now = Instant::now();
        let Some(sync) = &mut self.sync else {
            return;
        };
        let is_current = sync.pair.as_ref().is_some_and(|pair| pair.number == number);
        match order {
            PairOrder::Wait(_) | PairOrder::With { .. } => {
                sync.pair = Some(Pair {
                    number,
                    stage: PairStage::Waiting(order),
                    until: now + PAIRING,
                });
                self.begin_pair();
                self.sync_changed(now);
            }
            PairOrder::Say(message) if is_current => {
                self.call_sync(Call::PairSay { message });
            }
            PairOrder::End if is_current => {
                sync.pair = None;
                self.call_sync(Call::PairEnd);
                self.sync_changed(now);
            }
            // The worker has not heard yet that it is over.
            PairOrder::Say(_) | PairOrder::End => {}
        }
    }

    /// If the service runs, and has not been told yet.
    fn begin_pair(&mut self) {
        let Some(sync) = self.sync.as_ref().filter(|sync| sync.is_ready()) else {
            return;
        };
        let Some(PairStage::Waiting(order)) = sync.pair.as_ref().map(|pair| &pair.stage) else {
            return;
        };
        let call = match order.clone() {
            PairOrder::Wait(promise) => Call::PairWait { promise },
            PairOrder::With {
                connection,
                addresses,
                promise,
            } => Call::PairWith {
                connection,
                addresses,
                promise,
            },
            PairOrder::Say(_) | PairOrder::End => return,
        };
        if let Some(id) = self.call_sync(call)
            && let Some(pair) = self.sync.as_mut().and_then(|sync| sync.pair.as_mut())
        {
            pair.stage = PairStage::Begun(id);
        }
    }

    fn end_pair(&mut self, pair: &Pair, now: Instant) {
        self.tell(Work::Pair {
            number: pair.number,
            news: PairNews::Lost,
        });
        self.call_sync(Call::PairEnd);
        self.sync_changed(now);
    }

    fn pair_says(&mut self, news: PairNews, now: Instant) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        let Some(pair) = (sync.pair.as_ref()).filter(|it| matches!(it.stage, PairStage::Open))
        else {
            return;
        };
        let number = pair.number;
        if news == PairNews::Lost {
            sync.pair = None;
            self.sync_changed(now);
        }
        self.tell(Work::Pair { number, news });
    }

    fn configure_sync(&mut self) {
        if let Some(sync) = &self.sync {
            let NetworkRecord { announce, entered } = sync.network.clone();
            self.call_sync(Call::Configure { announce, entered });
        }
    }

    pub(super) fn set_network(&mut self, network: NetworkRecord) {
        if let Some(sync) = &mut self.sync {
            sync.network = network;
            self.configure_sync();
        }
    }

    pub(super) fn set_power(&mut self, power: Power) {
        if let Some(sync) = &mut self.sync
            && std::mem::replace(&mut sync.power, power) != power
        {
            self.tell_power();
        }
    }

    fn tell_power(&mut self) {
        if let Some(sync) = &self.sync {
            let Power { battery, visible } = sync.power;
            self.call_sync(Call::SetPower { battery, visible });
        }
    }

    /// Whether the store does something for a space that is not here, and must not end now.
    pub(super) fn is_busy_away(&self, db: DatabaseId) -> bool {
        let sync = self.sync.as_ref();
        sync.is_some_and(|sync| sync.directory.lock().is_busy(db))
    }

    /// The process has started.
    pub(super) fn add_sync(&mut self, run: u64, socket: Socket) -> io::Result<()> {
        epoll_add(self.ep, socket.as_raw_fd(), KIND_SYNC_CH | run, false)?;
        let until = Instant::now() + self.times.open;
        let sync = self.sync.as_mut().expect("checked before");
        sync.channel = Some(Channel {
            run,
            socket,
            state: ChannelState::new(ChannelMode::ServiceToApp, 1),
            epoll_out_armed: false,
            configures: vec![],
            until: Some(until),
        });
        self.tell_power();
        self.configure_sync();
        let has_channel = self.sync.as_ref().is_some_and(|sync| sync.has_channel(run));
        has_channel
            .then_some(())
            .ok_or_else(|| io::Error::other("the handshake with the sync service failed"))
    }

    pub(super) fn sync_event(&mut self, run: u64, mask: u32, now: Instant) {
        let left = match mask & libc::EPOLLIN as u32 {
            0 => Left::Nothing,
            _ => self.read_sync(run, MAX_FRAMES_PER_ROUND, now),
        };
        let open = left.goes_on(mask)
            && (mask & libc::EPOLLOUT as u32 == 0
                || (self.sync.as_mut())
                    .and_then(|sync| sync.channel.as_mut())
                    .is_none_or(|channel| flush(self.ep, channel)));
        if !open {
            self.close(Who::Sync(run));
        }
    }

    /// See `read_app`.
    pub(super) fn read_sync(&mut self, run: u64, limit: usize, now: Instant) -> Left {
        for _ in 0..limit {
            let Some(channel) = (self.sync.as_mut())
                .and_then(|sync| sync.channel.as_mut())
                .filter(|channel| channel.run == run)
            else {
                return Left::Nothing;
            };
            match receive(&channel.socket, &mut channel.state, &mut self.recv_buf, now) {
                Incoming::Event(ProtocolEvent::ReplyFinal {
                    call_id,
                    payload,
                    handles,
                }) => {
                    let place = channel.configures.iter().position(|&id| id == call_id);
                    if let Some(place) = place {
                        channel.configures.swap_remove(place);
                        match Reply::decode(1, METHOD_CONFIGURE, &payload, handles) {
                            Ok(Reply::Configure(SyncControlConfigureReply::Ok)) => {
                                self.sync_ready(run, now);
                            }
                            Ok(Reply::Configure(SyncControlConfigureReply::Refused { reason })) => {
                                self.sync_failed(run, reason);
                            }
                            _ => return Left::Broken,
                        }
                    } else {
                        self.sync_pair_begun(call_id);
                    }
                }
                Incoming::Event(ProtocolEvent::Event {
                    event_id,
                    payload,
                    handles,
                }) => match Event::decode(1, event_id, &payload, handles) {
                    Ok(event) => self.sync_says(event, now),
                    Err(_) => return Left::Broken,
                },
                Incoming::Event(_) => {}
                Incoming::Empty => return Left::Nothing,
                Incoming::Broken => return Left::Broken,
            }
            if let Some(channel) = (self.sync.as_mut()).and_then(|sync| sync.channel.as_mut())
                && !flush(self.ep, channel)
            {
                return Left::Broken;
            }
        }
        Left::More
    }

    fn sync_ready(&mut self, run: u64, now: Instant) {
        if let Some(sync) = &mut self.sync {
            if let Some(channel) = &mut sync.channel {
                channel.until = None;
            }
            let actions = sync.life.ready(run, now);
            self.act_sync(actions);
            self.greet(now);
            self.begin_pair();
        }
    }

    /// The service has answered this call, which may have been the beginning of a pair.
    fn sync_pair_begun(&mut self, call: u32) {
        let pair = self.sync.as_mut().and_then(|sync| sync.pair.as_mut());
        if let Some(pair) = pair
            && matches!(pair.stage, PairStage::Begun(begun) if begun == call)
        {
            pair.stage = PairStage::Open;
        }
    }

    fn sync_says(&mut self, event: Event, now: Instant) {
        match event {
            Event::Need { database } => {
                let Some(sync) = &mut self.sync else {
                    return;
                };
                if !sync.directory.lock().has_database(database) {
                    self.call_sync(Call::Unavailable { database });
                    return;
                }
                // It asks only if it has no channel to the store. So the last one is lost, also if
                // the store still runs. A service that was taken over could ask all the time, and
                // the store begins again with each channel.
                let running = (self.lives.get(&database))
                    .filter(|life| life.phase() == Phase::Running)
                    .map(StoreLife::run);
                if let Some(&(run, since)) = sync.attached.get(&database)
                    && Some(run) == running
                    && now < since + CHANNEL_PAUSE
                {
                    sync.lost.insert(database, since + CHANNEL_PAUSE);
                    return;
                }
                self.service_needs(database, now);
            }
            Event::Addresses { addresses } => {
                if let Some(sync) = &mut self.sync {
                    for (_, reply) in sync.asking.drain(..) {
                        let _ = reply.send(Ok(addresses.clone()));
                    }
                    sync.addresses = Some(addresses);
                    self.sync_changed(now);
                }
            }
            Event::PairReached { connection } => {
                self.pair_says(PairNews::Reached(connection), now);
            }
            Event::PairHeard { message } => self.pair_says(PairNews::Heard(message), now),
            Event::PairLost => self.pair_says(PairNews::Lost, now),
            Event::Server {
                database,
                space,
                reachable,
                known,
                last_contact_ms,
                used_bytes,
            } => {
                let now = Contacted {
                    reachable,
                    known,
                    last_contact_ms,
                    used_bytes,
                };
                if let Some(sync) = &self.sync
                    && sync.directory.lock().set_server(database, space, now)
                {
                    (sync.directory.log()).tell(SpaceEvent::StateChanged { database, space });
                }
            }
            Event::Failed { reason } => eprintln!("frt-broker: sync: {reason}"),
        }
    }

    /// The service waits for a new channel to this store.
    fn service_needs(&mut self, db: DatabaseId, now: Instant) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        // Once is enough until there is an answer. Otherwise, a service that was taken over could
        // fill the memory of the broker with requests.
        if sync.needed.insert(db) {
            sync.attached.remove(&db);
            self.need_store(db, Waiter::Sync, now + self.times.open, now);
        }
    }

    /// How others can reach this computer. This also starts the service.
    pub(super) fn ask_addresses(&mut self, until: Instant, reply: Response<Vec<String>>) {
        let Some(sync) = &mut self.sync else {
            let _ = reply.send(Ok(vec![]));
            return;
        };
        match &sync.addresses {
            Some(addresses) => drop(reply.send(Ok(addresses.clone()))),
            None => {
                sync.asking.push((until, reply));
                self.sync_changed(Instant::now());
            }
        }
    }

    /// The store serves the service now.
    pub(super) fn serve_sync(&mut self, db: DatabaseId, run: u64) {
        self.attach_sync(db, run);
        self.greet(Instant::now());
    }

    /// The store has not started.
    pub(super) fn refuse_sync(&mut self, db: DatabaseId) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        sync.greeting.remove(&db);
        if sync.needed.remove(&db) {
            self.call_sync(Call::Unavailable { database: db });
        }
        // Again after the pause that a store has after a failure, if it still has to say something.
        if let Some(sync) = &mut self.sync {
            sync.recheck = Some(Instant::now());
        }
    }

    /// The store of a database serves now, whoever has asked for it.
    pub(super) fn sync_store_ready(&mut self, db: DatabaseId, run: u64, now: Instant) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        let is_shared = {
            let mut spaces = sync.directory.lock();
            spaces.opened(db);
            spaces.is_shared(db, now_unix_secs())
        };
        if is_shared {
            self.attach_sync(db, run);
        }
        self.tell(Work::KeepSpaces);
        self.sync_changed(now);
    }

    /// The channel of a store has closed. After a crash, the service may not have heard everything.
    pub(super) fn sync_store_closed(&mut self, db: DatabaseId, run: u64) {
        let is_lost = self.lives.get(&db).is_some_and(StoreLife::is_lost);
        if let Some(sync) = &mut self.sync {
            sync.visible.remove(&run);
            sync.partial.retain(|(of, _), _| *of != db);
            for space in sync.directory.lock().forget_looks(db) {
                let changed = SpaceEvent::StageChanged {
                    database: db,
                    space,
                };
                sync.directory.log().tell(changed);
            }
            if is_lost {
                sync.attached.remove(&db);
                sync.recheck = Some(Instant::now());
            }
            // The service waits for it, and the next store gets a new channel anyway.
            if sync.lost.remove(&db).is_some() {
                self.service_needs(db, Instant::now());
            }
        }
    }

    pub(super) fn sync_forget(&mut self, db: DatabaseId) {
        if let Some(sync) = &mut self.sync {
            sync.directory.lock().forget_database(db);
            sync.attached.remove(&db);
            sync.lost.remove(&db);
            sync.greeting.remove(&db);
            sync.needed.remove(&db);
            self.tell(Work::KeepSpaces);
            self.sync_changed(Instant::now());
        }
    }

    /// What a store says about its spaces.
    pub(super) fn store_says(&mut self, db: DatabaseId, run: u64, event: StoreEvent, now: Instant) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        match event {
            StoreEvent::ChannelClosed { .. } => {}
            StoreEvent::Members {
                space,
                name,
                first,
                members,
                last,
                invited_until,
                server: has_server,
                removed,
            } => {
                let list = sync.partial.entry((db, space)).or_default();
                if first {
                    list.clear();
                }
                for member in members {
                    match list.last_mut() {
                        Some(before) if before.person == member.person => {
                            before.devices.extend(member.devices);
                        }
                        _ => list.push(member),
                    }
                }
                list.truncate(MAX_MEMBERS);
                if !last {
                    return;
                }
                let list = sync.partial.remove(&(db, space)).unwrap_or_default();
                let known = Space {
                    name: spaces::name(name.as_deref()),
                    members: list.iter().filter_map(spaces::member).collect(),
                    invited_until,
                    has_server,
                    removed,
                };
                if sync.directory.lock().set(db, space, known) {
                    let changed = SpaceEvent::MembersChanged {
                        database: db,
                        space,
                    };
                    sync.directory.log().tell(changed);
                    self.tell(Work::KeepSpaces);
                    self.sync_changed(now);
                }
            }
            StoreEvent::SpaceChanged { space } => {
                let changed = SpaceEvent::StateChanged {
                    database: db,
                    space,
                };
                sync.directory.log().tell(changed);
            }
            StoreEvent::Away { space, stage } => {
                let stage = space_sync::stage(stage);
                if sync.directory.lock().set_stage(db, space, stage) {
                    let changed = SpaceEvent::StageChanged {
                        database: db,
                        space,
                    };
                    sync.directory.log().tell(changed);
                    // Not for each part of a copy.
                    if !matches!(stage, Stage::Copying { .. }) {
                        self.tell(Work::KeepSpaces);
                    }
                    self.sync_changed(now);
                }
            }
            StoreEvent::JoinAsked { request } => self.tell(Work::Admit { db, request }),
            StoreEvent::LeaveAsked { request } => self.tell(Work::LetGo { db, request }),
            StoreEvent::ListWanted {
                space,
                id,
                server,
                tag,
                replaces,
                number,
                connections,
                adds_only,
            } => self.tell(Work::SignList(Box::new(WantedList {
                run,
                space,
                id,
                server,
                tag,
                replaces,
                number,
                connections,
                adds_only,
            }))),
            StoreEvent::SignersWanted {
                space,
                server,
                replaces,
                owners,
            } => self.tell(Work::RenewSigners(Box::new(WantedSigners {
                db,
                space,
                server,
                replaces,
                owners,
            }))),
            StoreEvent::MessageTaken => {
                if let Some(life) = self.lives.get_mut(&db) {
                    life.touched(run, now);
                }
            }
        }
    }

    /// Tell the stores whether somebody sees one of their apps, if that is different now.
    pub(super) fn tell_visible(&mut self) {
        if self.sync.is_none() {
            return;
        }
        let now = now_unix_secs();
        let is_seen = |db: &DatabaseId| {
            let mut seen = (self.active.values())
                .filter(|app| app.visible && matches!(app.run, AppRun::Process(_)));
            seen.any(|app| (self.grants.active_database_grant(app.holder, db, now)).is_some())
        };
        let running = |life: &&StoreLife<Waiter>| life.phase() == Phase::Running;
        let stores: Vec<_> = (self.lives.iter())
            .filter(|(_, life)| running(life))
            .map(|(db, life)| (life.run(), is_seen(db)))
            .collect();
        for (run, visible) in stores {
            let known = self
                .sync
                .as_mut()
                .and_then(|s| s.visible.insert(run, visible));
            // A store begins with false.
            if known.unwrap_or(false) != visible {
                self.call_store(run, StoreControlCall::SetVisible { visible });
            }
        }
    }

    /// It cannot begin. Its process has to end, and then it starts again after a pause.
    pub(super) fn sync_failed(&mut self, run: u64, reason: String) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        let actions = sync.life.failed(run, reason, Instant::now());
        self.act_sync(actions);
        let who = Who::Sync(run);
        if let Some(process) = self.process_of(who) {
            kill(&self.orders, process, ExitReason::Closed);
            self.close(who);
        } else {
            self.close(who);
            self.sync_ended(run, "");
        }
    }

    pub(super) fn sync_closed(&mut self, run: u64) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        if let Some(mut channel) = sync.channel.take_if(|channel| channel.run == run) {
            epoll_del(self.ep, channel.socket.as_raw_fd());
            channel.state.close(CloseReason::PeerClosed);
            // The next one knows nothing yet.
            sync.attached.clear();
            sync.lost.clear();
            sync.greeting.clear();
            sync.needed.clear();
            sync.addresses = None;
            let lost = sync.directory.lock().servers_lost();
            for (database, space) in lost {
                (sync.directory.log()).tell(SpaceEvent::StateChanged { database, space });
            }
            // The next service does not know whom the last one has talked with.
            let has_begun = |pair: &mut Pair| !matches!(pair.stage, PairStage::Waiting(_));
            let lost = sync.pair.take_if(has_begun);
            for life in self.lives.values_mut() {
                life.withdraw(|who| matches!(who, Waiter::Sync));
            }
            let actions = sync.life.closed(run, Instant::now());
            self.act_sync(actions);
            if let Some(Pair { number, .. }) = lost {
                let news = PairNews::Lost;
                self.tell(Work::Pair { number, news });
            }
        }
    }

    /// Its process has ended, or it could not be started.
    pub(super) fn sync_ended(&mut self, run: u64, reason: &str) {
        let Some(sync) = &mut self.sync else {
            return;
        };
        let actions = sync.life.ended(run, reason, Instant::now());
        if let Some(reason) = sync.life.life().failure_of(run) {
            let n = sync.life.life().failures();
            eprintln!("frt-broker: the sync service failed ({n}): {reason}");
        }
        self.act_sync(actions);
    }

    /// Whether this start is still wanted.
    pub(super) fn sync_is_starting(&self, run: u64) -> bool {
        let life = self.sync.as_ref().map(|sync| sync.life.life());
        life.is_some_and(|life| life.run() == run && life.phase() == Phase::Starting)
    }

    pub(super) fn sync_status(&self) -> StoreStatus {
        status(self.sync.as_ref().map(|sync| sync.life.life()))
    }
}

pub(super) fn status<W: Copy>(life: Option<&StoreLife<W>>) -> StoreStatus {
    StoreStatus {
        phase: life.map_or(Phase::Stopped, StoreLife::phase),
        failures: life.map_or(0, StoreLife::failures),
        last_failure: life.and_then(StoreLife::last_failure).map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_end_of_an_invitation_stops_the_clock() {
        let day = Duration::from_secs(24 * 60 * 60);
        assert_eq!(wait_for_end(1_060, 1_000), Duration::from_secs(60));
        assert_eq!(wait_for_end(u64::MAX, 1_000), day);
        // The clock can also go back between two looks.
        assert_eq!(wait_for_end(10, 1_000), Duration::ZERO);
        let _ = Instant::now() + wait_for_end(u64::MAX, 0);
    }
}
