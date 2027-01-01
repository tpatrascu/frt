# Audit of `49cb559` · FDB2 E: give fdb rights and indexes as data instead of SQL

Commit of 2026-12-27, range `49cb559^..49cb559`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

Rights and indexes reach fdb as data. Store and fdb read a condition with the same parser, so nothing can be added to it.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store` | `crates/frt-store/src/app_schema.rs` (32)<br>`crates/frt-store/src/grant.rs` (173)<br>`crates/frt-store/src/own.rs` (86)<br>`crates/frt-store/src/rights_tests.rs` (132)<br>`crates/frt-store/src/schema.rs` (4)<br>`crates/frt-store/tests/same_as_store.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:docs` (low risk) | `plans/improvements_for_fdb2_results.md` (33)<br>`specs/frt_store.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb2_plan.md, section "6. E — Replace host SQL for rights and indexes (FI-34)", as of 49cb559^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | In [grant.rs] replace the SQL list with `Vec<TableGrantSpec>`. Keep space and condition bounds, duplicate checks, key and column validation, defaults and write restrictions. Supply original relation and column names, masks for select/insert/update and unmasked delete only when allowed. Remove revoke-all SQL, `parse_and_print` an | `sub:frt-store` | Met | — | grant.rs:148, 255 |
| R-02 | **Protect the space restriction.** fdb checks the complete predicate as one expression. Concatenating unchecked text such as `done) OR (TRUE` inside `space IN (…) AND (…)` would still produce one valid expression. Reuse the single-expression and end-of-input check in [package validation] for the raw fragment before composition,  | `sub:frt-store` | Met | — | grant.rs:219, app_schema.rs `check_one_expression`. The store and fdb use the same parser and dialect |
| R-03 | In `own.rs` update `validate_grant`, `finish` and `change_rights`. Inside the rights write lock and `Mutation::Rights` call `db.set_user_grants(&app.user(), &[Action::CreateView], &grants)`. Update the in-memory map only after success. Remove the create-user probe on replacement. On removal use `apply_rights` with `RightsStateme | `sub:frt-store` | Met | — | own.rs:610. `DropUser` accepts `UserNotFound`, and the map changes only after success |
| R-04 | In `Own::create_index` decode [Parts], resolve `db.table_id` and convert column numbers to ordered zero-based positions. Call `create_index_with_cancel(name, table_id, positions, false, token)` inside `maintain`. Remove the temporary SQL session. Renew plans and report creation only on success. | `sub:frt-store` | Met | — | own.rs:860. `ColumnNo` is the zero-based position (frt-sync schema.rs `column`) |
| R-05 | Exit check: Replace SQL-string assertions with structured grants and effective access checks. Run adversarial conditions, unusual identifiers, unchanged and replaced rights, pending changes across crashes, and cancellation during index build. Run `rights_tests`, `crash_tests` and `housekeeping_tests`. Extend the host-access check in `rights_tests` to cover the new privileged calls. | `sub:frt-store` | Met | — | rights_tests.rs:351, 414, and the extended list of host-only calls |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 49cb559^:plans/improvements_for_fdb2_plan.md`) | `sub:frt-store` | Met | — | one wrong count ("21 of them forbidden", the test has 23), corrected in 696e751 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

fuzz conditions built from quotes, comments, `\r`, `$$` and parentheses. No accepted one may show a row of another space.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** nothing further.
