# Audit of `431d5b9` · sync y2 implement phase G: real-disk benchmarks, results, spec updates and concurrent join drop retry

Commit of 2026-12-26, range `431d5b9^..431d5b9`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 3 Medium, 2 Low

The measuring programs exist, the limits of the plan are checked, and the results are written down with the machine they come from.

The most important number for a device that was away for long is wrong. The case "1 per envelope" does not measure 10,000 separate batches but about 20 (F-001). With real single batches, the numbers of this same document lead to about 190 entries per second instead of 3,119, and that is ten times below the limit at which the plan asks for another design. The library was improved in `cf395c1`. The text and the numbers are unchanged, and `plans/sync_y3_results.md:747` now builds on them.

The stated size of a log entry is also wrong, because it was measured without signatures (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The benchmark for single batches measures 20 batches, not 10,000 | `crates/frt-sim/examples/times.rs:518` |
| F-002 | Medium | A long query makes a finished join return an error | `crates/frt-sync/src/join.rs:602` |
| F-003 | Medium | Own changes and the size of a log entry are measured without cryptography | `crates/frt-sim/examples/times.rs:199` |
| F-004 | Medium | The results list a fix that is only in the simulator | `plans/sync_y2_results.md:95` |
| F-005 | Low | Failed writes are not counted when pauses are measured | `crates/frt-sync/src/join.rs:2511` |
| F-006 | Low | A result with 6 % room is called a comfortable margin | `plans/sync_y2_results.md:7` |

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
| R-01 | **Primitive costs:** Ed25519 sign and `verify_strict`, XChaCha20-Poly1305 encrypt/decrypt (1 KiB, 64 KiB, 4 MB), HPKE wrap/unwrap, **epoch key rotation for 1,000 devices** (total time and total message bytes; spec estimates ~0.1 s and ~100 KB), and `LtHash16` per row and for 10,000 rows. | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sim/examples/times.rs `crypto()`, all listed primitives and sizes |
| R-02 | **Exchange times with full Y2 crypto:** repeat Y1's matrix (`0`, `100`, `1,000` own changes × `1`, `1,000` new entries; 10,000-entry catch-up in batched envelopes of 500 vs 1 per envelope; 100,000 and 10,000,000 tasks). Compare directly against the Y1 baseline in [sync_two_stores_results.md]. | `sub:frt-sim+frt-sync` | Partial | F-001 | times.rs:510-600. The matrix exists, but the "1 per envelope" case does not measure what it says. |
| R-03 | **Joining:** 10,000, 100,000 and 1,000,000 rows in 5,000-row portions — record snapshot transfer time, import time, longest pause for concurrent writes on the joiner, and confirm zero leftover CDC slots. | `sub:frt-sim+frt-sync` | Partial | F-005 | times.rs `join_bench`. Times and slots are checked, but failed concurrent writes are ignored. |
| R-04 | Write `sync_y2_results.md`, and correct [frt_sync.md] wherever anything differed. | `sub:frt-sim+frt-sync` | Partial | F-001, F-003, F-004 | The results and spec were written, with wrong or unsupported statements. |
| R-05 | (step 5) receiving 1 entry with 100 own changes exceeds **16 ms** (including signature check, decryption, `LtHash16` and disk sync), | `sub:frt-sim+frt-sync` | Met as claimed (8.02 ms) | — | `receive()` covers decoding to encoded answer. I did not run it. |
| R-06 | (step 5) catching up 10,000 entries in batched envelopes drops below **2,000 entries/sec**, | `sub:frt-sim+frt-sync` | Met as worded, misleading | F-001 | Only ideal 500-entry batches are measured. |
| R-07 | (step 5) rotating an epoch key for 1,000 devices takes more than **1 s**, | `sub:frt-sim+frt-sync` | Met as claimed (278 ms) | — | times.rs `crypto()` part 4 |
| R-08 | (step 5) `LtHash16` adds more than **50 ms** to a 10,000-row change, or | `sub:frt-sim+frt-sync` | Met, barely | F-006 | 47.0 ms against a limit of 50 ms |
| R-09 | (step 5) any test in [section 12 of the spec] fails. | `sub:frt-sim+frt-sync` | Not verifiable | — | Claimed as 10/10 |
| R-10 | Exit check: every phase leaves all checks passing | `sub:frt-sim+frt-sync` | Not verifiable | — | Claimed |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 431d5b9^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync` | Partial | F-001, F-003, F-004, F-006 | A, C, D, F |

## 4. Canonical findings

### F-001 · High · The benchmark for single batches measures 20 batches, not 10,000

- **Severity / Confidence / Category / Slice / Req:** High / high / `perf` / `sub:frt-sim+frt-sync` / R-02, R-06
- **Location:** `crates/frt-sim/examples/times.rs:518`

**Issue.** The comment says the home "creates 10,000 separate envelopes and 10,000 OrderBatches". It does not. The fixture packs 500 envelopes into each `Changes`, and `order_envelopes` signs one `OrderBatch` for all of them (ordered.rs:663-723). The log has 20 batches, not 10,000.

Why it matters: A receiver uses at least one durable transaction per `OrderBatch` (exchange.rs:710 -> 827 -> `receive_inner` -> `tx.write`).
- A normal history consists of one-entry batches. Each own change of the home makes one (ordered.rs:318), and so does each change a device sends while online.
- At the measured 5.37 ms per received entry, 10,000 of them take about 54 s. That is roughly 190 entries/s, ten times below the limit of 2,000.

Result: "The design holds", and "3,119 entries/s" for unbatched catch-up, rest on a history that real use does not produce.

**Evidence.** `absent_with_batch_size` -> `Session::handle` -> `order_envelopes` ordered.rs:663-723; receiver exchange.rs:710-831.

All places: crates/frt-sim/examples/times.rs:518-545; plans/sync_y2_results.md:196, 200; specs/frt_sync.md:55

**Fix.** Build the log with one message per change. Apply several contiguous batches in one transaction.

**Test.** Catch-up over 10,000 one-entry batches, asserting that the number of commits is far below 10,000.

**At HEAD.** The receiver now combines batches (exchange.rs `take_entries`, 916-985). The wrong fixture and comment remain (times.rs:518). plans/sync_y3_results.md:747 still cites 3,119/s as "the slowest case".

### F-002 · Medium · A long query makes a finished join return an error

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-03
- **Location:** `crates/frt-sync/src/join.rs:602`

**Issue.** Fdb refuses to drop a table while any transaction is active, including readers. The retry gives up after 500 attempts with 2 ms pauses, about 1 s. By then `import_snapshot_tables` has already installed the space (931).

Scenario: Another app holds a read transaction for a few seconds at the end of a join.
- `join_from_donor` returns an error although the space is fully joined and usable.
- Calling it again fails at 535 ("joiner already has space"), before `cleanup_partial_join` at 538.
- The temporary copy of the whole space and its subscription stay, unless a caller happens to call `cleanup_partial_join` itself. Nothing tells it to.

Also: The retry matches on error text, although fdb has the variant `Error::TransactionsActive`.

**Evidence.** join.rs:931 -> 604 -> 626-637 -> `Err`; next call 533-535.

All places: crates/frt-sync/src/join.rs:602-606, 626-640

**Fix.** After the install, report success and leave cleanup for later. Run cleanup before the "already has space" check.

**Test.** Hold a read transaction on the joiner for longer than the retries. Join must succeed, and a later cleanup must remove the tables.

**At HEAD.** Retry code gone (0c21eca; fdb can now drop while queries are open).

### F-003 · Medium · Own changes and the size of a log entry are measured without cryptography

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync` / R-11, R-02
- **Location:** `crates/frt-sim/examples/times.rs:199`

**Issue.** The storage table says "307 -> 409 B (includes `OrderBatch` sig/ref)". It does not. `bytes()` uses `Member::local`, which writes `order_sig = None` (ordered.rs:571-578). Production uses `local_signed` (ordered.rs:318), which stores a whole signed batch with the encrypted payload.

Size: For the 84-byte payload, the encoders (envelope.rs:171, 580, 766) give about 549 further bytes of incompressible data. The real cost is more than twice the published one.

Also: Line 173 says an own change "confirms" that crypto and `LtHash16` add under 1 ms. That path contains neither: a non-home own change only writes the outbox.

**Evidence.** times.rs:658 -> 201 -> `Member::local` -> `compute` -> `append(.., None)`.

All places: crates/frt-sim/examples/times.rs:199-201, 644-668; plans/sync_y2_results.md:173, 208-210

**Fix.** Measure through `Session::local` and correct the table.

**Test.** Let the benchmark assert that every log entry has an `order_sig`.

**At HEAD.** Still present (times.rs:199-201 and the `bytes` loop; sync_y2_results.md:208).

### F-004 · Medium · The results list a fix that is only in the simulator

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-11
- **Location:** `plans/sync_y2_results.md:95`

**Issue.** Line 107 lists, under "Real protocol bugs found and fixed", that a restarted home loses queued keys, "fixed by re-queuing stored rotated epoch wraps when the owner reopens". That code exists only in the simulator (crates/frt-sim/src/world.rs:784-812). The library still loses them, see F-002 of `926696b`.

Also: The section does not say that the required device additions/revocations and writes during joins were left out.

**Evidence.** All places: plans/sync_y2_results.md:95, 107

**Fix.** State both as open.

**Test.** As in F-002 of `926696b`.

**At HEAD.** The text is still present (line 107). The library was fixed later (f92446a).

### F-005 · Low · Failed writes are not counted when pauses are measured

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-sync` / R-03
- **Location:** `crates/frt-sync/src/join.rs:2511`

**Issue.** The regression test discards every write result and counts attempts, so `other_writes > 0` holds even if all writes fail. It also does not force an active transaction at the drop, so it can pass without the retry. The benchmark drops refused writes from its latencies, so "longest pause" cannot show them.

**Evidence.** All places: crates/frt-sync/src/join.rs:2511, 2524, 2541; crates/frt-sim/examples/times.rs:1148

**Fix.** Count successes and failures separately, and hold a transaction open deliberately.

**Test.** As above, with at least one refused first drop.

**At HEAD.** The benchmark is still the same (times.rs:1153). For the test, not checked.

### F-006 · Low · A result with 6 % room is called a comfortable margin

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-08, R-11
- **Location:** `plans/sync_y2_results.md:7`

**Issue.** "Every one of the five criteria passes with comfortable margin". `LtHash16` for 10,000 updates takes 47.0 ms (longest 47.2) against 50 ms, a margin of 6 % on one machine.

**Fix.** Name it as close to the limit.

**Test.** None needed.

**At HEAD.** Not checked.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (The benchmark for single batches measures 20 batches, not 10,000)
- `sub:docs`: F-004 (The results list a fix that is only in the simulator); F-006 (A result with 6 % room is called a comfortable margin)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-002 (A long query makes a finished join return an error)
- `dom:concurrency-perf`: F-003 (Own changes and the size of a log entry are measured without cryptography)
- `dom:testing`: F-005 (Failed writes are not counted when pauses are measured)

## 6. High-leverage tests to add

1. Catch-up benchmark over a log made one change at a time, with commits counted.
2. Join with a reader that stays open past the end of the import, then retry and cleanup.
3. Storage per entry measured through `Session::local` on the home.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- All measured times and run counts: nothing was executed.
- The 190 entries/s in F-001 is calculated from the document's own 5.37 ms, not measured.
