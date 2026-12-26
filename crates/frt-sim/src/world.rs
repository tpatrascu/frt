//! Random runs of two to five devices that change something, meet, lose messages and crash.
//!
//! Everything runs in one thread and depends only on the seed. A run is first made up in memory. This
//! gives a [`Script`], which no longer needs the random numbers. With fdb, the script runs once
//! more in both databases side by side, and every message must be the same.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash as _, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use frt_sync::apply::Outcome;
use frt_sync::change::Change;
use frt_sync::crypto::{DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret};
use frt_sync::errors::{Error, Stop};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, LogPayload, Role};
use frt_sync::hash::{LtHash16, after_entry};
use frt_sync::identity::DeviceCert;
use frt_sync::message::{Message, WireMessage};
use frt_sync::ordered::{Member, OrderSigRecord, decode_order_sig};
use frt_sync::schema::Schema;
use frt_sync::tx::{Hash, Limit, LogEntry, Meta, OutboxState, RowChange};
use frt_sync::tx_mem::MemTx;

use crate::device::{Content, apply, expect, other_space};
use crate::files::{Call, FdbFiles, Files, MemFiles, Moment, SPACE, Trouble};
use crate::reference::Reference;
use crate::rng::Rng;
use crate::script::{random_change, swap_titles, take_back};
use crate::shorten::{rust_test, shorten};
use crate::store::{Faulty, StoreKind};
use crate::tables::{TASK_TITLE, TASKS};

type Result<T = ()> = std::result::Result<T, String>;

struct WorldRoster {
    devices: [DeviceKey; 5],
    secrets: [DeviceSecret; 5],
    members: BTreeMap<PersonKey, Role>,
    records: Vec<DeviceRecord>,
    epoch_key: EpochKey,
}

fn roster() -> &'static WorldRoster {
    static ROSTER: OnceLock<WorldRoster> = OnceLock::new();
    ROSTER.get_or_init(|| {
        let people: Vec<PersonSecret> = (0..5u8)
            .map(|i| PersonSecret::from_seed([30 + i; 32]))
            .collect();
        let secrets_vec: Vec<DeviceSecret> = (0..5u8)
            .map(|i| DeviceSecret::from_seed([40 + i; 32]))
            .collect();
        let devices = [
            secrets_vec[0].public(),
            secrets_vec[1].public(),
            secrets_vec[2].public(),
            secrets_vec[3].public(),
            secrets_vec[4].public(),
        ];
        let members = people
            .iter()
            .enumerate()
            .map(|(i, p)| (p.public(), if i == 0 { Role::Owner } else { Role::Writer }))
            .collect();
        let records = people
            .iter()
            .zip(&secrets_vec)
            .map(|(p, d)| DeviceRecord::from_cert(DeviceCert::for_device(p, d)))
            .collect();
        let secrets: [DeviceSecret; 5] = secrets_vec.try_into().expect("5 secrets");
        WorldRoster {
            devices,
            secrets,
            members,
            records,
            epoch_key: EpochKey::from_bytes([0x66; 32]),
        }
    })
}

fn dev(i: usize) -> DeviceKey {
    roster().devices[i]
}

fn secret(i: usize) -> DeviceSecret {
    roster().secrets[i].clone()
}
/// Far more messages than any run needs in the end.
const TOO_MANY_MESSAGES: usize = 5_000;

/// Something that happens. Devices are counted from 0.
///
/// Every sequence is possible, so that parts can be left out. An event that makes no sense at the
/// moment does nothing.
#[derive(Debug, Clone)]
pub enum Event {
    Change {
        device: usize,
        change: Change,
        trouble: Option<Trouble>,
    },
    /// Both can reach each other from now on, or again.
    Meet(usize, usize),
    /// Neither reaches the other any more, and the messages between them are lost.
    Separate(usize, usize),
    /// `letter` is the place among the waiting messages. After the last one, it begins again.
    Deliver {
        letter: usize,
        /// The message stays, and will arrive once more.
        again: bool,
        trouble: Option<Trouble>,
    },
    Lose {
        letter: usize,
    },
    /// Copy the files of a device.
    Keep(usize),
    /// Continue with the files that were copied.
    Return(usize),
}

#[derive(Debug, Clone)]
pub struct Script {
    pub devices: usize,
    pub home: usize,
    /// In the end, everybody only meets the home. Otherwise, everybody meets everybody.
    pub star: bool,
    /// In the end, the latest message always arrives first.
    pub latest_first: bool,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Letter {
    from: usize,
    to: usize,
    bytes: Vec<u8>,
}

/// A change that a device has saved.
#[derive(Debug)]
struct Made {
    number: u64,
    change: Change,
    /// The device has returned to older files, which do not contain it.
    lost: bool,
}

struct Device<'a, F: Files<'a>> {
    files: F,
    session: Session<'a>,
    /// Older files, and the length of `made` then.
    kept: Option<(F::Copy, usize)>,
    made: Vec<Made>,
    /// The numbers of own changes that did not apply at some moment.
    blocked: BTreeSet<u64>,
    /// What the last own change did.
    effect: Vec<RowChange>,
    /// The end of the log of each other device, as it said last. Forgotten after a crash.
    ends: BTreeMap<usize, u64>,
}

struct World<'a, F: Files<'a>> {
    schema: &'a Schema,
    home: usize,
    devices: Vec<Device<'a, F>>,
    /// Pairs that can reach each other, the smaller number first.
    contacts: BTreeSet<(usize, usize)>,
    letters: Vec<Letter>,
    /// Somebody has returned to older files, so contradictions are possible.
    returned: bool,
    /// Over all messages that were sent.
    messages: DefaultHasher,
    happened: BTreeMap<&'static str, u64>,
}

fn text(err: Error) -> String {
    err.to_string()
}

fn pair(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

impl<'a, F: Files<'a>> World<'a, F> {
    fn new(schema: &'a Schema, script: &Script) -> Result<Self> {
        let r = roster();
        let home = r.devices[script.home];
        let devices = (0..script.devices).map(|i| {
            let device = r.devices[i];
            let member = member(schema, device);
            Ok(Device {
                files: F::create(
                    member,
                    home,
                    r.members.clone(),
                    r.records.clone(),
                    r.epoch_key.clone(),
                )
                .map_err(text)?,
                session: Session::new(member, secret(i)),
                kept: None,
                made: Vec::new(),
                blocked: BTreeSet::new(),
                effect: Vec::new(),
                ends: BTreeMap::new(),
            })
        });
        Ok(Self {
            schema,
            home: script.home,
            devices: devices.collect::<Result<_>>()?,
            contacts: BTreeSet::new(),
            letters: Vec::new(),
            returned: false,
            messages: DefaultHasher::new(),
            happened: BTreeMap::new(),
        })
    }

    fn count(&mut self, name: &'static str) {
        debug_assert!(
            NAMES.contains(&name) || OLD_COPIES.contains(&name),
            "{name}"
        );
        *self.happened.entry(name).or_default() += 1;
    }

    /// Returns whether a device has other files now.
    fn happen(&mut self, event: &Event) -> Result<bool> {
        match event {
            Event::Change {
                device,
                change,
                trouble,
            } => return self.call(*device, &Call::Local(change), *trouble),
            Event::Meet(a, b) => self.meet(*a, *b)?,
            Event::Separate(a, b) => {
                self.contacts.remove(&pair(*a, *b));
                self.devices[*a].session.disconnect(dev(*b));
                self.devices[*b].session.disconnect(dev(*a));
                self.letters
                    .retain(|letter| pair(letter.from, letter.to) != pair(*a, *b));
            }
            Event::Deliver {
                letter,
                again,
                trouble,
            } => {
                if let Some(letter) = self.take(*letter) {
                    if *again {
                        self.letters.push(letter.clone());
                        self.count("messages repeated");
                    }
                    return self.deliver(&letter, *trouble);
                }
            }
            Event::Lose { letter } => {
                if self.take(*letter).is_some() {
                    self.count("messages lost");
                }
            }
            Event::Keep(device) => {
                let device = &mut self.devices[*device];
                device.kept = Some((device.files.copy(), device.made.len()));
            }
            Event::Return(at) => {
                let device = &mut self.devices[*at];
                if let Some((copy, made)) = device.kept.take() {
                    for made in &mut device.made[made..] {
                        made.lost = true;
                    }
                    self.returned = true;
                    self.count("devices returned to older files");
                    self.reopen(*at, copy)?;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn take(&mut self, letter: usize) -> Option<Letter> {
        let at = letter.checked_rem(self.letters.len())?;
        Some(self.letters.remove(at))
    }

    fn meet(&mut self, a: usize, b: usize) -> Result {
        self.contacts.insert(pair(a, b));
        for (at, partner) in [(a, b), (b, a)] {
            self.call(at, &Call::Connect(dev(partner)), None)?;
        }
        Ok(())
    }

    fn deliver(&mut self, letter: &Letter, trouble: Option<Trouble>) -> Result<bool> {
        let wire = WireMessage::decode(&letter.bytes)
            .map_err(|err| format!("the message cannot be read: {err:?}"))?;
        let call = Call::Handle(&wire);
        self.call(letter.to, &call, trouble)
    }

    /// Contradictions that a device must notice at once. Otherwise, they would only show later, as an
    /// error that is allowed after somebody has returned to older files.
    ///
    /// `before` and `after` are its state before and after the call.
    fn noticed(&mut self, at: usize, call: &Call, before: &Meta, after: &Meta) -> Result {
        let is_home = at == self.home;
        let device = &mut self.devices[at];
        if let Call::Handle(wire) = call
            && let Message::Have(have) = &wire.message
            && wire.verify().is_ok()
        {
            let from =
                (roster().devices.iter().position(|d| *d == wire.from)).expect("one of ours");
            let verified_end = have
                .checkpoint
                .as_ref()
                .filter(|cp| cp.verify(dev(self.home)).is_ok())
                .map_or(0, |cp| cp.log_number);
            device.ends.insert(from, verified_end);
        }
        let ordered = matches!(
            call,
            Call::Local(_)
                | Call::Handle(WireMessage {
                    message: Message::Changes(_),
                    ..
                })
        ) && after.log_number > before.log_number;
        let end = device.ends.values().max().copied().unwrap_or(0);
        if is_home && ordered && end > before.log_number {
            return Err("the home gave out a number although it lacks entries".into());
        }
        Ok(())
    }

    /// The device continues with other files, and has forgotten its partners. They have not
    /// noticed, and messages that are on their way still arrive.
    fn reopen(&mut self, at: usize, copy: F::Copy) -> Result {
        let device = &mut self.devices[at];
        device.files = F::open(self.schema, copy).map_err(text)?;
        device.session = Session::new(member(self.schema, dev(at)), secret(at));
        device.ends.clear();
        self.contacts.retain(|&(a, b)| a != at && b != at);
        Ok(())
    }

    /// Returns whether the device has crashed.
    fn call(&mut self, at: usize, call: &Call, trouble: Option<Trouble>) -> Result<bool> {
        let device = &mut self.devices[at];
        let before = device.files.meta().map_err(text)?;
        let number = before.next_number;
        let (result, crash) = device.files.call(&mut device.session, call, trouble);
        if let Err(err) = &result {
            self.allowed(at, err, call, trouble)?;
        }
        let moment = crash.as_ref().map(|(_, moment)| *moment);
        if let Some((copy, moment)) = crash {
            self.count(match moment {
                Moment::Writing(_) => "crashes while writing",
                Moment::Commit => "crashes before the commit",
                Moment::Committed => "crashes after the commit",
                Moment::Later => "crashes before sending",
            });
            self.reopen(at, copy)?;
        }

        let device = &mut self.devices[at];
        let meta = device.files.meta().map_err(text)?;
        if let Call::Local(change) = call {
            let effect = match &result {
                Ok(done) => match &done.outcome {
                    Some(Outcome::Applied(effect)) => Some(effect),
                    _ => None,
                },
                Err(_) => None,
            };
            let too_early = matches!(moment, Some(Moment::Writing(_) | Moment::Commit));
            let expected = effect.is_some() && !too_early;
            if (meta.next_number > number) != expected {
                return Err(format!(
                    "device {at}: the change is saved: {}, but the result was {result:?}",
                    !expected
                ));
            }
            if let Some(effect) = effect.filter(|_| expected) {
                device.effect = effect.clone();
                device.made.push(Made {
                    number,
                    change: (*change).clone(),
                    lost: false,
                });
            }
        }
        device.blocked.extend(device.files.blocked().map_err(text)?);

        if !self.returned && meta.log_number > 0 {
            // Only the home adds entries, so everybody has the beginning of its log.
            let home = &self.devices[self.home].files;
            let entry = home.log(meta.log_number, Limit::count(1)).map_err(text)?;
            if entry.first().map(|entry| entry.hash) != Some(meta.log_hash) {
                return Err(format!("device {at} has another log than the home"));
            }
        }
        if moment.is_none()
            && let Ok(done) = result
        {
            self.noticed(at, call, &before, &meta)?;
            self.post(at, done.messages);
        }
        Ok(moment.is_some())
    }

    fn post(&mut self, from: usize, messages: Vec<Outgoing>) {
        for Outgoing { to, message } in messages {
            let to = (roster().devices.iter().position(|device| *device == to))
                .expect("one of our devices");
            let bytes = message.encode();
            let letter = Letter { from, to, bytes };
            letter_fingerprint(&letter).hash(&mut self.messages);
            self.letters.push(letter);
        }
    }

    /// Whether an error may happen here.
    fn allowed(&self, at: usize, err: &Error, call: &Call, trouble: Option<Trouble>) -> Result {
        let allowed = match err {
            Error::Stop(Stop::RowsDiffer { .. }) => false,
            Error::Stop(_) => self.returned,
            _ if *err == Faulty::<MemTx>::failure() => {
                matches!(trouble, Some(Trouble::Failure(_)))
            }
            // It fetches what it has lost.
            Error::Device(_) => self.returned && at == self.home && matches!(call, Call::Local(_)),
            _ => false,
        };
        if allowed {
            return Ok(());
        }
        Err(format!("device {at}: {err}"))
    }

    /// Everybody is connected, and nothing is lost any more. Then everything must be equal.
    fn finish(&mut self, script: &Script) -> Result<Vec<Content>> {
        let pairs: Vec<_> = (0..script.devices)
            .flat_map(|a| (a + 1..script.devices).map(move |b| (a, b)))
            // Without the home in between, others cannot get the same.
            .filter(|&(a, b)| !script.star || self.returned || a == self.home || b == self.home)
            .collect();
        for &(a, b) in &pairs {
            self.meet(a, b)?;
        }
        self.settle(script.latest_first)?;
        if self.returned {
            // A message from before the return may have arrived last. The next contact corrects it.
            for &(a, b) in &pairs {
                self.meet(a, b)?;
            }
            self.settle(script.latest_first)?;
        }

        let contents = (self.devices.iter())
            .map(|device| device.files.content().map_err(text))
            .collect::<Result<Vec<_>>>()?;
        let stops: Vec<_> = contents.iter().map(stop_of).collect();
        if self.returned {
            for stop in stops.iter().flatten() {
                self.count(match stop {
                    Stop::NumberUsedTwice { .. } => "stopped: number used twice",
                    Stop::NumberMissing { .. } => "stopped: number missing",
                    Stop::HistoriesDiffer { .. } => "stopped: histories differ",
                    Stop::RowsDiffer { .. } => return Err("the rows differ".into()),
                });
            }
        }
        let all_go_on = stops.iter().all(Option::is_none);
        self.check(&contents)?;
        if all_go_on {
            if self.returned {
                self.count("equal in spite of older files");
            }
            // Nobody lacks anything, so a contact costs one message in each direction.
            for &(a, b) in &pairs {
                self.meet(a, b)?;
            }
            let count = self.settle(script.latest_first)?;
            expect("number of messages at rest", &count, &(2 * pairs.len()))?;
        }
        Ok(contents)
    }

    fn settle(&mut self, latest_first: bool) -> Result<usize> {
        let mut count = 0;
        while !self.letters.is_empty() {
            let at = if latest_first {
                self.letters.len() - 1
            } else {
                0
            };
            let letter = self.letters.remove(at);
            self.deliver(&letter, None)?;
            count += 1;
            if count > TOO_MANY_MESSAGES {
                return Err("the exchange does not come to rest".into());
            }
        }
        Ok(count)
    }

    /// All devices that have not stopped have the same log, and everything else follows from it.
    fn check(&mut self, contents: &[Content]) -> Result {
        let going_on: Vec<_> = (0..contents.len())
            .filter(|&at| stop_of(&contents[at]).is_none())
            .collect();
        let Some(&first) = going_on.first() else {
            return Ok(());
        };
        let log = &contents[first].log;
        let confirmed = self.replay(log)?;
        let rows = (confirmed.tables().iter())
            .flat_map(|(table, rows)| rows.values().map(|row| (*table, row)));
        let row_lthash = LtHash16::of(rows);

        for (at, device) in self.devices.iter().enumerate() {
            let wrong = |err: String| format!("device {at}: {err}");
            let own = |entry: &&LogEntry| entry.device == dev(at);
            for entry in log.iter().filter(own) {
                let change = entry.payload.as_change().expect("data payload");
                let is_same =
                    |made: &Made| (made.number, &made.change) == (entry.device_number, change);
                if !device.made.iter().any(is_same) {
                    return Err(wrong(format!("it has never made this change: {entry:?}")));
                }
            }
            if !going_on.contains(&at) {
                continue;
            }

            let content = &contents[at];
            let meta = content.meta.as_ref().expect("every device has the space");
            expect(
                "log",
                &strip_order_sigs(&content.log),
                &strip_order_sigs(log),
            )
            .map_err(wrong)?;
            expect("hash of the rows", &meta.row_lthash, &row_lthash).map_err(wrong)?;
            if going_on.len() == contents.len() {
                expect("number of waiting changes", &content.outbox.len(), &0).map_err(wrong)?;
            }
            let mut rows = confirmed.clone();
            for own in &content.outbox {
                let change = own.payload.as_change().expect("data payload");
                let state = match apply(&mut rows, change) {
                    Outcome::Applied(effect) => OutboxState::Applied(effect),
                    Outcome::DoesNotApply(_) => OutboxState::Blocked,
                };
                expect("state in the outbox", &own.state, &state).map_err(wrong)?;
            }
            expect("rows", &content.rows, rows.tables()).map_err(wrong)?;

            // Everything that was reported as saved is there exactly once, in the same order.
            let waiting = content
                .outbox
                .iter()
                .map(|own| (own.number, own.payload.as_change().expect("data payload")));
            let there: Vec<_> = (log.iter().filter(own))
                .map(|entry| {
                    (
                        entry.device_number,
                        entry.payload.as_change().expect("data payload"),
                    )
                })
                .chain(waiting)
                .collect();
            let numbers: Vec<_> = there.iter().map(|(number, _)| *number).collect();
            let expected: Vec<_> = (1..meta.next_number).collect();
            expect("numbers of own changes", &numbers, &expected).map_err(wrong)?;
            for made in device.made.iter().filter(|made| !made.lost) {
                if !there.contains(&(made.number, &made.change)) {
                    return Err(wrong(format!("a saved change is missing: {made:?}")));
                }
            }
        }
        Ok(())
    }

    /// Apply the log to the simple version. Returns the confirmed rows.
    fn replay(&mut self, log: &[LogEntry]) -> Result<Reference<'a>> {
        let mut rows = Reference::new(self.schema);
        let mut hash = Hash::default();
        let mut numbers: BTreeMap<DeviceKey, u64> = BTreeMap::new();
        for (number, entry) in (1..).zip(log) {
            let device_number = numbers.entry(entry.device).or_default();
            *device_number += 1;
            let change = entry.payload.as_change().expect("data payload");
            let outcome = apply(&mut rows, change);
            let payload = LogPayload::Data(change.clone());
            hash = after_entry(hash, 1, 1, entry.device, *device_number, &payload.encode());
            let expected = LogEntry {
                number,
                term: 1,
                epoch: 1,
                device: entry.device,
                device_number: *device_number,
                payload,
                applied: matches!(outcome, Outcome::Applied(_)),
                hash,
                order_sig: None,
            };
            let mut stripped = entry.clone();
            let raw_sig = stripped
                .order_sig
                .take()
                .ok_or_else(|| format!("entry {number} missing order_sig"))?;
            match decode_order_sig(&raw_sig).map_err(text)? {
                OrderSigRecord::Batch(batch) => {
                    batch
                        .verify_all(dev(self.home))
                        .map_err(|err| format!("invalid OrderBatch at {number}: {err}"))?;
                }
                OrderSigRecord::Ref(head) => {
                    if head == 0 || head >= number {
                        return Err(format!("invalid OrderBatch Ref({head}) at {number}"));
                    }
                }
            }
            expect("entry of the log", &stripped, &expected)?;

            let author = (roster()
                .devices
                .iter()
                .position(|device| *device == entry.device))
            .and_then(|at| self.devices.get(at))
            .ok_or("an entry of an unknown device")?;
            let was_blocked = author.blocked.contains(&entry.device_number);
            match outcome {
                Outcome::Applied(effect) => {
                    if was_blocked {
                        self.count("blocked changes applied in the end");
                    }
                    if title_moved(&effect) {
                        self.count("unique values moved");
                    }
                }
                Outcome::DoesNotApply(_) => self.count("conflicts"),
            }
        }
        Ok(rows)
    }
}

fn member(schema: &Schema, device: DeviceKey) -> Member<'_> {
    Member {
        schema,
        space: SPACE,
        device,
    }
}

fn stop_of(content: &Content) -> Option<Stop> {
    content.meta.as_ref().and_then(|meta| meta.stopped)
}

/// Whether a task has a title now that another one had before.
fn title_moved(effect: &[RowChange]) -> bool {
    let title = |row: &Option<_>| {
        let row: &frt_sync::value::Row = row.as_ref()?;
        Some(row[usize::from(TASK_TITLE.0)].clone())
            .filter(|title| *title != frt_sync::value::Value::Null)
    };
    let tasks = || effect.iter().filter(|change| change.table == TASKS);
    tasks().any(|to| {
        let new = title(&to.new);
        new.is_some() && tasks().any(|from| from.key != to.key && title(&from.old) == new)
    })
}

/// The next event for a world in memory.
fn random_event<'a>(rng: &mut Rng, world: &World<'a, MemFiles<'a>>, old_copies: bool) -> Event {
    let count = world.devices.len();
    let device = rng.below(count);
    let other = (device + 1 + rng.below(count - 1)) % count;
    if old_copies && rng.percent(8) {
        return match world.devices[device].kept {
            Some(_) if rng.percent(60) => Event::Return(device),
            _ => Event::Keep(device),
        };
    }
    let trouble = |rng: &mut Rng| {
        Some(match rng.below(100) {
            0..2 => Trouble::Crash(Moment::Writing(rng.below(5))),
            2 => Trouble::Crash(Moment::Commit),
            3 => Trouble::Crash(Moment::Committed),
            4 => Trouble::Crash(Moment::Later),
            5..7 => Trouble::Failure(rng.below(12)),
            _ => return None,
        })
    };
    let letters = world.letters.len();
    // Mostly in the right order.
    let letter = |rng: &mut Rng| {
        if rng.percent(60) {
            0
        } else {
            rng.below(letters)
        }
    };
    match rng.below(100) {
        35..44 => Event::Meet(device, other),
        44..47 => Event::Separate(device, other),
        47..51 if letters > 0 => Event::Lose {
            letter: letter(rng),
        },
        51..100 if letters > 0 => Event::Deliver {
            letter: letter(rng),
            again: rng.percent(8),
            trouble: trouble(rng),
        },
        _ => Event::Change {
            device,
            change: random_world_change(rng, world, device),
            trouble: trouble(rng),
        },
    }
}

/// Often the same that another device does, or the opposite.
fn random_world_change<'a>(
    rng: &mut Rng,
    world: &World<'a, MemFiles<'a>>,
    device: usize,
) -> Change {
    let other = rng.pick(&world.devices);
    let rows = world.devices[device].files.rows();
    match rng.below(100) {
        0..20 => {
            let outbox = other.files.outbox();
            if !outbox.is_empty()
                && let Some(change) = rng.pick(&outbox).payload.as_change()
            {
                return change.clone();
            }
        }
        20..45 if !other.effect.is_empty() => return take_back(world.schema, &other.effect),
        45..60 => {
            if let Some(steps) = swap_titles(rng, rows) {
                return Change::new(world.schema, steps).expect("the steps have the right form");
            }
        }
        _ => {}
    }
    loop {
        let change = random_change(rng, world.schema, rows);
        if other_space(&change).is_none() || rng.percent(5) {
            return change;
        }
    }
}

/// Make up a script and run it in memory at the same time. `script` keeps what has happened so
/// far, also if it fails.
fn make_up(schema: &Schema, rng: &mut Rng, old_copies: bool, script: &mut Script) -> Result<Ended> {
    let mut world = World::<MemFiles>::new(schema, script)?;
    for _ in 0..20 + rng.below(40) {
        let event = random_event(rng, &world, old_copies);
        script.events.push(event.clone());
        world.happen(&event)?;
    }
    world.finish(script)?;
    Ok(Ended::new(&world))
}

/// Run a script in memory, or in both databases side by side.
pub fn replay(store: StoreKind, schema: &Schema, script: &Script) -> Result<Ended> {
    let mut memory = World::<MemFiles>::new(schema, script)?;
    if store == StoreKind::Memory {
        for event in &script.events {
            memory.happen(event)?;
        }
        memory.finish(script)?;
        return Ok(Ended::new(&memory));
    }

    let mut fdb = World::<FdbFiles>::new(schema, script)?;
    for (number, event) in script.events.iter().enumerate() {
        let wrong = |err: String| format!("event {number}: {err}");
        memory.happen(event).map_err(wrong)?;
        let other_files = fdb.happen(event).map_err(wrong)?;
        let fdb_letters: Vec<_> = fdb.letters.iter().map(letter_fingerprint).collect();
        let mem_letters: Vec<_> = memory.letters.iter().map(letter_fingerprint).collect();
        expect("messages with fdb", &fdb_letters, &mem_letters).map_err(wrong)?;
        if other_files {
            for (fdb, memory) in fdb.devices.iter().zip(&memory.devices) {
                let fdb_c = fdb.files.content().map(canonical_content);
                let mem_c = memory.files.content().map(canonical_content);
                expect("content with fdb", &fdb_c, &mem_c).map_err(wrong)?;
            }
        }
    }
    let contents: Vec<_> = memory
        .finish(script)?
        .into_iter()
        .map(canonical_content)
        .collect();
    let fdb_contents: Vec<_> = fdb
        .finish(script)?
        .into_iter()
        .map(canonical_content)
        .collect();
    expect("content with fdb in the end", &fdb_contents, &contents)?;
    let (ended, memory) = (Ended::new(&fdb), Ended::new(&memory));
    expect("messages with fdb", &ended.messages, &memory.messages)?;
    Ok(ended)
}

fn strip_order_sigs(log: &[LogEntry]) -> Vec<LogEntry> {
    log.iter()
        .map(|entry| LogEntry {
            order_sig: None,
            ..entry.clone()
        })
        .collect()
}

fn canonical_content(mut content: Content) -> Content {
    content.log = strip_order_sigs(&content.log);
    content
}

/// Deterministic semantic fingerprint of a signed encrypted wire letter.
///
/// Production `Envelope::seal` always draws fresh OS-random 24-byte nonces (D3), so raw ciphertext
/// bytes differ across runs. This helper decrypts and verifies every envelope/batch so `memory`
/// vs `fdb` and repeated runs of the same seed still compare exact protocol semantics.
fn letter_fingerprint(letter: &Letter) -> Vec<u8> {
    let key = &roster().epoch_key;
    let wire = WireMessage::decode(&letter.bytes).expect("valid wire message");
    wire.verify().expect("valid wire signature");
    let mut out = Vec::new();
    out.extend_from_slice(&(letter.from as u64).to_le_bytes());
    out.extend_from_slice(&(letter.to as u64).to_le_bytes());
    out.extend_from_slice(&wire.from.0);
    match &wire.message {
        Message::Have(have) => {
            out.push(0);
            out.extend_from_slice(&Message::Have(have.clone()).encode());
        }
        Message::Changes(changes) => {
            out.push(1);
            out.extend_from_slice(&changes.space_tag.0);
            for env in &changes.envelopes {
                out.extend_from_slice(&env.epoch.to_le_bytes());
                out.extend_from_slice(&env.from.0);
                out.extend_from_slice(&env.number.to_le_bytes());
                out.extend_from_slice(&env.count.to_le_bytes());
                for item in env.open(SPACE, key).expect("decryptable envelope") {
                    out.extend_from_slice(&(item.len() as u32).to_le_bytes());
                    out.extend_from_slice(&item);
                }
            }
        }
        Message::Entries(entries) => {
            out.push(2);
            out.extend_from_slice(&entries.space_tag.0);
            for batch in &entries.batches {
                out.extend_from_slice(&batch.space_tag.0);
                out.extend_from_slice(&batch.term.to_le_bytes());
                out.extend_from_slice(&batch.first_number.to_le_bytes());
                out.extend_from_slice(&batch.before_hash.0);
                out.extend_from_slice(&batch.after_hash.0);
                for item in &batch.entries {
                    out.extend_from_slice(&item.skip.to_le_bytes());
                    out.extend_from_slice(&item.take.to_le_bytes());
                    out.extend_from_slice(&item.envelope.from.0);
                    out.extend_from_slice(&item.envelope.number.to_le_bytes());
                    let items = item
                        .envelope
                        .open(SPACE, key)
                        .expect("decryptable batch env");
                    let start = item.skip as usize;
                    let end = start + item.take as usize;
                    for raw in &items[start..end] {
                        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
                        out.extend_from_slice(raw);
                    }
                }
            }
        }
        other => {
            out.push(255);
            out.extend_from_slice(&other.encode());
        }
    }
    out
}

/// What a run without a failure leaves.
#[derive(Debug, PartialEq)]
pub struct Ended {
    happened: BTreeMap<&'static str, u64>,
    /// A hash of all messages in their order.
    messages: u64,
}

impl Ended {
    fn new<'a, F: Files<'a>>(world: &World<'a, F>) -> Self {
        Self {
            happened: world.happened.clone(),
            messages: world.messages.finish(),
        }
    }
}

const NAMES: [&str; 9] = [
    "conflicts",
    "blocked changes applied in the end",
    "unique values moved",
    "messages lost",
    "messages repeated",
    "crashes while writing",
    "crashes before the commit",
    "crashes after the commit",
    "crashes before sending",
];
const OLD_COPIES: [&str; 5] = [
    "devices returned to older files",
    "equal in spite of older files",
    "stopped: number used twice",
    "stopped: number missing",
    "stopped: histories differ",
];

/// What happened in all runs. Without it, a test could pass because it never tried anything.
#[derive(Debug, Default)]
pub struct Counts {
    pub events: u64,
    runs: u64,
    happened: BTreeMap<&'static str, u64>,
    /// A hash of all messages of all runs. The same seeds must give the same one.
    pub messages: u64,
}

impl Counts {
    pub fn all(&self) -> Vec<(&'static str, u64)> {
        (NAMES.into_iter().chain(OLD_COPIES))
            .map(|name| (name, self.happened.get(name).copied().unwrap_or(0)))
            .collect()
    }

    /// Everything that did not happen at least once in ten runs, or in a hundred with older files.
    /// Those only try in addition what happens after a return (and with D5, `NumberUsedTwice` only
    /// stops when a home-signed `OrderBatch` survives, not on transient `Have.seen`).
    pub fn too_rare(&self, old_copies: bool) -> Vec<&'static str> {
        let least = self.runs / if old_copies { 100 } else { 10 };
        (self.all().into_iter())
            // Losing a number needs two coincidences. A test in `frt-sync` covers it.
            .filter(|(name, _)| *name != "stopped: number missing")
            .filter(|(name, _)| old_copies || !OLD_COPIES.contains(name))
            .filter(|(_, count)| *count < least)
            .map(|(name, _)| name)
            .collect()
    }

    fn add(&mut self, script: &Script, ended: &Ended) {
        self.runs += 1;
        self.events += script.events.len() as u64;
        for (name, count) in &ended.happened {
            *self.happened.entry(name).or_default() += count;
        }
        let mut hasher = DefaultHasher::new();
        (self.messages, ended.messages).hash(&mut hasher);
        self.messages = hasher.finish();
    }
}

/// A panic of the library is a failure too.
fn without_panic<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|panic| {
        let text = (panic.downcast_ref::<String>().map(String::as_str))
            .or_else(|| panic.downcast_ref::<&str>().copied());
        Err(format!("panic: {}", text.unwrap_or("without a text")))
    })
}

/// 20 to 59 random events. A failure is shortened and printed as a test.
pub fn run(
    store: StoreKind,
    schema: &Schema,
    seed: u64,
    old_copies: bool,
    counts: &mut Counts,
) -> Result {
    let mut rng = Rng::new(seed);
    let devices = 2 + rng.below(4);
    let mut script = Script {
        devices,
        home: rng.below(devices),
        star: rng.percent(30),
        latest_first: rng.percent(30),
        events: Vec::new(),
    };
    let mut result = without_panic(|| make_up(schema, &mut rng, old_copies, &mut script));
    let mut failed_with = StoreKind::Memory;
    if store == StoreKind::Fdb && result.is_ok() {
        failed_with = store;
        result = without_panic(|| replay(store, schema, &script));
    }
    match result {
        Ok(ended) => {
            counts.add(&script, &ended);
            Ok(())
        }
        Err(err) => {
            let attempt =
                |script: &Script| without_panic(|| replay(failed_with, schema, script)).err();
            let (script, short) = shorten(schema, script, attempt);
            Err(format!(
                "{err}\n\nThe short script fails with: {}\n\n{}",
                short.unwrap_or_else(|| "nothing, so the run depends on something else".into()),
                rust_test(seed, failed_with, &script)
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use frt_sync::change::{Op, Step};
    use frt_sync::schema::{ColumnNo, TableNo};
    use frt_sync::value::{Key, Value};

    use super::*;
    use crate::tables;

    fn runs(store: StoreKind, old_copies: bool, seeds: std::ops::Range<u64>) -> Counts {
        let schema = tables::schema();
        let mut counts = Counts::default();
        for seed in seeds {
            run(store, &schema, seed, old_copies, &mut counts)
                .unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        counts
    }

    #[test]
    fn everything_is_equal_in_the_end() {
        let counts = runs(StoreKind::Memory, false, 0..1_000);
        assert_eq!(counts.too_rare(false), Vec::<&str>::new(), "{counts:?}");
    }

    #[test]
    fn after_a_return_everything_is_equal_or_stops() {
        let counts = runs(StoreKind::Memory, true, 0..1_000);
        assert_eq!(counts.too_rare(true), Vec::<&str>::new(), "{counts:?}");
    }

    /// Only a few, because each run creates several databases. The program does the rest.
    #[test]
    fn fdb_sends_the_same_messages_as_memory() {
        for old_copies in [false, true] {
            let fdb = runs(StoreKind::Fdb, old_copies, 0..5);
            let memory = runs(StoreKind::Memory, old_copies, 0..5);
            assert_eq!(fdb.messages, memory.messages);
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_messages() {
        for old_copies in [false, true] {
            let first = runs(StoreKind::Memory, old_copies, 0..100);
            let again = runs(StoreKind::Memory, old_copies, 0..100);
            assert_eq!(first.messages, again.messages);
            assert_ne!(
                first.messages,
                runs(StoreKind::Memory, old_copies, 1..101).messages
            );
        }
    }

    fn change(steps: Vec<Step>) -> Change {
        Change::new(&tables::schema(), steps).unwrap()
    }

    fn insert(id: u64) -> Event {
        Event::Change {
            device: 1,
            change: change(vec![Step {
                table: TableNo(1),
                key: Key(vec![Value::UInt64(1), Value::UInt64(id)]),
                op: Op::Insert,
                set: vec![
                    (ColumnNo(4), Value::Bool(true)),
                    (ColumnNo(5), Value::Int64(id as i64)),
                ],
                add: vec![],
                expect: vec![],
            }]),
            trouble: None,
        }
    }

    /// A script fails here if it creates task 3 and meets later.
    #[test]
    fn a_failing_script_becomes_short() {
        let schema = tables::schema();
        let mut events = Vec::new();
        for id in 0..5 {
            events.extend([Event::Meet(0, 2), insert(id), Event::Lose { letter: 7 }]);
        }
        let script = Script {
            devices: 3,
            home: 0,
            star: false,
            latest_first: false,
            events,
        };
        let (short, failure) = shorten(&schema, script, |script| {
            let text = |event: &Event| format!("{event:?}");
            let made =
                (script.events.iter()).position(|event| text(event).contains("UInt64(3)"))?;
            let later = &script.events[made..];
            (later.iter().any(|event| matches!(event, Event::Meet(..))))
                .then(|| format!("{} events", script.events.len()))
        });
        assert_eq!(failure.as_deref(), Some("2 events"));
        let [Event::Change { change, .. }, Event::Meet(0, 2)] = &short.events[..] else {
            panic!("{short:?}");
        };
        // Its values are not needed for the failure.
        assert_eq!(change.steps()[0].set, []);
        let test = rust_test(5, StoreKind::Memory, &short);
        assert!(test.contains("Event::Meet(0, 2)"), "{test}");
    }

    // The program has printed the following tests, each for a mistake that it has found.

    /// The change was saved, but then reading for the message failed. The user was told that nothing
    /// was saved.
    #[test]
    fn seed_71_memory() {
        let script = Script {
            devices: 5,
            home: 3,
            star: true,
            latest_first: false,
            events: vec![
                Event::Meet(0, 3),
                Event::Change {
                    device: 0,
                    change: change(vec![Step {
                        table: TableNo(2),
                        key: Key(vec![Value::UInt64(1), Value::Text("\0".into())]),
                        op: Op::Insert,
                        set: vec![
                            (ColumnNo(5), Value::UInt64(2)),
                            (ColumnNo(8), Value::Timestamp(0)),
                            (ColumnNo(9), Value::Text("ä".into())),
                            (ColumnNo(10), Value::Bytes(vec![255])),
                        ],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: Some(Trouble::Failure(7)),
                },
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
    }

    /// The home waited for entries that device 1 had reported, and lost afterwards.
    #[test]
    fn seed_345_memory() {
        let script = Script {
            devices: 2,
            home: 0,
            star: true,
            latest_first: false,
            events: vec![
                Event::Keep(0),
                Event::Change {
                    device: 1,
                    change: change(vec![Step {
                        table: TableNo(2),
                        key: Key(vec![Value::UInt64(1), Value::Text("\0".into())]),
                        op: Op::Insert,
                        set: vec![],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Change {
                    device: 0,
                    change: change(vec![Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(2)]),
                        op: Op::Insert,
                        set: vec![
                            (ColumnNo(4), Value::Bool(true)),
                            (ColumnNo(5), Value::Int64(1)),
                        ],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Keep(1),
                Event::Meet(0, 1),
                Event::Deliver {
                    letter: 1,
                    again: false,
                    trouble: None,
                },
                Event::Return(0),
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Separate(1, 0),
                Event::Meet(0, 1),
                Event::Return(1),
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
    }

    /// After the home returned to an old copy and re-batched an overlapping prefix with a new
    /// entry, relaying stored `OrderBatch`es must keep each `Entries` message strictly contiguous.
    #[test]
    fn seed_8914_memory() {
        let script = Script {
            devices: 3,
            home: 2,
            star: false,
            latest_first: false,
            events: vec![
                Event::Meet(2, 1),
                Event::Change {
                    device: 1,
                    change: change(vec![Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(1)]),
                        op: Op::Insert,
                        set: vec![
                            (ColumnNo(4), Value::Bool(true)),
                            (ColumnNo(5), Value::Int64(i64::MIN)),
                        ],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Keep(2),
                Event::Deliver {
                    letter: 0,
                    again: true,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Change {
                    device: 1,
                    change: change(vec![Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(1)]),
                        op: Op::Delete,
                        set: vec![],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Return(2),
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }
}
