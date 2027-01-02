//! Each rule of [`crate::links`] by itself. What happens if they meet is in the random runs of
//! `frt-sim` (`--test net`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use frt_sync::contact::{Address, Contact};
use frt_sync::crypto::{
    ConnectionKey, ConnectionSecret, DeviceKey, DeviceSecret, PersonKey, PersonSecret, Signature,
    SpaceTag,
};
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::message::{
    Have, JoinResponse, JoinStatus, LeaveRequest, MAX_MESSAGE_BYTES, Message, Preview,
    RemovedNotice, SnapshotRequest, WireMessage,
};
use frt_sync::tx::Hash;

use crate::links::{
    Action, DatabaseId, Ending, LinkId, Links, MessageId, Partner, Removed, Rules, Space, Voice,
};

const DB: DatabaseId = DatabaseId(1);
const SPACE: u64 = 7;
const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
const TAG: SpaceTag = SpaceTag([7; 32]);

fn key(number: u8) -> ConnectionKey {
    ConnectionSecret::from_seed([number; 32]).public()
}

fn device(number: u8) -> DeviceKey {
    DeviceSecret::from_seed([number; 32]).public()
}

fn address(number: u8, version: u8) -> Address {
    let ip = IpAddr::V4(Ipv4Addr::new(10, 0, version, number));
    Address::new(ip, 7).unwrap()
}

fn contact(number: u8, version: u8) -> Contact {
    let secret = DeviceSecret::from_seed([number; 32]);
    let addresses = vec![address(number, version)];
    Contact::sign(&secret, key(number), addresses, version.into()).unwrap()
}

fn space(partners: &[u8]) -> Space {
    let partner = |&number: &u8| Partner::new(&contact(number, 1)).unwrap();
    Space {
        tags: vec![TAG],
        partners: partners.iter().map(partner).collect(),
        ..Space::default()
    }
}

fn voice(number: u8) -> Voice {
    Voice {
        database: DB,
        space: SPACE,
        device: device(number),
    }
}

fn send(link: LinkId, message: Arc<WireMessage>) -> Action {
    Action::Send {
        link,
        about: (DB, SPACE),
        message,
    }
}

fn wire(from: u8, message: Message) -> WireMessage {
    WireMessage::sign(&DeviceSecret::from_seed([from; 32]), message)
}

fn have(log_number: u64) -> Message {
    Message::Have(Have {
        space_tag: TAG,
        term: 1,
        epoch: 1,
        said_ms: 0,
        log_number,
        log_hash: Hash([log_number as u8; 32]),
        row_hash: Hash::default(),
        checkpoint: None,
        seen: BTreeMap::new(),
        contacts: BTreeMap::new(),
        cards: BTreeMap::new(),
        asks: false,
    })
}

fn in_order(log_number: u64) -> Ending {
    let have = Arc::new(wire(0, have(log_number)));
    in_order_with(BTreeMap::from([(SPACE, have)]))
}

/// The store has heard of everybody before.
fn in_order_with(haves: BTreeMap<u64, Arc<WireMessage>>) -> Ending {
    let heard_of = (0..=9).map(device).collect();
    Ending::InOrder { haves, heard_of }
}

fn join_request(from: u8, space: u64) -> WireMessage {
    let cert = DeviceCert {
        sig_by_person: Signature([0; 64]),
        ..DeviceCert::for_device(
            &PersonSecret::from_seed([from; 32]),
            &DeviceSecret::from_seed([from; 32]),
        )
    };
    let request = JoinRequest {
        space,
        is_look: false,
        cert,
        card: None,
        invite_mac: [0; 32],
        sig_by_device: Signature([0; 64]),
    };
    wire(from, Message::JoinRequest(request))
}

fn join_response(status: JoinStatus) -> Arc<WireMessage> {
    let response = JoinResponse {
        space: SPACE,
        status,
        home: device(0),
        key_package: None,
        checkpoint: None,
    };
    Arc::new(wire(0, Message::JoinResponse(response)))
}

fn new_links() -> Links {
    Links::new(Rules::default(), key(0), 1)
}

/// With an open store.
fn links_with(partners: &[u8]) -> (Links, Vec<Action>) {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, space(partners), 0);
    (links, actions)
}

fn dials(actions: &[Action]) -> Vec<(LinkId, ConnectionKey)> {
    let dial = |action: &Action| match action {
        Action::Dial { link, to, .. } => Some((*link, *to)),
        _ => None,
    };
    actions.iter().filter_map(dial).collect()
}

/// Let the time pass until something happens.
fn wait(links: &mut Links) -> (u64, Vec<Action>) {
    let due = links.next_due().expect("something is due");
    let actions = links.tick(due);
    assert!(!actions.is_empty(), "woke up for nothing");
    (due, actions)
}

/// Connect to a partner that this side was already calling.
fn connect(links: &mut Links, actions: &[Action], now: u64) -> LinkId {
    let (link, _) = dials(actions)[0];
    links.connected(link, now);
    link
}

/// Receive a whole message at once.
fn receive(links: &mut Links, link: LinkId, wire: &WireMessage, now: u64) -> Vec<Action> {
    let (message, actions) = links.offered(link, 200, now);
    let message = message.expect("it is wanted");
    assert_eq!(actions, [Action::Read(message)]);
    links.arrived(message, wire, now)
}

fn starts(actions: &[Action]) -> bool {
    actions.contains(&Action::Start(DB))
}

#[test]
fn partners_are_called_at_once_and_then_less_and_less() {
    let (mut links, actions) = links_with(&[1]);
    let (mut link, to) = dials(&actions)[0];
    assert_eq!(to, key(1));
    let mut now = 0;
    let mut pauses = Vec::new();
    for _ in 0..13 {
        assert_eq!(links.closed(link, now), []);
        let (due, actions) = wait(&mut links);
        link = dials(&actions)[0].0;
        pauses.push(due - now);
        now = due;
    }
    for (failure, pause) in pauses.iter().enumerate() {
        let least = (SECOND << failure).min(12 * MINUTE);
        assert!((least..=least + least / 4).contains(pause), "{pauses:?}");
    }
    assert!(*pauses.last().unwrap() <= 15 * MINUTE);
}

#[test]
fn an_attempt_without_an_answer_is_given_up() {
    let (mut links, actions) = links_with(&[1]);
    let (link, _) = dials(&actions)[0];
    let (now, actions) = wait(&mut links);
    assert_eq!((now, actions), (10 * SECOND, vec![Action::Close(link)]));
    // If it succeeds after all, that is too late.
    assert_eq!(links.connected(link, now), [Action::Close(link)]);
}

#[test]
fn a_connection_that_lasted_is_not_a_failure() {
    let (mut links, actions) = links_with(&[1]);
    let mut link = connect(&mut links, &actions, 0);
    assert_eq!(links.next_due(), None);
    // Short ones make the pause longer.
    let mut now = 0;
    for least in [1, 2, 4] {
        links.closed(link, now);
        let (due, actions) = wait(&mut links);
        assert!(due - now >= least * SECOND);
        link = connect(&mut links, &actions, due);
        now = due;
    }
    now += MINUTE;
    links.closed(link, now);
    assert!(links.next_due().unwrap() - now <= 1_250);
}

#[test]
fn news_about_a_partner_ends_its_pause_but_not_too_often() {
    let (mut links, actions) = links_with(&[1]);
    let (mut link, mut now) = (dials(&actions)[0].0, 0);
    for _ in 0..8 {
        links.closed(link, now);
        let (due, actions) = wait(&mut links);
        (link, now) = (dials(&actions)[0].0, due);
    }
    links.closed(link, now);
    assert!(links.next_due().unwrap() > now + MINUTE);
    let new_contact = |links: &mut Links, version, now| {
        let mut space = space(&[]);
        space.partners = vec![Partner::new(&contact(1, version)).unwrap()];
        links.set_space(DB, SPACE, space, now)
    };
    // Even then, not in the same second.
    assert_eq!(new_contact(&mut links, 2, now), []);
    let (due, actions) = wait(&mut links);
    assert_eq!(due, now + SECOND);
    let Action::Dial {
        link, addresses, ..
    } = &actions[0]
    else {
        panic!("{actions:?}");
    };
    assert_eq!(*addresses, [address(1, 2)]);
    // The next one comes too early. The pause goes on, but with the new address.
    links.closed(*link, due);
    let next = links.next_due();
    assert_eq!(new_contact(&mut links, 3, due), []);
    assert_eq!(links.next_due(), next);
    // The same again is nothing new, whenever it comes.
    let (_, actions) = wait(&mut links);
    links.closed(dials(&actions)[0].0, due + 10 * SECOND);
    let next = links.next_due();
    assert_eq!(new_contact(&mut links, 3, due + 11 * SECOND), []);
    assert_eq!(links.next_due(), next);
    // This computer notices a change of its own network itself, so that counts at once.
    let actions = links.network_changed(due + 11 * SECOND);
    assert_eq!(dials(&actions).len(), 1);
}

#[test]
fn announcements_count_only_for_partners() {
    let (mut links, actions) = links_with(&[1]);
    let (link, _) = dials(&actions)[0];
    links.closed(link, 0);
    assert_eq!(links.announced(key(2), vec![address(2, 1)], SECOND), []);
    // The refusal at the beginning was a minute ago.
    let actions = links.announced(key(1), vec![address(1, 9)], MINUTE);
    let Action::Dial { addresses, .. } = &actions[0] else {
        panic!("{actions:?}");
    };
    assert_eq!(*addresses, [address(1, 9), address(1, 1)]);
}

#[test]
fn nobody_can_push_out_the_addresses_of_somebody_else() {
    // Device 2 claims to use the connection key of device 1, and says that it is somewhere else.
    let secret = DeviceSecret::from_seed([2; 32]);
    let wrong = (1..=8).map(|n| address(n, 99)).collect();
    let false_contact = Contact::sign(&secret, key(1), wrong, u64::MAX - 1).unwrap();
    let mut both = space(&[1]);
    both.partners.push(Partner::new(&false_contact).unwrap());
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, both, 0);
    let Action::Dial { addresses, .. } = &actions[0] else {
        panic!("{actions:?}");
    };
    assert_eq!(addresses[1], address(1, 1));
}

#[test]
fn a_contact_that_its_device_has_not_signed_is_refused() {
    let mut changed = contact(1, 1);
    changed.addresses = vec![address(2, 1)];
    assert!(Partner::new(&changed).is_err());
    let mut changed = contact(1, 1);
    changed.cert.connection = key(2);
    assert!(Partner::new(&changed).is_err());
}

#[test]
fn the_latest_contacts_come_first_and_failures_make_room() {
    let everybody: Vec<u8> = (1..=40).collect();
    let mut links = new_links();
    links.opened(DB, 0);
    let first = links.set_space(DB, SPACE, space(&everybody), 0);
    assert_eq!(dials(&first).len(), 32);
    // Whoever fails makes room for one that was not tried yet.
    let (link, failed) = dials(&first)[0];
    let next = dials(&links.closed(link, 0));
    assert_eq!(next.len(), 1);
    assert!(dials(&first).iter().all(|&(_, to)| to != next[0].1));

    // All places are taken, so nobody else gets one, and there is nothing to wait for.
    for (link, _) in dials(&first).into_iter().skip(1).chain(next.clone()) {
        links.connected(link, SECOND);
    }
    assert_eq!(links.next_due(), None);
    let (link, actions) = links.accepted(failed, 2 * SECOND);
    assert_eq!(actions, [Action::Close(link)]);
    // Somebody who was here a moment ago comes before those who were never here.
    let (last, last_key) = next[0];
    let actions = links.closed(last, 5 * MINUTE);
    let other = dials(&actions);
    assert_eq!(other.len(), 1);
    let actions = links.closed(other[0].0, 5 * MINUTE + 5 * SECOND);
    assert_eq!(dials(&actions)[0].1, last_key);
}

#[test]
fn if_both_begin_the_connection_of_the_smaller_key_stays() {
    let smaller = |partner| key(partner) < key(0);
    assert!((1..=20).any(smaller) && !(1..=20).all(smaller));
    for partner in 1..=20 {
        let (mut links, actions) = links_with(&[partner]);
        let (own, _) = dials(&actions)[0];
        let (theirs, actions) = links.accepted(key(partner), 10);
        assert!(actions.contains(&Action::Reached(voice(partner))));
        if key(partner) < key(0) {
            // The own attempt is useless now.
            assert!(actions.contains(&Action::Close(own)));
            assert_eq!(links.connected(own, 20), [Action::Close(own)]);
            assert_eq!(links.link_to(voice(partner)), Some(theirs));
        } else {
            let actions = links.connected(own, 20);
            // The store hears of it, because messages may be lost.
            let expected = [Action::Close(theirs), Action::Reached(voice(partner))];
            assert_eq!(actions, expected);
            assert_eq!(links.link_to(voice(partner)), Some(own));
            // One that comes too late changes nothing.
            let (late, actions) = links.accepted(key(partner), 30);
            assert_eq!(actions, [Action::Close(late)]);
        }
        assert_eq!(links.next_due(), None);

        // The own one can also be the first that succeeds.
        let (mut links, actions) = links_with(&[partner]);
        let own = connect(&mut links, &actions, 10);
        let (theirs, actions) = links.accepted(key(partner), 20);
        let (stays, goes) = if key(partner) < key(0) {
            (theirs, own)
        } else {
            (own, theirs)
        };
        assert!(actions.contains(&Action::Close(goes)));
        assert!(!actions.contains(&Action::Close(stays)));
        assert_eq!(links.link_to(voice(partner)), Some(stays));
    }
}

/// It connects, crashes and comes back, all within the time in which both can have begun.
#[test]
fn a_partner_that_crashes_directly_after_connecting_is_refused_only_once() {
    for partner in (1..=20).filter(|&partner| key(partner) > key(0)) {
        let (mut links, actions) = links_with(&[partner]);
        let old = connect(&mut links, &actions, 0);
        let (first, actions) = links.accepted(key(partner), SECOND);
        assert_eq!(actions, [Action::Close(first)]);
        let (second, actions) = links.accepted(key(partner), 2 * SECOND);
        assert!(actions.contains(&Action::Close(old)), "{actions:?}");
        // The store says again what it has.
        assert!(actions.contains(&Action::Reached(voice(partner))));
        assert_eq!(links.link_to(voice(partner)), Some(second));
    }
}

#[test]
fn a_later_connection_replaces_one_that_the_partner_has_lost() {
    for partner in 1..=20 {
        let (mut links, actions) = links_with(&[partner]);
        let old = connect(&mut links, &actions, 0);
        // The partner has restarted. This side does not know yet that the old one is dead.
        let (new, actions) = links.accepted(key(partner), MINUTE);
        assert!(actions.contains(&Action::Close(old)));
        assert_eq!(links.link_to(voice(partner)), Some(new));
    }
}

#[test]
fn only_the_devices_of_a_connection_can_speak_there() {
    let (mut links, actions) = links_with(&[1, 2]);
    let link = connect(&mut links, &actions, 0);
    let from = if dials(&actions)[0].1 == key(1) { 1 } else { 2 };
    let own = wire(from, have(1));
    let actions = receive(&mut links, link, &own, 1);
    assert!(matches!(
        actions[..],
        [Action::Deliver { database: DB, .. }]
    ));
    // Signed by the other one, and passed on here.
    let of_other = wire(3 - from, have(1));
    let actions = receive(&mut links, link, &of_other, 1);
    assert!(matches!(actions[..], [Action::Drop(_)]));
}

#[test]
fn an_unknown_tag_makes_the_store_say_what_it_has() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    let ask = wire(
        1,
        Message::SnapshotRequest(SnapshotRequest {
            space_tag: SpaceTag([8; 32]),
            copy: None,
            from: 0,
        }),
    );
    let mut told = |now| {
        let actions = receive(&mut links, link, &ask, now);
        assert!(matches!(actions.last(), Some(Action::Drop(_))));
        actions.contains(&Action::Reached(voice(1)))
    };
    assert!(told(SECOND));
    // Two devices must not puzzle each other without an end.
    assert!(!told(2 * SECOND));
    assert!(told(11 * SECOND));
    // A store that sleeps says it when it opens.
    links.ended(DB, in_order(1), 12 * SECOND);
    assert!(starts(&receive(&mut links, link, &ask, 13 * SECOND)));
}

#[test]
fn a_store_sleeps_until_somebody_has_something_else() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.ended(DB, in_order(5), MINUTE);
    let same = receive(&mut links, link, &wire(1, have(5)), 2 * MINUTE);
    assert!(matches!(same[..], [Action::Drop(_)]));
    assert_eq!(links.next_due(), None);

    let actions = receive(&mut links, link, &wire(1, have(6)), 3 * MINUTE);
    assert_eq!(actions, [Action::Start(DB)]);
    // It gets the message once it is open, after it has heard who is there.
    let actions = links.opened(DB, 3 * MINUTE + 200);
    let [Action::Reached(who), Action::Deliver { message, database }] = actions[..] else {
        panic!("{actions:?}");
    };
    assert_eq!((who, database), (voice(1), DB));
    assert!(links.used_bytes() > 0);
    links.taken(message, DB, 3 * MINUTE + 300);
    assert_eq!(links.used_bytes(), 0);
}

#[test]
fn the_service_speaks_for_a_store_that_sleeps() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.ended(DB, in_order(5), MINUTE);
    links.closed(link, 2 * MINUTE);
    let (_, actions) = wait(&mut links);
    let (link, _) = dials(&actions)[0];
    let message = Arc::new(wire(0, have(5)));
    let actions = links.connected(link, 2 * MINUTE + 5 * SECOND);
    assert_eq!(actions, [send(link, message)]);
}

/// The home may have missed it the last time, because its own store slept.
#[test]
fn the_service_tells_the_home_who_has_its_changes() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.ended(DB, in_order(5), MINUTE);
    let asks = |log_number| {
        let Message::Have(have) = have(log_number) else {
            unreachable!();
        };
        wire(1, Message::Have(Have { asks: true, ..have }))
    };
    let answer = send(link, Arc::new(wire(0, have(5))));
    for now in [2 * MINUTE, 2 * MINUTE + 1] {
        let actions = receive(&mut links, link, &asks(5), now);
        assert!(
            matches!(&actions[..], [first, Action::Drop(_)] if *first == answer),
            "{actions:?}"
        );
    }
    // Here, the store does not have everything.
    let actions = receive(&mut links, link, &asks(6), 3 * MINUTE);
    assert_eq!(actions, [Action::Start(DB)]);
}

#[test]
fn after_a_crash_the_next_contact_starts_the_store() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    // What it had before does not count.
    links.ended(DB, in_order(5), SECOND);
    links.opened(DB, 2 * SECOND);
    links.closed(link, MINUTE);
    links.ended(DB, Ending::Crashed, MINUTE);
    // Nobody is there, so there is no reason yet.
    let (now, actions) = wait(&mut links);
    assert!(!starts(&actions));
    let actions = links.connected(dials(&actions)[0].0, now + 20 * SECOND);
    // Late enough after the crash, and nobody can speak for it.
    assert_eq!(actions, [Action::Start(DB)]);

    // If somebody is there, that is a contact too. The pauses become longer.
    let mut last = now + 20 * SECOND;
    for least in [20, 40, 80] {
        assert_eq!(links.ended(DB, Ending::Crashed, last), []);
        let (now, actions) = wait(&mut links);
        assert_eq!(actions, [Action::Start(DB)]);
        assert!(now - last >= least * SECOND);
        last = now;
    }
    // Nobody waits for it anymore if the partner leaves.
    links.ended(DB, Ending::Crashed, last);
    let link = links.link_to(voice(1)).unwrap();
    links.closed(link, last);
    let (_, actions) = wait(&mut links);
    assert_eq!(dials(&actions).len(), 1);
}

#[test]
fn a_device_starts_a_store_only_every_ten_seconds() {
    let (mut links, actions) = links_with(&[1, 2]);
    let ids = dials(&actions);
    for &(link, _) in &ids {
        links.connected(link, 0);
    }
    let device_of = |to| if to == key(1) { 1 } else { 2 };
    let first = wire(device_of(ids[0].1), have(6));
    let other = wire(device_of(ids[1].1), have(6));
    let end = |links: &mut Links, now| {
        links.opened(DB, now);
        links.ended(DB, in_order(5), now);
    };
    links.ended(DB, in_order(5), MINUTE);
    assert!(starts(&receive(&mut links, ids[0].0, &first, MINUTE)));
    end(&mut links, MINUTE + 1);
    // Not again because of the same one, but because of another one.
    assert!(!starts(&receive(&mut links, ids[0].0, &first, MINUTE + 2)));
    assert!(starts(&receive(&mut links, ids[1].0, &other, MINUTE + 3)));
    end(&mut links, MINUTE + 4);
    // It waits, and then the store gets it.
    let message = links.offered(ids[0].0, 200, MINUTE + 5).0.unwrap();
    assert_eq!(links.arrived(message, &first, MINUTE + 5), []);
    let (now, actions) = wait(&mut links);
    assert_eq!(
        (now, actions),
        (MINUTE + 10 * SECOND, vec![Action::Start(DB)])
    );
    let database = DB;
    let deliver = Action::Deliver { message, database };
    assert!(links.opened(DB, now + 1).contains(&deliver));
}

#[test]
fn a_store_that_ends_in_order_gets_what_it_has_not_taken() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    let actions = receive(&mut links, link, &wire(1, have(6)), MINUTE);
    let [Action::Deliver { message, .. }] = actions[..] else {
        panic!("{actions:?}");
    };
    assert_eq!(links.ended(DB, in_order(5), MINUTE), [Action::Start(DB)]);
    let actions = links.opened(DB, MINUTE + 1);
    assert!(actions.contains(&Action::Deliver {
        message,
        database: DB
    }));
    // After a crash, it does not get it again. The message may be the reason.
    let actions = links.ended(DB, Ending::Crashed, MINUTE + 2);
    assert_eq!(actions, [Action::Drop(message)]);
    assert_eq!(links.used_bytes(), 0);
}

/// It has crashed before it could say that the space is gone.
#[test]
fn a_store_that_opens_says_which_spaces_are_left() {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, space(&[1]), 0);
    connect(&mut links, &actions, 0);
    links.set_space(DB, OTHER, space(&[2]), 0);
    links.ended(DB, Ending::Crashed, 1);
    links.opened(DB, 2 * SECOND);
    links.keep_spaces(DB, &BTreeSet::from([OTHER]), 2 * SECOND);
    assert_eq!(links.link_to(voice(1)), None);
    assert_eq!(links.known(), [key(2)].into());
}

fn invited(links: &mut Links, partners: &[u8], until: u64, now: u64) {
    let space = Space {
        invited_until: Some(until),
        ..space(partners)
    };
    links.set_space(DB, SPACE, space, now);
}

#[test]
fn strangers_are_refused_without_an_invitation() {
    let mut links = new_links();
    let (link, actions) = links.accepted(key(9), 0);
    assert_eq!(actions, [Action::Close(link)]);
    links.opened(DB, 0);
    invited(&mut links, &[], MINUTE, 0);
    let (link, actions) = links.accepted(key(9), SECOND);
    assert_eq!(actions, []);
    // It says nothing.
    let (now, actions) = wait(&mut links);
    assert_eq!((now, actions), (11 * SECOND, vec![Action::Close(link)]));
    let (link, actions) = links.accepted(key(9), MINUTE);
    assert_eq!(actions, [Action::Close(link)]);
}

#[test]
fn a_stranger_can_only_ask_to_join() {
    let mut links = new_links();
    links.opened(DB, 0);
    invited(&mut links, &[], MINUTE, 0);
    // Something else.
    let (link, _) = links.accepted(key(9), 0);
    let actions = receive(&mut links, link, &wire(9, have(1)), 0);
    assert_eq!(actions, [Action::Close(link)]);
    // Too much.
    let (link, _) = links.accepted(key(9), 0);
    assert_eq!(
        links.offered(link, 4_097, 0),
        (None, vec![Action::Close(link)])
    );
    // Something that is not a message.
    let (link, _) = links.accepted(key(9), 0);
    let message = links.offered(link, 4_096, 0).0.unwrap();
    assert_eq!(links.garbled(message, 0), [Action::Close(link)]);
    // Two of them.
    let (link, _) = links.accepted(key(9), 0);
    let actions = receive(&mut links, link, &join_request(9, SPACE), 0);
    assert!(matches!(actions[..], [Action::Deliver { .. }]));
    assert_eq!(
        links.offered(link, 200, 0),
        (None, vec![Action::Close(link)])
    );
}

#[test]
fn all_refusals_are_equal() {
    let answer = |status: Option<JoinStatus>, request: &WireMessage| {
        let mut links = new_links();
        links.opened(DB, 0);
        invited(&mut links, &[], MINUTE, 0);
        let (link, _) = links.accepted(key(9), 0);
        let mut actions = receive(&mut links, link, request, 0);
        if let Some(status) = status {
            // What the store has signed is not sent.
            actions = links.answered(voice(9), join_response(status), 1);
        }
        assert_eq!(actions[..2], [Action::Refuse(link), Action::Close(link)]);
        assert_eq!(links.link_to(voice(9)), None);
    };
    // Used, expired or made up: only the store knows.
    answer(Some(JoinStatus::Refused), &join_request(9, SPACE));
    // The space is gone before the store answers.
    let mut links = new_links();
    links.opened(DB, 0);
    invited(&mut links, &[], MINUTE, 0);
    let (link, _) = links.accepted(key(9), 0);
    receive(&mut links, link, &join_request(9, SPACE), 0);
    links.remove_space(DB, SPACE, 0);
    let actions = links.answered(voice(9), join_response(JoinStatus::Accepted), 1);
    assert_eq!(actions[..2], [Action::Refuse(link), Action::Close(link)]);
    // No such space.
    answer(None, &join_request(9, SPACE + 1));
    // Sent by somebody else than the one who wants to join.
    let Message::JoinRequest(request) = join_request(8, SPACE).message else {
        unreachable!();
    };
    answer(None, &wire(9, Message::JoinRequest(request)));
}

#[test]
fn whoever_is_accepted_can_speak_before_its_contact_is_known() {
    let mut links = new_links();
    links.opened(DB, 0);
    invited(&mut links, &[], MINUTE, 0);
    let (link, _) = links.accepted(key(9), 0);
    receive(&mut links, link, &join_request(9, SPACE), 0);
    let message = join_response(JoinStatus::Accepted);
    let actions = links.answered(voice(9), Arc::clone(&message), 1);
    let expected = [send(link, message), Action::Reached(voice(9))];
    assert_eq!(actions, expected);
    assert_eq!(links.next_due(), None);
    let ask = Message::SnapshotRequest(SnapshotRequest {
        space_tag: TAG,
        copy: None,
        from: 0,
    });
    let actions = receive(&mut links, link, &wire(9, ask.clone()), 2);
    assert!(matches!(actions[..], [Action::Deliver { .. }]));
    // Not in the name of others.
    let actions = receive(&mut links, link, &wire(8, ask), 2);
    assert!(matches!(actions[..], [Action::Drop(_)]));
    // The store hears nothing new when it tells the contact.
    assert_eq!(links.set_space(DB, SPACE, space(&[9]), 3), []);
    assert_eq!(links.link_to(voice(9)), Some(link));
}

#[test]
fn ten_requests_a_minute_of_all_together() {
    let mut links = new_links();
    links.opened(DB, 0);
    invited(&mut links, &[], 10 * MINUTE, 0);
    let mut ask = |number: u8, now| {
        let (link, _) = links.accepted(key(number), now);
        let actions = receive(&mut links, link, &join_request(number, SPACE + 1), now);
        actions.contains(&Action::Refuse(link))
    };
    for number in 10..20 {
        assert!(ask(number, u64::from(number)));
    }
    // Closed without an answer.
    assert!(!ask(20, SECOND));
    assert!(!ask(21, MINUTE + 9));
    assert!(ask(22, MINUTE + 10));
}

/// Many join at the same time, and some have to ask again because their connection was replaced. If
/// nobody answers, they wait for a long time, although they are members already.
#[test]
fn whoever_was_accepted_can_ask_again_however_many_others_have_asked() {
    let mut links = new_links();
    links.opened(DB, 0);
    invited(&mut links, &[], 10 * MINUTE, 0);
    let ask = |links: &mut Links, link, number: u8, now| {
        let actions = receive(links, link, &join_request(number, SPACE), now);
        let [Action::Deliver { message, database }] = actions[..] else {
            return false;
        };
        links.taken(message, database, now);
        links.answered(voice(number), join_response(JoinStatus::Accepted), now);
        true
    };
    let all: Vec<(LinkId, u8)> = (10..18).map(|n| (links.accepted(key(n), 0).0, n)).collect();
    for &(link, number) in &all {
        assert!(ask(&mut links, link, number, 0));
    }
    for &(link, number) in &all {
        assert!(ask(&mut links, link, number, 1), "{number}");
    }
    // The store tells their contacts. They have used up nothing of what is left for strangers.
    invited(
        &mut links,
        &[10, 11, 12, 13, 14, 15, 16, 17],
        10 * MINUTE,
        2,
    );
    for (number, is_heard) in [(30, true), (31, true), (32, false)] {
        let (link, _) = links.accepted(key(number), 2);
        assert_eq!(ask(&mut links, link, number, 2), is_heard, "{number}");
    }
    // Each has a limit of its own.
    let (link, number) = all[0];
    let heard = (0..20).filter(|_| ask(&mut links, link, number, 3)).count();
    assert_eq!(heard, 9);
    assert!(ask(&mut links, link, number, MINUTE + 3));
}

/// The space after the removal of device 1, and what this device is told.
fn without_the_first(partners: &[u8]) -> (Space, Arc<WireMessage>) {
    let notice = Arc::new(wire(
        0,
        Message::RemovedNotice(RemovedNotice {
            space: SPACE,
            by: PersonKey([1; 32]),
            device: device(1),
            sig: Signature([0; 64]),
        }),
    ));
    let removed = Removed {
        device: device(1),
        connection: Some(key(1)),
        notice: Arc::clone(&notice),
    };
    let space = Space {
        removed: vec![removed],
        ..space(partners)
    };
    (space, notice)
}

#[test]
fn whoever_was_removed_from_one_space_can_be_told_later() {
    let (mut links, actions) = links_with(&[1]);
    // They share another space too.
    let other = Space {
        tags: vec![SpaceTag([8; 32])],
        ..space(&[1])
    };
    links.set_space(DB, SPACE + 1, other, 0);
    let link = connect(&mut links, &actions, 0);
    let (without, message) = without_the_first(&[]);
    links.set_space(DB, SPACE, without, SECOND);
    // The first notice was lost, because its store could not take it.
    let reminder = send(link, message);
    let late = wire(1, have(1));
    let actions = receive(&mut links, link, &late, 20 * SECOND);
    assert_eq!(actions.iter().filter(|a| **a == reminder).count(), 1);
    assert!(!(actions.iter()).any(|action| matches!(action, Action::Deliver { .. })));
    // Not with every message.
    let actions = receive(&mut links, link, &late, 21 * SECOND);
    assert!(!actions.contains(&reminder));
    let actions = receive(&mut links, link, &late, 31 * SECOND);
    assert!(actions.contains(&reminder));
}

/// Its store can crash with the first notice, and says what it has only once after that.
#[test]
fn whoever_shows_too_early_that_it_was_not_told_is_told_later() {
    let (mut links, actions) = links_with(&[1]);
    let other = Space {
        tags: vec![SpaceTag([8; 32])],
        ..space(&[1])
    };
    links.set_space(DB, SPACE + 1, other, 0);
    let link = connect(&mut links, &actions, 0);
    let (without, message) = without_the_first(&[]);
    links.set_space(DB, SPACE, without, SECOND);
    let reminder = send(link, message);
    let late = wire(1, have(1));
    let actions = receive(&mut links, link, &late, 20 * SECOND);
    assert!(actions.contains(&reminder));
    let actions = receive(&mut links, link, &late, 24 * SECOND);
    assert!(!actions.contains(&reminder));
    assert_eq!(links.next_due(), Some(30 * SECOND));
    // Something else can happen at the same moment.
    let actions = links.set_saving(false, 30 * SECOND);
    assert_eq!(actions, [reminder]);
    // Once is enough, as long as it says nothing more.
    assert_eq!(links.next_due(), None);
}

#[test]
fn whoever_was_removed_gets_only_the_notice() {
    let (mut links, actions) = links_with(&[1, 2]);
    let ids = dials(&actions);
    for &(link, _) in &ids {
        links.connected(link, 0);
    }
    let link_of = |number| ids.iter().find(|(_, to)| *to == key(number)).unwrap().0;
    let (without, notice) = without_the_first(&[2]);
    let send = |link| send(link, Arc::clone(&notice));
    let link = link_of(1);
    let actions = links.set_space(DB, SPACE, without, SECOND);
    let expected = [send(link), Action::Lost(voice(1)), Action::Close(link)];
    assert_eq!(actions, expected);
    // It comes again. No store starts for it.
    links.ended(DB, Ending::Crashed, SECOND);
    let (link, actions) = links.accepted(key(1), 2 * SECOND);
    assert_eq!(actions, [send(link), Action::Close(link)]);
    assert_eq!(links.link_to(voice(2)), Some(link_of(2)));
}

#[test]
fn memory_is_limited_for_each_and_for_all() {
    let everybody: Vec<u8> = (1..=32).collect();
    let (mut links, actions) = links_with(&everybody);
    let ids: Vec<LinkId> = dials(&actions).into_iter().map(|(link, _)| link).collect();
    for &link in &ids {
        links.connected(link, 0);
    }
    let largest = MAX_MESSAGE_BYTES as u64;
    let (link, actions) = links.accepted(key(99), 0);
    assert_eq!(actions, [Action::Close(link)]);

    let mut reading = Vec::new();
    let mut waiting = Vec::new();
    for &link in &ids {
        let (message, actions) = links.offered(link, largest, 0);
        let message = message.unwrap();
        if actions == [Action::Read(message)] {
            assert!(waiting.is_empty());
            reading.push(message);
        } else {
            assert_eq!(actions, []);
            waiting.push(message);
        }
    }
    assert_eq!(reading.len(), 128_000_000 / MAX_MESSAGE_BYTES);
    // A small one would fit, but it waits its turn. Otherwise a large one might never get one.
    let (small, actions) = links.offered(ids[31], 100, 0);
    assert_eq!(actions, []);
    // The first one is done, and the next one begins.
    let from = everybody
        .iter()
        .find(|&&n| links.link_to(voice(n)) == Some(ids[0]));
    let actions = links.arrived(reading[0], &wire(*from.unwrap(), have(1)), SECOND);
    let [Action::Deliver { message, .. }] = actions[..] else {
        panic!("{actions:?}");
    };
    assert_eq!(links.taken(message, DB, SECOND), [Action::Read(waiting[0])]);

    // Whoever does not finish loses its connection, and all others get their turn.
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 2 * MINUTE);
    let read = |message: &MessageId| actions.contains(&Action::Read(*message));
    assert!(waiting[1..].iter().all(read));
    assert!(
        !read(&small.unwrap()),
        "its partner still sends the large one"
    );
}

#[test]
fn a_message_that_is_too_long_ends_the_connection() {
    for bytes in [0, MAX_MESSAGE_BYTES as u64 + 1, u64::MAX] {
        let (mut links, actions) = links_with(&[1]);
        let link = connect(&mut links, &actions, 0);
        let (message, actions) = links.offered(link, bytes, 0);
        assert_eq!(message, None);
        assert_eq!(actions, [Action::Close(link), Action::Lost(voice(1))]);
        assert_eq!(links.used_bytes(), 0);
    }
}

#[test]
fn the_own_key_is_never_a_partner() {
    let (mut links, actions) = links_with(&[0]);
    assert_eq!(actions, []);
    assert_eq!(links.next_due(), None);
    let (link, actions) = links.accepted(key(0), 0);
    assert_eq!(actions, [Action::Close(link)]);
}

#[test]
fn a_database_that_is_deleted_is_forgotten() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    receive(&mut links, link, &wire(1, have(1)), 0);
    let actions = links.remove_database(DB, SECOND);
    assert!(actions.contains(&Action::Close(link)));
    assert_eq!((links.used_bytes(), links.next_due()), (0, None));
}

// Joining and leaving, from the side of the device that does it.

const OTHER: u64 = 8;

fn voice_in(space: u64) -> Voice {
    Voice { space, ..voice(1) }
}

/// Device 1 has invited this one.
fn hosted(partners: &[u8]) -> Space {
    Space {
        host: Some(Partner::host(device(1), key(1), vec![address(1, 1)])),
        ..space(partners)
    }
}

fn answer_for(space: u64, status: JoinStatus) -> WireMessage {
    let response = JoinResponse {
        space,
        status,
        home: device(1),
        key_package: None,
        checkpoint: None,
    };
    wire(1, Message::JoinResponse(response))
}

/// This device wants to join both spaces, and is connected with the host.
fn two_joins() -> (Links, LinkId) {
    let mut links = new_links();
    links.opened(DB, 0);
    links.set_space(DB, SPACE, hosted(&[]), 0);
    // One call for both.
    let first = links.set_space(DB, OTHER, hosted(&[]), 0);
    assert_eq!(dials(&first), []);
    let link = LinkId(1);
    let actions = links.connected(link, 0);
    assert_eq!(actions, [Action::Reached(voice_in(SPACE))]);
    (links, link)
}

/// The store of the host may have to start first, which can take longer than the other one stays.
#[test]
fn an_awaited_answer_starts_the_store_that_has_asked() {
    for is_asleep in [false, true] {
        let (mut links, link) = two_joins();
        if !is_asleep {
            // Nobody has asked anymore, and so nobody is woken up.
            links.refused(link, 1);
            links.refused(link, 1);
        }
        links.ended(DB, in_order_with(BTreeMap::new()), 2);
        let yes = answer_for(SPACE, JoinStatus::Accepted);
        let actions = receive(&mut links, link, &yes, 10 * SECOND);
        assert_eq!(starts(&actions), is_asleep, "{actions:?}");
        if is_asleep {
            let actions = links.opened(DB, 11 * SECOND);
            assert_eq!(actions[0], Action::Reached(voice_in(SPACE)));
            let is_answer = |action: &Action| matches!(action, Action::Deliver { .. });
            assert!(actions.iter().any(is_answer), "{actions:?}");
        }
    }
    // Without an answer, the others have their turn.
    let (mut links, link) = two_joins();
    links.ended(DB, in_order_with(BTreeMap::new()), 2);
    let until = links.next_due().unwrap();
    assert!(until <= MINUTE, "{until}");
    links.tick(until);
    let late = answer_for(SPACE, JoinStatus::Accepted);
    assert!(!starts(&receive(&mut links, link, &late, until + 1)));
}

#[test]
fn stores_ask_a_host_one_after_the_other() {
    let (mut links, link) = two_joins();
    assert_eq!(links.link_to(voice_in(SPACE)), Some(link));
    assert_eq!(links.link_to(voice_in(OTHER)), None);
    let yes = answer_for(SPACE, JoinStatus::Accepted);
    let actions = receive(&mut links, link, &yes, 1);
    assert!(matches!(actions[0], Action::Deliver { .. }));
    assert_eq!(actions[1..], [Action::Reached(voice_in(OTHER))]);
    // The first one goes on, and the second one hears no.
    let no = links.refused(link, 2);
    let lost = [
        Action::Refused(voice_in(OTHER)),
        Action::Lost(voice_in(OTHER)),
    ];
    assert_eq!(no, lost);
    assert_eq!(links.link_to(voice_in(SPACE)), Some(link));
    // Somebody who has asked for nothing cannot be refused.
    assert_eq!(links.refused(link, 3), []);
}

/// The host says yes, and speaks about the space at once. The store has not read the yes yet, so nobody
/// here knows the tag. If that space asked again now, the host would not hear the question of the next one.
#[test]
fn a_space_that_has_its_yes_does_not_ask_while_another_one_has_its_turn() {
    let (mut links, link) = two_joins();
    let yes = answer_for(SPACE, JoinStatus::Accepted);
    receive(&mut links, link, &yes, 1);
    assert_eq!(links.link_to(voice_in(OTHER)), Some(link));
    let ask = Message::SnapshotRequest(SnapshotRequest {
        space_tag: SpaceTag([8; 32]),
        copy: None,
        from: 0,
    });
    let actions = receive(&mut links, link, &wire(1, ask), 2);
    assert!(matches!(actions[..], [Action::Drop(_)]), "{actions:?}");
    // Its copy goes on meanwhile.
    assert_eq!(links.link_to(voice_in(SPACE)), Some(link));
    // Then it asks once more, because it may lack a key.
    let waits = answer_for(OTHER, JoinStatus::WaitingForHome);
    let actions = receive(&mut links, link, &waits, 3);
    let asks = |actions: &[Action]| actions.contains(&Action::Reached(voice_in(SPACE)));
    assert!(asks(&actions), "{actions:?}");
    let actions = receive(&mut links, link, &yes, 4);
    assert!(!asks(&actions), "{actions:?}");
    assert_eq!(links.link_to(voice_in(SPACE)), Some(link));
}

/// A new computer is a stranger for the one that invites it, which ends the connection after each answer
/// that is no yes. The home of the first space may stay away for weeks.
#[test]
fn a_space_that_waits_for_its_home_does_not_keep_the_others_away() {
    let (mut links, mut link) = two_joins();
    let waits = |space| answer_for(space, JoinStatus::WaitingForHome);
    let mut now = 0;
    // The third and the fourth time, the host ends the connection without any answer, because it cannot
    // open the store.
    for (number, space) in [SPACE, OTHER, SPACE, OTHER, SPACE, OTHER]
        .iter()
        .enumerate()
    {
        assert_eq!(links.link_to(voice_in(*space)), Some(link), "{number}");
        if ![2, 3].contains(&number) {
            for action in receive(&mut links, link, &waits(*space), now + 1) {
                if let Action::Deliver { message, database } = action {
                    links.taken(message, database, now + 1);
                }
            }
        }
        links.closed(link, now + 2);
        let (due, actions) = wait(&mut links);
        link = dials(&actions)[0].0;
        now = due;
        links.connected(link, now);
    }
    // The second space joins over the connection that the first one has begun.
    receive(&mut links, link, &waits(SPACE), now + 1);
    let yes = answer_for(OTHER, JoinStatus::Accepted);
    assert_eq!(links.link_to(voice_in(OTHER)), Some(link));
    receive(&mut links, link, &yes, now + 2);
    assert_eq!(links.link_to(voice_in(OTHER)), Some(link));
}

/// The store only knows devices. If it heard of each end of a turn, all its other spaces would ask the
/// host again, which hears only one of them.
#[test]
fn the_end_of_a_turn_is_no_loss_while_the_host_is_there_for_others() {
    let (mut links, link) = two_joins();
    receive(
        &mut links,
        link,
        &answer_for(SPACE, JoinStatus::Accepted),
        1,
    );
    for space in [SPACE, OTHER] {
        assert!(links.is_host(voice_in(space)));
    }
    let no = links.refused(link, 2);
    assert_eq!(links.for_stores(no), [Action::Refused(voice_in(OTHER))]);
    // When the connection ends, it is gone for all.
    let ended = links.closed(link, 3);
    let lost = Action::Lost(voice_in(SPACE));
    assert!(links.for_stores(ended).contains(&lost));
}

/// The host knows this device already and so refuses its invitation. But this one cannot know it, so
/// it has to be able to go on.
#[test]
fn a_device_that_has_joined_can_speak_after_its_invitation_is_refused() {
    let mut links = new_links();
    links.opened(DB, 0);
    let here = Space {
        has_joined: true,
        ..hosted(&[])
    };
    links.set_space(DB, SPACE, here.clone(), 0);
    links.set_space(DB, OTHER, hosted(&[]), 0);
    let link = LinkId(1);
    links.connected(link, 0);
    // The next one has its turn, and the first one stays.
    let next = [
        Action::Refused(voice_in(SPACE)),
        Action::Reached(voice_in(OTHER)),
    ];
    assert_eq!(links.refused(link, 1), next);
    assert_eq!(links.link_to(voice_in(SPACE)), Some(link));
    // This counts for one connection only. The other one has heard nothing yet, so it comes first.
    links.closed(link, 2);
    let (now, actions) = wait(&mut links);
    let link = dials(&actions)[0].0;
    let actions = links.connected(link, now);
    assert_eq!(actions, [Action::Reached(voice_in(OTHER))]);
    let next = [
        Action::Refused(voice_in(OTHER)),
        Action::Lost(voice_in(OTHER)),
        Action::Reached(voice_in(SPACE)),
    ];
    assert_eq!(links.refused(link, now + 1), next);
}

/// For the host, this device is a stranger, and strangers can only ask to join. It would close the
/// connection each time, and nobody could ever join.
#[test]
fn a_host_that_has_left_another_space_is_asked_and_not_told() {
    let mut links = new_links();
    links.opened(DB, 0);
    let (without, notice) = without_the_first(&[]);
    links.set_space(DB, SPACE, without, 0);
    let actions = links.set_space(DB, OTHER, hosted(&[]), 0);
    let link = dials(&actions)[0].0;
    let actions = links.connected(link, 0);
    assert_eq!(actions, [Action::Reached(voice_in(OTHER))]);
    // It has not heard of the removal yet, and says what it has.
    let actions = receive(&mut links, link, &wire(1, have(1)), 1);
    assert!(actions.contains(&send(link, Arc::clone(&notice))));
    // If it comes by itself, it knows this device.
    let (link, actions) = links.accepted(key(1), MINUTE);
    assert!(actions.contains(&send(link, notice)));
}

/// This device was removed from a space and does not know it, so it takes the host for a partner. The
/// host takes it for a stranger, who may say only one thing. That has to be the request.
#[test]
fn only_the_request_is_said_to_a_host_until_it_shows_that_it_knows_this_device() {
    let begin = || {
        let mut links = new_links();
        links.opened(DB, 0);
        links.set_space(DB, SPACE, space(&[1]), 0);
        links.set_space(DB, OTHER, hosted(&[]), 0);
        let link = LinkId(1);
        let actions = links.connected(link, 0);
        assert_eq!(actions, [Action::Reached(voice_in(OTHER))]);
        assert_eq!(links.link_to(voice_in(SPACE)), None);
        assert_eq!(links.link_to(voice_in(OTHER)), Some(link));
        (links, link)
    };
    let reached = Action::Reached(voice_in(SPACE));

    // It has let this device in, or refuses it and stays.
    let (mut links, link) = begin();
    let yes = answer_for(OTHER, JoinStatus::Accepted);
    assert!(receive(&mut links, link, &yes, 1).contains(&reached));
    assert_eq!(links.link_to(voice_in(SPACE)), Some(link));
    let (mut links, link) = begin();
    assert!(links.refused(link, 1).contains(&reached));

    // It says something about the other space.
    let (mut links, link) = begin();
    assert!(receive(&mut links, link, &wire(1, have(1)), 1).contains(&reached));

    // Nobody answers.
    let (mut links, _) = begin();
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 40 * SECOND);
    assert!(actions.contains(&reached));

    // Whoever calls by itself knows this device.
    let (mut links, link) = begin();
    links.closed(link, 1);
    let (_, actions) = links.accepted(key(1), 2);
    assert!(actions.contains(&reached));
}

/// The other side tells of the removal before it hangs up. That does not show that more may be said.
#[test]
fn a_notice_reaches_the_store_while_the_host_is_asked() {
    let mut links = new_links();
    links.opened(DB, 0);
    links.set_space(DB, SPACE, space(&[1]), 0);
    links.set_space(DB, OTHER, hosted(&[]), 0);
    let link = LinkId(1);
    links.connected(link, 0);
    let (_, notice) = without_the_first(&[]);
    let notice = wire(1, notice.message.clone());
    let actions = receive(&mut links, link, &notice, 1);
    assert!(
        matches!(actions[..], [Action::Deliver { .. }]),
        "{actions:?}"
    );
    assert_eq!(links.link_to(voice_in(SPACE)), None);
}

/// Nobody is started only to say nothing, and nothing is said for it either.
#[test]
fn a_store_that_sleeps_greets_a_host_only_after_the_answer() {
    let mut links = new_links();
    links.opened(DB, 0);
    links.opened(DatabaseId(9), 0);
    links.set_space(DatabaseId(9), SPACE, space(&[1]), 0);
    links.ended(DatabaseId(9), in_order(1), 0);
    links.set_space(DB, OTHER, hosted(&[]), 0);
    let link = LinkId(1);
    let actions = links.connected(link, 0);
    assert_eq!(actions, [Action::Reached(voice_in(OTHER))]);
    let yes = answer_for(OTHER, JoinStatus::Accepted);
    let actions = receive(&mut links, link, &yes, 1);
    let says =
        |action: &Action| matches!(action, Action::Send { about, .. } if about.0 == DatabaseId(9));
    assert!(actions.iter().any(says), "{actions:?}");
}

/// A store knows only devices. When a partner left one of two spaces, the store sent nothing in the
/// other one either.
#[test]
fn a_store_hears_that_a_device_can_still_be_reached_in_another_space() {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, space(&[1]), 0);
    let link = connect(&mut links, &actions, 0);
    links.set_space(DB, OTHER, space(&[1]), 0);
    let actions = links.set_space(DB, OTHER, space(&[]), 1);
    assert_eq!(actions, [Action::Lost(voice_in(OTHER))]);
    let again = [
        Action::Lost(voice_in(OTHER)),
        Action::Reached(voice_in(SPACE)),
    ];
    assert_eq!(links.for_stores(actions), again);
    // Once is enough, or it would ask a host twice.
    assert_eq!(links.for_stores(again.to_vec()), again);
    // Without a connection, it is gone for all.
    let actions = links.closed(link, 2);
    assert_eq!(links.for_stores(actions.clone()), actions);
}

/// The store never got what the partner has said, and ends before it could compare. If the partner
/// sleeps too, nobody else can notice the difference.
#[test]
fn a_store_that_has_missed_something_is_spoken_for_if_it_ends_silently() {
    let last = Arc::new(wire(0, have(1)));
    let ends = || in_order_with(BTreeMap::from([(SPACE, Arc::clone(&last))]));
    let unknown = || {
        let Message::Have(mut later) = have(2) else {
            unreachable!()
        };
        later.space_tag = SpaceTag([9; 32]);
        wire(1, Message::Have(later))
    };
    for (crashes, speaks) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut links = new_links();
        links.opened(DB, 0);
        let actions = links.set_space(DB, SPACE, space(&[1]), 0);
        let link = connect(&mut links, &actions, 0);
        let says = send(link, Arc::clone(&last));
        if crashes {
            receive(&mut links, link, &wire(1, have(2)), 1);
            links.ended(DB, Ending::Crashed, 2);
            links.opened(DB, MINUTE);
        } else {
            // With a tag that is not known here.
            let actions = receive(&mut links, link, &unknown(), 1);
            assert!(actions.contains(&Action::Reached(voice(1))));
        }
        if speaks {
            links.said(link, voice(1));
        }
        let actions = links.ended(DB, ends(), 2 * MINUTE);
        assert_eq!(actions.contains(&says), !speaks, "{actions:?}");
        // Once is enough.
        links.opened(DB, 3 * MINUTE);
        assert!(!links.ended(DB, ends(), 4 * MINUTE).contains(&says));
    }
}

/// If the same happens to the store of the partner, nobody else would ever say something.
#[test]
fn a_store_that_ends_before_it_hears_of_a_connection_is_spoken_for() {
    let last = Arc::new(wire(0, have(1)));
    for heard_of in [BTreeSet::new(), BTreeSet::from([device(1)])] {
        let mut links = new_links();
        links.opened(DB, 0);
        let actions = links.set_space(DB, SPACE, space(&[1]), 0);
        let link = connect(&mut links, &actions, 0);
        let has_heard = !heard_of.is_empty();
        let haves = BTreeMap::from([(SPACE, Arc::clone(&last))]);
        let actions = links.ended(DB, Ending::InOrder { haves, heard_of }, 1);
        let says = send(link, Arc::clone(&last));
        assert_eq!(actions.contains(&says), !has_heard, "{actions:?}");
    }
}

/// Nobody was there to hear the first refusal, so the store asks again, and needs a turn for that.
#[test]
fn a_store_that_slept_during_a_refusal_hears_the_next_one() {
    let mut links = new_links();
    links.opened(DB, 0);
    let here = Space {
        has_joined: true,
        ..hosted(&[])
    };
    links.set_space(DB, SPACE, here, 0);
    let link = LinkId(1);
    links.connected(link, 0);
    links.ended(DB, in_order_with(BTreeMap::new()), 1);
    links.refused(link, 2);
    let actions = links.opened(DB, 3);
    assert_eq!(actions, [Action::Reached(voice_in(SPACE))]);
    let actions = links.refused(link, 4);
    assert_eq!(actions[0], Action::Refused(voice_in(SPACE)));
}

/// A store that was started again does not know that it was let in, and asks once more.
#[test]
fn a_store_that_was_started_again_hears_a_refusal() {
    for ending in [in_order_with(BTreeMap::new()), Ending::Crashed] {
        let mut links = new_links();
        links.opened(DB, 0);
        links.set_space(DB, SPACE, hosted(&[]), 0);
        let link = LinkId(1);
        links.connected(link, 0);
        let yes = answer_for(SPACE, JoinStatus::Accepted);
        for action in receive(&mut links, link, &yes, 1) {
            if let Action::Deliver { message, database } = action {
                links.taken(message, database, 1);
            }
        }
        links.ended(DB, ending, 2);
        let actions = links.opened(DB, 3);
        assert_eq!(actions, [Action::Reached(voice_in(SPACE))]);
        let actions = links.refused(link, 4);
        assert_eq!(actions[0], Action::Refused(voice_in(SPACE)));
    }
}

/// The host can be busy with another device for longer than a store waits.
#[test]
fn a_store_that_sleeps_before_it_has_everything_is_started_again() {
    let mut links = new_links();
    links.opened(DB, 0);
    links.set_space(DB, SPACE, hosted(&[]), 0);
    let link = LinkId(1);
    links.connected(link, 0);
    let yes = answer_for(SPACE, JoinStatus::Accepted);
    for action in receive(&mut links, link, &yes, 1) {
        if let Action::Deliver { message, database } = action {
            links.taken(message, database, 1);
        }
    }
    // It goes on by itself while it runs.
    assert_eq!(links.next_due(), None);
    links.ended(DB, in_order_with(BTreeMap::new()), 2 * MINUTE);
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 7 * MINUTE);
    assert_eq!(actions, [Action::Start(DB)]);
    let actions = links.opened(DB, now);
    assert_eq!(actions, [Action::Reached(voice_in(SPACE))]);
}

#[test]
fn a_host_that_does_not_answer_is_asked_again_later() {
    let (mut links, _) = two_joins();
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 40 * SECOND);
    let next = [
        Action::Lost(voice_in(SPACE)),
        Action::Reached(voice_in(OTHER)),
    ];
    assert_eq!(actions, next);
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 80 * SECOND);
    let next = [
        Action::Lost(voice_in(OTHER)),
        Action::Reached(voice_in(SPACE)),
    ];
    assert_eq!(actions, next);
}

#[test]
fn a_host_is_called_every_five_minutes_at_least() {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, hosted(&[]), 0);
    let (mut link, mut now, mut longest) = (dials(&actions)[0].0, 0, 0);
    for _ in 0..13 {
        links.closed(link, now);
        let (due, actions) = wait(&mut links);
        longest = longest.max(due - now);
        (link, now) = (dials(&actions)[0].0, due);
    }
    assert_eq!(longest, 5 * MINUTE);
}

/// A partner in another space is connected all the time, so the turn has to come back by itself.
#[test]
fn whoever_waits_for_the_home_asks_a_partner_again() {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, space(&[1]), 0);
    let link = connect(&mut links, &actions, 0);
    let actions = links.set_space(DB, OTHER, hosted(&[]), 0);
    assert_eq!(actions, [Action::Reached(voice_in(OTHER))]);
    let waits = answer_for(OTHER, JoinStatus::WaitingForHome);
    let actions = receive(&mut links, link, &waits, SECOND);
    assert!(actions.contains(&Action::Lost(voice_in(OTHER))));
    // The home may decide at once, so the first pauses are short.
    let mut last = SECOND;
    for pause in [2, 4, 8, 16, 30, 30] {
        let again = vec![Action::Reached(voice_in(OTHER))];
        assert_eq!(wait(&mut links), (last + pause * SECOND, again));
        last += pause * SECOND;
        let more = receive(&mut links, link, &waits, last);
        for action in more {
            if let Action::Deliver { message, database } = action {
                links.taken(message, database, last);
            }
        }
    }
    for action in actions {
        if let Action::Deliver { message, database } = action {
            links.taken(message, database, last);
        }
    }
    // A store that sleeps is started for that, but then not as often.
    links.ended(DB, in_order(1), last + SECOND);
    let (now, actions) = wait(&mut links);
    assert!(starts(&actions), "{actions:?}");
    assert_eq!(now, last + 30 * SECOND + 5 * MINUTE);
    let actions = links.opened(DB, now + 1);
    assert!(actions.contains(&Action::Reached(voice_in(OTHER))));
}

/// Another computer of the same person can only pass the question on. The store has nothing else to do in
/// the meantime, and ends.
#[test]
fn a_store_that_sleeps_asks_soon_whether_the_home_has_decided() {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, space(&[1]), 0);
    let link = connect(&mut links, &actions, 0);
    links.set_space(DB, OTHER, hosted(&[]), 0);
    let waits = answer_for(OTHER, JoinStatus::WaitingForHome);
    for action in receive(&mut links, link, &waits, SECOND) {
        if let Action::Deliver { message, database } = action {
            links.taken(message, database, SECOND);
        }
    }
    links.ended(DB, in_order(1), SECOND + 1);
    let (now, actions) = wait(&mut links);
    assert!(starts(&actions), "{actions:?}");
    assert_eq!(now, 5 * SECOND);
}

#[test]
fn a_host_that_knows_this_device_is_a_partner_like_all_others() {
    let mut links = new_links();
    links.opened(DB, 0);
    let actions = links.set_space(DB, SPACE, hosted(&[1]), 0);
    let link = connect(&mut links, &actions, 0);
    receive(
        &mut links,
        link,
        &answer_for(SPACE, JoinStatus::Accepted),
        0,
    );
    assert_eq!(links.set_space(DB, SPACE, space(&[1]), 1), []);
    assert_eq!(links.link_to(voice(1)), Some(link));
    // Without the space, nobody needs the connection.
    let actions = links.remove_space(DB, SPACE, 2);
    let gone = [Action::Lost(voice(1)), Action::Close(link)];
    assert_eq!(actions, gone);
    assert_eq!(links.next_due(), None);
}

/// The helper has the space, and its store sleeps.
#[test]
fn a_request_to_leave_starts_the_store_that_can_do_it() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.ended(DB, in_order(1), 0);
    let person = PersonSecret::from_seed([1; 32]);
    let request = |space| Message::LeaveRequest(LeaveRequest::sign(&person, space, device(1)));
    let actions = receive(&mut links, link, &wire(1, request(OTHER)), MINUTE);
    assert!(!starts(&actions));
    let actions = receive(&mut links, link, &wire(1, request(SPACE)), MINUTE);
    assert!(starts(&actions));
}

#[test]
fn whoever_was_removed_already_and_asks_to_leave_gets_the_notice() {
    let (mut links, actions) = links_with(&[1]);
    links.set_space(DB, OTHER, space(&[1]), 0);
    let link = connect(&mut links, &actions, 0);
    let (without, notice) = without_the_first(&[]);
    links.set_space(DB, SPACE, without, 1);
    let person = PersonSecret::from_seed([1; 32]);
    let request = LeaveRequest::sign(&person, SPACE, device(1));
    let actions = receive(
        &mut links,
        link,
        &wire(1, Message::LeaveRequest(request)),
        2,
    );
    assert_eq!(actions[0], send(link, notice));
}

// Energy.

#[test]
fn on_battery_a_connection_that_nobody_needs_rests() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.sent(link, 10 * SECOND);
    assert_eq!(links.set_saving(true, 20 * SECOND), []);
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 40 * SECOND);
    let rests = [Action::Rest(link), Action::Lost(voice(1))];
    assert_eq!(actions, rests);
    // It is no failure, and so it goes on.
    let (now, actions) = wait(&mut links);
    assert_eq!(now, 40 * SECOND + 5 * MINUTE);
    let link = connect(&mut links, &actions, now);
    let (now, actions) = wait(&mut links);
    assert_eq!(
        (now, &actions[0]),
        (70 * SECOND + 5 * MINUTE, &Action::Rest(link))
    );
    // Somebody looks at an app again.
    let actions = links.set_saving(false, now + 2 * SECOND);
    let link = connect(&mut links, &actions, now + 2 * SECOND);
    assert_eq!(links.link_to(voice(1)), Some(link));
    assert_eq!(links.next_due(), None);
}

#[test]
fn the_other_side_leaves_the_one_that_rests_alone() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.rested(link, 30 * SECOND);
    // If the other one does not come back, this one tries it.
    assert_eq!(
        links.next_due(),
        Some(30 * SECOND + 5 * MINUTE + 75 * SECOND)
    );
    // It comes back.
    let (link, _) = links.accepted(key(1), 30 * SECOND + 5 * MINUTE);
    assert_eq!(links.link_to(voice(1)), Some(link));
    assert_eq!(links.next_due(), None);
}

/// Both save energy, and the other one was the first to rest.
#[test]
fn whoever_was_left_alone_connects_as_soon_as_somebody_looks() {
    let (mut links, actions) = links_with(&[1]);
    let link = connect(&mut links, &actions, 0);
    links.set_saving(true, 0);
    links.rested(link, 20 * SECOND);
    let actions = links.set_saving(false, 40 * SECOND);
    let link = connect(&mut links, &actions, 40 * SECOND);
    assert_eq!(links.link_to(voice(1)), Some(link));
}

#[test]
fn a_join_goes_on_while_saving_energy() {
    let (mut links, link) = two_joins();
    links.set_saving(true, 0);
    receive(
        &mut links,
        link,
        &answer_for(SPACE, JoinStatus::Accepted),
        1,
    );
    receive(
        &mut links,
        link,
        &answer_for(OTHER, JoinStatus::Accepted),
        1,
    );
    assert_eq!(links.next_due(), None);
    // And so it does on the side of the host.
    let mut links = new_links();
    links.opened(DB, 0);
    links.set_saving(true, 0);
    invited(&mut links, &[], MINUTE, 0);
    let (link, _) = links.accepted(key(9), 0);
    receive(&mut links, link, &join_request(9, SPACE), 0);
    links.answered(voice(9), join_response(JoinStatus::Accepted), 1);
    assert_eq!(links.next_due(), None);
}

#[test]
fn a_preview_is_all_that_a_look_gets() {
    let mut links = new_links();
    links.opened(DB, 0);
    invited(&mut links, &[], MINUTE, 0);
    let (link, _) = links.accepted(key(9), 0);
    receive(&mut links, link, &join_request(9, SPACE), 0);
    let preview = Preview {
        space: SPACE,
        members: 2,
        rows: 3,
    };
    let preview = Arc::new(wire(0, Message::Preview(preview)));
    let actions = links.answered(voice(9), Arc::clone(&preview), 1);
    assert_eq!(actions, [send(link, preview), Action::Close(link)]);
}
