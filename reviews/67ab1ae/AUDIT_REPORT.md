# Audit of `67ab1ae` · app a2 phase F: the channel to the store

Commit of 2026-12-29, range `67ab1ae^..67ab1ae`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 1 Medium, 2 Low

Apps talk to the store in its own process, connect again by themselves and send a batch again with the same number. If that repeated batch is answered with `Busy`, the app takes a new number, and a change that was already saved is saved a second time (F-001). This is rare, but nobody notices it. A refused live query does not wake the app (F-002). Both are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A resent batch answered with Busy can be saved twice | `crates/frt-app/src/remote.rs:372` |
| F-002 | Medium | A refused live query does not wake the app | `crates/frt-ipc/src/loop.rs:1601` |
| F-003 | Low | Dropped live queries stay open in the store | `crates/frt-app/src/live.rs:73` |
| F-004 | Low | The old broker test app was not replaced | `plans/app_a2_plan.md:6` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | `crates/frt-app/Cargo.toml` (11)<br>`crates/frt-app/build.rs` (12)<br>`crates/frt-app/src/backend.rs` (37)<br>`crates/frt-app/src/channels.rs` (74)<br>`crates/frt-app/src/command.rs` (12)<br>`crates/frt-app/src/lib.rs` (11)<br>`crates/frt-app/src/live.rs` (675)<br>`crates/frt-app/src/message.rs` (274)<br>`crates/frt-app/src/remote.rs` (391)<br>`crates/frt-app/src/rows.rs` (72)<br>`crates/frt-app/src/stage.rs` (40)<br>`crates/frt-app/src/store_backend.rs` (32)<br>`crates/frt-app/tests/in_process.rs` (154)<br>`crates/frt-app/tests/remote.rs` (1061)<br>`crates/frt-app/tests/stores/mod.rs` (549)<br>`crates/frt/Cargo.toml` (12)<br>`crates/frt/build.rs` (12)<br>`crates/frt/src/app.rs` (57)<br>`crates/frt/src/connection.rs` (105)<br>`crates/frt/src/database.rs` (118)<br>`crates/frt/src/lib.rs` (4)<br>`crates/frt/src/pane.rs` (67)<br>`crates/frt/tests/pane.rs` (140)<br>`crates/frt/tests/tasks.sql` (7)<br>`crates/frt-app-macros/src/app.rs` (91)<br>`crates/frt-cli/Cargo.toml` (3)<br>`crates/frt-cli/tests/build.rs` (179)<br>`crates/frt-ipc/src/lib.rs` (4)<br>`crates/frt-ipc/src/loop.rs` (98) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (13) | claims and pins |
| `sub:docs` (low risk) | `plans/app_a2_plan.md` (2)<br>`plans/app_a2_results.md` (34)<br>`plans/implementation_order.md` (10)<br>`specs/frt_app.md` (24)<br>`specs/frt_ipc.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/app_a2_plan.md, section "10. F — The channel to the store", as of 67ab1ae^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`remote.rs`** implements `Backend` over the channels of S2: reading a row, submitting, previews, groups of live queries, regions that are used in place. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Met | F-001, F-003 | crates/frt-app/src/remote.rs:325-385 (get, query, submit, preview), crates/frt-app/src/live.rs:458-607 (groups, regions used in place) |
| R-02 | **Threads** as in the [spec]: UI, channels, commands. The UI thread never waits for the store. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Met | F-002 | crates/frt-app/src/live.rs:152-172, 275-291 (nothing waits past the budget), crates/frt-app/src/channels.rs:16-50 |
| R-03 | **`Busy`** is new for the library: a command waits 20, 50 and 100 ms and then gives up. Before, it failed at once. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Met | F-001 | crates/frt-app/src/stage.rs, `BUSY_PAUSES` and `Stage::ask` |
| R-04 | **If the store ends,** calls end with `Closed`. The library connects again when the broker says so, and `LiveTable`s keep their rows until the first bundle. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Partial | F-001 | reconnect and kept rows: crates/frt-app/src/live.rs:396-440; same number on resend: crates/frt-app/src/remote.rs:345-376. The guarantee breaks if a resend is answered with `Busy` |
| R-05 | **Same tests, both ways:** `FRT_STORE=process cargo test` runs all tests of `frt-app` with a store in another process, in the real sandbox. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Met | — | crates/frt-app/tests/stores/mod.rs:78-94; all 17 tests of in_process.rs use `Place::chosen()` |
| R-06 | The app of B1 and B2 (`frt-b1-app`) is replaced by one that is written with `frt`. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Missing | F-004 | `frt-b1-app` is not replaced; plans/app_a2_plan.md:6 and the results say so |
| R-07 | Exit check: All 16 tests with a store and the random runs of A1 have the same results both ways. An app that was built with `frt build` runs in the real sandbox and changes a row. | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Met | — | crates/frt-app/tests/remote.rs:298-369; crates/frt-cli/tests/build.rs, `it_changes_rows_in_its_sandbox` |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 67ab1ae^:plans/app_a2_plan.md`) | `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` | Partial | F-001 | Mostly truthful. One claim is not generally true: "If the right is gone after the batch was sent, the answer is also `Closed` and not `Denied`" |

## 4. Canonical findings

### F-001 · High · A resent batch answered with Busy can be saved twice

- **Severity / Confidence / Category / Slice / Req:** High / Confidence / `bug` / `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` / R-03, R-04
- **Location:** `crates/frt-app/src/remote.rs:372`

**Issue.** `submit` remembers `is_sent`, but uses it only when connecting fails. Any reply other than `Closed` to a resend is returned as it is.
1. A command adds 1 vote. The store commits batch number 7 and ends before it replies.
2. The resend of 7 gets `Refused(Busy)`. The store checks the rate limit and the queue before it looks whether 7 is already saved.
3. `Remote::submit` returns `Busy`. `Stage::ask` assumes that nothing has happened, and calls `submit` again.
4. That call takes number 8, so the vote is saved twice. An insert would instead report "exists" for its own row.
`Busy` on a resend needs a used-up budget of the app (50/s, burst 100, shared by all its channels and previews) or 32 waiting batches. A new store starts with a full budget, so this is rare, but it is silent.
In the same way, a resend answered with `Refused(Revoked)` returns `Denied`, although the batch may be saved. That contradicts the results document.

**Evidence.** remote.rs:348 (new number for each call) → 368-371 (`Closed`, `is_sent = true`) → crates/frt-store/src/writer.rs:273-282 (`Revoked` and `Busy` before `save`; the check for a known number is only at 421-428) → crates/frt-store/src/serve.rs:229-231 → crates/frt-app/src/message.rs:213 → remote.rs:372 → `Stage::ask` in stage.rs calls `backend.submit` again

**Fix.** Once `is_sent` is true, handle `Busy` inside `Remote::submit` with pauses and the same number. Turn a remaining `Busy` or `Denied` into `Closed`. Or let the caller choose the number once per commit.

**Test.** With `Script`, close the channel of the first submit, answer the second with `Refused(Busy)`, and assert that the third has the same (session, number). Repeat with `Refused(Revoked)` and expect `Closed`.

**At HEAD.** Still present (crates/frt-app/src/remote.rs:372; `Stage::ask` at crates/frt-app/src/stage.rs:124-135)

**Checked.** `submit` returns every answer except `Closed` as it is (remote.rs:372), `Stage::ask` calls it again after `Busy` (stage.rs:130), and each call takes a new number (remote.rs:348). The store looks at the rate (writer.rs:281) before it looks whether the number is known (writer.rs:422). Raised from Medium to High, because the result is wrong data that stays, in the case for which the numbers were made.

### F-002 · Medium · A refused live query does not wake the app

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` / R-02
- **Location:** `crates/frt-ipc/src/loop.rs:1601`

**Issue.** `on_wake` runs only for events and for channels that close, never for replies. The refusal of `Add` or `Change` is found only when somebody calls `take` again.
- A pane adds one query, and the store refuses it (`Busy` above 100 queries, `Invalid`, `TooLarge`). `take` has already returned `Nothing`, which becomes `NoChanges`, and the frame driver clears `pending_data`. The reply then arrives without a wake. The list stays empty without a reason until something else wakes the app.
- `LiveQueries::next(&[], 30 s)` sleeps the full 30 s, although its documentation says that it returns if a query has ended.

**Evidence.** live.rs:611-620 (send `Add`) → 463-466 (`Ok(None)`) → crates/frt/src/pane.rs:155 → crates/frt-ui/src/frame.rs:1006-1008; the reply completes at loop.rs:1606-1610 without `on_wake`; `next` waits at live.rs:306-311

All places: crates/frt-ipc/src/loop.rs:1601-1616

**Fix.** Wake when the reply to a call from `start_unary` arrives, or at least for refused `Add` and `Change` calls.

**Test.** With `Script`, refuse an `Add` 50 ms after `next(&[], 10 s)` began. Assert that `next` returns within 1 s and that `take_ended` has the query. The existing test (remote.rs:830-850) polls `take` in a loop, so it cannot notice this.

**At HEAD.** Still present (crates/frt-ipc/src/loop.rs:1684-1699, crates/frt-app/src/live.rs:317-334)

### F-003 · Low · Dropped live queries stay open in the store

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `architecture` / `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc` / R-01
- **Location:** `crates/frt-app/src/live.rs:73`

**Issue.** `LiveQueries` has no `Drop`. `Shared.link` keeps the link alive for as long as the `Database` exists. If `on_start` takes the live queries, reads some rows and returns, no `Remove` is sent and no batch is released. The store keeps the views up to date until changes stay unread for 30 s. It keeps the regions given to the app (up to 64 MiB) until the app ends. `take_live` then returns `None`, so nobody can continue or clean up. A failing `Pane::follow` drops the group in the same way.

**Evidence.** crates/frt/src/database.rs:108-111 → drop → remote.rs:103 still holds the `Arc<Link>` → `Drop for Link` (remote.rs:278) does not run; crates/frt-store/src/regions.rs keeps what was `given`

**Fix.** Give up the link when `LiveQueries` is dropped, or send `Remove` and the releases and hand the group back to `Database`.

**Test.** Drop `LiveQueries` while the `Remote` lives, and assert that the store has no live queries and no held regions of the app.

**At HEAD.** Still present (no `Drop` in crates/frt-app/src/live.rs)

### F-004 · Low · The old broker test app was not replaced

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `missing-req` / `sub:docs` / R-06
- **Location:** `plans/app_a2_plan.md:6`

**Issue.** Point 6 of the phase is not done. It is disclosed with a reason (Y3 changes the same tests). Broker tests therefore still do not use the `frt` library, except for the new test in `frt-cli`.

**Evidence.** crates/frt-broker/src/bin/frt-b1-app.rs is unchanged

**Fix.** Move the ordinary broker tests to an app written with `frt`, and keep only the hostile parts.

**Test.** The moved broker tests themselves.

**At HEAD.** Still present (the file exists, and the plan still lists it as open)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc`: F-001 (A resent batch answered with Busy can be saved twice)
- `sub:docs`: F-004 (The old broker test app was not replaced)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app+frt+frt-app-macros+frt-cli+frt-ipc`: F-002 (A refused live query does not wake the app)
- `dom:architecture`: F-003 (Dropped live queries stay open in the store)

## 6. High-leverage tests to add

1. Property test with scripted stores: for each submit, choose at random between commit and close, transport `Timeout`, `Refused(Busy)`, `Refused(Revoked)` and commit. Each logical commit must be applied at most once, and must never be reported as refused if it was applied.
2. `every_command_is_saved_once_although_stores_end` with a small `batch_rate` and a second connection of the same app that uses up the budget. In-process stores now use 100,000 per second, so `Busy` never meets a killed store there.
3. An event-driven client that calls `take` only after a wake, with random refusals, late replies and closed channels. It must end in the same state as a client that polls.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- No tests were run. The counts in the results (57 repeats, nine planted mistakes, three ways) are not confirmed.
- Forms: `Stage` says that a form runs on the thread that draws, but `Remote::preview`, `get` and `submit` wait for a reconnect and for the reply. That would block the UI thread. In this commit `frt::Database` offers no way to open such a form, so I found no reachable case.
- A store that stays alive but never answers `Hello` would block `Shared::connect` without a limit (`wait_handshake`, remote.rs:151) while it holds the `connecting` lock. I did not check whether the broker always ends such a store.
