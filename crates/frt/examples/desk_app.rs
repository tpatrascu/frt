//! The app that `tests/desk.rs` installs and shows on a desktop without a screen. Without a database,
//! because only its pane matters.

use std::process::ExitCode;

use frt::ui::{Column, Element, External3D, Label};
use frt::{Action, App, Cx};

fn hello(_: &mut Cx) -> impl Element<Action> + use<> {
    Column::new()
        .padding(16.0)
        .gap(8.0)
        .child(Label::new("Hello from the sandbox"))
        .child(External3D::new(1, 200.0, 100.0))
}

fn describe(app: &mut App) {
    app.pane("hello", hello);
}

fn main() -> ExitCode {
    frt::run(describe, &[])
}
