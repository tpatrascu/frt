//! Random runs that compare `frt-sync`, `frt-store`, `frt-app` and others with simple versions of the same rules.

mod app_table;
mod app_views;
mod app_window;
mod app_world;
mod apps;
mod bytes;
mod crash_copy;
mod device;
mod files;
mod flow;
mod followed;
mod hostile;
mod ipc;
mod ipc_fixtures;
mod ipc_runs;
mod links;
mod live;
mod live_link;
mod mailbox;
mod memory;
mod net;
mod net_hostile;
mod net_memory;
mod net_store;
mod reference;
mod rng;
mod run;
mod script;
mod shell;
mod shorten;
mod statements;
mod store;
mod tables;
mod twins;
mod ui;
mod world;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::time::Instant;

use store::{CopyAt, StoreKind};

const USAGE: &str = "usage: frt-sim [--test changes|device|crashes|world|old-copies|sync-hostile|net-hostile|apps|statements|twins|live|ipc-decode|ipc-runs|app-table|app-views|app-world|ui-runs|shell|links|net|mailbox|flow] [--store memory|fdb] [--runs NUMBER] [--seed NUMBER]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Test {
    /// Single changes on rows, and storing them.
    Changes,
    /// Outbox and log of one device.
    Device,
    /// The same, with a crash at every moment of every transaction. Only with fdb, and slow.
    Crashes,
    /// Several devices that exchange their changes, with lost messages and crashes.
    World,
    /// The same, and devices also return to older files.
    OldCopies,
    /// Automated hostile-member security suite covering `frt_sync.md` section 12.
    SyncHostile,
    /// Hostile partners and a hostile sync service, with real connections and stores.
    NetHostile,
    /// Batches of several apps with different rights. Always with fdb.
    Apps,
    /// SQL statements of an app, compared with fdb. Always with fdb.
    Statements,
    /// Two stores that an app must not be able to tell apart. Always with fdb.
    Twins,
    /// Live queries against fresh queries and a three-app reference model. Always with fdb.
    Live,
    /// Random and mutated inputs across all generated IPC decoders.
    IpcDecode,
    /// Seeded random IPC protocol runs with reference model and shrinker.
    IpcRuns,
    /// Bundles for the tables of an app, also with a second thread and with ranges of long lists.
    AppTable,
    /// Views in an app over live queries and staged changes, compared with fdb.
    AppViews,
    /// Tests of an app with several devices, as a developer writes them, compared with a simple model.
    AppWorld,
    /// Random headless UI runs comparing `frt-ui` against a reference model.
    UiRuns,
    /// Windows, tabs and panes of the UI service.
    Shell,
    /// The rules of the sync service with an invented network, compared with a simple model.
    Links,
    /// Whole computers with real stores and an invented network. In memory or with fdb.
    Net,
    /// Devices that exchange their changes only through a server. Always in memory.
    Mailbox,
    /// Which data could reach whom through apps, compared with marks that spread.
    Flow,
}

impl Test {
    const ALL: [Test; 22] = [
        Test::Changes,
        Test::Device,
        Test::Crashes,
        Test::World,
        Test::OldCopies,
        Test::SyncHostile,
        Test::NetHostile,
        Test::Apps,
        Test::Statements,
        Test::Twins,
        Test::Live,
        Test::IpcDecode,
        Test::IpcRuns,
        Test::AppTable,
        Test::AppViews,
        Test::AppWorld,
        Test::UiRuns,
        Test::Shell,
        Test::Links,
        Test::Net,
        Test::Mailbox,
        Test::Flow,
    ];
    const DEFAULT: [Test; 4] = [Test::Changes, Test::Device, Test::World, Test::OldCopies];

    fn name(self) -> &'static str {
        match self {
            Test::Changes => "changes",
            Test::Device => "device",
            Test::Crashes => "crashes",
            Test::World => "world",
            Test::OldCopies => "old-copies",
            Test::SyncHostile => "sync-hostile",
            Test::NetHostile => "net-hostile",
            Test::Apps => "apps",
            Test::Statements => "statements",
            Test::Twins => "twins",
            Test::Live => "live",
            Test::IpcDecode => "ipc-decode",
            Test::IpcRuns => "ipc-runs",
            Test::AppTable => "app-table",
            Test::AppViews => "app-views",
            Test::AppWorld => "app-world",
            Test::UiRuns => "ui-runs",
            Test::Shell => "shell",
            Test::Links => "links",
            Test::Net => "net",
            Test::Mailbox => "mailbox",
            Test::Flow => "flow",
        }
    }
}

struct Options {
    tests: Vec<Test>,
    store: StoreKind,
    runs: u64,
    /// The seed of the first run. Each further one adds 1.
    seed: u64,
}

fn options(mut arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        tests: Test::DEFAULT.into(),
        store: StoreKind::Memory,
        runs: 1_000,
        seed: 1,
    };
    while let Some(name) = arguments.next() {
        let value = arguments.next().ok_or(USAGE)?;
        let number = || value.parse().map_err(|_| format!("{name} needs a number"));
        match name.as_str() {
            "--store" => {
                options.store = [StoreKind::Memory, StoreKind::Fdb]
                    .into_iter()
                    .find(|store| store.name() == value)
                    .ok_or_else(|| format!("unknown store '{value}'"))?;
            }
            "--test" => {
                let test = Test::ALL.into_iter().find(|test| test.name() == value);
                options.tests = vec![test.ok_or_else(|| format!("unknown test '{value}'"))?];
            }
            "--runs" => options.runs = number()?,
            "--seed" => options.seed = number()?,
            _ => return Err(USAGE.into()),
        }
    }
    if matches!(
        options.tests[..],
        [Test::Apps | Test::Statements | Test::Twins | Test::Live | Test::AppWorld]
    ) {
        options.store = StoreKind::Fdb;
    }
    if options.tests == [Test::Crashes] && options.store == StoreKind::Memory {
        return Err("crashes need --store fdb".into());
    }
    Ok(options)
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some(live_link::SERVE) {
        return end(live_link::serve(wide_schema()));
    }
    end(options(std::env::args().skip(1)).and_then(|options| run_all(&options)))
}

fn end(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{text}");
            ExitCode::FAILURE
        }
    }
}

/// The small limit for rows would refuse most statements that change several.
fn wide_schema() -> frt_sync::schema::Schema {
    tables::schema().with_row_limit(1 << 20)
}

fn run_all(options: &Options) -> Result<(), String> {
    for &test in &options.tests {
        run_test(test, options)?;
    }
    Ok(())
}

fn run_test(test: Test, options: &Options) -> Result<(), String> {
    if test == Test::SyncHostile {
        let start = Instant::now();
        println!("--test sync-hostile");
        hostile::run_all()?;
        println!("done in {:.1?}", start.elapsed());
        return Ok(());
    }
    if test == Test::NetHostile {
        let start = Instant::now();
        println!("--test net-hostile");
        net_hostile::run_all()?;
        println!("done in {:.1?}", start.elapsed());
        return Ok(());
    }
    let schema = tables::schema();
    let store = options.store;
    let start = Instant::now();
    let what = format!("--test {} --store {}", test.name(), store.name());
    println!("{what} --runs {} --seed {}", options.runs, options.seed);
    let mut changes = run::Counts::default();
    let mut device = device::Counts::default();
    let mut world = world::Counts::default();
    let mut apps = apps::Counts::default();
    let mut statements = statements::Counts::default();
    let mut twins = twins::Counts::default();
    let mut live = live::Counts::default();
    let mut ipc_decode = ipc::DecodeCounts::default();
    let mut ipc_runs = ipc_runs::RunCounts::default();
    let mut app_table = app_table::Counts::default();
    let mut app_views = app_views::Counts::default();
    let mut app_world = app_world::Counts::default();
    let mut ui_runs = ui::Counts::default();
    let mut shell_runs = shell::Counts::default();
    let mut link_runs = links::Counts::default();
    let mut net = net::Counts::default();
    let mut mail = mailbox::Counts::default();
    let mut flow = flow::Counts::default();
    let wide = wide_schema();
    let old_copies = test == Test::OldCopies;
    for number in 0..options.runs {
        let seed = options.seed.wrapping_add(number);
        // A panic of the library is a failure too, and must not hide the seed.
        catch_unwind(AssertUnwindSafe(|| match test {
            Test::Changes => run::run(store, &schema, seed, &mut changes),
            Test::Device => device::run(store, &schema, seed, CopyAt::Never, &mut device),
            Test::Crashes => device::run(store, &schema, seed, CopyAt::Every, &mut device),
            Test::World | Test::OldCopies => {
                world::run(store, &schema, seed, old_copies, &mut world)
            }
            Test::SyncHostile | Test::NetHostile => unreachable!("handled above"),
            Test::Apps => apps::run(&schema, seed, &mut apps),
            Test::Statements => statements::run(&wide, seed, &mut statements),
            Test::Twins => twins::run(&wide, seed, &mut twins),
            Test::Live => apps::run_live(&schema, seed, &mut apps)
                .and_then(|()| live::run(&wide, seed, &mut live)),
            Test::IpcDecode => ipc::run_decode(seed, &mut ipc_decode),
            Test::IpcRuns => ipc_runs::run_protocol(seed, &mut ipc_runs),
            Test::AppTable => app_table::run(seed, &mut app_table),
            Test::AppViews => app_views::run(seed, &mut app_views),
            Test::AppWorld => app_world::run(seed, &mut app_world),
            Test::UiRuns => ui::run(seed, &mut ui_runs),
            Test::Shell => shell::run(seed, &mut shell_runs),
            Test::Links => links::run(seed, &mut link_runs),
            Test::Net => net::run(store, seed, &mut net),
            Test::Mailbox => mailbox::run(seed, &mut mail),
            Test::Flow => flow::run(seed, &mut flow),
        }))
        .unwrap_or_else(|_| Err("panic, see above".into()))
        .map_err(|err| format!("{err}\n\nfailed. Repeat it with: {what} --runs 1 --seed {seed}"))?;
    }
    let (total, counts, rare) = match test {
        Test::Changes => (changes.changes, changes.all(), changes.too_rare()),
        Test::Device | Test::Crashes => (device.steps, device.all(), device.too_rare(store)),
        Test::World | Test::OldCopies => (world.events, world.all(), world.too_rare(old_copies)),
        Test::SyncHostile | Test::NetHostile => unreachable!("handled above"),
        Test::Apps => (apps.steps, apps.all(), apps.too_rare()),
        Test::Statements => (
            statements.statements,
            statements.all(),
            statements.too_rare(),
        ),
        Test::Twins => (twins.calls, twins.all(), twins.too_rare()),
        Test::Live => {
            let mut counts = live.all();
            counts.extend(live.writer_counts());
            counts.extend(apps.all());
            (live.steps + apps.steps, counts, live.too_rare())
        }
        Test::IpcDecode => (ipc_decode.inputs, ipc_decode.all(), ipc_decode.too_rare()),
        Test::IpcRuns => (ipc_runs.steps, ipc_runs.all(), ipc_runs.too_rare()),
        Test::AppTable => (app_table.steps, app_table.all(), app_table.too_rare()),
        Test::AppViews => (app_views.steps, app_views.all(), app_views.too_rare()),
        Test::AppWorld => (app_world.steps, app_world.all(), app_world.too_rare()),
        Test::UiRuns => (ui_runs.steps, ui_runs.all(), ui_runs.too_rare()),
        Test::Shell => (shell_runs.steps, shell_runs.all(), shell_runs.too_rare()),
        Test::Links => (link_runs.steps, link_runs.all(), link_runs.too_rare()),
        Test::Net => (net.steps, net.all(), net.too_rare()),
        Test::Mailbox => (mail.steps, mail.all(), mail.too_rare()),
        Test::Flow => (flow.steps, flow.all(), flow.too_rare()),
    };
    println!("{total} steps in {:.1?}", start.elapsed());
    for (name, count) in counts {
        println!("{count:>12} {name}");
    }
    if matches!(test, Test::World | Test::OldCopies) {
        println!("messages: {:016x}", world.messages);
    }
    // Too few runs say nothing about how often something happens.
    if options.runs >= 1_000 && !rare.is_empty() {
        return Err(format!("failed: happened too rarely: {}", rare.join(", ")));
    }
    Ok(())
}
