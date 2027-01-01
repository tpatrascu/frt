# Audit of `5cfbf9a` · broker b4 phase A: the contract with the UI service

Commit of 2026-12-30, range `5cfbf9a^..5cfbf9a`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The broker can ask the user questions through the UI service, starts it when needed, and accepts no answer in the first half second. One small finding: if a message gets too long, the names of spaces lose the number that tells them apart (F-001). It is still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Shortening removes the only part that tells spaces apart | `crates/frt-broker/src/names.rs:42` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/ask.rs` (253)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (21)<br>`crates/frt-broker/src/bin/frt-b4-shell.rs` (175)<br>`crates/frt-broker/src/install.rs` (87)<br>`crates/frt-broker/src/lib.rs` (8)<br>`crates/frt-broker/src/names.rs` (299)<br>`crates/frt-broker/src/reconcile.rs` (30)<br>`crates/frt-broker/src/serve.rs` (9)<br>`crates/frt-broker/src/shell.rs` (172)<br>`crates/frt-broker/tests/shell.rs` (461) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (16) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b4_plan.md` (2)<br>`plans/broker_b4_results.md` (60)<br>`plans/implementation_order.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b4_plan.md, section "5. A — The contract", as of 5cfbf9a^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `shell.frt` as in [3.1]. A `Prompt` with 5 paths and long names must fit into 64 KiB, so names have at most 64 characters, and longer ones are cut by the broker. | `sub:frt-broker` | Met | F-001 | crates/frt-broker/src/names.rs:85-104, test at 254 |
| R-02 | `shell.rs` serves it. The broker starts the UI service, like the sync service, and restarts it with growing pauses. While it is away, `SetVisible` keeps its last values for 5 s, then all apps count as hidden. | `sub:frt-broker` | Met | — | crates/frt-broker/src/shell.rs:314 (a question starts the service), 465-472 (new half second, hidden after 5 s); growing pauses in crates/frt-broker/src/ui_life.rs |
| R-03 | The calls of today's library (`start_app`, `set_visible`, `revoke`, `stop_apps`) stay for tests and for the command line. `Shell` uses the same functions. | `sub:frt-broker` | Met | — | the library and `Shell` both use crates/frt-broker/src/install.rs:233 |
| R-04 | Write the stand-in for the UI service, with a list of answers and delays. | `sub:frt-broker` | Met | — | crates/frt-broker/src/bin/frt-b4-shell.rs:62 |
| R-05 | Exit check: The stand-in opens an app, gets its pane, hides it, answers a prompt and ends in between. A second program that connects gets no `Shell`. 0 wakeups in 60 s if nothing happens. | `sub:frt-broker` | Met | — | crates/frt-broker/tests/shell.rs:166, 295, 422 |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5cfbf9a^:plans/broker_b4_plan.md`) | `sub:frt-broker` | Met | — | plans/broker_b4_results.md |

## 4. Canonical findings

### F-001 · Low · Shortening removes the only part that tells spaces apart

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker` / R-01
- **Location:** `crates/frt-broker/src/names.rs:42`

**Issue.** `space_name` puts the distinguishing number at the end ("<database> 1234abcd"). If a message is too long, `fit` cuts every name from the end, to 32, 16 and then 8 characters. Take a database name of 60 characters and a grant or `Item` prompt with 1,000 spaces. The first round leaves 31 equal characters and "…" for all of them. The user then chooses among 1,000 identical lines, although the code says that spaces are never left out so that the user can choose.

**Evidence.** `space_name` → `fit` (85) → does not fit (about 86 KB: 22 bytes + 64 for each) → `max /= 2` (95) → `cut` (64) drops the number. crates/frt-broker/src/install.rs:475 uses these names in `grant_infos`.

All places: crates/frt-broker/src/names.rs:42-52, 93-96

**Fix.** Shorten the database part and keep the number, for example with separate fields until the message is built.

**Test.** 1,000 spaces of a database with a name of 60 characters: after `fit`, all texts are different.

**At HEAD.** Still present (crates/frt-broker/src/names.rs:46, 93, 124)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-001 (Shortening removes the only part that tells spaces apart)

## 6. High-leverage tests to add

1. Property: after `fit`, names of spaces that differed before still differ.
2. The UI service ends between `hand_out` and `answer`, with several questions waiting and one withdrawn meanwhile. No `Allow` may count within 500 ms of the new `hand_out`.
3. `Answer` while the worker is busy for some seconds. A `grants` or `revoke` before it on the same channel waits for the worker, and so does the answer.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The 0 wakeups in 60 s: read only, not run.
