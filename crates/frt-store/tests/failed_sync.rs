//! What is left after a power failure if a sync has failed before.
//!
//! `fsync`, `fdatasync` and the functions that write are replaced for this program. They keep what
//! has reached the disk as an image of its own. A sync that fails behaves as on Linux: the pages
//! that it did not write count as clean afterwards, so the next sync succeeds without them, unless
//! somebody writes them again.
#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::collections::{BTreeSet, HashMap};
use std::ffi::{c_int, c_void};
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};

use frt_store::answer::Answer;
use frt_store::app::{App, Query};
use frt_store::batch::{BatchStep, ChangeBatch, Pending, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

const PAGE: u64 = 4096;

struct Image {
    /// Keeps the inode from being used for another file.
    file: File,
    /// What has reached the disk.
    disk: Vec<u8>,
    /// The pages that the next sync has to write.
    dirty: BTreeSet<u64>,
}

/// The files of one database.
struct Disk {
    dir: PathBuf,
    /// The start of the name of the file whose sync fails, or `.` for the directory, and how many
    /// syncs of it succeed before. `None` after the failure.
    fail: Option<(&'static str, usize)>,
    /// By inode.
    files: HashMap<u64, Image>,
    /// The inode of `wal.log` after a power failure.
    log: u64,
    /// The one at the last sync of the directory, even if it failed.
    synced_log: u64,
}

/// With their directories, so that nothing has to lock the disk of another test, or its own when a
/// failed assertion is printed.
static DISKS: RwLock<Vec<(PathBuf, Arc<Mutex<Disk>>)>> = RwLock::new(Vec::new());
/// Whether anything is watched. Threads write also when a test does not run.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// The disk of a file, its path and its inode.
fn watched(fd: c_int) -> Option<(Arc<Mutex<Disk>>, PathBuf, u64)> {
    if !ACTIVE.load(SeqCst) {
        return None;
    }
    let path = std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()?;
    let disks = DISKS.read().unwrap();
    let (_, disk) = disks.iter().find(|(dir, _)| path.starts_with(dir))?;
    let ino = path.metadata().ok()?.ino();
    Some((Arc::clone(disk), path, ino))
}

impl Disk {
    fn image(&mut self, path: &Path, ino: u64) -> &mut Image {
        self.files.entry(ino).or_insert_with(|| Image {
            file: File::open(path).unwrap(),
            disk: Vec::new(),
            dirty: BTreeSet::new(),
        })
    }

    /// Returns whether the next sync of this file fails.
    fn fails(&mut self, name: &str) -> bool {
        match &mut self.fail {
            Some((start, 0)) if name.starts_with(*start) => {
                self.fail = None;
                true
            }
            Some((start, skip)) if name.starts_with(*start) => {
                *skip -= 1;
                false
            }
            _ => false,
        }
    }

    /// Returns whether it succeeds.
    fn sync(&mut self, path: &Path, ino: u64) -> bool {
        if path == self.dir {
            let fails = self.fails(".");
            let now = path.join("wal.log").metadata().map_or(0, |log| log.ino());
            // After a failure, only another rename would be written.
            if now != self.synced_log {
                self.synced_log = now;
                if !fails {
                    self.log = now;
                }
            }
            return !fails;
        }
        let fails = self.fails(path.file_name().unwrap().to_str().unwrap());
        if path.is_file() {
            let image = self.image(path, ino);
            let len = image.file.metadata().unwrap().len();
            // The size is not part of a page.
            image.disk.resize(len as usize, 0);
            for at in std::mem::take(&mut image.dirty) {
                let end = len.min(at + PAGE);
                if !fails && at < end {
                    let page = &mut image.disk[at as usize..end as usize];
                    image.file.read_exact_at(page, at).unwrap();
                }
            }
        }
        !fails
    }
}

/// Nothing here depends on the real disk, so a sync that succeeds does nothing else.
fn sync(fd: c_int) -> c_int {
    if let Some((disk, path, ino)) = watched(fd)
        && !disk.lock().unwrap().sync(&path, ino)
    {
        // SAFETY: always points to the `errno` of this thread.
        unsafe { *libc::__errno_location() = libc::EIO };
        return -1;
    }
    0
}

/// # Safety
/// As for `fdatasync` of the C library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fdatasync(fd: c_int) -> c_int {
    sync(fd)
}

/// # Safety
/// As for `fsync` of the C library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsync(fd: c_int) -> c_int {
    sync(fd)
}

/// Do `write`, which writes `len` bytes at `at`, and remember which pages have to be synced.
fn track(fd: c_int, at: i64, len: usize, write: impl FnOnce() -> isize) -> isize {
    let Some((disk, path, ino)) = watched(fd).filter(|(_, path, _)| path.is_file()) else {
        return write();
    };
    // Not between the write and a sync.
    let mut disk = disk.lock().unwrap();
    let written = write();
    if written > 0 {
        assert!(written as usize <= len);
        let (first, last) = (at as u64 / PAGE, (at as u64 + written as u64 - 1) / PAGE);
        let pages = (first..=last).map(|page| page * PAGE);
        disk.image(&path, ino).dirty.extend(pages);
    }
    written
}

/// # Safety
/// As for `write` of the C library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write(fd: c_int, buf: *const c_void, len: usize) -> isize {
    // SAFETY: has no requirements. It fails for a pipe, which is not watched anyway.
    let at = match ACTIVE.load(SeqCst) {
        true => unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) },
        false => 0,
    };
    // SAFETY: the caller promises that `buf` is valid for `len` bytes.
    track(fd, at, len, || unsafe {
        libc::syscall(libc::SYS_write, fd, buf, len) as isize
    })
}

/// # Safety
/// As for `pwrite64` of the C library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pwrite64(fd: c_int, buf: *const c_void, len: usize, at: i64) -> isize {
    // SAFETY: as in `write`.
    track(fd, at, len, || unsafe {
        libc::syscall(libc::SYS_pwrite64, fd, buf, len, at) as isize
    })
}

static ME: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(1));
const APP: AppId = AppId(1);
const COLUMNS: [&str; 3] = ["space", "id", "n"];

fn schema() -> StoreSchema {
    let types = [ColumnType::UInt64, ColumnType::UInt64, ColumnType::Int64];
    let columns = COLUMNS
        .iter()
        .zip(types)
        .map(|(name, ty)| Column {
            name: (*name).into(),
            ty,
            nullable: false,
            indexable: true,
        })
        .collect();
    let table = Table {
        name: "tasks".into(),
        columns,
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    StoreSchema::new(Schema::new(vec![table], vec![]).unwrap(), Defaults::new()).unwrap()
}

fn grant() -> Grant {
    let names = COLUMNS.map(String::from).to_vec();
    Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names.clone(),
            update: names[2..].to_vec(),
            insert: names,
            delete: true,
            condition: None,
        }],
        limits: Limits::default(),
    }
}

fn queries() -> Vec<Query> {
    vec![Query::new("SELECT id, n FROM tasks", &[])]
}

fn row(op: Op, id: u64, set: Option<i64>, add: Option<i64>) -> BatchStep {
    BatchStep::Row(RowStep {
        table: "tasks".into(),
        op,
        key: vec![Value::UInt64(7), Value::UInt64(id)],
        set: set
            .map(|n| ("n".into(), Value::Int64(n)))
            .into_iter()
            .collect(),
        add: add.map(|n| ("n".into(), n)).into_iter().collect(),
        expect: vec![],
    })
}

/// Batch 1 creates the counter. Each later one adds 1 to it and a row of its own.
fn batch(number: u64) -> ChangeBatch {
    let steps = match number {
        1 => vec![row(Op::Insert, 0, Some(1), None)],
        _ => vec![
            row(Op::Update, 0, None, Some(1)),
            row(Op::Insert, number, Some(0), None),
        ],
    };
    ChangeBatch { steps }
}

fn submit(app: &App, number: u64) -> Result<(), Answer> {
    match app
        .submit(5, number, batch(number))
        .and_then(Pending::wait)?
    {
        Submitted::Committed { .. } => Ok(()),
        other => panic!("{number}: {other:?}"),
    }
}

/// How many batches the database has.
fn count(app: &App) -> u64 {
    let mut rows = Vec::new();
    let mut found = app.query(0, &[], u64::MAX).unwrap();
    while let Some(batch) = found.next_batch() {
        batch.unwrap().append_rows(&mut rows).unwrap();
    }
    let counter = rows.iter().find(|row| row[0] == fdb::Value::UInt64(0));
    // Each batch has added a row, and 1 to the counter.
    assert_eq!(counter.unwrap()[1], fdb::Value::Int64(rows.len() as i64));
    rows.len() as u64
}

struct Watched {
    base: PathBuf,
    dir: PathBuf,
    disk: Arc<Mutex<Disk>>,
}

impl Drop for Watched {
    fn drop(&mut self) {
        let mut disks = DISKS.write().unwrap();
        disks.retain(|(_, disk)| !Arc::ptr_eq(disk, &self.disk));
        ACTIVE.store(!disks.is_empty(), SeqCst);
        drop(disks);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Watched {
    fn new(name: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("frt_failed_sync_{name}_{}", std::process::id()));
        std::fs::create_dir_all(base.join("db")).unwrap();
        let dir = base.join("db").canonicalize().unwrap();
        let disk = Arc::new(Mutex::new(Disk {
            dir: dir.clone(),
            fail: None,
            files: HashMap::new(),
            log: 0,
            synced_log: 0,
        }));
        DISKS
            .write()
            .unwrap()
            .push((dir.clone(), Arc::clone(&disk)));
        ACTIVE.store(true, SeqCst);
        Self { base, dir, disk }
    }

    fn has_failed(&self) -> bool {
        self.disk.lock().unwrap().fail.is_none()
    }

    /// The files after a power failure now, or after the process was only killed.
    fn copy(&self, power: bool) -> PathBuf {
        let to = self.base.join(if power { "power" } else { "killed" });
        let _ = std::fs::remove_dir_all(&to);
        self.copy_dir(&self.dir, &to, &self.disk.lock().unwrap(), power);
        to
    }

    fn copy_dir(&self, from: &Path, to: &Path, disk: &Disk, power: bool) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let path = entry.unwrap().path();
            let to = to.join(path.file_name().unwrap());
            if path.is_dir() {
                self.copy_dir(&path, &to, disk, power);
                continue;
            }
            let mut ino = path.metadata().unwrap().ino();
            if power && path == self.dir.join("wal.log") {
                ino = disk.log;
            }
            let bytes = match disk.files.get(&ino) {
                Some(file) if power => file.disk.clone(),
                _ => std::fs::read(&path).unwrap(),
            };
            std::fs::write(to, bytes).unwrap();
        }
    }
}

fn open(dir: &Path, signal: Option<mpsc::Sender<()>>) -> Store {
    let settings = Settings {
        housekeeping_pause: Duration::from_millis(40),
        batch_time: Duration::from_secs(20),
        log: Arc::new(|_, _| {}),
        on_reopen: signal.map(|signal| {
            Arc::new(move || signal.send(()).unwrap()) as Arc<dyn Fn() + Send + Sync>
        }),
        ..Settings::default()
    };
    Store::open(dir, schema(), ME.clone(), settings).unwrap()
}

/// The database after a power failure, or after the process was only killed, has the `saved`
/// batches. The next one may be there too if its answer was `Closed`.
fn check(disk: &Watched, saved: u64, or_next: bool) {
    for power in [false, true] {
        let store = open(&disk.copy(power), None);
        let app = store.open_app(APP, queries().as_slice()).unwrap();
        let found = count(&app);
        let right = found == saved || (or_next && found == saved + 1);
        assert!(right, "power {power}: {found} of {saved}");
        // The app does not know whether the refused batch was saved, so it sends it again.
        for number in [saved + 1, saved + 1, saved + 2] {
            assert_eq!(submit(&app, number), Ok(()));
        }
        assert_eq!(count(&app), saved + 2);
        assert!(!store.needs_reopening());
    }
}

/// Write until the sync of `file` after `skip` others fails.
fn fail(file: &'static str, skip: usize) {
    let disk = Watched::new(&format!("{}_{skip}", file.replace('.', "_")));
    let (signal, signalled) = mpsc::channel();
    let store = open(&disk.dir, Some(signal));
    store
        .create_test_space(7, TestSpace::at(&Identity::for_tests(2), &ME))
        .unwrap();
    store
        .pretend_role(7, ME.person(), Some(Role::Writer))
        .unwrap();
    let app = store.install(APP, &grant(), queries().as_slice()).unwrap();
    submit(&app, 1).unwrap();
    disk.disk.lock().unwrap().fail = Some((file, skip));

    let is_final = file != "wal.checkpoint";
    let mut saved = 1;
    while saved < 40 && !(is_final && disk.has_failed()) {
        let before = store.housekeeping().checkpoints;
        match submit(&app, saved + 1) {
            Ok(()) => saved += 1,
            Err(answer) => {
                assert_eq!(answer, Answer::Closed);
                break;
            }
        }
        // Now and then, wait until housekeeping has begun a new log.
        let end = Instant::now() + Duration::from_secs(10);
        while saved % 3 == 0 && !disk.has_failed() && store.housekeeping().checkpoints == before {
            assert!(Instant::now() < end, "no checkpoint");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(disk.has_failed(), "{file} {skip}");

    if is_final {
        // Without another batch, also if it was housekeeping that failed.
        let signal = signalled.recv_timeout(Duration::from_secs(10));
        assert_eq!(signal, Ok(()), "{file} {skip}");
        assert_eq!(submit(&app, saved + 1), Err(Answer::Closed));
    } else {
        assert_eq!(saved, 40);
        submit(&app, saved + 1).unwrap();
        saved += 1;
    }
    assert_eq!(store.needs_reopening(), is_final);
    assert_eq!(count(&app), saved);
    drop((app, store));
    assert_eq!(signalled.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    check(&disk, saved, is_final);
}

#[test]
fn saved_batches_survive_a_failed_sync_of_the_log() {
    (0..18).for_each(|skip| fail("wal.log", skip));
}

#[test]
fn saved_batches_survive_a_failed_sync_of_the_data_file() {
    (0..5).for_each(|skip| fail("data.pax", skip));
}

#[test]
fn saved_batches_survive_a_failed_sync_of_the_directory() {
    (0..4).for_each(|skip| fail(".", skip));
}

/// It has not replaced the old log yet, so that one stays in use.
#[test]
fn the_store_goes_on_after_a_failed_sync_of_a_new_log() {
    (0..2).for_each(|skip| fail("wal.checkpoint", skip));
}
