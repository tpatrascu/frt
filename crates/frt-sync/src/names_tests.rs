//! Tests for names that have to reach everybody.

use std::collections::BTreeMap;

use crate::decide::{Decided, Draft, Wish};
use crate::errors::Result;
use crate::governance::Role::*;
use crate::governance::{GovOp, SignedGovOp};
use crate::join::join_in_memory;
use crate::members_tests::{HOME, Net, SPACE, person, secret};
use crate::message::{Cards, JoinStatus, MAX_CARDS, Message, WireMessage};
use crate::names::{Name, PersonCard};
use crate::test_tables::{insert, schema};
use crate::tx::{Records, Tx};

const ANA: usize = 1;
const EVA: usize = 2;

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn card(at: usize, text: &str, number: u64) -> PersonCard {
    PersonCard::sign(&person(at), name(text), number)
}

impl Net<'_> {
    fn call(&mut self, at: usize, text: &str, number: u64) {
        let card = card(at, text, number);
        let messages = self.sessions[at].set_card(&mut self.txs[at], &card);
        self.post(at, messages.unwrap());
    }

    /// What a device calls each person.
    fn names(&self, at: usize) -> BTreeMap<usize, String> {
        let of = |key| (0..self.txs.len()).find(|&at| person(at).public() == key);
        let cards = self.txs[at].cards().unwrap().into_values();
        cards
            .map(|card| (of(card.person).unwrap(), card.name.to_string()))
            .collect()
    }

    fn name_space(&mut self, by: usize, text: &str) -> Result<Decided> {
        let wish = Wish::SetSpaceName { name: name(text) };
        let (session, tx) = (&mut self.sessions[by], &mut self.txs[by]);
        let draft = Draft::new(session, tx, &wish)?;
        let signed = draft.sign(&person(by));
        let decided = draft.save(session, tx, signed)?;
        if let Decided::Saved(messages) = &decided {
            self.post(by, messages.clone());
        }
        Ok(decided)
    }

    fn space_name(&self, at: usize) -> Option<String> {
        self.meta(at).name.map(|name| name.to_string())
    }
}

/// Bob, the home, is off for a week. Ana renames herself, and only Eva hears it.
#[test]
fn everybody_sees_a_new_name_later() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Writer, Writer, Reader]);
        net.latest_first = latest_first;
        net.call(HOME, "Bob", 1);
        net.call(ANA, "Ana", 1);
        net.meet(ANA, HOME);
        net.meet(EVA, HOME);
        net.restart();

        net.call(ANA, "Anna", 2);
        net.meet(ANA, EVA);
        net.restart();
        for session in &mut net.sessions {
            session.advance_time_ms(7 * 24 * 3_600 * 1_000);
        }
        // From somebody who is not the home and does not write.
        net.meet(EVA, 3);
        net.restart();
        net.meet(3, HOME);
        let all = BTreeMap::from([(HOME, "Bob".into()), (ANA, "Anna".into())]);
        for at in 0..4 {
            assert_eq!(net.names(at), all, "device {at}");
        }
        // Nobody lacks anything.
        net.restart();
        assert_eq!(net.meet(ANA, HOME), 2);
    }
}

#[test]
fn only_a_newer_card_of_the_same_person_counts() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    net.call(ANA, "Ana", 5);
    net.meet(ANA, HOME);
    let tag = net.meta(HOME).epoch_tag;
    let send = |net: &mut Net, card: PersonCard| {
        let space_tag = tag;
        let cards = vec![card];
        let message = Message::Cards(Cards { space_tag, cards });
        let message = WireMessage::sign(&secret(EVA), message);
        net.letters.push_back((EVA, HOME, message));
        net.settle();
        net.names(HOME)
    };
    let before = BTreeMap::from([(ANA, "Ana".to_string())]);
    assert_eq!(send(&mut net, card(ANA, "Old", 4)), before);
    assert_eq!(send(&mut net, card(ANA, "Other", 5)), before);
    // Eva signs it, and says that it is from Ana.
    let stolen = PersonCard {
        person: person(ANA).public(),
        ..card(EVA, "Fool", 9)
    };
    assert_eq!(send(&mut net, stolen), before);
    let changed = PersonCard {
        name: name("Fool"),
        ..card(ANA, "Anna", 9)
    };
    assert_eq!(send(&mut net, changed), before);
    // Whoever is not a member has no name here.
    assert_eq!(send(&mut net, card(77, "Nobody", 9)), before);

    let after = BTreeMap::from([(ANA, "Anna".to_string())]);
    assert_eq!(send(&mut net, card(ANA, "Anna", 9)), after);
    // A device can only speak for its own person.
    let (session, tx) = (&mut net.sessions[EVA], &mut net.txs[EVA]);
    assert!(session.set_card(tx, &card(ANA, "Fool", 10)).is_err());
}

#[test]
fn a_removed_person_has_no_name_anymore() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    net.call(ANA, "Ana", 1);
    net.call(EVA, "Eva", 1);
    net.meet(ANA, HOME);
    net.meet(EVA, HOME);
    net.remove(HOME, EVA).unwrap();
    net.settle();
    // It is not passed on anymore, and deleted with the next name.
    net.call(ANA, "Anna", 2);
    net.settle();
    for at in [HOME, ANA] {
        assert_eq!(net.names(at), BTreeMap::from([(ANA, "Anna".into())]));
    }
    net.restart();
    assert_eq!(net.meet(ANA, HOME), 2);
}

/// The name comes with the request to join, also if the owner who admits somebody is not the home.
#[test]
fn whoever_joins_brings_a_name() {
    for owner in [HOME, ANA] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Owner, Writer]);
        net.meet(ANA, HOME);
        net.add_empty(3);
        let request = net.invite(owner, 3);
        let request = request.with_card(&secret(3), Some(card(3, "Dan", 1)));
        let status = net.redeem(owner, &request).response.status;
        let waits = owner != HOME;
        assert_eq!(status == JoinStatus::WaitingForHome, waits, "{status:?}");
        net.settle();
        net.meet(EVA, HOME);
        for at in 0..3 {
            let names = BTreeMap::from([(3, "Dan".to_string())]);
            assert_eq!(net.names(at), names, "device {at}, {owner}");
        }
    }
}

/// Dan has a copy, so he cannot give Eva the entry that she lacks. She answers his question for the
/// name of Ana with a question of her own, which may overtake the name.
///
/// From seed 1945 of the random runs.
#[test]
fn a_question_that_overtakes_a_name_is_not_repeated_forever() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
        net.latest_first = latest_first;
        net.call(ANA, "Ana", 1);
        net.meet(ANA, EVA);
        join_with_copy(&mut net, 3);
        net.restart();

        let count = net.meet(3, EVA);
        assert!(count <= 10, "{count} messages");
        assert_eq!(net.names(3), BTreeMap::from([(ANA, "Ana".into())]));
    }
}

/// Dan removes Ana while the home is off, and drops her name. Eva still has it, and does not know
/// about the removal. Dan cannot give her the entry that she lacks, because he has a copy.
#[test]
fn a_name_that_is_not_taken_is_not_asked_for_forever() {
    for latest_first in [false, true] {
        let schema = schema();
        let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
        net.latest_first = latest_first;
        net.call(ANA, "Ana", 1);
        net.meet(ANA, EVA);
        net.meet(ANA, HOME);
        net.restart();
        join_with_copy(&mut net, 3);
        let role = GovOp::SetRole {
            person: person(3).public(),
            role: Owner,
        };
        let number = net.meta(HOME).next_number;
        let op = SignedGovOp::sign(SPACE, &person(HOME), secret(HOME).public(), number, role);
        let (session, tx) = (&mut net.sessions[HOME], &mut net.txs[HOME]);
        session.local_gov(tx, &op).unwrap();
        net.meet(3, HOME);
        net.restart();

        net.remove(3, ANA).unwrap();
        net.call(3, "Dan", 1);
        assert_eq!(net.names(3), BTreeMap::from([(3, "Dan".into())]));
        let count = net.meet(3, EVA);
        assert!(count <= 10, "{count} messages");
    }
}

fn join_with_copy(net: &mut Net, at: usize) {
    net.add_empty(at);
    let request = net.invite(HOME, at);
    let response = net.redeem(HOME, &request).response;
    net.people.push(at);
    // Eva hears that he was admitted, but not what comes next.
    net.meet(HOME, EVA);
    net.restart();
    net.local(HOME, insert(1, "a"));
    let (others, joiner) = net.txs.split_at_mut(at);
    let schema = net.schema;
    join_in_memory(
        &others[HOME],
        &mut joiner[0],
        schema,
        &secret(at),
        &response,
    )
    .unwrap();
}

#[test]
fn many_names_need_several_messages() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner; 150]);
    let all = (0..150).map(|at| (person(at).public(), Some(card(at, "X", 1))));
    let records = Records {
        cards: all.collect(),
        ..Records::default()
    };
    net.txs[HOME].write(&[], &records).unwrap();
    net.meet(HOME, 1);
    assert_eq!(net.names(1).len(), 150);
    const { assert!(150 > 2 * MAX_CARDS) };
}

#[test]
fn an_owner_names_the_space() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Owner, Writer]);
    net.meet(ANA, HOME);
    net.meet(EVA, HOME);
    assert_eq!(net.space_name(HOME), None);
    assert_eq!(net.name_space(EVA, "Mine").unwrap(), Decided::Refused);

    assert!(matches!(
        net.name_space(ANA, "Kitchen").unwrap(),
        Decided::Saved(_)
    ));
    net.local(EVA, insert(1, "a"));
    net.settle();
    net.name_space(HOME, "Garden").unwrap();
    net.settle();
    for at in 0..3 {
        assert_eq!(net.space_name(at).as_deref(), Some("Garden"), "device {at}");
        assert_eq!(net.meta(at).log_number, 3);
        assert_eq!(net.meta(at).checkpoint, net.meta(HOME).checkpoint);
    }
}

/// A copy contains the name, and whoever gives it cannot change that.
#[test]
fn a_copy_brings_the_name_of_the_space() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer]);
    net.name_space(HOME, "Kitchen").unwrap();
    net.add_empty(2);
    let request = net.invite(HOME, 2);
    let response = net.redeem(HOME, &request).response;
    for (text, is_right) in [("Cellar", false), ("Kitchen", true)] {
        let mut meta = net.meta(HOME);
        meta.name = Some(name(text));
        let records = Records {
            meta: Some(meta),
            ..Records::default()
        };
        net.txs[HOME].write(&[], &records).unwrap();
        let (others, joiner) = net.txs.split_at_mut(2);
        let joined = join_in_memory(
            &others[HOME],
            &mut joiner[0],
            &schema,
            &secret(2),
            &response,
        );
        assert_eq!(joined.is_ok(), is_right, "{text}: {joined:?}");
    }
    assert_eq!(net.space_name(2).as_deref(), Some("Kitchen"));
}
