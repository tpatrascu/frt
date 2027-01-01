# Audit of `76005f5` · update fdb

Commit of 2026-12-26, range `76005f5^..76005f5`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass** · no findings

The commit moves both fdb crates to `312142a` and gives the new error `Panicked` a meaning in `frt-store` and `frt-sync`. It adapts the tests and comments to the new rule of fdb that only the rights of an app itself end its queries. The specs and the new plan describe what fdb solves now and what the store still has to do. They say openly that the new fdb cannot open old database files. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-store+frt-sync` | `crates/frt-store/src/answer.rs` (3)<br>`crates/frt-store/src/app.rs` (4)<br>`crates/frt-store/src/housekeeping_tests.rs` (2)<br>`crates/frt-store/src/own.rs` (6)<br>`crates/frt-store/src/query_tests.rs` (22)<br>`crates/frt-store/src/rights_tests.rs` (9)<br>`crates/frt-store/src/write_tests.rs` (1)<br>`crates/frt-sync/src/errors.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (4) | claims and pins |
| `sub:docs` (low risk) | `plans/improvements_for_fdb1_plan.md` (88)<br>`plans/store_s2_plan.md` (3)<br>`specs/frt_store.md` (2)<br>`specs/improvements_for_fdb1.md` (58) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/improvements_for_fdb1_plan.md, section "2. A — Upgrade and keep the existing contracts", as of 76005f5.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Update `fdb` and `fdb-query` together in [Cargo.lock]. Keep both error matches exhaustive. A panic computing a view is a [view error in sync], so a failed commit is a device failure and never a replicated rejection. The [app answer] is `Internal`. Keep panic text in host diagnostics. | `sub:frt-store+frt-sync` | Met | — | Cargo.lock:582 and 597 have the same revision. crates/frt-store/src/answer.rs:80 gives `Internal`. crates/frt-sync/src/errors.rs:118 puts a panic into `Class::View`, so `committed` returns `Error::Device`, tested at line 221. Both matches have no wildcard. The text stays in the log of the host through `write_log` (crates/frt-store/src/app.rs) and crates/frt-store/src/writer.rs:339 |
| R-02 | Change the [paused query test] to require all rows after another app's grant changes. Exercise `Busy` with a change to the querying app that still allows the query, and `Revoked` with lost access or removal. In [the stale statement test], change the same user's visible rows so an old statement really is stale. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/query_tests.rs:475-516 expects all 5,000 rows after a change for another app, then `Busy`, then `Revoked` twice. crates/frt-store/src/rights_tests.rs:368-380 changes the grant of the same app, so that the old statement is outdated, and expects 3 rows instead of 1 |
| R-03 | In the [index retry test], checkpoint after the bulk delete. Otherwise the log can consume the space needed by the write that should trigger a retry. Keep the checks for an initial failure, no idle retry and eventual index creation. | `sub:frt-store+frt-sync` | Met | — | crates/frt-store/src/housekeeping_tests.rs:745-747. The checks for the first failure, no repetition while idle and the finished index are unchanged |
| R-04 | FI-19 and FI-21 are available for [store S2]. When wiring its view readers, handle `EvictionReason::Panicked` separately from an ordinary query failure. Verify a failed in-memory view leaves other views and commits usable. FI-22 and FI-23 require no new FRT feature here. FI-26 is independent. | `sub:frt-store+frt-sync` | Met | — | This is a task for a later step, and plans/store_s2_plan.md:7 and 190 record it there. Nothing in the store reads a view at this commit |
| R-05 | Exit check: every phase leaves all checks passing | `sub:frt-store+frt-sync` | Unverified | — | plans/improvements_for_fdb1_plan.md:77 reports the checks. Its numbers fit the sources: 115 tests in `frt-sync`, and 133 in `frt-store`, of which 4 are ignored |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 76005f5^:plans/improvements_for_fdb1_plan.md`) | `sub:frt-store+frt-sync` | Met | — | The plan is new. specs/improvements_for_fdb1.md no longer asks for opening the database again after every `Io`. The reason is given, and it fits what FI-20 of fdb promises at this revision |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Save a batch while a view on its table panics. The app must get `Internal`, the text must be only in the log of the host, and the next batch must be saved.
- Change the grant of an app again and again in a way that still allows its small queries. None of them may fail, because the store repeats them until the first batch.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- That a database of `9f8750c` fails with `CorruptWal` in `312142a`. The changed checkpoint record in fdb makes it plausible, but I ran nothing.
- The reported test results.
