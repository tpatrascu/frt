//! One random run of one device: its own changes, and messages from others.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::rc::Rc;
use std::sync::OnceLock;

use frt_sync::apply::{Outcome, Reason};
use frt_sync::change::Change;
use frt_sync::crypto::{DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret, space_tag};
use frt_sync::errors::{Error, Result, Stop};
use frt_sync::governance::{DeviceRecord, LogPayload, Role};
use frt_sync::hash::{LtHash16, after_entry};
use frt_sync::identity::DeviceCert;
use frt_sync::ordered::{Entry, Member, Taken};
use frt_sync::schema::Schema;
use frt_sync::tx::{Hash, Limit, LogEntry, Meta, OutboxEntry, OutboxState, RowChange, Tx};
use frt_sync::tx_mem::MemTx;
use frt_sync::value::Value;

use crate::reference::{Reference, Tables};
use crate::rng::Rng;
use crate::run::difference;
use crate::script::{random_change, take_back};
use crate::store::{self, CopyAt, Crashes, Faulty, Store, StoreKind, TempDir, Views};

const SPACE: u64 = 1;

struct SimRoster {
    me: DeviceKey,
    others: [DeviceKey; 3],
    members: BTreeMap<PersonKey, Role>,
    devices: Vec<DeviceRecord>,
    epoch_key: EpochKey,
}

fn roster() -> &'static SimRoster {
    static ROSTER: OnceLock<SimRoster> = OnceLock::new();
    ROSTER.get_or_init(|| {
        let people = [
            PersonSecret::from_seed([10; 32]),
            PersonSecret::from_seed([11; 32]),
            PersonSecret::from_seed([12; 32]),
            PersonSecret::from_seed([13; 32]),
        ];
        let devs = [
            DeviceSecret::from_seed([20; 32]),
            DeviceSecret::from_seed([21; 32]),
            DeviceSecret::from_seed([22; 32]),
            DeviceSecret::from_seed([23; 32]),
        ];
        let members = BTreeMap::from([
            (people[0].public(), Role::Owner),
            (people[1].public(), Role::Owner),
            (people[2].public(), Role::Writer),
            (people[3].public(), Role::Writer),
        ]);
        let devices = people
            .iter()
            .zip(&devs)
            .map(|(p, d)| DeviceRecord::from_cert(DeviceCert::for_device(p, d)))
            .collect();
        SimRoster {
            me: devs[0].public(),
            others: [devs[1].public(), devs[2].public(), devs[3].public()],
            members,
            devices,
            epoch_key: EpochKey::from_bytes([0x42; 32]),
        }
    })
}

/// One call of the library.
#[derive(Debug, Clone)]
enum Step {
    Local(Change),
    Order {
        device: DeviceKey,
        first: u64,
        changes: Vec<LogPayload>,
    },
    Receive {
        first: u64,
        entries: Vec<Entry>,
    },
}

/// What a step returns.
#[derive(Debug, Clone, PartialEq)]
enum Did {
    Outcome(Outcome),
    Taken(Taken),
}

fn perform<T: Tx>(member: Member, tx: &mut T, step: &Step) -> Result<Did> {
    match step {
        Step::Local(change) => member.local(tx, change).map(Did::Outcome),
        Step::Order {
            device,
            first,
            changes,
        } => (member.order(tx, *device, *first, changes)).map(Did::Taken),
        Step::Receive { first, entries } => member.receive(tx, *first, entries).map(Did::Taken),
    }
}

/// Everything that a store contains.
#[derive(Debug, PartialEq)]
pub struct Content {
    pub rows: Tables,
    pub meta: Option<Meta>,
    pub outbox: Vec<OutboxEntry>,
    pub log: Vec<LogEntry>,
    pub seen: BTreeMap<DeviceKey, u64>,
}

pub fn content<T: Store>(tx: &T) -> Result<Content> {
    Ok(Content {
        rows: tx.all_rows()?,
        meta: tx.meta()?,
        outbox: tx.outbox()?,
        log: tx.log(0, Limit::NONE)?,
        seen: tx.seen()?,
    })
}

/// The same rules in the simplest way: a list of confirmed changes and a list of own ones. The
/// visible rows are always worked out again from both.
#[derive(Debug, Clone)]
struct Model<'a> {
    home: DeviceKey,
    /// The rows after the log, without own changes.
    confirmed: Reference<'a>,
    log: Vec<LogEntry>,
    /// What the last entry of the log did.
    last_effect: Vec<RowChange>,
    next_number: u64,
    outbox: Vec<(u64, Change)>,
}

impl<'a> Model<'a> {
    fn new(schema: &'a Schema, home: DeviceKey) -> Self {
        Self {
            home,
            confirmed: Reference::new(schema),
            log: Vec::new(),
            last_effect: Vec::new(),
            next_number: 1,
            outbox: Vec::new(),
        }
    }

    /// The rows that the user sees, and the outbox with what each change does.
    fn visible(&self) -> (Reference<'a>, Vec<OutboxEntry>) {
        let mut rows = self.confirmed.clone();
        let outbox = (self.outbox.iter())
            .map(|(number, change)| OutboxEntry {
                number: *number,
                payload: LogPayload::Data(change.clone()),
                state: match apply(&mut rows, change) {
                    Outcome::Applied(effect) => OutboxState::Applied(effect),
                    Outcome::DoesNotApply(_) => OutboxState::Blocked,
                },
            })
            .collect();
        (rows, outbox)
    }

    fn content(&self) -> Content {
        let (rows, outbox) = self.visible();
        let confirmed = (self.confirmed.tables().iter())
            .flat_map(|(table, rows)| rows.values().map(|row| (*table, row)));
        Content {
            rows: rows.tables().clone(),
            meta: Some(Meta {
                home: self.home,
                term: 1,
                name: None,
                server: None,
                epoch: 1,
                epoch_tag: space_tag(&EpochKey::from_bytes([0x42; 32]), SPACE),
                next_number: self.next_number,
                log_number: self.log.len() as u64,
                log_hash: self.log_hash(),
                checkpoint: None,
                row_lthash: LtHash16::of(confirmed),
                stopped: None,
                lost: None,
                arrived: 0,
            }),
            outbox,
            log: self.log.clone(),
            seen: (self.log.iter())
                .map(|entry| (entry.device, self.last_number(entry.device)))
                .collect(),
        }
    }

    fn log_hash(&self) -> Hash {
        self.log.last().map_or(Hash::default(), |entry| entry.hash)
    }

    fn last_number(&self, device: DeviceKey) -> u64 {
        self.log
            .iter()
            .filter(|entry| entry.device == device)
            .count() as u64
    }

    fn append(&mut self, device: DeviceKey, change: &Change) -> Outcome {
        let device_number = self.last_number(device) + 1;
        let outcome = apply(&mut self.confirmed, change);
        let payload = LogPayload::Data(change.clone());
        let hash = after_entry(
            self.log_hash(),
            1,
            1,
            device,
            device_number,
            &payload.encode(),
        );
        self.log.push(LogEntry {
            number: self.log.len() as u64 + 1,
            term: 1,
            epoch: 1,
            device,
            device_number,
            payload,
            applied: matches!(outcome, Outcome::Applied(_)),
            hash,
            order_sig: None,
        });
        self.last_effect = match &outcome {
            Outcome::Applied(effect) => effect.clone(),
            Outcome::DoesNotApply(_) => Vec::new(),
        };
        outcome
    }

    /// What a step must return. If that is an error, `self` is worthless afterwards.
    fn perform(&mut self, step: &Step) -> Result<Did> {
        let me = roster().me;
        match step {
            Step::Local(change) => {
                let outcome = apply(&mut self.visible().0, change);
                if matches!(outcome, Outcome::Applied(_)) {
                    if self.home == me {
                        self.append(me, change);
                    } else {
                        self.outbox.push((self.next_number, change.clone()));
                    }
                    self.next_number += 1;
                }
                Ok(Did::Outcome(outcome))
            }
            Step::Order {
                device,
                first,
                changes,
            } => {
                let next = self.last_number(*device) + 1;
                if *first > next {
                    return Ok(Did::Taken(Taken::Gap { next }));
                }
                for (number, payload) in (*first..).zip(changes) {
                    if number > self.last_number(*device) {
                        self.append(*device, payload.as_change().expect("data payload"));
                    }
                }
                Ok(Did::Taken(Taken::UpTo(self.last_number(*device))))
            }
            Step::Receive { first, entries } => {
                let next = self.log.len() as u64 + 1;
                if *first > next {
                    return Ok(Did::Taken(Taken::Gap { next }));
                }
                for (number, entry) in (*first..).zip(entries) {
                    if number > self.log.len() as u64 {
                        self.receive(entry)?;
                    }
                }
                Ok(Did::Taken(Taken::UpTo(self.log.len() as u64)))
            }
        }
    }

    fn receive(&mut self, entry: &Entry) -> Result<()> {
        let me = roster().me;
        let device = entry.device;
        let next = self.last_number(device) + 1;
        if entry.device_number > next {
            let number = next;
            return Err(Error::Stop(Stop::NumberMissing { device, number }));
        }
        let number = entry.device_number;
        let twice = Err(Error::Stop(Stop::NumberUsedTwice { device, number }));
        if number < next {
            return twice;
        }
        let change = entry.payload.as_change().expect("data payload");
        if device == me {
            if self.outbox.first() != Some(&(number, change.clone())) {
                return twice;
            }
            self.outbox.remove(0);
        }
        self.append(device, change);
        Ok(())
    }
}

/// The first step that is about another space.
pub fn other_space(change: &Change) -> Option<usize> {
    for (number, step) in change.steps().iter().enumerate() {
        if !matches!(step.key.0[0], Value::UInt64(SPACE)) {
            return Some(number);
        }
    }
    None
}

/// Apply a change to the simple version and look at every row to see what it did.
pub fn apply(rows: &mut Reference, change: &Change) -> Outcome {
    if let Some(step) = other_space(change) {
        return Outcome::DoesNotApply(Reason::OtherSpace { step });
    }
    let before = rows.tables().clone();
    match rows.apply(change) {
        Ok(()) => Outcome::Applied(difference(&before, rows.tables())),
        Err(reason) => Outcome::DoesNotApply(reason),
    }
}

fn random_step(rng: &mut Rng, model: &Model) -> Step {
    let schema = model.confirmed.schema();
    let (visible, outbox) = model.visible();
    let change = |rng: &mut Rng| {
        loop {
            let change = random_change(rng, schema, visible.tables());
            if other_space(&change).is_none() || rng.percent(10) {
                return change;
            }
        }
    };
    if rng.percent(45) {
        return Step::Local(change(rng));
    }
    // Others often do the same as we do, which blocks our change, and then take it back, so that
    // ours applies again.
    let r = roster();
    let blocked = outbox.iter().any(|own| own.state == OutboxState::Blocked);
    let change = |rng: &mut Rng| {
        if !model.last_effect.is_empty() && rng.percent(if blocked { 50 } else { 15 }) {
            take_back(schema, &model.last_effect)
        } else if !outbox.is_empty() && rng.percent(20) {
            rng.pick(&outbox)
                .payload
                .as_change()
                .expect("data payload")
                .clone()
        } else {
            change(rng)
        }
    };
    let new = 1 + rng.below(4);
    let known = if rng.percent(30) { rng.below(5) } else { 0 };
    let gap = rng.percent(10);
    if model.home == r.me {
        let device = *rng.pick(&r.others);
        let mut changes: Vec<_> = (model.log.iter())
            .filter(|entry| entry.device == device)
            .map(|entry| entry.payload.clone())
            .collect();
        changes.drain(..changes.len().saturating_sub(known));
        let first = model.last_number(device) + 1 - changes.len() as u64;
        changes.extend((0..new).map(|_| LogPayload::Data(change(rng))));
        return Step::Order {
            device,
            first: first + if gap { 10 } else { 0 },
            changes,
        };
    }

    let known = known.min(model.log.len());
    let mut entries: Vec<_> = (model.log[model.log.len() - known..].iter())
        .map(|entry| Entry {
            device: entry.device,
            device_number: entry.device_number,
            payload: entry.payload.clone(),
        })
        .collect();
    let mut waiting = model.outbox.iter();
    let mut numbers: BTreeMap<DeviceKey, u64> = BTreeMap::new();
    for _ in 0..new {
        let own = rng.percent(35).then(|| waiting.next()).flatten();
        entries.push(match own {
            Some((number, change)) => Entry::data(r.me, *number, change.clone()),
            None => {
                let device = *rng.pick(&r.others);
                let number = numbers
                    .entry(device)
                    .or_insert_with(|| model.last_number(device));
                *number += 1;
                Entry::data(device, *number, change(rng))
            }
        });
    }
    // Something is wrong with one of the new ones.
    if rng.percent(6) {
        let position = known + rng.below(new);
        let entry = &mut entries[position];
        match rng.below(4) {
            0 => entry.payload = LogPayload::Data(change(rng)),
            1 => entry.device_number += 1,
            2 => entry.device_number -= 1,
            // The device has never given out this number, or it has an own change for it.
            _ => {
                entry.device = r.me;
                entry.device_number = model.last_number(r.me) + 1;
            }
        }
    }
    let first = (model.log.len() - known) as u64 + 1;
    Step::Receive {
        first: first + if gap { 10 } else { 0 },
        entries,
    }
}

/// What happened in all runs. Without it, a test could pass because it never tried anything.
#[derive(Debug, Default)]
pub struct Counts {
    pub steps: u64,
    counts: BTreeMap<&'static str, u64>,
}

const NAMES: [&str; 14] = [
    "own changes made",
    "own changes refused here",
    "entries of others apply",
    "entries of others do not apply",
    "own entries apply",
    "own entries do not apply",
    "own changes became blocked",
    "blocked changes applied in the end",
    "changes of another space",
    "gaps",
    "known ones repeated",
    "numbers used twice",
    "numbers missing",
    "failures of the device",
];
const CRASHES: [&str; 2] = ["crashes before the commit", "crashes after the commit"];

impl Counts {
    fn add(&mut self, name: &'static str, count: usize) {
        debug_assert!(NAMES.contains(&name) || CRASHES.contains(&name));
        *self.counts.entry(name).or_default() += count as u64;
    }

    pub fn all(&self) -> Vec<(&'static str, u64)> {
        (NAMES.into_iter().chain(CRASHES))
            .map(|name| (name, self.counts.get(name).copied().unwrap_or(0)))
            .collect()
    }

    /// Everything that must happen again and again, but did not.
    pub fn too_rare(&self, store: StoreKind) -> Vec<&'static str> {
        (self.all().into_iter())
            .filter(|(name, count)| {
                let possible = store == StoreKind::Fdb || !CRASHES.contains(name);
                possible && *count < self.steps / 2_000
            })
            .map(|(name, _)| name)
            .collect()
    }

    fn step(&mut self, step: &Step, did: &Result<Did>, before: &Model, after: &Model) {
        self.steps += 1;
        let blocked = |model: &Model| -> Vec<u64> {
            (model.visible().1.iter())
                .filter(|own| own.state == OutboxState::Blocked)
                .map(|own| own.number)
                .collect()
        };
        match did {
            Ok(Did::Outcome(Outcome::Applied(_))) => self.add("own changes made", 1),
            Ok(Did::Outcome(Outcome::DoesNotApply(reason))) => {
                self.add("own changes refused here", 1);
                if matches!(reason, Reason::OtherSpace { .. }) {
                    self.add("changes of another space", 1);
                }
            }
            Ok(Did::Taken(Taken::Gap { .. } | Taken::NoKey)) => self.add("gaps", 1),
            Err(Error::Stop(Stop::NumberUsedTwice { .. })) => self.add("numbers used twice", 1),
            Err(Error::Stop(Stop::NumberMissing { .. })) => self.add("numbers missing", 1),
            Err(_) => {}
            Ok(Did::Taken(Taken::UpTo(_))) => {
                let given = match step {
                    Step::Local(_) => 0,
                    Step::Order { changes, .. } => changes.len(),
                    Step::Receive { entries, .. } => entries.len(),
                };
                let new = &after.log[before.log.len()..];
                self.add("known ones repeated", given - new.len());
                let was_blocked = blocked(before);
                let me = roster().me;
                for entry in new {
                    let own = entry.device == me;
                    self.add(
                        match (own, entry.applied) {
                            (true, true) => "own entries apply",
                            (true, false) => "own entries do not apply",
                            (false, true) => "entries of others apply",
                            (false, false) => "entries of others do not apply",
                        },
                        1,
                    );
                    if own && entry.applied && was_blocked.contains(&entry.device_number) {
                        self.add("blocked changes applied in the end", 1);
                    }
                }
                let now = blocked(after).into_iter();
                let new = now.filter(|number| !was_blocked.contains(number));
                self.add("own changes became blocked", new.count());
            }
        }
    }
}

/// 8 to 25 random steps, compared with the simple version after each.
///
/// With fdb, some transactions also leave a copy of the files at a random moment, or as `copies`
/// says. The copy must have the state before or after the transaction, and must continue from there.
pub fn run(
    kind: StoreKind,
    schema: &Schema,
    seed: u64,
    copies: CopyAt,
    counts: &mut Counts,
) -> std::result::Result<(), String> {
    let member = Member {
        schema,
        space: SPACE,
        device: roster().me,
    };
    match kind {
        StoreKind::Memory => {
            let mut tx = MemTx::new(schema);
            Run::new(member, seed, counts)
                .steps(&mut tx, None)
                .map(|_| ())
        }
        StoreKind::Fdb => {
            let dir = TempDir::new();
            let text = |err: Error| err.to_string();
            let end = {
                let store = store::open(dir.path(), schema).map_err(text)?;
                let crashes = Crashes::new(dir.path());
                let mut tx = store.space(SPACE);
                tx.set_hook(Some(crashes.hook()));
                let watch = Watch {
                    views: Views::create(&store).map_err(|err| err.to_string())?,
                    crashes,
                    copies,
                };
                Run::new(member, seed, counts).steps(&mut tx, Some(watch))?
            };
            let store = store::open(dir.path(), schema).map_err(text)?;
            let content = content(&store.space(SPACE)).map_err(text)?;
            expect("content after opening again", &content, &end.content())
        }
    }
}

/// What only fdb has.
struct Watch {
    views: Views,
    crashes: Rc<Crashes>,
    copies: CopyAt,
}

struct Run<'a, 'c> {
    member: Member<'a>,
    rng: Rng,
    model: Model<'a>,
    steps: Vec<Step>,
    counts: &'c mut Counts,
}

impl<'a, 'c> Run<'a, 'c> {
    fn new(member: Member<'a>, seed: u64, counts: &'c mut Counts) -> Self {
        let r = roster();
        let mut rng = Rng::new(seed);
        let home = if rng.percent(25) { r.me } else { r.others[0] };
        Self {
            member,
            rng,
            model: Model::new(member.schema, home),
            steps: Vec::new(),
            counts,
        }
    }

    fn steps<T: Store>(
        mut self,
        tx: &mut T,
        mut watch: Option<Watch>,
    ) -> std::result::Result<Model<'a>, String> {
        let r = roster();
        (self.member.create_with_roster(
            tx,
            self.model.home,
            r.members.clone(),
            r.devices.clone(),
            r.epoch_key.clone(),
        ))
        .map_err(|err| err.to_string())?;
        for _ in 0..8 + self.rng.below(18) {
            let step = random_step(&mut self.rng, &self.model);
            self.steps.push(step);
            self.step(tx, watch.as_mut()).map_err(|err| {
                let home = self.model.home;
                format!(
                    "home: {home:?}, steps: {:#?}\nin the last of them: {err}",
                    self.steps
                )
            })?;
        }
        Ok(self.model)
    }

    fn step<T: Store>(
        &mut self,
        tx: &mut T,
        mut watch: Option<&mut Watch>,
    ) -> std::result::Result<(), String> {
        let step = self.steps.last().expect("just added");
        let before = self.model.clone();
        let mut after = before.clone();
        let expected = after.perform(step);
        if expected.is_err() {
            after = before.clone();
        }

        if self.rng.percent(15) {
            // If it needs fewer calls than that, it must not have happened yet either.
            let mut faulty = Faulty::new(tx, self.rng.below(12));
            let result = perform(self.member, &mut faulty, step);
            if result == Err(Faulty::<T>::failure()) {
                self.counts.add("failures of the device", 1);
                check("content after a failure", content(tx), &before)?;
            } else {
                expect("result", &result, &expected)?;
                self.counts.step(step, &expected, &before, &after);
                check("content", content(tx), &after)?;
                if let Some(watch) = watch {
                    reported(&mut watch.views, &before, &after)?;
                }
                self.model = after;
                return Ok(());
            }
        }

        if let Some(watch) = &mut watch {
            let at = match watch.copies {
                CopyAt::Never if self.rng.percent(15) => CopyAt::Point(self.rng.below(10)),
                at => at,
            };
            watch.crashes.copy_at(at);
        }
        let result = perform(self.member, tx, step);
        expect("result", &result, &expected)?;
        self.counts.step(step, &expected, &before, &after);
        check("content", content(tx), &after)?;
        if let Some(watch) = watch {
            reported(&mut watch.views, &before, &after)?;
            for (copy, committed) in watch.crashes.take() {
                self.counts.add(CRASHES[usize::from(committed)], 1);
                let start = if committed { &after } else { &before };
                go_on(self.member, &copy, step, start)
                    .map_err(|err| format!("after a crash, committed: {committed}: {err}"))?;
            }
        }
        self.model = after;
        Ok(())
    }
}

/// Open the files that a crash has left, and take the same step again.
fn go_on(
    member: Member,
    copy: &TempDir,
    step: &Step,
    start: &Model,
) -> std::result::Result<(), String> {
    let store = store::open(copy.path(), member.schema).map_err(|err| err.to_string())?;
    let mut tx = store.space(SPACE);
    check("content", content(&tx), start)?;
    let mut after = start.clone();
    let expected = after.perform(step);
    if expected.is_err() {
        after = start.clone();
    }
    expect("result", &perform(member, &mut tx, step), &expected)?;
    check("content after the next step", content(&tx), &after)
}

/// The live views must report the rows that differ, all at once, and nothing else.
fn reported(views: &mut Views, before: &Model, after: &Model) -> std::result::Result<(), String> {
    let (before, after) = (before.visible().0, after.visible().0);
    let mut expected = BTreeMap::new();
    for change in difference(before.tables(), after.tables()) {
        let rows: &mut Vec<_> = expected.entry(change.table).or_default();
        rows.extend(change.old.map(|old| (old, -1)));
        rows.extend(change.new.map(|new| (new, 1)));
    }
    for rows in expected.values_mut() {
        rows.sort();
    }
    let reported = views.reported().map_err(|err| err.to_string())?;
    expect(
        "report of the views",
        &reported,
        &expected.into_iter().collect(),
    )
}

fn check(what: &str, content: Result<Content>, model: &Model) -> std::result::Result<(), String> {
    expect(
        what,
        &content.map_err(|err| err.to_string())?,
        &model.content(),
    )
}

pub fn expect<T: Debug + PartialEq>(
    what: &str,
    got: &T,
    expected: &T,
) -> std::result::Result<(), String> {
    if got == expected {
        return Ok(());
    }
    Err(format!("wrong {what}: {got:#?}\ninstead of {expected:#?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables;

    #[test]
    fn one_device_does_the_same_as_the_simple_version() {
        let schema = tables::schema();
        let mut counts = Counts::default();
        for seed in 0..1_000 {
            run(StoreKind::Memory, &schema, seed, CopyAt::Never, &mut counts)
                .unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        let rare = counts.too_rare(StoreKind::Memory);
        assert_eq!(rare, Vec::<&str>::new(), "{counts:?}");
    }

    /// Only a few, because each run creates a database. The program does the rest.
    #[test]
    fn a_crash_at_any_moment_leaves_the_state_before_or_after() {
        let schema = tables::schema();
        let mut counts = Counts::default();
        for seed in 0..4 {
            run(StoreKind::Fdb, &schema, seed, CopyAt::Every, &mut counts)
                .unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        for name in CRASHES {
            assert!(counts.counts[name] > 20, "{counts:?}");
        }
    }
}
