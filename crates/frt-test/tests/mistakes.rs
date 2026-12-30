//! Ten small apps, each with one typical mistake. All of them work in the simple run, so only the
//! disturbances find it. The same apps without the mistake never fail.

mod app;

use std::time::{Duration, Instant};

use app::*;
use frt_test::private::{Database, Failure, Outcome, Setup, find};
use frt_test::{Device, Role, Test};

fn setup(name: &'static str) -> Setup {
    Setup {
        name,
        database: Database {
            name: "",
            path: SCHEMA.path,
            text: SCHEMA.text,
        },
        home: None,
        runs: None,
    }
}

fn task(device: &Device, id: u64) -> TaskId {
    let space = device.space;
    TaskId { space, id }
}

fn create(device: &Device, id: u64, title: &str) {
    let id = task(device, id);
    let title = title.into();
    device.run(CreateTask { id, title }).unwrap();
}

/// A task as a screen shows it.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    id: u64,
    title: String,
    owner: Option<u64>,
    points: i64,
}

fn tasks(device: &Device) -> Vec<Shown> {
    let space = device.space;
    let table = device.table(AllTasks { space }).unwrap();
    let rows = table.rows(0..table.len());
    rows.map(|(_, row)| Shown {
        id: row.id(),
        title: row.title().into(),
        owner: row.owner(),
        points: row.points(),
    })
    .collect()
}

fn shown(device: &Device, id: u64) -> Option<Shown> {
    tasks(device).into_iter().find(|task| task.id == id)
}

const SHORT: Duration = Duration::from_millis(200);
const LONG: Duration = Duration::from_secs(2);

/// Looks at the screen, and then writes without a condition.
fn reads_without_checking(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    let id = task(&ana, 1);
    ana.run(ClaimTask { id, me: ana.id }).unwrap();
    if shown(&bob, 1).is_some_and(|task| task.owner.is_none()) {
        bob.run(SetOwner { id, who: bob.id }).unwrap();
    }
    t.settle();
    assert_eq!(shown(&ana, 1).unwrap().owner, Some(ana.id));
}

/// Two people can add at the same time. `add` would be right.
fn counts_by_reading_and_writing(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    let mut votes = 0;
    for device in [&ana, &bob] {
        if let Some(seen) = shown(device, 1) {
            let points = seen.points + 1;
            let id = task(device, 1);
            device.run(SetPoints { id, points }).unwrap();
            votes += 1;
        }
    }
    t.settle();
    assert_eq!(shown(&ana, 1).unwrap().points, votes);
}

/// Bob was first in time, but that says nothing about who is first at the home.
fn expects_the_order_of_messages(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    create(&ana, 1, "Paint");
    t.settle();
    let id = task(&ana, 1);
    for (device, title) in [(&bob, "Sand"), (&cem, "Wash")] {
        let title = title.into();
        device.run(SetTitle { id, title }).unwrap();
        t.wait(SHORT);
    }
    t.settle();
    assert_eq!(shown(&ana, 1).unwrap().title, "Wash");
}

/// Tells the user that the task is theirs, as soon as it is saved on this device.
fn takes_its_own_change_for_confirmed(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    t.settle();
    let id = task(&ana, 1);
    let mut told = Vec::new();
    for device in [&bob, &ana] {
        if device.run(ClaimTask { id, me: device.id }).is_ok() {
            told.push(device.id);
        }
        t.wait(SHORT);
    }
    assert_eq!(told.len(), 1, "two people believe that it is theirs");
}

/// The newest note is the one with the highest time, but whose clock was it?
fn trusts_the_clocks(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let space = ana.space;
    for (device, id) in [(&ana, 1), (&bob, 2)] {
        let at = device.now();
        device.run(AddNote { space, id, at }).unwrap();
        t.settle();
        t.wait(LONG);
    }
    let newest = ana.read(NewestNote { space }, |note| note.id()).unwrap();
    assert_eq!(newest, [2]);
}

/// After some time, everybody must have it.
fn waits_instead_of_asking(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    t.wait(LONG);
    let id = task(&bob, 1);
    bob.run(ClaimTask { id, me: bob.id }).unwrap();
}

/// Without an answer, the request comes again, with a new number.
fn asks_again_too_early(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&bob, 1, "Please paint");
    t.wait(LONG);
    for seen in tasks(&ana) {
        let id = task(&ana, seen.id);
        ana.run(ClaimTask { id, me: ana.id }).unwrap();
    }
    t.wait(LONG);
    if shown(&bob, 1).unwrap().owner.is_none() {
        create(&bob, 2, "Please paint");
    }
    t.settle();
    assert_eq!(tasks(&ana).len(), 1, "it is painted twice");
}

/// Deletes a person who seems to have no tasks.
fn deletes_what_others_still_use(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let (space, person) = (ana.space, 7);
    let name = "Kim".into();
    ana.run(TakeName {
        space,
        person,
        name,
    })
    .unwrap();
    create(&ana, 1, "Paint");
    t.settle();
    let id = task(&bob, 1);
    bob.run(SetOwner { id, who: person }).unwrap();
    t.wait(SHORT);
    if tasks(&ana).iter().all(|task| task.owner != Some(person)) {
        ana.run(DropName { space, person }).unwrap();
    }
    t.settle();
    let owner = shown(&ana, 1).unwrap().owner;
    let names = ana.table(AllNames { space }).unwrap();
    let mut names = names.rows(0..names.len()).map(|(_, row)| row.person());
    assert_eq!(names.next(), owner, "the owner of the task does not exist");
}

/// `UNIQUE` in the schema would be right.
fn looks_whether_a_title_is_free(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    for (device, id) in [(&ana, 1), (&bob, 2)] {
        if tasks(device).iter().all(|task| task.title != "Paint") {
            create(device, id, "Paint");
        }
        t.wait(SHORT);
    }
    t.settle();
    assert_eq!(tasks(&ana).len(), 1, "two tasks have the same title");
}

/// Points go from one task to another in two commands instead of one.
fn needs_two_commands_for_one_thing(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    create(&ana, 1, "Paint");
    create(&ana, 2, "Sand");
    t.settle();
    let shown = ana.clone();
    t.always(move || {
        let sum: i64 = tasks(&shown).iter().map(|task| task.points).sum();
        assert_eq!(sum, 0, "points are missing");
    });
    for (number, points) in [(1, -5), (2, 5)] {
        let id = task(&bob, number);
        bob.run(AddPoints { id, points }).unwrap();
    }
    t.settle();
}

type Mistake = (&'static str, fn(&mut Test));

const RUNS: u32 = 1_000;

fn found<T: Outcome>(name: &'static str, test: fn(&mut Test) -> T) -> Failure {
    let begin = Instant::now();
    let found = find(&setup(name), RUNS, test);
    let found = found.unwrap_or_else(|| panic!("{name} was not found in {RUNS} runs"));
    let (disturbances, time) = (found.disturbances, begin.elapsed());
    println!(
        "{}: {disturbances} disturbances, after {time:.1?}",
        found.text
    );
    assert!(found.run > 1, "{name} fails without a disturbance");
    let lines = found.story.lines().count();
    assert!(lines <= 10, "the story has {lines} lines");
    // Otherwise something in it was not repeatable.
    assert!(found.text.contains("Repeat: FRT_SEED=0x"));
    found
}

/// The mistakes are found one after another in threads, because each needs many runs.
#[test]
fn ten_typical_mistakes_are_found() {
    let mistakes: [Mistake; 10] = [
        ("app::reads_without_checking", reads_without_checking),
        (
            "app::counts_by_reading_and_writing",
            counts_by_reading_and_writing,
        ),
        (
            "app::expects_the_order_of_messages",
            expects_the_order_of_messages,
        ),
        (
            "app::takes_its_own_change_for_confirmed",
            takes_its_own_change_for_confirmed,
        ),
        ("app::trusts_the_clocks", trusts_the_clocks),
        ("app::waits_instead_of_asking", waits_instead_of_asking),
        ("app::asks_again_too_early", asks_again_too_early),
        (
            "app::deletes_what_others_still_use",
            deletes_what_others_still_use,
        ),
        (
            "app::looks_whether_a_title_is_free",
            looks_whether_a_title_is_free,
        ),
        (
            "app::needs_two_commands_for_one_thing",
            needs_two_commands_for_one_thing,
        ),
    ];
    let runs: Vec<_> = std::thread::scope(|scope| {
        let threads = mistakes.map(|(name, test)| scope.spawn(move || found(name, test).run));
        threads.into_iter().map(|run| run.join().unwrap()).collect()
    });
    println!("found in the runs {runs:?}");
    assert!(
        runs.iter().filter(|run| **run <= 100).count() >= 9,
        "{runs:?}"
    );
}

/// The same tasks, done right. If one of these fails, the disturbances do something impossible.
fn done_right(t: &mut Test) -> frt_app::Result<()> {
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    let everybody = [&ana, &bob, &cem];
    let watched = everybody.map(Clone::clone);
    t.always(move || {
        for device in &watched {
            let tasks = tasks(device);
            // Both changes are one command, so nobody ever sees a half of it.
            assert_eq!(tasks.iter().map(|task| task.points).sum::<i64>(), 0);
        }
    });
    create(&ana, 1, "Paint");
    create(&ana, 2, "Sand");
    t.settle();
    let mut told = 0;
    for device in everybody {
        let (from, to) = (task(device, 1), task(device, 2));
        device.run(MovePoints {
            from,
            to,
            points: 5,
        })?;
        let id = task(device, 1);
        told += u32::from(device.run(ClaimTask { id, me: device.id }).is_ok());
    }
    let mut taken_back = 0;
    for device in everybody {
        taken_back += u32::try_from(t.conflicts(device).len()).unwrap();
    }
    assert_eq!(told - taken_back, 1);
    for device in everybody {
        let points: Vec<_> = tasks(device).iter().map(|task| task.points).collect();
        assert_eq!(points, [-15, 15]);
        assert!(shown(device, 1).unwrap().owner.is_some());
    }
    Ok(())
}

#[test]
fn an_app_without_a_mistake_never_fails() {
    let names = ["app::a", "app::b", "app::c", "app::d"];
    std::thread::scope(|scope| {
        for name in names {
            scope.spawn(move || {
                if let Some(failure) = find(&setup(name), 30, done_right) {
                    panic!("{}", failure.text);
                }
            });
        }
    });
}
