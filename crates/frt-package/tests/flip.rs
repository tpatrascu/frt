//! Exhaustive byte-flip, truncation, append, cross-package swap, and re-sign tests.

use std::collections::BTreeMap;
use std::io::{self, Cursor, Read};

use frt_ipc::Encoder;
use frt_package::{
    Entry, EntrySink, MAGIC, PACKAGE_FORMAT, PackageError, PackageIndex, PackageLimits,
    PackageReader, SigningKey, decode_index, encode_index, format_publisher_key,
    pack_entries_to_vec, sign_index, verify_reader,
};

fn test_key(seed_byte: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed_byte; 32])
}

fn manifest_for(key: &SigningKey, name: &str, version: u64) -> Vec<u8> {
    format!(
        "[app]\nname = \"{name}\"\npublisher = \"{}\"\nversion = {version}\nruntime = 1\n",
        format_publisher_key(&key.verifying_key().to_bytes()),
    )
    .into_bytes()
}

/// Build a valid ~4 KiB package with multiple entries across allowed locations.
fn build_4kib_package(key: &SigningKey) -> Vec<u8> {
    let manifest = manifest_for(key, "Tasks", 1);
    let schema = b"CREATE TABLE tasks (id UINT64 PRIMARY KEY, title VARCHAR(200));\n";
    let queries = b"-- frt queries 1\n-- query 0:\nSELECT id, title FROM tasks ORDER BY id;\n";
    let bin_app = vec![0x5a; 2048];
    let asset = (0..1400u32)
        .map(|i| (i.wrapping_mul(31) ^ 0x55) as u8)
        .collect::<Vec<_>>();
    let migration = b"ALTER TABLE tasks ADD COLUMN done BOOL DEFAULT FALSE;\n";
    let iface = b"interface Demo @1 {\n    Ping() -> Ok\n}\n";

    let (bytes, _packed) = pack_entries_to_vec(
        &[
            ("assets/icons/logo.bin", &asset),
            ("bin/app", &bin_app),
            ("interfaces/demo.frt", iface),
            ("manifest.toml", &manifest),
            ("migrations/001.sql", migration),
            ("queries.sql", queries),
            ("schema.sql", schema),
        ],
        key,
    )
    .expect("packing valid 4 KiB package must succeed");

    assert!(
        bytes.len() >= 4000 && bytes.len() <= 4600,
        "expected ~4 KiB package, got {} bytes",
        bytes.len()
    );
    bytes
}

#[derive(Default)]
struct CollectSink {
    current_path: Option<String>,
    current_buf: Vec<u8>,
    files: BTreeMap<String, Vec<u8>>,
}

impl EntrySink for CollectSink {
    fn start_entry(&mut self, entry: &Entry) -> io::Result<()> {
        assert!(self.current_path.is_none());
        self.current_path = Some(entry.path.clone());
        self.current_buf.clear();
        Ok(())
    }

    fn write_chunk(&mut self, chunk: &[u8]) -> io::Result<()> {
        assert!(!chunk.is_empty());
        self.current_buf.extend_from_slice(chunk);
        Ok(())
    }

    fn finish_entry(&mut self, entry: &Entry) -> io::Result<()> {
        let path = self.current_path.take().expect("start_entry called");
        assert_eq!(path, entry.path);
        let bytes = std::mem::take(&mut self.current_buf);
        self.files.insert(path, bytes);
        Ok(())
    }
}

#[test]
fn round_trip_pack_and_stream_verify() {
    let key = test_key(0x11);
    let manifest = manifest_for(&key, "Tasks", 3);
    let bin_app = vec![0x7f, b'E', b'L', b'F', 1, 2, 3, 4];
    let empty_asset: &[u8] = b"";
    let large_asset: Vec<u8> = (0..150_000u32)
        .map(|i| (i.wrapping_mul(17) & 0xff) as u8)
        .collect();

    let (pkg_bytes, packed) = pack_entries_to_vec(
        &[
            ("assets/empty.dat", empty_asset),
            ("assets/large.bin", &large_asset),
            ("bin/app", &bin_app),
            ("manifest.toml", &manifest),
        ],
        &key,
    )
    .unwrap();

    let reader = PackageReader::open(Cursor::new(&pkg_bytes)).unwrap();
    assert_eq!(reader.header().publisher(), &key.verifying_key().to_bytes());
    assert_eq!(reader.header().index_hash, packed.index_hash);
    assert_eq!(reader.header().manifest_bytes, manifest);
    assert_eq!(reader.header().index.entries[0].path, "manifest.toml");

    let mut sink = CollectSink::default();
    let verified = reader.stream_entries(&mut sink).unwrap();
    assert_eq!(verified.index, packed.index);
    assert_eq!(verified.total_bytes, packed.total_bytes);
    assert_eq!(sink.files.get("bin/app").unwrap(), &bin_app);
    assert_eq!(sink.files.get("assets/empty.dat").unwrap(), empty_asset);
    assert_eq!(sink.files.get("assets/large.bin").unwrap(), &large_asset);
    assert!(!sink.files.contains_key("manifest.toml"));
}

#[test]
fn every_single_byte_change_in_4kib_package_is_refused() {
    let key = test_key(0x22);
    let pkg = build_4kib_package(&key);
    verify_reader(Cursor::new(&pkg)).expect("unmodified package must verify");

    let idx_len = u32::from_le_bytes(pkg[8..12].try_into().unwrap()) as usize;
    let header_and_sig_end = 12 + idx_len + 64;

    let mut mutated = pkg.clone();
    for pos in 0..pkg.len() {
        let masks: &[u8] = if pos < header_and_sig_end {
            &[0x01, 0x80, 0xff]
        } else {
            &[0x01]
        };
        for &mask in masks {
            mutated[pos] = pkg[pos] ^ mask;
            let res = verify_reader(Cursor::new(&mutated));
            assert!(
                res.is_err(),
                "flipping byte {pos} with mask {mask:#04x} unexpectedly passed verification"
            );
        }
        mutated[pos] = pkg[pos];
    }
}

#[test]
fn every_shorter_length_and_appended_byte_in_4kib_package_is_refused() {
    let key = test_key(0x33);
    let pkg = build_4kib_package(&key);
    verify_reader(Cursor::new(&pkg)).expect("unmodified package must verify");

    for len in 0..pkg.len() {
        let res = verify_reader(Cursor::new(&pkg[..len]));
        assert!(
            res.is_err(),
            "package truncated to {len} of {} bytes unexpectedly passed",
            pkg.len()
        );
    }

    for extra in [0x00u8, 0x01, 0xff] {
        let mut extended = pkg.clone();
        extended.push(extra);
        let err = verify_reader(Cursor::new(&extended)).unwrap_err();
        assert!(
            matches!(err, PackageError::TrailingBytes),
            "expected TrailingBytes for appended {extra:#04x}, got {err:?}"
        );
    }
}

#[test]
fn index_from_one_package_with_contents_from_another_is_refused() {
    let key = test_key(0x44);
    let manifest_a = manifest_for(&key, "Alpha", 1);
    let manifest_b = manifest_for(&key, "Beta!", 1);
    assert_eq!(manifest_a.len(), manifest_b.len());

    let (pkg_a, _) = pack_entries_to_vec(
        &[("manifest.toml", &manifest_a), ("bin/app", b"binary-aaaa")],
        &key,
    )
    .unwrap();
    let (pkg_b, _) = pack_entries_to_vec(
        &[("manifest.toml", &manifest_b), ("bin/app", b"binary-bbbb")],
        &key,
    )
    .unwrap();

    // Header = 8 magic + 4 index_len + index_len + 64 sig.
    let idx_len_a = u32::from_le_bytes(pkg_a[8..12].try_into().unwrap()) as usize;
    let body_offset_a = 12 + idx_len_a + 64;
    let idx_len_b = u32::from_le_bytes(pkg_b[8..12].try_into().unwrap()) as usize;
    let body_offset_b = 12 + idx_len_b + 64;

    // Header + signature from A, entry bodies from B -> manifest hash mismatch.
    let mut swapped_all = Vec::new();
    swapped_all.extend_from_slice(&pkg_a[..body_offset_a]);
    swapped_all.extend_from_slice(&pkg_b[body_offset_b..]);
    let err = verify_reader(Cursor::new(&swapped_all)).unwrap_err();
    assert!(
        matches!(err, PackageError::HashMismatch { ref path } if path == "manifest.toml"),
        "expected manifest.toml HashMismatch, got {err:?}"
    );

    // Header + signature + manifest from A, bin/app from B -> bin/app hash mismatch.
    let mut swapped_bin = Vec::new();
    swapped_bin.extend_from_slice(&pkg_a[..body_offset_a + manifest_a.len()]);
    swapped_bin.extend_from_slice(&pkg_b[body_offset_b + manifest_b.len()..]);
    let err = verify_reader(Cursor::new(&swapped_bin)).unwrap_err();
    assert!(
        matches!(err, PackageError::HashMismatch { ref path } if path == "bin/app"),
        "expected bin/app HashMismatch, got {err:?}"
    );
}

#[test]
fn valid_package_resigned_with_another_key_while_manifest_names_first_is_refused() {
    let alice = test_key(0x55);
    let mallory = test_key(0x66);
    let manifest = manifest_for(&alice, "Tasks", 1);

    let (alice_pkg, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", &manifest),
            ("bin/app", b"alice-binary"),
            ("assets/icon.png", b"png-bytes"),
        ],
        &alice,
    )
    .unwrap();

    // Parse Alice's index, swap index.publisher to Mallory's key, and re-sign with Mallory's key
    // while keeping Alice's manifest.toml and entry bodies intact.
    let idx_len = u32::from_le_bytes(alice_pkg[8..12].try_into().unwrap()) as usize;
    let (mut index, _) = decode_index(&alice_pkg[12..12 + idx_len], &PackageLimits::default())
        .expect("decode alice index");
    index.publisher = mallory.verifying_key().to_bytes();

    let forged_idx = encode_index(&index, &PackageLimits::default()).unwrap();
    let forged_sig = sign_index(&mallory, &forged_idx);

    let mut forged = Vec::new();
    forged.extend_from_slice(MAGIC);
    forged.extend_from_slice(&(forged_idx.len() as u32).to_le_bytes());
    forged.extend_from_slice(&forged_idx);
    forged.extend_from_slice(&forged_sig);
    forged.extend_from_slice(&alice_pkg[12 + idx_len + 64..]);

    let err = verify_reader(Cursor::new(&forged)).unwrap_err();
    assert!(
        matches!(
            err,
            PackageError::PublisherMismatch { index, manifest }
                if index == mallory.verifying_key().to_bytes()
                    && manifest == alice.verifying_key().to_bytes()
        ),
        "expected PublisherMismatch, got {err:?}"
    );
}

#[test]
fn early_refusal_after_step_4_does_not_read_entry_bodies() {
    struct TrackingReader {
        data: Vec<u8>,
        pos: usize,
        limit_before_panic: usize,
    }

    impl Read for TrackingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(
                self.pos <= self.limit_before_panic,
                "read past manifest boundary: pos={} > limit={}",
                self.pos,
                self.limit_before_panic
            );
            let avail = (self.data.len() - self.pos).min(buf.len());
            let allowed = (self.limit_before_panic - self.pos).min(avail);
            if allowed == 0 && avail > 0 {
                panic!(
                    "attempted to read entry body at pos={} (manifest ended at {})",
                    self.pos, self.limit_before_panic
                );
            }
            buf[..allowed].copy_from_slice(&self.data[self.pos..self.pos + allowed]);
            self.pos += allowed;
            Ok(allowed)
        }
    }

    let key = test_key(0x77);
    let manifest = manifest_for(&key, "Large", 1);
    let large_body = vec![0xab; 256 * 1024];
    let (pkg, _) = pack_entries_to_vec(
        &[("manifest.toml", &manifest), ("bin/app", &large_body)],
        &key,
    )
    .unwrap();

    let idx_len = u32::from_le_bytes(pkg[8..12].try_into().unwrap()) as usize;
    let manifest_end = 12 + idx_len + 64 + manifest.len();

    let reader = TrackingReader {
        data: pkg,
        pos: 0,
        limit_before_panic: manifest_end,
    };

    let verified = PackageReader::open(reader).unwrap();
    assert_eq!(verified.header().manifest_bytes, manifest);
    // Drop without streaming: `TrackingReader` verifies zero body bytes were ever touched.
}

#[test]
fn short_reads_and_eintr_verify_cleanly() {
    struct ChunkedInterruptedReader {
        data: Vec<u8>,
        pos: usize,
        calls: usize,
    }

    impl Read for ChunkedInterruptedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.calls.is_multiple_of(5) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "simulated EINTR",
                ));
            }
            let remaining = self.data.len() - self.pos;
            let n = remaining.min(buf.len()).min(13);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    let key = test_key(0x88);
    let pkg = build_4kib_package(&key);
    let reader = ChunkedInterruptedReader {
        data: pkg,
        pos: 0,
        calls: 0,
    };
    let verified = verify_reader(reader).unwrap();
    assert_eq!(verified.publisher(), &key.verifying_key().to_bytes());
}

#[test]
fn index_larger_than_64kib_ipc_cap_round_trips() {
    let key = test_key(0x99);
    let manifest = manifest_for(&key, "ManyAssets", 1);
    // ~1,200 entries with ~40-byte paths produces an index > 100 KiB (well above the 64 KiB IPC cap).
    let asset_paths: Vec<String> = (0..1_200)
        .map(|i| format!("assets/tiles/row_{:02}/tile_{:04}_data.bin", i / 50, i))
        .collect();
    let payload: &[u8] = b"x";
    let mut entries: Vec<(&str, &[u8])> = Vec::with_capacity(1_202);
    entries.push(("manifest.toml", &manifest));
    entries.push(("bin/app", b"app"));
    for p in &asset_paths {
        entries.push((p.as_str(), payload));
    }

    let (pkg, packed) = pack_entries_to_vec(&entries, &key).unwrap();
    let idx_len = u32::from_le_bytes(pkg[8..12].try_into().unwrap()) as usize;
    assert!(
        idx_len > frt_ipc::MAX_PAYLOAD_BYTES,
        "expected index ({idx_len} B) to exceed 64 KiB IPC cap ({} B)",
        frt_ipc::MAX_PAYLOAD_BYTES
    );

    let verified = verify_reader(Cursor::new(&pkg)).unwrap();
    assert_eq!(verified.index_hash, packed.index_hash);
    assert_eq!(verified.index.entries.len(), 1_202);
    assert!(
        verified
            .entry("assets/tiles/row_10/tile_0500_data.bin")
            .is_some()
    );
    assert!(verified.entry("assets/tiles/missing.bin").is_none());
}

#[test]
fn encode_for_wrong_format_rejected_on_verify() {
    let key = test_key(0xaa);
    let manifest = manifest_for(&key, "Fmt", 1);
    let index = PackageIndex {
        format: 2,
        publisher: key.verifying_key().to_bytes(),
        entries: vec![
            Entry {
                path: "manifest.toml".into(),
                size: manifest.len() as u64,
                hash: *blake3::hash(&manifest).as_bytes(),
            },
            Entry {
                path: "bin/app".into(),
                size: 3,
                hash: *blake3::hash(b"app").as_bytes(),
            },
        ],
    };
    let mut enc = Encoder::with_max_bytes(4 * 1024 * 1024);
    index.encode_for(PACKAGE_FORMAT, &mut enc).unwrap();
    let idx_bytes = enc.into_parts().0;
    let sig = sign_index(&key, &idx_bytes);

    let mut pkg = Vec::new();
    pkg.extend_from_slice(MAGIC);
    pkg.extend_from_slice(&(idx_bytes.len() as u32).to_le_bytes());
    pkg.extend_from_slice(&idx_bytes);
    pkg.extend_from_slice(&sig);
    pkg.extend_from_slice(&manifest);
    pkg.extend_from_slice(b"app");

    let err = verify_reader(Cursor::new(&pkg)).unwrap_err();
    assert!(matches!(err, PackageError::UnsupportedFormat(2)));
}
