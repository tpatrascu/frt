//! `frt new` writes an app that compiles without a warning and passes its tests.

mod common;

use common::{TempDir, cargo, files, frt, new_app, run};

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
    assert!(tested.out.contains("2 passed"), "{}", tested.out);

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
