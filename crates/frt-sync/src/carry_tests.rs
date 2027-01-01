//! Tests for changes that come to the home through others.

use std::collections::BTreeMap;

use crate::carry::{MAX_CARRIED_BYTES, MAX_CARRIED_OF_AUTHOR};
use crate::crypto::{DeviceSecret, EpochKey};
use crate::envelope::Envelope;
use crate::governance::{LogPayload, Role::*};
use crate::members_tests::{HOME, Net, SPACE, dev, secret};
use crate::message::{Changes, Message, WireMessage};
use crate::test_tables::{NOTE, insert, schema, text, update};
use crate::tx::Tx;

const ANA: usize = 1;
const EVA: usize = 2;
const DAN: usize = 3;

impl Net<'_> {
    /// Two devices cannot reach each other anymore. Messages between them are lost.
    fn part(&mut self, a: usize, b: usize) {
        (self.letters).retain(|&(from, to, _)| (from, to) != (a, b) && (from, to) != (b, a));
        for (one, other) in [(a, b), (b, a)] {
            let messages = self.sessions[one].lost(&self.txs[one], dev(other)).unwrap();
            self.post(one, messages);
        }
        self.settle();
    }

    /// Two devices are alone together for a moment.
    fn meet_shortly(&mut self, a: usize, b: usize) {
        let count = self.meet(a, b);
        assert!(count < 60, "{count} messages");
        self.part(a, b);
    }

    /// How many own changes are not in the log yet.
    fn unconfirmed(&self, at: usize) -> usize {
        self.txs[at].outbox().unwrap().len()
    }

    fn advance(&mut self, ms: u64) {
        for session in &mut self.sessions {
            session.advance_time_ms(ms);
        }
    }

    /// The last number of each author that is kept on a device.
    fn carried(&self, at: usize) -> BTreeMap<usize, u64> {
        let of = |device| (0..self.txs.len()).find(|&at| dev(at) == device).unwrap();
        let carried = self.txs[at].carried().unwrap().into_iter();
        carried
            .map(|((by, _), about)| (of(by), about.last))
            .collect()
    }

    /// What `to` does with changes that `from` sends.
    fn send(&mut self, from: usize, to: usize, envelopes: Vec<Envelope>) -> usize {
        let space_tag = envelopes[0].space_tag;
        let changes = Message::Changes(Changes {
            space_tag,
            envelopes,
        });
        let message = WireMessage::sign(&secret(from), changes);
        let message = WireMessage::decode(&message.encode()).unwrap();
        self.letters.push_back((from, to, message));
        self.settle()
    }
}

fn envelope(key: &EpochKey, by: &DeviceSecret, number: u64, ids: &[u64]) -> Envelope {
    let schema = schema();
    let payload = |&id: &u64| {
        let step = insert(id, &format!("{id}"));
        LogPayload::Data(crate::change::Change::new(&schema, vec![step]).unwrap()).encode()
    };
    let items: Vec<_> = ids.iter().map(payload).collect();
    Envelope::seal(SPACE, 1, key, by, number, &items).unwrap()
}

fn first_key() -> EpochKey {
    EpochKey::from_bytes([0x55; 32])
}

/// Ana never meets the home. Eva meets her, and then the home, and everybody is alone in between.
#[test]
fn a_change_reaches_the_home_through_somebody_else() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    net.local(ANA, insert(1, "a"));
    net.local(ANA, insert(2, "b"));
    net.meet_shortly(ANA, EVA);
    assert_eq!(net.carried(EVA), BTreeMap::from([(ANA, 2)]));
    assert!(!net.has_row(EVA, 1), "it is not in the log yet");
    net.restart();
    net.meet_shortly(EVA, HOME);
    assert!(net.has_row(HOME, 1) && net.has_row(EVA, 2));
    assert_eq!(net.carried(EVA), BTreeMap::new());
    assert_eq!(net.unconfirmed(ANA), 2);
    net.meet_shortly(ANA, EVA);
    assert_eq!(net.unconfirmed(ANA), 0);
    assert_eq!(net.meta(ANA).log_hash, net.meta(HOME).log_hash);
}

/// It also works over several, and in both directions at the same time.
#[test]
fn several_can_carry_for_each_other() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Reader]);
    net.local(ANA, insert(1, "a"));
    net.local(EVA, insert(2, "b"));
    net.meet_shortly(ANA, EVA);
    assert_eq!(net.carried(EVA), BTreeMap::from([(ANA, 1)]));
    assert_eq!(net.carried(ANA), BTreeMap::from([(EVA, 1)]));
    // Dan may only read here, but can still carry.
    net.meet_shortly(EVA, DAN);
    assert_eq!(net.carried(DAN), BTreeMap::from([(ANA, 1), (EVA, 1)]));
    // More of the same author, which continues what is kept.
    net.local(ANA, insert(3, "c"));
    net.meet_shortly(ANA, DAN);
    net.meet_shortly(DAN, HOME);
    assert!((1..=3).all(|id| net.has_row(HOME, id)));
    // The others still have old ones, which the log makes useless.
    net.meet_shortly(HOME, EVA);
    net.meet_shortly(EVA, ANA);
    for at in 0..4 {
        assert_eq!(net.carried(at), BTreeMap::new(), "{at}");
    }
    assert_eq!((net.unconfirmed(ANA), net.unconfirmed(EVA)), (0, 0));
}

/// As long as the home is there, nobody else is told of a change. Once it is gone, they are.
#[test]
fn others_help_as_soon_as_the_home_is_gone() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    net.meet(ANA, EVA);
    net.meet(ANA, HOME);
    let own = net.sessions[ANA].local(
        &mut net.txs[ANA],
        &crate::change::Change::new(&schema, vec![insert(1, "a")]).unwrap(),
    );
    let (_, messages) = own.unwrap();
    assert!(messages.iter().all(|message| message.to == dev(HOME)));
    net.part(ANA, HOME);
    assert_eq!(net.carried(EVA), BTreeMap::from([(ANA, 1)]));
    net.local(ANA, insert(2, "b"));
    net.settle();
    assert_eq!(net.carried(EVA), BTreeMap::from([(ANA, 2)]));
}

/// Eva changes, repeats and invents envelopes. They do nothing, and the others still arrive.
#[test]
fn nobody_can_change_what_it_carries() {
    let (ana, eva, key) = (secret(ANA), secret(EVA), first_key());
    let real = envelope(&key, &ana, 1, &[1, 2]);
    let mut wrong = Vec::new();
    let mut change = |change: &dyn Fn(&mut Envelope)| {
        let mut other = real.clone();
        change(&mut other);
        wrong.push(other);
    };
    change(&|env| env.body[3] ^= 1);
    change(&|env| env.nonce.0[0] ^= 1);
    change(&|env| env.number = 2);
    change(&|env| env.count = 1);
    change(&|env| env.sig = envelope(&key, &ana, 2, &[1, 2]).sig);
    // Her own one in the name of Ana.
    change(&|env| {
        *env = envelope(&key, &eva, 1, &[3]);
        env.from = dev(ANA);
    });
    // Ana has signed it, but nobody can read it.
    change(&|env| {
        let other = EpochKey::from_bytes([7; 32]);
        *env = envelope(&other, &ana, 1, &[3]);
        env.space_tag = real.space_tag;
    });
    // Somebody who is not a member, and the home itself.
    let stranger = DeviceSecret::from_seed([77; 32]);
    wrong.push(envelope(&key, &stranger, 1, &[3]));
    wrong.push(envelope(&key, &secret(HOME), 1, &[3]));

    let schema = schema();
    for to in [HOME, DAN] {
        let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
        for (at, wrong) in wrong.iter().enumerate() {
            net.send(EVA, to, vec![wrong.clone()]);
            assert_eq!(net.carried(to), BTreeMap::new(), "{at}");
            assert_eq!(net.meta(to).log_number, 0, "{at}");
            assert_eq!(net.meta(to).stopped, None, "{at}");
        }
        // One of them does not hold up what others have made, whatever comes first.
        let good = envelope(&key, &secret(DAN + 1), 1, &[4]);
        let mut five = Net::new(&schema, &[Owner, Writer, Writer, Writer, Writer]);
        let bad = wrong[0].clone();
        five.send(EVA, to, vec![bad, good.clone()]);
        let arrived = (five.carried(to).get(&4) == Some(&1)) || five.has_row(to, 4);
        assert!(arrived, "{to}");
        // The real one still counts, and only once.
        net.send(EVA, to, vec![real.clone()]);
        net.send(EVA, to, vec![real.clone()]);
        if to == HOME {
            assert_eq!(net.meta(HOME).log_number, 2);
        } else {
            assert_eq!(net.carried(to), BTreeMap::from([(ANA, 2)]));
        }
    }
}

/// Whoever gets something with a gap says what it has, and keeps nothing.
#[test]
fn nothing_is_kept_behind_a_gap() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    let (ana, key) = (secret(ANA), first_key());
    net.send(EVA, DAN, vec![envelope(&key, &ana, 2, &[2])]);
    assert_eq!(net.carried(DAN), BTreeMap::new());
    // The next one may begin with what is here already.
    net.send(EVA, DAN, vec![envelope(&key, &ana, 1, &[1])]);
    net.send(EVA, DAN, vec![envelope(&key, &ana, 1, &[1, 2])]);
    net.send(EVA, DAN, vec![envelope(&key, &ana, 2, &[2, 3])]);
    assert_eq!(net.carried(DAN), BTreeMap::from([(ANA, 3)]));
    net.meet(DAN, HOME);
    assert!((1..=3).all(|id| net.has_row(HOME, id)));
    assert_eq!(net.meta(HOME).log_number, 3);
}

/// After a removal, changes that were encrypted before are useless. Their author encrypts them again.
#[test]
fn after_a_removal_the_author_encrypts_again() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    net.local(ANA, insert(1, "a"));
    net.meet_shortly(ANA, EVA);
    net.remove(HOME, DAN).unwrap();
    net.meet_shortly(HOME, EVA);
    // The home has refused the old one, or has taken it before. Here it came after the removal.
    assert_eq!(net.meta(EVA).epoch, 2);
    assert_eq!(net.carried(EVA), BTreeMap::new());
    net.meet_shortly(ANA, EVA);
    assert_eq!(net.meta(ANA).epoch, 2);
    net.meet_shortly(ANA, EVA);
    assert_eq!(net.carried(EVA), BTreeMap::from([(ANA, 1)]));
    net.meet_shortly(EVA, HOME);
    assert!(net.has_row(HOME, 1));
}

/// Only its author can give the home the key that belongs to a removal. So others carry only what is
/// before it, and nobody asks for the rest all the time.
#[test]
fn a_removal_waits_for_its_author() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Owner, Writer, Writer]);
    net.local(ANA, insert(1, "a"));
    net.remove(ANA, DAN).unwrap();
    net.local(ANA, insert(2, "b"));
    net.meet_shortly(ANA, EVA);
    assert_eq!(net.carried(EVA), BTreeMap::from([(ANA, 1)]));
    net.meet_shortly(EVA, HOME);
    assert!(net.has_row(HOME, 1) && net.is_active(DAN));
    net.meet_shortly(ANA, HOME);
    assert!(net.has_row(HOME, 2) && !net.is_active(DAN));
}

/// Of one author, only so much is kept. The others still have their share. What is too much still
/// reaches the home if that is connected.
#[test]
fn nobody_can_fill_the_disk_of_others() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    let long = "x".repeat(3_900_000);
    // Ana has kept much already, as far as Eva knows.
    for id in 1..=6 {
        net.local(ANA, insert(id, &format!("{id}")));
        net.local(ANA, update(id, &[(NOTE, text(&long))]));
    }
    net.meet(ANA, EVA);
    let bytes = |net: &Net| {
        let carried = net.txs[EVA].carried().unwrap();
        carried.values().map(|about| about.bytes).sum::<u64>()
    };
    let last = net.carried(EVA)[&ANA];
    assert!((4..12).contains(&last), "{last}");
    assert!(bytes(&net) <= MAX_CARRIED_OF_AUTHOR);
    const { assert!(MAX_CARRIED_OF_AUTHOR < MAX_CARRIED_BYTES) };
    net.local(DAN, insert(10, "s"));
    net.meet(DAN, EVA);
    assert_eq!(net.carried(EVA)[&DAN], 1);
    net.advance(60_000);
    for _ in 0..4 {
        net.meet(EVA, HOME);
        net.advance(60_000);
        net.meet(ANA, EVA);
        net.advance(60_000);
    }
    assert_eq!(net.unconfirmed(ANA), 0);
    assert!((1..=6).all(|id| net.has_row(HOME, id)));
}

/// Whoever floods through others pays for it itself, and repeating the changes of somebody costs the
/// author nothing.
#[test]
fn an_author_has_one_share_whoever_brings_its_changes() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    let (ana, key) = (secret(ANA), first_key());
    let envelopes: Vec<_> = (1..=90).map(|n| envelope(&key, &ana, n, &[n])).collect();
    let burst = net.sessions[DAN].flood_guard().config().envelope_burst as usize;
    // Not more, or Eva would use up her own share.
    for _ in 0..2 {
        net.send(EVA, DAN, envelopes[..10].to_vec());
    }
    for (at, some) in envelopes.chunks(10).enumerate() {
        net.send([EVA, HOME][at % 2], DAN, some.to_vec());
    }
    let last = net.carried(DAN)[&ANA] as usize;
    assert_eq!(last, burst);
    // The sender hears nothing. So it has to begin again later.
    assert!(!net.sessions[DAN].take_ignored().is_empty());
    net.advance(60_000);
    net.send(EVA, DAN, envelopes[last..90].to_vec());
    assert_eq!(net.carried(DAN)[&ANA], 90);
}

/// The one whose key comes first, and the other one.
fn first_and_second() -> [usize; 2] {
    let mut both = [ANA, EVA];
    both.sort_by_key(|&at| dev(at));
    both
}

/// The first author has sent the home too much, so the home takes nothing of it for a while. The
/// carrier does not hear that.
#[test]
fn refused_changes_of_one_author_hold_up_nobody_else() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    let ([first, second], key) = (first_and_second(), first_key());
    let many: Vec<_> = (1..=40)
        .map(|n| envelope(&key, &secret(first), n, &[n]))
        .collect();
    for some in many.chunks(10) {
        net.send(first, DAN, some.to_vec());
    }
    net.send(
        second,
        DAN,
        vec![envelope(&key, &secret(second), 1, &[100])],
    );
    assert_eq!(net.carried(DAN), BTreeMap::from([(first, 40), (second, 1)]));
    let burst = u64::from(net.sessions[HOME].flood_guard().config().envelope_burst);
    for n in 0..burst {
        let useless = envelope(&key, &secret(first), 1_000 + n, &[n]);
        net.send(first, HOME, vec![useless]);
    }
    net.meet_shortly(DAN, HOME);
    assert!(net.has_row(HOME, 100));
    // Afterwards, the rest arrives too.
    for _ in 0..3 {
        net.advance(60_000);
        net.meet_shortly(DAN, HOME);
    }
    assert!((1..=40).all(|id| net.has_row(HOME, id)));
}

/// A share that is not enough for all envelopes of a message is enough for some.
#[test]
fn an_author_gets_what_is_left_of_its_share() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer]);
    let (ana, key) = (secret(ANA), first_key());
    let burst = u64::from(net.sessions[DAN].flood_guard().config().envelope_burst);
    let used = burst - 3;
    for n in 0..used {
        let useless = envelope(&key, &ana, 1_000 + n, &[n]);
        net.send(ANA, DAN, vec![useless]);
    }
    let envelopes = (1..=10).map(|n| envelope(&key, &ana, n, &[n])).collect();
    net.send(EVA, DAN, envelopes);
    assert_eq!(net.carried(DAN), BTreeMap::from([(ANA, 3)]));
}

/// The first author has given two carriers different changes with the same numbers. One of them has no
/// room left for it, and says nothing when it gets more.
#[test]
fn a_full_carrier_still_gets_the_changes_of_others() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer, Writer, Writer]);
    let (full, other) = (DAN, 4);
    let ([first, second], key) = (first_and_second(), first_key());
    let long = "x".repeat(3_900_000);
    for n in 1..=4 {
        let steps = vec![update(n, &[(NOTE, text(&long))])];
        let change = crate::change::Change::new(&schema, steps).unwrap();
        let items = [LogPayload::Data(change).encode()];
        let large = Envelope::seal(SPACE, 1, &key, &secret(first), n, &items).unwrap();
        net.send(first, full, vec![large]);
        net.advance(60_000);
    }
    assert_eq!(net.carried(full), BTreeMap::from([(first, 4)]));
    let many: Vec<_> = (1..=50)
        .map(|n| envelope(&key, &secret(first), n, &[n]))
        .collect();
    for some in many.chunks(10) {
        net.send(first, other, some.to_vec());
        net.advance(60_000);
    }
    net.send(
        second,
        other,
        vec![envelope(&key, &secret(second), 1, &[100])],
    );
    net.meet_shortly(other, full);
    assert_eq!(net.carried(full)[&second], 1);
}

/// Somebody shows an impossible number of an author. Nothing breaks, and nobody asks again and again.
#[test]
fn a_lie_about_what_somebody_has_does_not_stop_anything() {
    let schema = schema();
    let mut net = Net::new(&schema, &[Owner, Writer, Writer]);
    net.local(ANA, insert(1, "a"));
    let real = net.sessions[EVA].connect(&net.txs[EVA], dev(ANA)).unwrap();
    let Message::Have(mut have) = real[0].message.message.clone() else {
        panic!();
    };
    for (author, number) in [(ANA, 500), (HOME, 3), (EVA, u64::MAX)] {
        have.seen.insert(dev(author), number);
        let message = WireMessage::sign(&secret(EVA), Message::Have(have.clone()));
        net.letters.push_back((EVA, ANA, message));
        net.settle();
    }
    assert_eq!(net.meta(ANA).stopped, None);
    net.meet_shortly(ANA, EVA);
    net.meet_shortly(EVA, HOME);
    assert!(net.has_row(HOME, 1));
}

/// Six devices meet at random, two at a time. Some are off while others meet. In the end, everybody
/// has met somebody who has met the home.
#[test]
fn everything_arrives_whoever_meets_whom() {
    let schema = schema();
    let runs = if cfg!(debug_assertions) { 12 } else { 300 };
    for run in 0..runs {
        let mut state: u64 = 0x1234_5678 + run;
        let mut random = |most: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % most as u64) as usize
        };
        let mut net = Net::new(&schema, &[Owner, Owner, Writer, Writer, Writer, Writer]);
        net.latest_first = run % 2 == 1;
        let (mut id, mut removed) = (0, false);
        for _ in 0..40 {
            let (a, b) = (random(6), random(6));
            match random(8) {
                0..=2 if !(removed && a == 5) => {
                    id += 1;
                    net.local(a, insert(id, &format!("{id}")));
                    net.settle();
                }
                3 | 4 if a != b => {
                    net.meet(a, b);
                }
                5 if a != b => net.part(a, b),
                6 if random(4) == 0 && !removed => {
                    removed = net.remove([HOME, ANA][random(2)], 5).is_ok();
                    net.settle();
                }
                7 if random(3) == 0 => net.restart(),
                _ => {}
            }
        }
        net.restart();
        // Ana decides about a removal, so she has to meet the home herself. The others do not.
        for _ in 0..4 {
            net.meet_shortly(ANA, HOME);
            for (a, b) in [
                (4, 3),
                (3, 2),
                (2, ANA),
                (ANA, HOME),
                (ANA, 2),
                (2, 3),
                (3, 4),
            ] {
                net.meet_shortly(a, b);
            }
        }
        for at in 0..5 {
            assert_eq!(net.unconfirmed(at), 0, "run {run}: {at}");
            assert_eq!(net.meta(at).log_hash, net.meta(HOME).log_hash, "run {run}");
            assert_eq!(net.carried(at), BTreeMap::new(), "run {run}: {at}");
        }
    }
}
