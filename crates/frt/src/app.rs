//! The app as a whole, from its start to its end.

use std::panic::{self, AssertUnwindSafe};
use std::process::{self, ExitCode};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread;
use std::time::Duration;

use frt_app::marks;

use crate::connection::{Broker, Said};
use crate::database::{DatabaseInfo, Running};
#[cfg(feature = "ui")]
use crate::pane::{Build, Cx, Pane};
#[cfg(feature = "ui")]
use crate::windows::Windows;

/// What an app offers. Its function with `#[frt::app]` fills it in.
#[derive(Default)]
pub struct App {
    #[cfg(feature = "ui")]
    panes: Vec<(&'static str, Build)>,
    on_start: Vec<Work>,
}

/// The code of a program whose main thread has panicked.
const PANICKED: i32 = 101;

type Work = Box<dyn FnOnce(&Running) + Send>;

impl App {
    /// Do something when the app starts, on a thread of its own. The app goes on afterwards, until the
    /// user closes it. If this work panics, the app ends.
    ///
    /// ```no_run
    /// # mod schema { pub const SCHEMA: frt::Schema = frt::Schema { path: "", id: "", text: "", tables: &[] }; }
    /// # fn clean_up(app: &mut frt::App) {
    /// app.on_start(|running| {
    ///     let tasks = running.database(&schema::SCHEMA);
    ///     // tasks.run(DeleteOld { days: 30 })
    ///     # _ = tasks;
    /// });
    /// # }
    /// ```
    pub fn on_start(&mut self, work: impl FnOnce(&Running) + Send + 'static) {
        self.on_start.push(Box::new(work));
    }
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

    pub(crate) fn first_pane(&self) -> Option<&'static str> {
        self.panes.first().map(|(name, _)| *name)
    }

    /// Build a pane for a space, as the runtime does when the user opens it.
    pub fn open(&self, name: &str, space: u64, me: u64) -> Option<Pane> {
        let (_, build) = self.panes.iter().find(|(known, _)| *known == name)?;
        Some(Pane::build(build, space, me))
    }
}

/// `#[frt::app]` calls this in `main`. It returns when the runtime ends the app.
#[doc(hidden)]
pub fn run(describe: fn(&mut App), databases: &[DatabaseInfo]) -> ExitCode {
    let mut app = App::default();
    describe(&mut app);
    // The runtime knows each query by its number, which follows from this list.
    marks::program();
    match until_stopped(app, databases) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{text}");
            ExitCode::FAILURE
        }
    }
}

fn until_stopped(mut app: App, databases: &[DatabaseInfo]) -> Result<(), String> {
    // One is enough, however much has come meanwhile.
    let (wake, news) = sync_channel(1);
    let broker = Broker::connect(move || _ = wake.try_send(()))?;
    let running = Arc::new(Running::new(&broker, databases));
    for work in std::mem::take(&mut app.on_start) {
        let running = Arc::clone(&running);
        let thread = thread::Builder::new().name("frt-start".into());
        let started = thread.spawn(move || {
            if panic::catch_unwind(AssertUnwindSafe(|| work(&running))).is_err() {
                // Without this work, the app would only seem to run.
                process::exit(PANICKED);
            }
        });
        started.map_err(|err| format!("the app cannot start its threads: {err}"))?;
    }
    let time = serve(&app, &broker, &running, &news);
    // What the user has started is saved. Other work ends with the process.
    running.finish(time);
    Ok(())
}

/// Sleep until there is something to do, and do it, until the app has to end. Returns how much time
/// it has to save.
#[cfg_attr(not(feature = "ui"), expect(unused_variables))]
fn serve(app: &App, broker: &Broker, running: &Running, news: &Receiver<()>) -> Duration {
    #[cfg(feature = "ui")]
    let mut windows = Windows::new(app, running);
    loop {
        while let Some(said) = broker.next() {
            match said {
                Said::Stop(time) => return time,
                #[cfg(feature = "ui")]
                Said::Pane(wanted) => windows.open(wanted),
            }
        }
        #[cfg(feature = "ui")]
        windows.turn();
        if news.recv().is_err() {
            return Duration::ZERO;
        }
    }
}
