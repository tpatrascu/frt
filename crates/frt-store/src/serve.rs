//! The channels of the apps.
//!
//! One thread serves all channels and never waits. Whoever has an answer sends it: the thread that
//! writes, the one that follows changes, or one of those for queries. The host of the store owns the
//! loop, because it has other channels too, and passes on here what belongs to apps.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use frt_ipc::{
    BatchId, ChannelId, EncodeError, Encoder, GivenUp, HandleSet, IncomingCall, MAX_PAYLOAD_BYTES,
    ServiceContext, ServiceHandle,
};

use crate::answer::Answer;
use crate::app::App;
use crate::bundle::{Bundle, Change, LiveId};
use crate::grant::AppId;
use crate::live::Group;
use crate::message::{self, NO_ROWS, credit_of};
use crate::proto::live_group::{Call as LiveCall, Event as LiveEvent, Reply as LiveReply};
use crate::proto::{self, LiveGroupAddReply, LiveGroupChangeReply, PartKind, QueryRows, database};
use crate::proto::{DatabaseSubmitReply, database::Call as DatabaseCall};
use crate::reader::{Found, Refused, Sink, StreamHandle};
use crate::regions::{MAX_LIVE_BYTES, MAX_QUERY_BYTES, News, NoRoom, Place, Regions, Stored};

/// Both interfaces have only this one.
pub const VERSION: u16 = 1;
/// What a bundle needs besides its parts.
const BUNDLE_BYTES: usize = 64;
/// The calls that a channel can have open.
const MAX_CALLS: usize = frt_ipc::MAX_OPEN_CALLS;

/// The databases that an app can have open. Each has room for the rows of queries, and a store that
/// runs out of memory ends for all apps.
const MAX_CHANNELS: usize = 4;

/// The rest of a bundle that did not fit into one message.
type Rest = Arc<Mutex<VecDeque<Vec<u8>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// The channels of all apps that are connected to a store.
#[derive(Default)]
pub struct Channels {
    databases: HashMap<ChannelId, DatabaseChannel>,
    groups: HashMap<ChannelId, GroupChannel>,
    /// The newest run of each app, and the regions that it may still have.
    runs: HashMap<AppId, (u64, Arc<GivenUp>)>,
}

struct DatabaseChannel {
    app: Arc<App>,
    /// The channel for live queries that belongs to it.
    group: ChannelId,
    regions: Arc<Regions>,
    /// Queries on their way, by the number of the call.
    streams: HashMap<u32, StreamHandle>,
}

struct GroupChannel {
    app: Arc<App>,
    given_up: Arc<GivenUp>,
    /// Not there before the first call.
    open: Option<OpenGroup>,
}

struct OpenGroup {
    group: Group,
    regions: Arc<Regions>,
    rest: Rest,
    /// The last call that asked for a new bundle.
    take: Option<u32>,
}

/// Answers one call, from any thread.
#[derive(Clone)]
struct Caller {
    handle: ServiceHandle,
    channel: ChannelId,
    call: u32,
}

impl Caller {
    fn reply(&self, encoded: Result<(u16, Vec<u8>, HandleSet), EncodeError>) {
        match encoded {
            Ok((_, payload, handles)) => {
                (self.handle).reply_final(self.channel, self.call, payload, handles);
            }
            Err(_) => self.fail(Answer::TooLarge),
        }
    }

    /// `Closed` means that the store itself does not know. Then the channel ends as well, so that the
    /// app asks the broker for the next store.
    fn fail(&self, answer: Answer) {
        match answer {
            Answer::Closed => self.handle.close_channel(self.channel),
            answer => (self.handle).reply_error(self.channel, self.call, answer.into()),
        }
    }
}

impl Channels {
    /// Whether the app can have one more.
    pub fn has_room(&self, app: AppId) -> bool {
        self.of_app(app).len() < MAX_CHANNELS
    }

    /// Serve an app on two channels of the loop. The second one is closed with the first. `run` is
    /// another number after all processes of the app have ended, and with them everything that they
    /// could still have from the store.
    pub fn add(&mut self, app: &Arc<App>, run: u64, database: ChannelId, group: ChannelId) {
        let newest = (self.runs.entry(app.id())).or_insert_with(|| (run, Arc::default()));
        if newest.0 != run {
            *newest = (run, Arc::default());
        }
        let given_up = Arc::clone(&newest.1);
        self.databases.insert(
            database,
            DatabaseChannel {
                app: Arc::clone(app),
                group,
                regions: Regions::new(MAX_QUERY_BYTES, &given_up),
                streams: HashMap::new(),
            },
        );
        let app = Arc::clone(app);
        let channel = GroupChannel {
            app,
            given_up,
            open: None,
        };
        self.groups.insert(group, channel);
    }

    /// Whether this is a channel of an app.
    pub fn has(&self, channel: ChannelId) -> bool {
        self.databases.contains_key(&channel) || self.groups.contains_key(&channel)
    }

    /// The bytes that the newest run of the app may still have, although it has released them.
    #[cfg(test)]
    pub(crate) fn given_up(&self, app: AppId) -> usize {
        self.runs
            .get(&app)
            .map_or(0, |(_, given_up)| given_up.bytes())
    }

    /// The channels for the database of an app.
    pub fn of_app(&self, app: AppId) -> Vec<ChannelId> {
        let channels = self.databases.iter();
        let channels = channels.filter(|(_, database)| database.app.id() == app);
        channels.map(|(channel, _)| *channel).collect()
    }

    /// End everything that belongs to a channel. The host learns it from [`Self::on_closed`] too,
    /// but only later.
    pub fn close(&mut self, channel: ChannelId, ctx: &mut ServiceContext<'_>) {
        ctx.close_channel(channel);
        self.on_closed(channel, ctx);
    }

    pub fn on_closed(&mut self, channel: ChannelId, ctx: &mut ServiceContext<'_>) {
        self.groups.remove(&channel);
        if let Some(database) = self.databases.remove(&channel) {
            ctx.close_channel(database.group);
            self.groups.remove(&database.group);
        }
    }

    /// The channel must be one of these.
    pub fn on_call(
        &mut self,
        channel: ChannelId,
        call: IncomingCall,
        ctx: &mut ServiceContext<'_>,
    ) {
        let caller = Caller {
            handle: ctx.handle(),
            channel,
            call: call.call_id,
        };
        if let Some(database) = self.databases.get_mut(&channel) {
            database.on_call(call, caller);
        } else if let Some(group) = self.groups.get_mut(&channel) {
            group.on_call(call, caller);
        }
    }

    pub fn on_credit(&mut self, channel: ChannelId, call: u32, bytes: u32) {
        let database = self.databases.get(&channel);
        if let Some(stream) = database.and_then(|database| database.streams.get(&call)) {
            stream.allow(bytes.into());
        }
    }

    pub fn on_cancel(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        let _ = ctx.reply_cancelled(channel, call);
        self.is_over(channel, call, ctx);
    }

    pub fn on_timeout(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        self.is_over(channel, call, ctx);
    }

    /// Nobody waits for the answer to this call anymore.
    fn is_over(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        if let Some(database) = self.databases.get_mut(&channel) {
            database.streams.remove(&call);
        }
        // A bundle would be lost, and the app would never have the right rows again.
        let open = (self.groups.get(&channel)).and_then(|group| group.open.as_ref());
        if open.is_some_and(|open| open.take == Some(call)) {
            self.close(channel, ctx);
        }
    }

    /// An item could not be sent, so the app cannot release its batch.
    pub fn on_unsent(&mut self, channel: ChannelId, payload: &[u8]) {
        let Some(database) = self.databases.get(&channel) else {
            return;
        };
        let method = database::METHOD_QUERY;
        let item = database::StreamItem::decode(VERSION, method, payload, HandleSet::new());
        if let Ok(database::StreamItem::Query(rows)) = item {
            database.release(&[BatchId(rows.id)]);
        }
    }
}

impl DatabaseChannel {
    fn release(&self, batches: &[BatchId]) {
        self.regions.release(batches);
        self.streams.values().for_each(StreamHandle::released);
    }

    fn on_call(&mut self, call: IncomingCall, caller: Caller) {
        let credit = call.initial_credit;
        let decoded = DatabaseCall::decode(VERSION, call.method, &call.payload, call.handles);
        match decoded {
            Err(_) => caller.fail(Answer::Invalid),
            Ok(DatabaseCall::Query { query, params }) => {
                self.query(query, params, credit, caller);
            }
            Ok(DatabaseCall::Release { batches }) => {
                let batches: Vec<_> = batches.into_iter().map(BatchId).collect();
                self.release(&batches);
                caller.reply(database::Reply::Release.encode(VERSION));
            }
            Ok(DatabaseCall::Submit {
                session,
                number,
                steps,
            }) => {
                let later = caller.clone();
                let tell = move |result| submitted(&later, result);
                let batch = message::batch(steps);
                let result = (self.app).submit_with(session, number, batch, Box::new(tell));
                if let Err(answer) = result {
                    submitted(&caller, Err(answer));
                }
            }
            Ok(DatabaseCall::Preview { steps }) => {
                let later = caller.clone();
                let tell = move |result| previewed(&later, result);
                let result = (self.app).preview_with(message::batch(steps), Box::new(tell));
                if let Err(answer) = result {
                    previewed(&caller, Err(answer));
                }
            }
        }
    }

    fn query(&mut self, query: u32, params: Vec<proto::Value>, credit: u32, caller: Caller) {
        // There is always something to send.
        if credit == 0 {
            caller.fail(Answer::Invalid);
            return;
        }
        if self.streams.len() >= MAX_CALLS {
            self.streams.retain(|_, stream| !stream.is_over());
        }
        let sink = QuerySink {
            app: Arc::clone(&self.app),
            caller: caller.clone(),
            regions: Arc::clone(&self.regions),
            sent: false,
        };
        let params = message::values(params);
        let sink = Box::new(sink);
        match (self.app).stream(query as usize, &params, credit.into(), sink) {
            Ok(stream) => {
                self.streams.insert(caller.call, stream);
            }
            Err(answer) => caller.fail(answer),
        }
    }
}

fn submitted(caller: &Caller, result: Result<crate::batch::Submitted, Answer>) {
    if let Err(Answer::Closed) = result {
        caller.fail(Answer::Closed);
        return;
    }
    let mut reply = message::submitted(result);
    let mut encoded = database::Reply::Submit(reply.clone()).encode(VERSION);
    if encoded.is_err()
        && let DatabaseSubmitReply::Conflict(conflict) = &mut reply
    {
        conflict.rows.clear();
        encoded = database::Reply::Submit(reply).encode(VERSION);
    }
    caller.reply(encoded);
}

fn previewed(caller: &Caller, result: Result<crate::batch::Previewed, Answer>) {
    if let Err(Answer::Closed) = result {
        caller.fail(Answer::Closed);
        return;
    }
    caller.reply(database::Reply::Preview(message::previewed(result)).encode(VERSION));
}

/// Sends the rows of a query.
struct QuerySink {
    app: Arc<App>,
    caller: Caller,
    regions: Arc<Regions>,
    sent: bool,
}

impl QuerySink {
    fn send(&mut self, rows: QueryRows) -> Result<u64, Answer> {
        let id = BatchId(rows.id);
        let item = database::StreamItem::Query(rows).encode(VERSION);
        let Ok((_, payload, handles)) = item else {
            self.regions.release(&[id]);
            return Err(Answer::TooLarge);
        };
        self.sent = true;
        let credit = credit_of(&payload);
        let Caller {
            handle,
            channel,
            call,
        } = &self.caller;
        handle.send_stream_item(*channel, *call, payload, handles);
        Ok(credit)
    }
}

impl Sink for QuerySink {
    fn rows(&mut self, found: Found) -> Result<u64, Refused> {
        let packed = {
            let app = self.app.inner();
            let all_rights = app.own.keep_rights();
            match all_rights.get(&app.id) {
                Some(now) if Arc::ptr_eq(now, &found.rights) => {
                    (self.regions).pack(None, &found.batch, now, MAX_QUERY_BYTES)
                }
                _ => Err(NoRoom::Outdated),
            }
        };
        let packed = match packed {
            Ok(packed) => packed,
            Err(NoRoom::Full) => return Err(Refused::Full(Box::new(found))),
            // The app can ask again. If it has lost a right that the query needs, it learns that then.
            Err(NoRoom::Outdated) => return Err(Refused::Failed(Answer::Busy)),
            Err(NoRoom::TooLarge) => return Err(Refused::Failed(Answer::TooLarge)),
            Err(NoRoom::Failed(reason)) => {
                self.app.inner().write_text(&reason);
                return Err(Refused::Failed(Answer::Internal));
            }
        };
        let (id, batch) = packed.give(0);
        let Caller {
            handle, channel, ..
        } = &self.caller;
        announce(&self.regions, handle, *channel, |news| match news {
            News::Region(region) => database::Event::Region {
                id: region.id.0,
                handle: region.fd,
                size: region.size,
            }
            .encode(VERSION),
            News::Gone(id) => database::Event::RegionGone { id: id.0 }.encode(VERSION),
        });
        self.send(QueryRows {
            version: found.version,
            id: id.0,
            batch: batch.into(),
        })
        .map_err(Refused::Failed)
    }

    fn end(&mut self, version: Option<u64>, result: Result<(), Answer>) {
        let nothing = QueryRows {
            version: version.unwrap_or(0),
            id: 0,
            batch: NO_ROWS,
        };
        let result = result.and_then(|()| match self.sent {
            true => Ok(0),
            false => self.send(nothing),
        });
        match result {
            Ok(_) => {
                let (channel, call) = (self.caller.channel, self.caller.call);
                (self.caller.handle).reply_final(channel, call, Vec::new(), HandleSet::new());
            }
            Err(answer) => self.caller.fail(answer),
        }
    }
}

/// Send news of regions before anybody else can send a batch in them.
fn announce(
    regions: &Regions,
    handle: &ServiceHandle,
    channel: ChannelId,
    encode: impl Fn(News) -> Result<(u16, Vec<u8>, HandleSet), EncodeError>,
) {
    regions.announce(|news| {
        if let Ok((event, payload, handles)) = encode(news) {
            handle.send_event(channel, event, payload, handles, false);
        }
    });
}

impl GroupChannel {
    fn on_call(&mut self, call: IncomingCall, caller: Caller) {
        let decoded = LiveCall::decode(VERSION, call.method, &call.payload, call.handles);
        let Ok(call) = decoded else {
            caller.fail(Answer::Invalid);
            return;
        };
        let reply = match call {
            LiveCall::Add { query, params } => {
                let added = self.open(&caller).and_then(|open| {
                    let live = (open.group).add(query as usize, &message::values(params))?;
                    Ok(LiveGroupAddReply::Added { live: live.0 })
                });
                LiveReply::Add(match added {
                    Err(Answer::Closed) => return caller.fail(Answer::Closed),
                    Err(answer) => LiveGroupAddReply::Refused(answer.into()),
                    Ok(reply) => reply,
                })
            }
            LiveCall::Change { live, params } => {
                let changed = (self.open(&caller))
                    .and_then(|open| (open.group).change(LiveId(live), &message::values(params)));
                LiveReply::Change(match changed {
                    Err(Answer::Closed) => return caller.fail(Answer::Closed),
                    Err(answer) => LiveGroupChangeReply::Refused(answer.into()),
                    Ok(()) => LiveGroupChangeReply::Ok,
                })
            }
            LiveCall::Remove { live } => {
                if let Some(open) = &self.open {
                    open.group.remove(LiveId(live));
                }
                LiveReply::Remove
            }
            LiveCall::Take { released } => {
                let released = released.into_iter().map(BatchId).collect();
                match self.open(&caller) {
                    Ok(open) => open.take(released, caller),
                    Err(answer) => caller.fail(answer),
                }
                return;
            }
        };
        caller.reply(reply.encode(VERSION));
    }

    /// The group of this channel. `Busy` while another channel of the app has one.
    fn open(&mut self, caller: &Caller) -> Result<&mut OpenGroup, Answer> {
        if self.open.is_none() {
            let (handle, channel) = (caller.handle.clone(), caller.channel);
            let changed = move || {
                if let Ok((event, payload, handles)) = LiveEvent::Changed.encode(VERSION) {
                    handle.send_event(channel, event, payload, handles, false);
                }
            };
            let regions = Regions::new(MAX_LIVE_BYTES, &self.given_up);
            let place = Place::Regions(Arc::clone(&regions));
            let group = self.app.open_group_in(place, Box::new(changed))?;
            self.open = Some(OpenGroup {
                group,
                regions,
                rest: Rest::default(),
                take: None,
            });
        }
        self.open.as_mut().ok_or(Answer::Internal)
    }
}

impl OpenGroup {
    fn take(&mut self, released: Vec<BatchId>, caller: Caller) {
        // The rows of the rest are in regions of the app since the first part, so it does not matter
        // whether the rights have changed since then.
        let rest = lock(&self.rest).pop_front();
        if let Some(message) = rest {
            self.group.release(released);
            (caller.handle).reply_final(caller.channel, caller.call, message, HandleSet::new());
            return;
        }
        self.take = Some(caller.call);
        let regions = Arc::clone(&self.regions);
        let rest = Arc::clone(&self.rest);
        let taker = move |bundle: Result<Bundle<Stored>, Answer>| match bundle {
            Ok(bundle) => send_bundle(bundle, &regions, &rest, &caller),
            Err(answer) => caller.fail(answer),
        };
        self.group.take_stored(released, Box::new(taker));
    }
}

/// Called while the rights cannot change, so nothing here may wait.
fn send_bundle(bundle: Bundle<Stored>, regions: &Regions, rest: &Rest, caller: &Caller) {
    let version = bundle.version;
    let messages = messages(parts_of(bundle), version);
    let mut messages = messages.unwrap_or_default().into_iter();
    let Some(first) = messages.next() else {
        // The app will never get these rows, so it must begin again.
        caller.fail(Answer::Closed);
        return;
    };
    let Caller {
        handle,
        channel,
        call,
    } = caller;
    announce(regions, handle, *channel, |news| match news {
        News::Region(region) => LiveEvent::Region {
            id: region.id.0,
            handle: region.fd,
            size: region.size,
        }
        .encode(VERSION),
        News::Gone(id) => LiveEvent::RegionGone { id: id.0 }.encode(VERSION),
    });
    lock(rest).extend(messages);
    handle.reply_final(*channel, *call, first, HandleSet::new());
}

/// The parts as an app gets them, one for each batch.
fn parts_of(bundle: Bundle<Stored>) -> Vec<proto::Part> {
    let mut parts = Vec::new();
    for part in bundle.parts {
        let live = part.live.0;
        let mut add = |kind, rows| {
            let (id, batch) = match rows {
                Some(Stored::Region(packed)) => {
                    let (id, batch) = packed.give(live);
                    (id.0, batch.into())
                }
                // The place of this group are its regions.
                Some(Stored::Memory(_)) | None => (0, NO_ROWS),
            };
            parts.push(proto::Part {
                live,
                kind,
                id,
                batch,
            });
        };
        match part.change {
            Change::Snapshot(rows) => {
                let mut rows = rows.into_iter();
                add(PartKind::Snapshot, rows.next());
                rows.for_each(|rows| add(PartKind::More, Some(rows)));
            }
            Change::Delta(rows) => add(PartKind::Delta, Some(rows)),
            Change::Ended(answer) => add(PartKind::Ended(answer.into()), None),
        }
    }
    parts
}

/// As few messages as possible, at least one.
fn messages(parts: Vec<proto::Part>, version: u64) -> Result<Vec<Vec<u8>>, EncodeError> {
    let size = |part: &proto::Part| {
        let mut encoder = Encoder::new();
        // Regions take no batch that is too large for a message.
        let _ = part.encode_for(VERSION, &mut encoder);
        encoder.bytes().len()
    };
    let mut bundles = vec![Vec::new()];
    let mut bytes = BUNDLE_BYTES;
    for part in parts {
        let size = size(&part);
        bytes += size;
        if bytes > MAX_PAYLOAD_BYTES {
            bundles.push(Vec::new());
            bytes = BUNDLE_BYTES + size;
        }
        bundles.last_mut().expect("never empty").push(part);
    }
    let count = bundles.len();
    let messages = bundles.into_iter().enumerate().map(|(no, parts)| {
        let reply = LiveReply::Take(proto::Bundle {
            version,
            parts,
            more: no + 1 < count,
        });
        reply.encode(VERSION).map(|(_, payload, _)| payload)
    });
    messages.collect()
}
