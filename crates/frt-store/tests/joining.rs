//! Looking at an invitation, joining and leaving, between real stores.

mod stores;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use frt_store::outside::Stage;
use frt_store::own::Role;
use frt_store::store::Settings;
use frt_store::sync::{Delivered, SyncEvent};
use frt_sync::crypto::{ConnectionSecret, Signature};
use frt_sync::decide::Wish;
use frt_sync::identity::{Invitation, SpaceDatabase};
use frt_sync::join::NewInvitation;
use frt_sync::mail::{FromMail, ToMail, What};
use frt_sync::message::{LeaveRequest, Message};
use frt_sync::names::{Name, PersonCard};
use frt_sync::outside::CannotLeave;
use frt_sync::server::{Purpose, SealedKey, Server, ServerKey, SignerLink};
use stores::{BEGIN_MS, SPACE, World, insert, key_of, note, person};

const OTHER: u64 = 8;

fn invite(world: &World, by: usize, role: Role) -> Invitation {
    invite_to(world, by, SPACE, role)
}

fn invite_to(world: &World, by: usize, space: u64, role: Role) -> Invitation {
    let new = NewInvitation {
        space_name: "Family".into(),
        role: Some(role),
        expires: BEGIN_MS / 1_000 + 3_600,
        database: SpaceDatabase {
            publisher: [1; 32],
            app: "Tasks".into(),
            database: "tasks".into(),
            schema_hash: [2; 32],
            version: 1,
        },
        connection: ConnectionSecret::from_seed([3; 32]).public(),
        addresses: Vec::new(),
    };
    world.store(by).invite(space, new).unwrap()
}

/// What a device has said about a space that it does not have.
fn stages(world: &mut World, at: usize) -> Vec<Stage> {
    let news = world.news(at).into_iter();
    news.filter_map(|event| match event {
        SyncEvent::Outside { stage, .. } => Some(stage),
        SyncEvent::Failed { reason, .. } => panic!("{reason}"),
        _ => None,
    })
    .collect()
}

fn leave(world: &World, at: usize, space: u64) -> Result<(), CannotLeave> {
    let request = LeaveRequest::sign(&person(at), space, world.device(at));
    world.store(at).leave(request).unwrap()
}

/// The service says this whenever a store opens.
fn can_be_reached(world: &World, at: usize) {
    let connection = ConnectionSecret::from_seed([at as u8 + 1; 32]).public();
    world.store(at).set_reachable(connection, Vec::new());
}

/// Nothing is left of the space.
fn assert_gone(world: &World, at: usize) {
    world.wait(at);
    assert!(world.store(at).members(SPACE).is_none());
    assert_eq!(world.store(at).outside(), Default::default());
    assert!(
        world
            .rows(at)
            .iter()
            .all(|row| row[0] != fdb::Value::UInt64(SPACE))
    );
    for table in ["frt_outside", "frt_log", "frt_outbox"] {
        let rows = world.count(at, &format!("{table} WHERE space = {SPACE}"));
        assert_eq!(rows, 0, "{table}");
    }
    let files = std::fs::read_dir(&world.devices[at].dir.0).unwrap();
    let mut names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    assert!(!names.any(|name| name.starts_with("frt_join_")));
}

/// The first device has a space with a few megabytes, and the second one has nothing.
fn donor_and_stranger() -> World {
    let mut world = World::empty(2);
    (0..2).for_each(|at| can_be_reached(&world, at));
    world.store(0).create_space(SPACE).unwrap();
    for id in 0..200 {
        world.commit(0, vec![note(SPACE, id, format!("{id} ").repeat(5_000))]);
    }
    world
}

#[test]
fn somebody_looks_first_and_then_joins() {
    let mut world = donor_and_stranger();
    let invited = invite(&world, 0, Role::Writer);
    world.link(0, 1);
    world.settle();
    // Looking changes nothing, however often.
    for _ in 0..2 {
        world.store(1).look(invited.clone()).unwrap();
        world.settle();
        let preview = Stage::Preview {
            members: 1,
            rows: 200,
        };
        assert_eq!(stages(&mut world, 1), [Stage::Asking, preview]);
        assert_gone(&world, 1);
    }
    assert_eq!(world.store(0).members(SPACE).unwrap().len(), 1);

    world.store(1).join(invited.clone()).unwrap();
    world.settle();
    let seen = stages(&mut world, 1);
    assert_eq!(seen[0], Stage::Asking);
    assert_eq!(seen.last(), Some(&Stage::Joined));
    let copied = |stage: &&Stage| matches!(stage, Stage::Copying { done, total } if done == total && *total > 0);
    assert!(seen.iter().any(|stage| copied(&stage)), "{seen:?}");
    assert_eq!(world.store(1).outside(), Default::default());
    world.joined.insert(1);
    world.commit(1, vec![insert(SPACE, 1, "Hello")]);
    world.settle();
    world.assert_equal();
    // It is here now.
    assert!(world.store(1).look(invited.clone()).is_err());
    assert!(world.store(1).join(invited).is_err());
}

/// The host writes only one copy at a time. Whoever has to wait gets the next one at once, and not only
/// after asking again.
#[test]
fn many_join_at_once_without_waiting_for_nothing() {
    let mut world = World::empty(6);
    (0..6).for_each(|at| can_be_reached(&world, at));
    world.store(0).create_space(SPACE).unwrap();
    world.commit(0, vec![insert(SPACE, 1, "Hello")]);
    for at in 1..6 {
        let invited = invite(&world, 0, Role::Writer);
        world.link(0, at);
        world.store(at).join(invited).unwrap();
    }
    let begin = world.clock.load(Ordering::Acquire);
    while (1..6).any(|at| world.store(at).members(SPACE).is_none()) {
        world.settle();
        let took = world.clock.load(Ordering::Acquire) - begin;
        assert!(took < 5_000, "still waiting after {took} ms");
    }
    for at in 1..6 {
        assert_eq!(stages(&mut world, at).last(), Some(&Stage::Joined));
        world.joined.insert(at);
    }
    world.settle();
    world.assert_equal();
}

/// Somebody closes a laptop in the middle of joining.
#[test]
fn whoever_disappears_while_joining_holds_up_others_for_a_minute() {
    let mut world = World::empty(3);
    (0..3).for_each(|at| can_be_reached(&world, at));
    world.store(0).create_space(SPACE).unwrap();
    world.commit(0, vec![insert(SPACE, 1, "Hello")]);
    let invited = invite(&world, 0, Role::Writer);
    world.link(0, 1);
    world.store(1).join(invited.clone()).unwrap();
    // Its copy exists, and the first part is on its way.
    let begin = world.clock.load(Ordering::Acquire);
    loop {
        let Some(letter) = world.wire.pop_front() else {
            world.pass(100);
            let took = world.clock.load(Ordering::Acquire) - begin;
            assert!(took < 5_000, "no copy after {took} ms");
            continue;
        };
        if matches!(letter.message(), Message::SnapshotPart(_)) {
            break;
        }
        world.deliver(&letter);
    }
    world.cut(0, 1);

    let other = invite(&world, 0, Role::Writer);
    world.link(0, 2);
    world.store(2).join(other).unwrap();
    let begin = world.clock.load(Ordering::Acquire);
    while world.store(2).members(SPACE).is_none() {
        world.settle();
        let took = world.clock.load(Ordering::Acquire) - begin;
        assert!(took < 80_000, "still waiting after {took} ms");
    }
    // The first one comes back, and gets everything too.
    world.link(0, 1);
    while world.store(1).members(SPACE).is_none() {
        world.settle();
        let took = world.clock.load(Ordering::Acquire) - begin;
        assert!(took < 100_000, "still waiting after {took} ms");
    }
    world.joined.extend([1, 2]);
    world.settle();
    world.assert_equal();
}

/// An app was installed while its tables were empty. Its statements must not stay as they were
/// prepared then.
#[test]
fn statements_are_prepared_again_after_joining() {
    let mut world = donor_and_stranger();
    // They are also prepared again in the first pause.
    world.settings = || Settings {
        housekeeping_pause: Duration::from_secs(3_600),
        ..stores::settings()
    };
    world.open_again(1);
    can_be_reached(&world, 1);
    let invited = invite(&world, 0, Role::Writer);
    world.link(0, 1);
    let before = world.store(1).plans();
    world.store(1).join(invited).unwrap();
    world.settle();
    assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Joined));
    assert_eq!(world.store(1).plans(), before + 1);
}

/// Once more after each letter, a connection breaks or a store ends.
#[test]
fn joining_goes_on_after_every_interruption() {
    let mut world = donor_and_stranger();
    let invited = invite(&world, 0, Role::Writer);
    world.store(1).join(invited).unwrap();
    world.link(0, 1);
    let (mut id, mut breaks, mut parts, mut since) = (1_000, 0, 0, 0);
    while world.store(1).members(SPACE).is_none() || !world.store(1).outside().is_empty() {
        world.listen();
        let Some(letter) = world.wire.pop_front() else {
            world.pass(1_000);
            continue;
        };
        parts += usize::from(matches!(letter.message(), Message::SnapshotPart(_)));
        world.deliver(&letter);
        (id, since) = (id + 1, since + 1);
        world.commit(0, vec![insert(SPACE, id, "meanwhile")]);
        // Sometimes before anything useful has happened.
        if since > breaks % 7 {
            (breaks, since) = (breaks + 1, 0);
            assert!(breaks < 200, "it begins anew each time");
            match breaks % 6 {
                0 => {
                    world.open_again(1);
                    can_be_reached(&world, 1);
                }
                // Its copy is gone then, and only so many are made in an hour.
                3 if breaks == 3 => world.open_again(0),
                _ => world.cut(0, 1),
            }
            world.link(0, 1);
        }
    }
    assert!(breaks >= 3 && parts >= 2, "{breaks} {parts}");
    world.joined.insert(1);
    world.settle();
    world.assert_equal();
}

/// Until then, the one that has invited it is the only one that it can recognize.
#[test]
fn the_host_stays_until_its_contact_is_here() {
    let mut world = donor_and_stranger();
    let invited = invite(&world, 0, Role::Writer);
    let host = world.device(0);
    world.store(1).join(invited).unwrap();
    world.link(0, 1);
    // The first contacts of the host get lost.
    let mut lost = 0;
    loop {
        world.listen();
        let Some(letter) = world.wire.pop_front() else {
            break;
        };
        if letter.from == 0 && matches!(letter.message(), Message::Contacts(_)) {
            lost += 1;
            continue;
        }
        world.deliver(&letter);
    }
    assert!(lost > 0);
    // The host knows this device already, and so refuses its invitation.
    world.store(1).refused(SPACE);
    std::thread::sleep(Duration::from_millis(100));
    let last = |world: &mut World| {
        let news = world.news(1).into_iter();
        let mut partners = news.filter_map(|event| match event {
            SyncEvent::Partners { contacts, host, .. } => {
                Some((contacts.into_keys().collect::<Vec<_>>(), host.is_some()))
            }
            _ => None,
        });
        partners
            .next_back()
            .expect("it has told who its partners are")
    };
    let (contacts, has_host) = last(&mut world);
    assert!(!contacts.contains(&host) && has_host);
    // With the next connection, everything is as usual.
    for _ in 0..2 {
        world.cut(0, 1);
        world.link(0, 1);
        world.settle();
    }
    let (contacts, has_host) = last(&mut world);
    assert!(contacts.contains(&host) && !has_host);
    assert_eq!(world.store(1).outside(), Default::default());
}

#[test]
fn an_app_goes_on_writing_in_another_space_while_a_copy_arrives() {
    let mut world = donor_and_stranger();
    world.store(1).create_space(OTHER).unwrap();
    let invited = invite(&world, 0, Role::Writer);
    world.link(0, 1);
    world.store(1).join(invited).unwrap();
    let (mut written, mut longest) = (0, Duration::ZERO);
    while world.store(1).members(SPACE).is_none() {
        // Without waiting for the store, which is busy with the last part.
        if let Some(letter) = world.wire.pop_front() {
            let _ = world.store(letter.to).deliver(&letter.bytes);
        }
        let begin = Instant::now();
        world.commit(1, vec![insert(OTHER, written, "still here")]);
        longest = longest.max(begin.elapsed());
        written += 1;
        world.listen();
    }
    assert!(written > 3, "{written}");
    assert!(longest < Duration::from_secs(2), "{longest:?}");
    world.settle();
    assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Joined));
    let others = world.titles(1).into_iter().filter(|row| row.0 == OTHER);
    assert_eq!(others.count() as u64, written);
    assert_eq!(world.count(1, "frt_outside"), 0);
}

#[test]
fn an_invitation_that_is_not_valid_leaves_nothing() {
    let mut world = donor_and_stranger();
    world.add_device();
    let used = invite(&world, 0, Role::Writer);
    world.link(0, 1);
    world.link(0, 2);
    world.store(2).join(used.clone()).unwrap();
    world.settle();
    let mut unknown = used.clone();
    unknown.secret = frt_sync::crypto::InviteSecret::from_bytes([9; 32]);
    let mut other_space = used.clone();
    other_space.space += 1;
    let expired = invite(&world, 0, Role::Writer);
    world.pass(3_600_000);
    for invited in [used, unknown, expired] {
        for looks in [true, false] {
            if looks {
                world.store(1).look(invited.clone()).unwrap();
            } else {
                world.store(1).join(invited.clone()).unwrap();
            }
            world.settle();
            let seen = stages(&mut world, 1);
            assert_eq!(seen, [Stage::Asking, Stage::Refused], "{invited:?} {looks}");
            assert_gone(&world, 1);
        }
    }
    // There, nobody answers. The service says it.
    world.store(1).join(other_space.clone()).unwrap();
    world.settle();
    assert_eq!(stages(&mut world, 1), [Stage::Asking]);
    world.store(1).refused(other_space.space);
    world.settle();
    assert_eq!(stages(&mut world, 1), [Stage::Refused]);
    assert_gone(&world, 1);
}

#[test]
fn an_owner_that_is_not_the_home_lets_somebody_in_later() {
    let mut world = World::new(&[Role::Owner]);
    world.add_device();
    let invited = invite(&world, 1, Role::Reader);
    world.store(2).join(invited).unwrap();
    world.link(1, 2);
    world.settle();
    let waits = [Stage::Asking, Stage::WaitingForHome];
    assert_eq!(stages(&mut world, 2), waits);
    // Everybody starts again meanwhile.
    world.open_again(2);
    world.open_again(1);
    world.link(1, 2);
    world.settle();
    assert_eq!(stages(&mut world, 2), waits);
    world.link(0, 1);
    world.settle();
    world.cut(1, 2);
    world.link(1, 2);
    world.settle();
    assert_eq!(stages(&mut world, 2).last(), Some(&Stage::Joined));
    world.joined.insert(2);
    world.assert_equal();
}

#[test]
fn whoever_changes_their_mind_stops_joining() {
    let mut world = donor_and_stranger();
    let invited = invite(&world, 0, Role::Writer);
    world.store(1).join(invited).unwrap();
    world.link(0, 1);
    while !matches!(
        stages(&mut world, 1).last(),
        Some(Stage::Copying { done: 1.., .. })
    ) {
        let letter = world.wire.pop_front().unwrap();
        world.deliver(&letter);
    }
    assert_eq!(leave(&world, 1, SPACE), Ok(()));
    world.settle();
    assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Gone));
    assert_gone(&world, 1);
}

#[test]
fn a_join_that_was_given_up_can_begin_again_at_once() {
    let mut world = donor_and_stranger();
    let invited = invite(&world, 0, Role::Writer);
    for _ in 0..30 {
        world.store(1).join(invited.clone()).unwrap();
        assert_eq!(leave(&world, 1, SPACE), Ok(()));
        assert!(world.store(1).outside().is_empty());
        assert_eq!(world.count(1, "frt_outside"), 0);
        world.store(1).join(invited.clone()).unwrap();
        assert_eq!(world.count(1, "frt_outside"), 1);
        assert_eq!(leave(&world, 1, SPACE), Ok(()));
    }
    world.store(1).join(invited).unwrap();
    world.joined.insert(1);
    world.open_again(1);
    world.link(0, 1);
    world.settle();
    assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Joined));
    world.assert_equal();
}

#[test]
fn whoever_leaves_is_removed_once_an_owner_is_there() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    world.add_space(OTHER, &[Role::Writer, Role::Writer]);
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        world.link(a, b);
    }
    (0..3).for_each(|at| can_be_reached(&world, at));
    world.settle();
    for id in 0..20 {
        world.commit(1, vec![insert(SPACE, id, "gone")]);
        world.commit(1, vec![insert(OTHER, id, "stays")]);
    }
    world.settle();
    world.cut_all(1);
    assert_eq!(leave(&world, 1, SPACE), Ok(()));
    assert!(world.store(1).members(SPACE).is_none());
    // Only a writer is there, and nobody asks them.
    world.link(1, 2);
    world.settle();
    assert_eq!(world.store(0).members(SPACE).unwrap().len(), 3);
    world.open_again(1);
    // It looks again whether something is left to delete.
    world.wait(1);
    assert_eq!(
        world.store(1).outside(),
        [(SPACE, Stage::Leaving { is_deleted: true })].into()
    );
    let left = world.rows(1);
    assert_eq!(left.len(), 20, "{left:?}");

    world.link(0, 1);
    world.settle();
    assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Gone));
    assert_gone(&world, 1);
    let members = world.store(0).members(SPACE).unwrap();
    assert!(members.iter().all(|member| member.person != key_of(1)));
    // The other space goes on.
    world.link(1, 2);
    world.commit(1, vec![insert(OTHER, 100, "still here")]);
    world.settle();
    assert_eq!(
        world.titles(2).iter().filter(|row| row.0 == OTHER).count(),
        21
    );
}

/// The owner's device never learned how to recognize the one that leaves. So that one introduces
/// itself with its invitation again.
#[test]
fn whoever_leaves_at_once_shows_the_invitation_again() {
    for is_known in [false, true] {
        let mut world = donor_and_stranger();
        let invited = invite(&world, 0, Role::Writer);
        world.store(1).join(invited).unwrap();
        world.link(0, 1);
        while world.store(1).members(SPACE).is_none() {
            let letter = world.wire.pop_front().unwrap();
            world.deliver(&letter);
            world.listen();
        }
        world.cut_all(1);
        assert_eq!(leave(&world, 1, SPACE), Ok(()));
        world.open_again(1);
        if !is_known {
            // Somebody has removed it meanwhile, so its invitation is worth nothing.
            let wish = frt_sync::decide::Wish::RemoveMember { person: key_of(1) };
            world.store(0).govern(SPACE, &wish, &person(0)).unwrap();
        }
        world.wire.clear();
        world.link(0, 1);
        world.listen();
        let first = world.wire.iter().find(|letter| letter.from == 1).unwrap();
        let first = frt_sync::message::WireMessage::decode(&first.bytes).unwrap();
        assert!(
            matches!(first.message, Message::JoinRequest(_)),
            "{first:?}"
        );
        world.settle();
        assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Gone));
        assert_gone(&world, 1);
        assert_eq!(world.store(0).members(SPACE).unwrap().len(), 1);
    }
}

/// Whoever has its contact already refuses the invitation, although it is still a member there.
#[test]
fn whoever_leaves_is_removed_although_its_invitation_is_refused() {
    let mut world = donor_and_stranger();
    let invited = invite(&world, 0, Role::Writer);
    world.store(1).join(invited).unwrap();
    world.link(0, 1);
    while world.store(1).members(SPACE).is_none() {
        let letter = world.wire.pop_front().unwrap();
        world.deliver(&letter);
        world.listen();
    }
    world.cut_all(1);
    assert_eq!(leave(&world, 1, SPACE), Ok(()));
    world.wire.clear();
    world.link(0, 1);
    world.listen();
    // The host of the store refuses the request to join, so the store never sees it.
    let is_join = |bytes: &[u8]| {
        let wire = frt_sync::message::WireMessage::decode(bytes).unwrap();
        matches!(wire.message, Message::JoinRequest(_))
    };
    let before = world.wire.len();
    (world.wire).retain(|letter| letter.from != 1 || !is_join(&letter.bytes));
    assert_eq!(world.wire.len(), before - 1);
    world.store(1).refused(SPACE);
    world.settle();
    assert_eq!(stages(&mut world, 1).last(), Some(&Stage::Gone));
    assert_gone(&world, 1);
    assert_eq!(world.store(0).members(SPACE).unwrap().len(), 1);
}

/// A store that crashes directly after a space is gone has not told anybody.
#[test]
fn whoever_connects_first_hears_which_spaces_there_are() {
    let mut world = donor_and_stranger();
    let mut all = |at: usize| {
        world.news(at);
        world.store(at).connect_anew();
        let mut news = Vec::new();
        while news.is_empty() {
            news = world.news(at);
        }
        let SyncEvent::Spaces { all } = news.swap_remove(0) else {
            panic!("{news:?}");
        };
        all.into_iter().collect::<Vec<_>>()
    };
    assert!(all(0).contains(&SPACE));
    assert_eq!(all(1), []);
}

#[test]
fn the_home_and_the_last_owner_stay() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    world.settle();
    assert_eq!(leave(&world, 0, SPACE), Err(CannotLeave::IsHome));
    assert!(world.store(0).members(SPACE).is_some());
    // Nobody has said how to reach the owner.
    assert_eq!(leave(&world, 1, SPACE), Err(CannotLeave::NobodyKnown));
    world.commit(1, vec![insert(SPACE, 1, "Hello")]);
    world.settle();
    world.assert_equal();
}

/// It asks nobody, and the user does not have to do anything either.
#[test]
fn a_device_that_was_removed_deletes_its_copy() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    world.commit(0, vec![insert(SPACE, 1, "Hello")]);
    world.settle();
    assert_eq!(world.rows(1).len(), 1);
    let wish = frt_sync::decide::Wish::RemoveMember { person: key_of(1) };
    world.store(0).govern(SPACE, &wish, &person(0)).unwrap();
    world.settle();
    let news = world.news(1);
    let told = news.iter().position(|event| {
        let SyncEvent::Members { is_removed, .. } = event else {
            return false;
        };
        *is_removed
    });
    let stages = news[told.expect("the host hears why")..].iter();
    let stages: Vec<_> = stages
        .filter_map(|event| match event {
            SyncEvent::Outside { stage, .. } => Some(*stage),
            SyncEvent::Failed { reason, .. } => panic!("{reason}"),
            _ => None,
        })
        .collect();
    assert_eq!(stages, [Stage::Deleting, Stage::Gone]);
    assert_gone(&world, 1);
    // Whoever wants to leave at the same moment finds nothing left to do.
    assert_eq!(leave(&world, 1, SPACE), Ok(()));
}

fn public(seed: u8) -> [u8; 32] {
    ConnectionSecret::from_seed([seed; 32]).public().0
}

/// What the store has told the service about the mailbox.
fn told_mail(world: &mut World, at: usize) -> Vec<ToMail> {
    let news = world.news(at).into_iter();
    news.filter_map(|event| match event {
        SyncEvent::Mail { said, .. } => Some(*said),
        SyncEvent::Failed { reason, .. } => panic!("{reason}"),
        _ => None,
    })
    .collect()
}

/// The entry of the log can come from the mailbox, before the device meets anybody who has a notice.
#[test]
fn whoever_hears_of_the_removal_from_the_mailbox_deletes_the_copy_too() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    (0..2).for_each(|at| can_be_reached(&world, at));
    world.commit(0, vec![insert(SPACE, 1, "Hello")]);
    let key = ServerKey(public(50));
    let copy = SealedKey::seal(key_of(0), key, &[52; 32]).unwrap();
    let server = Some(Server {
        key,
        addresses: vec!["192.0.2.1:7843".into()],
        purpose: Purpose::Mailbox,
        account: public(51),
        signers: vec![SignerLink {
            key: public(52),
            sig: Signature([53; 64]),
        }],
        copies: [(key_of(0), copy)].into(),
    });
    let wish = Wish::SetServer { server };
    world.store(0).govern(SPACE, &wish, &person(0)).unwrap();
    world.settle();
    assert_eq!(world.rows(1).len(), 1);
    let stock = |said: Vec<ToMail>| {
        let mut stocks = said.into_iter().filter_map(|said| match said {
            ToMail::Stock(stock) => Some(stock),
            _ => None,
        });
        stocks.next_back().expect("there is a server")
    };
    let old = stock(told_mail(&mut world, 0)).at;
    assert_eq!(stock(told_mail(&mut world, 1)).at, old);

    world.cut(0, 1);
    let wish = Wish::RemoveMember { person: key_of(1) };
    world.store(0).govern(SPACE, &wish, &person(0)).unwrap();
    world.settle();
    let say = |world: &World, at: usize, said: FromMail| {
        assert_eq!(
            world.store(at).mail(SPACE, &said.encode()),
            Delivered::Taken
        );
    };
    say(&world, 0, FromMail::At { tag: old });
    let has = stock(told_mail(&mut world, 0));
    let mut lines = has.lines.iter();
    let log = lines.find(|line| matches!(line.what, What::Log(_)));
    let log = *log.expect("the home has the log");
    let load = FromMail::Load {
        id: 1,
        what: log.what,
        after: log.after,
        up_to: log.last,
    };
    say(&world, 0, load);
    let said = told_mail(&mut world, 0);
    let piece = said.into_iter().find_map(|said| match said {
        ToMail::Piece { piece, .. } => piece,
        _ => None,
    });
    let (last, bytes) = piece.expect("it has just said so");
    assert_eq!(last, log.last);

    say(&world, 1, FromMail::At { tag: old });
    say(
        &world,
        1,
        FromMail::Take {
            id: 1,
            tag: old,
            bytes,
        },
    );
    world.wait(1);
    let news = world.news(1);
    let is_told =
        |event: &SyncEvent| matches!(event, SyncEvent::Members { is_removed, .. } if *is_removed);
    assert!(news.iter().any(is_told), "the host hears why");
    let mut mail = news.iter().filter_map(|event| match event {
        SyncEvent::Mail { said, .. } => Some(&**said),
        _ => None,
    });
    // The service does not ask for this space anymore.
    assert_eq!(mail.next_back(), Some(&ToMail::Nothing));
    assert_gone(&world, 1);
}

/// Deleting needs several transactions. The store closes between two of them.
#[test]
fn deleting_goes_on_after_the_store_was_closed() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    for first in (0..20_000).step_by(500) {
        let rows = (first..first + 500).map(|id| insert(SPACE, id, "Hello"));
        world.commit(0, rows.collect());
    }
    world.settle();
    let wish = frt_sync::decide::Wish::RemoveMember { person: key_of(1) };
    assert_eq!(world.rows(1).len(), 20_000);
    world.store(0).govern(SPACE, &wish, &person(0)).unwrap();
    world.listen();
    let mut letters = world.wire.drain(..);
    let notice = letters.find(|letter| matches!(letter.message(), Message::RemovedNotice(_)));
    let notice = notice.expect("it is connected");
    drop(letters);
    world.store(1).deliver(&notice.bytes);
    let begin = Instant::now();
    while world.store(1).members(SPACE).is_some() {
        assert!(begin.elapsed() < Duration::from_secs(60), "it stays");
        std::thread::sleep(Duration::from_micros(50));
    }
    world.open_again(1);
    world.settle();
    assert_gone(&world, 1);
}

/// Both sides know at once what the other one is called, and what the space is.
#[test]
fn whoever_joins_brings_a_name_and_gets_those_of_the_others() {
    let mut world = donor_and_stranger();
    let name = |text: &str| Name::new(text).unwrap();
    for (at, text) in [(0, "Bob"), (1, "Ana")] {
        let card = PersonCard::sign(&person(at), name(text), 1);
        world.store(at).set_card(card).unwrap();
    }
    let wish = frt_sync::decide::Wish::SetSpaceName {
        name: name("Kitchen"),
    };
    (world.store(0).govern(SPACE, &wish, &person(0))).unwrap();
    let invited = invite(&world, 0, Role::Writer);
    world.link(0, 1);
    world.store(1).join(invited).unwrap();
    world.settle();
    for at in 0..2 {
        assert_eq!(world.state(at, SPACE).name, Some(name("Kitchen")));
        for (who, text) in [(0, "Bob"), (1, "Ana")] {
            let members = world.store(at).members(SPACE).unwrap();
            let member = members.iter().find(|member| member.person == key_of(who));
            assert_eq!(member.unwrap().name, Some(name(text)), "device {at}");
        }
    }
}

/// A host answers one question at a time, and the service says whose turn it is. Whoever else asks then
/// takes the turn away from that space, which would wait for a long time.
#[test]
fn only_the_space_that_has_its_turn_asks() {
    let mut world = World::empty(2);
    (0..2).for_each(|at| can_be_reached(&world, at));
    for space in [SPACE, OTHER] {
        world.store(0).create_space(space).unwrap();
        let invited = invite_to(&world, 0, space, Role::Writer);
        world.store(1).join(invited).unwrap();
    }
    // Nobody hears of it by this alone.
    world.links.insert((0, 1));
    let mut asked = |turn: Option<u64>| {
        let host = world.device(0);
        match turn {
            Some(space) => world.store(1).has_turn(host, space),
            None => world.store(1).reached(host),
        }
        world.wait(1);
        world.listen();
        let letters = world.wire.drain(..).filter(|letter| letter.from == 1);
        let asked = letters.filter_map(|letter| match letter.message() {
            Message::JoinRequest(request) => Some(request.space),
            _ => None,
        });
        asked.collect::<Vec<_>>()
    };
    assert_eq!(asked(Some(SPACE)), [SPACE]);
    assert_eq!(asked(Some(OTHER)), [OTHER]);
    // The host is there for another reason too, and that is nothing new.
    assert_eq!(asked(None), []);
    // The turn comes again if there was no answer.
    assert_eq!(asked(Some(SPACE)), [SPACE]);
}
