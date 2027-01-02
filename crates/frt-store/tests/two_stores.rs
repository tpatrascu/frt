//! What several devices do together, with real stores and a queue between them.

mod stores;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use fdb::{Database, DbConfig};
use frt_store::answer::Answer;
use frt_store::batch::{ChangeBatch, Submitted};
use frt_store::own::Role;
use frt_store::sync::{Decision, Delivered, SyncEvent};
use frt_sync::crypto::{ConnectionKey, DeviceSecret};
use frt_sync::decide::Wish;
use frt_sync::errors::{Error, Stop};
use frt_sync::identity::{DeviceCert, JoinRequest, SpaceDatabase};
use frt_sync::join::NewInvitation;
use frt_sync::limits::FloodConfig;
use frt_sync::message::{JoinStatus, Message, WireMessage};
use frt_sync::names::{Name, PersonCard};
use frt_sync::snapshot::SnapshotReceiver;
use frt_sync::tx_fdb::{FdbStore, Point};

use stores::*;

const OTHER: u64 = 8;

/// Everybody changes something while nobody can reach anybody. Two pairs of them conflict.
fn change_apart(world: &mut World) {
    world.commit(0, vec![insert(SPACE, 1, "Home")]);
    world.commit(1, vec![insert(SPACE, 2, "Ana")]);
    world.commit(
        1,
        vec![rename(SPACE, 2, "Ana again"), insert_n(SPACE, 3, 50)],
    );
    world.commit(2, vec![insert(SPACE, 4, "Bob")]);
    world.commit(2, vec![insert_n(SPACE, 5, 50)]);
    world.commit(2, vec![insert(SPACE, 1, "Bob, too late")]);
    world.commit(2, vec![rename(SPACE, 4, "Bob again")]);
}

fn assert_changed_apart(world: &World) {
    world.assert_equal();
    let titles = world.titles(0);
    let has = |id, title: &str| titles.contains(&(SPACE, id, title.into()));
    assert!(has(1, "Home") && has(2, "Ana again") && has(4, "Bob again"));
    // Only one of them has the number 50, whoever came first.
    let refused = |at| world.state(at, SPACE).refused;
    assert_eq!(refused(0), []);
    match (has(3, "n 50"), has(5, "n 50")) {
        (true, false) => assert_eq!((refused(1), refused(2)), (vec![], vec![2, 3])),
        (false, true) => panic!("the change of Ana also renames a row, so it cannot be missing"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn everything_arrives_in_any_order() {
    for order in [Order::First, Order::LatestFirst] {
        let mut world = World::new(&[Role::Writer, Role::Writer]);
        change_apart(&mut world);
        world.link(0, 1);
        world.play(Order::First, usize::MAX, |_| 0);
        world.link(0, 2);
        world.link(1, 2);
        world.play(order, 2_000, |_| 0);
        world.settle();
        assert_changed_apart(&world);
        // Then it is quiet.
        assert_eq!(world.settle(), 0, "{order:?}");
    }
}

#[test]
fn lost_and_repeated_messages_do_no_harm() {
    for seed in 1..=12 {
        let mut random = Random(seed);
        let mut world = World::new(&[Role::Writer, Role::Writer]);
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            world.link(a, b);
        }
        for id in 0..25 {
            let at = random.below(3);
            let title = format!("{at}");
            match random.below(4) {
                0 => drop(world.submit(at, vec![rename(SPACE, id / 2, &title)])),
                1 => drop(world.submit(at, vec![delete(SPACE, id / 3)])),
                2 => drop(world.submit(at, vec![insert_n(SPACE, id, id / 4)])),
                _ => drop(world.submit(at, vec![insert(SPACE, id, &title)])),
            }
            match random.below(12) {
                0 => world.link_again(),
                1 => {
                    world.open_again(at);
                    for other in (0..3).filter(|&other| other != at) {
                        world.link(at, other);
                    }
                }
                2 => world.pass(60),
                _ => {}
            }
            let most = random.below(6);
            world.play(Order::Any, most, |end| random.below(end));
        }
        world.settle();
        world.link_again();
        world.settle();
        world.assert_equal();
    }
}

#[test]
fn entries_come_through_a_third_device() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    world.link(0, 1);
    world.link(1, 2);
    world.commit(0, vec![insert(SPACE, 1, "Home")]);
    world.commit(1, vec![insert(SPACE, 2, "Ana")]);
    world.settle();
    world.assert_equal();
    // Its own change takes the same way back.
    assert_eq!(world.commit(2, vec![insert(SPACE, 3, "Bob")]), 1);
    world.settle();
    let state = world.state(2, SPACE);
    assert_eq!((state.own_last, state.confirmed_through), (1, 1));
    world.assert_equal();
}

/// The answer got lost, for example because the store of the home had just ended. Then nothing is missing
/// on either side, and the home still asks.
#[test]
fn the_home_asks_again_who_has_its_changes() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    world.settle();
    world.commit(0, vec![insert(SPACE, 1, "Home")]);
    world.listen();
    while let Some(letter) = world.wire.pop_front() {
        let is_answer = |have: &frt_sync::message::Have| have.seen.contains_key(&world.device(0));
        if !matches!(letter.message(), Message::Have(have) if letter.to == 0 && is_answer(&have)) {
            world.deliver(&letter);
        }
    }
    assert_eq!(world.rows(1).len(), 1);
    assert_eq!(world.state(0, SPACE).arrived_through, 0);
    world.open_again(0);
    // Only the home hears of the connection, so the other one does not speak first.
    world.links.insert((0, 1));
    let partner = world.device(1);
    world.store(0).reached(partner);
    world.settle();
    assert_eq!(world.state(0, SPACE).arrived_through, 1);
}

/// The home gives its changes their place at once, but that is no copy of them.
#[test]
fn the_home_knows_which_changes_nobody_else_has() {
    let mut world = World::new(&[Role::Writer, Role::Reader]);
    let here = |world: &World| {
        let state = world.state(0, SPACE);
        assert_eq!(state.confirmed_through, state.own_last);
        (state.own_last, state.arrived_through)
    };
    for id in 1..=3 {
        world.commit(0, vec![insert(SPACE, id, "Home")]);
    }
    assert_eq!(here(&world), (3, 0));
    world.link(0, 1);
    world.settle();
    assert_eq!(here(&world), (3, 3));
    world.cut(0, 1);
    world.commit(0, vec![insert(SPACE, 4, "Home")]);
    // Somebody who was away has less than the other one, which changes nothing.
    world.link(0, 2);
    world.cut(0, 2);
    assert_eq!(here(&world), (4, 3));
    // Whoever comes next has to wake the store. It could be somebody who has got them elsewhere.
    assert!(world.store(0).last_haves().unwrap().is_empty());
    // Nobody is there to say it again.
    world.open_again(0);
    assert_eq!(here(&world), (4, 3));
    world.link(0, 2);
    world.settle();
    assert_eq!(here(&world), (4, 4));
    assert_eq!(world.store(0).last_haves().unwrap().len(), 1);
    world.open_again(0);
    assert_eq!(here(&world), (4, 4));
}

/// Ana never meets the home. Eva meets her, then the home, then her again. The stores of everybody end
/// in between, and nobody is there at the same time as the two others.
#[test]
fn a_change_reaches_the_home_through_somebody_who_meets_both() {
    const HOME: usize = 0;
    const ANA: usize = 1;
    const EVA: usize = 2;
    let mut world = World::new(&[Role::Writer, Role::Reader]);
    world.commit(ANA, vec![insert(SPACE, 1, "Ana")]);
    world.commit(ANA, vec![insert(SPACE, 2, "Ana too")]);
    world.commit(HOME, vec![insert(SPACE, 3, "Home")]);
    for (a, b) in [(ANA, EVA), (EVA, HOME), (EVA, ANA)] {
        assert_eq!(world.state(ANA, SPACE).confirmed_through, 0);
        world.link(a, b);
        world.settle();
        let kept = if (a, b) == (ANA, EVA) { 1 } else { 0 };
        assert_eq!(world.count(EVA, "frt_carried"), kept);
        world.cut(a, b);
        world.settle();
        world.open_again(a);
        world.open_again(b);
    }
    assert_eq!(world.state(ANA, SPACE).confirmed_through, 2);
    world.assert_equal();
}

/// Once the home is gone, others carry what it has not confirmed.
#[test]
fn others_take_over_when_the_home_is_gone() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    world.link(0, 1);
    world.link(1, 2);
    world.settle();
    world.cut(0, 1);
    world.commit(1, vec![insert(SPACE, 1, "Ana")]);
    world.settle();
    assert_eq!(world.count(2, "frt_carried"), 1);
    world.link(0, 2);
    world.settle();
    world.assert_equal();
    assert_eq!(world.count(2, "frt_carried"), 0);
}

/// Neither the messages nor the transactions become too large.
#[test]
fn long_rows_arrive() {
    let mut world = World::new(&[Role::Writer]);
    for id in 0..24 {
        let text = format!("{id}").repeat(500_000);
        world.commit((id % 2) as usize, vec![note(SPACE, id, text)]);
    }
    world.link(0, 1);
    world.settle();
    world.assert_equal();
    assert_eq!(world.rows(1).len(), 24);
}

/// Nothing that the author has not saved leaves its device, and one message is enough for many
/// changes.
#[test]
fn others_hear_of_changes_after_the_commit_and_not_too_often() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    world.settle();
    for id in 0..10 {
        world.commit(1, vec![insert(SPACE, id, "x")]);
        // Otherwise the first message can be for all of them.
        world.listen();
    }
    assert_eq!(world.wire.len(), 1);
    world.pass(49);
    assert_eq!(world.wire.len(), 1);
    world.pass(1);
    assert_eq!(world.wire.len(), 2);
    let last = world.wire.back().unwrap().message();
    let Message::Have(have) = last else {
        panic!("{last:?}");
    };
    assert_eq!(have.seen[&world.device(1)], 10);
    world.settle();

    // Somebody is looking.
    world.store(1).set_visible(true);
    for id in 10..13 {
        world.commit(1, vec![insert(SPACE, id, "x")]);
        world.listen();
    }
    assert_eq!(world.wire.len(), 3);
    // But not so many times that the others would ignore it.
    for id in 100..200 {
        world.commit(1, vec![insert(SPACE, id, "x")]);
        world.listen();
    }
    assert_eq!(world.wire.len(), 20);
    // Nobody looks anymore, so the rest waits, and the store does nothing until then.
    world.store(1).set_visible(false);
    let count = world.wire.len();
    world.pass(50);
    assert_eq!(world.wire.len(), count);
    world.settle();

    let hook = |point| match point {
        Point::Commit => Err(Error::Device("no commit".into())),
        _ => Ok(()),
    };
    world.store(1).set_write_hook(Some(Arc::new(hook)));
    let failed = world.submit(1, vec![insert(SPACE, 20, "x")]);
    assert_eq!(failed, Err(Answer::Internal));
    world.store(1).set_write_hook(None);
    assert_eq!(world.settle(), 0);
    world.assert_equal();
}

/// Undoing and repeating many own changes for each entry would take too long. The home is not
/// reachable for the device that has them, but somebody else brings its entries. The changes
/// themselves are lost on the way, or they would not be open for long.
#[test]
fn many_own_changes_wait_for_more_entries() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    world.link(0, 1);
    world.link(1, 2);
    world.settle();
    let play = |world: &mut World| {
        while let Some(letter) = world.wire.pop_front() {
            if letter.from != 2 || !matches!(letter.message(), Message::Changes(_)) {
                world.deliver(&letter);
            }
        }
    };
    let arrives = |world: &mut World, from: u64, count: u64| {
        for id in from..from + count {
            world.commit(0, vec![insert(SPACE, id, "Home")]);
        }
        world.listen();
        play(world);
        world.pass(50);
        play(world);
        assert_eq!(world.count(1, "frt_log"), from + count);
    };
    for id in 0..100 {
        world.commit(2, vec![insert(SPACE, 1_000 + id, "Bob")]);
    }
    // These are not too many yet.
    arrives(&mut world, 0, 1);
    assert_eq!(world.count(2, "frt_log"), 1);
    for id in 100..150 {
        world.commit(2, vec![insert(SPACE, 1_000 + id, "Bob")]);
    }
    // The other one hears of them, and has nothing new to say yet.
    world.pass(50);
    play(&mut world);
    for from in 1..5 {
        arrives(&mut world, from, 1);
        assert_eq!(world.count(2, "frt_log"), 1);
    }
    world.pass(1_000 - 4 * 50);
    play(&mut world);
    assert_eq!(world.count(2, "frt_log"), 5);
    // So many that it is not worth waiting.
    arrives(&mut world, 5, 160);
    assert_eq!(world.count(2, "frt_log"), 165);
    world.link(0, 2);
    world.settle();
    world.assert_equal();
}

/// If the files of a device are replaced by an old copy, it uses numbers a second time. Only this
/// space stops, also after a restart.
/// Each device may send only some messages at once, and more as time passes. If the time stood
/// still, a partner would be ignored forever after the first ones.
#[test]
fn whoever_sends_a_little_all_day_is_never_ignored() {
    let burst = u64::from(FloodConfig::default().message_burst);
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    world.settle();
    for id in 0..burst + 20 {
        world.commit(1, vec![insert(SPACE, id, "x")]);
        world.pass(60_000);
        world.settle();
        assert_eq!(world.count(0, "tasks"), id + 1);
    }
    world.assert_equal();
}

/// A partner that has sent too much is ignored for a moment. What it says then can be the last thing
/// for a long time, so whoever has ignored it speaks to it again a little later, but only once.
#[test]
fn what_was_ignored_still_arrives() {
    let burst = FloodConfig::default().message_burst;
    for (from, to) in [(0, 1), (1, 0)] {
        for ends in [false, true] {
            let mut world = World::new(&[Role::Writer]);
            world.link(0, 1);
            world.settle();
            world.commit(from, vec![insert(SPACE, 1, "x")]);
            world.pass(50);
            let last = world.wire.pop_back().unwrap();
            assert!(world.wire.is_empty());
            // The first one of them is not ignored, but its answer is lost.
            for _ in 0..burst + 10 {
                world.deliver(&last);
            }
            world.listen();
            world.wire.clear();
            world.commit(from, vec![insert(SPACE, 2, "x")]);
            world.pass(0);
            world.deliver(&last);
            world.listen();
            assert_eq!(world.count(to, "tasks"), 0);
            let spoken = |world: &World| world.wire.iter().filter(|it| it.from == to).count();
            assert_eq!(spoken(&world), 0);
            if ends {
                world.store(to).hurry();
                world.listen();
            } else {
                world.pass(999);
                assert_eq!(spoken(&world), 0);
                world.pass(1);
            }
            assert_eq!(spoken(&world), 1);
            world.settle();
            world.assert_equal();
        }
    }
}

#[test]
fn a_space_that_stops_holds_up_no_other_one() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    world.add_space(OTHER, &[Role::Writer, Role::Writer]);
    world.close(1);
    let copy = TempDir::new();
    copy_dir(&world.devices[1].dir.0, &copy.0);
    world.open(1);
    world.link(0, 1);
    world.commit(1, vec![insert(SPACE, 1, "first")]);
    world.settle();
    world.close(1);
    std::fs::remove_dir_all(&world.devices[1].dir.0).unwrap();
    copy_dir(&copy.0, &world.devices[1].dir.0);
    world.open(1);
    world.commit(1, vec![insert(SPACE, 2, "the same number")]);
    world.news(1);
    for (a, b) in [(0, 1), (1, 2), (0, 2)] {
        world.link(a, b);
    }
    world.settle();
    for restart in [false, true] {
        if restart {
            world.open_again(1);
            world.link(0, 1);
        }
        assert!(world.state(1, SPACE).stopped.is_some());
        let refused = world.submit(1, vec![insert(SPACE, 3, "x")]);
        assert!(matches!(refused, Ok(Submitted::Rejected(_))), "{refused:?}");
        world.commit(1, vec![insert(OTHER, 1 + u64::from(restart), "goes on")]);
        world.settle();
        assert_eq!(
            world.state(1, OTHER).confirmed_through,
            1 + u64::from(restart)
        );
    }
    // The two others do not care.
    world.commit(2, vec![insert(SPACE, 4, "Bob")]);
    world.settle();
    for at in [0, 2] {
        assert_eq!(world.state(at, SPACE).stopped, None);
        assert_eq!(world.titles(at), world.titles(0));
    }
    assert!(world.titles(0).contains(&(SPACE, 4, "Bob".into())));
}

/// The home has the files from before its second entry. It can reach nobody yet.
fn home_with_old_files() -> World {
    let mut world = World::new(&[Role::Writer]);
    world.commit(0, vec![insert(SPACE, 1, "old")]);
    world.close(0);
    let copy = TempDir::new();
    copy_dir(&world.devices[0].dir.0, &copy.0);
    world.open(0);
    world.link(0, 1);
    world.commit(0, vec![insert(SPACE, 2, "new")]);
    world.settle();
    world.close(0);
    std::fs::remove_dir_all(&world.devices[0].dir.0).unwrap();
    copy_dir(&copy.0, &world.devices[0].dir.0);
    world.open(0);
    world
}

/// A home with old files would give the same numbers twice. It first asks for what it has lost.
#[test]
fn a_home_with_old_files_gives_no_numbers_until_it_has_everything() {
    let mut world = home_with_old_files();
    world.link(0, 1);
    // The home knows only that there is more.
    let at = |world: &World| world.wire.iter().position(|letter| letter.to == 0);
    let first = at(&world).unwrap();
    let letter = world.wire.remove(first).unwrap();
    assert!(matches!(letter.message(), Message::Have(_)));
    world.deliver(&letter);
    let busy = world.submit(0, vec![insert(SPACE, 3, "x")]);
    assert_eq!(busy, Err(Answer::Busy));
    let (wish, me) = (Wish::RemoveMember { person: key_of(1) }, person(0));
    assert!(world.store(0).govern(SPACE, &wish, &me).is_err());
    // It remembers that, although nobody can tell it again.
    world.cut(0, 1);
    world.open_again(0);
    let busy = world.submit(0, vec![insert(SPACE, 3, "x")]);
    assert_eq!(busy, Err(Answer::Busy));
    world.link(0, 1);
    world.settle();
    assert_eq!(world.commit(0, vec![insert(SPACE, 3, "x")]), 3);
    world.settle();
    world.assert_equal();
}

/// The home with old files has gone on, and has fewer entries than the other device. Only that one can
/// see that the histories differ. The home must hear of it, also if it was not connected at that moment.
#[test]
fn a_home_hears_that_the_histories_differ() {
    for cut in [false, true] {
        let mut world = World::new(&[Role::Writer]);
        world.close(0);
        let copy = TempDir::new();
        copy_dir(&world.devices[0].dir.0, &copy.0);
        world.open(0);
        world.link(0, 1);
        world.commit(0, vec![insert(SPACE, 1, "first")]);
        world.commit(0, vec![insert(SPACE, 2, "second")]);
        world.settle();
        world.close(0);
        std::fs::remove_dir_all(&world.devices[0].dir.0).unwrap();
        copy_dir(&copy.0, &world.devices[0].dir.0);
        world.open(0);
        world.commit(0, vec![insert(SPACE, 3, "another first")]);
        world.link(0, 1);
        if cut {
            // Whatever the other device says now gets lost.
            while world.state(1, SPACE).stopped.is_none() {
                let to_1 = world.wire.iter().position(|letter| letter.to == 1);
                let letter = world.wire.remove(to_1.unwrap()).unwrap();
                world.deliver(&letter);
            }
            world.cut(0, 1);
            assert_eq!(world.state(0, SPACE).stopped, None);
            world.open_again(1);
            world.link(0, 1);
        }
        world.settle();
        for at in [0, 1] {
            let stopped = world.state(at, SPACE).stopped;
            assert_eq!(stopped, Some(Stop::HistoriesDiffer { number: 1 }), "{at}");
        }
    }
}

/// A full disk is a matter of this device. It stops no space, and what is missing comes later.
#[test]
fn a_problem_of_this_device_is_over_after_a_pause() {
    let mut world = World::new(&[Role::Writer]);
    world.add_space(OTHER, &[Role::Writer]);
    world.link(0, 1);
    world.settle();
    world.news(1);
    // Only the first space has no room.
    let calls = Arc::new(AtomicUsize::new(0));
    let full = Arc::new(AtomicBool::new(true));
    let (counted, is_full) = (Arc::clone(&calls), Arc::clone(&full));
    let hook = move |point| {
        if matches!(point, Point::Commit) && is_full.load(Ordering::Acquire) {
            counted.fetch_add(1, Ordering::AcqRel);
            return Err(Error::Full("the disk is full".into()));
        }
        Ok(())
    };
    world.store(1).set_write_hook(Some(Arc::new(hook)));
    world.commit(0, vec![insert(SPACE, 1, "x")]);
    world.play(Order::First, usize::MAX, |_| 0);
    assert_eq!(calls.load(Ordering::Acquire), 1);
    let failed = |news: &[SyncEvent]| {
        let failed = |event: &&SyncEvent| matches!(event, SyncEvent::Failed { space: SPACE, .. });
        news.iter().filter(failed).count()
    };
    assert_eq!(failed(&world.news(1)), 1);
    assert_eq!(world.state(1, SPACE).stopped, None);
    // The pauses become longer.
    for (pass, tries) in [(999, 1), (1, 2), (1_999, 2), (1, 3)] {
        world.pass(pass);
        world.play(Order::First, usize::MAX, |_| 0);
        assert_eq!(calls.load(Ordering::Acquire), tries);
    }
    // There is room again, first for another space.
    full.store(false, Ordering::Release);
    world.commit(0, vec![insert(OTHER, 1, "x")]);
    world.pass(50);
    world.play(Order::First, usize::MAX, |_| 0);
    assert_eq!(world.count(1, "frt_log"), 1);
    world.pass(4_000);
    world.settle();
    world.assert_equal();
}

/// Without waiting for the signature, every one of these decisions would come too late.
#[test]
fn an_app_that_writes_all_the_time_does_not_prevent_decisions() {
    let mut world = World::new(&[Role::Owner, Role::Writer]);
    world.settle();
    let app = world.devices[0].app();
    let is_done = AtomicBool::new(false);
    thread::scope(|scope| {
        let writes = scope.spawn(|| {
            let mut waiting = VecDeque::new();
            let mut number = 0;
            while !is_done.load(Ordering::Relaxed) {
                number += 1;
                let steps = vec![insert(SPACE, 1_000 + number, "x")];
                waiting.push_back(app.submit(9, number, ChangeBatch { steps }).unwrap());
                // So that there is always one that waits.
                if waiting.len() > 4 {
                    let answer = waiting.pop_front().unwrap().wait();
                    assert!(
                        matches!(answer, Ok(Submitted::Committed { .. })),
                        "{answer:?}"
                    );
                }
            }
            number
        });
        thread::sleep(Duration::from_millis(50));
        let decisions: Vec<_> = (0..20)
            .map(|n| {
                let role = if n % 2 == 0 {
                    Role::Reader
                } else {
                    Role::Writer
                };
                let wish = Wish::SetRole {
                    person: person(1).public(),
                    role,
                };
                let draft = world.store(0).draft(SPACE, wish).unwrap();
                // The way to the broker and back.
                thread::sleep(Duration::from_millis(5));
                world.store(0).decide(draft.clone(), draft.sign(&person(0)))
            })
            .collect();
        // First, or the other thread would go on after a failure.
        is_done.store(true, Ordering::Relaxed);
        assert!(writes.join().unwrap() > 20);
        for decision in decisions {
            assert!(
                matches!(decision, Ok(Decision::Saved { .. })),
                "{decision:?}"
            );
        }
    });
}

fn govern(world: &World, at: usize, wish: Wish) -> Decision {
    let decision = world.store(at).govern(SPACE, &wish, &person(at));
    decision.unwrap()
}

#[test]
fn roles_come_from_the_log() {
    let mut world = World::new(&[Role::Writer, Role::Reader]);
    world.link(0, 1);
    world.link(0, 2);
    world.commit(1, vec![insert(SPACE, 1, "Ana")]);
    world.settle();
    let denied = world.submit(2, vec![insert(SPACE, 2, "x")]);
    assert!(matches!(denied, Ok(Submitted::Rejected(_))), "{denied:?}");
    for at in 0..3 {
        world.news(at);
    }

    // Ana does not hear of it and goes on.
    world.cut(0, 1);
    world.commit(0, vec![insert(SPACE, 3, "Home")]);
    let role = |at, role| Wish::SetRole {
        person: key_of(at),
        role,
    };
    assert_eq!(
        govern(&world, 0, role(1, Role::Reader)),
        Decision::Saved { number: 2 }
    );
    assert_eq!(
        govern(&world, 0, role(2, Role::Writer)),
        Decision::Saved { number: 3 }
    );
    assert_eq!(world.commit(1, vec![insert(SPACE, 4, "late")]), 2);
    assert_eq!(world.commit(1, vec![rename(SPACE, 1, "late")]), 3);
    world.settle();
    let is_news = |news: Vec<SyncEvent>| {
        let mut news = news.into_iter();
        news.any(|event| matches!(event, SyncEvent::Members { space: SPACE, .. }))
    };
    assert!(is_news(world.news(0)) && is_news(world.news(2)) && !is_news(world.news(1)));
    assert_eq!(world.commit(2, vec![insert(SPACE, 2, "Bob")]), 1);

    world.link(0, 1);
    world.settle();
    world.assert_equal();
    let titles: Vec<_> = world.titles(1).into_iter().map(|(_, _, t)| t).collect();
    assert_eq!(titles, ["Ana", "Bob", "Home"]);
    // Ana learns which changes did not count.
    let state = world.state(1, SPACE);
    assert_eq!((state.confirmed_through, state.refused), (3, vec![2, 3]));
    assert!(is_news(world.news(1)));
    let denied = world.submit(1, vec![rename(SPACE, 1, "x")]);
    assert!(matches!(denied, Ok(Submitted::Rejected(_))), "{denied:?}");
    // Only an owner decides, and one has to stay.
    assert_eq!(govern(&world, 1, role(1, Role::Owner)), Decision::Refused);
    assert_eq!(govern(&world, 0, role(0, Role::Reader)), Decision::Refused);
    world.open_again(1);
    assert_eq!(world.state(1, SPACE).refused, [2, 3]);
}

/// If a change of an app takes the number, the person has to sign again.
#[test]
fn a_decision_waits_for_nobody() {
    let mut world = World::new(&[Role::Writer]);
    let wish = Wish::SetRole {
        person: key_of(1),
        role: Role::Reader,
    };
    let draft = world.store(0).draft(SPACE, wish.clone()).unwrap();
    let signed = draft.sign(&person(0));
    assert_eq!(world.commit(0, vec![insert(SPACE, 1, "faster")]), 1);
    let late = world.store(0).decide(draft, signed).unwrap();
    assert_eq!(late, Decision::Again);
    // A signature for something else, and one of somebody else.
    let draft = world.store(0).draft(SPACE, wish.clone()).unwrap();
    let owner = Wish::SetRole {
        person: key_of(1),
        role: Role::Owner,
    };
    let other = world.store(0).draft(SPACE, owner).unwrap().sign(&person(0));
    let wrong = [other, draft.sign(&person(1))];
    for signed in wrong {
        let refused = world.store(0).decide(draft.clone(), signed).unwrap();
        assert_eq!(refused, Decision::Refused);
    }
    assert_eq!(govern(&world, 0, wish), Decision::Saved { number: 2 });
    assert!(world.store(0).members(SPACE).unwrap().iter().any(|member| {
        member.person == key_of(1) && member.role == Role::Reader && member.devices.len() == 1
    }));
}

/// The key of the new epoch waits for whoever is away, and all of it survives a restart.
/// The home could still refuse it, and whoever was told that it was removed believes it forever.
#[test]
fn nobody_is_told_of_a_removal_before_the_home_has_confirmed_it() {
    let mut world = World::new(&[Role::Owner, Role::Writer]);
    world.link(0, 1);
    world.link(1, 2);
    world.settle();
    world.cut(0, 1);
    world.news(1);
    let wish = Wish::RemoveMember { person: key_of(2) };
    assert!(matches!(govern(&world, 1, wish), Decision::Saved { .. }));
    world.settle();
    let told = |world: &mut World| {
        let news = world.news(1).into_iter();
        let removed = news.filter_map(|event| match event {
            SyncEvent::Partners { removed, .. } => Some(removed),
            _ => None,
        });
        let all = removed.flatten().map(|removed| removed.device);
        all.collect::<Vec<_>>().contains(&world.device(2))
    };
    assert!(!told(&mut world));
    assert_eq!(world.state(2, SPACE).removed_by, None);
    world.link(0, 1);
    world.settle();
    assert!(told(&mut world));
}

#[test]
fn a_removed_device_learns_nothing_more() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        world.link(a, b);
    }
    world.commit(0, vec![insert(SPACE, 1, "before")]);
    world.settle();
    world.cut_all(1);
    world.cut_all(2);
    let wish = Wish::RemoveMember { person: key_of(2) };
    assert!(matches!(govern(&world, 0, wish), Decision::Saved { .. }));
    world.commit(0, vec![insert(SPACE, 2, "after")]);
    world.commit(1, vec![insert(SPACE, 3, "Ana, away")]);
    for at in 0..3 {
        world.open_again(at);
    }
    // First to somebody who does not know it yet, then to one who does.
    world.link(1, 2);
    world.settle();
    world.link(0, 1);
    world.settle();
    world.link(0, 2);
    world.settle();
    assert_eq!(world.titles(0).len(), 3);
    assert_eq!(world.titles(1), world.titles(0));
    // It was removed, so it has deleted everything.
    assert_eq!(world.titles(2), []);
    assert!(world.store(2).members(SPACE).is_none());
    let members = world.store(1).members(SPACE).unwrap();
    assert_eq!(members, world.store(0).members(SPACE).unwrap());
    assert!(members.iter().all(|member| member.person != key_of(2)));
    assert_eq!(world.state(1, SPACE).confirmed_through, 1);
}

#[test]
fn the_host_learns_what_is_new() {
    let mut world = World::new(&[Role::Writer]);
    world.open_again(0);
    world.open_again(1);
    let news = world.news(1);
    let [
        SyncEvent::Members {
            space: SPACE,
            name: None,
            members,
            invited_until: None,
            has_server: false,
            is_removed: false,
        },
        SyncEvent::Partners {
            space: SPACE,
            tags,
            contacts,
            removed,
            invited_until: None,
            host: None,
        },
    ] = &news[..]
    else {
        panic!("{news:?}");
    };
    assert_eq!(members.len(), 2);
    assert_eq!((tags.len(), contacts.len(), removed.len()), (1, 0, 0));
    let state = world.state(1, SPACE);
    assert_eq!(state.devices.len(), 1);
    assert_eq!(state.devices[0].device, world.device(0));
    assert!(!state.devices[0].connected && state.devices[0].last_contact_ms.is_none());

    world.pass(5_000);
    world.link(0, 1);
    let state = world.state(1, SPACE);
    assert!(state.devices[0].connected);
    assert_eq!(state.devices[0].last_contact_ms, Some(BEGIN_MS + 5_000));
    world.settle();
    world.news(1);
    let is_state = |event: &SyncEvent| matches!(event, SyncEvent::State { space: SPACE });
    world.commit(1, vec![insert(SPACE, 1, "x")]);
    let state = world.state(1, SPACE);
    assert_eq!((state.own_last, state.confirmed_through), (1, 0));
    assert!(world.news(1).iter().any(is_state));
    world.settle();
    let state = world.state(1, SPACE);
    assert_eq!((state.own_last, state.confirmed_through), (1, 1));
    assert!(world.news(1).iter().any(is_state));

    // How somebody can be reached goes to everybody.
    let key = ConnectionKey([9; 32]);
    let address = frt_sync::contact::Address::new([192, 168, 1, 7].into(), 4_000).unwrap();
    world.store(0).set_reachable(key, vec![address]);
    world.settle();
    let news = world.news(1);
    let contact = news.iter().find_map(|event| match event {
        SyncEvent::Partners { contacts, .. } => contacts.get(&world.device(0)),
        _ => None,
    });
    assert_eq!(contact.unwrap().addresses, [address]);
    // The same again is nothing new.
    world.store(0).set_reachable(key, vec![address]);
    assert_eq!(world.settle(), 0);
}

/// Whoever has the connections can answer for a store that has ended, and needs to know who else can
/// come.
#[test]
fn a_store_that_ends_leaves_what_others_ask_for() {
    let mut world = World::new(&[Role::Writer, Role::Writer]);
    let key = ConnectionKey([9; 32]);
    for at in 0..3 {
        world.store(at).set_reachable(key, vec![]);
    }
    world.link(0, 1);
    world.link(0, 2);
    world.settle();
    world.news(0);
    let haves = world.store(0).last_haves().unwrap();
    let Message::Have(before) = &haves[&SPACE].message else {
        panic!("{haves:?}");
    };
    haves[&SPACE].verify().unwrap();
    world.commit(0, vec![insert(SPACE, 1, "x")]);
    // The others hear of it at once, and only then does the pause begin.
    world.wait(0);
    // Nobody has heard of this one yet, so the last word has to wait.
    world.commit(0, vec![insert(SPACE, 2, "y")]);
    assert!(world.store(0).last_haves().unwrap().is_empty());
    world.store(0).hurry();
    world.wait(0);
    // Now they have heard of it, but nobody has said yet that it is there.
    assert!(world.store(0).last_haves().unwrap().is_empty());
    world.settle();
    let haves = world.store(0).last_haves().unwrap();
    let Message::Have(after) = &haves[&SPACE].message else {
        panic!("{haves:?}");
    };
    assert_eq!(after.log_number, before.log_number + 2);
    world.assert_equal();

    // Somebody else has the connections now.
    world.news(0);
    world.store(0).connect_anew();
    let news = world.news(0);
    let told = |event: &SyncEvent| matches!(event, SyncEvent::Partners { space: SPACE, .. });
    assert!(news.iter().any(told), "{news:?}");
    assert!((world.state(0, SPACE).devices.iter()).all(|device| !device.connected));
    world.link(0, 1);

    // Who was removed can still be told, and whom to expect with an invitation is known.
    let wish = Wish::RemoveMember { person: key_of(2) };
    assert!(matches!(govern(&world, 0, wish), Decision::Saved { .. }));
    let last = world.news(0).into_iter().rfind(told).unwrap();
    let SyncEvent::Partners {
        removed, contacts, ..
    } = last
    else {
        unreachable!()
    };
    assert_eq!(contacts.len(), 2);
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].device, world.device(2));
    assert_eq!(removed[0].connection, Some(key));
    removed[0].notice.verify().unwrap();
    let new = invitation(Role::Writer);
    let expires = new.expires;
    world.store(0).invite(SPACE, new).unwrap();
    let news = world.news(0);
    assert!(news.iter().any(|event| matches!(event,
        SyncEvent::Partners { invited_until: Some(until), .. } if *until == expires)));
    assert!(news.iter().any(|event| matches!(event,
        SyncEvent::Members { invited_until: Some(until), .. } if *until == expires)));
}

/// An app finds its change in the state by this number, also if it has to ask again.
#[test]
fn a_repeated_batch_gets_the_same_number() {
    let mut world = World::new(&[Role::Writer]);
    let batch = |id| ChangeBatch {
        steps: vec![insert(SPACE, id, "x")],
    };
    let submit = |world: &World, number| {
        let answer = world.devices[1].app().submit(9, number, batch(number));
        match answer.unwrap().wait() {
            Ok(Submitted::Committed { change, .. }) => change,
            other => panic!("{other:?}"),
        }
    };
    let mut changes = BTreeMap::new();
    // The numbers of an app may come in any order.
    for number in [5, 6, 9, 7, 60, 2, 30] {
        let change = submit(&world, number);
        assert_eq!(change, Some(changes.len() as u64 + 1));
        changes.insert(number, change);
    }
    world.open_again(1);
    for (number, change) in changes {
        assert_eq!(submit(&world, number), change, "{number}");
    }
    assert_eq!(world.state(1, SPACE).own_last, 7);
    // Without anything to do, there is no change.
    let empty = world.submit(1, vec![]);
    let nothing = matches!(
        empty,
        Ok(Submitted::Rejected(_) | Submitted::Committed { change: None, .. })
    );
    assert!(nothing, "{empty:?}");
}

#[test]
fn strange_messages_reach_no_space() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    let letter = world.wire.pop_front().unwrap();
    let to = world.store(letter.to);
    assert_eq!(to.deliver(&[]), Delivered::Refused);
    assert_eq!(to.deliver(&letter.bytes[..40]), Delivered::Refused);
    let Message::Have(mut have) = letter.message() else {
        panic!("not the first message");
    };
    have.space_tag.0[0] ^= 1;
    let secret = DeviceSecret::from_seed([1; 32]);
    let other = WireMessage::sign(&secret, Message::Have(have)).encode();
    assert_eq!(to.deliver(&other), Delivered::Refused);
    // A changed signature is noticed later.
    let mut changed = letter.bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    to.deliver(&changed);
    world.settle();
    world.commit(1, vec![insert(SPACE, 1, "x")]);
    world.settle();
    world.assert_equal();
}

/// A device that has no space yet. Joining through its open store comes later, so it uses the
/// database alone.
struct Joiner {
    at: usize,
    secret: DeviceSecret,
}

impl Joiner {
    fn new(world: &mut World) -> Self {
        let at = world.add_folder();
        let secret = DeviceSecret::from_seed([at as u8 + 1; 32]);
        Self { at, secret }
    }

    fn cert(&self) -> DeviceCert {
        DeviceCert::for_device(&person(self.at), &self.secret)
    }

    /// Fetch the space from `donor`, which goes on working. `between` runs after each part.
    fn copy(
        &self,
        world: &mut World,
        donor: usize,
        response: frt_sync::message::JoinResponse,
        mut between: impl FnMut(&mut World),
    ) {
        let folder = world.devices[self.at].dir.0.clone();
        let db = Arc::new(Database::open(&folder, DbConfig::default()).unwrap());
        let tables = schema().tables().clone();
        let store = FdbStore::open(db, tables).unwrap();
        let mut receiver = SnapshotReceiver::open(&store, &folder, &self.secret, response).unwrap();
        while !receiver.is_complete() {
            let request = Message::SnapshotRequest(receiver.request());
            let bytes = WireMessage::sign(&self.secret, request).encode();
            assert_eq!(world.store(donor).deliver(&bytes), Delivered::Taken);
            world.wait(donor);
            let events = std::mem::take(&mut *world.devices[donor].events.lock().unwrap());
            let me = self.secret.public();
            let mut parts = 0;
            for event in events {
                match event {
                    SyncEvent::Message { out, .. } if out.to == me => {
                        let Message::SnapshotPart(part) = out.message.message else {
                            panic!("{out:?}");
                        };
                        receiver.take(&part).unwrap();
                        parts += 1;
                    }
                    other => world.devices[donor].news.push(other),
                }
            }
            assert_eq!(parts, 1);
            between(world);
        }
        receiver.finish(&store, None).unwrap();
        world.joined.insert(self.at);
    }
}

fn invitation(role: Role) -> NewInvitation {
    NewInvitation {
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
        connection: ConnectionKey([3; 32]),
        addresses: Vec::new(),
    }
}

#[test]
fn somebody_joins_while_the_donor_goes_on() {
    let mut world = World::empty(1);
    // A real space with a random key.
    world.store(0).create_space(SPACE).unwrap();
    assert!(world.store(0).create_space(SPACE).is_err());
    for id in 0..200 {
        world.commit(0, vec![note(SPACE, id, format!("{id} ").repeat(5_000))]);
    }
    let joiner = Joiner::new(&mut world);
    let invited = world
        .store(0)
        .invite(SPACE, invitation(Role::Writer))
        .unwrap();
    let request = JoinRequest::create(&invited, &joiner.secret, joiner.cert()).unwrap();
    let admit = |world: &World, request: &JoinRequest| {
        let response = world.store(0).admit(request, &person(0));
        response.unwrap().unwrap()
    };
    // Answers get lost, so the same device may ask again.
    assert!(admit(&world, &request).accepted());
    let response = admit(&world, &request);
    assert!(response.accepted());
    // Nobody else can use it.
    let other = DeviceSecret::from_seed([77; 32]);
    let cert = DeviceCert::for_device(&person(76), &other);
    let second = JoinRequest::create(&invited, &other, cert).unwrap();
    assert_eq!(admit(&world, &second).status, JoinStatus::Refused);

    let mut id = 1_000;
    joiner.copy(&mut world, 0, response, |world| {
        id += 1;
        world.commit(0, vec![insert(SPACE, id, "meanwhile")]);
    });
    assert!(id > 1_001, "a single part");
    let at = joiner.at;
    world.open(at);
    assert_eq!(world.store(at).unfinished_joins(), []);
    world.link(0, at);
    world.settle();
    world.commit(at, vec![insert(SPACE, 1, "Hello")]);
    world.settle();
    world.assert_equal();
    let removed = Wish::RemoveDevice {
        person: key_of(at),
        device: world.device(at),
    };
    assert!(matches!(govern(&world, 0, removed), Decision::Saved { .. }));
    world.settle();
    assert!(world.store(at).members(SPACE).is_none());
}

/// The entry counts only once the home has confirmed it.
#[test]
fn an_owner_that_is_not_the_home_waits_for_it() {
    let mut world = World::new(&[Role::Owner]);
    let joiner = Joiner::new(&mut world);
    let invited = world
        .store(1)
        .invite(SPACE, invitation(Role::Reader))
        .unwrap();
    let request = JoinRequest::create(&invited, &joiner.secret, joiner.cert()).unwrap();
    let ask = |world: &World| {
        let response = world.store(1).admit(&request, &person(1));
        response.unwrap().unwrap()
    };
    for _ in 0..2 {
        assert_eq!(ask(&world).status, JoinStatus::WaitingForHome);
    }
    world.link(0, 1);
    world.settle();
    let response = ask(&world);
    assert!(response.accepted());
    joiner.copy(&mut world, 1, response, |_| {});
    world.open(joiner.at);
    world.link(joiner.at, 1);
    world.settle();
    world.assert_equal();
    // An expired invitation is as good as none.
    let late = world
        .store(1)
        .invite(SPACE, invitation(Role::Reader))
        .unwrap();
    let other = Joiner {
        at: 5,
        secret: DeviceSecret::from_seed([6; 32]),
    };
    let request = JoinRequest::create(&late, &other.secret, other.cert()).unwrap();
    world.pass(3_600_000);
    let refused = world.store(1).admit(&request, &person(1)).unwrap().unwrap();
    assert_eq!(refused.status, JoinStatus::Refused);
    // Readers invite nobody.
    assert!(
        world
            .store(joiner.at)
            .invite(SPACE, invitation(Role::Reader))
            .is_err()
    );
}

/// Two owners remove each other's friend at the same time. Whoever is second learns that the
/// decision did not count, or both count.
#[test]
fn a_refused_decision_is_visible() {
    let mut world = World::new(&[Role::Owner, Role::Writer]);
    let make_reader = |role| Wish::SetRole {
        person: key_of(2),
        role,
    };
    // The home takes away the rights of the other owner, who does not know.
    let demote = Wish::SetRole {
        person: key_of(1),
        role: Role::Writer,
    };
    assert_eq!(govern(&world, 0, demote), Decision::Saved { number: 1 });
    assert_eq!(
        govern(&world, 1, make_reader(Role::Reader)),
        Decision::Saved { number: 1 }
    );
    world.link(0, 1);
    world.link(0, 2);
    world.settle();
    world.assert_equal();
    let state = world.state(1, SPACE);
    assert_eq!((state.confirmed_through, state.refused), (1, vec![1]));
    let members = world.store(1).members(SPACE).unwrap();
    assert!(members.iter().all(|member| member.role != Role::Reader));
}

/// With the real clock, nobody has to call the store.
#[test]
fn the_store_wakes_up_by_itself() {
    use frt_store::store::Settings;
    use frt_store::sync::Clock;
    use std::sync::mpsc;
    use std::time::Duration;

    let dirs = [TempDir::new(), TempDir::new()];
    let (sender, letters) = mpsc::channel();
    let sender = Mutex::new(sender);
    let open = |at: usize, on_sync| {
        let settings = Settings {
            clock: Clock::System,
            on_sync,
            ..settings()
        };
        frt_store::store::Store::open_unsynced(&dirs[at].0, schema(), identity(at), settings)
            .unwrap()
    };
    let store = open(
        0,
        Some(Arc::new(move |event| {
            if let SyncEvent::Message { out, .. } = event {
                let _ = sender.lock().unwrap().send(out);
            }
        })),
    );
    let new = frt_store::own::TestSpace::at(&identity(0), &identity(1));
    store.create_test_space(SPACE, new).unwrap();
    store
        .pretend_role(SPACE, key_of(1), Some(Role::Writer))
        .unwrap();
    let app = store.install(APP, &everything(), &[]).unwrap();
    store.reached(identity(1).device());
    let next = || letters.recv_timeout(Duration::from_secs(20)).unwrap();
    next();
    for id in 1..=2 {
        let steps = vec![insert(SPACE, id, "x")];
        app.submit(1, id, ChangeBatch { steps })
            .unwrap()
            .wait()
            .unwrap();
        next();
    }
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// What a store calls its members, in the order of the devices.
fn names(world: &World, at: usize) -> Vec<Option<String>> {
    let members = world.store(at).members(SPACE).unwrap();
    let of = |key| members.iter().find(|member| member.person == key).unwrap();
    let all = (0..members.len()).map(|at| of(key_of(at)).name.as_ref().map(Name::to_string));
    all.collect()
}

/// The home is off when Ana renames herself, and hears of it from somebody else.
#[test]
fn a_new_name_reaches_everybody_and_survives_a_restart() {
    let mut world = World::new(&[Role::Writer, Role::Reader]);
    let card = |at: usize, text: &str, number| PersonCard::sign(&person(at), name(text), number);
    world.store(1).set_card(card(1, "Ana", 1)).unwrap();
    world.link(0, 1);
    world.link(0, 2);
    world.settle();
    let ana = |text: &str| vec![None, Some(text.to_string()), None];
    for at in 0..3 {
        assert_eq!(names(&world, at), ana("Ana"));
    }
    world.cut_all(0);
    world.news(1);
    world.store(1).set_card(card(1, "Anna", 2)).unwrap();
    // An older one, and one of somebody else.
    world.store(1).set_card(card(1, "Ana", 1)).unwrap();
    assert!(world.store(1).set_card(card(2, "Fool", 9)).is_err());
    let fool = PersonCard {
        name: name("Fool"),
        ..card(1, "Anna", 9)
    };
    assert!(world.store(1).set_card(fool).is_err());
    world.settle();
    assert_eq!(names(&world, 1), ana("Anna"));
    let news = world.news(1);
    assert!(
        news.iter()
            .any(|event| matches!(event, SyncEvent::Members { .. }))
    );

    world
        .clock
        .fetch_add(7 * 24 * 3_600 * 1_000, Ordering::AcqRel);
    world.link(1, 2);
    world.settle();
    world.cut(1, 2);
    world.link(0, 2);
    world.settle();
    for at in 0..3 {
        world.open_again(at);
        assert_eq!(names(&world, at), ana("Anna"), "device {at}");
    }

    // A space that begins later has the name from the start.
    world.store(1).set_card(card(1, "Anna", 2)).unwrap();
    world.store(1).create_space(OTHER).unwrap();
    let members = world.store(1).members(OTHER).unwrap();
    assert_eq!(members[0].name, Some(name("Anna")));
}

#[test]
fn the_owner_names_the_space() {
    let mut world = World::new(&[Role::Writer]);
    world.link(0, 1);
    world.settle();
    world.news(1);
    let wish = || Wish::SetSpaceName {
        name: name("Kitchen"),
    };
    assert_eq!(govern(&world, 1, wish()), Decision::Refused);
    assert!(matches!(govern(&world, 0, wish()), Decision::Saved { .. }));
    world.settle();
    let news = world.news(1);
    assert!(news.iter().any(|event| matches!(event,
        SyncEvent::Members { name: Some(new), .. } if *new == name("Kitchen"))));
    for at in 0..2 {
        world.open_again(at);
        assert_eq!(world.state(at, SPACE).name, Some(name("Kitchen")));
    }
}
