# Audit of `d7ea40c` · sync y3: greet for a store that ended before it heard of a connection

Commit of 2027-01-01, range `d7ea40c^..d7ea40c`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The service now knows which devices a store has heard of, and greets for a store that ended before that. For a first connection this closes the gap. Two narrow cases are left in which a device counts as heard although the store could not greet it: a connection that is replaced while the store ends (F-001), and a store that confirms a device during its last words (F-002). In both, nobody speaks only if the same happens on the other side too.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A device counts as heard although the store has heard only of its last connection | `crates/frt-net/src/service.rs:415` |
| F-002 | Low | A store confirms a device that it can no longer greet | `crates/frt-broker/src/store_host.rs:587` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net+frt-sim` | `crates/frt-net/src/links.rs` (27)<br>`crates/frt-net/src/links_tests.rs` (37)<br>`crates/frt-net/src/service.rs` (26)<br>`crates/frt-sim/src/links.rs` (6)<br>`crates/frt-sim/src/net.rs` (16)<br>`tests/planted/mistakes.py` (2) | R-01, R-02, R-03, R-04 |
| `sub:docs` (low risk) | `plans/known_issues.md` (6)<br>`plans/sync_y3_results.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit and from the known issue that it removes (plans/known_issues.md at d7ea40c^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The service knows which devices a store has heard of, because the store confirms each one | `sub:frt-net+frt-sim` | Partial | F-001, F-002 | crates/frt-net/src/service.rs:496-498, :518, :523-527 |
| R-02 | It greets for a store only where that is missing | `sub:frt-net+frt-sim` | Met | F-001 | crates/frt-net/src/links.rs:568-574, `speak_for` at :1955 |
| R-03 | A store that has heard of a partner and has nothing new stays silent | `sub:frt-net+frt-sim` | Met | — | `messages_go_from_store_to_store_and_wake_up_one_that_sleeps` passes |
| R-04 | The new test fails without the correction (planted mistake 43) | `sub:frt-net+frt-sim` | Met | — | run: `a_store_that_ends_before_it_hears_of_a_connection_is_spoken_for` fails with mistake 43 and passes without it |

## 4. Canonical findings

### F-001 · Low · A device counts as heard although the store has heard only of its last connection

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:frt-net+frt-sim` / R-01, R-02
- **Location:** `crates/frt-net/src/service.rs:415`

**Issue.** `heard_of` belongs to a device, not to a connection, and an entry is removed only when `Lost` or `Reached` is taken out of the queue. If a connection is replaced while the store ends, these can still be in the queue. Then the service believes that the store has greeted on the new connection, and does not speak for it. If both stores end like this, both sides stay silent, which is the mistake that this commit corrects.
The time for this is short. A message that waits in front of them does not make it longer, because then the store is started again and greets by itself.
**The random runs cannot find it:** in the simulation, the entry is removed when the order is put into the queue, not when it is taken out.

**Evidence.** service.rs:443 the store ends → :415 `heard_of` as it is, while `orders` (:451) and `queue` still contain `Reached` → links.rs:570 the voice is not missed → `speak_for` stays silent. Simulation: crates/frt-sim/src/net.rs:924-927.

**Fix.** At the end, go through `orders` and `queue`, and remove each device in them from `heard_of`.

**Test.** A store that ends while `Lost` and `Reached` are still in the queue. The service must greet for it. And let the simulation remove the entry as late as the service does.

**At HEAD.** Still present (service.rs:415).

### F-002 · Low · A store confirms a device that it can no longer greet

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-net+frt-sim` / R-01
- **Location:** `crates/frt-broker/src/store_host.rs:587`

**Issue.** The store answers `Reached` at once, while the greeting is only work that it puts into its queue. If this happens after it has collected its last state, or if its work takes longer than the 3 s at the end, the greeting is thrown away. The service still counts the device as heard.

**Evidence.** store_host.rs:587-590 `store.reached(..)` and then the answer. crates/frt-broker/src/space_sync.rs:36 `FINISH`, :461 `last_haves`, :471 `Item::End`, :358 what comes later is dropped.

**Fix.** Do not confirm a device anymore once the last words have begun.

**Test.** `Reached` between `last_haves` and `Item::End`, without credit for the stream. The service must greet.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (A device counts as heard although the store has heard only of its last connection); F-002 (A store confirms a device that it can no longer greet)

## 6. High-leverage tests to add

1. Two stores that both end while their connection is being replaced. Afterwards, both sides must learn what the other one has.
2. The simulation with `heard_of` removed when the order is taken out of the queue, and then a few thousand short runs.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer and by the orchestrator, who both read the complete diff and the code around it. The orchestrator then checked every finding in the code. Everything was built from a clean copy of `ab2a780`, outside of the repository, without optimization. All 100 tests of `frt-net` pass. 570 short random runs of `--test net` and 1,000 of `--test links` in memory passed.

**Not verified:**

- Whether F-001 or F-002 ever happens in practice. Both were only traced through the code.
