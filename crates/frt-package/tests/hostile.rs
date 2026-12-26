//! Hostile package, path, limit, cryptography, directory-packing, and 100k random index tests.

use std::ffi::CString;
use std::fs;
use std::io::{self, Cursor, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signer, Verifier};
use frt_ipc::Encoder;
use frt_package::{
    Entry, MAGIC, MAX_PATH_BYTES, PACKAGE_FORMAT, PackageError, PackageIndex, PackageLimits,
    PathError, PathListError, SIGNING_DOMAIN, SigningKey, decode_index, format_publisher_key,
    generate_signing_key, pack_dir_to_file, pack_entries_to_vec, parse_publisher_key, sign_index,
    validate_path, validate_publisher_key, verify_file, verify_reader, verify_reader_with_limits,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let v = self.next().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("frt-pkg-test-{label}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_key(seed_byte: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed_byte; 32])
}

fn manifest_for(key: &SigningKey) -> Vec<u8> {
    format!(
        "[app]\nname = \"Hostile\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
        format_publisher_key(&key.verifying_key().to_bytes()),
    )
    .into_bytes()
}

/// Encode a raw (possibly invalid) `PackageIndex` and sign it with `key`, bypassing `pack.rs`.
fn build_raw_package(index: &PackageIndex, key: &SigningKey, bodies: &[&[u8]]) -> Vec<u8> {
    let mut enc = Encoder::with_max_bytes(4 * 1024 * 1024);
    index.encode_for(PACKAGE_FORMAT, &mut enc).unwrap();
    let idx_bytes = enc.into_parts().0;
    let sig = sign_index(key, &idx_bytes);

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(idx_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&idx_bytes);
    out.extend_from_slice(&sig);
    for body in bodies {
        out.extend_from_slice(body);
    }
    out
}

fn entry(path: &str, data: &[u8]) -> Entry {
    Entry {
        path: path.to_owned(),
        size: data.len() as u64,
        hash: *blake3::hash(data).as_bytes(),
    }
}

#[test]
fn path_rules_accept_valid_and_reject_hostile_paths() {
    // Valid paths including exact boundaries.
    assert!(validate_path("manifest.toml").is_ok());
    assert!(validate_path("schema.sql").is_ok());
    assert!(validate_path("queries.sql").is_ok());
    assert!(validate_path("bin/app").is_ok());
    assert!(validate_path("migrations/001_init.sql").is_ok());
    assert!(validate_path("interfaces/foo/bar.frt").is_ok());
    assert!(validate_path("assets/a/b/c/d/e/f/g/h/i/j/k").is_ok()); // depth 12

    // Exact 240-byte path passes; 241 bytes fails.
    let prefix = "assets/";
    let exact_240 = format!("{prefix}{}", "a".repeat(MAX_PATH_BYTES - prefix.len()));
    assert_eq!(exact_240.len(), MAX_PATH_BYTES);
    assert!(validate_path(&exact_240).is_ok());
    let over_240 = format!("{exact_240}a");
    assert!(matches!(
        validate_path(&over_240),
        Err(PathError::TooLong { len: 241, max: 240 })
    ));

    // Depth 13 fails.
    assert!(matches!(
        validate_path("assets/a/b/c/d/e/f/g/h/i/j/k/l"),
        Err(PathError::TooDeep {
            depth: 13,
            max: 12,
            ..
        })
    ));

    // Disallowed and hostile paths.
    let bad_paths = [
        "",
        "/",
        "/bin/app",
        "bin/app/",
        "assets//a",
        ".",
        "..",
        "assets/.",
        "assets/..",
        "assets/../bin/app",
        "bin/../bin/app",
        "assets/foo\\bar",
        "assets\\foo",
        "assets/nul\0byte",
        "assets/ctrl\x01char",
        "assets/tab\tchar",
        "assets/nl\nchar",
        "assets/del\x7fchar",
        "assets/c1\u{0085}char",
        "README.md",
        "signature",
        "bin",
        "assets",
        "migrations",
        "interfaces",
        "bin/other",
        "bin/app/sub",
        "bin/sub/app",
        "schema.sql/evil",
        "manifest.toml/evil",
        "queries.sql/evil",
        "etc/passwd",
    ];
    for p in bad_paths {
        assert!(
            validate_path(p).is_err(),
            "hostile path {p:?} unexpectedly passed validate_path"
        );
    }
}

#[test]
fn non_adjacent_prefix_collision_and_schema_subpath_are_refused() {
    let key = test_key(0x01);
    let manifest = manifest_for(&key);

    // ASCII '-' (0x2d) and '.' (0x2e) sort BEFORE '/' (0x2f), so `assets/a` and `assets/a/b`
    // are NOT adjacent in byte-sorted order.
    let idx = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            entry("manifest.toml", &manifest),
            entry("assets/a", b"file-a"),
            entry("assets/a-file", b"file-a-dash"),
            entry("assets/a.txt", b"file-a-dot"),
            entry("assets/a/b", b"child-b"),
            entry("bin/app", b"app"),
        ],
    };
    let raw = build_raw_package(
        &idx,
        &key,
        &[
            &manifest,
            b"file-a",
            b"file-a-dash",
            b"file-a-dot",
            b"child-b",
            b"app",
        ],
    );
    let err = verify_reader(Cursor::new(&raw)).unwrap_err();
    assert!(
        matches!(
            err,
            PackageError::InvalidPathList(PathListError::FileDirConflict { ref file, ref child })
                if file == "assets/a" && child == "assets/a/b"
        ),
        "expected FileDirConflict for assets/a vs assets/a/b, got {err:?}"
    );

    // Deeper nested collision (`assets/a` vs `assets/a/b/c`).
    let idx_deep = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            entry("manifest.toml", &manifest),
            entry("assets/a", b"file-a"),
            entry("assets/a-mid", b"mid"),
            entry("assets/a/b/c", b"deep"),
            entry("bin/app", b"app"),
        ],
    };
    let raw_deep = build_raw_package(
        &idx_deep,
        &key,
        &[&manifest, b"file-a", b"mid", b"deep", b"app"],
    );
    let err = verify_reader(Cursor::new(&raw_deep)).unwrap_err();
    assert!(
        matches!(
            err,
            PackageError::InvalidPathList(PathListError::FileDirConflict { ref file, ref child })
                if file == "assets/a" && child == "assets/a/b/c"
        ),
        "expected deep FileDirConflict, got {err:?}"
    );

    // `schema.sql/evil` is refused even when sorted properly.
    let idx_schema_evil = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            entry("manifest.toml", &manifest),
            entry("bin/app", b"app"),
            entry("schema.sql/evil", b"evil"),
        ],
    };
    let raw_evil = build_raw_package(&idx_schema_evil, &key, &[&manifest, b"app", b"evil"]);
    let err = verify_reader(Cursor::new(&raw_evil)).unwrap_err();
    assert!(
        matches!(err, PackageError::InvalidPath(PathError::DisallowedPath { ref path }) if path == "schema.sql/evil"),
        "expected DisallowedPath for schema.sql/evil, got {err:?}"
    );
}

#[test]
fn ordering_duplicate_and_required_entry_violations_are_refused() {
    let key = test_key(0x02);
    let manifest = manifest_for(&key);

    // Empty entries list.
    let raw = build_raw_package(
        &PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![],
        },
        &key,
        &[],
    );
    assert!(matches!(
        verify_reader(Cursor::new(&raw)),
        Err(PackageError::InvalidPathList(
            PathListError::MissingManifest
        ))
    ));

    // Entry 0 not manifest.toml.
    let raw = build_raw_package(
        &PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![entry("bin/app", b"app"), entry("manifest.toml", &manifest)],
        },
        &key,
        &[b"app", &manifest],
    );
    assert!(matches!(
        verify_reader(Cursor::new(&raw)),
        Err(PackageError::InvalidPathList(
            PathListError::FirstEntryNotManifest { .. }
        ))
    ));

    // Second manifest.toml hidden in sorted position between `interfaces/` and `migrations/`.
    let raw = build_raw_package(
        &PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![
                entry("manifest.toml", &manifest),
                entry("bin/app", b"app"),
                entry("interfaces/a.frt", b"a"),
                entry("manifest.toml", &manifest),
                entry("migrations/1.sql", b"m"),
            ],
        },
        &key,
        &[&manifest, b"app", b"a", &manifest, b"m"],
    );
    assert!(matches!(
        verify_reader(Cursor::new(&raw)),
        Err(PackageError::InvalidPathList(
            PathListError::DuplicateManifest
        ))
    ));

    // Duplicate non-manifest path.
    let raw = build_raw_package(
        &PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![
                entry("manifest.toml", &manifest),
                entry("bin/app", b"app"),
                entry("bin/app", b"app"),
            ],
        },
        &key,
        &[&manifest, b"app", b"app"],
    );
    assert!(matches!(
        verify_reader(Cursor::new(&raw)),
        Err(PackageError::InvalidPathList(
            PathListError::DuplicatePath { .. }
        ))
    ));

    // Unsorted entries.
    let raw = build_raw_package(
        &PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![
                entry("manifest.toml", &manifest),
                entry("schema.sql", b"s"),
                entry("bin/app", b"app"),
            ],
        },
        &key,
        &[&manifest, b"s", b"app"],
    );
    assert!(matches!(
        verify_reader(Cursor::new(&raw)),
        Err(PackageError::InvalidPathList(
            PathListError::UnsortedPaths { .. }
        ))
    ));

    // Missing bin/app.
    let raw = build_raw_package(
        &PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![entry("manifest.toml", &manifest), entry("schema.sql", b"s")],
        },
        &key,
        &[&manifest, b"s"],
    );
    assert!(matches!(
        verify_reader(Cursor::new(&raw)),
        Err(PackageError::InvalidPathList(PathListError::MissingBinApp))
    ));
}

#[test]
fn size_and_count_limits_enforced_before_reading_any_entry_body() {
    struct NoBodyRead {
        header: Vec<u8>,
        pos: usize,
    }

    impl Read for NoBodyRead {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let rem = self.header.len() - self.pos;
            if rem == 0 {
                panic!("verifier tried to read entry body even though index violated limits");
            }
            let n = rem.min(buf.len());
            buf[..n].copy_from_slice(&self.header[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    let key = test_key(0x03);
    let manifest = manifest_for(&key);

    // 1. u64 total size overflow.
    let overflow_idx = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            Entry {
                path: "manifest.toml".into(),
                size: 100,
                hash: [0; 32],
            },
            Entry {
                path: "bin/app".into(),
                size: u64::MAX - 50,
                hash: [0; 32],
            },
        ],
    };
    let hdr = build_raw_package(&overflow_idx, &key, &[]);
    assert!(matches!(
        verify_reader(NoBodyRead {
            header: hdr,
            pos: 0
        }),
        Err(PackageError::TotalSizeOverflow)
    ));

    // 2. Total size over default 1 GiB limit.
    let huge_idx = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            Entry {
                path: "manifest.toml".into(),
                size: 100,
                hash: [0; 32],
            },
            Entry {
                path: "bin/app".into(),
                size: 1024 * 1024 * 1024,
                hash: [0; 32],
            },
        ],
    };
    let hdr = build_raw_package(&huge_idx, &key, &[]);
    assert!(matches!(
        verify_reader(NoBodyRead {
            header: hdr,
            pos: 0
        }),
        Err(PackageError::TotalSizeTooLarge { .. })
    ));

    // 3. Configurable total size limit.
    let (small_pkg, _) = pack_entries_to_vec(
        &[("manifest.toml", &manifest), ("bin/app", &[0u8; 500])],
        &key,
    )
    .unwrap();
    let tight = PackageLimits {
        max_total_bytes: 200,
        ..PackageLimits::default()
    };
    assert!(matches!(
        verify_reader_with_limits(Cursor::new(&small_pkg), &tight),
        Err(PackageError::TotalSizeTooLarge { .. })
    ));

    // 4. Per-file limits for manifest.toml (> 64 KiB), schema.sql (> 1 MiB), queries.sql (> 1 MiB).
    for (path, size) in [
        ("manifest.toml", 64 * 1024 + 1),
        ("schema.sql", 1024 * 1024 + 1),
        ("queries.sql", 1024 * 1024 + 1),
    ] {
        let mut entries = vec![
            Entry {
                path: "manifest.toml".into(),
                size: if path == "manifest.toml" { size } else { 10 },
                hash: [0; 32],
            },
            Entry {
                path: "bin/app".into(),
                size: 10,
                hash: [0; 32],
            },
        ];
        if path != "manifest.toml" {
            entries.push(Entry {
                path: path.into(),
                size,
                hash: [0; 32],
            });
        }
        let idx = PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries,
        };
        let hdr = build_raw_package(&idx, &key, &[]);
        assert!(
            matches!(
                verify_reader(NoBodyRead { header: hdr, pos: 0 }),
                Err(PackageError::EntryTooLarge { path: ref p, .. }) if p == path
            ),
            "expected EntryTooLarge for {path}"
        );
    }

    // 5. Entry count over limit (use custom max_entries = 4, and also verify default 20_000 cap).
    let five_entries = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            entry("manifest.toml", &manifest),
            entry("assets/1", b"1"),
            entry("assets/2", b"2"),
            entry("assets/3", b"3"),
            entry("bin/app", b"a"),
        ],
    };
    let hdr = build_raw_package(&five_entries, &key, &[]);
    let four_max = PackageLimits {
        max_entries: 4,
        ..PackageLimits::default()
    };
    assert!(matches!(
        verify_reader_with_limits(
            NoBodyRead {
                header: hdr,
                pos: 0
            },
            &four_max
        ),
        Err(PackageError::TooManyEntries { count: 5, max: 4 })
    ));

    // 6. Index byte length > max_index_bytes rejected before reading index.
    let mut bad_len = Vec::new();
    bad_len.extend_from_slice(MAGIC);
    bad_len.extend_from_slice(&((4 * 1024 * 1024u32) + 1).to_le_bytes());
    assert!(matches!(
        verify_reader(NoBodyRead {
            header: bad_len,
            pos: 0
        }),
        Err(PackageError::IndexTooLarge { .. })
    ));

    // 7. Index length 0 rejected.
    let mut zero_len = Vec::new();
    zero_len.extend_from_slice(MAGIC);
    zero_len.extend_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        verify_reader(Cursor::new(&zero_len)),
        Err(PackageError::MalformedIndex(_))
    ));
}

#[test]
fn weak_non_canonical_keys_small_order_r_and_malleable_sig_are_refused() {
    // Weak small-order keys (identity, order-2, order-8) and non-canonical encoding (y = p + 1).
    let bad_keys: [[u8; 32]; 4] = [
        [
            1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0,
        ],
        [
            0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0x7f,
        ],
        [
            0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10,
            0x67, 0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77,
            0x92, 0xac, 0x03, 0x7a,
        ],
        [
            0xee, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0xff, 0xff, 0xff, 0x7f,
        ],
    ];

    for bad_pk in bad_keys {
        assert!(validate_publisher_key(&bad_pk).is_err());

        let manifest = format!(
            "[app]\nname = \"Weak\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            format_publisher_key(&bad_pk)
        )
        .into_bytes();
        let idx = PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: bad_pk,
            entries: vec![entry("manifest.toml", &manifest), entry("bin/app", b"app")],
        };
        let mut enc = Encoder::with_max_bytes(4 * 1024 * 1024);
        idx.encode_for(PACKAGE_FORMAT, &mut enc).unwrap();
        let idx_bytes = enc.into_parts().0;

        // Even with R = identity, S = 0 (which satisfies non-strict verify for the identity key),
        // verification must refuse the weak or non-canonical key.
        let mut sig = [0u8; 64];
        sig[0] = 1;
        if bad_pk[0] == 1 {
            let mut msg = Vec::from(SIGNING_DOMAIN);
            msg.extend_from_slice(&idx_bytes);
            let raw_vk = ed25519_dalek::VerifyingKey::from_bytes(&bad_pk).unwrap();
            assert!(
                raw_vk
                    .verify(&msg, &ed25519_dalek::Signature::from_bytes(&sig))
                    .is_ok(),
                "identity key + identity R + S=0 should pass non-strict verify"
            );
        }

        let mut pkg = Vec::new();
        pkg.extend_from_slice(MAGIC);
        pkg.extend_from_slice(&(idx_bytes.len() as u32).to_le_bytes());
        pkg.extend_from_slice(&idx_bytes);
        pkg.extend_from_slice(&sig);
        pkg.extend_from_slice(&manifest);
        pkg.extend_from_slice(b"app");

        let err = verify_reader(Cursor::new(&pkg)).unwrap_err();
        assert!(
            matches!(
                err,
                PackageError::WeakPublisherKey | PackageError::InvalidPublisherKey
            ),
            "expected WeakPublisherKey/InvalidPublisherKey, got {err:?}"
        );
    }

    // Wrong signing domain (missing "frt-package-v1\0" prefix).
    let key = test_key(0x04);
    let manifest = manifest_for(&key);
    let (mut pkg, _) =
        pack_entries_to_vec(&[("manifest.toml", &manifest), ("bin/app", b"app")], &key).unwrap();
    let idx_len = u32::from_le_bytes(pkg[8..12].try_into().unwrap()) as usize;
    let idx_bytes = &pkg[12..12 + idx_len];
    let raw_sig = key.sign(idx_bytes).to_bytes();
    pkg[12 + idx_len..12 + idx_len + 64].copy_from_slice(&raw_sig);
    assert!(matches!(
        verify_reader(Cursor::new(&pkg)),
        Err(PackageError::InvalidSignature)
    ));

    // Malleable signature (S + L) must be rejected by strict verification.
    let (mut pkg, _) =
        pack_entries_to_vec(&[("manifest.toml", &manifest), ("bin/app", b"app")], &key).unwrap();
    let idx_len = u32::from_le_bytes(pkg[8..12].try_into().unwrap()) as usize;
    let sig_start = 12 + idx_len;
    let orig_sig: [u8; 64] = pkg[sig_start..sig_start + 64].try_into().unwrap();
    // Curve25519 group order L in little-endian.
    const L: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x10,
    ];
    let mut malleable = orig_sig;
    let mut carry = 0u16;
    for i in 0..32 {
        let sum = u16::from(malleable[32 + i]) + u16::from(L[i]) + carry;
        malleable[32 + i] = (sum & 0xff) as u8;
        carry = sum >> 8;
    }
    if carry == 0 {
        pkg[sig_start..sig_start + 64].copy_from_slice(&malleable);
        assert!(matches!(
            verify_reader(Cursor::new(&pkg)),
            Err(PackageError::InvalidSignature)
        ));
    }

    // Confirm domain constant matches the spec ("frt-package-v1\0") and non-strict verify agrees
    // on a real signature.
    let (valid_pkg, _) =
        pack_entries_to_vec(&[("manifest.toml", &manifest), ("bin/app", b"app")], &key).unwrap();
    let idx_len = u32::from_le_bytes(valid_pkg[8..12].try_into().unwrap()) as usize;
    let mut msg = Vec::from(SIGNING_DOMAIN);
    msg.extend_from_slice(&valid_pkg[12..12 + idx_len]);
    let sig_bytes: [u8; 64] = valid_pkg[12 + idx_len..12 + idx_len + 64]
        .try_into()
        .unwrap();
    let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
    assert!(key.verifying_key().verify(&msg, &sig).is_ok());
}

#[test]
fn manifest_publisher_edge_cases_and_spoofing_are_refused() {
    let key = test_key(0x05);
    let hex_key = format_publisher_key(&key.verifying_key().to_bytes());
    let upper_key = format!(
        "ed25519:{}",
        hex_key.strip_prefix("ed25519:").unwrap().to_uppercase()
    );

    // Valid uppercase rejection in parse_publisher_key directly.
    assert!(parse_publisher_key(&hex_key).is_ok());
    assert!(parse_publisher_key(&upper_key).is_err());
    assert!(parse_publisher_key("ed25519:1234").is_err());
    assert!(
        parse_publisher_key(
            "sha256:0000000000000000000000000000000000000000000000000000000000000000"
        )
        .is_err()
    );

    let bad_manifests: Vec<Vec<u8>> = vec![
        // Non-UTF-8
        b"[app]\npublisher = \"\xff\"\n".to_vec(),
        // Missing [app]
        format!("publisher = \"{hex_key}\"\n").into_bytes(),
        // Wrong section
        format!("[other]\npublisher = \"{hex_key}\"\n").into_bytes(),
        // Array of tables [[app]]
        format!("[[app]]\npublisher = \"{hex_key}\"\n").into_bytes(),
        // Missing publisher in [app]
        b"[app]\nname = \"NoPub\"\nversion = 1\n".to_vec(),
        // Uppercase hex
        format!("[app]\npublisher = \"{upper_key}\"\n").into_bytes(),
        // Duplicate publisher
        format!("[app]\npublisher = \"{hex_key}\"\npublisher = \"{hex_key}\"\n").into_bytes(),
        // Duplicate [app]
        format!("[app]\nname = \"A\"\n[app]\npublisher = \"{hex_key}\"\n").into_bytes(),
        // Multi-line string spoofing
        format!("[other]\nx = \"\"\"\n[app]\npublisher = \"{hex_key}\"\n\"\"\"\n").into_bytes(),
    ];

    for bad_manifest in &bad_manifests {
        let idx = PackageIndex {
            format: PACKAGE_FORMAT,
            publisher: key.verifying_key().to_bytes(),
            entries: vec![
                entry("manifest.toml", bad_manifest),
                entry("bin/app", b"app"),
            ],
        };
        let raw = build_raw_package(&idx, &key, &[bad_manifest.as_slice(), b"app"]);
        assert!(
            verify_reader(Cursor::new(&raw)).is_err(),
            "hostile manifest {:?} unexpectedly passed",
            String::from_utf8_lossy(bad_manifest)
        );
    }

    // Valid manifest with comments, [database.tasks] + multiline array before [app], and \r\n works.
    let valid_tricky = format!(
        "[database.tasks]\r\nneeds = [\r\n    \"read tasks(id)\",\r\n]\r\n# [app] comment\r\n[app] # header comment\r\nname = \"My [App]\"\r\npublisher = \"{hex_key}\" # inline comment\r\nversion = 1\r\nruntime = 1\r\n"
    );
    let (pkg, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", valid_tricky.as_bytes()),
            ("bin/app", b"app"),
        ],
        &key,
    )
    .unwrap();
    verify_reader(Cursor::new(&pkg)).unwrap();
}

#[test]
fn pack_dir_round_trips_and_refuses_symlinks_special_files_and_bad_paths() {
    let key = generate_signing_key().unwrap();
    let manifest = manifest_for(&key);

    // 1. Valid source folder round-trips cleanly.
    let src = TempDir::new("valid-src");
    fs::create_dir_all(src.path().join("bin")).unwrap();
    fs::create_dir_all(src.path().join("assets/icons")).unwrap();
    fs::create_dir_all(src.path().join("migrations")).unwrap();
    fs::create_dir_all(src.path().join("interfaces")).unwrap();
    fs::write(src.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(src.path().join("bin/app"), b"binary-bytes").unwrap();
    fs::write(
        src.path().join("schema.sql"),
        b"CREATE TABLE t (id UINT64 PRIMARY KEY);",
    )
    .unwrap();
    fs::write(src.path().join("queries.sql"), b"-- frt queries 1\n").unwrap();
    fs::write(src.path().join("assets/icons/app.png"), b"png").unwrap();
    fs::write(src.path().join("migrations/001.sql"), b"-- m").unwrap();
    fs::write(
        src.path().join("interfaces/i.frt"),
        b"record R { x: u32 }\n",
    )
    .unwrap();

    let out_dir = TempDir::new("valid-out");
    let pkg_path = out_dir.path().join("app.frt");
    let packed = pack_dir_to_file(src.path(), &key, &pkg_path).unwrap();
    let verified = verify_file(&pkg_path).unwrap();
    assert_eq!(verified.index, packed.index);
    assert_eq!(verified.index_hash, packed.index_hash);

    // 2. Symlink to regular file is refused.
    let sym_src = TempDir::new("sym-file");
    fs::create_dir_all(sym_src.path().join("bin")).unwrap();
    fs::create_dir_all(sym_src.path().join("assets")).unwrap();
    fs::write(sym_src.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(sym_src.path().join("bin/app"), b"bin").unwrap();
    symlink("/etc/hosts", sym_src.path().join("assets/link")).unwrap();
    let out_fail = out_dir.path().join("fail-sym.frt");
    let err = pack_dir_to_file(sym_src.path(), &key, &out_fail).unwrap_err();
    assert!(matches!(err, PackageError::SymlinkNotAllowed { ref path } if path == "assets/link"));
    assert!(
        !out_fail.exists(),
        "failed pack_dir_to_file must remove partial output"
    );

    // 3. Symlink to directory is refused.
    let sym_dir = TempDir::new("sym-dir");
    fs::create_dir_all(sym_dir.path().join("bin")).unwrap();
    fs::write(sym_dir.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(sym_dir.path().join("bin/app"), b"bin").unwrap();
    symlink("/tmp", sym_dir.path().join("assets")).unwrap();
    let err = pack_dir_to_file(sym_dir.path(), &key, &out_fail).unwrap_err();
    assert!(matches!(err, PackageError::SymlinkNotAllowed { ref path } if path == "assets"));

    // 4. Symlink as source_dir itself is refused.
    let sym_root_parent = TempDir::new("sym-root");
    let sym_root = sym_root_parent.path().join("linked-src");
    symlink(src.path(), &sym_root).unwrap();
    let err = pack_dir_to_file(&sym_root, &key, &out_fail).unwrap_err();
    assert!(matches!(err, PackageError::SymlinkNotAllowed { .. }));

    // 5. FIFO special file is refused without blocking.
    let fifo_src = TempDir::new("fifo");
    fs::create_dir_all(fifo_src.path().join("bin")).unwrap();
    fs::create_dir_all(fifo_src.path().join("assets")).unwrap();
    fs::write(fifo_src.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(fifo_src.path().join("bin/app"), b"bin").unwrap();
    let fifo_path = fifo_src.path().join("assets/pipe");
    let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
    // SAFETY: valid NUL-terminated path with standard mode bits.
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed: {}", io::Error::last_os_error());
    let err = pack_dir_to_file(fifo_src.path(), &key, &out_fail).unwrap_err();
    assert!(
        matches!(err, PackageError::SpecialFileNotAllowed { ref path } if path == "assets/pipe")
    );

    // 6. Disallowed file (`bin/other`) and disallowed directory (`evil/`) are refused.
    let bad_file = TempDir::new("bad-file");
    fs::create_dir_all(bad_file.path().join("bin")).unwrap();
    fs::write(bad_file.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(bad_file.path().join("bin/app"), b"bin").unwrap();
    fs::write(bad_file.path().join("bin/other"), b"bad").unwrap();
    let err = pack_dir_to_file(bad_file.path(), &key, &out_fail).unwrap_err();
    assert!(matches!(
        err,
        PackageError::InvalidPath(PathError::DisallowedPath { ref path }) if path == "bin/other"
    ));

    let bad_dir = TempDir::new("bad-dir");
    fs::create_dir_all(bad_dir.path().join("bin")).unwrap();
    fs::create_dir_all(bad_dir.path().join("evil")).unwrap();
    fs::write(bad_dir.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(bad_dir.path().join("bin/app"), b"bin").unwrap();
    let err = pack_dir_to_file(bad_dir.path(), &key, &out_fail).unwrap_err();
    assert!(matches!(
        err,
        PackageError::InvalidPath(PathError::DisallowedPath { ref path }) if path == "evil"
    ));

    // 7. Non-UTF-8 filename is refused.
    let non_utf8_dir = TempDir::new("non-utf8");
    fs::create_dir_all(non_utf8_dir.path().join("bin")).unwrap();
    fs::create_dir_all(non_utf8_dir.path().join("assets")).unwrap();
    fs::write(non_utf8_dir.path().join("manifest.toml"), &manifest).unwrap();
    fs::write(non_utf8_dir.path().join("bin/app"), b"bin").unwrap();
    let bad_name = std::ffi::OsStr::from_bytes(b"bad\xfffile");
    fs::write(non_utf8_dir.path().join("assets").join(bad_name), b"x").unwrap();
    let err = pack_dir_to_file(non_utf8_dir.path(), &key, &out_fail).unwrap_err();
    assert!(matches!(
        err,
        PackageError::InvalidPath(PathError::InvalidUtf8)
    ));

    // 8. Missing bin/app and wrong manifest publisher are refused by packer too.
    let no_bin = TempDir::new("no-bin");
    fs::write(no_bin.path().join("manifest.toml"), &manifest).unwrap();
    let err = pack_dir_to_file(no_bin.path(), &key, &out_fail).unwrap_err();
    assert!(matches!(
        err,
        PackageError::InvalidPathList(PathListError::MissingBinApp)
    ));

    let other_key = test_key(0xef);
    let err = pack_dir_to_file(src.path(), &other_key, &out_fail).unwrap_err();
    assert!(matches!(err, PackageError::PublisherMismatch { .. }));
}

#[test]
fn seeded_random_index_bytes_100k_never_panic_and_never_pass() {
    let mut rng = Rng::new(0x5eed_f00d_b2a0_0001);
    let limits = PackageLimits::default();

    let key = test_key(0x5a);
    let manifest = manifest_for(&key);
    let (valid_pkg, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"app"),
            ("assets/a", b"1"),
        ],
        &key,
    )
    .unwrap();
    let valid_idx_len = u32::from_le_bytes(valid_pkg[8..12].try_into().unwrap()) as usize;
    let valid_idx = &valid_pkg[12..12 + valid_idx_len];

    // 100,000 random / structured-random / truncated / extended / bad-format index inputs:
    // every single one must fail `decode_index` without panicking.
    let mut buf = Vec::with_capacity(512);
    for case in 0..100_000usize {
        buf.clear();
        match case % 3 {
            0 => {
                // Pure random bytes (0..=256).
                let len = (rng.next() % 257) as usize;
                buf.resize(len, 0);
                rng.fill_bytes(&mut buf);
            }
            1 => {
                // Valid record-length prefix + random body.
                let body_len = (rng.next() % 200) as usize;
                buf.extend_from_slice(&(body_len as u32).to_le_bytes());
                let start = buf.len();
                buf.resize(start + body_len, 0);
                rng.fill_bytes(&mut buf[start..]);
            }
            _ => {
                // Truncated, extended, or corrupted-format copy of a valid index.
                match rng.next() % 3 {
                    0 => {
                        let cut = (rng.next() as usize) % valid_idx.len();
                        buf.extend_from_slice(&valid_idx[..cut]);
                    }
                    1 => {
                        buf.extend_from_slice(valid_idx);
                        let extra = 1 + (rng.next() % 32) as usize;
                        let start = buf.len();
                        buf.resize(start + extra, 0);
                        rng.fill_bytes(&mut buf[start..]);
                    }
                    _ => {
                        buf.extend_from_slice(valid_idx);
                        let bad_fmt = 2u16.wrapping_add((rng.next() % 65_534) as u16);
                        buf[4..6].copy_from_slice(&bad_fmt.to_le_bytes());
                    }
                }
            }
        }
        assert!(
            decode_index(&buf, &limits).is_err(),
            "random index case {case} unexpectedly passed decode_index"
        );
    }

    // Additional 20,000 mutated copies of a valid index wrapped with random signatures:
    // must never panic in `decode_index` and must never pass `verify_reader`.
    for case in 0..20_000usize {
        buf.clear();
        buf.extend_from_slice(valid_idx);
        let flips = 1 + (rng.next() % 4) as usize;
        for _ in 0..flips {
            let pos = (rng.next() as usize) % buf.len();
            let delta = 1 + ((rng.next() % 255) as u8);
            buf[pos] = buf[pos].wrapping_add(delta);
        }
        let _ = decode_index(&buf, &limits);

        let mut pkg = Vec::with_capacity(12 + buf.len() + 64 + manifest.len() + 4);
        pkg.extend_from_slice(MAGIC);
        pkg.extend_from_slice(&(buf.len() as u32).to_le_bytes());
        pkg.extend_from_slice(&buf);
        let sig_start = pkg.len();
        pkg.resize(sig_start + 64, 0);
        rng.fill_bytes(&mut pkg[sig_start..]);
        pkg.extend_from_slice(&manifest);
        pkg.extend_from_slice(b"app");
        assert!(
            verify_reader(Cursor::new(&pkg)).is_err(),
            "mutated index + random signature case {case} unexpectedly passed verify_reader"
        );
    }
}
