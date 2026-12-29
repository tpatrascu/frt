//! The panes that the user sees, each with a channel to the UI service.

use std::time::Duration;

use frt_app::{BatchId, LiveQueries};
use frt_ui::remote::{self, PaneError, RemotePane};
use frt_ui::{CpuLayerRenderer, Font, FrameSource, HostConfig, TakeOutcome};

use crate::connection::Wanted;
use crate::database::Running;
use crate::pane::{Pane, PaneRows};
use crate::{Action, App};

/// Before the UI service has said how large the pane is.
const FIRST_SIZE: (u32, u32) = (960, 640);

struct Window {
    pane: u64,
    remote: RemotePane<Action>,
    /// `None` if the pane shows no rows.
    rows: Option<PaneRows>,
}

pub struct Windows<'a> {
    app: &'a App,
    running: &'a Running,
    /// Mapped once, for all panes.
    fonts: Option<Vec<Font>>,
    open: Vec<Window>,
}

impl<'a> Windows<'a> {
    pub fn new(app: &'a App, running: &'a Running) -> Self {
        Self {
            app,
            running,
            fonts: None,
            open: Vec::new(),
        }
    }

    pub fn open(&mut self, wanted: Wanted) {
        if let Some(window) = self.open.iter_mut().find(|it| it.pane == wanted.pane) {
            // The UI service has started again. For the app, the pane is still the same.
            window.remote.reconnect(wanted.channel);
            return;
        }
        let name = match wanted.kind.as_str() {
            "" => self.app.first_pane(),
            kind => Some(kind),
        };
        // Without a space, there are no rows, but the pane can already be seen.
        let space = wanted.space.unwrap_or_default();
        let Some(pane) = name.and_then(|name| self.app.open(name, space, wanted.me)) else {
            // The UI service sees that there is nothing to show.
            wanted.channel.close();
            return;
        };
        let fonts = match &self.fonts {
            Some(fonts) => fonts.clone(),
            None => match remote::fonts(&wanted.channel) {
                Ok(fonts) => self.fonts.insert(fonts).clone(),
                // The same pane comes again with another channel.
                Err(_) => return,
            },
        };
        let rows = self.follow(&pane);
        let config = HostConfig::new(FIRST_SIZE.0, FIRST_SIZE.1, fonts);
        let renderer = CpuLayerRenderer::new(Some(frt_ui::BACKGROUND_COLOR));
        self.open.push(Window {
            pane: wanted.pane,
            remote: RemotePane::new(pane.into_driver(config, renderer), wanted.channel),
            rows,
        });
    }

    /// All queries of a pane belong to the same database.
    fn follow(&self, pane: &Pane) -> Option<PaneRows> {
        let first = pane.live().first()?;
        let queries: LiveQueries = self.running.with_query(&first.query)?.take_live()?;
        let rows = pane.follow(queries);
        rows.map_err(|err| eprintln!("the pane cannot follow its rows: {err}"))
            .ok()
    }

    /// Draw whatever has changed.
    pub fn turn(&mut self) {
        for window in &mut self.open {
            if window.rows.as_mut().is_some_and(PaneRows::has_news) {
                window.remote.driver_mut().notify_changed();
            }
            let done = match &mut window.rows {
                Some(rows) => window.remote.turn(rows),
                None => window.remote.turn(&mut NoRows),
            };
            match done {
                // A new channel follows, or the app ends.
                Ok(()) | Err(PaneError::Closed) => {}
                Err(err) => eprintln!("a pane cannot be shown: {err}"),
            }
        }
    }
}

struct NoRows;

impl FrameSource for NoRows {
    fn take(&mut self, _: &[BatchId], _: Duration) -> TakeOutcome {
        TakeOutcome::NoChanges
    }
}
