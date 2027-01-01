//! A store in another process. Messages go through two channels, and rows are in memory that both
//! processes share.
//!
//! The store can end at any time, for example after an error or for an update. Then the broker starts
//! another one, and this library connects again. An app only notices that something took longer.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fdb_query::types::Value;
use frt_ipc::{AppChannel, CallError, Error, HandleSet, RegionFd, RegionId, RegionMap, Socket};

use crate::backend::{Backend, ChangeBatch, Previewed, StoreError, Submitted};
use crate::bundle::{Batch, Version};
use crate::channels::{Channels, lock};
use crate::live::LiveQueries;
use crate::marks::Numbers;
use crate::message::proto::{database, live_group};
use crate::message::{self, VERSION, call_error};
use crate::query::QueryInfo;
use crate::stage::BUSY_PAUSES;
use crate::staging::TableInfo;

/// How often a call is sent before the app hears that the store has ended. A call that ends every
/// store must not go on forever.
const TRIES: usize = 3;
/// Nobody waits for more tries after this time.
const LONGEST_CONNECT: Duration = Duration::from_secs(10);

/// The descriptions of rows that the store can send ahead. Of the rows themselves, it sends as much
/// as fits into the regions of a channel.
const CREDIT: u32 = frt_ipc::MAX_MESSAGE_BYTES as u32;

/// Asks for a database. In an app, that is the broker.
pub trait Connector: Send + Sync {
    /// The app's ends of two new channels: for the database, and for its live queries. This may wait
    /// for a store that is starting.
    fn connect(&self) -> Result<[Socket; 2], NoStore>;
}

/// Why there is no connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoStore {
    /// The app has no right to this database, or has lost it.
    Denied,
    /// The store does not start now. It can work later.
    NotNow,
    /// There will be none anymore, because the app ends too.
    Over,
}

impl From<NoStore> for StoreError {
    fn from(why: NoStore) -> Self {
        match why {
            NoStore::Denied => Self::Denied,
            NoStore::NotNow | NoStore::Over => Self::Closed,
        }
    }
}

/// A database of a store in another process, for commands and for queries that run once. Its calls
/// wait, so they belong on another thread than that of the user interface.
///
/// If the store ends during a call, the call is sent to the next one. A batch of changes keeps its
/// number, by which the store knows whether it has saved it already.
pub struct Remote(Arc<Shared>);

impl Remote {
    /// Nothing is connected before the first call, or the first live query. A database has one group
    /// of [`LiveQueries`], so both are made together.
    ///
    /// `numbers` must be those with which the app was installed. `session` must be another number for
    /// each start of the app, usually a random one.
    pub fn new(
        channels: Arc<Channels>,
        connector: impl Connector + 'static,
        numbers: Numbers,
        session: u64,
    ) -> (Self, LiveQueries) {
        let shared = Arc::new(Shared {
            channels,
            connector: Box::new(connector),
            numbers,
            session,
            batches: AtomicU64::new(0),
            links: AtomicU64::new(0),
            link: Mutex::new(None),
            connecting: Mutex::new(()),
        });
        (Self(Arc::clone(&shared)), LiveQueries::new(shared))
    }
}

/// What commands and live queries have in common.
pub(crate) struct Shared {
    pub(crate) channels: Arc<Channels>,
    connector: Box<dyn Connector>,
    pub(crate) numbers: Numbers,
    session: u64,
    batches: AtomicU64,
    links: AtomicU64,
    link: Mutex<Option<Arc<Link>>>,
    /// Held by whoever connects. The others wait for the result.
    connecting: Mutex<()>,
}

impl Shared {
    /// The connection, if there is one now.
    pub(crate) fn current(&self) -> Option<Arc<Link>> {
        let mut link = lock(&self.link);
        if link.as_ref().is_some_and(|link| link.is_closed()) {
            *link = None;
        }
        link.clone()
    }

    /// The connection. If there is none, this makes one, which can take a while.
    pub(crate) fn link(&self) -> Result<Arc<Link>, NoStore> {
        if let Some(link) = self.current() {
            return Ok(link);
        }
        let _only_one = lock(&self.connecting);
        if let Some(link) = self.current() {
            return Ok(link);
        }
        let link = Arc::new(self.connect()?);
        *lock(&self.link) = Some(Arc::clone(&link));
        // Whoever follows queries can go on.
        self.channels.notify();
        Ok(link)
    }

    fn connect(&self) -> Result<Link, NoStore> {
        let start = Instant::now();
        for _ in 0..TRIES {
            let sockets = match self.connector.connect() {
                // The store has ended while it was starting. The broker starts another one.
                Err(NoStore::NotNow) if start.elapsed() < LONGEST_CONNECT => continue,
                sockets => sockets?,
            };
            let link = Link {
                number: self.links.fetch_add(1, Ordering::Relaxed) + 1,
                is_broken: AtomicBool::new(false),
                ends: sockets.map(|socket| End {
                    channel: self.channels.add(socket, VERSION),
                    regions: Mutex::default(),
                }),
            };
            // Afterwards, sending a call never waits.
            let greeted = |end: &End| end.channel.wait_handshake() == Ok(VERSION);
            if link.ends.iter().all(greeted) {
                return Ok(link);
            }
            // This store has ended already.
        }
        Err(NoStore::NotNow)
    }

    /// For calls that change nothing, so it does not matter how often they run.
    fn ask<T>(&self, call: impl Fn(&Link) -> Result<T, StoreError>) -> Result<T, StoreError> {
        for _ in 0..TRIES {
            let link = self.link()?;
            match call(&link) {
                Err(StoreError::Closed) => link.give_up(),
                result => return result,
            }
        }
        Err(StoreError::Closed)
    }

    fn query(
        &self,
        number: Option<usize>,
        params: Vec<Value>,
    ) -> Result<(Version, Vec<Batch>), StoreError> {
        let number = message::number(number)?;
        let params = message::to_values(params)?;
        self.ask(|link| link.query(number, params.clone()))
    }
}

/// Both channels to one run of a store.
pub(crate) struct Link {
    /// Counted from 1, and different for each link of a database.
    pub(crate) number: u64,
    /// The store has ended, or has sent something wrong.
    is_broken: AtomicBool,
    ends: [End; 2],
}

/// The app's end of a channel.
pub(crate) struct End {
    pub(crate) channel: AppChannel,
    /// The memory that the store has announced here. Rows that the app still has keep theirs, also
    /// after the end of the link.
    regions: Mutex<RegionMap>,
}

pub(crate) enum Event {
    Region(u32, RegionFd, u64),
    RegionGone(u32),
    Changed,
}

impl Link {
    fn database(&self) -> &End {
        &self.ends[0]
    }

    pub(crate) fn group(&self) -> &End {
        &self.ends[1]
    }

    /// Both channels belong together, so one is not enough.
    pub(crate) fn is_closed(&self) -> bool {
        self.is_broken.load(Ordering::Relaxed)
            || self.ends.iter().any(|end| end.channel.is_closed())
    }

    /// Give up this link, because the store does not do what it should. Another one may be better.
    pub(crate) fn fail(&self, what: &str) -> StoreError {
        eprintln!("the store has sent something wrong: {what}");
        self.give_up();
        StoreError::Closed
    }

    /// Never use this link again. After a call has failed, it can take a moment until the channel is
    /// closed as well, and the next try must not go to the same store.
    fn give_up(&self) {
        self.is_broken.store(true, Ordering::Relaxed);
        self.close();
    }

    fn close(&self) {
        self.ends.iter().for_each(|end| end.channel.close());
    }

    fn query(
        &self,
        number: u32,
        params: Vec<message::proto::Value>,
    ) -> Result<(Version, Vec<Batch>), StoreError> {
        let end = self.database();
        let calls = database::Client::new(end.channel.clone());
        let mut stream = calls.query(number, params, CREDIT).map_err(call_error)?;
        let (mut version, mut batches) = (0, Vec::new());
        while let Some(found) = stream.next_item().map_err(call_error)? {
            // At least what the item was long.
            stream.grant_credit(CREDIT).map_err(call_error)?;
            version = found.version;
            if found.id == 0 {
                continue;
            }
            let copy = || {
                let (regions, _) = end.read_events(|id, payload, handles| {
                    let event = database::Event::decode(VERSION, id, payload, handles);
                    Ok(match event.map_err(|err| format!("{err:?}"))? {
                        database::Event::Region { id, handle, size } => {
                            Event::Region(id, handle, size)
                        }
                        database::Event::RegionGone { id } => Event::RegionGone(id),
                    })
                })?;
                let rows = message::rows(&regions, found.batch)?;
                // The app can keep the result for as long as it likes, but the store has only a few
                // megabytes for all of them.
                rows.detached().map_err(|err| err.to_string())
            };
            let rows = copy().map_err(|what: String| self.fail(&what))?;
            calls.release(vec![found.id]).map_err(call_error)?;
            batches.push(rows.into());
        }
        Ok((Version(version), batches))
    }
}

impl Drop for Link {
    /// Otherwise the store would keep everything for an app that no longer listens.
    fn drop(&mut self) {
        self.close();
    }
}

impl End {
    /// Take in everything that the store has told. Also returns whether it has changed rows.
    ///
    /// The transport keeps the order, so whatever was sent before a reply is there with it.
    pub(crate) fn read_events(
        &self,
        decode: impl Fn(u16, &[u8], HandleSet) -> Result<Event, String>,
    ) -> Result<(std::sync::MutexGuard<'_, RegionMap>, bool), String> {
        let mut regions = lock(&self.regions);
        let mut has_changed = false;
        while let Some(event) = self.channel.try_recv_event() {
            match decode(event.event_id, &event.payload, event.handles)? {
                Event::Region(id, region, size) => {
                    let mapped = regions.insert_with_populate(RegionId(id), region, size, false);
                    mapped.map_err(|err| format!("a region is damaged: {err:?}"))?;
                }
                Event::RegionGone(id) => {
                    let known = regions.remove(RegionId(id));
                    known.ok_or("an unknown region is gone")?;
                }
                Event::Changed => has_changed = true,
            }
        }
        Ok((regions, has_changed))
    }

    pub(crate) fn read_group_events(
        &self,
    ) -> Result<(std::sync::MutexGuard<'_, RegionMap>, bool), String> {
        self.read_events(|id, payload, handles| {
            let event = live_group::Event::decode(VERSION, id, payload, handles);
            Ok(match event.map_err(|err| format!("{err:?}"))? {
                live_group::Event::Region { id, handle, size } => Event::Region(id, handle, size),
                live_group::Event::RegionGone { id } => Event::RegionGone(id),
                live_group::Event::Changed => Event::Changed,
            })
        })
    }
}

impl Backend for Remote {
    fn get(
        &self,
        table: &'static TableInfo,
        key: &[Value],
    ) -> Result<Option<Vec<Value>>, StoreError> {
        let shared = &self.0;
        let (number, columns) = (shared.numbers.row(table.name)).ok_or(StoreError::NotFound)?;
        let (_, batches) = shared.query(Some(number), key.to_vec())?;
        table.row(&columns, &batches)
    }

    fn query(
        &self,
        query: &QueryInfo,
        values: Vec<Value>,
    ) -> Result<(Version, Vec<Batch>), StoreError> {
        self.0.query(self.0.numbers.query(query), values)
    }

    fn submit(&self, batch: &ChangeBatch) -> Result<Submitted, StoreError> {
        let shared = &self.0;
        let steps = message::steps(&shared.numbers, batch)?;
        let number = shared.batches.fetch_add(1, Ordering::Relaxed) + 1;
        let mut is_sent = false;
        let mut pauses = BUSY_PAUSES.iter();
        let mut tries = 0;
        while tries < TRIES {
            let link = match shared.link() {
                Ok(link) => link,
                // If it was sent before, it may be saved. So the app must not hear that it was refused.
                Err(_) if is_sent => return Err(StoreError::Closed),
                Err(why) => return Err(why.into()),
            };
            let calls = database::Client::new(link.database().channel.clone());
            let reply = match calls.submit(shared.session, number, steps.clone()) {
                Ok(reply) => message::submitted(reply),
                // The time was over before the reply, but the same store may still be saving it.
                Err(CallError::Service(Error::Timeout)) => {
                    (is_sent, tries) = (true, tries + 1);
                    continue;
                }
                Err(error) => Err(call_error(error)),
            };
            match reply {
                Err(StoreError::Closed) => {
                    (is_sent, tries) = (true, tries + 1);
                    link.give_up();
                }
                // The store says this before it looks whether it knows the batch. Whoever gets this
                // answer asks again with a new number, and would save the same twice.
                Err(StoreError::Busy) if is_sent => match pauses.next() {
                    Some(pause) => thread::sleep(*pause),
                    None => break,
                },
                // Another refusal says nothing about the first time either.
                Err(_) if is_sent => break,
                result => return result,
            }
        }
        Err(StoreError::Closed)
    }

    fn preview(&self, batch: &ChangeBatch) -> Result<Previewed, StoreError> {
        let steps = message::steps(&self.0.numbers, batch)?;
        self.0.ask(|link| {
            let calls = database::Client::new(link.database().channel.clone());
            message::previewed(calls.preview(steps.clone()).map_err(call_error)?)
        })
    }
}

impl fmt::Debug for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Remote")
    }
}
