//! Shuffled runs can be repeated, do not depend on the number of processes, and never contradict the
//! test.

mod app;

use std::cell::Cell;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use app::*;
use frt_test::private::{Arrived, Database, Setup, find, once};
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

fn create(device: &Device, id: u64) {
    let space = device.space;
    let id = TaskId { space, id };
    let title = "Paint".into();
    device.run(CreateTask { id, title }).unwrap();
}

fn count(device: &Device) -> usize {
    let space = device.space;
    device.table(AllTasks { space }).unwrap().len()
}

/// Three devices, two spaces, conflicts, and a device without a connection.
fn much_happens(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let (other, _) = t.two_devices("Project Y");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    create(&other, 1);
    for id in 1..4 {
        create(&ana, id);
        create(&bob, id + 10);
        create(&cem, id + 20);
    }
    t.settle();
    t.disconnect(&cem);
    let space = ana.space;
    for device in [&ana, &bob, &cem] {
        for id in 1..4 {
            let id = TaskId { space, id };
            // Some of them know already that it is gone.
            _ = device.run(ClaimTask { id, me: device.id });
        }
    }
    t.connect(&cem);
    t.wait(Duration::from_millis(30));
    create(&bob, 30);
    t.settle();
}

fn repeated(seeds: std::ops::Range<u32>, times: usize) {
    let next = AtomicU64::new(0);
    let all: Vec<(u32, usize)> = seeds
        .flat_map(|seed| (0..times).map(move |no| (seed, no)))
        .collect();
    let run = |seed| once(&setup("app::much_happens"), Some(seed), much_happens).unwrap();
    let work = || {
        let mut found: Vec<(u32, Vec<Arrived>)> = Vec::new();
        while let Some(&(seed, _)) = all.get(next.fetch_add(1, Ordering::Relaxed) as usize) {
            let list = run(seed);
            assert!(list.len() > 20, "{} messages", list.len());
            match found.iter().find(|(other, _)| *other == seed) {
                Some((_, first)) => compare(seed, first, &list),
                None => found.push((seed, list)),
            }
        }
        found
    };
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let found: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads
            .into_iter()
            .flat_map(|run| run.join().unwrap())
            .collect()
    });
    for (seed, list) in &found {
        let (_, first) = found.iter().find(|(other, _)| other == seed).unwrap();
        compare(*seed, first, list);
    }
}

fn compare(seed: u32, first: &[Arrived], other: &[Arrived]) {
    let different = first.iter().zip(other).position(|(a, b)| a != b);
    if let Some(at) = different {
        panic!(
            "seed {seed}, message {at}: {:?} and {:?}",
            first[at], other[at]
        );
    }
    assert_eq!(first.len(), other.len(), "seed {seed}");
}

/// The threads of the stores, and other programs, decide nothing.
#[test]
fn the_same_seed_gives_the_same_messages() {
    repeated(1..9, 5);
}

/// As the plan asks for it. In a release build, because it needs minutes otherwise.
#[test]
#[ignore = "takes long"]
fn the_same_seed_gives_the_same_messages_1000_times() {
    repeated(5..6, 1_000);
}

#[test]
fn other_seeds_give_other_messages() {
    let run = |seed| once(&setup("app::much_happens"), Some(seed), much_happens).unwrap();
    let lists: Vec<_> = (1..5).map(run).collect();
    let same = lists.iter().skip(1).filter(|list| **list == lists[0]);
    assert_eq!(same.count(), 0);
}

/// Whatever is disturbed, a device that the test has disconnected or stopped stays so. Messages are on
/// their way and connections are broken when that happens.
fn disconnected_is_disconnected(t: &mut Test) {
    // At the end, everybody would be connected.
    t.may_end_different();
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    for id in 1..5 {
        create(&ana, id);
        create(&bob, id + 10);
        t.wait(Duration::from_millis(5));
    }
    t.disconnect(&bob);
    t.stop(&cem);
    let has = count(&bob);
    let bobs = bob.clone();
    t.always(move || assert_eq!(count(&bobs), has, "Bob is not connected"));
    create(&ana, 20);
    t.settle();
    t.wait(Duration::from_secs(300));
    create(&ana, 21);
    t.settle();
    assert_eq!(count(&bob), has, "Bob is not connected");
    assert!(!cem.is_running());
}

#[test]
fn disturbances_do_not_contradict_the_test() {
    let name = "app::disconnected";
    let failure = find(&setup(name), 60, disconnected_is_disconnected);
    assert!(failure.is_none(), "{}", failure.unwrap().text);
}

/// Before `shuffle`, everything is as in the simple run.
#[test]
fn only_a_part_can_be_shuffled() {
    fn wrong(t: &mut Test) {
        let (ana, bob) = t.two_devices("Project X");
        create(&ana, 1);
        create(&bob, 2);
        t.wait(Duration::from_millis(100));
        assert_eq!((count(&ana), count(&bob)), (2, 2), "nothing is late here");
        assert_eq!(ana.now(), bob.now());
        t.shuffle();
        create(&ana, 3);
        t.wait(Duration::from_millis(100));
        assert_eq!(count(&bob), 3, "it can be late here");
    }
    let failure = find(&setup("app::only_a_part"), 200, wrong).expect("it can be late");
    assert!(
        failure.message.contains("it can be late here"),
        "{}",
        failure.text
    );
    assert!(failure.run > 1);
}

/// A failure that comes from the test itself, and not from a disturbance.
#[test]
fn a_random_test_is_told_so() {
    thread_local!(static RUNS: Cell<u32> = const { Cell::new(0) });
    let failure = find(&setup("app::random"), 20, |t| {
        t.device("Ana");
        let run = RUNS.replace(RUNS.get() + 1);
        assert!(run != 7, "bad luck");
    });
    let failure = failure.expect("one run fails");
    assert!(
        failure.message.contains("not again with the same seed"),
        "{}",
        failure.text
    );
}

#[test]
fn a_failure_of_the_simple_run_needs_no_seed() {
    let failure = find(&setup("app::simple"), 20, |t| {
        let (ana, bob) = t.two_devices("Project X");
        create(&ana, 1);
        assert_eq!(count(&bob), 1);
    });
    let failure = failure.expect("Bob does not have it yet");
    assert_eq!((failure.run, failure.seed), (1, None));
    let expected = "simple failed without any disturbance\n\n  Ana   create_task(";
    assert!(failure.text.starts_with(expected), "{}", failure.text);
    assert!(!failure.text.contains("FRT_SEED"));
}

/// Only [`helpers_find_the_same`] calls it.
#[frt_test::test(schema = "tests/app/schema.sql", runs = 200)]
#[ignore = "fails on purpose"]
fn sometimes_late(t: &mut Test) {
    let (ana, bob) = t.two_devices("Project X");
    let cem = t.invite(ana.space, "Cem", Role::Writer);
    t.settle();
    create(&ana, 1);
    create(&bob, 2);
    t.wait(Duration::from_millis(4_500));
    // Rare enough that several processes have something to do.
    assert!(count(&bob) == 2 || count(&cem) == 2, "both are late");
}

/// What a developer sees, with these variables of the environment.
fn output(variables: &[(&str, &str)]) -> (bool, String) {
    let mut test = Command::new(std::env::current_exe().unwrap());
    test.args([
        "sometimes_late",
        "--exact",
        "--include-ignored",
        "--nocapture",
    ]);
    for name in ["FRT_RUNS", "FRT_SEED", "FRT_PROCESSES", "FRT_SUMMARY"] {
        test.env_remove(name);
    }
    let output = test.envs(variables.iter().copied()).output().unwrap();
    let text = String::from_utf8(output.stderr).unwrap();
    (output.status.success(), text)
}

#[test]
fn helpers_find_the_same() {
    let story = |variables: &[(&str, &str)]| {
        let (passed, text) = output(variables);
        assert!(!passed, "{text}");
        let begin = text
            .find("sometimes_late failed")
            .unwrap_or_else(|| panic!("{text}"));
        text[begin..].to_owned()
    };
    let alone = story(&[]);
    assert!(alone.contains("of 200\n"), "{alone}");
    // Nothing else is written, such as the message of each run that was tried.
    assert_eq!(alone.matches("both are late").count(), 1, "{alone}");
    for processes in ["2", "5"] {
        assert_eq!(story(&[("FRT_PROCESSES", processes)]), alone);
    }

    // The line at the end repeats exactly this run.
    let (_, seed) = alone.split_once("FRT_SEED=").unwrap();
    let seed = seed.split(' ').next().unwrap();
    let again = story(&[("FRT_SEED", seed)]);
    assert!(again.contains(&format!("with the seed {seed}")), "{again}");
    let lines = |text: &str| -> Vec<String> { text.lines().skip(1).map(str::to_owned).collect() };
    assert_eq!(lines(&again), lines(&alone));

    // The simple run passes.
    let (passed, text) = output(&[("FRT_RUNS", "1")]);
    assert!(passed, "{text}");
    let (passed, text) = output(&[("FRT_RUNS", "many")]);
    assert!(
        !passed && text.contains("FRT_RUNS=many is not a number"),
        "{text}"
    );
}
