//! Tests of an app, as ordinary `cargo test`, without a window and without the broker.
//!
//! Each device has a real store. So a test uses the same commands and queries as the app, and gets
//! the same conflicts. The devices do not exchange anything yet.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use frt_app::store_backend::{StoreBackend, StorePackage};
use frt_app::{
    Backend, Bundle, Change, Command, LiveQuery, LiveTable, Result, Saved, Schema, SingleQuery,
    execute,
};
use frt_app_schema::AppSchema;
use frt_store::app_schema::store_schema;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::own::{Identity, Role};
use frt_store::store::{Settings, Store};
use frt_sync::crypto::{DeviceSecret, PersonSecret};
use frt_sync::identity::DeviceCert;

/// The app of a test, and its devices.
pub struct Test {
    schema: Schema,
    package: StorePackage,
    devices: u32,
}

impl Test {
    /// `schema!` makes the constant `SCHEMA`. The store gets all queries and statements that this
    /// program contains.
    pub fn new(schema: Schema) -> Self {
        Self {
            schema,
            package: StorePackage::of_program(schema.id),
            devices: 0,
        }
    }

    /// The device of another person, with an empty space.
    ///
    /// # Panics
    ///
    /// If the store refuses the app, with the reason.
    #[track_caller]
    pub fn device(&mut self) -> Device {
        self.devices += 1;
        Device::new(&self.schema, &self.package, self.devices)
    }
}

/// One device with its own store. Dropping it deletes everything.
pub struct Device {
    /// The space that the person can write to.
    pub space: u64,
    /// The person.
    pub me: u64,
    app: Arc<StoreBackend>,
    // The store closes before its folder is deleted.
    _store: Store,
    _folder: Folder,
}

/// All devices have the same one.
const SPACE: u64 = 1;
const APP: AppId = AppId(1);

/// Real keys that everybody knows, another person and device for each number.
fn identity(number: u32) -> Identity {
    let mut seed = [0; 32];
    seed[..4].copy_from_slice(&number.to_le_bytes());
    let person = PersonSecret::from_seed(seed);
    let cert = DeviceCert::for_device(&person, &DeviceSecret::from_seed(seed));
    Identity::new(seed, cert).expect("the certificate of this device")
}

impl Device {
    #[track_caller]
    fn new(schema: &Schema, package: &StorePackage, number: u32) -> Self {
        let folder = Folder::new();
        let me = identity(number);
        let tables = AppSchema::parse(schema.text).and_then(|schema| store_schema(&schema));
        let tables = tables.unwrap_or_else(|err| panic!("{}: {err}", schema.path));
        let shared: Vec<_> = (tables.tables().tables())
            .map(|(_, table)| table.name.clone())
            .collect();
        let grant = everything(schema, &shared);
        let store = Store::open_unsynced(&folder.0, tables, me.clone(), Settings::default());
        let store = store.unwrap_or_else(|err| panic!("the store does not open: {err}"));
        let app = store.install(APP, &grant, package.for_store());
        let app = app.unwrap_or_else(|err| panic!("the store refuses the app: {err}"));
        store.create_space(SPACE, me.device()).expect("a new space");
        let role = store.set_role(SPACE, me.person(), Some(Role::Writer));
        role.expect("a role in the new space");
        Self {
            space: SPACE,
            me: number.into(),
            app: Arc::new(StoreBackend::new(app, package.clone(), 1)),
            _store: store,
            _folder: folder,
        }
    }

    /// Run a command and wait until it is saved.
    pub fn run<C: Command>(&self, command: C) -> Result<Saved> {
        execute(&(Arc::clone(&self.app) as Arc<dyn Backend>), &command)
    }

    /// The rows of a live query as they are now.
    pub fn table<Q: LiveQuery>(&self, query: Q) -> Result<LiveTable<Q>> {
        let (version, change) = self.app.snapshot(&query)?;
        let mut table = LiveTable::new();
        let applied = table.apply_bundle(Bundle { version, change });
        applied.unwrap_or_else(|err| panic!("{} has wrong rows: {err}", Q::INFO.name));
        Ok(table)
    }

    /// Run a `query!`, and make something of each row.
    pub fn read<Q: SingleQuery, T>(
        &self,
        query: Q,
        mut row: impl FnMut(Q::Item<'_>) -> T,
    ) -> Result<Vec<T>> {
        let (_, change) = self.app.snapshot(&query)?;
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
}

/// All rights to the shared tables.
fn everything(schema: &Schema, shared: &[String]) -> Grant {
    let tables = schema.tables.iter();
    let tables = tables.filter(|table| shared.iter().any(|name| name == table.name));
    let tables = tables.map(|table| {
        let names = |with_key: bool| {
            let columns = table.columns.iter().enumerate();
            let columns = columns.filter(|(no, _)| with_key || !table.key.contains(no));
            columns.map(|(_, column)| column.name.to_owned()).collect()
        };
        TableGrant {
            table: table.name.into(),
            read: names(true),
            insert: names(true),
            update: names(false),
            delete: true,
            condition: None,
        }
    });
    Grant {
        spaces: None,
        tables: tables.collect(),
        limits: Limits::default(),
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_test_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a temporary folder");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}
