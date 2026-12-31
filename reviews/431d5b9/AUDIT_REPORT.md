# Audit of `431d5b9` · sync y2 implement phase G: real-disk benchmarks, results, spec updates and concurrent join drop retry

Commit of 2026-12-26, range `431d5b9^..431d5b9`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 3 Medium, 1 Low

The measuring programs exist, the limits of the plan are checked, and the results are written down with the machine they come from.

The most important number for a device that was away for long is wrong. The case "1 per envelope" does not measure 10,000 separate batches but about 20 (F-001). With real single batches, the numbers of this same document lead to about 185 entries per second instead of 3,119, and that is ten times below the limit at which the plan asks for another design. The library was improved in `cf395c1`; the text and the numbers are unchanged.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The benchmark for single batches measures 20 batches, not 10,000 | `crates/frt-sim/examples/times.rs:518` |
| F-002 | Medium | "Own change" is measured without its cryptography | `crates/frt-sim/examples/times.rs:199` |
| F-003 | Medium | The results list a fix that is only in the simulator | `plans/sync_y2_results.md:107` |
| F-004 | Medium | A long query makes a finished join return an error | `crates/frt-sync/src/join.rs:601` |
| F-005 | Low | Failed writes are not counted when pauses are measured | `crates/frt-sim/examples/times.rs:1147` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/examples/times.rs` (566)<br>`crates/frt-sync/src/join.rs` (155) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/sync_y2_results.md` (228)<br>`specs/frt_sync.md` (45) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "11. G — Measure and decide", as of 431d5b9^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Primitive costs:** Ed25519 sign and `verify_strict`, XChaCha20-Poly1305 encrypt/decrypt (1 KiB, 64 KiB, 4 MB), HPKE wrap/unwrap, **epoch key rotation for 1,000 devices** (total time and total message bytes; spec estimates ~0.1 s and ~100 KB), and `LtHash16` per row and for 10,000 rows. | `sub:frt-sim+frt-sync` | Met | — | times.rs:777-963 |
| R-02 | **Exchange times with full Y2 crypto:** repeat Y1's matrix (`0`, `100`, `1,000` own changes × `1`, `1,000` new entries; 10,000-entry catch-up in batched envelopes of 500 vs 1 per envelope; 100,000 and 10,000,000 tasks). Compare directly against the Y1 baseline in [sync_two_stores_results.md]. | `sub:frt-sim+frt-sync` | Partial | F-001, F-002 | times.rs:388-578 |
| R-03 | **Joining:** 10,000, 100,000 and 1,000,000 rows in 5,000-row portions — record snapshot transfer time, import time, longest pause for concurrent writes on the joiner, and confirm zero leftover CDC slots. | `sub:frt-sim+frt-sync` | Met | F-005 | times.rs:968-1203 |
| R-04 | Write `sync_y2_results.md`, and correct [frt_sync.md] wherever anything differed. | `sub:frt-sim+frt-sync` | Partial | F-001, F-002, F-003 | results written and spec corrected, but with wrong statements |
| R-05 | (step 5) receiving 1 entry with 100 own changes exceeds **16 ms** (including signature check, decryption, `LtHash16` and disk sync), | `sub:frt-sim+frt-sync` | Met | — | `receive`, times.rs:388 |
| R-06 | (step 5) catching up 10,000 entries in batched envelopes drops below **2,000 entries/sec**, | `sub:frt-sim+frt-sync` | Met | F-001 | times.rs:541-562 |
| R-07 | (step 5) rotating an epoch key for 1,000 devices takes more than **1 s**, | `sub:frt-sim+frt-sync` | Met | — | times.rs:880-923 |
| R-08 | (step 5) `LtHash16` adds more than **50 ms** to a 10,000-row change, or | `sub:frt-sim+frt-sync` | Met | — | times.rs:937-961 |
| R-09 | (step 5) any test in [section 12 of the spec] fails. | `sub:frt-sim+frt-sync` | Unverified | — | — |
| R-10 | Exit check: every phase leaves all checks passing | `sub:frt-sim+frt-sync` | Unverified | — | — |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 431d5b9^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync` | Partial | F-001, F-002, F-003 | — |

## 4. Canonical findings

### F-001 · High · The benchmark for single batches measures 20 batches, not 10,000

- **Severity / Confidence / Category / Slice / Req:** High / high / `perf` / `sub:frt-sim+frt-sync` / R-02, R-06
- **Location:** `crates/frt-sim/examples/times.rs:518`

**Issue.** The "1 per envelope" case claims that the home creates "10,000 OrderBatches". It creates about 20: 500 envelopes go into one `Changes`, and `order_envelopes` signs one `OrderBatch` for all of them (ordered.rs:663-731). The receiver writes one transaction per `OrderBatch` (exchange.rs:710-831 → `receive_batch` → ordered.rs:951 → tx_fdb.rs:1000).
Failure: a home that orders changes as they are made stores one batch per change (every home-local change does, ordered.rs:318-328). A device that missed 10,000 of these needs 10,000 synced commits. At the measured 5.37 ms per single entry, that is about 54 s or 185 entries/s, not 3,119, and ten times below the 2,000/s limit for a design change. The spec now quotes 6,373 vs 3,119.

**Evidence.** All places: crates/frt-sim/examples/times.rs:518-540; results:196-200; specs/frt_sync.md section 4

**Fix.** Apply consecutive batches in one transaction; build the fixture with one message per change; correct results and spec.

**Test.** 500 single-entry batches in one `Entries` commit in a bounded number of transactions.

**At HEAD.** Library fixed (`receive_batches`, exchange.rs:976, since cf395c1). Benchmark comment (times.rs:516-518) and results lines still present

### F-002 · Medium · "Own change" is measured without its cryptography

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync` / R-02, R-11
- **Location:** `crates/frt-sim/examples/times.rs:199`

**Issue.** "own change" and "bytes per entry" use `Member::local`, which does no Y2 cryptography. A non-home device writes a plain outbox row (ordered.rs:580-583). The home appends with `order_sig = None` (ordered.rs:571-579). Only `Session::local` → `local_signed` seals and signs (:299-331).
Wrong results: "3.76-4.17 ms, confirming that Y2 crypto adds under 1 ms" measures no signing or encryption. The document's own table gives 1.4 → 5.37 ms for one received entry; minus 2.25 ms for the slower disk, about 1.7 ms remain. "307 → 409 B (includes `OrderBatch` sig/ref)" contains no `OrderBatch`. A real home entry also stores the sealed envelope and three signatures, so the log cost is understated.

**Evidence.** All places: times.rs:199-207; results:173, 208

**Fix.** Measure through `Session::local`, and correct both statements.

**Test.** The benchmark asserts that `order_sig` is present in the log it measures.

**At HEAD.** Still present (times.rs:199-207; results:173, 208)

### F-003 · Medium · The results list a fix that is only in the simulator

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-11
- **Location:** `plans/sync_y2_results.md:107`

**Issue.** Line 107 lists "Home restarting after a removal needed to re-wrap stored epochs" as a protocol bug that was fixed by "re-queuing stored rotated epoch wraps when the owner reopens". That code exists only in the simulator (world.rs:789-811); the library still locks peers out (`926696b` F-001). Line 84 claims small-order X25519 keys are tested in `forged_change_in_anas_name_is_rejected`; the test has no such case.

**Fix.** List it as an open library defect, and correct line 84.

**At HEAD.** Text still present; library fixed since

### F-004 · Medium · A long query makes a finished join return an error

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-03
- **Location:** `crates/frt-sync/src/join.rs:601`

**Issue.** The retry gives up after 500 x 2 ms, and its error is returned with `?` after the space was installed (:930-931).
Failure: another space or app keeps transactions active for over 1 s (one long query is enough). `join_from_donor` returns `Err` although the join succeeded. A second attempt fails with "joiner already has space" (:534) before it reaches `cleanup_partial_join` (:538), and nothing else calls that function. The temporary tables, a full copy of the space, stay on disk.
Also: the error is recognised by its text, although the pinned fdb has `Error::TransactionsActive`.

**Evidence.** All places: crates/frt-sync/src/join.rs:601-607, 626-640

**Fix.** After the install, return success and clean up later (also at start). Match the variant.

**Test.** Hold a read transaction on the joiner for 2 s during the drop; expect `Ok` and no temporary tables after the next start.

**At HEAD.** Code gone (retry removed; `unfinished_joins`, snapshot.rs:691, cleans up at start)

### F-005 · Low · Failed writes are not counted when pauses are measured

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-sync` / R-03
- **Location:** `crates/frt-sim/examples/times.rs:1147`

**Issue.** Failed concurrent writes are ignored. The benchmark records only `Ok(Applied)`, so a pause that shows up as errors is missing from "longest pause". The new unit test discards the result and counts attempts, so `other_writes > 0` holds even if every write fails, and nothing ensures that a write overlaps the drop.

**Evidence.** All places: times.rs:1147-1150; join.rs:2524, 2541

**Fix.** Count and print failures; in the test, unwrap the writes and hold a transaction open across the drop.

**At HEAD.** Not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (The benchmark for single batches measures 20 batches, not 10,000)
- `sub:docs`: F-003 (The results list a fix that is only in the simulator)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-002 ("Own change" is measured without its cryptography)
- `sub:frt-sim+frt-sync`: F-004 (A long query makes a finished join return an error)
- `dom:testing`: F-005 (Failed writes are not counted when pauses are measured)

## 6. High-leverage tests to add

1. Catch-up over 10,000 entries that the home ordered one by one, with a limit on commits (F-001).
2. A join while a transaction stays open for longer than the retry (F-004).
3. Differential: the log produced by the benchmark equals that of `Session::local`, including `order_sig` (F-002).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - All reported times and run counts; I ran nothing.
- Whether concurrent writes really fail during the join's schema changes (relevant to E).
