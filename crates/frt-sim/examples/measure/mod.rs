//! What the programs that measure have in common.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{Database, DbConfig, ExecBatch, IngestDelta};
use frt_sync::schema::Schema;
use frt_sync::tx_fdb::FdbStore;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Result<Self> {
        let name = format!("frt_times_{}_{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn open(path: &Path, cache_mib: usize, sync: bool) -> Result<Arc<Database>> {
    let mut config = DbConfig {
        sync_on_commit: sync,
        ..DbConfig::default()
    };
    config.buffer_pool_pages = cache_mib * 1024 * 1024 / config.page_size;
    Ok(Arc::new(Database::open(path, config)?))
}

/// Without this, the first commits would wait until the system has put on the disk what was just
/// written or copied, which can be gigabytes.
pub fn sync_disk() -> Result<()> {
    match Command::new("sync").status()?.success() {
        true => Ok(()),
        false => Err("sync has failed".into()),
    }
}

/// Files with the shared tables and so many rows in `tasks`, without a space.
pub fn load(
    dir: &Path,
    schema: &Schema,
    rows: u64,
    row: impl Fn(u64) -> Vec<fdb::Value>,
) -> Result<()> {
    let begin = Instant::now();
    let db = open(dir, 256, false)?;
    FdbStore::open_unsynced(Arc::clone(&db), schema.clone())?;
    let mut from = 0;
    while from < rows {
        let to = (from + 50_000).min(rows);
        let rows: Vec<_> = (from..to).map(&row).collect();
        let target = db.ingest_target("tasks")?;
        let weights = vec![1; rows.len()];
        let batch = rows_to_record_batch(target.schema(), &rows)?;
        let rows = ExecBatch::with_weights(batch, weights.into())?;
        let mut txn = db.begin_owned_txn();
        txn.apply_zset(&[IngestDelta { target, rows }])?;
        txn.commit()?;
        from = to;
    }
    db.checkpoint()?;
    drop(db);
    if rows >= 1_000_000 {
        let (time, mb) = (begin.elapsed(), size(dir)? / 1_000_000);
        println!("{rows} rows, {mb} MB, in {time:.1?}");
    }
    Ok(())
}

/// The bytes of all files below. A file can vanish meanwhile.
pub fn size(path: &Path) -> Result<u64> {
    let mut sum = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        sum += match entry.metadata() {
            Ok(data) if data.is_dir() => size(&entry.path()).unwrap_or(0),
            Ok(data) => data.len(),
            Err(_) => 0,
        };
    }
    Ok(sum)
}

/// The time that so many percent do not exceed.
pub fn part(sorted: &[Duration], percent: usize) -> Duration {
    sorted[(sorted.len() * percent / 100).min(sorted.len() - 1)]
}
