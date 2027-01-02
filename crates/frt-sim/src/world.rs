//! Random runs of two to six devices that change rows, change roles, invite & join mid-run,
//! remove members with epoch rotation, inject hostile packets, lose/repeat messages and crash.
//!
//! Everything runs in one thread and depends only on the seed. A run is first made up in memory. This
//! gives a [`Script`], which no longer needs the random numbers. With fdb, the script runs once
//! more in both databases side by side, and every message and final state must match.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash as _, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, OnceLock};

use frt_sync::apply::Outcome;
use frt_sync::change::Change;
use frt_sync::crypto::{
    DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret, Signature, SpaceTag, space_tag,
};
use frt_sync::envelope::{Envelope, HomeCheckpoint, OrderBatch, OrderedItem};
use frt_sync::errors::{Error, Stop};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, GovOp, LogPayload, Role, SignedGovOp, SpaceMembers};
use frt_sync::hash::{LtHash16, SpaceState, after_entry};
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::message::{
    Changes, Entries, Have, JoinResponse, JoinStatus, Message, RemovedNotice, WireMessage,
};
use frt_sync::names::{Name, PersonCard};
use frt_sync::ordered::{Member, OrderSigRecord, decode_order_sig};
use frt_sync::schema::Schema;
use frt_sync::tx::{Hash, Limit, LogEntry, Meta, OutboxState, RowChange};
use frt_sync::tx_mem::MemTx;

use crate::device::{Content, apply, expect, other_space};
use crate::files::{Call, Done, FdbFiles, Files, MemFiles, Moment, SPACE, Trouble};
use crate::reference::Reference;
use crate::rng::Rng;
use crate::script::{random_change, swap_titles, take_back};
use crate::shorten::{rust_test, shorten};
use crate::store::{Faulty, StoreKind};
use crate::tables::{TASK_TITLE, TASKS};

type Result<T = ()> = std::result::Result<T, String>;

const MAX_DEVICES: usize = 6;

struct WorldRoster {
    people: [PersonSecret; MAX_DEVICES],
    devices: [DeviceKey; MAX_DEVICES],
    secrets: [DeviceSecret; MAX_DEVICES],
    certs: [DeviceCert; MAX_DEVICES],
    epoch1_key: EpochKey,
}

fn roster() -> &'static WorldRoster {
    static ROSTER: OnceLock<WorldRoster> = OnceLock::new();
    ROSTER.get_or_init(|| {
        let people_vec: Vec<PersonSecret> = (0..MAX_DEVICES as u8)
            .map(|i| PersonSecret::from_seed([30 + i; 32]))
            .collect();
        let secrets_vec: Vec<DeviceSecret> = (0..MAX_DEVICES as u8)
            .map(|i| DeviceSecret::from_seed([40 + i; 32]))
            .collect();
        let devices: [DeviceKey; MAX_DEVICES] = secrets_vec
            .iter()
            .map(DeviceSecret::public)
            .collect::<Vec<_>>()
            .try_into()
            .expect("6 devices");
        let certs: [DeviceCert; MAX_DEVICES] = people_vec
            .iter()
            .zip(&secrets_vec)
            .map(|(p, d)| DeviceCert::for_device(p, d))
            .collect::<Vec<_>>()
            .try_into()
            .expect("6 certs");
        let people: [PersonSecret; MAX_DEVICES] = people_vec.try_into().expect("6 people");
        let secrets: [DeviceSecret; MAX_DEVICES] = secrets_vec.try_into().expect("6 secrets");
        WorldRoster {
            people,
            devices,
            secrets,
            certs,
            epoch1_key: EpochKey::from_bytes([0x66; 32]),
        }
    })
}

fn dev(i: usize) -> DeviceKey {
    roster().devices[i]
}

fn person_key(i: usize) -> PersonKey {
    roster().people[i].public()
}

fn person_secret(i: usize) -> &'static PersonSecret {
    &roster().people[i]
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
    /// Owner (home) changes `target`'s role (`Reader`, `Writer`, or `Owner`).
    SetRole {
        target: usize,
        role: Role,
    },
    /// The owner `by` invites `joiner`, which asks to join. After that, it only asks again. It has
    /// to if `by` is not the home, and if the epoch has changed since the answer.
    Invite {
        by: usize,
        joiner: usize,
        role: Role,
    },
    /// Unjoined `joiner` snapshots from `donor` (with outbox reversal & `LtHash16` check).
    Join {
        donor: usize,
        joiner: usize,
        /// The donor makes this change while the joiner reads its copy.
        beside: Option<Change>,
    },
    /// The owner `by` removes the person of `target`, rotating to a fresh epoch key.
    RemoveMember {
        by: usize,
        target: usize,
    },
    /// The same for a single device. Who is not an owner can only remove another own device.
    RemoveDevice {
        by: usize,
        target: usize,
    },
    /// The device can be reached in another way from now on.
    Contact(usize),
    /// The person of the device wants to be called something else.
    Card(usize),
    /// The home gives the space this name.
    NameSpace(u64),
    /// Rogue `attacker` sends a spoofed/malformed packet to `target`, which must never stop it.
    Hostile {
        attacker: usize,
        target: usize,
        kind: u8,
    },
}

/// Who meets whom in the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Everybody meets everybody.
    All,
    /// Everybody meets only the home.
    Star,
    /// Everybody meets only the next one, so most changes reach the home through others. Whoever
    /// can remove somebody also meets the home, which needs the keys of its removals.
    Line,
}

#[derive(Debug, Clone)]
pub struct Script {
    pub devices: usize,
    pub home: usize,
    pub end: End,
    /// In the end, the latest message always arrives first.
    pub latest_first: bool,
    /// Optional device index that starts without the space and may join mid-run.
    pub unjoined: Option<usize>,
    /// Another owner than the home.
    pub owner: Option<usize>,
    /// A device that belongs to the person of another device, and that device.
    pub second: Option<(usize, usize)>,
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
    session: Session,
    /// Whether this device currently holds the space (false before a mid-run join).
    joined: bool,
    /// Log number at which this device joined via snapshot (`0` for founding devices).
    joined_at: u64,
    /// Older files, and the length of `made` then.
    kept: Option<(F::Copy, usize)>,
    made: Vec<Made>,
    /// The numbers of own changes that did not apply at some moment.
    blocked: BTreeSet<u64>,
    /// What the last own change did.
    effect: Vec<RowChange>,
    /// The highest end of its log that each other device has shown. Only forgotten when one of the two
    /// returns to older files, so a crash or an older message must not hide it.
    ends: BTreeMap<usize, u64>,
}

struct World<'a, F: Files<'a>> {
    schema: &'a Schema,
    home: usize,
    owner: Option<usize>,
    second: Option<(usize, usize)>,
    initial_members: BTreeMap<PersonKey, Role>,
    initial_devices: BTreeMap<DeviceKey, DeviceRecord>,
    devices: Vec<Device<'a, F>>,
    /// Pairs that can reach each other, the smaller number first.
    contacts: BTreeSet<(usize, usize)>,
    letters: Vec<Letter>,
    /// Somebody has returned to older files, so contradictions are possible.
    returned: bool,
    /// Devices of which the home knows that they were removed. They do not have to agree with the
    /// others anymore.
    removed: BTreeSet<usize>,
    /// Pending accepted `JoinResponse` for a device that was invited and has not joined yet.
    pending_joins: BTreeMap<usize, JoinResponse>,
    /// Who has invited a device, and what the device asks for.
    requests: BTreeMap<usize, (usize, JoinRequest)>,
    /// The number of the last contact of each device.
    contact_numbers: BTreeMap<usize, u64>,
    /// The number of the last card of each person.
    card_numbers: BTreeMap<usize, u64>,
    /// Only goes forward, unlike the files of a device.
    clock: u64,
    /// The time of all devices. It is a millisecond later in each call.
    now_ms: u64,
    /// All epoch keys of this run, in the order in which they were made, to read the messages.
    epoch_keys: Vec<(SpaceTag, EpochKey)>,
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
        let mut initial_members = BTreeMap::new();
        let mut initial_records = Vec::new();
        let mut initial_devices = BTreeMap::new();
        for i in 0..script.devices {
            if script.unjoined == Some(i) {
                continue;
            }
            let role = if i == script.home || script.owner == Some(i) {
                Role::Owner
            } else {
                Role::Writer
            };
            let cert = match script.second {
                Some((second, whose)) if second == i => {
                    DeviceCert::for_device(&r.people[whose], &r.secrets[i])
                }
                _ => {
                    initial_members.insert(r.people[i].public(), role);
                    r.certs[i].clone()
                }
            };
            let rec = DeviceRecord::from_cert(cert);
            initial_devices.insert(rec.device, rec.clone());
            initial_records.push(rec);
        }

        let devices = (0..script.devices)
            .map(|i| {
                let device = r.devices[i];
                let member = member(schema, device);
                let joined = script.unjoined != Some(i);
                let files = if joined {
                    F::create(
                        member,
                        home,
                        initial_members.clone(),
                        initial_records.clone(),
                        r.epoch1_key.clone(),
                    )
                    .map_err(text)?
                } else {
                    F::create_empty(schema).map_err(text)?
                };
                Ok(Device {
                    files,
                    session: new_session(schema, i),
                    joined,
                    joined_at: 0,
                    kept: None,
                    made: Vec::new(),
                    blocked: BTreeSet::new(),
                    effect: Vec::new(),
                    ends: BTreeMap::new(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            schema,
            home: script.home,
            owner: script.owner,
            second: script.second,
            initial_members,
            initial_devices,
            devices,
            contacts: BTreeSet::new(),
            letters: Vec::new(),
            returned: false,
            removed: BTreeSet::new(),
            pending_joins: BTreeMap::new(),
            requests: BTreeMap::new(),
            contact_numbers: BTreeMap::new(),
            card_numbers: BTreeMap::new(),
            clock: 0,
            now_ms: 1,
            epoch_keys: vec![(space_tag(&r.epoch1_key, SPACE), r.epoch1_key.clone())],
            messages: DefaultHasher::new(),
            happened: BTreeMap::new(),
        })
    }

    /// The number of the person whose device it is.
    fn person(&self, device: usize) -> usize {
        match self.second {
            Some((second, whose)) if second == device => whose,
            _ => device,
        }
    }

    fn count(&mut self, name: &'static str) {
        debug_assert!(
            NAMES.contains(&name) || OLD_COPIES.contains(&name) || Y2_NAMES.contains(&name),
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
            } => {
                if !self.devices[*device].joined {
                    return Ok(false);
                }
                return self.call(*device, &Call::Local(change), *trouble);
            }
            Event::Meet(a, b) => {
                if !self.devices[*a].joined || !self.devices[*b].joined {
                    return Ok(false);
                }
                self.meet(*a, *b)?;
            }
            Event::Separate(a, b) => {
                self.contacts.remove(&pair(*a, *b));
                self.letters
                    .retain(|letter| pair(letter.from, letter.to) != pair(*a, *b));
                for (at, partner) in [(*a, *b), (*b, *a)] {
                    if self.devices[at].joined {
                        self.call(at, &Call::Lost(dev(partner)), None)?;
                    }
                }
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
                    if !self.devices[letter.to].joined {
                        return Ok(false);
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
                if !self.devices[*device].joined {
                    return Ok(false);
                }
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
                    self.devices[*at].ends.clear();
                    for device in &mut self.devices {
                        device.ends.remove(at);
                    }
                    return Ok(true);
                }
            }
            Event::SetRole { target, role } => {
                self.set_role(*target, *role)?;
            }
            Event::Invite { by, joiner, role } => {
                self.invite(*by, *joiner, *role)?;
            }
            Event::Join {
                donor,
                joiner,
                beside,
            } => {
                self.join_device(*donor, *joiner, beside.as_ref())?;
            }
            Event::RemoveMember { by, target } => {
                self.remove(*by, *target, true)?;
            }
            Event::RemoveDevice { by, target } => {
                self.remove(*by, *target, false)?;
            }
            Event::Contact(device) => {
                self.new_contact(*device)?;
            }
            Event::Card(device) => {
                self.new_card(*device)?;
            }
            Event::NameSpace(number) => {
                let text = format!("Space {number}");
                let name = Name::new(&text).expect("a good name");
                self.decide_at_home(GovOp::SetSpaceName { name }, "new names of the space")?;
            }
            Event::Hostile {
                attacker,
                target,
                kind,
            } => {
                self.inject_hostile(*attacker, *target, *kind)?;
            }
        }
        Ok(false)
    }

    fn set_role(&mut self, target: usize, role: Role) -> Result {
        if target >= self.devices.len() || self.person(target) == self.home {
            return Ok(());
        }
        let members = self.devices[self.home].files.members().map_err(text)?;
        let person = person_key(self.person(target));
        if !members.contains_key(&person) {
            return Ok(());
        }
        self.decide_at_home(GovOp::SetRole { person, role }, "role changes")
    }

    fn decide_at_home(&mut self, op: GovOp, what: &'static str) -> Result {
        let home = self.home;
        let meta = self.devices[home].files.meta().map_err(text)?;
        if meta.stopped.is_some() {
            return Ok(());
        }
        if self.devices[home].session.has_lost_entries(&meta) {
            return Ok(());
        }
        let op = SignedGovOp::sign(SPACE, person_secret(home), dev(home), meta.next_number, op);
        let dev_home = &mut self.devices[home];
        match dev_home.files.local_gov(&mut dev_home.session, &op) {
            Ok((true, msgs)) => {
                self.count(what);
                self.post(home, msgs);
            }
            Ok((false, _)) => {}
            Err(Error::Device(_)) if self.returned => {}
            Err(err) => return Err(format!("{what} failed: {err}")),
        }
        Ok(())
    }

    /// Look which removals by others have reached the home.
    fn update_removed(&mut self) -> Result<()> {
        let known = self.devices[self.home].files.devices().map_err(text)?;
        let gone = |at: &usize| known.get(&dev(*at)).is_some_and(|device| !device.active);
        self.removed.extend((0..self.devices.len()).filter(gone));
        Ok(())
    }

    /// Whether the device is an owner that can decide now.
    fn can_decide(&mut self, by: usize) -> Result<bool> {
        Ok(self.deciding_role(by)?.is_some_and(|role| role.is_owner()))
    }

    /// The role of the device if it can decide something now. If it is not the home, it knows all
    /// that the home knows.
    fn deciding_role(&mut self, by: usize) -> Result<Option<Role>> {
        self.update_removed()?;
        if by >= self.devices.len() || !self.devices[by].joined || self.removed.contains(&by) {
            return Ok(None);
        }
        let files = &self.devices[by].files;
        let meta = files.meta().map_err(text)?;
        let home = self.devices[self.home].files.meta().map_err(text)?;
        let waits = self.devices[by].session.has_lost_entries(&meta);
        let person = person_key(self.person(by));
        let role = files.members().map_err(text)?.get(&person).copied();
        let can = meta.stopped.is_none()
            && home.stopped.is_none()
            && !waits
            && meta.log_number == home.log_number
            && files.epochs().map_err(text)?.contains_key(&meta.epoch);
        Ok(role.filter(|_| can))
    }

    fn invite(&mut self, by: usize, joiner: usize, role: Role) -> Result {
        if joiner >= self.devices.len()
            || self.devices[joiner].joined
            || self.removed.contains(&joiner)
        {
            return Ok(());
        }
        let by = self.requests.get(&joiner).map_or(by, |(by, _)| *by);
        if !self.can_decide(by)? {
            return Ok(());
        }
        let owner = person_secret(self.person(by));
        if !self.requests.contains_key(&joiner) {
            let device = &mut self.devices[by];
            let request = device.files.invite(
                &device.session,
                owner,
                &secret(joiner),
                person_secret(joiner),
                role,
            );
            let request = request.map_err(|err| format!("invite failed: {err}"))?;
            self.requests.insert(joiner, (by, request));
        }
        self.ask(joiner)
    }

    /// A device that is invited asks again.
    fn ask(&mut self, joiner: usize) -> Result {
        let (by, request) = self.requests[&joiner].clone();
        let owner = person_secret(self.person(by));
        let device = &mut self.devices[by];
        let outcome = match (device.files).redeem(&mut device.session, owner, &request) {
            Ok(outcome) => outcome,
            Err(Error::Device(_)) if self.returned => return Ok(()),
            Err(err) => return Err(format!("the request to join failed: {err}")),
        };
        match outcome.response.status {
            JoinStatus::Accepted => {
                if by != self.home {
                    self.count("invitations by another owner");
                }
                self.pending_joins.insert(joiner, outcome.response);
            }
            JoinStatus::WaitingForHome if by != self.home => {
                self.count("invitations wait for the home");
            }
            // The home did not accept the invitation, because its owner had lost the role.
            JoinStatus::Refused if by != self.home => {}
            status => return Err(format!("the home answers {status:?} to its own invitation")),
        }
        self.post(by, outcome.outgoing);
        Ok(())
    }

    fn new_contact(&mut self, at: usize) -> Result {
        if !self.devices[at].joined {
            return Ok(());
        }
        let device = &mut self.devices[at];
        if device.files.meta().map_err(text)?.stopped.is_some() {
            return Ok(());
        }
        self.clock += 1;
        let (number, messages) = (device.files)
            .new_contact(&mut device.session, &secret(at), self.clock)
            .map_err(|err| format!("a new contact failed: {err}"))?;
        if self.contact_numbers.insert(at, number) >= Some(number) {
            return Err(format!(
                "device {at} uses the number {number} of a contact twice"
            ));
        }
        self.count("new contacts");
        self.post(at, messages);
        Ok(())
    }

    fn new_card(&mut self, at: usize) -> Result {
        if !self.devices[at].joined {
            return Ok(());
        }
        let person = self.person(at);
        let device = &mut self.devices[at];
        if device.files.meta().map_err(text)?.stopped.is_some() {
            return Ok(());
        }
        // The broker knows its last number also if the files of the store are older ones.
        self.clock += 1;
        let number = self.clock;
        let name = Name::new(&format!("Person {number}")).expect("a good name");
        let card = PersonCard::sign(person_secret(person), name, number);
        let messages = device.files.set_card(&mut device.session, &card);
        let messages = messages.map_err(|err| format!("a new name failed: {err}"))?;
        self.card_numbers.insert(person, number);
        self.count("new names of people");
        self.post(at, messages);
        Ok(())
    }

    fn join_device(&mut self, donor: usize, joiner: usize, beside: Option<&Change>) -> Result {
        if donor >= self.devices.len()
            || joiner >= self.devices.len()
            || donor == joiner
            || self.devices[joiner].joined
            || !self.devices[donor].joined
            || self.removed.contains(&donor)
        {
            return Ok(());
        }
        let Some(response) = self.pending_joins.get(&joiner).cloned() else {
            return Ok(());
        };
        let donor_meta = self.devices[donor].files.meta().map_err(text)?;
        if donor_meta.stopped.is_some() {
            return Ok(());
        }
        let Some(pkg) = &response.key_package else {
            return Ok(());
        };
        if donor_meta.epoch != pkg.epoch {
            return Ok(());
        }
        // Donor must have already received AddMember + AddDevice for `joiner`!
        let donor_devices = self.devices[donor].files.devices().map_err(text)?;
        let donor_members = self.devices[donor].files.members().map_err(text)?;
        let active_on_donor = donor_devices
            .get(&dev(joiner))
            .is_some_and(|d| d.active && donor_members.contains_key(&d.person));
        if !active_on_donor {
            return Ok(());
        }

        let joiner_secret = secret(joiner);
        let schema = self.schema;
        self.now_ms += 1;
        let [giving, taking] = (self.devices)
            .get_disjoint_mut([donor, joiner])
            .expect("two different devices");
        giving.session.set_now_ms(self.now_ms);
        let written = taking
            .files
            .join_from(
                (&mut giving.files, &mut giving.session),
                schema,
                &joiner_secret,
                &response,
                beside,
            )
            .map_err(|err| format!("join from donor {donor} to {joiner} failed: {err}"))?;
        let joined_at = self.devices[joiner].files.meta().map_err(text)?.log_number;
        self.devices[joiner].joined = true;
        self.devices[joiner].joined_at = joined_at;
        self.pending_joins.remove(&joiner);
        self.count("mid-run joins");
        if let (Some(change), Some(written)) = (beside, written) {
            if matches!(&written, Ok(done) if matches!(done.outcome, Some(Outcome::Applied(_)))) {
                self.count("changes of the donor during a join");
            }
            self.called(
                donor,
                &Call::Local(change),
                &donor_meta,
                written,
                None,
                None,
            )?;
        }
        Ok(())
    }

    /// Remove the person of `target`, or only this device.
    fn remove(&mut self, by: usize, target: usize, whole_person: bool) -> Result {
        if target == self.home
            || target == by
            || target >= self.devices.len()
            || !self.devices[target].joined
            || self.removed.contains(&target)
        {
            return Ok(());
        }
        let Some(role) = self.deciding_role(by)? else {
            return Ok(());
        };
        let (person, own) = (self.person(target), self.person(by));
        let is_allowed = match whole_person {
            true => role.is_owner() && person != own && person != self.person(self.home),
            false => role.is_owner() || person == own,
        };
        if !is_allowed {
            return Ok(());
        }
        // Keep at least 2 active joined members so honest peers still exchange in the new epoch.
        let stays = |at: &usize| match whole_person {
            true => self.person(*at) != person,
            false => *at != target,
        };
        let active_joined = (0..self.devices.len())
            .filter(|at| self.devices[*at].joined && !self.removed.contains(at) && stays(at))
            .count();
        if active_joined < 2 {
            return Ok(());
        }
        let home = self.home;
        let members = self.devices[by].files.members().map_err(text)?;
        if !members.contains_key(&person_key(person)) {
            return Ok(());
        }
        let number = self.epoch_keys.len() as u64 + 1;
        let mut key = [0xe0; 32];
        key[..8].copy_from_slice(&number.to_le_bytes());
        let key = EpochKey::from_bytes(key);
        let device = &mut self.devices[by];
        let outcome = match device.files.remove(
            &mut device.session,
            person_secret(own),
            person_key(person),
            (!whole_person).then(|| dev(target)),
            key.clone(),
        ) {
            Ok(outcome) => outcome,
            Err(Error::Device(_)) => return Ok(()),
            Err(err) => return Err(format!("a removal failed: {err}")),
        };
        self.epoch_keys.push((space_tag(&key, SPACE), key));
        self.count(match whole_person {
            true => "members removed",
            false => "devices removed",
        });
        if by != home && role.is_owner() {
            self.count("removals by another owner");
        }
        if !role.is_owner() {
            self.count("own devices removed without an owner");
        }
        for at in (0..self.devices.len()).filter(|&at| at != by) {
            // Its own removal has not reached the home yet.
            if self.devices[at].joined
                && !(self.devices[at].files.new_keys().map_err(text)?).is_empty()
            {
                self.count("removals by two at the same time");
                break;
            }
        }
        self.post(by, outcome.outgoing);
        Ok(())
    }

    fn inject_hostile(&mut self, attacker: usize, target: usize, kind: u8) -> Result {
        if attacker == self.home
            || attacker == target
            || attacker >= self.devices.len()
            || target >= self.devices.len()
            || !self.devices[target].joined
        {
            return Ok(());
        }
        let before = self.devices[target].files.meta().map_err(text)?;
        if before.stopped.is_some() {
            return Ok(());
        }
        let epochs = self.devices[target].files.epochs().map_err(text)?;
        let Some(rec) = epochs.get(&before.epoch) else {
            return Ok(());
        };
        let tag = rec.space_tag;
        // Whoever claims to have a key that it does not have never gets it. That only harms itself,
        // but the attackers here are honest in the end.
        let theirs = if self.devices[attacker].joined {
            self.devices[attacker].files.epochs().map_err(text)?
        } else {
            BTreeMap::new()
        };
        let known = (epochs.values().rev())
            .find(|known| known.epoch <= before.epoch && theirs.contains_key(&known.epoch));
        let (have_epoch, have_tag) =
            known.map_or((before.epoch, tag), |known| (known.epoch, known.space_tag));
        let atk_secret = secret(attacker);
        let wire = match kind % 5 {
            0 => {
                // Spoofed Have with fake log_hash & forged HomeCheckpoint signed by attacker.
                let fake_cp = HomeCheckpoint::sign(
                    &atk_secret,
                    SPACE,
                    tag,
                    1,
                    before.log_number.max(1),
                    Hash([0x99; 32]),
                    Hash::default(),
                );
                WireMessage::sign(
                    &atk_secret,
                    Message::Have(Have {
                        space_tag: have_tag,
                        term: 1,
                        epoch: have_epoch,
                        said_ms: 0,
                        log_number: before.log_number.max(1),
                        log_hash: Hash([0x99; 32]),
                        row_hash: Hash([0x88; 32]),
                        checkpoint: Some(fake_cp),
                        seen: BTreeMap::from([(dev(target), 999)]),
                        contacts: BTreeMap::from([(dev(target), 999)]),
                        cards: BTreeMap::new(),
                        asks: true,
                    }),
                )
            }
            1 => {
                // Spoofed Have with real copied checkpoint (if any) + bogus row_hash & seen.
                WireMessage::sign(
                    &atk_secret,
                    Message::Have(Have {
                        space_tag: have_tag,
                        term: 1,
                        epoch: have_epoch,
                        said_ms: 0,
                        log_number: before.log_number,
                        log_hash: before.log_hash,
                        row_hash: Hash([0x77; 32]),
                        checkpoint: before.checkpoint,
                        seen: BTreeMap::from([(dev(target), 999)]),
                        contacts: BTreeMap::from([(dev(target), 999)]),
                        cards: BTreeMap::new(),
                        asks: true,
                    }),
                )
            }
            2 => {
                // Spoofed Have with fake high log_number = 999_999 (attempting to freeze home).
                WireMessage::sign(
                    &atk_secret,
                    Message::Have(Have {
                        space_tag: have_tag,
                        term: 1,
                        epoch: have_epoch,
                        said_ms: 0,
                        log_number: 999_999,
                        log_hash: Hash([0x55; 32]),
                        row_hash: Hash([0x55; 32]),
                        checkpoint: None,
                        seen: BTreeMap::new(),
                        contacts: BTreeMap::new(),
                        cards: BTreeMap::new(),
                        asks: true,
                    }),
                )
            }
            3 => {
                // Fake Entries signed by attacker instead of Home.
                let empty = Change::new(self.schema, vec![]).unwrap();
                let env = Envelope::seal(
                    SPACE,
                    before.epoch,
                    &rec.key,
                    &atk_secret,
                    1,
                    &[LogPayload::Data(empty).encode()],
                )
                .map_err(|e| e.to_string())?;
                let batch = OrderBatch::sign(
                    &atk_secret,
                    SPACE,
                    tag,
                    1,
                    1,
                    Hash::default(),
                    Hash([0xaa; 32]),
                    Hash::default(),
                    vec![OrderedItem::full(env)],
                )
                .map_err(|e| e.to_string())?;
                WireMessage::sign(
                    &atk_secret,
                    Message::Entries(Entries {
                        space_tag: tag,
                        batches: vec![batch],
                    }),
                )
            }
            _ => {
                // Bit-flipped Envelope inside Changes.
                let empty = Change::new(self.schema, vec![]).unwrap();
                let mut env = Envelope::seal(
                    SPACE,
                    before.epoch,
                    &rec.key,
                    &atk_secret,
                    1,
                    &[LogPayload::Data(empty).encode()],
                )
                .map_err(|e| e.to_string())?;
                env.body[0] ^= 0x80;
                WireMessage::sign(
                    &atk_secret,
                    Message::Changes(Changes {
                        space_tag: tag,
                        envelopes: vec![env],
                    }),
                )
            }
        };

        let dev_target = &mut self.devices[target];
        let (result, _) =
            dev_target
                .files
                .call(&mut dev_target.session, &Call::Handle(&wire), None);
        if let Err(err) = result {
            return Err(format!(
                "hostile packet kind {kind} from {attacker} stopped honest device {target}: {err}"
            ));
        }
        let after = self.devices[target].files.meta().map_err(text)?;
        if after.stopped.is_some() {
            return Err(format!(
                "hostile packet kind {kind} from {attacker} set stopped on device {target}"
            ));
        }
        self.count("hostile packets rejected");
        Ok(())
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

    /// Contradictions that a device must notice at once.
    fn noticed(&mut self, at: usize, call: &Call, before: &Meta, after: &Meta) -> Result {
        let is_home = at == self.home;
        // What they really have, and not what the library believes. Somebody who has stopped may have
        // another history.
        let really: Vec<u64> = (self.devices.iter())
            .map(|device| {
                // Without the space, it has no files to read.
                let meta = (device.joined).then(|| device.files.meta().map_err(text));
                let meta = meta.transpose()?.filter(|meta| meta.stopped.is_none());
                Ok(meta.map_or(0, |meta| meta.log_number))
            })
            .collect::<Result<_>>()?;
        let device = &mut self.devices[at];
        if let Call::Handle(wire) = call
            && let Message::Have(have) = &wire.message
            && wire.verify().is_ok()
        {
            // Only active devices update home's `ends` map.
            if let Some(from) = roster().devices.iter().position(|d| *d == wire.from) {
                let verified_end = have
                    .checkpoint
                    .as_ref()
                    .filter(|cp| cp.verify(dev(self.home), SPACE).is_ok())
                    .map_or(0, |cp| cp.log_number);
                let end = device.ends.entry(from).or_default();
                *end = verified_end.max(*end);
            }
        }
        let ordered = matches!(
            call,
            Call::Local(_)
                | Call::Handle(WireMessage {
                    message: Message::Changes(_),
                    ..
                })
        ) && after.log_number > before.log_number;
        let ends = device
            .ends
            .iter()
            .map(|(&from, &end)| end.min(really[from]));
        let end = ends.max().unwrap_or(0);
        if is_home && ordered && end > before.log_number {
            return Err("the home gave out a number although it lacks entries".into());
        }
        if is_home
            && ordered
            && let Call::Handle(wire) = call
            && let Message::Changes(changes) = &wire.message
            && changes.envelopes.iter().any(|env| env.from != wire.from)
        {
            self.count("changes that others brought to the home");
        }
        Ok(())
    }

    /// The device continues with other files, and has forgotten its partners.
    fn reopen(&mut self, at: usize, copy: F::Copy) -> Result {
        let device = &mut self.devices[at];
        device.files = F::open(self.schema, copy).map_err(text)?;
        device.session = new_session(self.schema, at);
        device.session.set_now_ms(self.now_ms);
        self.contacts.retain(|&(a, b)| a != at && b != at);
        Ok(())
    }

    /// Returns whether the device has crashed.
    fn call(&mut self, at: usize, call: &Call, trouble: Option<Trouble>) -> Result<bool> {
        let device = &mut self.devices[at];
        let before = device.files.meta().map_err(text)?;
        self.now_ms += 1;
        device.session.set_now_ms(self.now_ms);
        let (result, crash) = device.files.call(&mut device.session, call, trouble);
        self.called(at, call, &before, result, crash, trouble)
    }

    /// Look at what a call has done. Returns whether the device has crashed.
    fn called(
        &mut self,
        at: usize,
        call: &Call,
        before: &Meta,
        result: frt_sync::errors::Result<Done>,
        crash: Option<(F::Copy, Moment)>,
        trouble: Option<Trouble>,
    ) -> Result<bool> {
        let number = before.next_number;
        if let Err(err) = &result {
            self.allowed(at, err, call, trouble)?;
        }
        if matches!(result, Err(Error::Stop(_))) && crash.is_none() {
            let device = &mut self.devices[at];
            let proof = device.files.proof(&mut device.session).map_err(text)?;
            self.post(at, proof);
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
            let home = &self.devices[self.home].files;
            let entry = home.log(meta.log_number, Limit::count(1)).map_err(text)?;
            if entry.first().map(|entry| entry.hash) != Some(meta.log_hash) {
                return Err(format!("device {at} has another log than the home"));
            }
        }
        if moment.is_none()
            && let Ok(done) = result
        {
            self.noticed(at, call, before, &meta)?;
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
            self.letter_fingerprint(&letter).hash(&mut self.messages);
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
            Error::Device(_) => self.returned && at == self.home && matches!(call, Call::Local(_)),
            _ => false,
        };
        if allowed {
            return Ok(());
        }
        Err(format!("device {at}: {err}"))
    }

    /// Connect all who are active until nobody has anything more to say. Returns them, and who is
    /// connected with whom.
    #[allow(clippy::type_complexity)]
    fn meet_all(&mut self, script: &Script) -> Result<(Vec<usize>, Vec<(usize, usize)>)> {
        let active: Vec<usize> = (0..script.devices)
            .filter(|i| self.devices[*i].joined && !self.removed.contains(i))
            .collect();
        // Whoever has joined with a copy does not have the entries from before, so nobody can get
        // them from there.
        let mut line = active.clone();
        line.sort_by_key(|&at| script.unjoined == Some(at));
        let place = |at| line.iter().position(|&one| one == at);
        let follow = |a, b| place(a).map(|a| a + 1) == place(b);
        let pairs: Vec<_> = active
            .iter()
            .enumerate()
            .flat_map(|(idx, &a)| active[idx + 1..].iter().map(move |&b| (a, b)))
            .filter(|&(a, b)| {
                let other = if a == self.home { Some(b) } else { Some(a) };
                let with_home = a == self.home || b == self.home;
                match script.end {
                    _ if self.returned => true,
                    End::All => true,
                    End::Star => with_home,
                    End::Line => {
                        let removes = |at| {
                            let own = |(second, whose)| at == second || at == whose;
                            script.owner == Some(at) || script.second.is_some_and(own)
                        };
                        follow(a, b) || follow(b, a) || with_home && other.is_some_and(removes)
                    }
                }
            })
            .collect();
        // Drop any stale in-flight messages to/from removed or unjoined devices before settling.
        self.letters.retain(|l| {
            self.devices[l.from].joined
                && self.devices[l.to].joined
                && !self.removed.contains(&l.from)
                && !self.removed.contains(&l.to)
        });
        for &(a, b) in &pairs {
            self.meet(a, b)?;
        }
        self.settle(script.latest_first)?;
        if self.returned {
            for &(a, b) in &pairs {
                self.meet(a, b)?;
            }
            self.settle(script.latest_first)?;
        }
        Ok((active, pairs))
    }

    /// Everybody active is connected, and nothing is lost any more. Then everything must be equal.
    fn finish(&mut self, script: &Script) -> Result<Vec<Option<Content>>> {
        // Some removals reach the home only now.
        let (active, pairs) = loop {
            self.update_removed()?;
            let before = self.removed.len();
            let result = self.meet_all(script)?;
            self.update_removed()?;
            if self.removed.len() == before {
                break result;
            }
        };
        let contents: Vec<Option<Content>> = (self.devices.iter())
            .map(|device| {
                if device.joined {
                    device.files.content().map(Some).map_err(text)
                } else {
                    Ok(None)
                }
            })
            .collect::<Result<Vec<_>>>()?;

        let stops: Vec<Option<Stop>> = contents
            .iter()
            .map(|c| c.as_ref().and_then(stop_of))
            .collect();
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
        let active_all_go_on = active.iter().all(|&i| stops[i].is_none());
        self.check(&active, &contents)?;
        if active_all_go_on {
            self.check_contacts(&active)?;
            self.check_cards(&active)?;
            if !self.returned {
                self.check_requests()?;
                for &at in &active {
                    let carried = self.devices[at].files.carried().map_err(text)?;
                    expect("carried envelopes", &carried, &0)
                        .map_err(|err| format!("device {at}: {err}"))?;
                }
            }
            if self.returned {
                self.count("equal in spite of older files");
            }
            // Nobody active lacks anything, so a contact costs one message in each direction.
            for &(a, b) in &pairs {
                self.meet(a, b)?;
            }
            let count = self.settle(script.latest_first)?;
            expect("number of messages at rest", &count, &(2 * pairs.len()))?;
            self.check_keys(&active)?;
        }
        Ok(contents)
    }

    /// The home has heard from everybody after the last removal, so it keeps no key that arrived.
    fn check_keys(&self, active: &[usize]) -> Result {
        for &at in active {
            let files = &self.devices[at].files;
            if !files.new_keys().map_err(text)?.is_empty() {
                return Err(format!(
                    "device {at} keeps the key of a removal that is over"
                ));
            }
            let meta = files.meta().map_err(text)?;
            let epochs = files.epochs().map_err(text)?;
            let tag = epochs.get(&meta.epoch).map(|epoch| epoch.space_tag);
            expect("epoch key", &tag, &Some(meta.epoch_tag))
                .map_err(|err| format!("device {at}: {err}"))?;
        }
        Ok(())
    }

    /// Everybody knows what everybody wants to be called.
    fn check_cards(&self, active: &[usize]) -> Result {
        let mut expected = None;
        for &at in active {
            let mut cards = self.devices[at].files.cards().map_err(text)?;
            let people: BTreeSet<_> = active.iter().map(|&at| self.person(at)).collect();
            cards.retain(|person, _| people.iter().any(|&at| person_key(at) == *person));
            // A removed device can have chosen a name that nobody heard of.
            let is_sure = |person: usize| {
                let removed = self.removed.iter().any(|&at| self.person(at) == person);
                !self.returned && !removed
            };
            let expected = expected.get_or_insert_with(|| {
                let chosen = |person: usize| match is_sure(person) {
                    true => self.card_numbers.get(&person).copied(),
                    // As with contacts.
                    false => cards.get(&person_key(person)).copied(),
                };
                (people.iter())
                    .filter_map(|&person| Some((person_key(person), chosen(person)?)))
                    .collect()
            });
            expect("names of people", &cards, expected)
                .map_err(|err| format!("device {at}: {err}"))?;
        }
        Ok(())
    }

    /// Everybody knows how to reach everybody.
    fn check_contacts(&self, active: &[usize]) -> Result {
        let mut expected = None;
        for &at in active {
            let files = &self.devices[at].files;
            let mut contacts = files.contacts().map_err(text)?;
            contacts.retain(|device, _| active.iter().any(|&at| dev(at) == *device));
            let expected = expected.get_or_insert_with(|| {
                if self.returned {
                    // A contact can be lost with the files, but everybody agrees.
                    return contacts.clone();
                }
                (active.iter())
                    .filter_map(|&at| Some((dev(at), *self.contact_numbers.get(&at)?)))
                    .collect()
            });
            expect("contacts", &contacts, expected).map_err(|err| format!("device {at}: {err}"))?;
        }
        Ok(())
    }

    /// Whoever is in the log as a device gets an answer.
    fn check_requests(&mut self) -> Result {
        let known = self.devices[self.home].files.devices().map_err(text)?;
        for (joiner, (by, _)) in self.requests.clone() {
            if self.devices[joiner].joined || !known.contains_key(&dev(joiner)) {
                continue;
            }
            if self.can_decide(by)? {
                self.pending_joins.remove(&joiner);
                self.ask(joiner)?;
                if !self.pending_joins.contains_key(&joiner) {
                    return Err(format!("device {joiner} is in the log, but gets no answer"));
                }
            }
        }
        Ok(())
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
            if !self.devices[letter.to].joined {
                continue;
            }
            self.deliver(&letter, None)?;
            count += 1;
            if count > TOO_MANY_MESSAGES {
                return Err("the exchange does not come to rest".into());
            }
        }
        Ok(count)
    }

    /// All active devices that have not stopped have the same log & governance state, and
    /// everything else follows deterministically from it.
    fn check(&mut self, active: &[usize], contents: &[Option<Content>]) -> Result {
        let going_on: Vec<_> = active
            .iter()
            .copied()
            .filter(|&at| contents[at].as_ref().and_then(stop_of).is_none())
            .collect();
        // Pick an initial (non-snapshot-joined) device if available so we have the full log from 1.
        let Some(&base) = going_on
            .iter()
            .find(|&&at| self.devices[at].joined_at == 0)
            .or_else(|| going_on.first())
        else {
            return Ok(());
        };
        let log = &contents[base].as_ref().expect("joined").log;
        let (confirmed, final_members, name) = self.replay(log)?;
        let rows = (confirmed.tables().iter())
            .flat_map(|(table, rows)| rows.values().map(|row| (*table, row)));
        let row_lthash = LtHash16::of(rows);

        for (at, device) in self.devices.iter().enumerate() {
            if !device.joined {
                continue;
            }
            let wrong = |err: String| format!("device {at}: {err}");
            let own = |entry: &&LogEntry| entry.device == dev(at);
            for entry in log.iter().filter(own) {
                if let LogPayload::Data(change) = &entry.payload {
                    let is_same =
                        |made: &Made| (made.number, &made.change) == (entry.device_number, change);
                    if !device.made.iter().any(is_same) {
                        return Err(wrong(format!("it has never made this change: {entry:?}")));
                    }
                }
            }
            if !going_on.contains(&at) {
                continue;
            }

            let content = contents[at].as_ref().expect("joined");
            let meta = content.meta.as_ref().expect("every device has the space");
            let expected_slice = &log[device.joined_at as usize..];
            expect(
                "log",
                &strip_order_sigs(&content.log),
                &strip_order_sigs(expected_slice),
            )
            .map_err(wrong)?;
            expect("log_number", &meta.log_number, &(log.len() as u64)).map_err(wrong)?;
            expect("hash of the rows", &meta.row_lthash, &row_lthash).map_err(wrong)?;
            expect("epoch", &meta.epoch, &final_members.epoch).map_err(wrong)?;
            expect(
                "members",
                &device.files.members().map_err(text)?,
                &final_members.members,
            )
            .map_err(wrong)?;
            expect(
                "devices",
                &device.files.devices().map_err(text)?,
                &final_members.devices,
            )
            .map_err(wrong)?;
            expect("name of the space", &meta.name, &name).map_err(wrong)?;
            // What the home has signed is what this device has computed by itself.
            let state = SpaceState {
                epoch: final_members.epoch,
                epoch_tag: meta.epoch_tag,
                name: name.as_ref(),
                // These runs have no server. See `mailbox.rs`.
                server: None,
                members: &final_members.members,
                devices: &final_members.devices,
                seen: &content.seen,
                rows: row_lthash.digest(),
            };
            let signed = (meta.checkpoint).filter(|cp| cp.log_number == meta.log_number);
            if let Some(signed) = signed {
                expect("signed state", &signed.state, &state.hash()).map_err(wrong)?;
            }

            if going_on.len() == active.len() {
                expect("number of waiting changes", &content.outbox.len(), &0).map_err(wrong)?;
            }
            let mut rows = confirmed.clone();
            for own in &content.outbox {
                let state = match &own.payload {
                    LogPayload::Data(change) => {
                        if !final_members.can_write(dev(at)) {
                            OutboxState::Blocked
                        } else {
                            match apply(&mut rows, change) {
                                Outcome::Applied(effect) => OutboxState::Applied(effect),
                                Outcome::DoesNotApply(_) => OutboxState::Blocked,
                            }
                        }
                    }
                    LogPayload::Governance(_) => OutboxState::Applied(Vec::new()),
                };
                expect("state in the outbox", &own.state, &state).map_err(wrong)?;
            }
            expect("rows", &content.rows, rows.tables()).map_err(wrong)?;

            // Everything that was reported as saved is there exactly once, in order.
            let waiting = content.outbox.iter().map(|own| (own.number, &own.payload));
            let there: Vec<_> = log
                .iter()
                .filter(own)
                .map(|entry| (entry.device_number, &entry.payload))
                .chain(waiting)
                .collect();
            let numbers: Vec<_> = there.iter().map(|(number, _)| *number).collect();
            let expected: Vec<_> = (1..meta.next_number).collect();
            expect("numbers of own changes", &numbers, &expected).map_err(wrong)?;
            for made in device.made.iter().filter(|made| !made.lost) {
                let payload = LogPayload::Data(made.change.clone());
                if !there.contains(&(made.number, &payload)) {
                    return Err(wrong(format!("a saved change is missing: {made:?}")));
                }
            }
        }

        // Verify removed devices never received the final rotated epoch key!
        let final_tag = (contents[base].as_ref().and_then(|c| c.meta.as_ref()))
            .expect("joined")
            .epoch_tag;
        if !self.returned && going_on.contains(&self.home) {
            for &rem in &self.removed {
                let rem_epochs = self.devices[rem].files.epochs().map_err(text)?;
                if (rem_epochs.values()).any(|epoch| epoch.space_tag == final_tag) {
                    return Err(format!(
                        "removed device {rem} received rotated epoch {} key",
                        final_members.epoch
                    ));
                }
            }
        }
        Ok(())
    }

    /// Apply the log to the simple reference (rows + deterministic SpaceMembers).
    fn replay(&mut self, log: &[LogEntry]) -> Result<(Reference<'a>, SpaceMembers, Option<Name>)> {
        let mut rows = Reference::new(self.schema);
        let mut members = SpaceMembers::new(
            SPACE,
            dev(self.home),
            1,
            self.initial_members.clone(),
            self.initial_devices.clone(),
        );
        let mut hash = Hash::default();
        let mut name = None;
        let mut numbers: BTreeMap<DeviceKey, u64> = BTreeMap::new();
        for (number, entry) in (1..).zip(log) {
            let device_number = numbers.entry(entry.device).or_default();
            *device_number += 1;
            let entry_epoch = members.epoch;
            let applied = match &entry.payload {
                LogPayload::Data(change) => {
                    if !members.can_write(entry.device) {
                        false
                    } else {
                        let outcome = apply(&mut rows, change);
                        let author = (roster()
                            .devices
                            .iter()
                            .position(|device| *device == entry.device))
                        .and_then(|at| self.devices.get(at))
                        .ok_or("an entry of an unknown device")?;
                        let was_blocked = author.blocked.contains(&entry.device_number);
                        match &outcome {
                            Outcome::Applied(effect) => {
                                if was_blocked {
                                    self.count("blocked changes applied in the end");
                                }
                                if title_moved(effect) {
                                    self.count("unique values moved");
                                }
                                true
                            }
                            Outcome::DoesNotApply(_) => {
                                self.count("conflicts");
                                false
                            }
                        }
                    }
                }
                LogPayload::Governance(op) => {
                    let applied = members.apply_gov(entry.device, *device_number, op).is_ok();
                    if let (true, GovOp::SetSpaceName { name: new }) = (applied, &op.op) {
                        name = Some(new.clone());
                    }
                    applied
                }
            };
            hash = after_entry(
                hash,
                1,
                entry_epoch,
                entry.device,
                *device_number,
                &entry.payload.encode(),
            );
            let expected = LogEntry {
                number,
                term: 1,
                epoch: entry_epoch,
                device: entry.device,
                device_number: *device_number,
                payload: entry.payload.clone(),
                applied,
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
                        .verify_all(dev(self.home), SPACE)
                        .map_err(|err| format!("invalid OrderBatch at {number}: {err}"))?;
                }
                OrderSigRecord::Ref(head) => {
                    if head == 0 || head >= number {
                        return Err(format!("invalid OrderBatch Ref({head}) at {number}"));
                    }
                }
            }
            expect("entry of the log", &stripped, &expected)?;
        }
        Ok((rows, members, name))
    }

    /// Which of the keys of this run it is, from 1.
    fn tag_to_epoch(&self, tag: SpaceTag) -> u64 {
        let at = self.epoch_keys.iter().position(|(known, _)| *known == tag);
        at.map_or(0, |at| at as u64 + 1)
    }

    fn key_of(&self, tag: SpaceTag) -> &EpochKey {
        let known = self.epoch_keys.iter().find(|(known, _)| *known == tag);
        &known.expect("known epoch key").1
    }

    /// Deterministic semantic fingerprint of a signed encrypted wire letter.
    ///
    /// Production `Envelope::seal` and `EpochKey::generate` always draw OS-random nonces and keys,
    /// so raw ciphertexts and rotated `space_tag`s differ across runs. This verifies signatures
    /// and decrypts using `self.epoch_keys` so `memory` vs `fdb` and repeated seed runs compare
    /// exact protocol semantics.
    fn letter_fingerprint(&self, letter: &Letter) -> Vec<u8> {
        let wire = WireMessage::decode(&letter.bytes).expect("valid wire message");
        wire.verify().expect("valid wire signature");
        let mut out = Vec::new();
        out.extend_from_slice(&(letter.from as u64).to_le_bytes());
        out.extend_from_slice(&(letter.to as u64).to_le_bytes());
        out.extend_from_slice(&wire.from.0);
        match &wire.message {
            Message::Have(have) => {
                out.push(0);
                out.extend_from_slice(&self.tag_to_epoch(have.space_tag).to_le_bytes());
                out.extend_from_slice(&have.term.to_le_bytes());
                out.extend_from_slice(&have.epoch.to_le_bytes());
                out.extend_from_slice(&have.log_number.to_le_bytes());
                out.extend_from_slice(&have.log_hash.0);
                out.extend_from_slice(&have.row_hash.0);
                match &have.checkpoint {
                    Some(cp) => {
                        cp.verify(dev(self.home), SPACE).expect("valid checkpoint");
                        out.push(1);
                        out.extend_from_slice(&self.tag_to_epoch(cp.space_tag).to_le_bytes());
                        out.extend_from_slice(&cp.term.to_le_bytes());
                        out.extend_from_slice(&cp.log_number.to_le_bytes());
                        out.extend_from_slice(&cp.log_hash.0);
                    }
                    None => out.push(0),
                }
                for (d, n) in have.seen.iter().chain(&have.contacts) {
                    out.extend_from_slice(&d.0);
                    out.extend_from_slice(&n.to_le_bytes());
                }
                out.push(have.contacts.len() as u8);
            }
            Message::Changes(changes) => {
                out.push(1);
                out.extend_from_slice(&self.tag_to_epoch(changes.space_tag).to_le_bytes());
                for env in &changes.envelopes {
                    let key = self.key_of(env.space_tag);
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
                out.extend_from_slice(&self.tag_to_epoch(entries.space_tag).to_le_bytes());
                for batch in &entries.batches {
                    out.extend_from_slice(&self.tag_to_epoch(batch.space_tag).to_le_bytes());
                    out.extend_from_slice(&batch.term.to_le_bytes());
                    out.extend_from_slice(&batch.first_number.to_le_bytes());
                    out.extend_from_slice(&batch.before_hash.0);
                    out.extend_from_slice(&batch.after_hash.0);
                    for item in &batch.entries {
                        let key = self.key_of(item.envelope.space_tag);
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
            Message::KeyWrap(kw) => {
                out.push(3);
                out.extend_from_slice(&self.tag_to_epoch(kw.space_tag).to_le_bytes());
                out.extend_from_slice(&self.tag_to_epoch(kw.key.tag).to_le_bytes());
                for notice in &kw.notices {
                    out.extend(notice_fingerprint(notice));
                }
            }
            Message::Contacts(contacts) => {
                out.push(7);
                out.extend_from_slice(&self.tag_to_epoch(contacts.space_tag).to_le_bytes());
                for contact in &contacts.contacts {
                    contact.verify().expect("valid contact");
                    out.extend_from_slice(&contact.device().0);
                    out.extend_from_slice(&contact.number.to_le_bytes());
                }
            }
            Message::RemovedNotice(notice) => {
                out.push(6);
                out.extend(notice_fingerprint(notice));
            }
            other => {
                out.push(255);
                out.extend_from_slice(&other.encode());
            }
        }
        out
    }
}

fn notice_fingerprint(notice: &RemovedNotice) -> Vec<u8> {
    notice.verify().expect("valid notice of a removal");
    let mut out = Vec::new();
    out.extend_from_slice(&notice.space.to_le_bytes());
    out.extend_from_slice(&notice.by.0);
    out.extend_from_slice(&notice.device.0);
    out
}

fn new_session(schema: &Schema, at: usize) -> Session {
    Session::new(Arc::new(schema.clone()), SPACE, secret(at))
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

    if rng.percent(3) {
        return Event::Contact(device);
    }
    // Usually the other owner, if there is one.
    let decider = |rng: &mut Rng| match world.owner {
        Some(owner) if rng.percent(70) => owner,
        _ => world.home,
    };

    // Y2 events: invite, join mid-run (with concurrent writes!), role changes, removals, hostile packets.
    if !old_copies {
        if let Some((j, _)) = world.devices.iter().enumerate().find(|(_, d)| !d.joined) {
            // Later, it only asks again.
            let chance = if world.pending_joins.contains_key(&j) {
                5
            } else {
                18
            };
            if rng.percent(chance) {
                let role = if rng.percent(25) {
                    Role::Reader
                } else {
                    Role::Writer
                };
                let by = decider(rng);
                return Event::Invite {
                    by,
                    joiner: j,
                    role,
                };
            }
            if world.pending_joins.contains_key(&j) && rng.percent(28) {
                // Prefer a non-home donor half the time to exercise outbox reversal!
                let donor = if rng.percent(50) && device != j && world.devices[device].joined {
                    device
                } else {
                    world.home
                };
                let beside = (rng.percent(60)).then(|| random_world_change(rng, world, donor));
                return Event::Join {
                    donor,
                    joiner: j,
                    beside,
                };
            }
        }
        // Two owners who do not know of each other's removal are rare otherwise.
        let waits =
            |at: &Device<'a, MemFiles<'a>>| at.files.new_keys().is_ok_and(|keys| !keys.is_empty());
        if device != world.home && rng.percent(30) && world.devices.iter().any(waits) {
            return Event::RemoveMember {
                by: world.home,
                target: device,
            };
        }
        // Members can remove their own devices.
        if let Some((second, whose)) = world.second
            && rng.percent(3)
        {
            let (by, target) = if rng.percent(50) {
                (whose, second)
            } else {
                (second, whose)
            };
            return Event::RemoveDevice { by, target };
        }
        match rng.below(100) {
            0..4 if device != world.home => {
                let role = match rng.below(3) {
                    0 => Role::Reader,
                    1 => Role::Writer,
                    _ => Role::Owner,
                };
                return Event::SetRole {
                    target: device,
                    role,
                };
            }
            4..7 if device != world.home => {
                let by = decider(rng);
                return if rng.percent(25) {
                    Event::RemoveDevice { by, target: device }
                } else {
                    Event::RemoveMember { by, target: device }
                };
            }
            7..11 if device != world.home && other != device => {
                return Event::Hostile {
                    attacker: device,
                    target: other,
                    kind: rng.below(5) as u8,
                };
            }
            _ => {}
        }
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
        0..20 if other.joined => {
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
    for _ in 0..20 + rng.below(50) {
        // These come in addition, so that everything else happens as often as without them.
        let name = match rng.below(100) {
            0..2 => Some(Event::Card(rng.below(world.devices.len()))),
            2 if !old_copies => Some(Event::NameSpace(rng.next() % 1_000)),
            _ => None,
        };
        for event in name
            .into_iter()
            .chain([random_event(rng, &world, old_copies)])
        {
            script.events.push(event.clone());
            world.happen(&event)?;
        }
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
    let home = dev(script.home);
    for (number, event) in script.events.iter().enumerate() {
        let wrong = |err: String| format!("event {number}: {err}");
        memory.happen(event).map_err(wrong)?;
        let other_files = fdb.happen(event).map_err(wrong)?;
        let fdb_letters: Vec<_> = fdb
            .letters
            .iter()
            .map(|l| fdb.letter_fingerprint(l))
            .collect();
        let mem_letters: Vec<_> = memory
            .letters
            .iter()
            .map(|l| memory.letter_fingerprint(l))
            .collect();
        expect("messages with fdb", &fdb_letters, &mem_letters).map_err(wrong)?;
        if other_files {
            for (fdb_d, mem_d) in fdb.devices.iter().zip(&memory.devices) {
                if !fdb_d.joined || !mem_d.joined {
                    continue;
                }
                let fdb_c = fdb_d.files.content().map(|c| canonical_content(c, home));
                let mem_c = mem_d.files.content().map(|c| canonical_content(c, home));
                expect("content with fdb", &fdb_c, &mem_c).map_err(wrong)?;
            }
        }
    }
    let contents: Vec<_> = memory
        .finish(script)?
        .into_iter()
        .map(|o| o.map(|c| canonical_content(c, home)))
        .collect();
    let fdb_contents: Vec<_> = fdb
        .finish(script)?
        .into_iter()
        .map(|o| o.map(|c| canonical_content(c, home)))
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

fn canonical_content(mut content: Content, home: DeviceKey) -> Content {
    content.log = strip_order_sigs(&content.log);
    if let Some(meta) = &mut content.meta
        && let Some(cp) = &mut meta.checkpoint
    {
        cp.verify(home, SPACE)
            .expect("valid HomeCheckpoint in content");
        // Normalize what depends on the random keys of epochs after verifying.
        cp.space_tag = SpaceTag([0; 32]);
        cp.state = Hash::default();
        cp.home_sig = Signature([0; 64]);
    }
    content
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
const Y2_NAMES: [&str; 15] = [
    "role changes",
    "mid-run joins",
    "changes of the donor during a join",
    "members removed",
    "devices removed",
    "own devices removed without an owner",
    "removals by another owner",
    "removals by two at the same time",
    "invitations wait for the home",
    "invitations by another owner",
    "new contacts",
    "new names of people",
    "new names of the space",
    "hostile packets rejected",
    "changes that others brought to the home",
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
        (NAMES.into_iter().chain(Y2_NAMES).chain(OLD_COPIES))
            .map(|name| (name, self.happened.get(name).copied().unwrap_or(0)))
            .collect()
    }

    /// Everything that did not happen frequently enough.
    pub fn too_rare(&self, old_copies: bool) -> Vec<&'static str> {
        let least = self.runs / if old_copies { 150 } else { 10 };
        (self.all().into_iter())
            .filter(|(name, _)| *name != "stopped: number missing")
            .filter(|(name, _)| old_copies || !OLD_COPIES.contains(name))
            .filter(|(name, _)| !old_copies || !Y2_NAMES.contains(name))
            .filter(|(name, count)| {
                let threshold = if Y2_NAMES.contains(name) {
                    self.runs / 100
                } else {
                    least
                };
                *count < threshold
            })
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

/// 20 to 69 random events across 2 to 6 devices. A failure is shortened and printed as a test.
pub fn run(
    store: StoreKind,
    schema: &Schema,
    seed: u64,
    old_copies: bool,
    counts: &mut Counts,
) -> Result {
    let mut rng = Rng::new(seed);
    let devices = 2 + rng.below(5); // 2 to 6 devices
    let home = rng.below(devices);
    let unjoined = if !old_copies && devices >= 3 && rng.percent(35) {
        // Pick a non-home device to start unjoined and join mid-run!
        let mut j = rng.below(devices);
        if j == home {
            j = (j + 1) % devices;
        }
        Some(j)
    } else {
        None
    };
    let owner = Some(rng.below(devices));
    let owner = owner.filter(|&owner| owner != home && Some(owner) != unjoined && !old_copies);
    // Another device of anybody who is there from the beginning.
    let pair = (rng.below(devices), rng.below(devices));
    let is_pair = |(second, whose)| {
        second != whose
            && second != home
            && Some(second) != owner
            && Some(second) != unjoined
            && Some(whose) != unjoined
    };
    let second = Some(pair).filter(|&pair| !old_copies && devices >= 3 && is_pair(pair));
    let mut script = Script {
        devices,
        home,
        owner,
        second,
        end: *rng.pick(&[End::All, End::Star, End::Line]),
        latest_first: rng.percent(30),
        unjoined,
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
            end: End::All,
            latest_first: false,
            unjoined: None,
            owner: None,
            second: None,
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
        assert_eq!(change.steps()[0].set, []);
        let test = rust_test(5, StoreKind::Memory, &short);
        assert!(test.contains("Event::Meet(0, 2)"), "{test}");
    }

    /// From seed 1945.
    #[test]
    fn seed_1945_memory() {
        let key = || Key(vec![Value::UInt64(1), Value::Text("\0".into())]);
        let step = |op| Event::Change {
            device: 1,
            change: change(vec![Step {
                table: TableNo(2),
                key: key(),
                op,
                set: vec![],
                add: vec![],
                expect: vec![],
            }]),
            trouble: None,
        };
        let invite = || Event::Invite {
            by: 1,
            joiner: 0,
            role: Role::Writer,
        };
        let script = Script {
            devices: 5,
            home: 1,
            end: End::Line,
            latest_first: true,
            unjoined: Some(0),
            owner: None,
            second: None,
            events: vec![
                step(Op::Insert),
                invite(),
                Event::RemoveMember { by: 1, target: 2 },
                step(Op::Delete),
                invite(),
                Event::Join {
                    donor: 1,
                    joiner: 0,
                    beside: None,
                },
                Event::Card(4),
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    #[test]
    fn seed_71_memory() {
        let script = Script {
            devices: 5,
            home: 3,
            end: End::Star,
            latest_first: false,
            unjoined: None,
            owner: None,
            second: None,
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

    #[test]
    fn seed_345_memory() {
        let script = Script {
            devices: 2,
            home: 0,
            end: End::Star,
            latest_first: false,
            unjoined: None,
            owner: None,
            second: None,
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

    #[test]
    fn seed_8914_memory() {
        let script = Script {
            devices: 3,
            home: 2,
            end: End::All,
            latest_first: false,
            unjoined: None,
            owner: None,
            second: None,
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

    /// Both asked for what the other one was already sending, without an end.
    #[test]
    fn seed_32_questions_overtake_their_answers() {
        let script = Script {
            devices: 3,
            home: 2,
            end: End::All,
            latest_first: true,
            unjoined: Some(0),
            owner: None,
            second: None,
            events: vec![insert(2), Event::Contact(2)],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    /// The owner has told only the home about its new key.
    ///
    /// From seed 10291.
    #[test]
    fn seed_10291_memory() {
        let script = Script {
            devices: 4,
            home: 2,
            end: End::All,
            latest_first: true,
            unjoined: None,
            owner: Some(1),
            second: None,
            events: vec![
                Event::Change {
                    device: 2,
                    change: change(vec![Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(2)]),
                        op: Op::Insert,
                        set: vec![
                            (ColumnNo(4), Value::Bool(false)),
                            (ColumnNo(5), Value::Int64(1)),
                        ],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Change {
                    device: 1,
                    change: change(vec![Step {
                        table: TableNo(0),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(2)]),
                        op: Op::Insert,
                        set: vec![(ColumnNo(2), Value::Text("ä".into()))],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Meet(2, 1),
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: Some(Trouble::Failure(0)),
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
                Event::RemoveMember { by: 1, target: 3 },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 1,
                    again: true,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 2,
                    again: false,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Deliver {
                    letter: 9,
                    again: false,
                    trouble: None,
                },
                Event::Meet(0, 1),
                Event::RemoveMember { by: 2, target: 1 },
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
    }

    /// The home has got its own key, but not those of the others.
    ///
    /// From seed 14871.
    #[test]
    fn seed_14871_memory() {
        let script = Script {
            devices: 4,
            home: 2,
            end: End::Star,
            latest_first: true,
            unjoined: None,
            owner: Some(0),
            second: None,
            events: vec![
                Event::Contact(2),
                Event::Meet(0, 2),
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
                    device: 0,
                    change: change(vec![Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(3)]),
                        op: Op::Insert,
                        set: vec![
                            (ColumnNo(4), Value::Bool(false)),
                            (ColumnNo(5), Value::Int64(2)),
                        ],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Contact(0),
                Event::RemoveMember { by: 0, target: 1 },
                Event::Meet(2, 3),
                Event::Change {
                    device: 0,
                    change: change(vec![Step {
                        table: TableNo(1),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(3)]),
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
                Event::Deliver {
                    letter: 7,
                    again: false,
                    trouble: None,
                },
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
    }

    /// The home told everybody about the new epoch, but they did not have the key.
    #[test]
    fn seed_40071_everybody_gets_the_key_of_another_owner() {
        let script = Script {
            devices: 4,
            home: 1,
            end: End::Star,
            latest_first: false,
            unjoined: None,
            owner: Some(3),
            second: None,
            events: vec![Event::RemoveMember { by: 3, target: 2 }],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    /// The home got the removal again and again before its key.
    #[test]
    fn seed_55_a_removal_overtakes_its_key() {
        let script = Script {
            devices: 5,
            home: 1,
            end: End::All,
            latest_first: true,
            unjoined: None,
            owner: Some(0),
            second: None,
            events: vec![Event::RemoveMember { by: 0, target: 2 }],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    #[test]
    fn seed_3_snapshot_joiner_meets_lagging_peer() {
        let script = Script {
            devices: 5,
            home: 1,
            end: End::All,
            latest_first: false,
            unjoined: Some(2),
            owner: None,
            second: None,
            events: vec![
                Event::Invite {
                    by: 1,
                    joiner: 2,
                    role: Role::Writer,
                },
                Event::Join {
                    donor: 1,
                    joiner: 2,
                    beside: None,
                },
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    #[test]
    fn seed_74_out_of_order_multi_epoch_key_wraps() {
        let script = Script {
            devices: 5,
            home: 0,
            end: End::Star,
            latest_first: true,
            unjoined: None,
            owner: None,
            second: None,
            events: vec![
                Event::RemoveMember { by: 0, target: 2 },
                Event::RemoveMember { by: 0, target: 3 },
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    #[test]
    fn seed_21_lifo_entries_with_epoch_rotation() {
        let script = Script {
            devices: 5,
            home: 4,
            end: End::All,
            latest_first: true,
            unjoined: Some(2),
            owner: None,
            second: None,
            events: vec![
                Event::Invite {
                    by: 4,
                    joiner: 2,
                    role: Role::Writer,
                },
                Event::Change {
                    device: 0,
                    change: change(vec![Step {
                        table: TableNo(0),
                        key: Key(vec![Value::UInt64(1), Value::UInt64(2)]),
                        op: Op::Insert,
                        set: vec![(ColumnNo(2), Value::Text("a".into()))],
                        add: vec![],
                        expect: vec![],
                    }]),
                    trouble: None,
                },
                Event::Join {
                    donor: 4,
                    joiner: 2,
                    beside: None,
                },
                Event::RemoveMember { by: 4, target: 2 },
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    /// The home sent the key and asked for the change at the same time. The question was faster,
    /// and without the key there was only another question to answer it with.
    ///
    /// From seed 197.
    #[test]
    fn seed_197_no_questions_before_the_key_has_arrived() {
        let script = Script {
            devices: 4,
            home: 0,
            end: End::All,
            latest_first: true,
            unjoined: None,
            owner: None,
            second: None,
            events: vec![
                Event::Contact(0),
                Event::RemoveMember { by: 0, target: 1 },
                Event::Change {
                    device: 3,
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
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    /// Whoever had invited the device was not an owner anymore when it joined, so it refused the
    /// space.
    ///
    /// From seed 17686.
    #[test]
    fn seed_17686_the_one_who_invites_may_lose_the_role() {
        let deliver = || Event::Deliver {
            letter: 0,
            again: false,
            trouble: None,
        };
        let invite = || Event::Invite {
            by: 2,
            joiner: 5,
            role: Role::Writer,
        };
        let mut events = vec![Event::Meet(2, 0), deliver(), deliver(), invite()];
        events.extend((0..6).map(|_| deliver()));
        events.extend([
            invite(),
            Event::SetRole {
                target: 2,
                role: Role::Reader,
            },
            Event::Join {
                donor: 0,
                joiner: 5,
                beside: None,
            },
        ]);
        let script = Script {
            devices: 6,
            home: 0,
            end: End::Star,
            latest_first: false,
            unjoined: Some(5),
            owner: Some(2),
            second: None,
            events,
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
        replay(StoreKind::Fdb, &tables::schema(), &script).unwrap();
    }

    /// From seed 880982. A device overtakes the one that it has its entries from. Its partner must
    /// recognize the tag, and ask for the key that it lacks itself.
    #[test]
    fn a_partner_that_was_overtaken_gets_the_key() {
        let script = Script {
            devices: 6,
            home: 1,
            end: End::Line,
            latest_first: true,
            unjoined: None,
            owner: None,
            second: None,
            events: vec![
                Event::Meet(1, 5),
                Event::RemoveMember { by: 1, target: 0 },
                Event::SetRole {
                    target: 5,
                    role: Role::Owner,
                },
                Event::Contact(5),
                Event::RemoveMember { by: 1, target: 5 },
                Event::Deliver {
                    letter: 0,
                    again: false,
                    trouble: None,
                },
                Event::Meet(4, 1),
                Event::Lose { letter: 0 },
                Event::Lose { letter: 4 },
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
                Event::Separate(1, 4),
            ],
        };
        replay(StoreKind::Memory, &tables::schema(), &script).unwrap();
    }
}
