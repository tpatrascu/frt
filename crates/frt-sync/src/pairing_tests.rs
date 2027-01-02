//! Both sides talk directly to each other, or to somebody between them.

use std::collections::HashSet;
use std::net::Ipv4Addr;

use super::*;
use crate::crypto::{ConnectionSecret, InviteSecret};
use crate::identity::{SpaceDatabase, assert_strictly_canonical};
use crate::names::Name;

const OLD: ConnectionKey = ConnectionKey([1; 32]);
const NEW: ConnectionKey = ConnectionKey([2; 32]);
/// Whoever is between them.
const MALLORY: ConnectionKey = ConnectionKey([3; 32]);

fn ana() -> PersonSecret {
    PersonSecret::from_seed([7; 32])
}

fn mallory() -> PersonSecret {
    PersonSecret::from_seed([8; 32])
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

fn invitation(space: u64) -> Invitation {
    Invitation {
        space,
        space_name: "Kitchen".into(),
        owner_person: ana().public(),
        owner_device: crate::crypto::DeviceKey([5; 32]),
        connection: OLD,
        addresses: vec![],
        server: None,
        database: SpaceDatabase {
            publisher: [6; 32],
            app: "Tasks".into(),
            database: "tasks".into(),
            schema_hash: [9; 32],
            version: 1,
        },
        expires: 100,
        secret: InviteSecret::from_bytes([4; 32]),
    }
}

/// Up to the digits, without anybody between.
fn compared() -> (OldDevice, NewDevice, Digits, Digits) {
    let mut new = NewDevice::new(NEW).unwrap();
    let (mut old, hello) = OldDevice::new(OLD, ana().public(), new.code(vec![])).unwrap();
    let HeardByNew::Show { reply, digits } = new.hear(OLD, hello).unwrap() else {
        panic!("no digits");
    };
    let HeardByOld::Compare(other) = old.hear(*reply).unwrap() else {
        panic!("nothing to compare");
    };
    (old, new, other, digits)
}

fn agreed(old: &mut OldDevice) -> PairingMessage {
    let card = PersonCard::sign(&ana(), name("Ana"), 3);
    let given = old.agreed(&ana(), Some(&card), Some(&name("Ana's desktop")));
    given.unwrap()
}

#[test]
fn a_code_survives_as_text_and_is_no_invitation() {
    let new = NewDevice::new(ConnectionSecret::from_seed([1; 32]).public()).unwrap();
    let address = |last| Address::new(Ipv4Addr::new(192, 168, 1, last).into(), 4_000).unwrap();
    let code = new.code((1..=8).map(address).collect());
    assert_strictly_canonical(&code, |code| code.encode().unwrap(), PairingCode::decode);
    let text = code.to_text().unwrap();
    assert_eq!(PairingCode::from_text(&text), Ok(code.clone()));
    let changed = format!(" {}\n", text.to_uppercase());
    assert_eq!(PairingCode::from_text(&changed), Ok(code.clone()));
    assert_eq!(Invitation::from_text(&text), Err(Malformed::WrongChecksum));
    let text = invitation(1).to_text().unwrap();
    assert_eq!(PairingCode::from_text(&text), Err(Malformed::WrongChecksum));
    let too_many = new.code((1..=9).map(address).collect());
    assert_eq!(too_many.to_text(), Err(Malformed::WrongCount(9)));
}

#[test]
fn messages_have_one_form() {
    let sealed = vec![1, 2, 3];
    let nonce = Nonce([4; 24]);
    let all = [
        PairingMessage::Hello {
            person: ana().public(),
            number: [1; 32],
        },
        PairingMessage::Reveal {
            number: [2; 32],
            key: X25519Public([3; 32]),
        },
        PairingMessage::Gift {
            for_key: [5; 32],
            sealed: sealed.clone(),
        },
        PairingMessage::Taken {
            nonce,
            sealed: sealed.clone(),
        },
        PairingMessage::Space {
            nonce,
            sealed: sealed.clone(),
        },
        PairingMessage::End { nonce, sealed },
    ];
    for message in &all {
        assert_strictly_canonical(message, PairingMessage::encode, PairingMessage::decode);
    }
    let long = PairingMessage::Gift {
        for_key: [5; 32],
        sealed: vec![0; MAX_PAIRING_BYTES],
    };
    assert_eq!(
        PairingMessage::decode(&long.encode()),
        Err(Malformed::TooLarge)
    );
}

#[test]
fn a_second_device_gets_the_key_the_name_and_the_spaces() {
    let (mut old, mut new, left, right) = compared();
    assert_eq!(left, right);
    assert_eq!(left.to_string().len(), 7);

    let gift = agreed(&mut old);
    let HeardByNew::Gift(gift) = new.hear(OLD, gift).unwrap() else {
        panic!("no gift");
    };
    assert_eq!(PersonSecret::from_seed(gift.seed).public(), ana().public());
    assert_eq!(gift.card.as_ref().unwrap().name, name("Ana"));
    assert_eq!(gift.device_name, Some(name("Ana's desktop")));
    assert!(!format!("{gift:?}").contains("7, 7, 7"));

    let taken = new.taken(Some(&name("laptop"))).unwrap();
    assert_eq!(old.hear(taken), Ok(HeardByOld::Taken(Some(name("laptop")))));
    for space in 1..=3 {
        let message = old.space(&invitation(space)).unwrap();
        let heard = new.hear(OLD, message);
        assert_eq!(heard, Ok(HeardByNew::Space(Box::new(invitation(space)))));
    }
    assert_eq!(new.hear(OLD, old.end().unwrap()), Ok(HeardByNew::End));
    assert_eq!(
        old.space(&invitation(4)).unwrap_err(),
        PairingError::OutOfTurn
    );
}

#[test]
fn nothing_can_be_left_out_or_repeated_behind_the_gift() {
    let begun = || {
        let (mut old, mut new, ..) = compared();
        new.hear(OLD, agreed(&mut old)).unwrap();
        old.hear(new.taken(None).unwrap()).unwrap();
        (old, new)
    };
    let (mut old, mut new) = begun();
    let first = old.space(&invitation(1)).unwrap();
    new.hear(OLD, first.clone()).unwrap();
    assert_eq!(new.hear(OLD, first), Err(PairingError::NotForUs));

    let (mut old, mut new) = begun();
    old.space(&invitation(1)).unwrap();
    let end = old.end().unwrap();
    assert_eq!(new.hear(OLD, end), Err(PairingError::NotForUs));
}

#[test]
fn a_code_is_good_for_one_attempt() {
    let hello = |number| PairingMessage::Hello {
        person: ana().public(),
        number: [number; 32],
    };
    let mut new = NewDevice::new(NEW).unwrap();
    assert!(new.is_waiting());
    new.hear(OLD, hello(1)).unwrap();
    assert!(!new.is_waiting());
    assert_eq!(new.hear(OLD, hello(2)), Err(PairingError::OutOfTurn));
    // Also if the first message was something else.
    let mut new = NewDevice::new(NEW).unwrap();
    let nonce = Nonce([0; 24]);
    let end = PairingMessage::End {
        nonce,
        sealed: vec![],
    };
    assert_eq!(new.hear(OLD, end), Err(PairingError::OutOfTurn));
    assert_eq!(new.hear(OLD, hello(1)), Err(PairingError::OutOfTurn));
}

#[test]
fn nothing_goes_to_the_new_device_before_the_user_has_agreed() {
    let (mut old, mut new, ..) = compared();
    assert_eq!(new.taken(None), Err(PairingError::OutOfTurn));
    assert_eq!(
        old.space(&invitation(1)).unwrap_err(),
        PairingError::OutOfTurn
    );
    assert!(old.end().is_err());
    // That was out of turn, so the user cannot agree anymore either.
    assert!(old.agreed(&ana(), None, None).is_err());

    // There are no digits yet.
    let new = NewDevice::new(NEW).unwrap();
    let (mut old, _) = OldDevice::new(OLD, ana().public(), new.code(vec![])).unwrap();
    assert!(old.agreed(&ana(), None, None).is_err());
}

#[test]
fn the_new_device_keeps_its_promise() {
    let mut new = NewDevice::new(NEW).unwrap();
    let code = new.code(vec![]);
    let (_, hello) = OldDevice::new(OLD, ana().public(), code.clone()).unwrap();
    let HeardByNew::Show { reply, .. } = new.hear(OLD, hello).unwrap() else {
        panic!("no digits");
    };
    let PairingMessage::Reveal { number, key } = *reply else {
        panic!("nothing revealed");
    };
    let mut other = number;
    other[0] ^= 1;
    let other_key = DeviceSecret::generate().unwrap().x25519_public();
    for (number, key) in [(other, key), (number, other_key)] {
        let (mut old, _) = OldDevice::new(OLD, ana().public(), code.clone()).unwrap();
        let heard = old.hear(PairingMessage::Reveal { number, key });
        assert_eq!(heard, Err(PairingError::BrokenPromise));
        assert!(old.agreed(&ana(), None, None).is_err());
    }
}

#[test]
fn nobody_else_can_give_the_new_device_a_person() {
    // A service that was taken over knows everything that was said before the digits.
    let forged = |talk: &Talk, person: &PersonSecret| {
        let content = [&person.to_seed()[..], &[9; 32], &[0], &[0]].concat();
        let info = DOMAIN_PAIRING_GIFT.as_bytes();
        let (for_key, sealed) = hpke_seal_raw(talk.key, info, &talk.context(), &content).unwrap();
        PairingMessage::Gift { for_key, sealed }
    };
    let (old, mut new, ..) = compared();
    let OldStage::Comparing(talk) = &old.stage else {
        panic!("not comparing");
    };
    let gift = forged(talk, &mallory());
    assert_eq!(new.hear(OLD, gift), Err(PairingError::NotForUs));

    // The same from another device, or for another talk.
    let (mut old, mut new, ..) = compared();
    assert!(new.hear(MALLORY, agreed(&mut old)).is_err());
    let (mut old, ..) = compared();
    let (_, mut new, ..) = compared();
    assert_eq!(new.hear(OLD, agreed(&mut old)), Err(PairingError::NotForUs));
    // Somebody else's name.
    let (mut old, mut new, ..) = compared();
    let card = PersonCard::sign(&mallory(), name("Ana"), 3);
    let gift = old.agreed(&ana(), Some(&card), None).unwrap();
    assert_eq!(new.hear(OLD, gift), Err(PairingError::NotForUs));
    // The key of somebody else than in the digits.
    let (mut old, ..) = compared();
    assert!(old.agreed(&mallory(), None, None).is_err());
}

/// Both show their digits, and Mallory has exchanged the code and with it all keys. They first wait to
/// see everything that they can see before they have to say something.
fn digits_with_mallory() -> (Digits, Digits) {
    let mut new = NewDevice::new(NEW).unwrap();
    // The old device reads Mallory's code.
    let mut as_new = NewDevice::new(MALLORY).unwrap();
    let (mut old, hello) = OldDevice::new(OLD, ana().public(), as_new.code(vec![])).unwrap();
    let HeardByNew::Show { reply, .. } = as_new.hear(OLD, hello).unwrap() else {
        panic!("no digits");
    };
    // Now they know which digits the old device will show, and say something to the new one.
    let (_, hello) = OldDevice::new(MALLORY, mallory().public(), new.code(vec![])).unwrap();
    let HeardByNew::Show { digits: right, .. } = new.hear(MALLORY, hello).unwrap() else {
        panic!("no digits");
    };
    let HeardByOld::Compare(left) = old.hear(*reply).unwrap() else {
        panic!("nothing to compare");
    };
    (left, right)
}

#[test]
fn whoever_exchanges_the_keys_gets_other_digits() {
    let attempts = 10_000;
    let mut same = 0;
    let mut seen = HashSet::new();
    for _ in 0..attempts {
        let (left, right) = digits_with_mallory();
        same += u32::from(left == right);
        seen.insert(left.0);
        seen.insert(right.0);
    }
    // One is expected in a hundred runs of this test. Three come once in six million runs.
    assert!(same <= 2, "{same} of {attempts}");
    // 20,000 of a million: about 200 come twice.
    assert!(seen.len() > 19_600, "{}", seen.len());
}

#[test]
fn whoever_knows_one_number_cannot_choose_the_other_one() {
    // With all numbers of one side known, the digits still depend on the other one. If they came from
    // one number only, Mallory would pass on that number, and both would show the same.
    let talk = Talk {
        old: OLD,
        new: NEW,
        person: ana().public(),
        key: X25519Public([5; 32]),
        old_number: [1; 32],
        new_number: [2; 32],
    };
    let changes: [fn(&mut Talk); 6] = [
        |talk| talk.old = MALLORY,
        |talk| talk.new = MALLORY,
        |talk| talk.person = mallory().public(),
        |talk| talk.key.0[0] ^= 1,
        |talk| talk.old_number[0] ^= 1,
        |talk| talk.new_number[0] ^= 1,
    ];
    for change in changes {
        let mut other = talk.clone();
        change(&mut other);
        assert_ne!(other.digits(), talk.digits());
        assert_ne!(other.context(), talk.context());
    }
}
