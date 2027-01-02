//! What goes into the mailbox of a space and what is taken from it, without a server.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::apply::Outcome;
use crate::change::Change;
use crate::contact::Contact;
use crate::crypto::{ConnectionSecret, DeviceKey, DeviceSecret, EpochKey, PersonSecret, SpaceTag};
use crate::decide::{Decided, Draft, Wish};
use crate::exchange::{MAX_WAIT_FOR_LOST_MS, Session};
use crate::governance::{DeviceRecord, Role};
use crate::identity::{DeviceCert, assert_strictly_canonical};
use crate::mail::{
    FromMail, LEAVING_SECS, Line, MailStock, MailTaken, NamesKey, Spot, ToMail, What, lacks_names,
};
use crate::ordered::Member;
use crate::schema::Schema;
use crate::server::{SealedKey, Server, SignerLink, example};
use crate::test_tables::{insert, schema};
use crate::tx::{Hash, MailRecord, Records, Tx};
use crate::tx_mem::MemTx;

const SPACE: u64 = 7;
const NOW: u64 = 1_800_000_000;

/// What the server keeps, and where.
#[derive(Debug, Clone, PartialEq)]
struct Piece {
    spot: Spot,
    bytes: Vec<u8>,
}

struct Device<'a> {
    person: PersonSecret,
    secret: DeviceSecret,
    tx: MemTx<'a>,
    session: Session,
}

fn server(person: &PersonSecret) -> Server {
    example(&[person.public()], [5; 32])
}

impl<'a> Device<'a> {
    fn contact(&self, n: u8) -> Contact {
        let connection = ConnectionSecret::from_seed([70 + n; 32]).public();
        Contact::sign(&self.secret, connection, vec![], 1).unwrap()
    }

    fn write(&mut self, id: u64, title: &str) {
        let change = Change::new(&schema(), vec![insert(id, title)]).unwrap();
        let (outcome, _) = self.session.local(&mut self.tx, &change).unwrap();
        assert!(matches!(outcome, Outcome::Applied(_)), "{outcome:?}");
    }

    fn decide(&mut self, wish: &Wish) {
        let draft = Draft::new(&self.session, &self.tx, wish).unwrap();
        let signed = draft.sign(&self.person);
        let decided = draft.save(&mut self.session, &mut self.tx, signed).unwrap();
        assert!(matches!(decided, Decided::Saved(_)), "{decided:?}");
    }

    fn stock_at(&mut self, at: Option<SpaceTag>) -> Option<MailStock> {
        (self.session.mail_stock(&mut self.tx, at, NOW)).unwrap()
    }

    fn stock(&mut self) -> MailStock {
        self.stock_at(None).unwrap()
    }

    /// Everything that this device could bring under this name, as if the server had nothing.
    fn pieces(&mut self, at: SpaceTag) -> Vec<(What, Piece)> {
        let stock = self.stock_at(Some(at)).unwrap();
        assert_eq!(stock.at, at);
        let mut all = Vec::new();
        for line in stock.lines {
            let mut after = line.after;
            while after < line.last {
                let Some(piece) = self.piece(stock.names, at, line.what, after, u64::MAX) else {
                    panic!("{line:?} has nothing after {after}");
                };
                assert!(piece.spot.number > after);
                after = piece.spot.number;
                all.push((line.what, piece));
            }
            assert_eq!(after, line.last, "{line:?}");
        }
        all
    }

    /// As the sync service gives it to the server.
    fn piece(
        &self,
        names: NamesKey,
        at: SpaceTag,
        what: What,
        after: u64,
        up_to: u64,
    ) -> Option<Piece> {
        let piece = (self.session).mail_piece(&self.tx, at, what, after, up_to);
        piece.unwrap().map(|(number, bytes)| Piece {
            spot: Spot {
                tag: at,
                stream: names.name(what),
                number,
            },
            bytes,
        })
    }

    /// Returns whether it could do something with it, or ever will. The server had it under the name `at`.
    fn take(&mut self, at: SpaceTag, piece: &Piece) -> bool {
        let spot = Spot {
            tag: at,
            ..piece.spot
        };
        match (self.session)
            .take_mail(&mut self.tx, &spot, &piece.bytes)
            .unwrap()
        {
            MailTaken::Done(_) => true,
            MailTaken::Later => false,
            MailTaken::More(mut work) => {
                while (self.session.go_on(&mut self.tx, &mut work).unwrap()).is_none() {}
                true
            }
        }
    }

    fn end(&self) -> (u64, u64) {
        let meta = self.tx.meta().unwrap().unwrap();
        (meta.epoch, meta.log_number)
    }
}

/// Ana owns the space and decides the order, Bob and Eva write. All know how to reach each other.
fn devices(schema: &Schema) -> [Device<'_>; 3] {
    let secrets = [1, 2, 3].map(|n| {
        let person = PersonSecret::from_seed([n; 32]);
        (person, DeviceSecret::from_seed([10 + n; 32]))
    });
    let roles = [Role::Owner, Role::Writer, Role::Writer];
    let members: BTreeMap<_, _> = (secrets.iter().zip(roles))
        .map(|((person, _), role)| (person.public(), role))
        .collect();
    let records: Vec<_> = (secrets.iter())
        .map(|(person, device)| DeviceRecord::from_cert(DeviceCert::for_device(person, device)))
        .collect();
    let home = secrets[0].1.public();
    let mut all = secrets.map(|(person, secret)| {
        let mut tx = MemTx::new(schema);
        let member = Member {
            schema,
            space: SPACE,
            device: secret.public(),
        };
        let key = EpochKey::from_bytes([0x55; 32]);
        member
            .create_with_roster(&mut tx, home, members.clone(), records.clone(), key)
            .unwrap();
        let mut session = Session::new(Arc::new(schema.clone()), SPACE, secret.clone());
        session.set_now_ms(NOW * 1_000);
        Device {
            person,
            secret,
            tx,
            session,
        }
    });
    let contacts = [0, 1, 2].map(|n| all[n].contact(n as u8));
    for device in &mut all {
        let members = device.session.member();
        let meta = members.meta(&device.tx).unwrap();
        let members = members.load_members(&device.tx, &meta).unwrap();
        (device
            .session
            .on_contacts(&mut device.tx, &members, &contacts))
        .unwrap();
    }
    all
}

/// The same with a server, which all of them have heard of.
fn with_server(schema: &Schema) -> [Device<'_>; 3] {
    let mut all = devices(schema);
    let server = server(&all[0].person);
    for device in &mut all {
        assert_eq!(device.stock_at(None), None);
    }
    let wish = Wish::SetServer {
        server: Some(server.clone()),
    };
    all[0].decide(&wish);
    let at = all[0].stock().at;
    let pieces = all[0].pieces(at);
    for device in &mut all[1..] {
        // They have heard of it from somebody else.
        let records = Records {
            mail: Some(Some(MailRecord {
                server: server.clone(),
                left: None,
                waits_until: None,
                memory: vec![],
            })),
            ..Records::default()
        };
        device.tx.write(&[], &records).unwrap();
        for (_, bytes) in &pieces {
            assert!(device.take(at, bytes));
        }
        assert_eq!(device.stock().server, server);
    }
    all
}

fn what_kind(what: What) -> &'static str {
    match what {
        What::Log(_) => "log",
        What::Changes(_) => "changes",
        What::Contact(_) => "contact",
        What::Card(_) => "card",
        What::Key(_) => "key",
        What::Offer(_) => "offer",
    }
}

#[test]
fn a_change_goes_to_the_home_and_back_without_anybody_meeting() {
    let schema = schema();
    let [mut ana, mut bob, mut eva] = with_server(&schema);
    bob.write(1, "milk");
    let at = bob.stock().at;
    let brought = bob.pieces(at);
    let own = brought
        .iter()
        .find(|(what, _)| what_kind(*what) == "changes");
    let (_, change) = own.expect("his own change");

    // Eva carries it, and could bring it too. She seals it in the same way, so the server keeps it once.
    assert!(eva.take(at, change));
    assert!(eva.pieces(at).iter().any(|(_, bytes)| bytes == change));
    let (_, before) = eva.end();

    assert!(ana.take(at, change));
    // Twice changes nothing.
    assert!(ana.take(at, change));
    let (_, end) = ana.end();
    assert_eq!(end, before + 1);
    for (_, bytes) in ana.pieces(at) {
        assert!(eva.take(at, &bytes) && bob.take(at, &bytes));
    }
    for device in [&bob, &eva] {
        assert_eq!(device.end(), ana.end());
        assert_eq!(device.tx.rows(), ana.tx.rows());
    }
    // Nobody has to bring it anymore.
    let kinds = |device: &mut Device<'_>| -> Vec<_> {
        (device.stock().lines.iter())
            .map(|line| what_kind(line.what))
            .collect()
    };
    assert!(!kinds(&mut bob).contains(&"changes") && !kinds(&mut eva).contains(&"changes"));
}

/// Bob is removed. Eva finds the new key under the old name, and everything after it.
#[test]
fn the_new_key_goes_to_whoever_stays() {
    let schema = schema();
    let [mut ana, mut bob, mut eva] = with_server(&schema);
    let old = ana.stock().at;
    let before = ana.stock().members;
    let his = bob.person.public();
    ana.decide(&Wish::RemoveMember { person: his });
    ana.write(2, "tea");
    let stock = ana.stock();
    let new = stock.at;
    assert_eq!(stock.tags, [new, old]);
    assert_ne!(stock.members, before);
    assert_eq!(
        ana.session.mail_members(&ana.tx).unwrap().connections.len(),
        2
    );

    let first = ana.pieces(old);
    let keys: Vec<_> = (first.iter())
        .filter(|(what, _)| what_kind(*what) == "key")
        .collect();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].0.receiver(), Some(eva.contact(2).cert.connection));
    let second = ana.pieces(new);

    // Even with all pieces, Bob learns only that he was removed.
    for (at, pieces) in [(old, &first), (new, &second)] {
        for (_, bytes) in pieces {
            bob.take(at, bytes);
        }
    }
    assert!(!bob.tx.epochs().unwrap().contains_key(&2));
    assert_ne!(bob.tx.rows(), ana.tx.rows());
    assert_eq!(bob.stock_at(None), None);

    // The server gives keys first.
    let key = keys[0].1.clone();
    assert!(eva.take(old, &key));
    for (_, bytes) in &first {
        assert!(eva.take(old, bytes));
    }
    for (_, bytes) in &second {
        assert!(eva.take(new, bytes));
    }
    assert_eq!(eva.end(), ana.end());
    assert_eq!(eva.tx.rows(), ana.tx.rows());
}

/// The home returns to an old copy, and only the mailbox still has what it has lost.
#[test]
fn the_home_waits_for_lost_entries_that_the_mailbox_shows() {
    let schema = schema();
    let [mut ana, ..] = with_server(&schema);
    let at = ana.stock().at;
    let restart = |ana: &mut Device<'_>, now_ms| {
        ana.session = Session::new(Arc::new(schema.clone()), SPACE, ana.secret.clone());
        ana.session.set_now_ms(now_ms);
    };
    let waits = |ana: &Device<'_>| {
        let meta = ana.tx.meta().unwrap().unwrap();
        ana.session.has_lost_entries(&meta)
    };
    let names = ana.stock().names;
    let last_piece = |ana: &Device<'_>| {
        let meta = ana.tx.meta().unwrap().unwrap();
        let log = What::Log(meta.term);
        (ana.piece(names, at, log, meta.log_number - 1, u64::MAX)).unwrap()
    };

    let mut now_ms = NOW * 1_000;
    // The second time, what it has waited for before does not count anymore.
    for first in [1, 11] {
        let old = ana.tx.clone();
        ana.write(first, &format!("m{first}"));
        ana.write(first + 1, &format!("t{first}"));
        let (end, rows) = (ana.end(), ana.tx.rows().clone());
        let (pieces, last) = (ana.pieces(at), last_piece(&ana));

        ana.tx = old;
        restart(&mut ana, now_ms);
        assert!(!waits(&ana));
        // One is missing before it, so it only shows how far the log went.
        ana.take(at, &last);
        assert!(waits(&ana));
        restart(&mut ana, now_ms);
        assert!(waits(&ana));
        let change = Change::new(&schema, vec![insert(50, "salt")]).unwrap();
        assert!(ana.session.local(&mut ana.tx, &change).is_err());

        // Seeing it again does not begin the time anew.
        let mut late = Device {
            person: PersonSecret::from_seed([1; 32]),
            secret: ana.secret.clone(),
            tx: ana.tx.clone(),
            session: ana.session.clone(),
        };
        (late.session).set_now_ms(now_ms + MAX_WAIT_FOR_LOST_MS - 1);
        late.take(at, &last);
        assert!(waits(&late));
        (late.session).set_now_ms(now_ms + MAX_WAIT_FOR_LOST_MS);
        assert!(!waits(&late));
        late.write(50, "salt");

        for (_, bytes) in &pieces {
            assert!(ana.take(at, bytes));
        }
        assert!(!waits(&ana));
        assert_eq!(ana.end(), end);
        assert_eq!(ana.tx.rows(), &rows);
        now_ms += 2 * MAX_WAIT_FOR_LOST_MS;
        restart(&mut ana, now_ms);
    }
}

#[test]
fn what_is_wrong_with_a_piece_counts_against_nobody() {
    let schema = schema();
    let [mut ana, mut bob, _] = with_server(&schema);
    bob.write(1, "milk");
    let at = bob.stock().at;
    let all = bob.pieces(at);
    let end = ana.end();
    for (_, piece) in &all {
        let bytes = &piece.bytes;
        let mut wrong = vec![
            vec![],
            bytes[..20].to_vec(),
            bytes[..bytes.len() - 1].to_vec(),
        ];
        for at in [0, 30, bytes.len() - 1] {
            let mut changed = bytes.clone();
            changed[at] ^= 1;
            wrong.push(changed);
        }
        for bytes in wrong {
            let spot = piece.spot;
            assert!(ana.take(at, &Piece { spot, bytes }));
        }
        // And the right one under another name.
        assert!(ana.take(SpaceTag([9; 32]), piece));
    }
    assert_eq!(ana.end(), end);
    assert!(ana.tx.meta().unwrap().unwrap().stopped.is_none());
    for (_, bytes) in &all {
        assert!(ana.take(at, bytes));
    }
    assert_eq!(ana.end(), (end.0, end.1 + 1));
}

/// The server knows the tag, and may know the keys of persons and devices. All that it could do with a
/// piece is to say that it was somewhere else.
#[test]
fn a_piece_counts_only_where_it_was_put() {
    let schema = schema();
    let [mut ana, mut bob, mut eva] = with_server(&schema);
    bob.write(1, "milk");
    bob.write(2, "salt");
    let at = bob.stock().at;
    let all = bob.pieces(at);
    let names: BTreeSet<_> = all.iter().map(|(_, piece)| piece.spot.stream).collect();
    assert!(names.len() > 2);
    let (end, before) = (ana.end(), ana.tx.contacts().unwrap());
    let carried = |device: &Device<'_>| device.tx.carried().unwrap();
    let none = carried(&eva);
    for (_, piece) in &all {
        let other = |change: &dyn Fn(&mut Spot)| {
            let mut wrong = piece.clone();
            change(&mut wrong.spot);
            wrong
        };
        let mut wrong = vec![
            other(&|spot| spot.number += 1),
            other(&|spot| spot.number -= 1),
            other(&|spot| spot.stream[31] ^= 1),
        ];
        let others = names.iter().filter(|name| **name != piece.spot.stream);
        wrong.extend(others.map(|name| other(&|spot| spot.stream = *name)));
        for wrong in &wrong {
            assert!(ana.take(at, wrong) && eva.take(at, wrong));
        }
    }
    assert_eq!(ana.end(), end);
    assert_eq!(ana.tx.contacts().unwrap(), before);
    assert_eq!(carried(&eva), none);
    for (_, piece) in &all {
        assert!(ana.take(at, piece));
    }
    assert_eq!(ana.end(), (end.0, end.1 + 2));
}

/// Without the key of the epoch, nobody can find out which stream is whose.
#[test]
fn the_names_of_the_streams_come_from_a_key_that_only_members_have() {
    let schema = schema();
    let [mut ana, mut bob, _] = with_server(&schema);
    let stock = ana.stock();
    // All members find the same ones.
    assert_eq!(stock.names, bob.stock().names);
    let (device, person) = (bob.secret.public(), bob.person.public());
    let connection = bob.contact(1).cert.connection;
    let all = [
        What::Log(1),
        What::Log(2),
        What::Changes(device),
        What::Contact(device),
        What::Changes(DeviceKey(person.0)),
        What::Card(person),
        What::Key(connection),
        What::Offer(connection),
    ];
    let named =
        |names: &NamesKey| -> BTreeSet<_> { all.iter().map(|&what| names.name(what)).collect() };
    let its = named(&stock.names);
    assert_eq!(its.len(), all.len());
    // The same name of the space with another key, and the other way round.
    let key = ana.tx.epochs().unwrap()[&1].key.clone();
    let others = [
        NamesKey::new(&EpochKey::from_bytes([0x56; 32]), stock.at),
        NamesKey::new(&key, SpaceTag([9; 32])),
    ];
    assert_eq!(named(&NamesKey::new(&key, stock.at)), its);
    for names in others {
        assert!(named(&names).is_disjoint(&its));
    }
    assert!(!format!("{stock:?}").contains("NamesKey("));

    // A new epoch has new names.
    ana.decide(&Wish::RemoveMember { person });
    let next = ana.stock();
    assert_ne!(next.at, stock.at);
    assert!(named(&next.names).is_disjoint(&its));
}

/// The contact of a new device can be there before the entry that lets it in. Nobody would bring it
/// again.
#[test]
fn a_contact_of_somebody_unknown_waits() {
    let schema = schema();
    let [mut ana, ..] = with_server(&schema);
    let person = PersonSecret::from_seed([4; 32]);
    let secret = DeviceSecret::from_seed([14; 32]);
    let connection = ConnectionSecret::from_seed([74; 32]).public();
    let contact = Contact::sign(&secret, connection, vec![], 1).unwrap();
    let (at, names) = (ana.stock().at, ana.stock().names);
    let piece = |contact: Contact, device: &Device<'_>| {
        let epochs = device.tx.epochs().unwrap();
        let spot = Spot {
            tag: at,
            stream: names.name(What::Contact(contact.device())),
            number: contact.number,
        };
        let message = crate::message::Message::Contacts(crate::message::Contacts {
            space_tag: epochs[&1].space_tag,
            contacts: vec![contact],
        });
        let bytes = crate::mail::seal(&epochs[&1], &spot, &message).unwrap();
        Piece { spot, bytes }
    };
    let bytes = piece(contact.clone(), &ana);
    assert!(!ana.take(at, &bytes));
    // Not if it was never signed.
    let mut wrong = contact.clone();
    wrong.number += 1;
    let wrong = piece(wrong, &ana);
    assert!(ana.take(at, &wrong));

    ana.decide(&Wish::AddMember {
        person: person.public(),
        role: Role::Writer,
    });
    let cert = DeviceCert::for_device(&person, &secret);
    ana.decide(&Wish::AddDevice { cert });
    assert_eq!(ana.stock().lacks, 1);
    assert!(ana.take(at, &bytes));
    assert_eq!(ana.stock().lacks, 0);
    assert_eq!(
        ana.session.mail_members(&ana.tx).unwrap().connections.len(),
        4
    );

    // Each member can put something like this there, and it looks newer.
    let mut wrong = contact.clone();
    wrong.number += 1;
    let wrong = piece(wrong, &ana);
    assert!(ana.take(at, &wrong));
    assert_eq!(ana.tx.contacts().unwrap()[&secret.public()], contact);
}

/// Everybody brings all they have, and takes what the others have brought.
fn meet_at_the_server(all: &mut [Device<'_>]) {
    for _ in 0..2 {
        for from in 0..all.len() {
            let at = all[from].stock().at;
            let pieces = all[from].pieces(at);
            for (to, device) in all.iter_mut().enumerate() {
                for (_, bytes) in pieces.iter().filter(|_| to != from) {
                    device.take(at, bytes);
                }
            }
        }
    }
}

/// What the broker of this device makes of it, with this seed for the next key.
fn renew(device: &Device<'_>, seed: u8) -> Wish {
    let due = device.session.signers_due(&device.tx).unwrap().unwrap();
    let (server, me) = (due.server, device.person.public());
    let now = server.copies[&me].open(&device.person, server.key).unwrap();
    assert_eq!(PersonSecret::from_seed(now).public().0, server.signer());
    let seed = if due.replaces { [seed; 32] } else { now };
    let public = PersonSecret::from_seed(seed).public().0;
    let sealed = |owner| SealedKey::seal(owner, server.key, &seed).unwrap();
    Wish::SetSigners {
        base: server.signer(),
        next: due.replaces.then_some(SignerLink {
            key: public,
            sig: server.signers[0].sig,
        }),
        copies: due.owners.iter().map(|&it| (it, sealed(it))).collect(),
    }
}

/// Ana decides the order, and has entered the server. Then others become owners, and she does not stay
/// one.
#[test]
fn every_owner_can_sign_and_nobody_else() {
    let schema = schema();
    let mut all = with_server(&schema);
    let persons = [0, 1, 2].map(|n: usize| all[n].person.public());
    let due = |device: &Device<'_>| {
        let due = device.session.signers_due(&device.tx).unwrap();
        due.map(|due| (due.replaces, due.owners, due.is_first))
    };
    let can_sign = |all: &mut [Device<'_>; 3]| all.each_mut().map(|it| it.stock().can_sign);
    let owner = |person, role| Wish::SetRole { person, role };
    assert_eq!(can_sign(&mut all), [true, false, false]);
    assert!(all.iter().all(|device| due(device).is_none()));

    for person in &persons[1..] {
        all[0].decide(&owner(*person, Role::Owner));
    }
    meet_at_the_server(&mut all);
    // Nobody else has anything to give.
    let mut lacking = persons[1..].to_vec();
    lacking.sort_unstable();
    assert_eq!(due(&all[0]), Some((false, lacking, true)));
    assert!(due(&all[1]).is_none() && due(&all[2]).is_none());
    assert_eq!(can_sign(&mut all), [true, false, false]);
    let members = all[0].stock().members;
    let wish = renew(&all[0], 0);
    all[0].decide(&wish);
    meet_at_the_server(&mut all);
    assert_eq!(can_sign(&mut all), [true; 3]);
    assert_eq!(all[0].stock().members, members, "the same list is enough");

    // Bob does it, and the home has not confirmed it yet.
    all[1].decide(&owner(persons[0], Role::Writer));
    let (replaces, owners, is_first) = due(&all[1]).unwrap();
    assert!(replaces && is_first);
    assert_eq!(owners, [persons[1], persons[2]], "first himself");
    assert!(due(&all[0]).is_none() && due(&all[2]).is_none());
    // Only what is confirmed decides who signs.
    assert!(all[0].stock().can_sign);

    // If he goes away now, another owner does the rest, a little later.
    meet_at_the_server(&mut all);
    assert_eq!(can_sign(&mut all), [false, true, true]);
    assert!(due(&all[0]).is_none(), "she has nothing to decide anymore");
    assert_eq!(
        due(&all[2]),
        Some((true, vec![persons[2], persons[1]], false))
    );
    let wishes = [renew(&all[1], 21), renew(&all[2], 22)];
    all[1].decide(&wishes[0]);
    all[2].decide(&wishes[1]);
    assert!(due(&all[1]).is_none() && due(&all[2]).is_none());
    // Both at the same time. One of them was the first.
    meet_at_the_server(&mut all);
    let servers = all.each_mut().map(|it| it.stock().server);
    assert!(servers[0] == servers[1] && servers[0] == servers[2]);
    assert_eq!(servers[0].signers.len(), 2);
    assert_eq!(servers[0].copies.len(), 2);
    assert!(
        servers[0].copies[&persons[1]]
            .open(&all[0].person, servers[0].key)
            .is_none()
    );
    assert_eq!(can_sign(&mut all), [false, true, true]);
    assert!(all.iter().all(|device| due(device).is_none()));
    assert_ne!(
        all[1].stock().members,
        members,
        "the server has to hear of the key"
    );
}

/// If Bob is removed directly after he has entered a server, Ana must already have the key.
#[test]
fn whoever_enters_a_server_shares_the_key_before_the_home_has_confirmed_it() {
    let schema = schema();
    let mut all = with_server(&schema);
    let persons = [0, 1].map(|n: usize| all[n].person.public());
    let (person, role) = (persons[1], Role::Owner);
    all[0].decide(&Wish::SetRole { person, role });
    all[0].decide(&Wish::SetServer { server: None });
    meet_at_the_server(&mut all);
    let bob = &mut all[1];
    assert!(bob.stock().is_leaving);
    bob.session.forget_mail(&mut bob.tx).unwrap();

    let server = Some(server(&bob.person));
    bob.decide(&Wish::SetServer { server });
    let due = bob.session.signers_due(&bob.tx).unwrap().unwrap();
    assert!(due.is_first && !due.replaces);
    assert_eq!(due.owners, [persons[0]]);
    let wish = renew(bob, 0);
    bob.decide(&wish);
    assert!(bob.session.signers_due(&bob.tx).unwrap().is_none());
}

/// The record as a device gets it when it joins. The time counts from the first question on.
#[test]
fn who_has_just_joined_leaves_the_first_list_to_others_for_a_day() {
    let schema = schema();
    let [mut ana, mut bob, _] = with_server(&schema);
    assert_eq!(ana.stock().waits_hours, 0);
    let record = bob.tx.mail().unwrap().unwrap();
    let waits_until = Some(0);
    let records = Records {
        mail: Some(Some(MailRecord {
            waits_until,
            ..record
        })),
        ..Records::default()
    };
    bob.tx.write(&[], &records).unwrap();
    let mut waits = |hours: u64| {
        let stock = (bob.session).mail_stock(&mut bob.tx, None, NOW + hours * 3_600);
        stock.unwrap().unwrap().waits_hours
    };
    assert_eq!([0, 1, 23, 24, 500].map(&mut waits), [24, 23, 1, 0, 0]);
}

/// Bob makes two decisions at once, and the second is a removal. The home gets both in one piece, before
/// the key that belongs to it.
#[test]
fn a_removal_that_comes_before_its_key_has_to_come_again() {
    let schema = schema();
    let [mut ana, mut bob, eva] = with_server(&schema);
    let (his, hers) = (bob.person.public(), eva.person.public());
    let at = ana.stock().at;
    ana.decide(&Wish::SetRole {
        person: his,
        role: Role::Owner,
    });
    for (_, bytes) in ana.pieces(at) {
        bob.take(at, &bytes);
    }
    bob.decide(&Wish::SetRole {
        person: hers,
        role: Role::Reader,
    });
    bob.decide(&Wish::RemoveMember { person: hers });
    let pieces = bob.pieces(at);
    let of_kind = |kind| -> Vec<_> {
        let its = pieces.iter().filter(|(what, _)| what_kind(*what) == kind);
        its.map(|(_, bytes)| bytes.clone()).collect()
    };
    let (changes, keys) = (of_kind("changes"), of_kind("offer"));
    assert!(!changes.is_empty() && !keys.is_empty());
    let before = ana.end();
    assert!(changes.iter().any(|bytes| !ana.take(at, bytes)));
    assert!(ana.end().0 == before.0);
    for bytes in &keys {
        assert!(ana.take(at, bytes));
    }
    for bytes in &changes {
        assert!(ana.take(at, bytes));
    }
    assert_eq!(ana.end(), (before.0 + 1, before.1 + 2));
}

/// Whoever has joined after a removal does not know under which other names the others look for the space.
#[test]
fn a_device_knows_whether_it_lacks_older_names() {
    let schema = schema();
    let [mut ana, bob, _] = with_server(&schema);
    let his = bob.person.public();
    ana.decide(&Wish::RemoveMember { person: his });
    let mut epochs = ana.tx.epochs().unwrap();
    assert_eq!(epochs.len(), 2);
    assert!(!ana.stock().lacks_names);
    let second = epochs.split_off(&2);
    assert!(lacks_names(&second));
    // Those before the last eight are not used anymore.
    let last = second[&2].clone();
    let many: BTreeMap<_, _> = (2..10).map(|epoch| (epoch, last.clone())).collect();
    assert!(!lacks_names(&many));
}

/// The home has brought the last entry already when a new device needs all of them.
#[test]
fn a_part_of_the_log_that_comes_too_early_has_to_come_again() {
    let schema = schema();
    let [mut ana, mut bob, _] = with_server(&schema);
    let at = ana.stock().at;
    let before = ana.end().1;
    ana.write(1, "milk");
    ana.write(2, "salt");
    let names = ana.stock().names;
    let piece = |after, up_to| (ana.piece(names, at, What::Log(1), after, up_to)).unwrap();
    let (first, last) = (piece(before, before + 1), piece(before + 1, u64::MAX));
    assert_eq!(
        (first.spot.number, last.spot.number),
        (before + 1, before + 2)
    );
    assert!(!bob.take(at, &last));
    assert!(bob.take(at, &first));
    assert!(bob.take(at, &last));
    assert_eq!(bob.end().1, before + 2);
    // What is here already is never too early.
    assert!(bob.take(at, &last) && bob.take(at, &first));
}

#[test]
fn nobody_signs_a_list_without_this_device() {
    let schema = schema();
    let [mut ana, ..] = devices(&schema);
    let server = Some(server(&ana.person));
    ana.decide(&Wish::SetServer { server });
    assert_eq!(ana.stock().lacks, 0);
    // As directly after the space was made: the sync service has not said how it is called.
    let records = crate::tx::Records {
        contacts: BTreeMap::from([(ana.secret.public(), None)]),
        ..Default::default()
    };
    ana.tx.write(&[], &records).unwrap();
    assert_eq!(ana.stock_at(None), None);
}

#[test]
fn a_server_that_was_removed_is_told_until_all_know_it_or_for_thirty_days() {
    let schema = schema();
    let [mut ana, mut bob, _] = with_server(&schema);
    ana.decide(&Wish::SetServer { server: None });
    let (_, end) = ana.end();
    // From now on, the log goes on without the server.
    assert!(ana.stock().is_leaving);
    ana.write(5, "salt");
    let stock = ana.stock();
    assert!(stock.is_leaving);
    let log = Line {
        what: What::Log(1),
        after: 0,
        last: end,
        is_own: true,
    };
    assert_eq!(stock.lines, [log]);
    for (_, bytes) in ana.pieces(stock.at) {
        assert!(bob.take(stock.at, &bytes));
    }
    assert_eq!(bob.end().1, end);
    assert!(bob.stock().is_leaving);
    bob.session.forget_mail(&mut bob.tx).unwrap();
    assert_eq!(bob.stock_at(None), None);

    let mut after = |secs| {
        let stock = ana.session.mail_stock(&mut ana.tx, None, NOW + secs);
        stock.unwrap().is_some()
    };
    assert!(after(LEAVING_SECS));
    assert!(!after(LEAVING_SECS + 1));
    assert!(!after(0));
}

#[test]
fn all_that_store_and_service_say_is_strictly_canonical() {
    let schema = schema();
    let [mut ana, mut bob, _] = with_server(&schema);
    bob.write(1, "milk");
    let (tag, key) = (SpaceTag([3; 32]), ana.contact(1).cert.connection);
    let mut stock = bob.stock();
    stock.memory = vec![1, 2, 3];
    let all = [
        What::Key(key),
        What::Offer(key),
        What::Log(u64::MAX),
        What::Card(ana.person.public()),
    ];
    stock.lines.extend(all.map(|what| Line {
        what,
        after: 1,
        last: 2,
        is_own: false,
    }));
    for said in [
        ToMail::Stock(Box::new(stock)),
        ToMail::Stock(Box::new(ana.stock())),
        ToMail::Nothing,
        ToMail::Piece {
            id: 1,
            piece: Some((9, vec![1])),
        },
        ToMail::Piece { id: 1, piece: None },
        ToMail::Taken { id: 2, later: true },
        ToMail::List {
            id: 3,
            list: Some(vec![4]),
        },
        ToMail::List { id: 3, list: None },
    ] {
        assert_strictly_canonical(&said, ToMail::encode, ToMail::decode);
    }
    for asked in [
        FromMail::At { tag },
        FromMail::Load {
            id: 1,
            what: What::Changes(ana.secret.public()),
            after: 3,
            up_to: 8,
        },
        FromMail::Take {
            id: 1,
            spot: Spot {
                tag,
                stream: [6; 32],
                number: u64::MAX,
            },
            bytes: vec![1, 2],
        },
        FromMail::Sign {
            id: 1,
            tag,
            replaces: Some(SpaceTag([4; 32])),
            is_empty: false,
            above: 9,
        },
        FromMail::Sign {
            id: 1,
            tag,
            replaces: None,
            is_empty: true,
            above: 9,
        },
        FromMail::Remember { memory: vec![7] },
        FromMail::Forget,
    ] {
        assert_strictly_canonical(&asked, FromMail::encode, FromMail::decode);
    }
    assert_ne!(ana.stock().members, Hash([0; 32]));
}
