//! The two databases that a run can use.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use fdb::{Database, DbConfig};
use frt_sync::errors::Result;
use frt_sync::schema::Schema;
use frt_sync::tx::Tx;
use frt_sync::tx_fdb::{FdbStore, FdbTx};
use frt_sync::tx_mem::MemTx;

use crate::reference::Tables;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Memory,
    Fdb,
}

impl StoreKind {
    pub fn name(self) -> &'static str {
        match self {
            StoreKind::Memory => "memory",
            StoreKind::Fdb => "fdb",
        }
    }
}

/// A database whose rows can be compared with the simple version.
pub trait Store: Tx {
    fn all_rows(&self) -> Result<Tables>;
}

impl Store for MemTx<'_> {
    fn all_rows(&self) -> Result<Tables> {
        Ok(self.rows().clone())
    }
}

impl Store for FdbTx<'_> {
    fn all_rows(&self) -> Result<Tables> {
        FdbTx::all_rows(self)
    }
}

/// A new directory that is deleted in the end.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_sim_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a directory for temporary files");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn open(path: &Path, schema: &Schema) -> Result<FdbStore> {
    let config = DbConfig {
        // Only a power failure makes a difference, and the runs do not simulate one.
        sync_on_commit: false,
        ..DbConfig::default()
    };
    FdbStore::open(Arc::new(Database::open(path, config)?), schema.clone())
}
