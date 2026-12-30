//! `frt build`: from a folder to a package that the broker accepts.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Ran, TempDir, cargo, files, frt_build, kept, new_app, package, run, write_small_app};
use frt_broker::{AppPhase, Broker, BrokerPaths, Choices};
use frt_package::parse_manifest;
use frt_sandbox::systemd::StdioMode;

fn build(config: &Path, app: &Path, options: &[&str]) -> Ran {
    let arguments = [&["build"], options].concat();
    run(&mut frt_build(config, app), &arguments, "")
}

fn text(files: &std::collections::BTreeMap<String, Vec<u8>>, name: &str) -> String {
    String::from_utf8(files[name].clone()).unwrap()
}

const NEEDS: [&str; 3] = [
    "read tasks(space, id, title, done, owner)",
    "insert tasks(space, id, title)",
    "update tasks(done, owner)",
];

const QUERIES: &str = r#"-- frt queries 1

-- query 0: uint64, uint64
SELECT "space", "id", "owner" FROM "tasks" WHERE "space" = $1 AND "id" = $2

-- live 0: uint64
SELECT count(*) AS tasks FROM tasks WHERE space = $1 AND done

-- live 1: uint64
SELECT id, title, owner FROM tasks WHERE space = $1 AND NOT done
"#;

#[test]
fn the_broker_starts_a_new_app_with_exactly_its_needs() {
    let folder = TempDir::new();
    let (config, new) = (folder.0.join("config"), folder.0.join("tasks"));
    new_app(&config, &new);
    let app = kept("tasks");
    for file in files(&new) {
        let to = app.join(file.strip_prefix(&new).unwrap());
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(file, to).unwrap();
    }
    let ran = build(&config, &app, &[]).success();
    let [read, insert, update] = NEEDS;
    let expected = format!(
        "  needs    {read}\n           {insert}\n           {update}\n  \
         queries  2 live, 1 other, 0 statements\n  signed   ed25519:"
    );
    assert!(ran.out.starts_with(&expected), "{}", ran.out);
    assert!(
        ran.out.contains("… (Tasks 1)\n  target/frt/tasks-1.frt   "),
        "{}",
        ran.out
    );
    assert!(!ran.err.contains("hint"), "{}", ran.err);

    let path = app.join("target/frt/tasks-1.frt");
    let files = package(&path);
    let names: Vec<_> = files.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["bin/app", "manifest.toml", "queries.sql", "schema.sql"]
    );
    assert_eq!(text(&files, "queries.sql"), QUERIES);
    let schema = std::fs::read_to_string(app.join("schema.sql")).unwrap();
    assert_eq!(text(&files, "schema.sql"), schema);
    let manifest = parse_manifest(&text(&files, "manifest.toml")).unwrap();
    let needs: Vec<_> = manifest.databases[0]
        .needs
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(needs, NEEDS);
    let lock = std::fs::read_to_string(app.join("frt.lock")).unwrap();
    let expected = format!(
        "\n-- database tasks\n-- need {read}\n-- need {insert}\n-- need {update}\n\n{QUERIES}"
    );
    assert!(
        lock.starts_with("-- frt lock 1\n") && lock.ends_with(&expected),
        "{lock}"
    );

    // Tests use the store and the database, but no app contains them.
    let tree = ["tree", "--offline", "--edges=normal", "--prefix=none"];
    let tree = run(&mut cargo(&app), &tree, "").success().out;
    let names: Vec<_> = tree
        .lines()
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert!(names.contains(&"frt-app"));
    for tests in ["frt-test", "frt-store", "fdb"] {
        assert!(!names.contains(&tests), "{tests}");
    }

    let home = folder.0.join("home");
    let broker = broker(&home);
    let offer = broker.offer(&path).unwrap();
    assert!(offer.new_publisher() && offer.unavailable().is_empty());
    assert_eq!(*offer.manifest(), manifest);
    let id = broker.accept(offer, Choices::default()).unwrap();

    // What its store has written down.
    let database = broker.state().unwrap().databases[0].id;
    let apps = broker.store_apps(database).unwrap();
    assert_eq!((apps.len(), apps[0].app_id), (1, id));
    let [table] = &apps[0].grant.tables[..] else {
        panic!("{apps:?}");
    };
    assert_eq!(table.table, "tasks");
    assert_eq!(table.read, ["space", "id", "title", "done", "owner"]);
    assert_eq!(table.insert, ["space", "id", "title"]);
    assert_eq!(table.update, ["done", "owner"]);
    assert!(!table.delete && table.condition.is_none());

    let launch = broker.start_app(id).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while broker.app_phase(launch).unwrap() != Some(AppPhase::Running) {
        let exit = broker.wait_exit(launch, Duration::ZERO).unwrap();
        assert!(
            exit.is_none() && Instant::now() < end,
            "it does not start: {exit:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // It waits for whoever wants to see its panes.
    let exit = broker
        .wait_exit(launch, Duration::from_millis(500))
        .unwrap();
    assert!(exit.is_none(), "{exit:?}");
    drop(broker);
    frt_package::remove_readonly_tree(&home).unwrap();
}

/// A real broker, with a real sandbox.
fn broker(home: &Path) -> Broker {
    std::fs::create_dir(home).unwrap();
    let programs = PathBuf::from(env!("CARGO_BIN_EXE_frt"));
    let program = |name| {
        let path = programs.with_file_name(name);
        assert!(
            path.exists(),
            "build {name} first, for example with `cargo test --workspace`"
        );
        path
    };
    let paths = BrokerPaths::with_defaults(
        program("frt-launch"),
        program("frt-escape"),
        program("frt-store-host"),
        // No space has a second device here.
        "frt-net",
    );
    Broker::open(home, paths).unwrap()
}

#[test]
fn the_same_source_gives_the_same_package() {
    let folder = TempDir::new();
    let config = folder.0.join("config");
    let apps = [kept("one"), kept("a longer path/two")];
    let mut packages = Vec::new();
    for app in &apps {
        write_small_app(app);
        // Some files that are not for the package, and one that is.
        std::fs::create_dir_all(app.join("assets/icons")).unwrap();
        std::fs::write(app.join("assets/icons/app.svg"), "<svg/>").unwrap();
        std::fs::write(app.join("assets/.DS_Store"), app.to_str().unwrap()).unwrap();
        build(&config, app, &[]).success();
        packages.push(std::fs::read(app.join("target/frt/small-1.frt")).unwrap());
    }
    assert!(packages[0] == packages[1], "two folders give two packages");

    // Nothing in it tells where it was compiled.
    let [app, other] = &apps;
    let own = |options: &[&str]| build(&config, app, options);
    let path = app.join("target/frt/small-1.frt");
    let files = package(&path);
    assert_eq!(text(&files, "assets/icons/app.svg"), "<svg/>");
    assert_eq!(files.len(), 5);
    let home = std::env::var("HOME").unwrap();
    for secret in [
        folder.0.to_str().unwrap(),
        &home,
        env!("CARGO_MANIFEST_DIR"),
    ] {
        let (secret, name) = (secret.as_bytes(), secret);
        for (file, content) in &files {
            let is_there = content.windows(secret.len()).any(|part| part == secret);
            assert!(!is_there, "{file} contains {name}");
        }
    }

    // Whoever does not have the key can compare it.
    let other = other.join("target/frt/small-1.frt");
    let nobody = folder.0.join("nobody");
    let verify = |other: &Path| {
        let arguments = ["build", "--verify", other.to_str().unwrap()];
        run(&mut frt_build(&nobody, app), &arguments, "")
    };
    let same = verify(&other).success();
    assert!(same.out.contains("  same     "), "{}", same.out);
    assert!(!nobody.exists(), "it has created a key");

    // The same version is not built twice by accident.
    let err = own(&[]).failure();
    assert!(
        err.starts_with("frt.toml line 3: ") && err.contains("version = 2"),
        "{err}"
    );
    own(&["--again", "--locked"]).success();
    assert!(std::fs::read(&path).unwrap() == packages[0]);

    // Another command, and one that is gone.
    let source = std::fs::read_to_string(app.join("src/main.rs")).unwrap();
    let source = source
        .replace(
            "t.done(true)",
            "(t.done(true), t.owner(None), t.title(\"Done\")).0",
        )
        .replace("Action::from(CleanUp { id }),", "")
        .replace("AND NOT done\"", "AND id IN (SELECT id FROM unread)\"");
    std::fs::write(app.join("src/main.rs"), source).unwrap();
    let project = std::fs::read_to_string(app.join("frt.toml")).unwrap();
    let project = project.replace("version = 1", "version = 2");
    std::fs::write(app.join("frt.toml"), &project).unwrap();
    // The reason has nothing to explain anymore.
    let err = own(&[]).failure();
    assert!(err.starts_with("frt.toml line 15: "), "{err}");
    let project = project.split("\n[reasons]").next().unwrap();
    std::fs::write(app.join("frt.toml"), project).unwrap();
    let lock = std::fs::read(app.join("frt.lock")).unwrap();
    let ran = own(&["--locked"]);
    let report = "  \
  needs    read tasks(space, id, title, done, owner) where not done
           insert tasks(space, id, title)
         + update tasks(title, done, owner)            new: title, owner, for finish, src/main.rs:29
         + read unread(space, id)                      new: OpenTasks, src/main.rs:10
         - delete tasks                                not needed anymore
  queries  2 live, 1 other, 0 statements
";
    assert_eq!(ran.out, report);
    assert!(ran.failure().starts_with("frt.lock is not up to date"));
    assert!(!app.join("target/frt/small-2.frt").exists());
    assert_eq!(std::fs::read(app.join("frt.lock")).unwrap(), lock);
    own(&[]).success();
    own(&["--again", "--locked"]).success();
    let err = verify(&other).failure();
    let different =
        "  manifest.toml is different\n  bin/app is different\n  queries.sql is different";
    assert!(err.ends_with(different), "{err}");

    // In a folder with everything compiled, this takes the least time.
    it_changes_rows_in_its_sandbox(&folder.0, &config, app);
}

/// What the app does there. Its first argument says which part, and the second one is the space.
const WORK: &str = r##"
#[frt::app]
fn small(app: &mut App) {
    app.on_start(work);
}

fn work(app: &frt::Running) {
    let arguments: Vec<String> = std::env::args().collect();
    let space = arguments[2].parse().unwrap();
    let tasks = app.database(&SCHEMA);
    let create = |id: u64, title: &str| {
        let (id, title) = (TaskId { space, id }, title.to_owned());
        tasks.run(Create { id, title })
    };
    let mut live = tasks.take_live().unwrap();
    assert!(tasks.take_live().is_none());
    live.add(&OpenTasks { space }).unwrap();
    let mut table = frt::LiveTable::<OpenTasks>::new();
    let mut show = |count: usize| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while table.needs_snapshot() || table.len() != count {
            assert!(std::time::Instant::now() < end, "{} rows", table.len());
            let time = std::time::Duration::from_secs(1);
            if let frt::Taken::Bundle(bundle) = live.next(&table.take_released(), time) {
                for part in bundle.parts {
                    let (version, change) = (bundle.version, part.change);
                    table.apply_bundle(frt::Bundle { version, change }).unwrap();
                }
            }
            assert!(live.take_ended().is_empty());
        }
        let titles = table.rows(0..3).map(|(_, row)| row.title().to_owned());
        println!("{count}: {}", titles.collect::<Vec<_>>().join(", "));
    };
    match &*arguments[1] {
        "first" => {
            show(0);
            create(1, "Paint").unwrap();
            create(2, "Clean").unwrap();
            show(2);
            let again = create(2, "Clean").unwrap_err();
            println!("{again}");
            tasks.run(Finish { id: TaskId { space, id: 1 } }).unwrap();
            show(1);
        }
        "stores end" => {
            show(1);
            for id in 10..210 {
                create(id, "One of many").unwrap();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            show(201);
        }
        "stay" => return show(201),
        "panic" => panic!("on purpose"),
        other => panic!("{other}"),
    }
    std::process::exit(0);
}
"##;

fn it_changes_rows_in_its_sandbox(folder: &Path, config: &Path, app: &Path) {
    write_small_app(app);
    let source = std::fs::read_to_string(app.join("src/main.rs")).unwrap();
    let (commands, _) = source.split_once("#[frt::app]").unwrap();
    let source = commands.replace("use frt::{Action, App, Query,", "use frt::{App,");
    std::fs::write(app.join("src/main.rs"), source + WORK).unwrap();
    let project =
        "[app]\nname = \"Rows\"\nversion = 1\n\n[database.tasks]\ndefines = \"schema.sql\"\n";
    std::fs::write(app.join("frt.toml"), project).unwrap();
    build(config, app, &[]).success();

    let home = folder.join("home");
    let broker = broker(&home);
    let offer = broker.offer(app.join("target/frt/rows-1.frt")).unwrap();
    let id = broker.accept(offer, Choices::default()).unwrap();
    let database = broker.state().unwrap().databases[0].id;
    broker.create_space_numbered(database, 7).unwrap();
    let start = |part: &str| {
        let arguments = [part, "7"].map(Into::into).to_vec();
        broker.start_app_with(id, arguments, StdioMode::Piped)
    };
    let finished = |launch: u64| {
        let exit = broker.wait_exit(launch, Duration::from_secs(60)).unwrap();
        if exit.is_none() {
            // Its output ends together with it.
            broker.close_app(launch).unwrap();
        }
        let (out, err) = broker.take_app_output(launch);
        let exit = exit.unwrap_or_else(|| panic!("it does not end: {out}{err}"));
        assert!(exit.status.success(), "{exit:?}\n{out}\n{err}");
        out
    };
    assert_eq!(
        finished(start("first").unwrap()),
        "0: \n2: Paint, Clean\nthe row in 'tasks' exists already\n1: Clean\n"
    );

    // It only notices that some commands take longer.
    let launch = start("stores end").unwrap();
    let name: String = database.iter().map(|byte| format!("{byte:02x}")).collect();
    let mut stores = Vec::new();
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(300));
        let end = Instant::now() + Duration::from_secs(20);
        let store = loop {
            assert!(Instant::now() < end, "there is no new store");
            let store = broker.store_pid(&name).filter(|pid| !stores.contains(pid));
            if let Some(store) = store {
                break store;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // SAFETY: it only sends a signal to a process that this test has started.
        assert_eq!(unsafe { libc::kill(store as i32, libc::SIGKILL) }, 0);
        stores.push(store);
    }
    let out = finished(launch);
    assert_eq!(out, "1: Clean\n201: Clean, One of many, One of many\n");

    // It must not stay without its work.
    let launch = start("panic").unwrap();
    let exit = broker.wait_exit(launch, Duration::from_secs(60)).unwrap();
    assert_eq!(exit.expect("it still runs").status.code(), Some(101));

    // An app without anything to do ends when the user closes it.
    let launch = start("stay").unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(broker.app_phase(launch).unwrap(), Some(AppPhase::Running));
    broker.close_app(launch).unwrap();
    assert_eq!(finished(launch), "201: Clean, One of many, One of many\n");
    drop(broker);
    frt_package::remove_readonly_tree(&home).unwrap();
}
