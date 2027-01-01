# Audit of `3ec41f8` · store s2 phase F: measure live queries in two processes

Commit of 2026-12-28, range `3ec41f8^..3ec41f8`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass** · no findings

The measuring program covers what the plan asks for. The document says openly that 16 apps exceed a limit and what was not measured.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/examples/live_group_times.rs` (579) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:docs` (low risk) | `plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (120)<br>`specs/frt_store.md` (17)<br>`specs/improvements_for_fdb1.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s2_plan.md, section "10. F — Measure and decide", as of 3ec41f8^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **A change comes back:** from `Submit` until the app has the bundle. With 100,000 and ten million rows, one and 100 open lists, 20 totals, and with other apps that have 100 live queries together. | `sub:frt-sim` | Met | — | crates/frt-sim/examples/live_group_times.rs:161, `client` |
| R-02 | **Opening and scrolling:** a list of 200 rows, a total and a join, with 100,000, one and ten million rows. | `sub:frt-sim` | Met | — | live_group_times.rs:396 `opening` |
| R-03 | **What live queries cost the writer:** a commit with 0, 10, 100 and 300 of them, for one row and for 2,000. | `sub:frt-sim` | Met | — | live_group_times.rs:162 (0/10/100/300 lists, one row and 2,000) |
| R-04 | **Memory** of the store with 1 and 16 apps with 20 live queries each, visible and hidden. Choose the memory for views from this. | `sub:frt-sim` | Met | — | live_group_times.rs:163 |
| R-05 | **A burst** of 500 commits: how many `Changed` and bundles, and how long until the app is up to date. | `sub:frt-sim` | Met | — | live_group_times.rs:421 `burst` |
| R-06 | (step 6) a change takes more than 8 ms p99 because of the store. On this VM's disk S1 already misses 8 ms, with and without expensive queries, which is [accepted]. So compare with its 10.26 to 12.23 ms there, | `sub:frt-sim` | Met | — | plans/store_s2_results.md, "Does the design hold?" |
| R-07 | (step 6) 100 open lists slow down a commit by more than 1 ms, | `sub:frt-sim` | Met | — | Results table: 0.2 to 0.3 ms |
| R-08 | (step 6) opening a list takes longer than 20 ms p99, with any number of rows. **[FDB2 J] measured 22 ms** with ten million rows, nearly all of it for disk syncs in fdb that a view in memory does not need. So fdb has to change, not this design, | `sub:frt-sim` | Met | — | Results table: p99 at most 8.4 ms |
| R-09 | (step 6) or a limit does not hold. | `sub:frt-sim` | Met | — | The example asserts that there were no evictions; the rest refers to phase E |
| R-10 | Write the results, and correct the spec and the settings marked "measured in S2".  | `sub:frt-sim` | Met | — | specs/frt_store.md sections 2, 4.2 and 8 |
| R-11 | Exit check: every phase leaves all checks passing | `sub:frt-sim` | Unverified | — | - |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 3ec41f8^:plans/store_s2_plan.md`) | `sub:frt-sim` | Met | — | Gaps are listed under "Not measured" |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

1. A group whose snapshots together come close to 64 MiB, measured in `change` and `memory`.
2. 2,000-row commits next to totals and joins of the same app (the results name this as not measured).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- All measured numbers.
- How "without disk sync" was produced. The example has no switch for it, and the results do not say how.
