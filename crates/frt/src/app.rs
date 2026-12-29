//! The app as a whole, from its start to its end.

use std::hint::black_box;
use std::process::ExitCode;

use frt_app::marks;

use crate::connection;
#[cfg(feature = "ui")]
use crate::pane::{Build, Cx, Pane};

/// What an app offers. Its function with `#[frt::app]` fills it in.
#[derive(Default)]
pub struct App {
    #[cfg(feature = "ui")]
    panes: Vec<(&'static str, Build)>,
}

#[cfg(feature = "ui")]
impl App {
    /// Add a pane. The function describes its elements, and runs again for each window with it.
    ///
    /// # Panics
    ///
    /// If there is a pane with this name already.
    pub fn pane<E: frt_ui::Element<crate::Action>>(
        &mut self,
        name: &'static str,
        build: impl Fn(&mut Cx) -> E + 'static,
    ) {
        let is_known = self.panes.iter().any(|(known, _)| *known == name);
        assert!(!is_known, "the pane '{name}' is there twice");
        let build = move |cx: &mut Cx| frt_ui::build_ui(build(cx));
        self.panes.push((name, Box::new(build)));
    }

    /// Build a pane for a space, as the runtime does when the user opens it.
    pub fn open(&self, name: &str, space: u64, me: u64) -> Option<Pane> {
        let (_, build) = self.panes.iter().find(|(known, _)| *known == name)?;
        Some(Pane::build(build, space, me))
    }
}

/// `#[frt::app]` calls this in `main`. It returns when the runtime ends the app.
#[doc(hidden)]
pub fn run(describe: fn(&mut App)) -> ExitCode {
    let mut app = App::default();
    describe(&mut app);
    // The runtime knows each query by its number, which follows from this list.
    marks::program();
    let ended = connection::until_closed();
    // The runtime does not open panes yet. `frt build` must still see that they can be opened, since
    // whatever nobody can call is left out of the program, together with its rights.
    black_box(&mut app);
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{text}");
            ExitCode::FAILURE
        }
    }
}
