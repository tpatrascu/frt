# Audit of `4394efc` · store implement phase A of step S1

Commit of 2026-12-25, range `4394efc^..4394efc`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 4 Low

The commit adds the crate `frt-store`. It opens one database for several apps, turns a `Grant` into rights of an fdb user, repeats interrupted changes after a crash, and checks queries and changes with the rights of the app. On the normal paths all of this works, and the three parts of the exit check have tests. The weak places are failures without a crash and unusual limits. An old `App` handle works for the next app with the same number (F-001). A full database blocks the removal of apps and can block opening (F-002). The limits in memory can stay old (F-003). Grants with very little memory are accepted, although no call can work then (F-004). Rights to tables outside of the current schema stay in fdb (F-005). Today F-002, F-003, F-004 and F-007 are still open. F-001 is fixed except after the failed removal in F-003.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An old `App` handle gets the rights of the next app with its number | `crates/frt-store/src/app.rs:111` |
| F-002 | Medium | A full database blocks the removal of apps and can block opening | `crates/frt-store/src/own.rs:297` |
| F-003 | Medium | The limits in memory stay old when a failed change is finished later | `crates/frt-store/src/store.rs:99` |
| F-004 | Medium | Grants with less than 64 KiB of memory are accepted, but no call works | `crates/frt-store/src/own.rs:310` |
| F-005 | Medium | Rights to tables outside of the current schema are never revoked | `crates/frt-store/src/grant.rs:211` |
| F-006 | Low | In an unoptimized build, a short condition with many operators ends the process | `crates/frt-store/src/grant.rs:99` |
| F-007 | Low | A refused repetition records the old grant while fdb keeps the new rights | `crates/frt-store/src/own.rs:237` |
| F-008 | Low | `check` answers `NotFound` instead of `Revoked` after the app lost a table | `crates/frt-store/src/app.rs:210` |
| F-009 | Low | The log can contain an earlier error instead of the current one | `crates/frt-store/src/app.rs:312` |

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
| R-01 | `Store::open(path, schema, settings)` creates the store's own tables before any app has rights; `own.rs` is the only file with user-less sessions/OwnedTransaction, and a test proves it | `sub:frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/own.rs:108-140 creates `frt_members` and `frt_apps` before any rights. crates/frt-store/src/rights_tests.rs:484-518 searches the sources for sessions without a user. |
| R-02 | Defaults of all shared columns live with the schema (filled in by the author's store) | `sub:frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/schema.rs:14-58 and crates/frt-sync/src/tx_fdb.rs:209-233 keep and check the defaults. The plan leaves filling them in to phase C. |
| R-03 | `grant.rs`: user name is a number never from the app; names quoted; condition parsed as ONE expression and reprinted; `frt_` tables and rights without the key refused | `sub:frt-store+glue+frt-sync` | Partial | F-005, F-006 | crates/frt-store/src/grant.rs:78-103 and 129-138 quote names, parse one expression and refuse grants without the key. Old rights can survive, and a long condition is a danger. |
| R-04 | Install/change/remove are crash-safe (changing -> change_rights -> ready; reopened store repeats; refused grant keeps the old one) | `sub:frt-store+glue+frt-sync` | Partial | F-002, F-003, F-007 | crates/frt-store/src/own.rs:226-302 has the three states and repeats them, and crates/frt-store/src/crash_tests.rs:79-137 tests four moments. Failures without a crash are not covered. |
| R-05 | Several sessions per app, each with user, one worker, memory limit, allowed kinds only | `sub:frt-store+glue+frt-sync` | Partial | F-001, F-004 | crates/frt-store/src/own.rs:159-166 sets the user, one worker and the allowed kinds. The user name does not belong to one installation, and the memory limit has no lower bound. |
| R-06 | Prepare outside transactions; on RightsChanged/StatementInvalidated/IngestTargetInvalid prepare again, 3 attempts, then hold rights changes; lost right -> Revoked | `sub:frt-store+glue+frt-sync` | Partial | F-008 | crates/frt-store/src/app.rs:273-308 repeats three times and then holds back changes of rights. A lost table in `check` is not `Revoked`. |
| R-07 | `answer.rs`: no wildcard; only the fixed error list leaves; the original goes to the log | `sub:frt-store+glue+frt-sync` | Met | F-009 | crates/frt-store/src/answer.rs:37-126 lists all errors without a wildcard. The log can contain the wrong text. |
| R-08 | Exit check: grant gives exactly its rows/columns; crash at every point of install/change/remove; 1,000 rights changes never disturb another app | `sub:frt-store+glue+frt-sync` | Met | — | crates/frt-store/src/rights_tests.rs:47-73, 119-173 and 321-364, crates/frt-store/src/crash_tests.rs:79-137 |

## 4. Canonical findings

### F-001 · Medium · An old `App` handle gets the rights of the next app with its number

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store+glue+frt-sync` / R-05
- **Location:** `crates/frt-store/src/app.rs:111`

**Issue.** An `App` belongs to a user name and not to one installation.
1. The host keeps the `App` of app 17 and removes app 17.
2. It installs another app with the number 17.
3. `App::session` of the old handle finds the new user `app_17` by its name and succeeds.
4. The old handle prepares its own queries again, now with the rights of the new app. It also keeps its old `Shared`, so a later `change_grant` does not reach its memory limit.

The code says that a new app with the same number is another one. The test only checks a session that was opened before the removal.

**Evidence.** crates/frt-store/src/store.rs:117-122 only removes the entry from the map. crates/frt-store/src/app.rs:111-124 → crates/frt-store/src/own.rs:159-166 `set_user(Some("app_17"))` → fdb `8366dba` src/rights/mod.rs:197-202 finds users by name → crates/frt-store/src/app.rs:237-245 prepares the old SQL. Test: crates/frt-store/src/rights_tests.rs:269-276.

**Fix.** Mark the `Shared` of an app as removed, and let `session` and every call check that.

**Test.** Keep an `App`, remove the app, install another one with the same number, and expect an error from `session` of the old handle.

**At HEAD.** Fixed in `09dc1a4` with `Shared::is_removed` (crates/frt-store/src/app.rs:104-110 and 509). It still happens after a removal that failed halfway, see F-003.

### F-002 · Medium · A full database blocks the removal of apps and can block opening

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+glue+frt-sync` / R-04
- **Location:** `crates/frt-store/src/own.rs:297`

**Issue.** With `max_database_bytes`, fdb keeps a reserve for `DELETE` and for changes of rights. The store begins both `remove` and `change_grant` with an `INSERT ... ON CONFLICT DO UPDATE`, which may not use this reserve.
- In a full database, `remove` and a grant with fewer rights fail with `DatabaseFull` before any right is taken away.
- If the limit is reached between `Changing` and `Ready`, `change_rights` still works, but writing `Ready` fails. At the next start `finish_all` repeats this and fails the same way. Then `Store::open` fails for all apps because of one row, until somebody raises the limit.

The default has no limit, so this only affects hosts that set one.

**Evidence.** crates/frt-store/src/own.rs:295-299 → 205-210 writes the state first. 234-256 changes rights and then writes `Ready`. 273-281 passes on the first error, and 138 passes it on to `Store::open`. fdb `8366dba` src/storage/usage.rs:402-406 allows the reserve only to `Reserve::Delete` and `Reserve::Release`.

**Fix.** Let the tables of the store use the reserve of fdb, or remove the rights first when a grant gets smaller. Let `finish_all` report the app that failed and open the store for the others.

**Test.** Fill a database up to `max_database_bytes`, then expect that `remove` works. Repeat with a limit that is reached at `Moment::RightsChanged`, and expect that the store opens.

**At HEAD.** Still present (crates/frt-store/src/own.rs:786, 841, 877-884, 900).

### F-003 · Medium · The limits in memory stay old when a failed change is finished later

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+glue+frt-sync` / R-04
- **Location:** `crates/frt-store/src/store.rs:99`

**Issue.** `Own::current` finishes what an earlier error has interrupted. `Store` updates its map only if the first call succeeded.
- `change_grant` changes the rights in fdb, and then writing `Ready` fails, for example because the database is full. `?` skips `set_limits`. A later `open_app` finishes the change. fdb and `grant_of` then have the new grant, but `or_insert_with` keeps the old memory limit.
- `remove` drops the user, and then deleting the row fails. `?` skips `apps.remove`. A second `remove` finishes the removal and returns `NotInstalled`, so the entry stays. The next app that is installed with this number gets the old limit.

**Evidence.** crates/frt-store/src/store.rs:109 and 119 return before the map changes. crates/frt-store/src/own.rs:253-257 and 266 can fail after the rights have changed. crates/frt-store/src/own.rs:284-288 finishes later, and crates/frt-store/src/store.rs:97-99 takes the old entry.

**Fix.** Always set the limits from the grant in `open_app`. Remove the entry from the map before the removal begins, or whenever `current` finds no app.

**Test.** Return an error once at `Moment::RightsChanged` of `change_grant` with a smaller limit, open the app again, and expect `TooLarge` for a query that only fitted into the old limit. Do the same with `remove` and a new installation.

**At HEAD.** Still present (crates/frt-store/src/store.rs:286-287, 305-309 and 317-322). `Shared::remove` is skipped too, so the old handles of F-001 work again in this case.

### F-004 · Medium · Grants with less than 64 KiB of memory are accepted, but no call works

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+glue+frt-sync` / R-05
- **Location:** `crates/frt-store/src/own.rs:310`

**Issue.** `check_grant` accepts every limit from 1 byte on. fdb refuses `statement_memory_limit_bytes` below 64 KiB.
- `change_grant` with 1,000 bytes returns `Ok`. After that, every `query` and `check` of this app ends with `Invalid`, as if the app had made a mistake.
- `install` with such a grant and a query returns `Error::Database`, because `set_limits` fails before the query is prepared. `Store::install` only removes the app after `Error::Query`. So the app stays installed, and the next attempt says `Installed`.

**Evidence.** crates/frt-store/src/own.rs:309-314 → crates/frt-store/src/app.rs:262-270 → fdb `8366dba` src/sql/settings.rs:17 and 337-342 return `SqlExec`. crates/frt-store/src/app.rs:283 and 298-301 turn it into `Invalid`. crates/frt-store/src/app.rs:251 and crates/frt-store/src/store.rs:86 show the failed installation.

**Fix.** Use the lower limit of fdb in `check_grant`.

**Test.** Expect `Error::Grant` from `install` and `change_grant` for 1 byte and for one byte less than 64 KiB, and a working query with exactly 64 KiB.

**At HEAD.** Still present for `change_grant` (crates/frt-store/src/own.rs:402). `install` now removes the app again, because this error has become an `Error::Query`.

### F-005 · Medium · Rights to tables outside of the current schema are never revoked

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store+glue+frt-sync` / R-03
- **Location:** `crates/frt-store/src/grant.rs:211`

**Issue.** Every change of a grant begins with `REVOKE ALL` for the tables of the schema that is open now. fdb can have rights to other tables.
1. A store with `tasks` and `lists` gives an app both tables.
2. The host opens the store with a schema that only contains `tasks`. This works, because tables that are not in the schema are ignored.
3. `change_grant` allows only `tasks` and returns `Ok`.
4. The right to `lists` stays in fdb. A query of the app on `lists` still works, although the saved grant does not contain it.

**Evidence.** crates/frt-store/src/own.rs:236 → crates/frt-store/src/grant.rs:211 → 308-313 uses only `schema.tables()`. crates/frt-store/src/own.rs:125-129 opens the store without an error for additional tables.

**Fix.** Replace all rights of the user in fdb, and not only those of known tables.

**Test.** Do the four steps above and expect that `SHOW GRANTS` equals that of a new installation.

**At HEAD.** Fixed in `49cb559`. `set_user_grants` of fdb first drops all rights of the user (crates/frt-store/src/own.rs:825).

### F-006 · Low · In an unoptimized build, a short condition with many operators ends the process

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-store+glue+frt-sync` / R-03
- **Location:** `crates/frt-store/src/grant.rs:99`

**Issue.** `one_expression` limits a condition to 4,096 bytes, but not its depth. `price = 1+1+1...` adds one level for every two bytes, so about 2,000 levels are possible. Parsing and printing are protected by `sqlparser`, but comparing both expressions with `!=` and dropping them call themselves once for each level. A stack that is used up ends the whole process, and with it all apps. The text can come from an app, as the comment at the top of the file says. Nothing has been saved at this point, so the store opens again afterwards.

**Evidence.** crates/frt-store/src/own.rs:307 → crates/frt-store/src/grant.rs:96-99. In sqlparser 0.64.0, src/ast/mod.rs:948 derives `PartialEq` for `Expr`, and only `Display` is marked as recursive (1795). I followed the path, but I did not measure how much stack each level needs. The next phases name exactly this danger for `1+1+1...` and test it with 2,000 terms.

**Fix.** Read conditions in a thread with a large stack, or limit the depth.

**Test.** Check a condition with 2,000 times `+1` in a thread with the usual stack of 2 MiB.

**At HEAD.** Fixed in `e24cad6` with `with_deep_stack`, and replaced in `49cb559` by `check_one_expression`.

**Checked.** The reviewer rated this Medium without a measurement. The orchestrator ran `one_expression` with the longest allowed condition (4,096 bytes of `+1`) and sqlparser 0.64.0. Optimized, it works even with a stack of 256 KiB. Unoptimized, it needs more than 4 MiB and ends the process with "stack overflow". So it concerns tests and development, but no release build.

### F-007 · Low · A refused repetition records the old grant while fdb keeps the new rights

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+glue+frt-sync` / R-04
- **Location:** `crates/frt-store/src/own.rs:237`

**Issue.** `finish` assumes that fdb still has the old rights if the new grant is refused. After a crash between `change_rights` and `Ready`, fdb already has the new ones. If the store is then opened with a schema that lacks a table of the new grant, `statements` fails. The store writes `Ready` with the old grant, and the user keeps the new rights.

**Evidence.** crates/frt-store/src/own.rs:278 → 236-237 sets `refused` without a change in fdb → 252 takes `old` → 255 writes it.

**Fix.** Apply the old grant again before writing it, or drop the user if there was none.

**Test.** Make a copy at `Moment::RightsChanged`, open it with the smaller schema, and compare `SHOW GRANTS` with the grant that the store returns.

**At HEAD.** Still present (crates/frt-store/src/own.rs:817-845).

### F-008 · Low · `check` answers `NotFound` instead of `Revoked` after the app lost a table

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+glue+frt-sync` / R-06
- **Location:** `crates/frt-store/src/app.rs:210`

**Issue.** The plan demands `Revoked` if a repeated call fails because a right is gone. When the grant loses a whole table, `check` forgets its targets and asks for the target again. That fails with `TableNotFound`, which becomes `NotFound`. An app can take this for a mistake in its own call. The test only covers a lost action on a table that is still readable.

**Evidence.** crates/frt-store/src/app.rs:189-190 clears `targets` → 210 returns the error with `?` → 136-140 makes it `Failure::Running` → 298-301 → crates/frt-store/src/answer.rs:41-44. Test: crates/frt-store/src/rights_tests.rs:235.

**Fix.** Treat a failed `ingest_target` like a query that cannot be prepared again.

**Test.** Check a change, remove the table from the grant, and expect `Revoked` from the same check.

**At HEAD.** The code is gone. `6cc6b18` replaced the public `check`.

### F-009 · Low · The log can contain an earlier error instead of the current one

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-store+glue+frt-sync` / R-07
- **Location:** `crates/frt-store/src/app.rs:312`

**Issue.** `write_log` prefers `last_original_error`. fdb sets this value only for errors of statements with a user and never clears it. Errors from `set_setting`, `rows_to_record_batch` and `ExecBatch::with_weights` do not set it. If such a call fails after an earlier refusal, the log contains the text of the earlier refusal. With F-004, the developer then looks for the wrong cause.

**Evidence.** crates/frt-store/src/app.rs:311-317, called for the errors of 230, 231 and 266. fdb `8366dba` src/rights/errors.rs:349-366 and src/sql/mod.rs:152-155 set the value.

**Fix.** Write both texts, or clear the value before each call.

**Test.** Cause a refused query, then a failure in `set_limits`, and expect the second text in the log.

**At HEAD.** Fixed in `6bda8c4`. `log_error` writes both texts (crates/frt-store/src/app.rs:675-684).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store`: F-002 (A full database blocks the removal of apps and can block opening); F-003 (The limits in memory stay old when a failed change is finished later); F-004 (Grants with less than 64 KiB of memory are accepted, but no call works); F-007 (A refused repetition records the old grant while fdb keeps the new rights)

Nothing to do at HEAD: F-001, F-005, F-006, F-008, F-009

## 6. High-leverage tests to add

- Return an error, and not a crash, at each `Moment`. Then go on with `grant_of`, `install`, `change_grant` and `remove` on the same store, and compare rights and limits with a new store.
- Run random sequences of grants, also with changing schemas. After each one, `SHOW GRANTS` must equal that of a store that only ever had the last grant.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

For F-006, `one_expression` was copied into a small program and run with stacks from 256 KiB to 8 MiB, optimized and unoptimized. Everything else rests on reading.

**Not verified:**

- `AppSession::prepare` turns every error of fdb into `Error::Query` (crates/frt-store/src/app.rs:253-259). So a failing disk during `install` would blame the query and remove the app. I did not find a realistic error at this place.
- The times and counts in plans/store_s1_results.md. Nothing was run.
