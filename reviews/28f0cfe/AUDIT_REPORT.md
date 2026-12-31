# Audit of `28f0cfe` · broker b2 phase A: package format, signing and verification (frt-package)

Commit of 2026-12-26, range `28f0cfe^..28f0cfe`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The package format, its signature and its limits are implemented as the specification says. Reading and writing were compared field by field.

Two small points remain. The second one can cost somebody a good file.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Check for canonical publisher keys can never fail | `crates/frt-package/src/lib.rs:100` |
| F-002 | Low | A failed pack deletes the previous good package file | `crates/frt-package/src/pack.rs:136` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-package+glue` | `crates/frt-package/Cargo.toml` (16)<br>`crates/frt-package/build.rs` (13)<br>`crates/frt-package/interfaces/package.frt` (14)<br>`crates/frt-package/src/index.rs` (180)<br>`crates/frt-package/src/lib.rs` (268)<br>`crates/frt-package/src/pack.rs` (563)<br>`crates/frt-package/src/path.rs` (288)<br>`crates/frt-package/src/verify.rs` (518)<br>`crates/frt-package/tests/flip.rs` (429)<br>`crates/frt-package/tests/hostile.rs` (996)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (12) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "5. A — Package format, signing and verification", as of 28f0cfe^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-package`. Define `PackageIndex { format: u16, publisher: bytes32, entries: [Entry { path: text, size: u64, hash: bytes32 }] }` in `interfaces/package.frt`. Decode using `Decoder::new` + `HandleCursor` + `PackageIndex::decode_for(1, &mut dec)` + `dec.finish()` (bypassing `frt_ipc::decode`'s 64 KiB cap while sti | `sub:frt-package+glue` | Met | — | interfaces/package.frt; index.rs:131-148. List allocation is bounded by the minimum element size in frt-ipc wire.rs `read_list`. |
| R-02 | (step 2) exact depth-1 files: `manifest.toml`, `schema.sql`, `queries.sql`, | `sub:frt-package+glue` | Met | — | path.rs:183-205 |
| R-03 | (step 2) under `bin/`: only the exact path `bin/app` (must be present), | `sub:frt-package+glue` | Met | — | path.rs:183-205, presence of `bin/app` in `validate_entry_paths` (path.rs:228) |
| R-04 | (step 2) under `migrations/`, `interfaces/`, `assets/`: depth >= 2. | `sub:frt-package+glue` | Met | — | path.rs:183-205; prefix conflicts are checked against the full set (path.rs:277) |
| R-05 | Write limits: at most 20,000 entries, 1 GiB in total (a setting, summed with `checked_add` so `u64` cannot wrap), 64 KiB for `manifest.toml`, 1 MiB each for `schema.sql` and `queries.sql` — all checked from the index before reading any entry body. | `sub:frt-package+glue` | Met | — | index.rs:72-118, before any body is read (verify.rs:146) |
| R-06 | Write `verify.rs` as one pass over an open file: 1. read magic, index length, index and signature, all with upper bounds, 2. decode the index, check limits and paths, 3. validate `publisher` as a canonical non-weak Ed25519 key (`!vk.is_weak()`, matching `frt-sync`) and check the signature with `verify_strict` over `"frt-package- | `sub:frt-package+glue` | Partial | F-001 | verify.rs:100-256 follows the six steps, but the canonical-key check has no effect |
| R-07 | Write `pack.rs`: from a folder and a signing key to a package file. It refuses links, special files and paths that `path.rs` refuses, so a valid source folder always gives a valid package. | `sub:frt-package+glue` | Met | F-002 | pack.rs:255-385 |
| R-08 | Exit check: Packing and verifying round-trips. For a 4 KiB package, **every** single-byte change and every shorter length is refused, and so is one appended byte. A package with an index from one valid package and contents from another is refused, as is a valid package re-signed with another key while the manifest names the first, or a package with non-adjacent prefix collision (`assets/a`, `assets/a-file`, `assets/a/b`) or `schema.sql/evil`. Seeded random index bytes (100,000 cases) never panic and never pass. | `sub:frt-package+glue` | Met | — | flip.rs:90, 127, 181, 226; hostile.rs:181, 903. The byte-change test uses 3 masks for the header and 1 for bodies, not all 255 values. The hash and signature make this sufficient. |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 28f0cfe^:plans/broker_b2_plan.md`) | `sub:frt-package+glue` | n/a | — | The commit has no results document and no plan change. The plan schedules the document for phase H. |

## 4. Canonical findings

### F-001 · Low · Check for canonical publisher keys can never fail

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-package+glue` / R-06
- **Location:** `crates/frt-package/src/lib.rs:100`

**Issue.** `vk.to_bytes() != *bytes` compares the input with itself, because ed25519-dalek 3.0.0 stores the input bytes and returns them. Example: the key `f0 ff … ff 7f` (y = p+3) is non-canonical, on the curve and not of small order (I computed this). `validate_publisher_key` returns `Ok` for it, although the plan requires refusal. I see no practical forgery, since nobody knows a private key for such a point, so the impact is a missing guarantee.

**Evidence.** lib.rs:98 `validate_publisher_key` → `VerifyingKey::from_bytes` (dalek verifying.rs: keeps `compressed = CompressedEdwardsY(*bytes)`, ZIP-215 rules accept y >= p) → `to_bytes()` returns `compressed` → always equal → `is_weak()` false → `Ok`.
The test hides it: the only non-canonical key in hostile.rs:567-640 (`ee ff … 7f`, y = p+1) is also the identity, so it is refused as weak, and the assertion accepts either error.

**Fix.** Re-compress the decoded point and compare that with the input, or use `decompress_rfc8032` from curve25519-dalek. `frt-sync` crypto.rs has the same older mistake and needs the same fix.

**Test.** `validate_publisher_key` on y = p+3 and p+4 must return `InvalidPublisherKey`.

**At HEAD.** Still present (crates/frt-package/src/lib.rs:123; crates/frt-sync/src/crypto.rs:187)

### F-002 · Low · A failed pack deletes the previous good package file

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-package+glue` / R-07
- **Location:** `crates/frt-package/src/pack.rs:136`

**Issue.** `pack_dir_to_file` truncates `out_path` before it checks anything. With an existing valid `tasks.frt`, a second run with the wrong key returns `PublisherMismatch`, and the old package is gone. In the opposite case, if the final `flush()` fails (disk full), the function returns the error but leaves the partial file, although its doc comment promises removal.

**Evidence.** pack.rs:136 `File::create(out_path)` → `pack_dir` fails on the publisher check → pack.rs:145 `remove_file(out_path)`. Second case: `Ok(packed)` → pack.rs:140 `writer.flush()?` returns without cleanup.

All places: crates/frt-package/src/pack.rs:136-146

**Fix.** Write to a new temporary file next to the target, flush, then rename it. Remove only the temporary file on any error.

**Test.** Pack successfully, pack again to the same path with another key, and require that the first file still verifies.

**At HEAD.** Still present (crates/frt-package/src/pack.rs:136-146). I found callers only in tests; the `frt-cli` tool uses `pack_entries_to_vec`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-package+glue`: F-001 (Check for canonical publisher keys can never fail)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-package+glue`: F-002 (A failed pack deletes the previous good package file)

## 6. High-leverage tests to add

1. Non-canonical keys that are not weak (see F-001), directly and inside a package.
2. A source file that changes, grows or shrinks between the two passes of `pack_dir`: `SourceModified` (pack.rs:203-215) has no test.
3. An index with 20,001 entries under default limits. The comment at hostile.rs:516 says the default cap is verified, but only `max_entries = 4` is.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Nothing was built or run, so test results and the runtime of the 100,000 random cases are not confirmed.
- Whether the later strict manifest parser accepts exactly the manifests that `extract_manifest_publisher` accepts (phase B, outside this slice).
