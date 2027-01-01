# Audit of `5a9e716` · store s2 phase D: regions and channels

Commit of 2026-12-28, range `5a9e716^..5a9e716`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 3 Low

Rows reach apps through shared regions, and an app cannot read what it may not. An app can open any number of channels, though, and each brings another 16 MiB of regions in the store (F-001), so one app can probably end the store for all others. A small change can end a large live query without need (F-002), and a refused second `Take` hides the loss of the first (F-003). All three are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Every extra database channel gives an app another 16 MiB | `crates/frt-broker/src/store_host.rs:591` |
| F-002 | Medium | One small change can end an unrelated large live query | `crates/frt-store/src/follow.rs:642` |
| F-003 | Medium | A refused second Take hides the loss of the first | `crates/frt-store/src/serve.rs:480` |
| F-004 | Low | An error while closing hides why a random run failed | `crates/frt-sim/src/live.rs:576` |
| F-005 | Low | Giving up a Take is never really tested | `crates/frt-store/src/serve_tests.rs:618` |
| F-006 | Low | Releasing rows can make the shared channel thread wait | `crates/frt-store/src/regions.rs:157` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sim` | `crates/frt-broker/interfaces/broker.frt` (55)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (403)<br>`crates/frt-broker/src/queries_file.rs` (32)<br>`crates/frt-broker/src/serve.rs` (18)<br>`crates/frt-broker/src/store_host.rs` (279)<br>`crates/frt-broker/tests/b2.rs` (2)<br>`crates/frt-broker/tests/b3.rs` (3)<br>`crates/frt-broker/tests/common/mod.rs` (9)<br>`crates/frt-broker/tests/store_host.rs` (180)<br>`crates/frt-sim/build.rs` (6)<br>`crates/frt-sim/interfaces/control.frt` (18)<br>`crates/frt-sim/src/ipc_fixtures.rs` (5)<br>`crates/frt-sim/src/live.rs` (390)<br>`crates/frt-sim/src/live_link.rs` (732)<br>`crates/frt-sim/src/main.rs` (18)<br>`crates/frt-sim/src/twins.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:frt-store+frt-ipc` | `crates/frt-store/Cargo.toml` (5)<br>`crates/frt-store/build.rs` (11)<br>`crates/frt-store/interfaces/store.frt` (218)<br>`crates/frt-store/src/app.rs` (77)<br>`crates/frt-store/src/batch.rs` (40)<br>`crates/frt-store/src/bundle.rs` (45)<br>`crates/frt-store/src/client.rs` (433)<br>`crates/frt-store/src/follow.rs` (131)<br>`crates/frt-store/src/inbox.rs` (33)<br>`crates/frt-store/src/lib.rs` (7)<br>`crates/frt-store/src/live.rs` (20)<br>`crates/frt-store/src/lives.rs` (61)<br>`crates/frt-store/src/message.rs` (460)<br>`crates/frt-store/src/proto.rs` (5)<br>`crates/frt-store/src/reader.rs` (319)<br>`crates/frt-store/src/regions.rs` (404)<br>`crates/frt-store/src/serve.rs` (582)<br>`crates/frt-store/src/serve_tests.rs` (689)<br>`crates/frt-store/src/source.rs` (80)<br>`crates/frt-store/src/waiting.rs` (32)<br>`crates/frt-store/src/writer.rs` (45)<br>`crates/frt-store/tests/closing.rs` (261)<br>`crates/frt-store/tests/idle.rs` (24)<br>`crates/frt-ipc/src/arrow.rs` (50)<br>`crates/frt-ipc/src/lib.rs` (6)<br>`crates/frt-ipc/src/loop.rs` (19)<br>`crates/frt-ipc/src/region.rs` (152) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b2_plan.md` (4)<br>`plans/store_s2_plan.md` (2)<br>`plans/store_s2_results.md` (45)<br>`specs/frt_app.md` (2)<br>`specs/frt_broker.md` (4)<br>`specs/frt_design_v1.md` (29)<br>`specs/frt_ipc.md` (16)<br>`specs/frt_store.md` (24)<br>`specs/frt_ui.md` (9) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/store_s2_plan.md, section "8. D — Regions and channels", as of 5a9e716^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `interfaces/store.frt` with `Database` and `LiveGroup`, from the [test interfaces] and phase A. Values have all types of `frt-sync`. ```text interface LiveGroup @1 { Add(query: u32, params: [Value]) -> Added(LiveId) \| Refused(Answer) Change(live: LiveId, params: [Value]) -> Ok \| Refused(Answer) Remove(live: LiveId) Take(re | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Met | — | crates/frt-broker/interfaces/broker.frt:110,144; crates/frt-broker/src/store_host.rs:591-611. The broker makes both channels instead of `Database` having a method that opens a group. The results and specs say so openly. |
| R-02 | **`more`:** a message has at most 64 KiB, and the description of 100 changed queries with ten columns needs about as much. If it does not fit, the app calls `Take` again and applies all parts together after the last one. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Met | — | crates/frt-store/src/serve.rs:472-479, 554-582; serve_tests.rs:338-367 |
| R-03 | Each group has a `RegionPool`. Snapshots go straight into a region while they are computed, and changes when a bundle is made. fdb has already [copied the rows] without hidden values. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Met | — | crates/frt-store/src/regions.rs:295-362; follow.rs:623 |
| R-04 | **If the 64 MiB are full,** the largest query gets a new snapshot, and the regions of its old one count as free only once the app has released them. If there is still no room, it ends with `TooLarge`. The store never waits for the app. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Partial | F-002 | crates/frt-store/src/follow.rs:623-658 |
| R-05 | After a change of rights that affects reading, call `retire_generation`. The new rows go to new regions. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Met | — | crates/frt-store/src/regions.rs:121-125 (old regions are retired at the next write) |
| R-06 | **The channel thread never waits.** `Take` is answered by the thread that has the last missing snapshot, or at once. An app can have one open `Take`. A second one gets `Busy`. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Partial | F-003, F-006 | crates/frt-store/src/serve.rs:178-187, 480 |
| R-07 | Send the results of one-off queries through regions too, as a stream with credit. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Partial | F-001 | crates/frt-store/src/serve.rs:107 |
| R-08 | **Together with B1:** [its small `Database` interface] is replaced by this one, once that branch is merged. The sandbox of the store must then allow `memfd_create` and `F_ADD_SEALS`, and `frt-escape` must pass again. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Unverified | — | - |
| R-09 | Exit check: The random runs of phase A pass between two processes. Another process cannot write to a region. Closing the channel at any point leaves no view, reader, region or handle behind, after 10,000 times. An app that releases nothing, too much, or the same batch twice only harms itself. An idle app and store do not wake up in 60 s with 100 live queries. | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Partial | F-005 | crates/frt-store/tests/closing.rs, tests/idle.rs and the region write tests exist. Giving up a Take is not tested. The two-process runs are in the other slice |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5a9e716^:plans/store_s2_plan.md`) | `sub:frt-broker+frt-sim`, `sub:frt-store+frt-ipc` | Partial | F-002 | the results document and specs/frt_ipc.md 6.4 say that a snapshot always finds room when changes do not. That is wrong |

## 4. Canonical findings

### F-001 · High · Every extra database channel gives an app another 16 MiB

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-broker+frt-sim` / R-07, R-09
- **Location:** `crates/frt-broker/src/store_host.rs:591`

**Issue.** The spec lets an app hold 16 MiB of regions for one-off queries (specs/frt_store.md:355). The code gives 16 MiB to each `Database` channel, and nothing limits how many channels an app opens. An app with one ordinary grant (not `Once`) calls `RequestDatabase` about 64 times and keeps all channels. On each, it runs queries that finish with just under 16 MiB in total, and never calls `Release`. The store then holds about 1 GiB of written shared memory, which is its whole `MemoryMax`. The kernel should end it, and all other apps on this database lose their store and live queries. The app can repeat this. The plan's goal says that a hostile app can neither exceed a limit nor stop the live queries of others. Before this commit, a query answer was one message and held no regions, so extra channels cost little.

**Evidence.** - `request_database` (broker serve.rs:2172) checks only the grant → `add_channel` (2208) → `AddApp`. `record_channel` (crates/frt-broker/src/grants.rs:680) counts nothing.
- store_host.rs:607-610 adds the channels unconditionally → `Channels::add` → `Regions::new(MAX_QUERY_BYTES)` (frt-store serve.rs:107).
- `QuerySink::rows` packs against this pool only (frt-store serve.rs:330).
- Finished streams no longer count for `MAX_OPEN` (crates/frt-store/src/reader.rs:210-212), so the limit of 4 open queries per app does not help.
- Store limit: crates/frt-broker/src/reconcile.rs:165 → crates/frt-sandbox/src/lib.rs:75 (1 GiB).
Live queries are not affected: one group per app (crates/frt-store/src/live.rs:62).

All places: crates/frt-broker/src/store_host.rs:591-611 (with crates/frt-broker/src/serve.rs:2208-2225 and crates/frt-store/src/serve.rs:101-109)

**Fix.** Share one query budget among all channels of an app (for example in the `Shared` of the app), or refuse `AddApp` above a small number of channels per app.

**Test.** One app opens 20 channel pairs, runs a query of about 12 MiB on each and releases nothing. All its regions together must stay at or below 16 MiB, and a second app must still get its bundles.

**At HEAD.** Still present (crates/frt-broker/src/store_host.rs:905-909, crates/frt-store/src/serve.rs:107, crates/frt-broker/src/serve.rs:2364)

**Checked.** No place counts channels for each app: `add` makes `Regions::new(MAX_QUERY_BYTES)` for each one (serve.rs:107), and `AddApp` accepts all (store_host.rs:591, today store_host.rs:889). Finished streams with nothing unread no longer count as open (reader.rs:211). The end of the store by the kernel was not tried.

### F-002 · Medium · One small change can end an unrelated large live query

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+frt-ipc` / R-04
- **Location:** `crates/frt-store/src/follow.rs:642`

**Issue.** An app holds four live snapshots of 13 MiB each in place (52 MiB, inside its 64 MiB). No standard region exists yet. One row changes in any query X.
- The first pass may use 48 MiB. It needs a new 4 MiB region, and 52 + 4 > 48, so it reports `RegionFull`.
- The query of which the app holds most is restarted, even if it is not X.
- The second pass may use 64 MiB, and X fits (56 MiB). So the restart was not needed.
- The restarted query reads its 13 MiB again with only 8 MiB free, gets `TooLarge`, and ends.
- The app cannot release anything in time: its only `Take` is open, and a second one gets `Busy`.
specs/frt_ipc.md 6.4 says that the remaining 16 MiB stay free for a snapshot. Snapshots of other queries can use them.

**Evidence.** follow.rs:555 → follow.rs:623-631 → crates/frt-ipc/src/region.rs:609 → follow.rs:642-649 → lives.rs:312-317 → follow.rs:650-653 (X fits) → follow.rs:556, 595 → regions.rs:357 → region.rs:437-441 → source.rs:222-223 → follow.rs:425-427

All places: crates/frt-store/src/follow.rs:642-657

**Fix.** Try the changes with 64 MiB before restarting a query, and restart one only if its new snapshot can fit. Otherwise keep the change for the next `Take`. Or really reserve the room for snapshots.

**Test.** Hold four 13 MiB snapshots, insert one small row, and expect a delta and no ended query.

**At HEAD.** Still present (follow.rs:642-677; regions.rs and region.rs are unchanged)

**Checked.** The first pass uses `MAX_CHANGES_BYTES` (48 MiB), and `start_again` runs for the largest query before the second pass tries 64 MiB (follow.rs:627, 648, 653).

### F-003 · Medium · A refused second Take hides the loss of the first

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-store+frt-ipc` / R-06
- **Location:** `crates/frt-store/src/serve.rs:480`

**Issue.** `Take` #1 waits for rows. `Take` #2 arrives and gets `Busy`, which the interface allows (store.frt:209-211). But `open.take` was already overwritten with #2. Now #1 is cancelled or reaches its transport timeout.
- `is_over(1)` compares with 2 and leaves the group open.
- The follower later answers #1. That reply is dropped, because the call is finished.
- The app misses a bundle without knowing it, so its rows are wrong from then on. The batches of that bundle stay counted as held.
This breaks "Whoever gives up a `Take` loses the group" (specs/frt_store.md:186). The app has to cancel a `Take`, which the interface forbids, or let it time out. The rule exists for exactly these cases.

**Evidence.** serve.rs:437-438 → serve.rs:480 → inbox.rs:216-226 (`Busy`) → serve.rs:178-187 (no close) → follow.rs:583-590 → serve.rs:516 → crates/frt-ipc/src/channel.rs:665-667 (`Ok(false)`)

**Fix.** Set `take` only if the group accepts the call, and clear it when the call is answered.

**Test.** With a slow live query, send `Take` #1, then `Take` #2 (`Busy`), cancel #1, and expect the group channel to close.

**At HEAD.** Still present (serve.rs:480 and 184, file unchanged)

**Checked.** serve.rs:480 sets `take` before `take_stored`, which can refuse (inbox.rs:216).

### F-004 · Low · An error while closing hides why a random run failed

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-sim` / —
- **Location:** `crates/frt-sim/src/live.rs:576`

**Issue.** `link.close()?` runs before `result?` (line 582). If a step fails and closing fails too, only the second error is reported. Example: the store process dies during a step. The step says "no bundle: Closed", but the run reports "the process of the store does not answer". In the forms with the store in the same process, a wrong result followed by a view that is left is reported only as "a view is left", after 10 s. Before the commit, `result?` came before the wait for views, so the first error was kept. The run still fails and still prints its seed.

**Evidence.** live.rs:572-574 → 576 → `Here::close` / `There::close` (crates/frt-sim/src/live_link.rs:392-397, 582-588)

**Fix.** Close first, then return the error of the step if there is one, with the error of closing added to it.

**Test.** A `Link` whose `take` and `close` both fail must give an error with both texts.

**At HEAD.** Still present (crates/frt-sim/src/live.rs:576)

### F-005 · Low · Giving up a Take is never really tested

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-store+frt-ipc` / R-06, R-09
- **Location:** `crates/frt-store/src/serve_tests.rs:618`

**Issue.** `whoever_gives_up_a_bundle_gives_up_the_group` cancels no call and lets none time out. It closes the channel itself and then checks that it is closed. closing.rs:119-120 cancels at random, but does not check that the group closes. If `is_over` did nothing for groups, both would still pass.

**Evidence.** serve_tests.rs `group.close()` → channel closed by the test → `is_over` (serve.rs:178-187) not needed

All places: crates/frt-store/src/serve_tests.rs:618-644

**Fix.** Cancel a waiting `Take` on the raw channel, and expect the store to close the group. Repeat it with a timeout, and with a refused second `Take` in between (this finds B).

**At HEAD.** Still present (serve_tests.rs:624-650, same body)

### F-006 · Low · Releasing rows can make the shared channel thread wait

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:frt-store+frt-ipc` / R-06
- **Location:** `crates/frt-store/src/regions.rs:157`

**Issue.** `pack` holds the mutex of the regions while a reader thread creates the memfd and copies the rows. That is up to 1 MiB, or one row of up to 16 MiB. If the app sends `Release` meanwhile, the one thread that serves all apps waits for this copy. serve.rs:3 says that this thread never waits. I estimate a few ms, not measured.

**Evidence.** Reader thread: regions.rs:119-135 (lock held over the copy). Channel thread: serve.rs:216-219 → serve.rs:202-206 → regions.rs:157-158 (same lock)

All places: crates/frt-store/src/regions.rs:157-158

**Fix.** Put released numbers in a small queue with its own lock, and let the packing side apply them.

**Test.** Stop `pack` in a hook, send `Release`, and expect a call of another app to be answered.

**At HEAD.** Still present (regions.rs and serve.rs are unchanged)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (Every extra database channel gives an app another 16 MiB)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-store+frt-ipc`: F-002 (One small change can end an unrelated large live query); F-003 (A refused second Take hides the loss of the first)
- `dom:testing`: F-004 (An error while closing hides why a random run failed); F-005 (Giving up a Take is never really tested)
- `dom:concurrency-perf`: F-006 (Releasing rows can make the shared channel thread wait)

## 6. High-leverage tests to add

1. Many channels of one app that release nothing, next to an honest app (see F-001), with the real broker and the store in its sandbox.
2. Random runs between two processes with some rows of 10 to 100 KiB and an app that sometimes releases nothing for many steps. The runs would then reach `more`, regions of their own, `RegionGone` and the 48 MiB limit, which today's small rows do not.
3. Random runs between two processes in which the host changes the grant between steps. After each change, no region may contain a value that the app can no longer read, and one-off queries end only with `Busy` or `Revoked`.
4. Hold live snapshots of 44 to 64 MiB in total, release at random, and make small changes. Compare the rows with an in-memory group. No query may end while its rows and changes fit.
5. Random order of two `Take` calls, cancel, timeout and commits. After each step, either the group is closed or the app's rows equal a fresh query.
6. Two apps on one service thread. One gets rows of 16 MiB and releases all the time. Measure how long calls of the other wait.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- That the kernel really ends the store in A. I followed the limits in the code but ran nothing.
- Regions that the store has dropped stay in memory while an app keeps their handle, also after its channel closes. If so, a cap on open channels alone would not fully solve A. I did not follow this for live queries.
- The numbers in the results (1,240 runs, 10,000 closings, `frt-escape`, `twins 300`), since I ran no tests.
- Outside my slice, for the reviewer of slice 2: a second `Take` that only gets `Busy` still overwrites `open.take` (crates/frt-store/src/serve.rs:480; `Busy` comes from crates/frt-store/src/inbox.rs:216). If the app then cancels the first `Take`, `is_over` (serve.rs:184) does not recognize it. The group stays open and the bundle is lost, although the spec says that the group ends. Only this app is harmed. The assignment in line 480 is unchanged at HEAD.
- Whether live queries can return list columns. `MAX_COLUMNS` = 800 (regions.rs:30) seems to assume flat columns. Descriptions of nested ones could pass the 64 KiB message limit and close the group.
- A small race: a second `Take` that arrives between `inbox.taken` (follow.rs:584) and `rest.extend` (serve.rs:515) might be accepted before the rest of the bundle is queued. It only concerns apps that break the rule of one `Take` at a time. I found no full sequence that gives wrong rows.
- The test results and run counts in plans/store_s2_results.md, because nothing was run.
