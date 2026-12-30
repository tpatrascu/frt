//! Live queries of a store in another process.
//!
//! The thread of the user interface owns them. So nothing here waits longer than the caller allows:
//! calls are sent, and their replies are picked up later.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use fdb_query::types::Value;
use frt_ipc::PendingCall;

use crate::backend::StoreError;
use crate::bundle::{Batch, BatchId, Change, Version};
use crate::message::proto::live_group::{Call, Reply};
use crate::message::proto::{self, LiveGroupAddReply, LiveGroupChangeReply, PartKind};
use crate::message::{self, VERSION, call_error};
use crate::query::{LiveQuery, QueryInfo};
use crate::remote::{Link, NoStore, Shared};

/// The pauses between two attempts to connect, if the store does not start.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// The store counts batches from 1 for each link. The app needs different numbers, because it still
/// has batches of an old link when the first ones of the next link arrive.
const LINK_SHIFT: u32 = 48;

/// Stands for a live query, also after the store has started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiveKey(pub u32);

/// What [`LiveQueries::take`] has found.
#[derive(Debug)]
pub enum Taken {
    /// All tables are as new as they can be. Without a store, they keep their rows.
    Nothing,
    /// There is something, but it has not arrived in time. The next call goes on.
    Later,
    Bundle(LiveBundle),
}

/// Changes that belong together. After all of them, each table shows the same version.
#[derive(Debug)]
pub struct LiveBundle {
    pub version: Version,
    /// Each query at most once.
    pub parts: Vec<LivePart>,
}

#[derive(Debug)]
pub struct LivePart {
    pub key: LiveKey,
    pub change: Change,
}

/// A query that no longer follows its tables. It must be added again, if that makes sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedQuery {
    pub key: LiveKey,
    /// With [`StoreError::Denied`], the right to the rows is gone, and a [`Change::Reset`] empties the
    /// table. After anything else, the last rows stay.
    pub why: StoreError,
}

/// All live queries that an app has in one database. See [`Remote::new`](crate::Remote::new).
///
/// Whenever [`Channels`](crate::Channels) wakes the app, it calls [`take`](LiveQueries::take). If the
/// store ends, they connect again by themselves and get all rows anew.
pub struct LiveQueries {
    shared: Arc<Shared>,
    link: Option<Arc<Link>>,
    connecting: Option<Connecting>,
    queries: BTreeMap<LiveKey, Followed>,
    last: u32,
    /// Queries that the app no longer wants, but the store still follows.
    leaving: Vec<At>,
    /// Batches of this link that the app no longer uses, with the numbers of the store.
    released: Vec<u64>,
    /// The store has told that there is something to take.
    has_changes: bool,
    taking: Option<PendingCall>,
    /// A message that names a query whose number is not known yet.
    arrived: Option<proto::Bundle>,
    /// What earlier messages of the same bundle had.
    parts: Vec<LivePart>,
    version: Version,
    ended: Vec<EndedQuery>,
}

struct Followed {
    number: u32,
    params: Vec<proto::Value>,
    at: At,
    /// The store has other parameters.
    is_changed: bool,
    /// Changes that the store has not confirmed yet.
    changing: Vec<PendingCall>,
}

/// How far a query is.
enum At {
    /// The store does not know it.
    Wanted,
    Adding(PendingCall),
    /// With the number that the store has given it.
    Following(u32),
}

/// Another thread, which exists only while there is no store.
struct Connecting {
    result: Receiver<Result<Arc<Link>, NoStore>>,
    /// Dropping it ends the thread.
    _cancel: Sender<()>,
}

impl Connecting {
    fn start(shared: &Arc<Shared>) -> std::io::Result<Self> {
        let (sender, result) = channel();
        let (cancel, cancelled) = channel();
        let shared = Arc::clone(shared);
        let connect = move || {
            let mut pause = FIRST_PAUSE;
            loop {
                match shared.link() {
                    Err(NoStore::NotNow) => {
                        if cancelled.recv_timeout(pause) != Err(RecvTimeoutError::Timeout) {
                            return;
                        }
                        pause = (pause * 2).min(LONGEST_PAUSE);
                    }
                    found => {
                        if sender.send(found).is_ok() {
                            shared.channels.notify();
                        }
                        return;
                    }
                }
            }
        };
        (thread::Builder::new().name("frt-app-connect".into())).spawn(connect)?;
        Ok(Self {
            result,
            _cancel: cancel,
        })
    }
}

/// Send a call without waiting. `None` if it cannot be sent now: too much is on its way already, or
/// the link has just closed.
fn send(link: &Link, call: Call) -> Result<Option<PendingCall>, StoreError> {
    let (method, payload, handles) = call.encode(VERSION).map_err(|_| StoreError::TooLarge)?;
    let sent = link.group().channel.start_unary(method, payload, handles);
    match sent.map_err(call_error) {
        Ok(call) => Ok(Some(call)),
        Err(StoreError::Busy | StoreError::Closed) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The reply to a call, if it comes in time.
fn reply(link: &Link, call: &mut PendingCall, time: Duration, method: u16) -> Option<Answered> {
    let (payload, handles) = match call.wait_for(time)? {
        Ok(reply) => reply,
        Err(error) => return Some(Err(call_error(error))),
    };
    let reply = Reply::decode(VERSION, method, &payload, handles);
    Some(reply.map_err(|err| link.fail(&format!("a reply is damaged: {err:?}"))))
}

type Answered = Result<Reply, StoreError>;

const ADD: u16 = proto::live_group::METHOD_ADD;
const CHANGE: u16 = proto::live_group::METHOD_CHANGE;
const TAKE: u16 = proto::live_group::METHOD_TAKE;

impl At {
    /// Look for the reply to `Add`.
    fn resolve(&mut self, link: &Link, time: Duration) -> Result<(), StoreError> {
        let Self::Adding(call) = self else {
            return Ok(());
        };
        let Some(answered) = reply(link, call, time, ADD) else {
            return Ok(());
        };
        let added = answered.and_then(|reply| match reply {
            Reply::Add(LiveGroupAddReply::Added { live }) => Ok(live),
            Reply::Add(LiveGroupAddReply::Refused(answer)) => Err(answer.into()),
            _ => Err(StoreError::Internal),
        });
        *self = match added {
            Ok(live) => Self::Following(live),
            // The next store gets it again.
            Err(StoreError::Closed) => Self::Wanted,
            Err(error) => {
                *self = Self::Wanted;
                return Err(error);
            }
        };
        Ok(())
    }
}

impl LiveQueries {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            link: None,
            connecting: None,
            queries: BTreeMap::new(),
            last: 0,
            leaving: Vec::new(),
            released: Vec::new(),
            has_changes: false,
            taking: None,
            arrived: None,
            parts: Vec::new(),
            version: Version(0),
            ended: Vec::new(),
        }
    }

    /// Follow a query. Its first bundle has all rows.
    pub fn add<Q: LiveQuery>(&mut self, query: &Q) -> Result<LiveKey, StoreError> {
        self.add_values(&Q::INFO, query.values())
    }

    /// The same with the values of all parameters, also those of the range of a `window:`.
    pub fn add_values(
        &mut self,
        query: &QueryInfo,
        values: Vec<Value>,
    ) -> Result<LiveKey, StoreError> {
        let followed = Followed {
            number: message::number(self.shared.numbers.live(query))?,
            params: message::to_values(values)?,
            at: At::Wanted,
            is_changed: false,
            changing: Vec::new(),
        };
        self.last += 1;
        let key = LiveKey(self.last);
        self.queries.insert(key, followed);
        self.go_on();
        Ok(key)
    }

    /// Follow the same query with other values, for example after scrolling. The table keeps the old
    /// rows until all new ones are there.
    pub fn change(&mut self, key: LiveKey, values: Vec<Value>) -> Result<(), StoreError> {
        let params = message::to_values(values)?;
        let query = self.queries.get_mut(&key).ok_or(StoreError::NotFound)?;
        // Until it is sent, the last values count.
        query.is_changed |= !matches!(query.at, At::Wanted);
        query.params = params;
        self.go_on();
        Ok(())
    }

    /// Stop following a query. Nothing more comes for this key.
    pub fn remove(&mut self, key: LiveKey) {
        if let Some(query) = self.queries.remove(&key) {
            self.leaving.push(query.at);
            self.forget(key);
            self.go_on();
        }
    }

    /// Ask for everything that has changed, without waiting for it. The next [`take`](Self::take) picks
    /// it up. Returns whether there will be something to take.
    ///
    /// Until then, asking again does nothing. What has changed since the question comes with the next
    /// one, so whoever has taken something should ask again: the store tells of a change only once.
    pub fn ask(&mut self, released: &[BatchId]) -> bool {
        self.release(released);
        if !self.has_news() {
            return false;
        }
        if self.has_changes
            && self.taking.is_none()
            && self.arrived.is_none()
            && let Some(link) = self.link.clone()
        {
            // If it cannot be sent, `take` finds out as well, and closes the link if it has to.
            _ = self.send_take(&link);
        }
        true
    }

    /// Everything that has changed since the last call, if it arrives in this time. `released` are the
    /// batches that the tables [no longer use](crate::LiveTable::take_released). They count whatever
    /// the result is.
    pub fn take(&mut self, released: &[BatchId], wait: Duration) -> Taken {
        let end = Instant::now() + wait;
        self.release(released);
        self.go_on();
        let Some(link) = self.link.clone() else {
            return self.finish();
        };
        match self.take_from(&link, end) {
            Ok(Some(taken)) => taken,
            Ok(None) => self.finish(),
            Err(what) => {
                link.fail(&what);
                self.shared.channels.notify();
                Taken::Nothing
            }
        }
    }

    /// The same, but it waits until there is something. For tests, and for threads without a user
    /// interface. After this time, or if a query has [ended](LiveQueries::take_ended), it returns
    /// [`Taken::Nothing`].
    pub fn next(&mut self, released: &[BatchId], time: Duration) -> Taken {
        let end = Instant::now() + time;
        let mut released = released;
        loop {
            let seen = self.shared.channels.count();
            let left = end.saturating_duration_since(Instant::now());
            let taken = self.take(std::mem::take(&mut released), left);
            if left.is_zero() || !self.ended.is_empty() || matches!(taken, Taken::Bundle(_)) {
                return taken;
            }
            let pause = match taken {
                Taken::Nothing => left,
                // It could not even be sent.
                _ => left.min(Duration::from_millis(1)),
            };
            self.shared.channels.wait(seen, pause);
        }
    }

    /// Whether `take` would find something, or something is on its way. If there is no store, this also
    /// goes on looking for one.
    fn has_news(&mut self) -> bool {
        self.go_on();
        let is_reset = |part: &LivePart| matches!(part.change, Change::Reset);
        if self.parts.iter().any(is_reset) {
            return true;
        }
        let Some(link) = self.link.clone() else {
            return false;
        };
        match link.group().read_group_events() {
            Ok((_, has_changed)) => self.has_changes |= has_changed,
            // `take` closes the link.
            Err(_) => return true,
        }
        self.has_changes || self.taking.is_some() || self.arrived.is_some()
    }

    /// Queries that have ended since the last call, for a text that explains it.
    pub fn take_ended(&mut self) -> Vec<EndedQuery> {
        std::mem::take(&mut self.ended)
    }

    /// Whether there is a store. Without one, the app can say that its rows may be old.
    pub fn is_connected(&self) -> bool {
        self.link.as_ref().is_some_and(|link| !link.is_closed())
    }

    fn release(&mut self, batches: &[BatchId]) {
        let Some(link) = &self.link else {
            return;
        };
        // The numbers of an old link would mean other batches here.
        let of_link = batches
            .iter()
            .filter(|batch| batch.0 >> LINK_SHIFT == link.number);
        let numbers = of_link.map(|batch| batch.0 & ((1 << LINK_SHIFT) - 1));
        self.released.extend(numbers);
    }

    /// Give up what has arrived of a query but was never in a table.
    fn forget(&mut self, key: LiveKey) {
        let (gone, kept) = (std::mem::take(&mut self.parts).into_iter())
            .partition::<Vec<_>, _>(|part| part.key == key);
        self.parts = kept;
        for part in gone {
            if let Change::Snapshot(batches) | Change::Delta(batches) = part.change {
                let numbers: Vec<_> = batches.iter().filter_map(|batch| batch.id).collect();
                drop(batches);
                self.release(&numbers);
            }
        }
    }

    fn end(&mut self, key: LiveKey, why: StoreError) {
        let Some(query) = self.queries.remove(&key) else {
            return;
        };
        // If the store has ended it itself, it ignores this.
        self.leaving.push(query.at);
        self.ended.push(EndedQuery { key, why });
        if why == StoreError::Denied {
            self.forget(key);
            let change = Change::Reset;
            self.parts.push(LivePart { key, change });
        }
    }

    /// Send whatever can be sent now, and connect if there is no store.
    fn go_on(&mut self) {
        self.look_for_link();
        let Some(link) = self.link.clone() else {
            return;
        };
        let mut ended = Vec::new();
        for (&key, query) in &mut self.queries {
            if let Err(why) = query.go_on(&link) {
                ended.push((key, why));
            }
        }
        for (key, why) in ended {
            self.end(key, why);
        }
        self.leaving.retain_mut(|at| {
            if at.resolve(&link, Duration::ZERO).is_err() {
                return false;
            }
            match at {
                At::Wanted => false,
                At::Adding(_) => true,
                // Nobody needs the reply.
                At::Following(live) => {
                    let sent = send(&link, Call::Remove { live: *live });
                    matches!(sent, Ok(None))
                }
            }
        });
    }

    fn look_for_link(&mut self) {
        if self.is_connected() {
            return;
        }
        if self.link.take().is_some() {
            // Another store starts from the beginning. The tables keep their rows meanwhile.
            for query in self.queries.values_mut() {
                query.at = At::Wanted;
                query.is_changed = false;
                query.changing.clear();
            }
            self.leaving.clear();
            self.released.clear();
            (self.taking, self.arrived) = (None, None);
            // What tells that a right is gone is still true.
            (self.parts).retain(|part| matches!(part.change, Change::Reset));
        }
        if self.queries.is_empty() {
            self.connecting = None;
            return;
        }
        // A command may have connected already.
        if let Some(link) = self.shared.current() {
            self.connecting = None;
            self.link = Some(link);
            // Without queries, there was nothing to tell. So this may be the first look.
            self.has_changes = false;
            return;
        }
        let result = self.connecting.as_ref().map(|it| it.result.try_recv());
        match result {
            Some(Err(TryRecvError::Empty)) => {}
            Some(Ok(Err(why))) => {
                self.connecting = None;
                let keys: Vec<_> = self.queries.keys().copied().collect();
                keys.into_iter().for_each(|key| self.end(key, why.into()));
            }
            // At first, or because the new store has ended as well.
            None | Some(Ok(Ok(_)) | Err(TryRecvError::Disconnected)) => {
                self.connecting = Connecting::start(&self.shared)
                    .map_err(|err| eprintln!("the app cannot start a thread: {err}"))
                    .ok();
            }
        }
    }

    /// Resets that belong to no message, or nothing.
    fn finish(&mut self) -> Taken {
        // The other parts wait for the rest of their bundle.
        let is_reset = |part: &LivePart| matches!(part.change, Change::Reset);
        let (parts, rest) = std::mem::take(&mut self.parts)
            .into_iter()
            .partition::<Vec<_>, _>(is_reset);
        self.parts = rest;
        if parts.is_empty() {
            return Taken::Nothing;
        }
        let version = self.version;
        Taken::Bundle(LiveBundle { version, parts })
    }

    /// Returns false if it cannot be sent now.
    fn send_take(&mut self, link: &Link) -> Result<bool, String> {
        let released = self.released.clone();
        let call = send(link, Call::Take { released });
        let Some(call) = call.map_err(|err| err.to_string())? else {
            return Ok(false);
        };
        self.released.clear();
        // Whatever the store tells from now on may not be in the reply.
        self.has_changes = false;
        self.taking = Some(call);
        Ok(true)
    }

    /// `None` if there is nothing to take, or the link has closed.
    fn take_from(&mut self, link: &Link, end: Instant) -> Result<Option<Taken>, String> {
        let left = || end.saturating_duration_since(Instant::now());
        loop {
            if self.arrived.is_none() {
                if self.taking.is_none() {
                    self.has_changes |= link.group().read_group_events()?.1;
                    if !self.has_changes {
                        return Ok(None);
                    }
                    if !self.send_take(link)? {
                        return Ok(Some(Taken::Later));
                    }
                }
                let Some(call) = &mut self.taking else {
                    return Ok(None);
                };
                let Some(answered) = reply(link, call, left(), TAKE) else {
                    return Ok(Some(Taken::Later));
                };
                self.taking = None;
                match answered {
                    Ok(Reply::Take(bundle)) => self.arrived = Some(bundle),
                    Err(StoreError::Closed) => return Ok(None),
                    other => return Err(format!("no bundle, but {other:?}")),
                }
            }
            let Some(bundle) = &self.arrived else {
                return Ok(None);
            };
            // The bundle can overtake the reply that tells the number of a new query.
            let knows = |live| {
                let mut all = self.queries.values().map(|query| &query.at);
                all.any(|at| matches!(at, At::Following(known) if *known == live))
            };
            if !bundle.parts.iter().all(|part| knows(part.live)) {
                self.wait_for_numbers(link, end);
                if self.is_adding() {
                    return Ok(Some(Taken::Later));
                }
            }
            let Some(bundle) = self.arrived.take() else {
                return Ok(None);
            };
            self.version = Version(bundle.version);
            self.receive(link, bundle.parts)?;
            if bundle.more {
                // The rest belongs to the same version.
                self.has_changes = true;
                continue;
            }
            let parts = std::mem::take(&mut self.parts);
            if parts.is_empty() {
                continue;
            }
            let version = self.version;
            return Ok(Some(Taken::Bundle(LiveBundle { version, parts })));
        }
    }

    fn is_adding(&self) -> bool {
        let queries = self.queries.values().map(|query| &query.at);
        let mut all = queries.chain(&self.leaving);
        all.any(|at| matches!(at, At::Adding(_)))
    }

    fn wait_for_numbers(&mut self, link: &Link, end: Instant) {
        let left = || end.saturating_duration_since(Instant::now());
        let mut ended = Vec::new();
        for (&key, query) in &mut self.queries {
            if let Err(why) = query.at.resolve(link, left()) {
                ended.push((key, why));
            }
        }
        for (key, why) in ended {
            self.end(key, why);
        }
        self.leaving
            .retain_mut(|at| at.resolve(link, left()).is_ok());
    }

    /// Add the parts of a message to the bundle.
    fn receive(&mut self, link: &Link, parts: Vec<proto::Part>) -> Result<(), String> {
        let (regions, has_changed) = link.group().read_group_events()?;
        self.has_changes |= has_changed;
        let mut received = Vec::new();
        for part in parts {
            let batch = match part.id {
                0 => None,
                id if id >> LINK_SHIFT != 0 => return Err(format!("batch {id}")),
                id => {
                    let id = BatchId(link.number << LINK_SHIFT | id);
                    Some(Batch::shared(id, message::rows(&regions, part.batch)?))
                }
            };
            received.push((part.live, part.kind, batch));
        }
        drop(regions);
        for (live, kind, batch) in received {
            let of = |query: &Followed| matches!(query.at, At::Following(known) if known == live);
            let key = self.queries.iter().find(|(_, query)| of(query));
            let Some((&key, _)) = key else {
                // The app has removed it meanwhile.
                self.release(
                    &batch
                        .iter()
                        .filter_map(|batch| batch.id)
                        .collect::<Vec<_>>(),
                );
                continue;
            };
            let known = self.parts.iter_mut().find(|part| part.key == key);
            match (kind, batch, known) {
                (PartKind::Snapshot, batch, _) => {
                    self.forget(key);
                    let change = Change::Snapshot(batch.into_iter().collect());
                    self.parts.push(LivePart { key, change });
                }
                // The rest of a snapshot, or what has changed since then. Rows that were added and
                // removed in the same bundle cancel out in the table.
                (PartKind::More | PartKind::Delta, Some(batch), Some(part)) => {
                    match &mut part.change {
                        Change::Snapshot(batches) | Change::Delta(batches) => batches.push(batch),
                        Change::Reset => return Err("rows of a query that has ended".into()),
                    }
                }
                (PartKind::Delta, Some(batch), None) => {
                    let change = Change::Delta(vec![batch]);
                    self.parts.push(LivePart { key, change });
                }
                (PartKind::Ended(answer), None, _) => match answer.into() {
                    // The whole store ends, so the next one gets the query again.
                    StoreError::Closed => {}
                    why => {
                        if let Some(query) = self.queries.get_mut(&key) {
                            query.at = At::Wanted;
                        }
                        self.end(key, why);
                    }
                },
                (kind, ..) => return Err(format!("a part of the kind {kind:?}")),
            }
        }
        Ok(())
    }
}

impl Followed {
    fn go_on(&mut self, link: &Link) -> Result<(), StoreError> {
        if let At::Wanted = self.at {
            let call = Call::Add {
                query: self.number,
                params: self.params.clone(),
            };
            if let Some(call) = send(link, call)? {
                self.at = At::Adding(call);
            }
            return Ok(());
        }
        self.at.resolve(link, Duration::ZERO)?;
        if let At::Following(live) = self.at
            && self.is_changed
        {
            let call = Call::Change {
                live,
                params: self.params.clone(),
            };
            if let Some(call) = send(link, call)? {
                self.is_changed = false;
                self.changing.push(call);
            }
        }
        let mut refused = None;
        self.changing.retain_mut(|call| {
            match reply(link, call, Duration::ZERO, CHANGE) {
                None => return true,
                Some(Ok(Reply::Change(LiveGroupChangeReply::Ok)) | Err(StoreError::Closed)) => {}
                Some(Ok(Reply::Change(LiveGroupChangeReply::Refused(answer)))) => {
                    refused = Some(answer.into());
                }
                Some(Err(error)) => refused = Some(error),
                Some(Ok(_)) => refused = Some(StoreError::Internal),
            }
            false
        });
        match refused {
            // The link closes, or the store has ended the query and tells it with the next bundle.
            None | Some(StoreError::Closed | StoreError::NotFound) => Ok(()),
            Some(why) => Err(why),
        }
    }
}

impl fmt::Debug for Followed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.at {
            At::Wanted => f.write_str("Wanted"),
            At::Adding(_) => f.write_str("Adding"),
            At::Following(live) => write!(f, "Following({live})"),
        }
    }
}

impl fmt::Debug for LiveQueries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveQueries")
            .field("connected", &self.is_connected())
            .field("queries", &self.queries)
            .field("taking", &self.taking.is_some())
            .field("has_changes", &self.has_changes)
            .finish_non_exhaustive()
    }
}
