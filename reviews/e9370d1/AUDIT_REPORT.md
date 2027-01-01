# Audit of `e9370d1` · broker b3 phase B: offers on the thread of the caller, and time limits by what waits

Commit of 2026-12-27, range `e9370d1^..e9370d1`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

Unpacking no longer holds up revocations. The limit for a checker that hangs is applied twice (F-001), and the specification dropped a weakness that its own results still list (F-002, corrected since).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The checker's limit of 60 s applies twice | `crates/frt-broker/src/offer.rs:363` |
| F-002 | Low | The spec no longer mentions slow revoking on a stalled disk | `specs/frt_broker.md:404` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/src/install.rs` (282)<br>`crates/frt-broker/src/lib.rs` (6)<br>`crates/frt-broker/src/offer.rs` (370)<br>`crates/frt-broker/src/process.rs` (6)<br>`crates/frt-broker/src/reconcile.rs` (72)<br>`crates/frt-broker/src/serve.rs` (39)<br>`crates/frt-broker/tests/b3.rs` (265)<br>`crates/frt-broker/tests/bench_b2.rs` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:docs` (low risk) | `plans/broker_b3_results.md` (35)<br>`specs/frt_broker.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b3_plan.md, section "6. B — Offers next to the worker", as of e9370d1^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Move `offer` to `offer.rs`. It takes a copy of the state from the worker, then unpacks and checks on the thread of the caller. A lock allows one offer at a time. | `sub:frt-broker` | Met | — | crates/frt-broker/src/offer.rs:97-101, 196-209; lock at 197. The state is copied after unpacking, not before (documented) |
| R-02 | The checker has its own slot in the loop and 60 s. | `sub:frt-broker` | Met | F-001 | crates/frt-broker/src/offer.rs:350-369 |
| R-03 | `accept` compares the generation, as today. `update` repeats its offer once if the state has changed meanwhile, for example because a grant has expired. A second change returns an error. | `sub:frt-broker` | Met | — | crates/frt-broker/src/offer.rs:126-141, 164-177; install.rs `Context::is_current` |
| R-04 | Deleting packages at start happens before the first offer is possible. Dropping the broker waits for a running offer to stop: it is asked between two files. | `sub:frt-broker` | Met | — | cleanup runs in `startup` before `open` returns. Dropping cannot ask an offer to stop, so `stop_offers` was added (crates/frt-broker/src/offer.rs:144-150). A running checker is not interrupted |
| R-05 | Time limits after [D4]. | `sub:frt-broker` | Partial | — | crates/frt-broker/src/process.rs:35-43; reconcile.rs `remove_rights`. A killed store is not started again until phase C |
| R-06 | Exit check: While an offer is held in the middle of unpacking, revoking, expiry, removing another app and starting an app all finish. A crash during an offer leaves nothing behind after the next start. The crash tests of B2 pass. | `sub:frt-broker` | Met | — | tests/b3.rs `nothing_waits_for_an_offer`; b2_crash.rs scenario "unpack" |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show e9370d1^:plans/broker_b3_plan.md`) | `sub:frt-broker` | Partial | F-002 | the results document is open about its limits; the spec is not |

## 4. Canonical findings

### F-001 · Low · The checker's limit of 60 s applies twice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker` / R-02
- **Location:** `crates/frt-broker/src/offer.rs:363`

**Issue.** `rpc` waits up to `times.open`, then `process.wait` waits up to `times.open` again. A checker that answers after 59 s and then hangs (for example taken over by hostile SQL, which is why it is sandboxed) holds the offer for almost 120 s per database. During that time it holds the `running` lock, so other offers, updates and `accept` with changed choices wait. `stop_offers` cannot interrupt it, which also delays shutting down.

**Evidence.** Offer 97 → begin 99 (lock) → examine → check_choices 322 → run_checker 363 (60 s) → 364 (60 s).

All places: crates/frt-broker/src/offer.rs:363-364

**Fix.** Compute one deadline before the call, and give `wait` only what is left, or a short time once the answer is there.

**Test.** Freeze the checker right after its answer with a short `open`; the offer must fail within one `open`, not two.

**At HEAD.** Still present (crates/frt-broker/src/offer.rs:369-370)

### F-002 · Low · The spec no longer mentions slow revoking on a stalled disk

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-07
- **Location:** `specs/frt_broker.md:404`

**Issue.** The commit replaces the "Known weakness" entry with only the good number (26 ms on a quiet disk). Its own results document measured a median of 121 ms and at most 3.7 s with a stalled disk, and lists this as still open (plans/broker_b3_results.md:50-58). A reader of the spec concludes that the weakness is gone.

**Evidence.** Diff of specs/frt_broker.md against plans/broker_b3_results.md:50-58.

**Fix.** Add the stalled-disk numbers to the same entry.

**Test.** None, documentation only.

**At HEAD.** Fixed (specs/frt_broker.md:419 names a stall of 11 s)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-001 (The checker's limit of 60 s applies twice)
- `sub:docs`: F-002 (The spec no longer mentions slow revoking on a stalled disk)

## 6. High-leverage tests to add

1. Hold the checker, not only the unpacking, and run revoke, expiry, `remove_app` and `start_app` meanwhile.
2. `accept` with changed choices while the state changes between `check_choices` and `finish`: must return "stale offer" and leave no staging folder.
3. `stop_offers` while a checker is frozen: bounded time, no scope and no staging folder left.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The timings in the results table and the claim that all seven planted mistakes were caught. I ran nothing.
- An offer whose source blocks in `open` or `read` (a pipe without a writer, a dead network mount) looks uninterruptible by `stop_offers`, because `Stoppable` checks only before a read. I did not rate it, since the comment promises only "at its next read".
