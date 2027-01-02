//! Tests with several devices, as an app has them.

mod app;

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::time::Duration;

use app::*;
use frt_app::{CommandError, StoreError};
use frt_test::{Device, OtherApp, Reason, Role, Test};

fn task(device: &Device, id: u64) -> TaskId {
    let space = device.space;
    TaskId { space, id }
}

fn create(device: &Device, id: u64, title: &str) {
    let id = task(device, id);
    let title = title.into();
    device.run(CreateTask { id, title }).unwrap();
}

fn titles(device: &Device) -> Vec<String> {
    let space = device.space;
    device
        .read(Titles { space }, |row| row.title().to_owned())
        .unwrap()
}

fn owner(device: &Device, id: u64) -> Option<u64> {
    let tasks = device.table(AllTasks {
        space: device.space,
    });
    let tasks = tasks.unwrap();
    let mut rows = tasks.rows(0..tasks.len());
    rows.find(|(_, row)| row.id() == id).unwrap().1.owner()
}

/// The message of a test that fails.
fn failure(run: impl FnOnce()) -> String {
    let caught = catch_unwind(AssertUnwindSafe(run)).expect_err("this must fail");
    match caught.downcast::<String>() {
        Ok(text) => *text,
        Err(other) => (*other.downcast::<&str>().expect("a text")).to_owned(),
    }
}

/// The example of the plan.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn two_people_claim_the_same_task(t: &mut Test) -> frt_app::Result<()> {
    let (ana, bob) = t.two_devices("Project X");
    let id = task(&ana, 1);
    ana.run(CreateTask {
        id,
        title: "Paint".into(),
    })?;
    t.settle();
    t.disconnect(&bob);
    ana.run(ClaimTask { id, me: ana.id })?;
    bob.run(ClaimTask { id, me: bob.id })?;
    assert_eq!(owner(&bob, 1), Some(bob.id));
    t.connect(&bob);

    let conflicts = t.conflicts(&bob);
    assert_eq!(conflicts.len(), 1);
    let conflict = &conflicts[0];
    let column = "owner".into();
    assert_eq!(conflict.reason, Reason::Changed { column });
    assert_eq!(conflict.table.as_deref(), Some("tasks"));
    assert_eq!(conflict.command::<ClaimTask>().unwrap().me, bob.id);
    assert!(conflict.command::<CreateTask>().is_none());
    let text = conflict.to_string();
    assert!(text.contains("claim_task(id: "), "{text}");
    assert!(text.contains("'owner' in 'tasks' has changed"), "{text}");
    assert!(t.conflicts(&ana).is_empty());
    t.same_everywhere();
    assert_eq!(owner(&bob, 1), Some(ana.id));
    Ok(())
}

#[frt_test::test(schema = "tests/app/schema.sql", home = bob)]
fn the_other_device_can_be_the_home(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    t.settle();
    t.disconnect(&bob);
    let id = task(&ana, 1);
    ana.run(ClaimTask { id, me: ana.id }).unwrap();
    bob.run(ClaimTask { id, me: bob.id }).unwrap();
    t.connect(&bob);
    assert_eq!(t.conflicts(&ana).len(), 1);
    assert_eq!(t.conflicts(&bob).len(), 0);
    assert_eq!(owner(&ana, 1), Some(bob.id));
}

#[test]
fn without_settling_others_see_the_older_state() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    assert_eq!(titles(&ana), ["Paint"]);
    assert!(titles(&bob).is_empty());
    t.settle();
    assert_eq!(titles(&bob), ["Paint"]);
}

#[test]
fn every_reason_has_words() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    t.settle();
    t.disconnect(&bob);

    ana.run(DeleteTask { id: task(&ana, 1) }).unwrap();
    bob.run(ClaimTask {
        id: task(&bob, 1),
        me: 2,
    })
    .unwrap();
    create(&ana, 2, "Sand");
    create(&bob, 2, "Wash");
    for device in [&ana, &bob] {
        let (space, person) = (device.space, device.id);
        let name = "Kim".into();
        device
            .run(TakeName {
                space,
                person,
                name,
            })
            .unwrap();
    }
    t.connect(&bob);
    let conflicts = t.conflicts(&bob);
    let reasons: Vec<_> = conflicts.iter().map(|found| found.reason.clone()).collect();
    let columns = vec!["space".into(), "name".into()];
    let expected = [Reason::Missing, Reason::Exists, Reason::Taken { columns }];
    assert_eq!(reasons, expected);
    assert!(conflicts[2].to_string().contains("the same space, name"));
    assert_eq!(titles(&bob), ["Sand"]);
}

/// A change that only waits is no conflict.
#[test]
fn a_waiting_change_is_no_conflict() {
    let mut t = Test::new(SCHEMA);
    let (_, bob) = t.two_devices("Project X");
    t.disconnect(&bob);
    create(&bob, 1, "Paint");
    assert!(t.conflicts(&bob).is_empty());
    let state = t.state(&bob);
    assert_eq!((state.own_last, state.confirmed_through), (1, 0));
    t.connect(&bob);
    let state = t.state(&bob);
    assert_eq!((state.own_last, state.confirmed_through), (1, 1));
}

/// Three people with real invitations, and one of them can only read.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn a_reader_sees_everything_and_changes_nothing(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    t.settle();
    let cem = t.invite(ana.space, "Cem", Role::Reader);
    // It has a copy already.
    assert_eq!(titles(&cem), ["Paint"]);
    create(&bob, 2, "Sand");
    t.settle();
    assert_eq!(titles(&cem), ["Paint", "Sand"]);
    let id = task(&cem, 3);
    let title = "Wash".into();
    cem.run(CreateTask { id, title }).unwrap_err();

    t.set_role(ana.space, &cem, Role::Writer);
    t.settle();
    create(&cem, 3, "Wash");
    t.settle();
    assert_eq!(titles(&bob), ["Paint", "Sand", "Wash"]);
}

/// The home makes one copy at a time, so the first one must be finished.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn several_people_join_one_after_another(t: &mut Test) {
    let (ana, _) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    for person in ["Cem", "Dana", "Eva"] {
        let joined = t.invite(ana.space, person, Role::Writer);
        assert_eq!(titles(&joined), ["Paint"]);
    }
}

/// Somebody writes without a connection, and may not do that anymore meanwhile.
#[test]
fn a_late_change_of_a_former_writer_is_a_conflict() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    t.settle();
    t.disconnect(&cem);
    create(&cem, 1, "Paint");
    t.set_role(ana.space, &cem, Role::Reader);
    t.connect(&cem);
    let conflicts = t.conflicts(&cem);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].reason, Reason::NotAllowed);
    t.same_everywhere();
    assert!(titles(&bob).is_empty());
}

/// A removed person has no rows anymore, so the end of the test does not compare them.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn a_removed_person_gets_nothing_more(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    create(&ana, 1, "Paint");
    t.settle();
    t.remove(ana.space, &cem);
    create(&ana, 2, "Sand");
    t.settle();
    assert_eq!(titles(&bob), ["Paint", "Sand"]);
    assert!(titles(&cem).is_empty());
}

/// Until it hears of it, it has what it had, and can also write.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn a_removed_person_without_a_connection_deletes_everything_later(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    create(&ana, 1, "Paint");
    t.settle();
    t.disconnect(&cem);
    t.remove(ana.space, &cem);
    create(&cem, 2, "Sand");
    t.settle();
    assert_eq!(titles(&cem), ["Paint", "Sand"]);
    t.connect(&cem);
    t.settle();
    assert!(titles(&cem).is_empty());
    assert_eq!(titles(&ana), ["Paint"]);
    assert_eq!(titles(&bob), ["Paint"]);
}

#[frt_test::test(schema = "tests/app/schema.sql")]
fn a_store_keeps_its_rows_when_it_stops(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&bob, 1, "Paint");
    t.stop(&bob);
    assert!(!bob.is_running());
    create(&ana, 2, "Sand");
    t.settle();
    t.start(&bob);
    assert_eq!(titles(&bob), ["Paint"]);
    t.settle();
    assert_eq!(titles(&bob), ["Paint", "Sand"]);
    assert_eq!(titles(&ana), ["Paint", "Sand"]);
    // The end of the test starts it.
    t.stop(&bob);
}

#[test]
fn time_passes_only_when_the_test_says_so() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    let begin = ana.now();
    create(&ana, 1, "Paint");
    assert_eq!(ana.now(), begin);
    t.wait(Duration::from_secs(5));
    assert_eq!(ana.now().0 - begin.0, 5_000_000);
    assert_eq!(bob.now(), ana.now());
    // Messages arrive meanwhile.
    assert_eq!(titles(&bob), ["Paint"]);
    // The stores have the same clock. Each has just heard from the other.
    create(&ana, 2, "Sand");
    for device in [&ana, &bob] {
        let state = t.state(device);
        let now = device.now().0 / 1_000;
        let contact = state.devices[0].last_contact_ms.unwrap();
        let since = begin.0 / 1_000 + 5_000;
        let is_right = (since..=now).contains(&(contact as i64));
        assert!(is_right, "a contact at {contact}, but it is {now}");
    }
}

#[test]
fn a_rule_is_checked_after_every_message() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    let checked = Rc::new(Cell::new(0));
    let (count, bobs) = (Rc::clone(&checked), bob.clone());
    t.always(move || {
        count.set(count.get() + 1);
        assert!(titles(&bobs).len() < 2, "too many tasks");
    });
    create(&ana, 1, "Paint");
    t.settle();
    assert!(checked.get() > 0);
    create(&ana, 2, "Sand");
    let text = failure(|| t.settle());
    assert_eq!(text, "too many tasks");
}

#[test]
fn a_rule_cannot_change_anything() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    let bobs = bob.clone();
    t.always(move || create(&bobs, 9, "Rule"));
    create(&ana, 1, "Paint");
    let text = failure(|| t.settle());
    assert!(text.contains("can only read rows"), "{text}");
}

struct Reports;

impl OtherApp for Reports {
    const NAME: &str = "Reports";
    const NEEDS: &str = "read tasks(space, id, title)";
}

struct Everything;

impl OtherApp for Everything {
    const NAME: &str = "Everything";
    const NEEDS: &str = "
        read tasks(space, id, title, done, owner, points)
        update tasks(owner)
    ";
}

/// Each app has only its own rights, also after a restart.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn another_app_has_only_its_rights(t: &mut Test) {
    let (ana, _) = t.two_devices("Project X");
    let reports = t.app::<Reports>(&ana);
    let other = t.app::<Everything>(&ana);
    create(&ana, 1, "Paint");
    for restarted in [false, true] {
        if restarted {
            t.stop(&ana);
            t.start(&ana);
        }
        assert_eq!(titles(&reports), ["Paint"]);
        let denied = CommandError::Store(StoreError::Denied);
        let space = ana.space;
        assert_eq!(reports.table(AllTasks { space }).err(), Some(denied));
        reports.table(AllNames { space }).unwrap_err();
        let id = task(&ana, 1);
        reports.run(DeleteTask { id }).unwrap_err();
        other.run(DeleteTask { id }).unwrap_err();
        assert_eq!(other.table(AllTasks { space }).unwrap().len(), 1);
    }
    let id = task(&ana, 1);
    other.run(ClaimTask { id, me: 7 }).unwrap();
    assert_eq!(owner(&ana, 1), Some(7));
}

#[test]
fn wrong_needs_have_a_reason() {
    struct Wrong;
    impl OtherApp for Wrong {
        const NAME: &str = "Wrong";
        const NEEDS: &str = "read tasks(space, id, colour)";
    }
    let mut t = Test::new(SCHEMA);
    let ana = t.device("Ana");
    let text = failure(|| drop(t.app::<Wrong>(&ana)));
    assert!(text.contains("Wrong") && text.contains("colour"), "{text}");
}

#[test]
fn everybody_must_be_connected_to_have_the_same_rows() {
    let mut t = Test::new(SCHEMA);
    let (_, bob) = t.two_devices("Project X");
    t.disconnect(&bob);
    let text = failure(|| t.same_everywhere());
    assert!(text.contains("Bob is not connected with Ana"), "{text}");
    t.connect(&bob);
    t.same_everywhere();
}

#[frt_test::test(schema = "tests/app/schema.sql")]
fn a_test_may_end_different(t: &mut Test) {
    let (_, bob) = t.two_devices("Project X");
    t.may_end_different();
    t.disconnect(&bob);
    create(&bob, 1, "Paint");
}

#[test]
fn mistakes_in_a_test_are_named() {
    let mut t = Test::new(SCHEMA);
    let (ana, bob) = t.two_devices("Project X");
    let text = failure(|| drop(t.device("Bob")));
    assert_eq!(text, "Bob has a device already");
    let text = failure(|| t.start(&bob));
    assert!(text.contains("running already"), "{text}");
    t.stop(&bob);
    let text = failure(|| create(&bob, 1, "Paint"));
    assert!(text.contains("the store of Bob is stopped"), "{text}");
    let text = failure(|| drop(t.invite(ana.space, "Bob", Role::Reader)));
    assert!(text.contains("is or was in \"Project X\""), "{text}");
}

#[frt_test::test(schema = "tests/app/schema.sql")]
#[should_panic(expected = "somebody else has it already")]
fn an_error_of_the_test_fails(t: &mut Test) -> frt_app::Result<()> {
    let ana = t.device("Ana");
    create(&ana, 1, "Paint");
    let id = task(&ana, 1);
    ana.run(ClaimTask { id, me: 1 })?;
    ana.run(ClaimTask { id, me: 1 })?;
    Ok(())
}

/// A person in several spaces, with one device.
#[frt_test::test(schema = "tests/app/schema.sql")]
fn spaces_have_nothing_to_do_with_each_other(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let (other, _) = t.two_devices("Project Y");
    let cem = t.device("Cem");
    assert!(ana.space != other.space && cem.space != ana.space);
    create(&ana, 1, "Paint");
    create(&other, 1, "Sand");
    create(&cem, 1, "Wash");
    let ours = t.invite(ana.space, "Cem", Role::Writer);
    t.settle();
    assert_eq!(titles(&bob), ["Paint"]);
    assert_eq!(titles(&ours), ["Paint"]);
    assert_eq!(titles(&cem), ["Wash"]);
}

/// Each test has its own folders, clocks and queues.
#[test]
fn a_hundred_tests_do_not_disturb_each_other() {
    let test = |number: u64| {
        let mut t = Test::new(SCHEMA);
        let (ana, bob) = t.two_devices("Project X");
        create(&ana, number, &number.to_string());
        t.settle();
        t.disconnect(&bob);
        let id = task(&ana, number);
        ana.run(ClaimTask { id, me: ana.id }).unwrap();
        bob.run(ClaimTask { id, me: bob.id }).unwrap();
        t.connect(&bob);
        assert_eq!(t.conflicts(&bob).len(), 1);
        t.same_everywhere();
        assert_eq!(titles(&bob), [number.to_string()]);
        ana.now()
    };
    let times: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..100)
            .map(|number| scope.spawn(move || test(number)))
            .collect();
        threads.into_iter().map(|run| run.join().unwrap()).collect()
    });
    // The same happens in all of them.
    assert!(times.iter().all(|time| *time == times[0]));
}
