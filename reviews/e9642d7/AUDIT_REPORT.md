# Audit of `e9642d7` · broker b4 phase B: which data could reach whom, and through which apps

Commit of 2026-12-30, range `e9642d7^..e9642d7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The broker can say through which apps data can get from one space to another, and to whom. The search was compared with a slow model, by the results. One small finding: a long list ends with an error that names the wrong reason (F-001). It is still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | `Paths` stops at the first credit and blames changed rights | `crates/frt-broker/src/shell.rs:518` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sim` | `crates/frt-broker/interfaces/shell.frt` (2)<br>`crates/frt-broker/src/bin/frt-b4-shell.rs` (18)<br>`crates/frt-broker/src/flow.rs` (606)<br>`crates/frt-broker/src/install.rs` (34)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/names.rs` (33)<br>`crates/frt-broker/src/shell.rs` (20)<br>`crates/frt-broker/src/spaces.rs` (39)<br>`crates/frt-broker/tests/shell.rs` (71)<br>`crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/src/flow.rs` (423)<br>`crates/frt-sim/src/main.rs` (14) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b4_plan.md` (4)<br>`plans/broker_b4_results.md` (63)<br>`plans/implementation_order.md` (2)<br>`specs/frt_broker.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b4_plan.md, section "6. B — The map of data flows", as of e9642d7^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **In:** for each app and database, the tables that it can read and write in each space, from manifest and choices. The members of each space. **Out:** pairs of source and drain, with the shortest way between them. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-broker/src/install.rs:476; crates/frt-broker/src/spaces.rs:257 |
| R-02 | **Three steps:** which app writes a table that another one reads. Which app reaches which. Then for each space: who reads it, whom these reach, and where they write. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-broker/src/flow.rs:177, 186, 308 |
| R-03 | **A pair is shown if** the drain has members who are not members of the source. The same person with two devices counts once. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-broker/src/flow.rs:131; people instead of devices in crates/frt-broker/src/spaces.rs:257 |
| R-04 | **The way:** the shortest one, and among equal ones that with the smallest numbers. So the same question always gives the same answer. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-broker/src/flow.rs:308 |
| R-05 | **An app without a space of its own** (`spaces` is empty in the choices, meaning all) reads and writes also those that come later. The map is computed with the spaces that exist. | `sub:frt-broker+frt-sim` | Met | — | `Access.spaces = None`, `spaces_of` in crates/frt-broker/src/flow.rs |
| R-06 | **What is new:** paths with the change, minus paths without it. A path counts by its source, its drain and the people. If only the way is another one, it is not new. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-broker/src/flow.rs:288 |
| R-07 | **Never in the loop.** The worker computes it from a copy of the state. If the state has changed when the result is there, it computes again, at most three times. Then it answers with what it has, plus the note that it may be incomplete. | `sub:frt-broker+frt-sim` | Met | F-001 | crates/frt-broker/src/flow.rs:361; crates/frt-broker/src/shell.rs:518 |
| R-08 | Writing a mark in a table counts as writing, also if only one column can be changed. An `UPDATE` or `DELETE` can carry one bit at a time. The slow reference does the same. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-broker/src/flow.rs:50 |
| R-09 | Exit check: `frt-sim --test flow`: 100,000 random sets of up to 8 apps, 10 spaces, 8 people and 5 tables. The pairs equal those of the slow reference. Each shown way exists, and none is shorter. 60 apps, 300 spaces and 20 tables take less than 100 ms. | `sub:frt-broker+frt-sim` | Met | — | crates/frt-sim/src/flow.rs:74-180, 310, 399 |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show e9642d7^:plans/broker_b4_plan.md`) | `sub:frt-broker+frt-sim` | Met | — | plans/broker_b4_results.md |

## 4. Canonical findings

### F-001 · Low · `Paths` stops at the first credit and blames changed rights

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-broker+frt-sim` / R-07
- **Location:** `crates/frt-broker/src/shell.rs:518`

**Issue.** `Paths` sends all ways from inside `on_call`, on the loop thread. New credit from the client cannot be read there. Once the initial credit is used up, the call ends with `Busy`, whatever the client reads. With 1 MiB of credit that is about 3,000 ways: about 60 spaces with different members and one app that may read and write a table in all of them. `Busy` is documented as "changed too often meanwhile, or a store has not said yet" (crates/frt-broker/interfaces/shell.frt:98), so asking again looks useful but never helps. The largest map in the results has 89,700 ways, which `Paths` could never deliver.

**Evidence.** `sink(path)` (527) → `ctx.send_stream_item` → `credit <= 0` gives `Ok(false)` (crates/frt-ipc/src/channel.rs:725) → `Err(Error::Busy)` (642). Credit frames are only read by the loop that is calling `on_call` (crates/frt-ipc/src/loop.rs:809).

All places: crates/frt-broker/src/shell.rs:518-534, 642

**Fix.** Continue in `on_credit`, or limit the number on purpose and say how many are missing.

**Test.** One unrestricted app and 100 spaces with different members: the stream ends with `Ok` and 9,900 ways, or with a count of the others.

**At HEAD.** Still present (crates/frt-broker/src/shell.rs:577, 706). The real UI service stops at 1,000 ways by itself, so its users mostly do not see this.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-sim`: F-001 (`Paths` stops at the first credit and blames changed rights)

## 6. High-leverage tests to add

1. `Paths` with more bytes than the initial credit, with a client that reads slowly.
2. Real broker: a member joins while `settled` computes, with a hook between both copies. The answer must contain the new way or end with `Busy`.
3. Differential test of `Access::new` with random manifests: every table that a real store lets an app read or change is in `read` or `write`.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- 100,000 runs without a difference, and 2 to 29 ms: not run.
