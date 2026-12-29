//! What an app does on one device.

use std::rc::Rc;

use frt_app::{
    Bundle, Change, Command, CommandError, LiveQuery, LiveTable, Result, Saved, SingleQuery,
    StoreError, Timestamp,
};

use crate::world::World;

/// An app on the device of a person. All clones are the same device.
#[derive(Clone)]
pub struct Device {
    /// The space that it is about.
    pub space: u64,
    /// Stands for the person, as `me` does on a screen.
    pub id: u64,
    pub(crate) node: usize,
    /// Its number on the device.
    pub(crate) app: usize,
    pub(crate) world: Rc<World>,
}

impl Device {
    pub(crate) fn new(world: &Rc<World>, node: usize, space: u64) -> Self {
        Self {
            space,
            id: node as u64 + 1,
            node,
            app: 0,
            world: Rc::clone(world),
        }
    }

    /// Run a command and wait until it is saved on this device. The others do not know it yet.
    #[track_caller]
    pub fn run<C: Command>(&self, command: C) -> Result<Saved> {
        self.world.run(self.node, self.app, command)
    }

    /// The rows of a live query as they are on this device now.
    #[track_caller]
    pub fn table<Q: LiveQuery>(&self, query: Q) -> Result<LiveTable<Q>> {
        let app = self.world.reading(self.node, self.app);
        let found = app.backend.snapshot(&query);
        let (version, change) = found.map_err(|err| app.explain(err.into()))?;
        let mut table = LiveTable::new();
        let applied = table.apply_bundle(Bundle { version, change });
        applied.unwrap_or_else(|err| panic!("{} has wrong rows: {err}", Q::INFO.name));
        Ok(table)
    }

    /// Run a `query!`, and make something of each row.
    #[track_caller]
    pub fn read<Q: SingleQuery, T>(
        &self,
        query: Q,
        mut row: impl FnMut(Q::Item<'_>) -> T,
    ) -> Result<Vec<T>> {
        let app = self.world.reading(self.node, self.app);
        let found = app.backend.snapshot(&query);
        let (_, change) = found.map_err(|err| app.explain(err.into()))?;
        let batches = match change {
            Change::Snapshot(batches) => batches,
            _ => Vec::new(),
        };
        let mut found = Vec::new();
        for batch in &batches {
            let batch = &batch.rows.batch;
            found.extend((0..batch.num_rows()).map(|no| row(Q::item(batch, no))));
        }
        Ok(found)
    }

    /// Whether its store is running. A rule of [`Test::always`](crate::Test::always) cannot read the
    /// rows of a device that the test has stopped.
    pub fn is_running(&self) -> bool {
        self.world.is_running(self.node)
    }

    /// The time, as the clock of this device has it. For commands that get the time, because the real
    /// one would be different in each run.
    pub fn now(&self) -> Timestamp {
        let ms = self.world.now_of(self.node);
        Timestamp(i64::try_from(ms * 1_000).unwrap_or(i64::MAX))
    }
}

impl crate::world::App {
    /// The app was installed without the queries that it has no right to. So the store does not know
    /// them, but the developer has to hear why.
    pub(crate) fn explain(&self, error: CommandError) -> CommandError {
        match error {
            CommandError::Store(StoreError::NotFound) if !self.refused.is_empty() => {
                eprintln!("{} has no right to everything in this program:", self.name);
                self.refused.iter().for_each(|text| eprintln!("  {text}"));
                CommandError::Store(StoreError::Denied)
            }
            other => other,
        }
    }
}
