//! What `#[frt::test]` calls: the same test again and again, each time disturbed in another way.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::{Debug, Write};
use std::panic::{
    AssertUnwindSafe, PanicHookInfo, catch_unwind, resume_unwind, set_hook, take_hook,
};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Mutex, Once, PoisonError};
use std::time::{Duration, Instant};

use crate::choice::{Choices, Key, seed_of};
use crate::shrink::shorten;
use crate::story::{Arrived, Story};
use crate::test::Test;
use crate::world::{Database, Folder, World};

/// Without `runs = ...` and `FRT_RUNS`.
const RUNS: u32 = 20;
/// Another process for fewer runs would need longer to start than it helps.
const RUNS_PER_PROCESS: u32 = 20;
const SHORTEN_FOR: Duration = Duration::from_secs(10);

/// A test, as the macro has seen it.
#[derive(Clone, Copy)]
pub struct Setup {
    /// With the path of its module, which begins with the name of the crate.
    pub name: &'static str,
    pub database: Database,
    /// The person whose device is the home, instead of the first one.
    pub home: Option<&'static str>,
    pub runs: Option<u32>,
}

/// What the function of a test returns.
pub trait Outcome {
    /// # Panics
    ///
    /// If it is an error.
    fn check(self);
}

impl Outcome for () {
    fn check(self) {}
}

impl<T: Outcome, E: Debug> Outcome for Result<T, E> {
    fn check(self) {
        match self {
            Ok(outcome) => outcome.check(),
            Err(err) => panic!("the test returned an error: {err:?}"),
        }
    }
}

/// Which runs there are, from the variables of the environment.
struct Wanted {
    runs: u32,
    /// Only this one, after the simple run.
    seed: Option<u32>,
    processes: u32,
    shorten_for: Duration,
    /// This is a helper process: its number, and the folder for what it finds.
    helps: Option<(u32, PathBuf)>,
}

impl Wanted {
    fn new(setup: &Setup) -> Self {
        let read = |name: &str| std::env::var(name).ok();
        let number = |name: &str| {
            let text = read(name)?;
            let number = match text.strip_prefix("0x") {
                Some(digits) => u32::from_str_radix(digits, 16),
                None => text.parse(),
            };
            Some(number.unwrap_or_else(|_| panic!("{name}={text} is not a number")))
        };
        let runs = number("FRT_RUNS").or(setup.runs).unwrap_or(RUNS);
        assert!(runs > 0, "a test needs at least one run");
        let helps = number("FRT_HELPER").zip(read("FRT_FOUND").map(PathBuf::from));
        Self {
            runs,
            seed: number("FRT_SEED"),
            processes: number("FRT_PROCESSES").unwrap_or(1).max(1),
            shorten_for: SHORTEN_FOR,
            helps,
        }
    }
}

/// # Panics
///
/// If the test fails in one of its runs. The message tells the story of this run.
pub fn run<T: Outcome>(setup: &Setup, test: impl Fn(&mut Test) -> T + Sync) {
    let begin = Instant::now();
    let wanted = Wanted::new(setup);
    let test = |t: &mut Test| test(t).check();
    let runs = Runs { setup, test: &test };
    if let Some((number, folder)) = &wanted.helps {
        let parts = (*number, wanted.processes);
        // Only the simple run says whether the test calls `shuffle`.
        let active = !runs.once(None, true, None).shuffled;
        if let Some(run) = runs.first_failure(wanted.runs, active, parts, &found_in(folder)) {
            _ = std::fs::write(folder.join(format!("{FAILED}{run}")), "");
        }
        _ = std::fs::write(folder.join(format!("{DONE}{number}")), "");
        return;
    }
    let failure = runs.find(&wanted);
    let count = match wanted.seed {
        Some(_) => 2,
        None => wanted.runs,
    };
    summarize(setup, count, begin.elapsed(), failure.as_ref());
    if let Some(failure) = failure {
        eprintln!("\n{}", failure.text);
        // Not with `panic!`, whose place would be this one.
        resume_unwind(Box::new(failure.text));
    }
}

/// Which run of a test fails first, and why. Only for the tests of this library.
pub fn find<T: Outcome>(
    setup: &Setup,
    runs: u32,
    test: impl Fn(&mut Test) -> T + Sync,
) -> Option<Failure> {
    let test = |t: &mut Test| test(t).check();
    let wanted = Wanted {
        runs,
        seed: None,
        processes: 1,
        // These tests compare the result, also on a busy computer.
        shorten_for: 12 * SHORTEN_FOR,
        helps: None,
    };
    Runs { setup, test: &test }.find(&wanted)
}

/// One run, with all messages that have arrived and a hash of each, or why it fails. `None` is the
/// simple run. Only for the tests of this library.
pub fn once<T: Outcome>(
    setup: &Setup,
    seed: Option<u32>,
    test: impl Fn(&mut Test) -> T + Sync,
) -> Result<Vec<Arrived>, String> {
    let test = |t: &mut Test| test(t).check();
    let once = Runs { setup, test: &test }.once(seed, true, None);
    match once.failed {
        Some(failed) => Err(failed.message),
        None => Ok(once.story.take_letters()),
    }
}

/// Why the run with this seed fails, or already the simple one, and what of it is necessary for that.
/// Only for the tests of this library.
pub fn explain<T: Outcome>(
    setup: &Setup,
    seed: Option<u32>,
    test: impl Fn(&mut Test) -> T + Sync,
) -> Option<Failure> {
    let test = |t: &mut Test| test(t).check();
    let wanted = Wanted {
        runs: 1,
        seed,
        processes: 1,
        shorten_for: SHORTEN_FOR,
        helps: None,
    };
    Runs { setup, test: &test }.find(&wanted)
}

/// A run that has failed.
#[derive(Debug, Clone)]
pub struct Failure {
    /// The first one is the simple run.
    pub run: u32,
    /// None for the simple run.
    pub seed: Option<u32>,
    pub message: String,
    /// Without what comes before and after it.
    pub story: String,
    /// So many were necessary.
    pub disturbances: usize,
    /// Everything for the developer.
    pub text: String,
}

struct Failed {
    message: String,
    file: String,
    line: u32,
}

/// What has come out of one run.
struct Ran {
    failed: Option<Failed>,
    story: Rc<Story>,
    made: BTreeSet<Key>,
    /// The test has called `shuffle`.
    shuffled: bool,
}

struct Runs<'a> {
    setup: &'a Setup,
    test: &'a (dyn Fn(&mut Test) + Sync),
}

impl Runs<'_> {
    /// `active`: disturb from the beginning, and not only after `shuffle`.
    fn once(&self, seed: Option<u32>, active: bool, only: Option<BTreeSet<Key>>) -> Ran {
        let choices = Rc::new(Choices::new(seed, active, only));
        let story = Rc::new(Story::default());
        let mut shuffled = false;
        let failed = catch(|| {
            let Setup { database, home, .. } = self.setup;
            let world = World::new(database, *home, Rc::clone(&choices), Rc::clone(&story));
            let mut t = Test::with(world);
            // Also if it fails later.
            let result = catch_unwind(AssertUnwindSafe(|| {
                (self.test)(&mut t);
                t.finish();
            }));
            shuffled = t.is_shuffled();
            result.unwrap_or_else(|reason| resume_unwind(reason));
        });
        Ran {
            failed,
            story,
            made: choices.made(),
            shuffled,
        }
    }

    fn find(&self, wanted: &Wanted) -> Option<Failure> {
        // Also with a seed, because this run says whether the test calls `shuffle`.
        let simple = self.once(None, true, None);
        let place = Place {
            run: 1,
            runs: wanted.runs,
            seed: None,
        };
        if let Some(failed) = &simple.failed {
            return Some(self.failure(&place, failed, &simple, None));
        }
        if let Some(seed) = wanted.seed {
            let place = Place {
                run: 2,
                runs: 0,
                seed: Some(seed),
            };
            return self.explain(&place, !simple.shuffled, wanted.shorten_for);
        }
        let processes = wanted.processes.min(wanted.runs.div_ceil(RUNS_PER_PROCESS));
        let first = match processes {
            1 => self.first_failure(wanted.runs, !simple.shuffled, (0, 1), &|| None),
            _ => self.with_helpers(wanted.runs, !simple.shuffled, processes),
        };
        let run = first?;
        let place = Place {
            run,
            runs: wanted.runs,
            seed: Some(seed_of(self.name(), run)),
        };
        self.explain(&place, !simple.shuffled, wanted.shorten_for)
    }

    /// The first disturbed run that fails, of those that belong to this part. It ends when another
    /// part has found an earlier one.
    fn first_failure(
        &self,
        runs: u32,
        active: bool,
        (part, parts): (u32, u32),
        found: &dyn Fn() -> Option<u32>,
    ) -> Option<u32> {
        for run in (2..=runs).filter(|run| run % parts == part) {
            if parts > 1 && found().is_some_and(|found| found < run) {
                return None;
            }
            let seed = Some(seed_of(self.name(), run));
            if self.once(seed, active, None).failed.is_some() {
                return Some(run);
            }
        }
        None
    }

    /// Share the runs with other processes of the same program. The result is the same as alone.
    fn with_helpers(&self, runs: u32, active: bool, processes: u32) -> Option<u32> {
        // Each of them uses a processor, so only one test at a time has helpers.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = Folder::new();
        let program = std::env::current_exe().expect("the path of this program");
        let mut helpers = Vec::new();
        for number in 1..processes {
            let helper = Command::new(&program)
                .args([self.name(), "--exact", "--include-ignored"])
                .env("FRT_HELPER", number.to_string())
                .env("FRT_FOUND", &folder.0)
                .env("FRT_PROCESSES", processes.to_string())
                .env("FRT_RUNS", runs.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let helper = helper.unwrap_or_else(|err| panic!("cannot start a helper: {err}"));
            helpers.push(Helper(helper));
        }
        let found = found_in(&folder.0);
        let own = self.first_failure(runs, active, (0, processes), &found);
        if let Some(run) = own {
            _ = std::fs::write(folder.0.join(format!("{FAILED}{run}")), "");
        }
        for (Helper(helper), number) in helpers.iter_mut().zip(1..) {
            _ = helper.wait();
            // Whether it succeeded says nothing, for example with `#[should_panic]`.
            assert!(
                folder.0.join(format!("{DONE}{number}")).exists(),
                "a helper process has ended without a result. Without helpers: cargo test {}",
                self.name()
            );
        }
        found()
    }

    /// Repeat a run that has failed, and leave out what is not necessary for that.
    fn explain(&self, place: &Place, active: bool, time: Duration) -> Option<Failure> {
        let first = self.once(place.seed, active, None);
        let until = Instant::now() + time;
        let Some(failed) = &first.failed else {
            // With a seed from the developer, the mistake is corrected. Otherwise it failed a moment ago.
            return (place.runs > 0).then(|| {
                let message = "it fails, but not again with the same seed. Something in the test is \
                               different each time, such as a random number, the real time, or the \
                               order of a HashMap";
                let failed = Failed {
                    message: message.into(),
                    file: String::new(),
                    line: 0,
                };
                self.failure(place, &failed, &first, None)
            });
        };
        let place_of = |failed: &Failed| (failed.file.clone(), failed.line);
        let expected = place_of(failed);
        let (necessary, finished) = shorten(first.made.clone(), until, |some| {
            let again = self.once(place.seed, active, Some(some.clone()));
            let fails = (again.failed.as_ref()).is_some_and(|other| place_of(other) == expected);
            fails.then_some(again.made)
        });
        // Once more, because its story is needed.
        let shortest = self.once(place.seed, active, Some(necessary));
        let (failed, shortest) = match &shortest.failed {
            Some(failed) => (failed, &shortest),
            None => (failed, &first),
        };
        let note = (!finished).then_some("There was no time to make this shorter.");
        Some(self.failure(place, failed, shortest, note))
    }

    fn failure(&self, place: &Place, failed: &Failed, once: &Ran, note: Option<&str>) -> Failure {
        let name = self.name();
        let mut text = format!("{name} failed ");
        _ = match (place.seed, place.runs) {
            (None, _) => writeln!(text, "without any disturbance"),
            (Some(seed), 0) => writeln!(text, "with the seed 0x{seed:06x}"),
            (Some(_), runs) => writeln!(text, "in run {} of {runs}", place.run),
        };
        let mut story = once.story.text();
        let message: Vec<_> = failed.message.lines().map(str::trim).collect();
        _ = write!(story, "  {}", message.join(", "));
        if failed.line > 0 {
            _ = write!(story, "        {}:{}", failed.file, failed.line);
        }
        _ = write!(text, "\n{story}\n");
        if let Some(note) = note {
            _ = write!(text, "\n{note}\n");
        }
        if let Some(seed) = place.seed {
            _ = write!(text, "\nRepeat: FRT_SEED=0x{seed:06x} cargo test {name}\n");
        }
        Failure {
            run: place.run,
            seed: place.seed,
            message: failed.message.clone(),
            story,
            disturbances: once.made.len(),
            text,
        }
    }

    /// As cargo knows it.
    fn name(&self) -> &'static str {
        let name = self.setup.name;
        name.split_once("::").map_or(name, |(_, name)| name)
    }
}

/// Which run it was.
struct Place {
    run: u32,
    /// 0 if the developer has asked for this seed.
    runs: u32,
    seed: Option<u32>,
}

/// It ends together with the test.
struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        // It has ended already, unless this test has a problem.
        _ = self.0.kill();
        _ = self.0.wait();
    }
}

const FAILED: &str = "failed-";
const DONE: &str = "done-";

/// The first run that any process has reported.
fn found_in(folder: &std::path::Path) -> impl Fn() -> Option<u32> {
    let folder = folder.to_owned();
    move || {
        let files = std::fs::read_dir(&folder).ok()?.flatten();
        let runs = files.filter_map(|file| {
            let name = file.file_name();
            name.to_str()?.strip_prefix(FAILED)?.parse().ok()
        });
        runs.min()
    }
}

/// One line for `frt test`: whether it passed, how many runs, how long, the seed, the name.
fn summarize(setup: &Setup, runs: u32, time: Duration, failure: Option<&Failure>) {
    static NEXT: Mutex<u32> = Mutex::new(0);
    let Some(folder) = std::env::var_os("FRT_SUMMARY").map(PathBuf::from) else {
        return;
    };
    let mut next = NEXT.lock().unwrap_or_else(PoisonError::into_inner);
    *next += 1;
    let result = failure.map_or("passed", |_| "failed");
    let seed = failure.and_then(|failure| failure.seed);
    let seed = seed.map_or("-".into(), |seed| format!("0x{seed:06x}"));
    let (_, name) = setup.name.split_once("::").unwrap_or(("", setup.name));
    let line = format!("{result} {runs} {} {seed} {name}\n", time.as_millis());
    // Several programs with tests write into the same folder.
    let file = folder.join(format!("{}-{next}", std::process::id()));
    if let Err(err) = std::fs::write(file, line) {
        eprintln!("cannot write the summary for `frt test`: {err}");
    }
}

thread_local! {
    /// `Some` while a run may fail without a message on the terminal.
    static CAUGHT: RefCell<Option<Option<Failed>>> = const { RefCell::new(None) };
}

/// Run something, and find out why it fails.
fn catch(run: impl FnOnce()) -> Option<Failed> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = take_hook();
        set_hook(Box::new(move |info| {
            // A test of this library can run in the middle of a panic, when the value is gone.
            let caught = CAUGHT.try_with(|caught| match &mut *caught.borrow_mut() {
                Some(caught) => {
                    // The first one is the reason of all others.
                    caught.get_or_insert_with(|| Failed::new(info));
                    true
                }
                None => false,
            });
            if !caught.unwrap_or(false) {
                before(info);
            }
        }));
    });
    CAUGHT.with(|caught| *caught.borrow_mut() = Some(None));
    let result = catch_unwind(AssertUnwindSafe(run));
    let caught = CAUGHT.with(|caught| caught.borrow_mut().take()).flatten();
    // A test that catches a panic itself goes on.
    result.is_err().then(|| {
        caught.unwrap_or_else(|| Failed {
            message: "the test ended without a message".into(),
            file: String::new(),
            line: 0,
        })
    })
}

impl Failed {
    fn new(info: &PanicHookInfo<'_>) -> Self {
        let message = info.payload_as_str().unwrap_or("a panic without a text");
        let place = info.location();
        Self {
            message: message.into(),
            file: place.map_or(String::new(), |place| place.file().into()),
            line: place.map_or(0, |place| place.line()),
        }
    }
}
