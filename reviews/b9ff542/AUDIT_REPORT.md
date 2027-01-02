# Audit of `b9ff542` · server o1: one confirmation no longer stops the server

Commit of 2027-01-01, range `b9ff542^..b9ff542`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 1 Low

A `Done` now only saves the confirmation, and `Shelf::tidy` deletes 100 pieces with each batch. This works for a `Done`, for removed devices, for deleted spaces and after a restart. The counted bytes stay right, and no piece goes that somebody still needs. Two Medium findings are still open today. If the disk no longer accepts writes, the server tries again without a pause and ends all connections each time (F-001). And adding a device still deletes the whole rest in one step, which a hostile account can use on purpose (F-002). The news without contents, which the message calls open, were corrected in `e251a81`.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | If the disk refuses writes, the server disconnects everybody in an endless loop | `crates/frt-server/src/engine.rs:887` |
| F-002 | Medium | Adding a device still deletes everything in one step and stops the server | `crates/frt-box/src/shelf.rs:1841` |
| F-003 | Low | The large test reads the number of pieces while they are still being deleted | `crates/frt-server/tests/large_team.rs:315` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-box` | `crates/frt-box/src/shelf.rs` (323), `crates/frt-box/tests/random_shelf.rs` (270) | R-01 to R-05 |
| `sub:frt-server` | `crates/frt-server/src/disk.rs` (1), `crates/frt-server/src/engine.rs` (22), `crates/frt-server/tests/many_leftovers.rs` (175) | R-01 to R-05 |
| `sub:docs` | `plans/server_o1_plan.md` (3), `plans/server_o1_results.md` (26) | R-01 to R-05 |

## 3. Requirement compliance matrix

Source: the message of the commit and its change of plans/server_o1_plan.md.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | A `Done` only saves the confirmation, and the server deletes the pieces in portions of 100 with the calls of others in between | Partial | F-002 | `done` only notes leftovers (shelf.rs:1566), and the engine deletes 100 per batch (engine.rs:1140). Not when a device is added directly afterwards |
| R-02 | The same holds for devices that are taken off a list, and for spaces and old tags that are deleted | Partial | F-002 | `cleanup_after_removed_keys` and `retire_tag` only note leftovers (shelf.rs:1949-1962, 2120-2121). Registering a deleted space again deletes the rest in one step |
| R-03 | After a start, the server goes on with the rest. Ending it at any time loses no piece that somebody still needs, and leaves none for ever | Partial | F-001 | `from_records` finds the rest for each tag (shelf.rs:671-676), and each portion is one commit. After a failed commit the server does not pause |
| R-04 | If the storage is full, these pieces go before those that somebody needs, and the counted size stays right | Met | — | `remove_leftovers_while` runs before the eviction (shelf.rs:1233-1241 and 746-749). The sizes change only in `remove_variant_inner` |
| R-05 | The random runs and `many_leftovers.rs` really test this, and the results document is true | Partial | F-001, F-003 | The random runs delete portions of any size at any moment and compare with the saved state. many_leftovers.rs measures the real engine. The results name the cases that are still in one step. No test lets a commit fail, and an older test now depends on time |

## 4. Canonical findings

### F-001 · Medium · If the disk refuses writes, the server disconnects everybody in an endless loop

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-server` / R-03
- **Location:** `crates/frt-server/src/engine.rs:887`

**Issue.** While there are leftovers, the writer does not wait for calls. If the commit of a portion fails, it reads everything from disk again, ends all connections and begins again at once.
1. A space has leftovers, and the disk is full, or one `fdatasync` has failed. After a failed sync, fdb refuses every later commit until the next start.
2. `commit_ops` returns an error. The server reads the whole database twice, once for the shelf and once for the bindings, and calls `on_disconnect_all`.
3. The new shelf has the same leftovers, so the loop goes on without a pause and without any call.

One processor and the disk are busy all the time, and each device that connects is thrown out again at once. Nobody can read either, although reading would still work. Before this commit, this happened only when somebody called something that writes.

**Evidence.** `None if shelf.has_leftovers()` uses `try_recv` and goes on without a command (crates/frt-server/src/engine.rs:885-896). The portion is added at engine.rs:1140. The error path reloads and disconnects (engine.rs:1178-1193) and has no pause. `from_records` notes the same leftovers again (crates/frt-box/src/shelf.rs:671-676). In fdb at `c7646b8`, `src/db/commit.rs:62` checks at each commit whether a sync has failed.

**Fix.** After a failed commit, delete no more leftovers until a commit of a call has worked, or wait with a growing pause. Do not end the connections if only a portion of leftovers has failed, because then no position was given out.

**Test.** Let `commit_ops` fail while there are leftovers and nobody calls. The sink may be told at most once, and the loop must not run more than a few times per second.

**At HEAD.** Still present (crates/frt-server/src/engine.rs:887 and 1178-1193).

### F-002 · Medium · Adding a device still deletes everything in one step and stops the server

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-box` / R-01, R-02
- **Location:** `crates/frt-box/src/shelf.rs:1841`

**Issue.** Before a tag gets a new device, or a deleted space is registered again, `tidy_tag` deletes all leftovers of the tag at once. So the same pause is still there, one call later.
1. A hostile account brings very many tiny pieces. It may make 500 calls per second, and each device may bring 3,600 pieces per hour. With enough devices of its own, that is up to 1.8 million pieces in an hour.
2. Its devices confirm, and directly afterwards it registers the list with one more key.
3. The server deletes everything in one commit. By the measured 0.9 s for 50,000 pieces, that is about half a minute in which no other account can write or confirm.

An honest team meets this if somebody is invited shortly after the last absent device has come back. The results document says that this case takes as long as before and is rare. The commit message does not say it. The same can happen in `put` if a space has reached its number of streams, because leftovers are then deleted until a stream is free.

**Evidence.** `update_tag_keys` calls `tidy_tag` for added keys (crates/frt-box/src/shelf.rs:1840-1842), and so does the registration of a retired tag (shelf.rs:1649). `tidy_tag` uses `usize::MAX` (shelf.rs:2017-2023). The case of the streams is at shelf.rs:1235-1241 with the loop at shelf.rs:2040-2043.

**Fix.** Give each added device a saved confirmation up to `done_by_all` at this moment. Then the old pieces do not wait for it and can go in portions. For a deleted space, use the newest position.

**Test.** 50,000 leftovers, then a `Register` with one more device, while another account writes. The other account must be served in between, and the new device must not hold back old pieces.

**At HEAD.** Still present (crates/frt-box/src/shelf.rs:1649, 1841, 2017-2023).

### F-003 · Low · The large test reads the number of pieces while they are still being deleted

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-server` / R-05
- **Location:** `crates/frt-server/tests/large_team.rs:315`

**Issue.** The test expects that no piece of the team is left directly after the last `Done`. Since this commit, this `Done` is answered when at most 100 pieces are gone. In a release build, up to 300 pieces can wait for the last device, so two more portions are needed. Normally they are faster than the sorting before the question. If the disk is slow at this moment, the test fails although nothing is wrong. The results of `e251a81` say that this disk sometimes stands still for up to 1.3 s.

**Evidence.** `left` is read once (crates/frt-server/tests/large_team.rs:315) and compared exactly (large_team.rs:347). The engine deletes `MAX_BATCH_LEFTOVERS` = 100 per commit (crates/frt-server/src/engine.rs:37, 1140), and `Stats` counts before the portion of its own batch.

**Fix.** Ask again until the number is right, for at most some seconds.

**Test.** Run the test with a pause of 200 ms in each commit.

**At HEAD.** Still present (crates/frt-server/tests/large_team.rs:315).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-server`: F-001 (If the disk refuses writes, the server disconnects everybody in an endless loop)
- `dom:concurrency-perf`: F-002 (Adding a device still deletes everything in one step and stops the server)
- `dom:testing`: F-003 (The large test reads the number of pieces while they are still being deleted)

## 6. High-leverage tests to add

- A disk that refuses commits for a while, with leftovers and connected devices (F-001). Afterwards the rest must be deleted, and nothing else may be missing.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The times in the results document. I ran nothing.
- How fdb behaves in detail when the disk is full and then gets free space again. The loop of F-001 only needs a commit that returns an error.
