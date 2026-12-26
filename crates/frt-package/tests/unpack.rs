//! Integration tests for Phase C safe unpacking (`unpack.rs`):
//! - staging creation (`apps/.staging-<random>` `0700` on same FS as `apps/` `0700`),
//! - component-wise `mkdirat` + `openat(..., O_NOFOLLOW)` and leaf `O_CREAT | O_EXCL | O_NOFOLLOW`,
//! - deterministic `fchmod` (`0555` for dirs & `bin/app`, `0444` for everything else) + batch sync,
//! - atomic commit rename to `apps/<hash>` + `EEXIST`/`ENOTEMPTY` deduplication,
//! - symlink & hardlink attacks (intermediate dir, leaf file, entry 0, dangling symlink, hardlink),
//! - failure cleanup (corrupt hashes, truncated, trailing bytes, mid-stream I/O error),
//! - `remove_readonly_tree` and `cleanup_apps_dir` on read-only trees without following symlinks,
//! - bounded-FD overflow batch syncing on > 256 files.

use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use frt_package::{
    Entry, EntrySink, PackageError, PackageReader, READONLY_EXEC_MODE, READONLY_FILE_MODE,
    STAGING_PREFIX, SigningKey, UnpackSink, WRITABLE_DIR_MODE, cleanup_apps_dir,
    format_publisher_key, open_package_file_nofollow, pack_entries_to_vec, remove_readonly_tree,
    unpack_file, unpack_reader,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!(
            "/var/tmp/frt-pkg-unpack-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = remove_readonly_tree(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = remove_readonly_tree(&self.0);
    }
}

fn test_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn manifest_for(key: &SigningKey, name: &str) -> Vec<u8> {
    format!(
        "[app]\nname = \"{name}\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
        format_publisher_key(&key.verifying_key().to_bytes()),
    )
    .into_bytes()
}

fn mode_bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn open_dir_fd(path: &Path) -> OwnedFd {
    let c = CString::new(path.as_os_str().as_bytes()).unwrap();
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    assert!(fd >= 0, "open dir failed: {}", io::Error::last_os_error());
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn dir_entry_names(dir: &Path) -> Vec<String> {
    if !dir.exists() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn unpack_and_commit_sets_exact_modes_and_preserves_contents() {
    let tmp = TempDir::new("basic");
    let apps = tmp.path().join("apps");
    let pkg_path = tmp.path().join("demo.frt");

    let key = test_key(0x11);
    let manifest = manifest_for(&key, "Demo");
    let large_asset: Vec<u8> = (0..210_000u32)
        .map(|i| (i.wrapping_mul(37) % 251) as u8)
        .collect();
    let deep_path = "assets/d1/d2/d3/d4/d5/d6/d7/d8/d9/d10/leaf.bin"; // depth 12

    let (pkg_bytes, packed) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"#!/bin/fake-elf\x7fELF"),
            ("schema.sql", b"CREATE TABLE t (id UINT64 PRIMARY KEY);"),
            ("queries.sql", b"-- frt queries 1\n"),
            ("migrations/001_init.sql", b"-- init\n"),
            ("interfaces/share/receive.frt", b"interface Receive {}\n"),
            ("assets/empty.bin", b""),
            ("assets/large.bin", &large_asset),
            (deep_path, b"deep-leaf-data"),
        ],
        &key,
    )
    .unwrap();
    fs::write(&pkg_path, &pkg_bytes).unwrap();

    let staged = unpack_file(&pkg_path, &apps).unwrap();
    assert!(staged.staging_name().starts_with(STAGING_PREFIX));
    assert_eq!(staged.staging_dir().parent(), Some(apps.as_path()));
    assert_eq!(staged.index_hash_hex(), packed.index_hash_hex());
    assert_eq!(mode_bits(&apps), WRITABLE_DIR_MODE);
    assert_eq!(
        fs::symlink_metadata(&apps).unwrap().dev(),
        fs::symlink_metadata(staged.staging_dir()).unwrap().dev(),
        "staging directory must live on the same filesystem as apps/"
    );

    // Verify staged files are readable through `open_file` (O_NOFOLLOW) before commit.
    let mut schema_text = String::new();
    staged
        .open_file("schema.sql")
        .unwrap()
        .read_to_string(&mut schema_text)
        .unwrap();
    assert_eq!(schema_text, "CREATE TABLE t (id UINT64 PRIMARY KEY);");

    let staging_dir_path = staged.staging_dir().to_path_buf();
    let installed = staged.commit().unwrap();
    assert!(!installed.already_existed);
    assert!(
        !staging_dir_path.exists(),
        "staging dir must be renamed away"
    );
    assert_eq!(installed.path, apps.join(packed.index_hash_hex()));
    assert_eq!(dir_entry_names(&apps), vec![packed.index_hash_hex()]);

    // Check exact directory modes (0555) including root and depth-12 parents.
    for rel_dir in [
        "",
        "bin",
        "migrations",
        "interfaces",
        "interfaces/share",
        "assets",
        "assets/d1",
        "assets/d1/d2/d3/d4/d5/d6/d7/d8/d9/d10",
    ] {
        let p = if rel_dir.is_empty() {
            installed.path.clone()
        } else {
            installed.path.join(rel_dir)
        };
        assert_eq!(
            mode_bits(&p),
            READONLY_EXEC_MODE,
            "directory {} must have mode 0555",
            p.display()
        );
    }

    // Check exact file modes: 0555 for bin/app, 0444 for everything else.
    assert_eq!(
        mode_bits(&installed.path.join("bin/app")),
        READONLY_EXEC_MODE
    );
    for rel_file in [
        "manifest.toml",
        "schema.sql",
        "queries.sql",
        "migrations/001_init.sql",
        "interfaces/share/receive.frt",
        "assets/empty.bin",
        "assets/large.bin",
        deep_path,
    ] {
        let p = installed.path.join(rel_file);
        assert_eq!(
            mode_bits(&p),
            READONLY_FILE_MODE,
            "file {} must have mode 0444",
            p.display()
        );
    }

    // Check contents round-trip identically.
    assert_eq!(
        fs::read(installed.path.join("manifest.toml")).unwrap(),
        manifest
    );
    assert_eq!(
        fs::read(installed.path.join("bin/app")).unwrap(),
        b"#!/bin/fake-elf\x7fELF"
    );
    assert_eq!(
        fs::read(installed.path.join("assets/empty.bin")).unwrap(),
        b""
    );
    assert_eq!(
        fs::read(installed.path.join("assets/large.bin")).unwrap(),
        large_asset
    );
    assert_eq!(
        fs::read(installed.path.join(deep_path)).unwrap(),
        b"deep-leaf-data"
    );

    // `open_file` enforces path rules too.
    assert!(installed.open_file("../escape").is_err());
    assert!(installed.open_file("bin/other").is_err());
}

#[test]
fn installed_folder_and_files_reject_writes_without_chmod_and_remove_readonly_tree_deletes() {
    let tmp = TempDir::new("ro-check");
    let apps = tmp.path().join("apps");
    let key = test_key(0x22);
    let manifest = manifest_for(&key, "ReadOnly");
    let (pkg_bytes, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"binary"),
            ("assets/sub/data.txt", b"immutable"),
        ],
        &key,
    )
    .unwrap();

    let installed = unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps)
        .unwrap()
        .commit()
        .unwrap();

    // Non-root processes cannot write, create, or unlink without chmod.
    if unsafe { libc::geteuid() } != 0 {
        for rel in ["manifest.toml", "bin/app", "assets/sub/data.txt"] {
            let p = installed.path.join(rel);
            let err = OpenOptions::new()
                .write(true)
                .open(&p)
                .expect_err("writing read-only file must fail");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

            let err = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&p)
                .expect_err("opening read-only file O_RDWR must fail");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

            let err = fs::remove_file(&p).expect_err("unlinking inside 0555 dir must fail");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }

        for dir_rel in ["", "bin", "assets", "assets/sub"] {
            let new_file = if dir_rel.is_empty() {
                installed.path.join("evil.txt")
            } else {
                installed.path.join(dir_rel).join("evil.txt")
            };
            let err = File::create(&new_file).expect_err("creating file in 0555 dir must fail");
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        }

        let err = fs::remove_dir_all(&installed.path)
            .expect_err("std::fs::remove_dir_all must fail on 0555 directories");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    // `remove_readonly_tree` walks top-down fchmod(0700) and deletes cleanly.
    remove_readonly_tree(&installed.path).unwrap();
    assert!(!installed.path.exists());

    // Idempotent on ENOENT.
    remove_readonly_tree(&installed.path).unwrap();
}

#[test]
fn commit_when_target_already_exists_deletes_staging_and_succeeds() {
    let tmp = TempDir::new("already-exists");
    let apps = tmp.path().join("apps");
    let key = test_key(0x33);
    let manifest = manifest_for(&key, "Dup");
    let (pkg_bytes, packed) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"binary"),
            ("assets/a.txt", b"same"),
        ],
        &key,
    )
    .unwrap();

    let first = unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps)
        .unwrap()
        .commit()
        .unwrap();
    assert!(!first.already_existed);

    let second_staged =
        unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps).unwrap();
    let second_staging_dir = second_staged.staging_dir().to_path_buf();
    assert!(second_staging_dir.exists());

    let second = second_staged.commit().unwrap();
    assert!(second.already_existed);
    assert_eq!(second.path, first.path);
    assert!(!second_staging_dir.exists());
    assert_eq!(dir_entry_names(&apps), vec![packed.index_hash_hex()]);
    assert_eq!(fs::read(second.path.join("assets/a.txt")).unwrap(), b"same");
    assert_eq!(mode_bits(&second.path), READONLY_EXEC_MODE);
}

#[test]
fn commit_refuses_when_target_hash_is_file_or_symlink_and_cleans_staging() {
    let tmp = TempDir::new("target-conflict");
    let apps = tmp.path().join("apps");
    let victim = tmp.path().join("victim");
    fs::create_dir_all(&apps).unwrap();
    fs::create_dir_all(&victim).unwrap();
    fs::write(victim.join("keep.txt"), b"untouched").unwrap();

    let key = test_key(0x34);
    let manifest = manifest_for(&key, "Conflict");
    let (pkg_bytes, packed) = pack_entries_to_vec(
        &[("manifest.toml", &manifest), ("bin/app", b"binary")],
        &key,
    )
    .unwrap();
    let target = apps.join(packed.index_hash_hex());

    // Case 1: regular file at apps/<hash>.
    fs::write(&target, b"not-a-dir").unwrap();
    let staged =
        unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps).unwrap();
    let err = staged
        .commit()
        .expect_err("commit must fail when apps/<hash> is a regular file");
    assert!(matches!(err, PackageError::Io(_)));
    assert_eq!(dir_entry_names(&apps), vec![packed.index_hash_hex()]);
    fs::remove_file(&target).unwrap();

    // Case 2: symlink at apps/<hash> -> victim directory.
    symlink(&victim, &target).unwrap();
    let staged =
        unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps).unwrap();
    let err = staged
        .commit()
        .expect_err("commit must refuse symlink at apps/<hash>");
    assert!(matches!(err, PackageError::Io(_)));
    assert_eq!(dir_entry_names(&apps), vec![packed.index_hash_hex()]);
    assert_eq!(fs::read(victim.join("keep.txt")).unwrap(), b"untouched");
    assert!(!victim.join("manifest.toml").exists());
}

#[test]
fn decline_and_drop_remove_readonly_staging_directory() {
    let tmp = TempDir::new("decline-drop");
    let apps = tmp.path().join("apps");
    let key = test_key(0x44);
    let manifest = manifest_for(&key, "Decline");
    let (pkg_bytes, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"binary"),
            ("assets/sub/x.txt", b"x"),
        ],
        &key,
    )
    .unwrap();

    // Explicit decline.
    let staged =
        unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps).unwrap();
    let staging_path = staged.staging_dir().to_path_buf();
    assert!(staging_path.exists());
    assert_eq!(mode_bits(&staging_path), READONLY_EXEC_MODE);
    staged.decline().unwrap();
    assert!(!staging_path.exists());
    assert!(dir_entry_names(&apps).is_empty());

    // Implicit drop without commit or decline.
    let staging_path2 = {
        let staged =
            unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps).unwrap();
        let p = staged.staging_dir().to_path_buf();
        assert!(p.exists());
        p
    };
    assert!(!staging_path2.exists());
    assert!(dir_entry_names(&apps).is_empty());
}

#[test]
fn symlink_planted_at_intermediate_dir_is_not_followed() {
    let tmp = TempDir::new("sym-interm");
    let victim = tmp.path().join("victim");
    fs::create_dir_all(&victim).unwrap();
    fs::write(victim.join("sentinel.txt"), b"do-not-touch").unwrap();

    let key = test_key(0x55);
    let manifest = manifest_for(&key, "SymInterm");
    let (pkg_bytes, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"attacker-payload"),
            ("assets/sub/file.txt", b"attacker-asset"),
        ],
        &key,
    )
    .unwrap();

    // Case 1: top-level intermediate symlink `bin -> victim`.
    let staging1 = tmp.path().join("staging1");
    fs::create_dir_all(&staging1).unwrap();
    symlink(&victim, staging1.join("bin")).unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging1));
    sink.write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("symlink at intermediate dir `bin` must be refused");
    assert_eq!(sink.symlink_hit(), Some("bin"));
    assert!(
        matches!(err, PackageError::Sink { ref path, ref source }
            if path == "bin/app" && source.raw_os_error() == Some(libc::ELOOP)),
        "unexpected error: {err:?}"
    );
    drop(sink);
    assert!(
        !victim.join("app").exists(),
        "symlink target must not receive bin/app"
    );
    assert_eq!(
        fs::read(victim.join("sentinel.txt")).unwrap(),
        b"do-not-touch"
    );

    // Cleanup of staging1 must unlink `bin` symlink without touching `victim`.
    remove_readonly_tree(&staging1).unwrap();
    assert!(!staging1.exists());
    assert_eq!(
        fs::read(victim.join("sentinel.txt")).unwrap(),
        b"do-not-touch"
    );

    // Case 2: nested intermediate symlink `assets/sub -> victim`.
    let staging2 = tmp.path().join("staging2");
    fs::create_dir_all(staging2.join("assets")).unwrap();
    symlink(&victim, staging2.join("assets/sub")).unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging2));
    sink.write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("symlink at nested intermediate dir `assets/sub` must be refused");
    assert_eq!(sink.symlink_hit(), Some("assets/sub"));
    assert!(
        matches!(err, PackageError::Sink { ref path, ref source }
            if path == "assets/sub/file.txt" && source.raw_os_error() == Some(libc::ELOOP)),
        "unexpected error: {err:?}"
    );
    drop(sink);
    assert!(!victim.join("file.txt").exists());
    remove_readonly_tree(&staging2).unwrap();
    assert_eq!(
        fs::read(victim.join("sentinel.txt")).unwrap(),
        b"do-not-touch"
    );
}

#[test]
fn symlink_planted_at_leaf_file_is_not_followed() {
    let tmp = TempDir::new("sym-leaf");
    let victim_dir = tmp.path().join("victim");
    fs::create_dir_all(&victim_dir).unwrap();
    let victim_file = victim_dir.join("target.txt");
    fs::write(&victim_file, b"original-content").unwrap();

    let key = test_key(0x56);
    let manifest = manifest_for(&key, "SymLeaf");
    let (pkg_bytes, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"evil-bin"),
            ("assets/data.txt", b"evil-data"),
        ],
        &key,
    )
    .unwrap();

    // Case 1: leaf symlink pointing to an existing file (`assets/data.txt -> victim/target.txt`).
    let staging1 = tmp.path().join("staging1");
    fs::create_dir_all(staging1.join("assets")).unwrap();
    symlink(&victim_file, staging1.join("assets/data.txt")).unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging1));
    sink.write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("leaf symlink to existing file must be refused");
    assert_eq!(sink.symlink_hit(), Some("assets/data.txt"));
    assert!(
        matches!(err, PackageError::Sink { ref path, ref source }
            if path == "assets/data.txt" && source.raw_os_error() == Some(libc::ELOOP)),
        "unexpected error: {err:?}"
    );
    drop(sink);
    assert_eq!(fs::read(&victim_file).unwrap(), b"original-content");
    remove_readonly_tree(&staging1).unwrap();
    assert_eq!(fs::read(&victim_file).unwrap(), b"original-content");

    // Case 2: dangling leaf symlink (`bin/app -> victim/dangling-new`).
    let dangling_target = victim_dir.join("dangling-new");
    let staging2 = tmp.path().join("staging2");
    fs::create_dir_all(staging2.join("bin")).unwrap();
    symlink(&dangling_target, staging2.join("bin/app")).unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging2));
    sink.write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("dangling leaf symlink must be refused");
    assert_eq!(sink.symlink_hit(), Some("bin/app"));
    assert!(
        matches!(err, PackageError::Sink { ref path, ref source }
            if path == "bin/app" && source.raw_os_error() == Some(libc::ELOOP)),
        "unexpected error: {err:?}"
    );
    drop(sink);
    assert!(
        !dangling_target.exists(),
        "dangling symlink target must not be created"
    );
    remove_readonly_tree(&staging2).unwrap();

    // Case 3: entry 0 leaf symlink (`manifest.toml -> victim/target.txt`).
    let staging3 = tmp.path().join("staging3");
    fs::create_dir_all(&staging3).unwrap();
    symlink(&victim_file, staging3.join("manifest.toml")).unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging3));
    let err = sink
        .write_manifest(&reader.header().manifest_bytes)
        .expect_err("leaf symlink at manifest.toml must be refused");
    assert_eq!(err.raw_os_error(), Some(libc::ELOOP));
    assert_eq!(sink.symlink_hit(), Some("manifest.toml"));
    drop(sink);
    assert_eq!(fs::read(&victim_file).unwrap(), b"original-content");
    remove_readonly_tree(&staging3).unwrap();

    // Case 4: `open_package_file_nofollow` refuses both leaf and intermediate symlinks.
    let pkg_dir = tmp.path().join("pkg-sym");
    fs::create_dir_all(pkg_dir.join("assets")).unwrap();
    symlink(&victim_file, pkg_dir.join("schema.sql")).unwrap();
    symlink(&victim_dir, pkg_dir.join("assets/linkdir")).unwrap();
    assert!(matches!(
        open_package_file_nofollow(&pkg_dir, "schema.sql"),
        Err(PackageError::SymlinkNotAllowed { ref path }) if path == "schema.sql"
    ));
    assert!(matches!(
        open_package_file_nofollow(&pkg_dir, "assets/linkdir/target.txt"),
        Err(PackageError::SymlinkNotAllowed { ref path }) if path == "assets/linkdir"
    ));
}

#[test]
fn hardlink_or_existing_file_at_leaf_is_refused_by_o_excl() {
    // Catches Planted Mistake #8 if `O_EXCL` is dropped while `O_NOFOLLOW` is kept!
    let tmp = TempDir::new("o-excl");
    let victim_file = tmp.path().join("victim.txt");
    fs::write(&victim_file, b"original-secret").unwrap();

    let key = test_key(0x57);
    let manifest = manifest_for(&key, "OExcl");
    let (pkg_bytes, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"overwritten-bin"),
            ("assets/data.txt", b"overwritten-data"),
        ],
        &key,
    )
    .unwrap();

    // Case 1: hardlink at `assets/data.txt` pointing to `victim.txt`.
    let staging1 = tmp.path().join("staging1");
    fs::create_dir_all(staging1.join("assets")).unwrap();
    fs::hard_link(&victim_file, staging1.join("assets/data.txt")).unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging1));
    sink.write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("hardlink at leaf must fail with EEXIST");
    assert!(
        matches!(err, PackageError::Sink { ref path, ref source }
            if path == "assets/data.txt" && source.kind() == io::ErrorKind::AlreadyExists),
        "expected AlreadyExists on hardlink leaf, got {err:?}"
    );
    drop(sink);
    assert_eq!(
        fs::read(&victim_file).unwrap(),
        b"original-secret",
        "O_EXCL must prevent overwriting hardlink target"
    );

    // Case 2: pre-existing regular file at `bin/app`.
    let staging2 = tmp.path().join("staging2");
    fs::create_dir_all(staging2.join("bin")).unwrap();
    fs::write(staging2.join("bin/app"), b"preexisting").unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut sink = UnpackSink::new(open_dir_fd(&staging2));
    sink.write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("pre-existing regular file at leaf must fail with EEXIST");
    assert!(
        matches!(err, PackageError::Sink { ref path, ref source }
            if path == "bin/app" && source.kind() == io::ErrorKind::AlreadyExists),
        "expected AlreadyExists on pre-existing leaf, got {err:?}"
    );
    drop(sink);
    assert_eq!(fs::read(staging2.join("bin/app")).unwrap(), b"preexisting");
}

#[test]
fn mid_stream_symlink_race_caught_by_component_walk() {
    // Wrap `UnpackSink` in a sink that plants a symlink `bin -> victim` AFTER `assets/a.txt`
    // has already been written (simulating a concurrent attack mid-unpack).
    struct PlantingSink {
        inner: UnpackSink,
        staging_dir: PathBuf,
        victim_dir: PathBuf,
        planted: bool,
    }

    impl EntrySink for PlantingSink {
        fn start_entry(&mut self, entry: &Entry) -> io::Result<()> {
            if entry.path == "bin/app" && !self.planted {
                self.planted = true;
                symlink(&self.victim_dir, self.staging_dir.join("bin"))?;
            }
            self.inner.start_entry(entry)
        }

        fn write_chunk(&mut self, chunk: &[u8]) -> io::Result<()> {
            self.inner.write_chunk(chunk)
        }

        fn finish_entry(&mut self, entry: &Entry) -> io::Result<()> {
            self.inner.finish_entry(entry)
        }
    }

    let tmp = TempDir::new("mid-race");
    let staging = tmp.path().join("staging");
    let victim = tmp.path().join("victim");
    fs::create_dir_all(&staging).unwrap();
    fs::create_dir_all(&victim).unwrap();

    let key = test_key(0x58);
    let manifest = manifest_for(&key, "Race");
    let (pkg_bytes, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("assets/a.txt", b"first-entry"),
            ("bin/app", b"second-entry"),
        ],
        &key,
    )
    .unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    let mut inner = UnpackSink::new(open_dir_fd(&staging));
    inner
        .write_manifest(&reader.header().manifest_bytes)
        .unwrap();
    let mut sink = PlantingSink {
        inner,
        staging_dir: staging.clone(),
        victim_dir: victim.clone(),
        planted: false,
    };
    let err = reader
        .stream_entries(&mut sink)
        .expect_err("mid-unpack symlink at `bin` must be refused");
    assert_eq!(sink.inner.symlink_hit(), Some("bin"));
    assert!(matches!(err, PackageError::Sink { ref path, .. } if path == "bin/app"));
    assert!(!victim.join("app").exists());
}

struct FailingReader {
    data: Vec<u8>,
    pos: usize,
    fail_at: usize,
}

impl Read for FailingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.fail_at {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC));
        }
        let max = (self.fail_at - self.pos).min(buf.len());
        let avail = (self.data.len() - self.pos).min(max);
        if avail == 0 {
            return Ok(0);
        }
        buf[..avail].copy_from_slice(&self.data[self.pos..self.pos + avail]);
        self.pos += avail;
        Ok(avail)
    }
}

#[test]
fn every_unpack_failure_leaves_no_staging_folder() {
    let tmp = TempDir::new("fail-cleanup");
    let apps = tmp.path().join("apps");
    let key = test_key(0x66);
    let manifest = manifest_for(&key, "Failures");
    let (valid_pkg, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("assets/a/one.txt", b"one-content"),
            ("assets/b/two.txt", b"two-content-payload"),
            ("bin/app", b"binary-payload-here"),
        ],
        &key,
    )
    .unwrap();

    // 1. Corrupt hash on the last entry (`bin/app`), after `assets/a/one.txt` and `assets/b/two.txt`
    //    were already written into staging.
    let mut bad_hash = valid_pkg.clone();
    let last = bad_hash.len() - 1;
    bad_hash[last] ^= 0xff;
    let err = unpack_reader(PackageReader::open(Cursor::new(&bad_hash)).unwrap(), &apps)
        .expect_err("bad hash must fail");
    assert!(matches!(err, PackageError::HashMismatch { ref path } if path == "bin/app"));
    assert!(dir_entry_names(&apps).is_empty());

    // 2. Truncated mid-entry.
    let truncated = &valid_pkg[..valid_pkg.len() - 5];
    let err = unpack_reader(PackageReader::open(Cursor::new(truncated)).unwrap(), &apps)
        .expect_err("truncated entry must fail");
    assert!(matches!(err, PackageError::EntryTruncated { .. }));
    assert!(dir_entry_names(&apps).is_empty());

    // 3. Trailing byte after last entry.
    let mut trailing = valid_pkg.clone();
    trailing.push(0x42);
    let err = unpack_reader(PackageReader::open(Cursor::new(&trailing)).unwrap(), &apps)
        .expect_err("trailing byte must fail");
    assert!(matches!(err, PackageError::TrailingBytes));
    assert!(dir_entry_names(&apps).is_empty());

    // 4. Mid-stream I/O error (e.g. simulated ENOSPC / disk failure) after writing first entries.
    let fail_reader = FailingReader {
        fail_at: valid_pkg.len() - 10,
        data: valid_pkg.clone(),
        pos: 0,
    };
    let pkg_reader = PackageReader::open(fail_reader).unwrap();
    let err = unpack_reader(pkg_reader, &apps).expect_err("mid-stream I/O error must fail");
    assert!(matches!(err, PackageError::Io(_)));
    assert!(dir_entry_names(&apps).is_empty());

    // 5. Corrupt signature fails before creating staging.
    let mut bad_sig = valid_pkg.clone();
    let sig_pos = 12 + u32::from_le_bytes(bad_sig[8..12].try_into().unwrap()) as usize;
    bad_sig[sig_pos] ^= 0x01;
    let bad_file = tmp.path().join("bad_sig.frt");
    fs::write(&bad_file, &bad_sig).unwrap();
    assert!(matches!(
        unpack_file(&bad_file, &apps),
        Err(PackageError::InvalidSignature)
    ));
    assert!(dir_entry_names(&apps).is_empty());

    // 6. `apps_dir` itself being a symlink is refused without following it.
    let real_target = tmp.path().join("real-target");
    fs::create_dir_all(&real_target).unwrap();
    let sym_apps = tmp.path().join("apps-link");
    symlink(&real_target, &sym_apps).unwrap();
    let valid_file = tmp.path().join("valid.frt");
    fs::write(&valid_file, &valid_pkg).unwrap();
    assert!(matches!(
        unpack_file(&valid_file, &sym_apps),
        Err(PackageError::SymlinkNotAllowed { .. })
    ));
    assert!(dir_entry_names(&real_target).is_empty());
}

#[test]
fn remove_readonly_tree_never_follows_symlinks_and_handles_partial_chmod() {
    let tmp = TempDir::new("rm-ro");
    let victim_dir = tmp.path().join("victim-dir");
    fs::create_dir_all(&victim_dir).unwrap();
    let victim_file = victim_dir.join("keep.txt");
    fs::write(&victim_file, b"must-survive").unwrap();

    // Case 1: calling `remove_readonly_tree` directly on a symlink refuses with ELOOP.
    let root_link = tmp.path().join("root-link");
    symlink(&victim_dir, &root_link).unwrap();
    let err = remove_readonly_tree(&root_link).expect_err("root symlink must be refused");
    assert_eq!(err.raw_os_error(), Some(libc::ELOOP));
    assert_eq!(fs::read(&victim_file).unwrap(), b"must-survive");

    // Case 2: mixed 0700 / 0555 tree containing internal symlinks to victim dir and victim file.
    let tree = tmp.path().join("partial-tree");
    fs::create_dir_all(tree.join("ro_dir/nested")).unwrap();
    fs::create_dir_all(tree.join("rw_dir")).unwrap();
    fs::write(tree.join("ro_dir/nested/a.txt"), b"a").unwrap();
    fs::write(tree.join("rw_dir/b.txt"), b"b").unwrap();
    symlink(&victim_dir, tree.join("ro_dir/link_to_dir")).unwrap();
    symlink(&victim_file, tree.join("ro_dir/nested/link_to_file")).unwrap();

    // Lock only part of the tree (simulating a crash mid-fchmod).
    fs::set_permissions(
        tree.join("ro_dir/nested/a.txt"),
        fs::Permissions::from_mode(READONLY_FILE_MODE),
    )
    .unwrap();
    fs::set_permissions(
        tree.join("ro_dir/nested"),
        fs::Permissions::from_mode(READONLY_EXEC_MODE),
    )
    .unwrap();
    fs::set_permissions(
        tree.join("ro_dir"),
        fs::Permissions::from_mode(READONLY_EXEC_MODE),
    )
    .unwrap();

    remove_readonly_tree(&tree).unwrap();
    assert!(!tree.exists());
    assert_eq!(fs::read(&victim_file).unwrap(), b"must-survive");
}

#[test]
fn cleanup_apps_dir_removes_staging_and_unreferenced_readonly_packages() {
    let tmp = TempDir::new("cleanup-apps");
    let apps = tmp.path().join("apps");
    let victim_dir = tmp.path().join("victim");
    fs::create_dir_all(&victim_dir).unwrap();
    fs::write(victim_dir.join("keep.txt"), b"still-here").unwrap();

    // Non-existent apps_dir returns empty report cleanly.
    let empty_report = cleanup_apps_dir(&apps, &HashSet::new()).unwrap();
    assert_eq!(empty_report.removed_staging, 0);
    assert_eq!(empty_report.removed_packages, 0);

    let key = test_key(0x77);
    let m1 = manifest_for(&key, "AppOne");
    let m2 = manifest_for(&key, "AppTwo");
    let (pkg1, _) =
        pack_entries_to_vec(&[("manifest.toml", &m1), ("bin/app", b"app-one")], &key).unwrap();
    let (pkg2, _) =
        pack_entries_to_vec(&[("manifest.toml", &m2), ("bin/app", b"app-two")], &key).unwrap();

    let inst1 = unpack_reader(PackageReader::open(Cursor::new(&pkg1)).unwrap(), &apps)
        .unwrap()
        .commit()
        .unwrap();
    let inst2 = unpack_reader(PackageReader::open(Cursor::new(&pkg2)).unwrap(), &apps)
        .unwrap()
        .commit()
        .unwrap();

    // Create leftover read-only staging dir, stray staging file, stray staging symlink, and stray
    // unreferenced symlink inside `apps/`.
    let stray_staging = apps.join(".staging-deadbeef");
    fs::create_dir_all(stray_staging.join("bin")).unwrap();
    fs::write(stray_staging.join("bin/app"), b"partial").unwrap();
    fs::set_permissions(
        stray_staging.join("bin/app"),
        fs::Permissions::from_mode(READONLY_EXEC_MODE),
    )
    .unwrap();
    fs::set_permissions(
        stray_staging.join("bin"),
        fs::Permissions::from_mode(READONLY_EXEC_MODE),
    )
    .unwrap();
    fs::set_permissions(
        &stray_staging,
        fs::Permissions::from_mode(READONLY_EXEC_MODE),
    )
    .unwrap();

    fs::write(apps.join(".staging-file"), b"junk").unwrap();
    symlink(&victim_dir, apps.join(".staging-link")).unwrap();
    symlink(&victim_dir, apps.join("unreferenced-symlink")).unwrap();

    let keep = HashSet::from([inst1.header.index_hash]);
    let report = cleanup_apps_dir(&apps, &keep).unwrap();
    assert_eq!(report.removed_staging, 3);
    assert_eq!(report.removed_packages, 2);

    assert_eq!(dir_entry_names(&apps), vec![inst1.header.index_hash_hex()]);
    assert!(!inst2.path.exists());
    assert_eq!(fs::read(inst1.path.join("bin/app")).unwrap(), b"app-one");
    assert_eq!(mode_bits(&inst1.path), READONLY_EXEC_MODE);
    assert_eq!(
        fs::read(victim_dir.join("keep.txt")).unwrap(),
        b"still-here"
    );
}

#[test]
fn many_files_package_unpacks_with_bounded_fds_and_batch_sync() {
    let tmp = TempDir::new("many-files");
    let apps = tmp.path().join("apps");
    let key = test_key(0x88);
    let manifest = manifest_for(&key, "ManyFiles");

    // 600 small assets (> DEFAULT_MAX_OPEN_SYNC_FDS = 256) across 6 subdirectories.
    let mut owned_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(602);
    owned_entries.push(("manifest.toml".to_owned(), manifest));
    owned_entries.push(("bin/app".to_owned(), b"bin-many".to_vec()));
    for i in 0..600usize {
        let path = format!("assets/dir{:02}/file{:04}.txt", i % 6, i);
        let body = format!("payload-{i}").into_bytes();
        owned_entries.push((path, body));
    }
    let refs: Vec<(&str, &[u8])> = owned_entries
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();

    let (pkg_bytes, _) = pack_entries_to_vec(&refs, &key).unwrap();
    let staged =
        unpack_reader(PackageReader::open(Cursor::new(&pkg_bytes)).unwrap(), &apps).unwrap();
    let installed = staged.commit().unwrap();
    assert!(!installed.already_existed);

    // Spot-check first, boundary (256), and last files plus directory modes.
    for i in [0usize, 1, 255, 256, 257, 599] {
        let rel = format!("assets/dir{:02}/file{:04}.txt", i % 6, i);
        let p = installed.path.join(&rel);
        assert_eq!(fs::read(&p).unwrap(), format!("payload-{i}").as_bytes());
        assert_eq!(mode_bits(&p), READONLY_FILE_MODE);
    }
    for d in 0..6usize {
        assert_eq!(
            mode_bits(&installed.path.join(format!("assets/dir{d:02}"))),
            READONLY_EXEC_MODE
        );
    }
    assert_eq!(
        mode_bits(&installed.path.join("bin/app")),
        READONLY_EXEC_MODE
    );
    assert_eq!(mode_bits(&installed.path), READONLY_EXEC_MODE);

    remove_readonly_tree(&installed.path).unwrap();
    assert!(!installed.path.exists());
}
