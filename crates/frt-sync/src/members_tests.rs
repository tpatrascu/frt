//! Tests for keys, notices of removal and contacts that have to wait for somebody, and for owners
//! that are not the home.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::change::{Change, Step};
use crate::contact::Contact;
use crate::crypto::{ConnectionSecret, DeviceKey, DeviceSecret, EpochKey, PersonSecret, SpaceTag};
use crate::decide::{Decided, Draft, Wish};
use crate::envelope::WrappedKey;
use crate::errors::{Error, Result};
use crate::exchange::{Outgoing, Session};
use crate::governance::{DeviceRecord, GovOp, Role, SignedGovOp};
use crate::identity::{DeviceCert, INVITATION_SECS, JoinRequest, invitation};
use crate::join::{
    AdmissionOutcome, NewInvitation, RemovalOutcome, create_invitation, join_in_memory,
    redeem_invitation, remove_device, remove_member,
};
use crate::message::{
    Entries, JoinStatus, KeyWrap, MAX_CONTACTS, Message, RemovedNotice, WireMessage,
};
use crate::ordered::{Member, OrderSigRecord, decode_order_sig};
use crate::schema::Schema;
use crate::test_tables::{TASKS, insert, schema, task_key};
use crate::tx::{Limit, Meta, Records, Tx};
use crate::tx_mem::MemTx;

pub(crate) const SPACE: u64 = 7;
pub(crate) const NOW: u64 = 1_700_000_000;
pub(crate) const HOME: usize = 0;

pub(crate) fn person(at: usize) -> PersonSecret {
    PersonSecret::from_seed([100 + at as u8; 32])
}

pub(crate) fn secret(at: usize) -> DeviceSecret {
    DeviceSecret::from_seed([at as u8; 32])
}

pub(crate) fn dev(at: usize) -> DeviceKey {
    secret(at).public()
}

pub(crate) fn contact(at: usize, number: u64) -> Contact {
    let connection = ConnectionSecret::from_seed([number as u8; 32]).public();
    Contact::sign(&secret(at), connection, vec![], number).unwrap()
}

pub(crate) struct Net<'a> {
    pub(crate) schema: &'a Schema,
    /// The person of each device.
    pub(crate) people: Vec<usize>,
    pub(crate) txs: Vec<MemTx<'a>>,
    pub(crate) sessions: Vec<Session>,
    pub(crate) letters: VecDeque<(usize, usize, WireMessage)>,
    /// The latest message arrives first.
    pub(crate) latest_first: bool,
}

impl<'a> Net<'a> {
    /// One person with one device for each role. The first one is the home.
    pub(crate) fn new(schema: &'a Schema, roles: &[Role]) -> Self {
        Self::with_people(schema, roles, (0..roles.len()).collect())
    }

    /// `people` has a person for each device.
    pub(crate) fn with_people(schema: &'a Schema, roles: &[Role], people: Vec<usize>) -> Self {
        let members: BTreeMap<_, _> = (roles.iter().enumerate())
            .map(|(at, &role)| (person(at).public(), role))
            .collect();
        let cert = |(at, &who): (usize, &usize)| DeviceCert::for_device(&person(who), &secret(at));
        let devices: Vec<_> = (people.iter().enumerate())
            .map(|device| DeviceRecord::from_cert(cert(device)))
            .collect();
        let all = 0..people.len();
        let mut net = Self {
            schema,
            people: people.clone(),
            txs: Vec::new(),
            sessions: Vec::new(),
            letters: VecDeque::new(),
            latest_first: false,
        };
        for at in all {
            net.add_empty(at);
            let member = net.member(at);
            let key = EpochKey::from_bytes([0x55; 32]);
            let (members, devices) = (members.clone(), devices.clone());
            (member.create_with_roster(&mut net.txs[at], dev(HOME), members, devices, key))
                .unwrap();
        }
        net
    }

    /// A device without the space.
    pub(crate) fn add_empty(&mut self, at: usize) {
        assert_eq!(at, self.txs.len());
        self.txs.push(MemTx::new(self.schema));
        self.sessions.push(self.session(at));
    }

    pub(crate) fn member(&self, at: usize) -> Member<'a> {
        Member {
            schema: self.schema,
            space: SPACE,
            device: dev(at),
        }
    }

    pub(crate) fn session(&self, at: usize) -> Session {
        Session::new(Arc::new(self.schema.clone()), SPACE, secret(at))
    }

    /// Everybody forgets what is not in the database, and all messages are lost.
    pub(crate) fn restart(&mut self) {
        self.letters.clear();
        self.sessions = (0..self.txs.len()).map(|at| self.session(at)).collect();
    }

    pub(crate) fn post(&mut self, from: usize, messages: Vec<Outgoing>) {
        for Outgoing { to, message } in messages {
            let to = (0..self.txs.len()).find(|&at| dev(at) == to).unwrap();
            let message = WireMessage::decode(&message.encode()).unwrap();
            self.letters.push_back((from, to, message));
        }
    }

    /// Two devices reach each other until nobody has anything more to say. Returns the number of
    /// messages, with those of everybody else that they are connected to.
    pub(crate) fn meet(&mut self, a: usize, b: usize) -> usize {
        for (from, to) in [(a, b), (b, a)] {
            let messages = self.sessions[from]
                .connect(&self.txs[from], dev(to))
                .unwrap();
            self.post(from, messages);
        }
        self.settle()
    }

    pub(crate) fn settle(&mut self) -> usize {
        let count = self.deliver(1_000);
        assert!(count < 1_000, "the exchange does not come to rest");
        count
    }

    /// Some of the messages arrive. Returns how many.
    pub(crate) fn deliver(&mut self, most: usize) -> usize {
        let mut count = 0;
        while count < most
            && let Some((_, to, message)) = if self.latest_first {
                self.letters.pop_back()
            } else {
                self.letters.pop_front()
            }
        {
            let answers = self.sessions[to]
                .handle(&mut self.txs[to], &message)
                .unwrap();
            self.post(to, answers);
            count += 1;
        }
        count
    }

    pub(crate) fn local(&mut self, at: usize, step: Step) {
        let change = Change::new(self.schema, vec![step]).unwrap();
        let (_, messages) = (self.sessions[at].local(&mut self.txs[at], &change)).unwrap();
        self.post(at, messages);
    }

    /// Only for people whose device has the same number.
    /// The home decides it, and everybody hears of it.
    fn enter_server(&mut self, server: &crate::server::Server) {
        let wish = Wish::SetServer {
            server: Some(server.clone()),
        };
        let who = person(self.people[HOME]);
        let (session, tx) = (&mut self.sessions[HOME], &mut self.txs[HOME]);
        let draft = Draft::new(session, tx, &wish).unwrap();
        let signed = draft.sign(&who);
        let Decided::Saved(outgoing) = draft.save(session, tx, signed).unwrap() else {
            panic!("nobody else decides anything");
        };
        self.post(HOME, outgoing);
        self.settle();
    }

    pub(crate) fn remove(&mut self, by: usize, target: usize) -> Result<RemovalOutcome> {
        self.remove_person(by, target)
    }

    pub(crate) fn remove_person(&mut self, by: usize, target: usize) -> Result<RemovalOutcome> {
        let who = person(self.people[by]);
        let (session, tx) = (&mut self.sessions[by], &mut self.txs[by]);
        let outcome = remove_member(session, tx, &who, person(target).public())?;
        self.post(by, outcome.outgoing.clone());
        Ok(outcome)
    }

    pub(crate) fn remove_device(&mut self, by: usize, target: usize) -> Result<RemovalOutcome> {
        let (who, whose) = (person(self.people[by]), person(self.people[target]));
        let (session, tx) = (&mut self.sessions[by], &mut self.txs[by]);
        let outcome = remove_device(session, tx, &who, whose.public(), dev(target))?;
        self.post(by, outcome.outgoing.clone());
        Ok(outcome)
    }

    pub(crate) fn is_active(&self, at: usize) -> bool {
        self.txs[HOME].devices().unwrap()[&dev(at)].active
    }

    pub(crate) fn invite(&mut self, by: usize, joiner: usize) -> JoinRequest {
        let sample = invitation();
        let new = NewInvitation {
            space_name: "S".into(),
            role: Some(Role::Writer),
            expires: NOW + INVITATION_SECS,
            database: sample.database,
            connection: sample.connection,
            addresses: sample.addresses,
        };
        let owner = person(by).public();
        let invitation = create_invitation(&mut self.txs[by], SPACE, owner, dev(by), new).unwrap();
        let cert = DeviceCert::for_device(&person(joiner), &secret(joiner));
        JoinRequest::create(&invitation, &secret(joiner), cert).unwrap()
    }

    /// An invitation of the device `by` for another device of its person, which `person_of` uses.
    fn invite_own(&mut self, by: usize, joiner: usize, person_of: usize) -> JoinRequest {
        let sample = invitation();
        let new = NewInvitation {
            space_name: "S".into(),
            role: None,
            expires: NOW + INVITATION_SECS,
            database: sample.database,
            connection: sample.connection,
            addresses: sample.addresses,
        };
        let who = person(self.people[by]).public();
        let invitation = create_invitation(&mut self.txs[by], SPACE, who, dev(by), new).unwrap();
        let cert = DeviceCert::for_device(&person(person_of), &secret(joiner));
        JoinRequest::create(&invitation, &secret(joiner), cert).unwrap()
    }

    pub(crate) fn redeem(&mut self, by: usize, request: &JoinRequest) -> AdmissionOutcome {
        let (session, tx) = (&mut self.sessions[by], &mut self.txs[by]);
        let outcome = redeem_invitation(session, tx, &person(by), request, NOW).unwrap();
        self.post(by, outcome.outgoing.clone());
        outcome
    }

    pub(crate) fn meta(&self, at: usize) -> Meta {
        self.txs[at].meta().unwrap().unwrap()
    }

    /// The epochs of which the device has the key.
    pub(crate) fn epochs(&self, at: usize) -> Vec<u64> {
        self.txs[at].epochs().unwrap().into_keys().collect()
    }

    /// How many own removals a device still has a key for.
    pub(crate) fn waiting(&self, at: usize) -> usize {
        self.txs[at].new_keys().unwrap().len()
    }

    pub(crate) fn has_row(&self, at: usize, id: u64) -> bool {
        self.txs[at].get(TASKS, &task_key(id)).unwrap().is_some()
    }

    pub(crate) fn contacts(&self, at: usize) -> BTreeMap<DeviceKey, u64> {
        let contacts = self.txs[at].contacts().unwrap().into_iter();
        contacts
            .map(|(device, contact)| (device, contact.number))
            .collect()
    }
}

use Role::{Owner, Reader, Writer};

/// Of the random test. Signatures take long in a debug build.
const RUNS: u64 = if cfg!(debug_assertions) { 15 } else { 1_000 };

#[test]
fn a_key_waits_for_somebody_who_is_away() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    net.remove(HOME, 3).unwrap();
    // Only the database remembers it.
    net.restart();
    net.meet(HOME, 1);
    assert_eq!(net.epochs(1), [1, 2]);

    // Another removal meanwhile. Each key comes in its turn.
    net.restart();
    net.remove(HOME, 1).unwrap();
    net.local(HOME, insert(1, "a"));
    net.restart();
    net.meet(HOME, 2);
    assert_eq!(net.epochs(2), [1, 2, 3]);
    assert!(net.has_row(2, 1));
    assert_eq!(net.meet(HOME, 2), 2);
}

#[test]
fn somebody_who_was_removed_is_told_after_a_restart() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    let notice = net.remove(HOME, 2).unwrap().notices[&dev(2)].clone();
    for _ in 0..2 {
        net.restart();
        net.meet(HOME, 2);
        assert_eq!(net.sessions[2].received_removal(), Some(&notice));
        assert_eq!(net.epochs(2), [1]);
    }
}

#[test]
fn an_owner_removes_two_while_the_home_is_away() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Owner, Writer, Writer, Writer]);
        net.latest_first = latest_first;
        net.remove(1, 3).unwrap();
        net.remove(1, 4).unwrap();
        // Nobody else has decided anything yet.
        assert_eq!((net.meta(1).epoch, net.meta(1).log_number), (1, 0));
        assert_eq!((net.epochs(1), net.waiting(1)), (vec![1], 2));
        net.restart();
        net.meet(1, HOME);
        assert_eq!(net.epochs(HOME), [1, 2, 3]);
        assert_eq!(net.meta(HOME).epoch, 3);
        // The owner does not have to be there anymore.
        net.restart();
        net.meet(HOME, 2);
        assert_eq!(net.epochs(2), [1, 2, 3]);
        net.meet(HOME, 1);
        assert_eq!((net.epochs(1), net.waiting(1)), (vec![1, 2, 3], 0));
        for removed in [3, 4] {
            net.meet(HOME, removed);
            assert!(net.sessions[removed].received_removal().is_some());
            assert_eq!(net.epochs(removed), [1]);
        }
        net.local(2, insert(1, "a"));
        net.settle();
        net.meet(HOME, 1);
        assert!(net.has_row(1, 1));
    }
}

#[test]
fn a_key_for_somebody_who_is_away_does_not_hide_a_later_one() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer, Writer]);
    net.meet(1, HOME);
    for removed in [3, 4] {
        net.remove(HOME, removed).unwrap();
        net.settle();
    }
    // Device 2 has none of them yet.
    assert_eq!(net.epochs(1), [1, 2, 3]);
    net.local(1, insert(1, "a"));
    net.settle();
    net.meet(2, HOME);
    assert!(net.has_row(2, 1));
    assert_eq!(net.epochs(2), [1, 2, 3]);
}

/// Whoever is connected to the home gets the key without asking for it.
#[test]
fn a_removal_by_another_owner_reaches_everybody_who_is_connected() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Writer, Writer, Owner, Writer, Writer]);
        net.latest_first = latest_first;
        net.meet(1, HOME);
        net.meet(4, HOME);
        net.meet(2, HOME);
        net.remove(2, 3).unwrap();
        net.settle();
        for at in [HOME, 1, 2, 4] {
            assert_eq!(net.meta(at).log_number, 1, "device {at}");
            assert_eq!(net.epochs(at), [1, 2], "device {at}");
        }
        assert_eq!(net.waiting(2), 0);
    }
}

#[test]
fn a_removal_without_its_key_does_not_stop_the_home() {
    let schema = schema();
    let mut net = Net::with_people(&schema, &[Owner, Writer, Writer], vec![0, 1, 2, 2]);
    let op = GovOp::RemoveDevice {
        person: person(2).public(),
        device: dev(3),
        new_tag: SpaceTag([9; 32]),
    };
    let op = SignedGovOp::sign(SPACE, &person(2), dev(2), 1, op);
    let (applied, _) = (net.sessions[2].local_gov(&mut net.txs[2], &op)).unwrap();
    assert!(applied);
    net.meet(HOME, 2);
    assert_eq!(net.meta(HOME).log_number, 0);
    // Everybody else goes on.
    net.local(1, insert(1, "a"));
    net.meet(HOME, 1);
    net.local(HOME, insert(2, "b"));
    net.settle();
    assert!(net.has_row(HOME, 1) && net.has_row(1, 2));
}

/// Any member can pass on a removal that the home has signed, long before its key arrives. Whoever gets
/// it cannot send anything in the new epoch, but still talks to others, and takes the key from the home,
/// also after a restart of both.
#[test]
fn a_removal_that_arrives_long_before_its_key_stops_nobody() {
    let schema = schema();
    for restarts in [false, true] {
        let mut net = Net::new(&schema, &[Owner, Writer, Reader, Writer]);
        net.local(1, insert(1, "a"));
        net.meet(HOME, 1);
        net.meet(HOME, 2);
        net.remove(HOME, 3).unwrap();
        // The home has told the reader and the writer of it, but only the reader hears it.
        net.letters.retain(|&(_, to, _)| to != 1);
        net.meet(HOME, 2);
        assert_eq!(net.meta(2).epoch, 2);

        let log = net.txs[2].log(1, Limit::NONE).unwrap();
        let batches = (log.iter().skip(1))
            .filter_map(|entry| match decode_order_sig(entry.order_sig.as_ref()?) {
                Ok(OrderSigRecord::Batch(batch)) => Some(*batch),
                _ => None,
            })
            .collect();
        let space_tag = net.txs[1].epochs().unwrap()[&1].space_tag;
        let entries = Message::Entries(Entries { space_tag, batches });
        let relayed = WireMessage::sign(&secret(2), entries);
        // No answer reaches the reader, who would have to give the key.
        (net.sessions[1].handle(&mut net.txs[1], &relayed)).unwrap();
        assert_eq!((net.meta(1).epoch, net.epochs(1)), (2, vec![1]));

        // Its user can go on. The change waits for the key.
        net.local(1, insert(3, "c"));
        net.local(HOME, insert(2, "b"));
        net.letters.clear();
        if restarts {
            net.restart();
        }
        net.meet(HOME, 1);
        assert_eq!(net.epochs(1), [1, 2]);
        assert!(net.has_row(1, 2) && net.has_row(HOME, 3));
        assert_eq!(net.waiting(1), 0);
    }
}

/// The laptop was stolen, and no owner is needed. The role of the member does not matter.
#[test]
fn a_member_removes_a_lost_device_of_its_own() {
    for (role, latest_first) in [(Reader, false), (Writer, false), (Writer, true)] {
        let schema = schema();
        let (phone, laptop, other) = (1, 2, 3);
        let mut net = Net::with_people(&schema, &[Owner, role, Writer], vec![0, 1, 1, 2]);
        net.latest_first = latest_first;
        for at in [laptop, other] {
            net.meet(at, HOME);
        }
        net.remove_device(phone, laptop).unwrap();
        assert!(net.is_active(laptop), "the home has not heard of it");
        net.meet(phone, HOME);
        assert!(!net.is_active(laptop));
        for at in [HOME, phone, other] {
            assert_eq!(net.epochs(at), [1, 2], "device {at}");
        }
        assert!(net.sessions[laptop].received_removal().is_some());

        // Nothing new reaches the laptop, and nothing comes from it.
        net.local(HOME, insert(1, "a"));
        net.local(other, insert(2, "b"));
        if role.can_write() {
            net.local(laptop, insert(3, "c"));
        }
        net.settle();
        for at in [HOME, phone, other] {
            net.meet(laptop, at);
            assert_eq!([1, 2, 3].map(|id| net.has_row(at, id)), [true, true, false]);
        }
        assert_eq!(net.epochs(laptop), [1]);
        assert!(!net.has_row(laptop, 1) && !net.has_row(laptop, 2));
    }
}

#[test]
fn nobody_but_an_owner_removes_devices_of_others() {
    let schema = schema();
    let mut net = Net::with_people(&schema, &[Owner, Writer, Writer], vec![0, 1, 1, 2]);
    let refused = |result: Result<RemovalOutcome>| matches!(result, Err(Error::Device(_)));
    assert!(refused(net.remove_device(1, 3)));
    assert!(refused(net.remove_device(1, HOME)));
    assert!(refused(net.remove(3, 1)));
    // It would know the new key.
    assert!(refused(net.remove_device(1, 1)));
    assert!(refused(net.remove_device(HOME, HOME)));
    for at in 0..4 {
        assert_eq!((net.meta(at).next_number, net.waiting(at)), (1, 0));
    }
    // Without the home, nothing would go on.
    let mut two = Net::new(&schema, &[Owner, Owner]);
    assert!(refused(two.remove(1, HOME)) && refused(two.remove_device(1, HOME)));
    // An owner removes any device, and the person stays with the others.
    net.remove_device(HOME, 2).unwrap();
    net.meet(1, HOME);
    assert!(net.is_active(1) && !net.is_active(2));
}

/// Any member may pass on keys, but only the removal in the log says which one is right.
#[test]
fn a_false_key_is_never_taken() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    let false_key = |net: &mut Net, to: usize| {
        let key = EpochKey::from_bytes([9; 32]);
        let key = WrappedKey::seal(SPACE, &key, dev(to), secret(to).x25519_public()).unwrap();
        let wrap = KeyWrap {
            space_tag: net.txs[1].epochs().unwrap()[&1].space_tag,
            key,
            notices: vec![RemovedNotice::sign(&person(1), SPACE, dev(3))],
        };
        let message = WireMessage::sign(&secret(1), Message::KeyWrap(wrap));
        net.letters.push_back((1, to, message));
        net.settle();
    };
    for to in [HOME, 2] {
        false_key(&mut net, to);
    }
    net.remove(HOME, 3).unwrap();
    false_key(&mut net, HOME);
    for (from, to) in [(2, HOME), (HOME, 2)] {
        let messages = (net.sessions[from].connect(&net.txs[from], dev(to))).unwrap();
        net.post(from, messages);
    }
    while net.meta(2).epoch == 1 {
        assert_eq!(net.deliver(1), 1);
    }
    // Now it has the removal, and the right key is still on its way.
    assert_eq!(net.epochs(2), [1]);
    let rest = std::mem::take(&mut net.letters);
    false_key(&mut net, 2);
    assert_eq!(net.epochs(2), [1]);
    net.letters = rest;
    net.settle();
    let right = net.txs[HOME].epochs().unwrap();
    assert_eq!(net.txs[2].epochs().unwrap(), right);
    assert_eq!(right[&2].space_tag, net.meta(HOME).epoch_tag);
    // Nor does the home keep what somebody says who may not say it.
    assert_eq!(
        net.txs[HOME].removals().unwrap()[&dev(3)].by,
        person(0).public()
    );
}

/// Neither can know of the other. Both removals count, one epoch after the other.
#[test]
fn two_owners_remove_somebody_at_the_same_time() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Owner, Writer, Writer, Writer]);
        net.latest_first = latest_first;
        net.remove(HOME, 3).unwrap();
        net.remove(1, 4).unwrap();
        net.restart();
        net.meet(1, HOME);
        net.meet(2, HOME);
        assert!(!net.is_active(3) && !net.is_active(4));
        net.local(1, insert(1, "a"));
        net.local(2, insert(2, "b"));
        net.settle();
        for at in [HOME, 1, 2] {
            assert_eq!(net.epochs(at), [1, 2, 3], "device {at}");
            assert!(net.has_row(at, 1) && net.has_row(at, 2), "device {at}");
        }
        for removed in [3, 4] {
            net.meet(removed, HOME);
            assert!(net.sessions[removed].received_removal().is_some());
        }
    }
}

/// A device that was away while there were several epochs is told as well.
#[test]
fn a_notice_reaches_a_device_that_knows_only_an_old_epoch() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    net.remove(HOME, 3).unwrap();
    net.remove(HOME, 2).unwrap();
    net.meet(2, HOME);
    assert!(net.sessions[2].received_removal().is_some());
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        // SplitMix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % end as u64) as usize
    }
}

/// People with several devices remove devices and each other without knowing of the others, while
/// messages overtake each other or get lost. In the end, all who are left agree.
#[test]
fn whoever_removes_whom_all_who_stay_agree() {
    let schema = schema();
    let mut most_epochs = 0;
    let (mut removals, mut own, mut together) = (0, 0, 0);
    for seed in 0..RUNS {
        let mut random = Random(seed);
        let mut roles = vec![Owner];
        for _ in 0..2 + random.below(3) {
            roles.push([Owner, Owner, Writer, Reader][random.below(4)]);
        }
        let mut people: Vec<usize> = (0..roles.len()).collect();
        for _ in 0..1 + random.below(3) {
            people.push(random.below(roles.len()));
        }
        let count = people.len();
        let mut net = Net::with_people(&schema, &roles, people.clone());
        let mut row = 0;
        for _ in 0..10 + random.below(30) {
            let (a, b) = (random.below(count), random.below(count));
            net.latest_first = random.below(2) == 0;
            match random.below(10) {
                0..4 if a != b => {
                    for (from, to) in [(a, b), (b, a)] {
                        let known = net.sessions[from].connect(&net.txs[from], dev(to)).unwrap();
                        net.post(from, known);
                    }
                }
                4 => net.restart(),
                5 if net.sessions[a].received_removal().is_none() => {
                    row += 1;
                    if roles[people[a]].can_write() {
                        net.local(a, insert(row, &format!("{row}")));
                    }
                }
                6 | 7 if a != b => {
                    // Whoever may not do this is refused.
                    let whole = random.below(3) == 0 && people[a] != people[b];
                    let done = if whole {
                        net.remove_person(a, people[b])
                    } else {
                        net.remove_device(a, b)
                    };
                    match done {
                        Ok(_) => {
                            removals += 1;
                            own += u64::from(people[a] == people[b]);
                            let waiting = (0..count).filter(|&at| net.waiting(at) > 0).count();
                            together += u64::from(waiting > 1);
                        }
                        Err(Error::Device(_)) => {}
                        Err(err) => panic!("seed {seed}: {err}"),
                    }
                }
                _ => {
                    let some = random.below(12);
                    net.deliver(some);
                }
            }
        }
        net.latest_first = false;
        net.restart();
        // One who is removed only now may have decided something that others are waiting for.
        for _ in 0..4 {
            for at in 1..count {
                net.meet(at, HOME);
            }
        }
        let home = net.meta(HOME);
        most_epochs = most_epochs.max(home.epoch);
        for at in 0..count {
            let name = format!("seed {seed}, device {at}");
            let epochs = net.txs[at].epochs().unwrap();
            if !net.is_active(at) {
                assert!(net.sessions[at].received_removal().is_some(), "{name}");
                assert!(
                    epochs.values().all(|e| e.space_tag != home.epoch_tag),
                    "{name}"
                );
                continue;
            }
            let meta = net.meta(at);
            let state = |meta: &Meta| (meta.epoch, meta.log_number, meta.log_hash, meta.row_hash());
            assert_eq!(state(&meta), state(&home), "{name}");
            assert_eq!(epochs[&home.epoch].space_tag, home.epoch_tag, "{name}");
            assert_eq!(net.waiting(at), 0, "{name}");
            assert!(net.txs[at].outbox().unwrap().is_empty(), "{name}");
            assert!(net.sessions[at].received_removal().is_none(), "{name}");
        }
    }
    // Few runs say nothing about how often something happens.
    if RUNS >= 1_000 {
        let often = [removals, 4 * own, 4 * together].map(|count| count > RUNS / 2);
        assert_eq!(
            (most_epochs > 4, often),
            (true, [true; 3]),
            "{removals} {own} {together}"
        );
    }
}

#[test]
fn an_owner_that_is_not_the_home_has_to_wait_for_it() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Owner, Writer]);
    net.add_empty(3);
    net.add_empty(4);
    let owners = [HOME, 1].map(|owner| person(owner).public());
    let server = crate::server::example(&owners, [8; 32]);
    net.enter_server(&server);
    let request = net.invite(1, 3);
    for _ in 0..2 {
        let answer = net.redeem(1, &request).response;
        assert_eq!(answer.status, JoinStatus::WaitingForHome);
        assert_eq!(answer.key_package, None);
        net.restart();
    }
    // Asked again and again, but there is only one member and one device to add.
    assert_eq!(net.meta(1).next_number, 3);

    // The invitation is used, although nobody has joined yet.
    let cert = DeviceCert::for_device(&person(4), &secret(4));
    let mut other = request.clone();
    other.cert = cert;
    assert_eq!(net.redeem(1, &other).response.status, JoinStatus::Refused);

    net.meet(1, HOME);
    let answer = net.redeem(1, &request).response;
    assert_eq!(answer.status, JoinStatus::Accepted);
    assert_eq!(answer.key_package.unwrap().epoch, 1);

    // The epoch changes before it has joined, so it has to ask once more.
    net.remove(HOME, 2).unwrap();
    net.settle();
    net.restart();
    let answer = net.redeem(1, &request).response;
    assert_eq!(answer.key_package.as_ref().unwrap().epoch, 2);

    // The owner gives the copy, although it is not the home.
    let (others, joiner) = net.txs.split_at_mut(3);
    join_in_memory(&others[1], &mut joiner[0], &schema, &secret(3), &answer).unwrap();
    // It knows that the server was there before it.
    let mail = net.txs[3].mail().unwrap().unwrap();
    assert_eq!((mail.server, mail.waits_until), (server, Some(0)));
    net.local(3, insert(1, "a"));
    net.meet(3, HOME);
    net.meet(1, HOME);
    assert!(net.has_row(1, 1));

    // Whoever was removed cannot come back with the same invitation.
    net.remove(1, 3).unwrap();
    assert_eq!(net.redeem(1, &request).response.status, JoinStatus::Refused);
    net.settle();
    net.meet(1, HOME);
    assert_eq!(net.redeem(1, &request).response.status, JoinStatus::Refused);
}

#[test]
fn contacts_come_through_others() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
        net.latest_first = latest_first;
        for at in [1, 2] {
            let messages = net.sessions[at].set_contact(&mut net.txs[at], contact(at, 5));
            net.post(at, messages.unwrap());
        }
        net.local(1, insert(1, "a"));
        net.meet(1, HOME);
        net.meet(2, HOME);
        // Not from the home, but from somebody who knows them all.
        net.meet(2, 3);
        let expected = BTreeMap::from([(dev(1), 5), (dev(2), 5)]);
        for at in 0..4 {
            assert_eq!(net.contacts(at), expected, "device {at}");
        }

        // A new one reaches everybody who is connected.
        let messages = net.sessions[1]
            .set_contact(&mut net.txs[1], contact(1, 6))
            .unwrap();
        net.post(1, messages);
        net.settle();
        let expected = BTreeMap::from([(dev(1), 6), (dev(2), 5)]);
        for at in 0..4 {
            assert_eq!(net.contacts(at), expected, "device {at}");
        }
        net.restart();
        assert_eq!(net.meet(1, HOME), 2);
    }
}

#[test]
fn many_contacts_need_several_messages() {
    let schema = schema();
    let roles: Vec<_> = (0..70)
        .map(|at| if at == 0 { Owner } else { Writer })
        .collect();
    let mut net = Net::new(&schema, &roles);
    let all: BTreeMap<_, _> = (0..70).map(|at| (dev(at), Some(contact(at, 3)))).collect();
    let records = Records {
        contacts: all,
        ..Records::default()
    };
    net.txs[HOME].write(&[], &records).unwrap();
    net.meet(HOME, 1);
    assert_eq!(net.contacts(1).len(), 70);
    // Three messages with contacts, and the messages that ask for them.
    assert_eq!(70_usize.div_ceil(MAX_CONTACTS), 3);
    assert_eq!(net.meet(HOME, 1), 2);
}

#[test]
fn contacts_of_removed_devices_disappear() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    for at in [1, 2] {
        net.sessions[at]
            .set_contact(&mut net.txs[at], contact(at, 5))
            .unwrap();
        net.meet(at, HOME);
    }
    assert_eq!(net.contacts(HOME).len(), 2);
    net.remove(HOME, 2).unwrap();
    net.settle();
    let messages = net.sessions[1]
        .set_contact(&mut net.txs[1], contact(1, 6))
        .unwrap();
    net.post(1, messages);
    net.settle();
    assert_eq!(net.contacts(HOME), BTreeMap::from([(dev(1), 6)]));
    // Nobody takes it back, even if somebody still offers it.
    let offer = Message::Contacts(crate::message::Contacts {
        space_tag: net.txs[1].epochs().unwrap()[&2].space_tag,
        contacts: vec![contact(2, 9)],
    });
    let offer = WireMessage::sign(&secret(1), offer);
    assert_eq!(
        net.sessions[HOME]
            .handle(&mut net.txs[HOME], &offer)
            .unwrap(),
        []
    );
    assert_eq!(net.contacts(HOME), BTreeMap::from([(dev(1), 6)]));
}

/// Everybody checks it, and not only whoever has got it from the device itself.
#[test]
fn a_contact_that_its_device_has_not_signed_is_not_kept() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    let mut other_address = contact(2, 5);
    other_address.number = 6;
    let mut other_key = contact(2, 5);
    other_key.cert.connection = ConnectionSecret::from_seed([9; 32]).public();
    for wrong in [other_address, other_key] {
        let offer = Message::Contacts(crate::message::Contacts {
            space_tag: net.txs[1].epochs().unwrap()[&1].space_tag,
            contacts: vec![wrong],
        });
        let offer = WireMessage::sign(&secret(1), offer);
        let (session, tx) = (&mut net.sessions[HOME], &mut net.txs[HOME]);
        assert_eq!(session.handle(tx, &offer).unwrap(), []);
        assert_eq!(net.contacts(HOME), BTreeMap::new());
    }
}

/// The entries of a removal can arrive before the key of the new epoch.
#[test]
fn an_owner_without_the_newest_key_lets_somebody_wait() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Owner, Writer]);
    net.add_empty(3);
    let request = net.invite(1, 3);
    net.redeem(1, &request);
    net.meet(1, HOME);
    net.remove(HOME, 2).unwrap();
    while net.meta(1).epoch == 1 {
        let is_key = |(_, to, wire): &(usize, usize, WireMessage)| {
            *to == 1 && matches!(wire.message, Message::KeyWrap(_))
        };
        net.letters.retain(|letter| !is_key(letter));
        assert_eq!(net.deliver(1), 1);
    }
    assert_eq!(net.epochs(1), [1]);
    let answer = net.redeem(1, &request).response;
    assert_eq!(answer.status, JoinStatus::WaitingForHome);
    net.restart();
    net.meet(1, HOME);
    let answer = net.redeem(1, &request).response;
    assert_eq!(answer.key_package.unwrap().epoch, 2);
}

/// Its contact is gone, but whoever has removed it still has to know who comes for the notice.
#[test]
fn a_removed_device_is_recognized_without_its_contact() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    for at in [1, 2] {
        net.sessions[at]
            .set_contact(&mut net.txs[at], contact(at, 5))
            .unwrap();
        net.meet(at, HOME);
    }
    net.remove(HOME, 2).unwrap();
    net.settle();
    let messages = net.sessions[1]
        .set_contact(&mut net.txs[1], contact(1, 6))
        .unwrap();
    net.post(1, messages);
    net.settle();
    assert!(!net.contacts(HOME).contains_key(&dev(2)));
    let key = contact(2, 5).cert.connection;
    let keys = net.txs[HOME].removed_keys().unwrap();
    assert_eq!(keys, BTreeMap::from([(dev(2), key)]));
    // Whoever cannot tell it anything does not keep the key either.
    assert_eq!(net.txs[1].removed_keys().unwrap(), BTreeMap::new());
}

#[test]
fn a_device_with_older_files_gets_its_own_contact_back() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer]);
    let older = net.txs[1].clone();
    let number = net.sessions[1]
        .next_contact_number(&net.txs[1], NOW)
        .unwrap();
    assert_eq!(number, NOW);
    net.sessions[1]
        .set_contact(&mut net.txs[1], contact(1, number))
        .unwrap();
    net.meet(1, HOME);
    // The clock does not have to go forward.
    let next = net.sessions[1].next_contact_number(&net.txs[1], NOW - 9);
    assert_eq!(next, Ok(NOW + 1));

    net.txs[1] = older;
    net.restart();
    // Before it hears from anybody, only the time keeps the number from being used twice.
    let next = net.sessions[1].next_contact_number(&net.txs[1], NOW + 1);
    assert_eq!(next, Ok(NOW + 1));
    net.meet(1, HOME);
    assert_eq!(net.contacts(1), BTreeMap::from([(dev(1), NOW)]));
}

#[test]
fn only_a_contact_of_this_device_is_taken_as_its_own() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer]);
    let wrong = net.sessions[1].set_contact(&mut net.txs[1], contact(HOME, 1));
    assert!(matches!(wrong, Err(Error::Bug(_))));
    net.sessions[1]
        .set_contact(&mut net.txs[1], contact(1, 4))
        .unwrap();
    net.sessions[1]
        .set_contact(&mut net.txs[1], contact(1, 3))
        .unwrap();
    assert_eq!(net.contacts(1), BTreeMap::from([(dev(1), 4)]));
}

#[test]
fn every_member_can_bring_another_device_of_their_own() {
    let schema = schema();
    for role in [Role::Reader, Role::Writer, Role::Owner] {
        let mut net = Net::new(&schema, &[Role::Owner, role]);
        net.add_empty(2);
        net.people.push(1);
        net.meet(1, HOME);
        let members = net.txs[HOME].members().unwrap();
        // Somebody else has got the invitation. It does not work, and it is not used up.
        let stolen = net.invite_own(1, 2, 2);
        let answer = net.redeem(1, &stolen).response;
        assert_eq!(answer.status, JoinStatus::Refused);

        let request = net.invite_own(1, 2, 1);
        let answer = net.redeem(1, &request).response;
        assert_eq!(answer.status, JoinStatus::WaitingForHome, "{role:?}");
        net.settle();
        let answer = net.redeem(1, &request).response;
        assert_eq!(answer.status, JoinStatus::Accepted, "{role:?}");
        assert!(answer.key_package.is_some());
        assert!(net.is_active(2));
        // Nobody got another role by it.
        assert_eq!(net.txs[HOME].members().unwrap(), members);
    }
}

#[test]
fn only_an_owner_invites_somebody_else() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Role::Owner, Role::Writer]);
    let sample = invitation();
    let new = NewInvitation {
        space_name: "S".into(),
        role: Some(Role::Reader),
        expires: NOW + INVITATION_SECS,
        database: sample.database,
        connection: sample.connection,
        addresses: sample.addresses,
    };
    let who = person(1).public();
    assert!(create_invitation(&mut net.txs[1], SPACE, who, dev(1), new.clone()).is_err());
    let own = NewInvitation { role: None, ..new };
    // Nor does somebody who is not a member.
    let who = person(5).public();
    assert!(create_invitation(&mut net.txs[1], SPACE, who, dev(1), own).is_err());
}
