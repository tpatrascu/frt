//! `frt build` with the app that `frt new` creates.

mod common;

use common::{TempDir, frt, new_app, run, target};

#[test]
fn the_needs_of_a_new_app_are_those_written_by_hand() {
    let folder = TempDir::new();
    let (config, app) = (folder.0.join("config"), folder.0.join("tasks"));
    new_app(&config, &app);
    let mut command = frt(&config);
    command
        .current_dir(&app)
        .env("CARGO", env!("CARGO"))
        .env("CARGO_HOME", common::cargo_home())
        .env("CARGO_TARGET_DIR", target())
        // Only so that the test ends sooner.
        .env("CARGO_PROFILE_FRT_PACKAGE_OPT_LEVEL", "1");
    let ran = run(&mut command, &["build"], "").success();
    let expected = "  needs    read tasks(space, id, title, done, owner)
           insert tasks(space, id, title)
           update tasks(done, owner)
  queries  2 live, 1 other, 0 statements
";
    assert_eq!(ran.out, expected, "{}", ran.err);
}
