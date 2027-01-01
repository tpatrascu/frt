# Audit of `28f0cfe` · broker b2 phase A: package format, signing and verification (frt-package)

Commit of 2026-12-26, range `28f0cfe^..28f0cfe`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Low

This commit adds the crate `frt-package` with the package format, its signature, the rules for paths, the limits, the packer and the verifier. Packing and verifying agree with the plan, and the tests for changed and hostile packages are thorough. I found no way to install a changed package. Three small points remain. The check for canonical publisher keys has no effect (F-001). A failed pack destroys the previous package file (F-002). No test would notice if `verify_strict` became `verify` (F-003). All three are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The check for canonical publisher keys compares the input with itself | `crates/frt-package/src/lib.rs:100` |
| F-002 | Low | A failed pack destroys the previous good package file | `crates/frt-package/src/pack.rs:136` |
| F-003 | Low | The test for strict signatures also passes with the ordinary check | `crates/frt-package/tests/hostile.rs:567` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-package+glue` | `crates/frt-package/Cargo.toml` (16)<br>`crates/frt-package/build.rs` (13)<br>`crates/frt-package/interfaces/package.frt` (14)<br>`crates/frt-package/src/index.rs` (180)<br>`crates/frt-package/src/lib.rs` (268)<br>`crates/frt-package/src/pack.rs` (563)<br>`crates/frt-package/src/path.rs` (288)<br>`crates/frt-package/src/verify.rs` (518)<br>`crates/frt-package/tests/flip.rs` (429)<br>`crates/frt-package/tests/hostile.rs` (996)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (12) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "5. A — Package format, signing and verification", as of 28f0cfe^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-package`. Define `PackageIndex { format: u16, publisher: bytes32, entries: [Entry { path: text, size: u64, hash: bytes32 }] }` in `interfaces/package.frt`. Decode using `Decoder::new` + `HandleCursor` + `PackageIndex::decode_for(1, &mut dec)` + `dec.finish()` (bypassing `frt_ipc::decode`'s 64 KiB cap while sti | `sub:frt-package+glue` | Met | — | crates/frt-package/interfaces/package.frt; crates/frt-package/src/index.rs:131-148. `read_list` of `frt-ipc` limits the allocation by the bytes that are left |
| R-02 | (step 2) exact depth-1 files: `manifest.toml`, `schema.sql`, `queries.sql`, | `sub:frt-package+glue` | Met | — | crates/frt-package/src/path.rs:126-217 |
| R-03 | (step 2) under `bin/`: only the exact path `bin/app` (must be present), | `sub:frt-package+glue` | Met | — | crates/frt-package/src/path.rs:126-217, and 228-288 for the presence of `bin/app` |
| R-04 | (step 2) under `migrations/`, `interfaces/`, `assets/`: depth >= 2. | `sub:frt-package+glue` | Met | — | crates/frt-package/src/path.rs:126-217 |
| R-05 | Write limits: at most 20,000 entries, 1 GiB in total (a setting, summed with `checked_add` so `u64` cannot wrap), 64 KiB for `manifest.toml`, 1 MiB each for `schema.sql` and `queries.sql` — all checked from the index before reading any entry body. | `sub:frt-package+glue` | Met | — | crates/frt-package/src/index.rs:18-43 and 72-115, called before any body is read (crates/frt-package/src/verify.rs:112-191) |
| R-06 | Write `verify.rs` as one pass over an open file: 1. read magic, index length, index and signature, all with upper bounds, 2. decode the index, check limits and paths, 3. validate `publisher` as a canonical non-weak Ed25519 key (`!vk.is_weak()`, matching `frt-sync`) and check the signature with `verify_strict` over `"frt-package- | `sub:frt-package+glue` | Partial | F-001, F-003 | crates/frt-package/src/verify.rs:112-256 follows the steps and index.rs:178 uses `verify_strict`. The test for a canonical key cannot fail |
| R-07 | Write `pack.rs`: from a folder and a signing key to a package file. It refuses links, special files and paths that `path.rs` refuses, so a valid source folder always gives a valid package. | `sub:frt-package+glue` | Met | F-002 | crates/frt-package/src/pack.rs:152-226 and 271-389 |
| R-08 | Exit check: Packing and verifying round-trips. For a 4 KiB package, **every** single-byte change and every shorter length is refused, and so is one appended byte. A package with an index from one valid package and contents from another is refused, as is a valid package re-signed with another key while the manifest names the first, or a package with non-adjacent prefix collision (`assets/a`, `assets/a-file`, `assets/a/b`) or `schema.sql/evil`. Seeded random index bytes (100,000 cases) never panic and never pass. | `sub:frt-package+glue` | Met | — | crates/frt-package/tests/flip.rs:127, 155, 181, 226; crates/frt-package/tests/hostile.rs:181, 903 |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 28f0cfe^:plans/broker_b2_plan.md`) | `sub:frt-package+glue` | Met | — | The commit has no results document and does not change the plan. The plan writes the document in phase H |

## 4. Canonical findings

### F-001 · Low · The check for canonical publisher keys compares the input with itself

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-package+glue` / R-06
- **Location:** `crates/frt-package/src/lib.rs:100`

**Issue.** The plan asks for a canonical key. `validate_publisher_key` compares `vk.to_bytes()` with the input. But `ed25519-dalek` 3.0.0 keeps the input bytes and returns exactly these. The comparison is thus always equal. I calculated that ten encodings with a y value of at least p are on the curve and not of small order, for example `f0 ff … ff 7f`. The function accepts all of them. Nobody knows a private key for such a point, so I see no attack. Only the promised guarantee is missing.

**Evidence.** lib.rs:98 → `VerifyingKey::from_bytes` keeps `compressed = CompressedEdwardsY(*bytes)` and accepts y values above p → `to_bytes()` returns `compressed` → lib.rs:100 is never true → lib.rs:103 `is_weak()` is false → the key is accepted. The only key of this kind in crates/frt-package/tests/hostile.rs:567-640 is y = p + 1. That is also the identity, so it is refused as weak, and the test accepts both errors.

**Fix.** Decompress with `decompress_rfc8032` of `curve25519-dalek`, or compress the decoded point again and compare that. `frt-sync` and `frt-box` need the same change.

**Test.** `validate_publisher_key` must refuse y = p + 3 and y = p + 4 with `InvalidPublisherKey`.

**At HEAD.** Still present (crates/frt-package/src/lib.rs:123; the same check is in crates/frt-sync/src/crypto.rs:187 and crates/frt-box/src/account.rs:77).

### F-002 · Low · A failed pack destroys the previous good package file

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-package+glue` / R-07
- **Location:** `crates/frt-package/src/pack.rs:136`

**Issue.** `pack_dir_to_file` empties `out_path` before it checks the folder or the key. If `tasks.frt` exists and the next run uses the wrong key, the function returns `PublisherMismatch` and removes the file. The old package is gone. The opposite also happens: if the last `flush()` fails because the disk is full, the function returns the error but leaves a broken file. Its comment promises to remove it.

**Evidence.** pack.rs:136 `File::create(out_path)` → `pack_dir` fails → pack.rs:145 `remove_file(out_path)`. Second case: pack.rs:140 `writer.flush()?` returns without cleaning up, against the comment at pack.rs:130.

**Fix.** Write to a new file next to the target, flush it and rename it. Remove only this new file after an error.

**Test.** Pack once, pack again to the same path with another key, and check that the first package still verifies.

**At HEAD.** Still present (crates/frt-package/src/pack.rs:131-149). Only tests call the function.

### F-003 · Low · The test for strict signatures also passes with the ordinary check

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-package+glue` / R-06
- **Location:** `crates/frt-package/tests/hostile.rs:567`

**Issue.** The name of the test promises that a small `R` in the signature is refused. It uses such an `R` only together with weak keys, and those fail earlier at the check of the key. The changed signature with `S + L` is also refused by the ordinary `verify`. So nobody would notice if index.rs:178 used `verify` instead of `verify_strict`.

**Evidence.** hostile.rs:593-640 always ends with `WeakPublisherKey` or `InvalidPublisherKey`. hostile.rs:655-680 covers only `S + L`. `verify_strict` differs from `verify` by the test for small order in verifying.rs:380 of `ed25519-dalek`. crates/frt-sync/src/crypto.rs:774-798 has a vector that isolates this difference, `frt-package` has none.

**Fix.** Add such a vector for the signed index.

**Test.** Use a known key, `R` = identity and `S` = hash times the secret scalar. First assert that `verify` accepts it, then that `verify_reader` returns `InvalidSignature`.

**At HEAD.** Still present (crates/frt-package/tests/hostile.rs:567, unchanged).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (The check for canonical publisher keys compares the input with itself)
- `sub:frt-package`: F-002 (A failed pack destroys the previous good package file)
- `dom:testing`: F-003 (The test for strict signatures also passes with the ordinary check)

## 6. High-leverage tests to add

- A source file that changes, grows or shrinks between the two passes of `pack_dir`. `SourceModified` (crates/frt-package/src/pack.rs:203-215) has no test.
- An index with 20,001 entries under the default limits. The comment at crates/frt-package/tests/hostile.rs:516 names this case, but I found only `max_entries = 4`.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I did not compare every input that `extract_manifest_publisher` accepts with the strict parser that came later.
- I ran no tests, so the 100,000 random cases are not confirmed.
