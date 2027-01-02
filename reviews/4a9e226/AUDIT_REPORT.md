# Audit of `4a9e226` · ipc: an app cannot make the store use more and more memory

Commit of 2027-01-01, range `4a9e226^..4a9e226`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High · 3 Medium

The store now counts the memory of regions that an app has released but may still keep. Above 128 MiB for one run of the app, it reuses regions that the app already knows, and an app can have only four channels to a database. The simple ways of F-001 of `7a92874` and F-001 of `5a9e716` are closed. But a hostile app can still fill the store, because regions that are reused grow past the limit of the pool without any check F-001. Two processes of the same app that take turns start the count again each time F-002. Honest apps are hurt too: after much use, larger rows can never be read again F-003, and the fifth window of an app gets no data F-004. All four are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Reused regions grow the pool far past 64 MiB without a check | `crates/frt-ipc/src/region.rs:472` |
| F-002 | Medium | Two processes of one app reset the count by taking turns | `crates/frt-store/src/serve.rs:117` |
| F-003 | Medium | After much honest use, larger rows can never be read again | `crates/frt-ipc/src/region.rs:523` |
| F-004 | Medium | The fifth window of an app is told that it has no right | `crates/frt-store/src/serve.rs:109` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/interfaces/broker.frt` (4), `crates/frt-broker/src/serve.rs` (1), `crates/frt-broker/src/store_host.rs` (7), `crates/frt-broker/tests/store_host.rs` (15) | R-01 to R-04 |
| `sub:frt-ipc` | `crates/frt-ipc/src/lib.rs` (6), `crates/frt-ipc/src/region.rs` (334) | R-01 to R-04 |
| `sub:frt-store` | `crates/frt-store/src/client.rs` (7), `crates/frt-store/src/regions.rs` (11), `crates/frt-store/src/serve.rs` (44), `crates/frt-store/src/serve_tests.rs` (23) | R-01 to R-04 |
| `sub:docs` | `specs/frt_ipc.md` (8), `specs/frt_store.md` (2) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `7a92874` (High) is corrected completely, for every way that the finding names: A hostile app holds more than 64 MiB by reporting a release too early | Partial | F-001, F-002 | `GivenUp` counts what was released (crates/frt-ipc/src/region.rs:276-312, 519-536). The limit of a pool no longer holds for regions that are reused |
| R-02 | F-001 of `5a9e716` (High) is corrected completely, for every way that the finding names: Every extra database channel gives an app another 16 MiB | Partial | F-002 | At most four channels (crates/frt-store/src/serve.rs:36, 108-110), and their pools share the count (serve.rs:115-137). The count is lost if the number of the run changes |
| R-03 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Broken | F-001, F-002, F-003, F-004 | "An app that gets too much is refused" is not true for F-001 and F-002. The new limits also refuse honest apps |
| R-04 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001, F-002 | The tests fail without the correction. But they write only one lane at a time and always use the same run (region.rs:1411, crates/frt-store/src/serve_tests.rs:290). specs/frt_ipc.md, section 6.4, describes limits that do not hold |

## 4. Canonical findings

### F-001 · High · Reused regions grow the pool far past 64 MiB without a check

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-ipc` / R-01, R-03, R-04
- **Location:** `crates/frt-ipc/src/region.rs:472`

**Issue.** A region of a `Lane` has 4 MiB, but after `close_lane` the pool counts only the pages that were written. Before this commit, such a region was never written again. Now it can be kept and reused. Then `writer` adds the new pages to `total_bytes` and compares them with nothing.
1. A hostile app reads large results and releases them until the 128 MiB of `GivenUp` are used up.
2. It opens live queries whose snapshots are a little larger than 4 MiB, releases the first region of each and keeps the last one. Each of these has 4 MiB, but only a few KiB of it count. Thousands of them fit into the limit of 64 MiB.
3. It releases them. The first ones fill the rest of `GivenUp`. All others are kept and still count only a few KiB each.
4. It opens live queries with large snapshots and releases nothing. `take_kept` hands out one kept region after the other, and each is filled with up to 4 MiB.
With 250 kept regions, that is 1 GiB, which is the limit of the sandbox of a store. Then the store ends, and all apps lose it. This is the damage that F-001 describes. Without the second step, 50 snapshots of a little more than 1 MiB already lead to about 200 MiB instead of 64 MiB.

**Evidence.** crates/frt-ipc/src/region.rs:576-583 (`close_lane` lowers `counted`), 519-529 (`give_up` keeps the region with this value), 555-556 (`begin_batch_in` takes a kept region before any check of the limit), 466-474 (`writer` adds `more` without a comparison). Only `create` checks the limit (region.rs:486-489). crates/frt-store/src/regions.rs:337 and 365-369 make one lane for each snapshot above 1 MiB. The new test shows the growth itself: its region counts about 1 MiB and then 3 MiB (region.rs:1466-1471).

**Fix.** Let `take_kept` and `begin_batch_in` check that `total_bytes` plus the new pages stays within `max_total_bytes`, and return `RegionFull` otherwise. Or count a kept region with its whole size.

**Test.** With `GivenUp::with_limit(0)`, fill 40 lanes with one small batch each, close them and release all. Then write 4 MiB into each of 40 lanes without releasing anything. `total_bytes()` must never exceed `MAX_POOL_BYTES`, and a `RegionFull` must come.

**At HEAD.** Still present (crates/frt-ipc/src/region.rs:466-474, 555-556).

**Checked.** I ran the test above, with batches of 1,000 bytes and then of 4 MiB, in a copy of this commit outside the repository. After the release, the pool counts 160 KiB for 40 kept regions. Then it writes 4 MiB into each of them, holds 160 MiB, and never returns `RegionFull`. The six other tests of `region.rs` pass. `Regions::pack` in `frt-store` only sets the limit and does not check it either. An app can have 100 live queries at once, so 1 GiB is in reach.

### F-002 · Medium · Two processes of one app reset the count by taking turns

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-store` / R-01, R-02, R-03, R-04
- **Location:** `crates/frt-store/src/serve.rs:117`

**Issue.** The interface says that `run` changes when all processes of an app have ended. In fact, the broker sends the number of the single process. An app can have several processes at once, for example one for each window.
1. The user has the same hostile app open twice. The processes have the runs 1 and 2.
2. Process 1 takes up to the limit, keeps the memory and closes its channel.
3. Process 2 opens a channel. The run is another one, so the count starts again from zero. The memory of process 1 is still in use.
4. Process 1 opens a channel again, and the count starts again from zero once more.
Each turn can keep about 128 MiB more, so about eight turns reach the 1 GiB of the store.

**Evidence.** crates/frt-broker/src/serve.rs:2432-2455 (`run: app_run` in `add_channel`), crates/frt-broker/src/install.rs:482-499 (`launch` gives each process a new number and does not ask whether the app already runs), crates/frt-store/src/serve.rs:115-119 (another number replaces the count), crates/frt-broker/interfaces/broker.frt:306. serve.rs:2202 of the broker itself handles several processes of one app.

**Fix.** Let the broker keep one number for each app, and change it only when the last process of the app has ended.

**Test.** Add channels with the runs 1, 2, 1, 2 in turns, take and release 12 MiB each time, and expect that the count never goes down.

**At HEAD.** Still present (crates/frt-store/src/serve.rs:116-119, crates/frt-broker/src/serve.rs:2478).

### F-003 · Medium · After much honest use, larger rows can never be read again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc` / R-03
- **Location:** `crates/frt-ipc/src/region.rs:523`

**Issue.** The count never goes down in a run, although an honest app really gives its memory back. Once 128 MiB are reached, the pool can no longer drop any region that the app knows. One-off queries have 16 MiB for each channel.
1. An app shows pictures that lie in rows of 2 to 8 MB. Each has a region of its own, and its release adds its size to the count. After about 26 pictures of 5 MB, the limit is reached.
2. From then on, each released region is kept. With the usual region of 4 MiB and two kept ones of 4 and 6 MB, about 14 MiB are in use, although the app holds nothing.
3. The next picture has 7.5 MB. No kept region is large enough, `reclaim_idle_to_fit` cannot drop any, and `create` returns `RegionFull`.
4. The query waits for the app to release something. There is nothing to release, so it ends with `Timeout`.
Every larger picture fails in this way until the app is started again. Before this commit, the pool dropped the empty regions, and all of them worked.

**Evidence.** crates/frt-ipc/src/region.rs:519-529 (`give_up` keeps the region), 652-673 (`reclaim_idle_to_fit` can then free nothing), 486-489 (`create` refuses), crates/frt-store/src/serve.rs:369 and crates/frt-store/src/reader.rs:644-652 (the query waits and ends with `Timeout`), crates/frt-store/src/batch.rs:26 (a row can have 8 MB).

**Fix.** Let an app whose regions block each other close and replace its channel with a new count once the old regions are really gone, or let the memory of kept regions be used for a larger batch in several parts. At the least, answer `TooLarge` at once instead of letting the query wait.

**Test.** Read and release rows of 5 MB until 128 MiB are reached, then rows of 4 and 6 MB, and then one of 7.5 MB. Nothing is held, so it must arrive.

**At HEAD.** Still present (crates/frt-ipc/src/region.rs:519-529, 652-673).

### F-004 · Medium · The fifth window of an app is told that it has no right

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store` / R-03
- **Location:** `crates/frt-store/src/serve.rs:109`

**Issue.** The limit of four channels counts all processes of an app together. The user can open the same app in several panes, and each pane starts a process with a channel of its own. The fifth one gets `Denied`. In the app library, this means that the app has no right to the database or has lost it. So the window shows no data and gives a wrong reason, although the user has allowed everything.

**Evidence.** crates/frt-store/src/serve.rs:36 and 108-110 (all channels of the app count), crates/frt-broker/src/store_host.rs:919-922 (`Denied`), crates/frt-app/src/remote.rs:44-46 (the meaning of `Denied`). crates/frt-broker/src/install.rs:482-499 starts a process for each window. specs/frt_broker.md:195 and specs/frt_ui.md:66 promise several panes for one app.

**Fix.** Count the channels of each process, and limit the memory of the whole app through `GivenUp`. Return another answer than `Denied` if there are too many.

**Test.** Start the same app five times. Each process must read its database.

**At HEAD.** Still present (crates/frt-store/src/serve.rs:108-110, crates/frt-broker/src/store_host.rs:970).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ipc`: F-001 (Reused regions grow the pool far past 64 MiB without a check)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store`: F-002 (Two processes of one app reset the count by taking turns); F-004 (The fifth window of an app is told that it has no right)
- `sub:frt-ipc`: F-003 (After much honest use, larger rows can never be read again)

## 6. High-leverage tests to add

- Nothing beyond the tests in F-001 to F-004.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Apart from the following, nothing was built or run.

The test that F-001 proposes was run in a copy of the commit outside the repository, with `cargo test -p frt-ipc --lib region::`. It fails as described there, and the six other tests pass.

**Not verified:**

- The whole way through a store, with live queries of a real app. Only the pool was tested, so the number of regions that an app can keep is an estimate.
