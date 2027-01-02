//! What goes into the mailbox of a space and what is taken from it, without a server.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::apply::Outcome;
use crate::change::Change;
use crate::contact::Contact;
use crate::crypto::{ConnectionSecret, DeviceSecret, EpochKey, PersonSecret, SpaceTag};
use crate::decide::{Decided, Draft, Wish};
use crate::exchange::{MAX_WAIT_FOR_LOST_MS, Session};
use crate::governance::{DeviceRecord, Role};
use crate::identity::{DeviceCert, assert_strictly_canonical};
use crate::mail::{FromMail, LEAVING_SECS, Line, MailStock, MailTaken, ToMail, What};
use crate::ordered::Member;
use crate::schema::Schema;
use crate::server::{Purpose, SealedAccount, Server, ServerKey};
use crate::test_tables::{insert, schema};
use crate::tx::{Hash, Tx};
use crate::tx_mem::MemTx;

const SPACE: u64 = 7;
const NOW: u64 = 1_800_000_000;

struct Device<'a> {
    person: PersonSecret,
    secret: DeviceSecret,
    tx: MemTx<'a>,
    session: Session,
}

fn server(person: &PersonSecret) -> Server {
    let key = ServerKey(ConnectionSecret::from_seed([90; 32]).public().0);
    Server {
        key,
        addresses: vec!["192.0.2.7:4433".into()],
        purpose: Purpose::Mailbox,
        account: SealedAccount::seal(person, key, &[5; 32]).unwrap(),
    }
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
    fn pieces(&mut self, at: SpaceTag) -> Vec<(What, Vec<u8>)> {
        let stock = self.stock_at(Some(at)).unwrap();
        assert_eq!(stock.at, at);
        let mut all = Vec::new();
        for line in stock.lines {
            let mut after = line.after;
            while after < line.last {
                let piece = self.session.mail_piece(&self.tx, at, line.what, after);
                let Some((number, bytes)) = piece.unwrap() else {
                    panic!("{line:?} has nothing after {after}");
                };
                assert!(number > after);
                after = number;
                all.push((line.what, bytes));
            }
            assert_eq!(after, line.last, "{line:?}");
        }
        all
    }

    /// Returns whether it could do something with it, or ever will.
    fn take(&mut self, at: SpaceTag, bytes: &[u8]) -> bool {
        match self.session.take_mail(&mut self.tx, at, bytes).unwrap() {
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
    assert_eq!(ana.session.mail_members(&ana.tx).unwrap().len(), 2);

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
    let last_piece = |ana: &Device<'_>| {
        let meta = ana.tx.meta().unwrap().unwrap();
        let log = What::Log(meta.term);
        let piece = (ana.session).mail_piece(&ana.tx, at, log, meta.log_number - 1);
        piece.unwrap().unwrap().1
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
    for (_, bytes) in &all {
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
        for wrong in wrong {
            assert!(ana.take(at, &wrong));
        }
        // And the right one under another name.
        assert!(ana.take(SpaceTag([9; 32]), bytes));
    }
    assert_eq!(ana.end(), end);
    assert!(ana.tx.meta().unwrap().unwrap().stopped.is_none());
    for (_, bytes) in &all {
        assert!(ana.take(at, bytes));
    }
    assert_eq!(ana.end(), (end.0, end.1 + 1));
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
    let at = ana.stock().at;
    let piece = |contact: Contact, device: &Device<'_>| {
        let epochs = device.tx.epochs().unwrap();
        let message = crate::message::Message::Contacts(crate::message::Contacts {
            space_tag: at,
            contacts: vec![contact],
        });
        crate::mail::seal(&epochs[&1], &message).unwrap()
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
    assert_eq!(ana.session.mail_members(&ana.tx).unwrap().len(), 4);

    // Each member can put something like this there, and it looks newer.
    let mut wrong = contact.clone();
    wrong.number += 1;
    let wrong = piece(wrong, &ana);
    assert!(ana.take(at, &wrong));
    assert_eq!(ana.tx.contacts().unwrap()[&secret.public()], contact);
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
        },
        FromMail::Take {
            id: 1,
            tag,
            bytes: vec![1, 2],
        },
        FromMail::Sign {
            id: 1,
            tag,
            replaces: Some(SpaceTag([4; 32])),
            is_empty: false,
        },
        FromMail::Sign {
            id: 1,
            tag,
            replaces: None,
            is_empty: true,
        },
        FromMail::Remember { memory: vec![7] },
        FromMail::Forget,
    ] {
        assert_strictly_canonical(&asked, FromMail::encode, FromMail::decode);
    }
    assert_ne!(ana.stock().members, Hash([0; 32]));
}
