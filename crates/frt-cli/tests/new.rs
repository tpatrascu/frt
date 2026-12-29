//! `frt new` writes an app that compiles without a warning and passes its tests.

mod common;

use common::{TempDir, cargo, cargo_home, files, frt, new_app, run, target};

#[test]
fn a_new_app_works() {
    let folder = TempDir::new();
    let app = folder.0.join("my-tasks");
    new_app(&folder.0.join("config"), &app);
    for file in files(&app) {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("{{"), "{} has a place left", file.display());
    }

    let formatted = run(&mut cargo(&app), &["fmt", "--check"], "");
    formatted.success();
    let checked = [
        "clippy",
        "--offline",
        "--all-targets",
        "--",
        "--deny=warnings",
    ];
    run(&mut cargo(&app), &checked, "").success();
    let tested = run(&mut cargo(&app), &["test", "--offline"], "").success();
    assert!(!tested.err.contains("warning"), "{}", tested.err);
    assert!(tested.out.contains("3 passed"), "{}", tested.out);

    // The same with more orders in several processes, and a summary.
    let test = |arguments: &[&str]| {
        let mut command = frt(&folder.0.join("config"));
        command
            .current_dir(&app)
            .env("CARGO", env!("CARGO"))
            .env("CARGO_HOME", cargo_home())
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TARGET_DIR", target())
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .env_remove("RUSTFLAGS");
        run(&mut command, &[&["test"], arguments].concat(), "")
    };
    let more = test(&["--runs", "60"]).success();
    let summary = "\n1 test with devices, 60 runs, ";
    assert!(more.out.contains(summary), "{}", more.out);
    let none = test(&["a_finished_task"]).success();
    assert!(none.out.contains("No test with devices"), "{}", none.out);

    // Now the test expects something wrong.
    let file = app.join("tests/tasks.rs");
    let text = std::fs::read_to_string(&file).unwrap();
    let wrong = text.replace("Some(ana.id)", "Some(bob.id)");
    assert_ne!(wrong, text);
    std::fs::write(&file, wrong).unwrap();
    let failed = test(&["two_people"]);
    let how = "failed: frt test two_people_claim_the_same_task   (without any disturbance)";
    assert!(failed.out.contains(how), "{}", failed.out);
    let story = "Bob   claim_task(id: TaskId { space: 1, id: 1 }, me: 2)";
    assert!(failed.out.contains(story), "{}", failed.out);
    assert_eq!(failed.failure(), "not all tests have passed");
    std::fs::write(&file, text).unwrap();

    // Without the broker, it says where it belongs.
    let started = run(&mut cargo(&app), &["run", "--offline", "--quiet"], "");
    let text = "This app runs inside of FRT";
    assert!(!started.ok && started.err.contains(text), "{started:?}");
}

#[test]
fn nothing_is_overwritten() {
    let folder = TempDir::new();
    let new = |name: &str| run(frt(&folder.0).current_dir(&folder.0), &["new", name], "");
    std::fs::create_dir(folder.0.join("empty")).unwrap();
    new("empty").success();
    let before = files(&folder.0);
    let err = new("empty").failure();
    assert!(err.contains("not empty"), "{err}");
    for (name, reason) in [
        ("Tasks", "lower case"),
        ("test", "a meaning in Rust"),
        ("..", "no name"),
        ("--help", "no option"),
    ] {
        let err = new(name).failure();
        assert!(err.contains(reason), "{name}: {err}");
    }
    assert_eq!(files(&folder.0), before);
}

/// The macros write the name that the app has given to the library.
#[test]
fn the_library_can_have_another_name() {
    let folder = TempDir::new();
    let app = folder.0.join("renamed");
    new_app(&folder.0.join("config"), &app);
    for path in [
        "src/lib.rs",
        "src/queries.rs",
        "src/commands.rs",
        "Cargo.toml",
    ] {
        let path = app.join(path);
        let text = std::fs::read_to_string(&path).unwrap();
        // Without the screen, there is less to compile.
        let text = text
            .replace("pub mod screens;", "")
            .replace("frt::", "toolkit::")
            .replace(
                "frt = {",
                "toolkit = { package = \"frt\", default-features = false,",
            );
        std::fs::write(&path, text).unwrap();
    }
    let checked = ["check", "--offline", "--lib"];
    let checked = run(&mut cargo(&app), &checked, "").success();
    assert!(!checked.err.contains("warning"), "{}", checked.err);
}
