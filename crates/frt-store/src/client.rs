//! The other end of the channels, as simple as possible, for tests and measurements.
//!
//! Rows are read where the store has written them. Whoever gets a batch releases its number once it
//! no longer looks at it.

use std::sync::{Arc, Mutex, MutexGuard};

use arrow_array::Int64Array;
use arrow_schema::{Field, Schema};
use fdb::ExecBatch;
use frt_ipc::{
    AppChannel, AppLoop, AppStream, BatchDesc, BatchId, CallError, ChannelId, ChannelMode,
    ChannelPair, HandleSet, IncomingCall, RegionFd, RegionId, RegionMap, ServiceConfig,
    ServiceContext, ServiceHandler, ServiceLoop, Socket, TypedStream, data_type_of,
    unpack_record_batch,
};
use frt_sync::tx_fdb::row_from_fdb;
use frt_sync::value::{Row, Value};

use crate::answer::Answer;
use crate::app::App;
use crate::batch::{ChangeBatch, Previewed, Submitted};
use crate::bundle::{Bundle, Change, LiveId, Part};
use crate::message;
use crate::proto::{self, LiveGroupAddReply, LiveGroupChangeReply, PartKind, QueryRows};
use crate::proto::{database, live_group};
use crate::serve::{Channels, VERSION};

/// The descriptions that the store can send ahead. Of the rows themselves, it sends as much as fits
/// into the regions of a channel.
const CREDIT: u32 = frt_ipc::MAX_MESSAGE_BYTES as u32;

fn answer(err: CallError) -> Answer {
    match err {
        CallError::Service(err) => err.into(),
        CallError::NotSupported | CallError::Cancelled => Answer::Internal,
    }
}

fn wrong<E: std::fmt::Debug>(err: E) -> Answer {
    eprintln!("the store has sent something wrong: {err:?}");
    Answer::Internal
}

/// Rows in a region.
#[derive(Debug, Clone)]
pub struct Received {
    pub id: BatchId,
    pub batch: ExecBatch,
}

/// One end of a channel, with the regions that the store has announced there.
struct Channel {
    events: AppChannel,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    regions: RegionMap,
    /// How often the store has told that there is something to take.
    told: usize,
    /// How many messages the last bundle had.
    messages: usize,
}

enum Event {
    Region(u32, RegionFd, u64),
    Gone(u32),
    Changed,
}

impl Channel {
    fn new(events: AppChannel) -> Self {
        Self {
            events,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// The transport keeps the order, so everything that was sent before an answer is there with it.
    fn read_events(
        &self,
        decode: impl Fn(u16, &[u8], HandleSet) -> Result<Event, Answer>,
    ) -> Result<MutexGuard<'_, State>, Answer> {
        let mut state = self.state();
        while let Some(event) = self.events.try_recv_event() {
            match decode(event.event_id, &event.payload, event.handles)? {
                Event::Region(id, region, size) => {
                    let id = RegionId(id);
                    let mapped = (state.regions).insert_with_populate(id, region, size, false);
                    mapped.map_err(wrong)?;
                }
                Event::Gone(id) => {
                    let known = state.regions.remove(RegionId(id));
                    known.ok_or_else(|| wrong("an unknown region is gone"))?;
                }
                Event::Changed => state.told += 1,
            }
        }
        Ok(state)
    }
}

fn database_event(id: u16, payload: &[u8], handles: HandleSet) -> Result<Event, Answer> {
    let event = database::Event::decode(VERSION, id, payload, handles);
    Ok(match event.map_err(wrong)? {
        database::Event::Region { id, handle, size } => Event::Region(id, handle, size),
        database::Event::RegionGone { id } => Event::Gone(id),
    })
}

fn group_event(id: u16, payload: &[u8], handles: HandleSet) -> Result<Event, Answer> {
    let event = live_group::Event::decode(VERSION, id, payload, handles);
    Ok(match event.map_err(wrong)? {
        live_group::Event::Region { id, handle, size } => Event::Region(id, handle, size),
        live_group::Event::RegionGone { id } => Event::Gone(id),
        live_group::Event::Changed => Event::Changed,
    })
}

/// `None` if there are no rows.
fn receive(
    regions: &RegionMap,
    id: u64,
    desc: proto::BatchDesc,
) -> Result<Option<Received>, Answer> {
    if id == 0 {
        return Ok(None);
    }
    let desc = BatchDesc::from(desc);
    let fields = desc.columns.iter().enumerate().map(|(no, column)| {
        let ty = data_type_of(column.kind).ok_or_else(|| wrong("an unknown type"))?;
        Ok(Field::new(format!("column_{no}"), ty, true))
    });
    let schema = Schema::new(fields.collect::<Result<Vec<_>, Answer>>()?);
    let found = unpack_record_batch(regions, Arc::new(schema), &desc).map_err(wrong)?;
    let batch = match found.weights {
        Some(weights) => ExecBatch::with_weights(found.batch, Int64Array::new(weights, None)),
        None => Ok(ExecBatch::new(found.batch)),
    };
    Ok(Some(Received {
        id: BatchId(id),
        batch: batch.map_err(wrong)?,
    }))
}

/// Serves apps in this process.
pub struct Host {
    service: ServiceLoop,
    channels: Arc<Mutex<Channels>>,
}

struct Serving(Arc<Mutex<Channels>>);

impl Serving {
    fn channels(&self) -> MutexGuard<'_, Channels> {
        self.0.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl ServiceHandler for Serving {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        self.channels().on_call(channel, call, ctx);
    }

    fn on_cancel(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        self.channels().on_cancel(channel, call, ctx);
    }

    fn on_credit(
        &mut self,
        channel: ChannelId,
        call: u32,
        bytes: u32,
        _: i64,
        _: &mut ServiceContext<'_>,
    ) {
        self.channels().on_credit(channel, call, bytes);
    }

    fn on_timeout(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        self.channels().on_timeout(channel, call, ctx);
    }

    fn on_unsent(&mut self, channel: ChannelId, payload: Vec<u8>, _: &mut ServiceContext<'_>) {
        self.channels().on_unsent(channel, &payload);
    }

    fn on_closed(&mut self, channel: ChannelId, ctx: &mut ServiceContext<'_>) {
        self.channels().on_closed(channel, ctx);
    }
}

impl Host {
    pub fn start() -> std::io::Result<Self> {
        let channels = Arc::default();
        let serving = Serving(Arc::clone(&channels));
        let service = ServiceLoop::spawn(ServiceConfig::new(VERSION), serving)?;
        Ok(Self { service, channels })
    }

    /// The ends of the app, for its database and its live queries.
    pub fn sockets(&self, app: &Arc<App>) -> std::io::Result<[Socket; 2]> {
        let (database, for_queries) = ChannelPair::service_to_app()?;
        let (group, for_group) = ChannelPair::service_to_app()?;
        // Nothing is served before both are known.
        let mut channels = self.channels.lock().unwrap_or_else(|err| err.into_inner());
        let [database, group] = [database, group]
            .map(|socket| (self.service).add_channel(socket, ChannelMode::ServiceToApp));
        channels.add(app, 1, database, group);
        Ok([for_queries, for_group])
    }

    #[cfg(test)]
    pub(crate) fn given_up(&self, app: crate::grant::AppId) -> usize {
        self.channels.lock().unwrap().given_up(app)
    }

    /// How many channels are open.
    pub fn count(&self) -> usize {
        self.service.open_channel_count()
    }
}

/// The app's end of both channels.
pub fn connect(driver: &AppLoop, sockets: [Socket; 2]) -> (Connection, LiveGroup) {
    let [database, group] =
        sockets.map(|socket| driver.add_channel(socket, VERSION, ChannelMode::AppToService));
    (Connection::new(database), LiveGroup::new(group))
}

fn numbers(batches: &[BatchId]) -> Vec<u64> {
    batches.iter().map(|batch| batch.0).collect()
}

/// A connection to a database.
pub struct Connection {
    calls: database::Client<AppChannel>,
    channel: Channel,
}

impl Connection {
    pub fn new(channel: AppChannel) -> Self {
        Self {
            calls: database::Client::new(channel.clone()),
            channel: Channel::new(channel),
        }
    }

    /// Nothing more comes while the app holds too many batches of its queries.
    pub fn query(&self, number: usize, params: &[Value]) -> Result<Rows<'_>, Answer> {
        let params = message::to_values(params.to_vec());
        let stream = self.calls.query(number as u32, params, CREDIT);
        Ok(Rows {
            database: self,
            stream: stream.map_err(answer)?,
            version: None,
        })
    }

    /// The version and all rows of a query, copied, so that nothing has to be released.
    pub fn all(&self, number: usize, params: &[Value]) -> Result<(u64, Vec<Row>), Answer> {
        let mut found = self.query(number, params)?;
        let mut all = Vec::new();
        while let Some(received) = found.next_batch()? {
            let mut rows = Vec::new();
            received.batch.append_rows(&mut rows).map_err(wrong)?;
            for row in rows {
                all.push(row_from_fdb(row).map_err(wrong)?);
            }
            self.release(&[received.id])?;
        }
        Ok((found.version().unwrap_or(0), all))
    }

    pub fn release(&self, batches: &[BatchId]) -> Result<(), Answer> {
        self.calls.release(numbers(batches)).map_err(answer)
    }

    pub fn submit(
        &self,
        session: u64,
        number: u64,
        batch: ChangeBatch,
    ) -> Result<Submitted, Answer> {
        let reply = (self.calls).submit(session, number, message::to_steps(batch));
        message::from_submitted(reply.map_err(answer)?)
    }

    pub fn preview(&self, batch: ChangeBatch) -> Result<Previewed, Answer> {
        let reply = self.calls.preview(message::to_steps(batch));
        message::from_previewed(reply.map_err(answer)?)
    }

    /// How many regions the store has announced that are not gone yet.
    pub fn regions(&self) -> usize {
        self.channel.state().regions.len()
    }

    pub fn close(&self) {
        self.channel.events.close();
    }

    /// Wait until the store has closed the channel.
    pub fn wait_closed(&self) {
        while self.channel.events.recv_event().is_some() {}
    }
}

/// The rows of a query.
pub struct Rows<'a> {
    database: &'a Connection,
    stream: TypedStream<AppStream, QueryRows>,
    version: Option<u64>,
}

impl Rows<'_> {
    pub fn next_batch(&mut self) -> Result<Option<Received>, Answer> {
        while let Some(rows) = self.stream.next_item().map_err(answer)? {
            // At least what the item was long.
            (self.stream.grant_credit(CREDIT)).map_err(answer)?;
            self.version = Some(rows.version);
            let state = self.database.channel.read_events(database_event)?;
            if let Some(received) = receive(&state.regions, rows.id, rows.batch)? {
                return Ok(Some(received));
            }
        }
        Ok(None)
    }

    /// Known with the first batch, or after the end.
    pub fn version(&self) -> Option<u64> {
        self.version
    }

    pub fn cancel(mut self) -> Result<(), Answer> {
        self.stream.cancel().map_err(answer)
    }
}

/// The live queries of an app, see [`Group`](crate::live::Group).
pub struct LiveGroup {
    calls: live_group::Client<AppChannel>,
    channel: Channel,
}

impl LiveGroup {
    pub fn new(channel: AppChannel) -> Self {
        Self {
            calls: live_group::Client::new(channel.clone()),
            channel: Channel::new(channel),
        }
    }

    pub fn add(&self, number: usize, params: &[Value]) -> Result<LiveId, Answer> {
        let params = message::to_values(params.to_vec());
        match self.calls.add(number as u32, params).map_err(answer)? {
            LiveGroupAddReply::Added { live } => Ok(LiveId(live)),
            LiveGroupAddReply::Refused(answer) => Err(answer.into()),
        }
    }

    pub fn change(&self, live: LiveId, params: &[Value]) -> Result<(), Answer> {
        let params = message::to_values(params.to_vec());
        match self.calls.change(live.0, params).map_err(answer)? {
            LiveGroupChangeReply::Ok => Ok(()),
            LiveGroupChangeReply::Refused(answer) => Err(answer.into()),
        }
    }

    pub fn remove(&self, live: LiveId) -> Result<(), Answer> {
        self.calls.remove(live.0).map_err(answer)
    }

    /// The whole bundle, also if it comes in several messages.
    pub fn take(&self, released: &[BatchId]) -> Result<Bundle<Received>, Answer> {
        let mut released = numbers(released);
        let mut messages = 0;
        let mut parts: Vec<Part<Received>> = Vec::new();
        loop {
            let taken = self.calls.take(std::mem::take(&mut released));
            let bundle = taken.map_err(answer)?;
            let mut state = self.channel.read_events(group_event)?;
            messages += 1;
            state.messages = messages;
            for part in bundle.parts {
                let live = LiveId(part.live);
                let rows = receive(&state.regions, part.id, part.batch)?;
                let change = match (part.kind, rows) {
                    (PartKind::Snapshot, rows) => Change::Snapshot(rows.into_iter().collect()),
                    (PartKind::Delta, Some(rows)) => Change::Delta(rows),
                    (PartKind::Ended(answer), None) => Change::Ended(answer.into()),
                    (PartKind::More, Some(rows)) => match parts.last_mut() {
                        Some(Part {
                            live: last,
                            change: Change::Snapshot(first),
                        }) if *last == live => {
                            first.push(rows);
                            continue;
                        }
                        _ => return Err(wrong("the rest of an unknown snapshot")),
                    },
                    _ => return Err(wrong("a part without rows, or with too many")),
                };
                parts.push(Part { live, change });
            }
            if !bundle.more {
                let version = bundle.version;
                return Ok(Bundle { version, parts });
            }
        }
    }

    /// How often the store has told that there is something to take.
    pub fn told(&self) -> usize {
        let state = self.channel.read_events(group_event);
        state.map_or(0, |state| state.told)
    }

    /// How many messages the last bundle had.
    pub fn messages(&self) -> usize {
        self.channel.state().messages
    }

    /// How many regions the store has announced that are not gone yet.
    pub fn regions(&self) -> usize {
        self.channel.state().regions.len()
    }

    pub fn close(&self) {
        self.channel.events.close();
    }
}
