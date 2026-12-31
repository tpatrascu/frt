# Audit of `4394efc` · store implement phase A of step S1

Commit of 2026-12-25, range `4394efc^..4394efc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 2 Low

Rights, limits and the recovery after a crash work as planned on the normal paths, and each crash point has a test.

The weak places are operations that fail without a crash. The limits in memory can then differ from the saved ones (F-001), and an old handle can keep working for another installation (F-002). F-003 left rights in fdb that the saved grant no longer contains; it was corrected in `49cb559`.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Limits in memory stay old when a grant change is finished later | `crates/frt-store/src/store.rs:97` |
| F-002 | Medium | An old `App` handle works for a new installation with the same number | `crates/frt-store/src/app.rs:111` |
| F-003 | Medium | Rights on tables outside of the current schema are never revoked | `crates/frt-store/src/grant.rs:211` |
| F-004 | Low | A refused repetition can leave the user with the new rights | `crates/frt-store/src/own.rs:236` |
| F-005 | Low | A table that is gone gives `NotFound` instead of `Revoked` | `crates/frt-store/src/app.rs:209` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+glue+frt-sync` | `crates/frt-store/Cargo.toml` (11)<br>`crates/frt-store/src/answer.rs` (135)<br>`crates/frt-store/src/app.rs` (318)<br>`crates/frt-store/src/crash_tests.rs` (137)<br>`crates/frt-store/src/errors.rs` (53)<br>`crates/frt-store/src/grant.rs` (417)<br>`crates/frt-store/src/lib.rs` (19)<br>`crates/frt-store/src/own.rs` (417)<br>`crates/frt-store/src/rights_tests.rs` (518)<br>`crates/frt-store/src/schema.rs` (59)<br>`crates/frt-store/src/store.rs` (142)<br>`crates/frt-store/src/test_store.rs` (188)<br>`Cargo.toml` (4)<br>`crates/frt-sync/src/apply.rs` (3)<br>`crates/frt-sync/src/change.rs` (22)<br>`crates/frt-sync/src/tx_fdb.rs` (66) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (9) | claims and pins |
| `sub:docs` (low risk) | `plans/store_s1_plan.md` (12)<br>`plans/store_s1_results.md` (45) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s1_plan.md, section 5 "A", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `Store::open(path, schema, settings)` creates the store's own tables before any app has rights; `own.rs` is the only file with user-less sessions/OwnedTransaction, and a test proves it | `sub:frt-store+glue+frt-sync` | Met | — | own.rs:108-140; tests rights_tests.rs:484-518 |
| R-02 | Defaults of all shared columns live with the schema (filled in by the author's store) | `sub:frt-store+glue+frt-sync` | Met | — | schema.rs:207-246; frt-sync tx_fdb.rs:209-226, 270-282 |
| R-03 | `grant.rs`: user name is a number never from the app; names quoted; condition parsed as ONE expression and reprinted; `frt_` tables and rights without the key refused | `sub:frt-store+glue+frt-sync` | Partial | F-003 | grant.rs:85-103, 131-149, 187-191; "exactly these rights" fails after a schema change |
| R-04 | Install/change/remove are crash-safe (changing -> change_rights -> ready; reopened store repeats; refused grant keeps the old one) | `sub:frt-store+glue+frt-sync` | Partial | F-001, F-004 | own.rs:226-270, 273-281; Changing/Ready/repeat work, limits and the refused path do not |
| R-05 | Several sessions per app, each with user, one worker, memory limit, allowed kinds only | `sub:frt-store+glue+frt-sync` | Met | — | app.rs:111-124; own.rs:159-166 |
| R-06 | Prepare outside transactions; on RightsChanged/StatementInvalidated/IngestTargetInvalid prepare again, 3 attempts, then hold rights changes; lost right -> Revoked | `sub:frt-store+glue+frt-sync` | Partial | F-005 | app.rs:273-308; the guard is held over both last attempts, but a lost table right in `check` is not `Revoked` |
| R-07 | `answer.rs`: no wildcard; only the fixed error list leaves; the original goes to the log | `sub:frt-store+glue+frt-sync` | Met | — | answer.rs:37-126 |
| R-08 | Exit check: grant gives exactly its rows/columns; crash at every point of install/change/remove; 1,000 rights changes never disturb another app | `sub:frt-store+glue+frt-sync` | Met | — | crash_tests.rs:106-137 (4 moments, not inside a step or during recovery); rights_tests.rs:321-364 |

## 4. Canonical findings

### F-001 · Medium · Limits in memory stay old when a grant change is finished later

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-store+glue+frt-sync` / R-04
- **Location:** `crates/frt-store/src/store.rs:97`

**Issue.** `Own::current()` finishes interrupted operations, but the shared in-memory limits are only updated when the original call returned Ok.
- `remove(17)` drops the user, then `delete_app` fails (I/O error, disk full). `?` skips `apps.remove`.
- The host then calls `install(17, new grant)`. This finishes the removal and creates the user, but `or_insert_with` returns the OLD `Shared`. The new app runs with the old memory limit.
- Likewise, `change_grant` fails while writing `Ready`, and a later `grant_of` finishes it. fdb and `grant_of` show the new grant, while the old limit still applies.

**Evidence.** store.rs:119 → own.rs:266 Err → store.rs:120 skipped; later own.rs:321 → 287 → 261-267; store.rs:99 finds the stale entry.

All places: crates/frt-store/src/store.rs:97-99, 107-121

**Fix.** In `open_app`, always apply `grant.limits`, and refresh `Shared` whenever `finish` completes something.

**Test.** Fail once at `Moment::RightsChanged` of a removal, reinstall with a smaller limit, expect `TooLarge`.

**At HEAD.** Still present (store.rs:284-287, 305-312, 317-322)

### F-002 · Medium · An old `App` handle works for a new installation with the same number

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store+glue+frt-sync` / R-05
- **Location:** `crates/frt-store/src/app.rs:111`

**Issue.** An `App` handle is bound to the user name, not to the installation. Hold the old handle, remove app 17, install another app as 17. `old.session(..)` succeeds with the new user, and `query` prepares the OLD app's SQL again with the NEW app's rights. rights_tests.rs:274-276 claims "another one" but only tests a session opened before the removal.

**Evidence.** app.rs:117 → own.rs:159-166 `set_user("app_17")` finds the new user → app.rs:163, 237-245.

All places: crates/frt-store/src/app.rs:111-124

**Fix.** Mark the installation as removed and check that in `session`.

**Test.** After reinstalling, `old_app.session()` must fail.

**At HEAD.** Fixed (by 09dc1a4, app.rs:509), except after the failed removal in F-001

### F-003 · Medium · Rights on tables outside of the current schema are never revoked

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-store+glue+frt-sync` / R-03
- **Location:** `crates/frt-store/src/grant.rs:211`

**Issue.** `revoke_all` only revokes on tables of the schema that is open now. Open with {tasks, lists}, grant both, reopen with a schema of only {tasks} (accepted, since only listed tables are checked), then `change_grant` to tasks only. The right to `lists` stays in fdb, and a registered query on `lists` still works, although the saved grant does not contain it.

**Evidence.** own.rs:236 → grant.rs:211 → revokes for `schema.tables()` only.

All places: crates/frt-store/src/grant.rs:211, 308-313

**Fix.** Replace all rights of the user, not those of known tables.

**Test.** The sequence above, `SHOW GRANTS` must equal a fresh install.

**At HEAD.** Fixed (49cb559, `set_user_grants`, own.rs:825)

### F-004 · Low · A refused repetition can leave the user with the new rights

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-store+glue+frt-sync` / R-04
- **Location:** `crates/frt-store/src/own.rs:236`

**Issue.** "refused" is assumed to mean that fdb still has the old rights. After a crash between `change_rights` and `Ready`, fdb already has the new ones. If the repetition is then refused (the store is opened with a schema that lacks a table of the new grant), `Ready(old)` is written while the user keeps the new rights.

**Evidence.** own.rs:277-278 → 236-237 Err → 252 → 255.

All places: crates/frt-store/src/own.rs:236-258

**Fix.** Apply the statements of `old` (or drop the user) before writing it.

**Test.** Crash copy at `RightsChanged`, reopen with the smaller schema, compare `SHOW GRANTS`.

**At HEAD.** Still present (own.rs:818-845)

### F-005 · Low · A table that is gone gives `NotFound` instead of `Revoked`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+glue+frt-sync` / R-06
- **Location:** `crates/frt-store/src/app.rs:209`

**Issue.** `check` succeeded before, then the grant loses the whole table. The repetition clears `targets`, `ingest_target` fails with `TableNotFound`, and the answer is `NotFound` instead of `Revoked`. Only queries use `Failure::Preparing`.

**Evidence.** app.rs:189-190 → 210 `?` → `Running` → answer.rs:41.

All places: crates/frt-store/src/app.rs:209-212, 298-301

**Fix.** Map a failed `ingest_target` on a repeat through `answer_to_preparing_again`.

**Test.** Remove the table from the grant between two checks.

**At HEAD.** Not checked (`Checker` was rewritten)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store+glue+frt-sync`: F-001 (Limits in memory stay old when a grant change is finished later); F-004 (A refused repetition can leave the user with the new rights); F-005 (A table that is gone gives `NotFound` instead of `Revoked`)
- `dom:security`: F-002 (An old `App` handle works for a new installation with the same number); F-003 (Rights on tables outside of the current schema are never revoked)

## 6. High-leverage tests to add

1. Fail (not crash) at each `Moment`, then continue with `grant_of`, `install` or `change_grant` on the same store. Compare rights and effective limits with a fresh store.
2. Crash during `finish_all` itself, and reopen with a smaller schema after each `Moment`.
3. Property: random grant sequences. After each, `SHOW GRANTS` equals a store that only ever had the last grant.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Whether `delete_app` can fail with `DatabaseFull` in practice. Any I/O error is enough for F-001.
- After `CommitOutcomeUnknown`, fdb's `check_known` returns `InvalidSchema`, which frt classes as `Bug`, i.e. "refused". Here `has_user` (own.rs:239) fails first and prevents that. HEAD no longer has that call. Whether `must_reopen` covers it there was not traced.
