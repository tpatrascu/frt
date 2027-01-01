# Audit of `8f078cd` · sync: a copy brings no rows of other spaces

Commit of 2027-01-01, range `8f078cd^..8f078cd`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass**

Each row of a copy is now checked before it is written, also those that come from the outbox of the donor. All four places that write rows do it. A wrong row ends the join, and nothing of the copy stays.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-join` | `crates/frt-sync/src/join.rs` (17), `snapshot_tests.rs` (40) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | No row of another space is written | `sub:sync-join` | Met | — | `crates/frt-sync/src/join.rs:475`, `:494`, `:627`, `:655` |
| R-02 | This includes rows from the outbox of the donor | `sub:sync-join` | Met | — | `:494` and `:655`. The test uses this way (`snapshot_tests.rs:572`) |
| R-03 | The join ends without leaving anything | `sub:sync-join` | Met | — | the caller gives up, which calls `cleanup_partial_join` (`snapshot.rs:613`) |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those that are there.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator, because it is small. Without the check, `a_copy_brings_no_rows_of_other_spaces` fails in this commit (tried in a copy). Since `3a85af3` it no longer does, see F-001 of that report. The check itself is still there at HEAD and still needed.

`check_space` reads the first column of the key. All tables that are synchronized have the space there.

**Not verified:**

- Nothing else.
