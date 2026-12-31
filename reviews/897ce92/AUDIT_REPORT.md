# Audit of `897ce92` · store implement phase E of step S1

Commit of 2026-12-25, range `897ce92^..897ce92`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 2 Low

Indexes are requested, built, shared and dropped as planned, also over a restart, and no lost wakeup was found. Two cases need work and are still open today: an index of the schema with a reserved name is dropped (F-001), and previews keep the cleaning from ever running (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A unique index with a reserved name is dropped after opening | `crates/frt-store/src/index.rs:97` |
| F-002 | Medium | Previews and refused batches keep postponing the cleaning | `crates/frt-store/src/writer.rs:143` |
| F-003 | Low | An idle store writes every 10 s while the change log is damaged | `crates/frt-store/src/housekeeping.rs:360` |
| F-004 | Low | No random crash hits the housekeeping, and the results do not say so | `crates/frt-sim/src/apps.rs:1268` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sim+frt-sync` | `crates/frt-store/src/app.rs` (69)<br>`crates/frt-store/src/errors.rs` (6)<br>`crates/frt-store/src/grant.rs` (12)<br>`crates/frt-store/src/housekeeping.rs` (576)<br>`crates/frt-store/src/housekeeping_tests.rs` (930)<br>`crates/frt-store/src/index.rs` (156)<br>`crates/frt-store/src/lib.rs` (4)<br>`crates/frt-store/src/own.rs` (233)<br>`crates/frt-store/src/reader.rs` (44)<br>`crates/frt-store/src/rights_tests.rs` (3)<br>`crates/frt-store/src/statement_tests.rs` (3)<br>`crates/frt-store/src/store.rs` (76)<br>`crates/frt-store/src/write_tests.rs` (2)<br>`crates/frt-store/src/writer.rs` (50)<br>`crates/frt-store/tests/idle.rs` (138)<br>`crates/frt-sim/src/apps.rs` (165)<br>`crates/frt-sim/src/statements.rs` (1)<br>`crates/frt-sync/src/errors.rs` (9)<br>`crates/frt-sync/src/tx_fdb.rs` (38)<br>`crates/frt-sync/src/tx_tests.rs` (27) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (11)<br>`plans/store_s1_results.md` (41)<br>`specs/frt_store.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 9 "E", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Ordinary indexes on readable + indexable columns only, at most as many as granted; equal requests share one; the store names them | `sub:frt-store+frt-sim+frt-sync` | Met | F-001 | index.rs:41-73 (readable and indexable columns), own.rs:599-626 (count limit, shared name). The combined key size is safe because schema.rs:160-177 in frt-sync sums all indexable columns. |
| R-02 | Created on the housekeeping thread during writes; `frt_indexes` notes the request first; crash repaired on open | `sub:frt-store+frt-sim+frt-sync` | Met | — | own.rs:617-620 notes the request before `update_indexes`. Startup compares wanted with existing, housekeeping.rs:407-418. The build cancel token is created and checked under the same lock as `closing`, so shutdown has no gap. |
| R-03 | Removed with its last app; retried when no query is open; never holds up a query | `sub:frt-store+frt-sim+frt-sync` | Met | — | own.rs:704-717 (`try_write`, `TransactionsActive` -> false), housekeeping.rs:450-459 (retry). Removal against a late `open_app` ends in `NotInstalled`, own.rs:602-603. |
| R-04 | Housekeeping after 10 s without a write, in vacuum steps, stops when somebody writes; checkpoint after 64 MB without waiting; no wakeups when idle | `sub:frt-store+frt-sim+frt-sync` | Partial | F-002, F-003 | The sleep/wake logic has no lost wakeup that I could find. Two exceptions: B, C. |
| R-05 | Exit check: no write fails and no content changes; crash at each point -> indexes equal requests; bounded files after 100,000 changes to five rows | `sub:frt-store+frt-sim+frt-sync` | Met | F-004 | housekeeping_tests.rs:265, 343, 395, 535; idle.rs:136. Finding F-004. |

## 4. Canonical findings

### F-001 · Medium · A unique index with a reserved name is dropped after opening

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-01
- **Location:** `crates/frt-store/src/index.rs:97`

**Issue.** The store treats every index named `frt_index_*` as one that an app asked for. `StoreSchema::new` reserves `frt_` only for table names, not for unique indexes of the schema. With a unique index named e.g. `frt_index_0_3_on_tasks`, housekeeping drops it right after opening. Uniqueness is gone, and later opens fail because the schema no longer matches.

**Evidence.** schema.rs:22-27 checks tables only → `open_shared` creates the index under its own name (tx_fdb.rs `open_shared`) → `app_indexes` returns it (fdb `all_indexes` includes unique ones) → housekeeping.rs:414-418 `there.difference(&wanted)` → `Task::Drop` → own.rs:710. fdb refuses only primary indexes. On reopening, `open_table` compares unique indexes and returns "has other columns, defaults or unique indexes".

All places: crates/frt-store/src/index.rs:97 (`is_ours`), own.rs:671-676

**Fix.** Refuse reserved prefixes for unique index names too, and skip unique indexes in `app_indexes`.

**Test.** `StoreSchema::new` with a unique index `frt_index_0_on_tasks` must fail.

**At HEAD.** Still present (schema.rs:26-31 checks tables only; own.rs:1017-1022)

### F-002 · Medium · Previews and refused batches keep postponing the cleaning

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-store/src/writer.rs:143`

**Issue.** Every job that is not housekeeping counts as a write, also a `Preview` and a batch that is refused. Both write nothing. An app that previews once every few seconds (for example while the user types) keeps `VACUUM` from ever running for all apps. Only the 64 MB checkpoint still happens. The urgent cleaning needs a full database, but `max_database_bytes` is `None` by default (store.rs:51). Dead index entries and deleted rows then stay.

**Evidence.** `Source::Preview` → `write_begins` (housekeeping.rs:223, `changes += 1`) → `must_stop` ends a running clean → `write_ended` → `written` sets `last_write = now` → `choose` waits for `last_write + pause` again.

All places: crates/frt-store/src/writer.rs:143-151

**Fix.** Count a job as a write only if `log_written()` has changed. A Preview may still interrupt a step, but should not restart the pause.

**Test.** Write once, then preview every pause/2; `vacuums` must still rise.

**At HEAD.** Still present (writer.rs:178-188)

### F-003 · Low · An idle store writes every 10 s while the change log is damaged

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-store+frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-store/src/housekeeping.rs:360`

**Issue.** The thread stops only for `is_doubtful`, not for the CDC degradation that also makes `needs_reopening` true. While fdb has a retryable degradation, a checkpoint can never begin a new log. An idle store then makes two checkpoints with disk syncs every 10 s until it is reopened.

**Evidence.** Fdb `keeps_log` is true while `requires_wal_repair` → `Own::checkpoint` returns false (own.rs:759-765) → repeated on the writer → `log_at = now + pause` → `choose` returns `Checkpoint` again.

**Fix.** Sleep while `needs_reopening()`.

**Test.** Simulate the degradation; `checkpoints` must stay constant.

**At HEAD.** Fixed (`must_reopen` in `next` and `checkpoint`)

### F-004 · Low · No random crash hits the housekeeping, and the results do not say so

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store+frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sim/src/apps.rs:1268`

**Issue.** Each random crash copy is made while housekeeping is held, so none of the "1,522 crashes in the random runs" can hit `VACUUM`, a checkpoint, a build or a drop. The results do not say so. The random runs also never remove an app, so R-03 is covered only by sequential unit tests.

**Evidence.** `held = Some(store.hold_housekeeping())` → housekeeping.rs `hold` waits until the thread sleeps → the copy is made in the write hook.

All places: crates/frt-sim/src/apps.rs:1268-1282; plans/store_s1_results.md:201

**Fix.** State it in the results, and add remove/install steps to the runs.

**Test.** See 2 below.

**At HEAD.** No app removal in the random runs. The held copies were not checked.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store+frt-sim+frt-sync`: F-001 (A unique index with a reserved name is dropped after opening); F-002 (Previews and refused batches keep postponing the cleaning); F-003 (An idle store writes every 10 s while the change log is damaged)
- `dom:testing`: F-004 (No random crash hits the housekeeping, and the results do not say so)

## 6. High-leverage tests to add

1. Previews and refused batches at half the pause: cleaning must still finish (F-002).
2. Random interleaving of `open_app`, `change_grant`, `remove` and `install` for the same index while it is being built; at the end, existing indexes equal the requests.
3. Schema unique indexes with reserved names, and a unique index on the same columns as an app's request (F-001).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - F-001 database that becomes full during a long index build is not cleaned until the build ends: `needs_room` only sets a flag, and the build is not cancelled. I did not measure how much cleaning would help meanwhile.
- If `wanted_indexes()` fails in `remove` (store.rs:209), the app is gone but the call returns an error, and the old wish stays until the next update. I found no concrete cause for such a failure.
- The run counts and times in the results. Nothing was executed.
