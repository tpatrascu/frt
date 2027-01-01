# Audit of `5f38a7e` · sync y3 phase H: random runs, hostile partners and a test network

Commit of 2026-12-31, range `5f38a7e^..5f38a7e`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 10 Medium, 8 Low

This commit adds random runs with whole computers, hostile partners and a test network, and corrects errors that they found. Two errors remain around invitations: a refusal can end another, valid invitation of the same host (F-001), and the record of a join never ends if the host was removed too early (F-007). Several checks of the new tests cannot fail where they should, for example for rows that stay after leaving a space (F-004) and for errors inside a store (F-008). The long runs were still open, which the results say. Except for F-012, everything is still so in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A host's refusal is lost or cancels another valid invitation | `crates/frt-net/src/links.rs:841` |
| F-002 | Medium | Random runs cannot notice wrong refusals or mixed-up host turns | `crates/frt-sim/src/links.rs:1188` |
| F-003 | Medium | Joins stuck in `Asking` are never reported at the end | `crates/frt-sim/src/net.rs:1797` |
| F-004 | Medium | Rows left after leaving or removal are never noticed | `crates/frt-sim/src/net.rs:1710` |
| F-005 | Medium | Contents sent by the service itself are not checked for membership | `crates/frt-sim/src/net.rs:556` |
| F-006 | Medium | "No store starts" is tested with a store that already runs | `crates/frt-sim/src/net_hostile.rs:282` |
| F-007 | Medium | Join record never ends once the inviting host was removed | `crates/frt-store/src/outside.rs:491` |
| F-008 | Medium | Random runs count internal store errors as ordinary refusals | `crates/frt-sim/src/net_memory.rs:1278` |
| F-009 | Medium | Memory store believes removal notices that the real store ignores | `crates/frt-sim/src/net_memory.rs:924` |
| F-010 | Medium | Hostile sync service can still keep the broker loop busy | `crates/frt-broker/src/serve/sync.rs:416` |
| F-011 | Low | Two stores can still sleep with different rows | `crates/frt-net/src/links.rs:1929` |
| F-012 | Low | New port test can lose its port to another test | `crates/frt-net/src/endpoint_tests.rs:64` |
| F-013 | Low | The final rest check cannot see most store starts | `crates/frt-sim/src/net.rs:1706` |
| F-014 | Low | The crash check ignores claims that are lost completely | `crates/frt-sim/src/net.rs:1133` |
| F-015 | Low | Hostile tests keep the port race fixed elsewhere here | `crates/frt-sim/src/net_hostile.rs:258` |
| F-016 | Low | Leaving device believes a host that is no longer an owner | `crates/frt-sync/src/outside.rs:111` |
| F-017 | Low | Delay and loss cases pass without any delay or loss | `tests/net/setup.sh:135` |
| F-018 | Low | New tests took over the comments of two other tests | `crates/frt-store/tests/two_stores.rs:245` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net+frt-sim-1` | `crates/frt-net/examples/node.rs` (16)<br>`crates/frt-net/interfaces/sync.frt` (7)<br>`crates/frt-net/src/endpoint.rs` (24)<br>`crates/frt-net/src/endpoint_tests.rs` (19)<br>`crates/frt-net/src/lib.rs` (2)<br>`crates/frt-net/src/links.rs` (258)<br>`crates/frt-net/src/links_tests.rs` (302)<br>`crates/frt-net/src/node.rs` (35)<br>`crates/frt-net/src/node_tests.rs` (57)<br>`crates/frt-net/src/service.rs` (17)<br>`crates/frt-net/src/service_tests.rs` (9)<br>`crates/frt-net/src/test_ports.rs` (22)<br>`crates/frt-sim/Cargo.toml` (3)<br>`crates/frt-sim/src/files.rs` (44)<br>`crates/frt-sim/src/links.rs` (2471)<br>`crates/frt-sim/src/main.rs` (32) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:frt-sim-2` | `crates/frt-sim/src/net.rs` (3437)<br>`crates/frt-sim/src/net_hostile.rs` (1002) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:frt-sim-3+frt-store+glue-bundle` | `crates/frt-sim/src/net_memory.rs` (1374)<br>`crates/frt-sim/src/net_store.rs` (661)<br>`crates/frt-sim/src/store.rs` (7)<br>`crates/frt-store/src/answer.rs` (7)<br>`crates/frt-store/src/app.rs` (16)<br>`crates/frt-store/src/housekeeping_tests.rs` (58)<br>`crates/frt-store/src/outside.rs` (44)<br>`crates/frt-store/src/own.rs` (7)<br>`crates/frt-store/src/reader.rs` (25)<br>`crates/frt-store/src/seen.rs` (6)<br>`crates/frt-store/src/source.rs` (9)<br>`crates/frt-store/src/sync.rs` (38)<br>`crates/frt-store/tests/joining.rs` (102)<br>`crates/frt-store/tests/two_stores.rs` (46)<br>`crates/frt-broker/src/bin/frt-b1-app.rs` (8)<br>`crates/frt-broker/src/bin/frt-hostile-sync.rs` (103)<br>`crates/frt-broker/src/lib.rs` (2)<br>`crates/frt-broker/src/serve/sync.rs` (6)<br>`crates/frt-broker/src/space_sync.rs` (18)<br>`crates/frt-broker/tests/sync.rs` (59)<br>`crates/frt-sync/src/apply.rs` (6)<br>`crates/frt-sync/src/decide.rs` (6)<br>`crates/frt-sync/src/exchange.rs` (16)<br>`crates/frt-sync/src/exchange_tests.rs` (9)<br>`crates/frt-sync/src/members_tests.rs` (73)<br>`crates/frt-sync/src/outside.rs` (45)<br>`crates/frt-sync/src/snapshot_tests.rs` (20)<br>`crates/frt-sync/src/tx.rs` (8)<br>`crates/frt-sync/src/tx_fdb.rs` (25)<br>`crates/frt-sync/src/tx_mem.rs` (9)<br>`crates/frt-sync/src/tx_tests.rs` (14)<br>`crates/frt-test/src/world.rs` (1)<br>`tests/net/setup.sh` (224) | R-01, R-02, R-03, R-04, R-05, R-06 |
| `sub:deps` (low risk) | `Cargo.lock` (2) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/sync_y3_plan.md` (2)<br>`plans/sync_y3_results.md` (105)<br>`specs/frt_sync.md` (9) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "12. H — Prove that it holds", as of 5f38a7e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Random runs (`--test net`).** 2 to 6 devices with real stores, `links.rs` and an invented network: lost, delayed and broken connections, changing addresses, stores that end and start, crashes of store and service, joins, removals. 10,000 runs with fdb, 200,000 in memory. | `sub:frt-net+frt-sim-1`, `sub:frt-sim-2`, `sub:frt-sim-3+frt-store+glue-bundle` | Partial | F-002, F-003, F-004, F-005, F-013, F-014, F-008, F-009 | The real store is driven in crates/frt-sim/src/net_store.rs:470-661. The 200,000 in-memory runs use a second implementation of the store rules (crates/frt-sim/src/net_memory.rs:1-6), which hides errors. plans/sync_y3_results.md states that both long runs are open. Runner: other slice |
| R-02 | **Hostile partners (`--test net-hostile`):** one test for each line. \| Attempt \| Result \| \| --- \| --- \| \| Stranger connects, sends nothing, or anything else than a request to join \| Closed. No store starts, nothing is revealed \| \| Stranger tries invitations \| Limited. All answers are equal \| \| Member sends messages of another de | `sub:frt-net+frt-sim-1`, `sub:frt-sim-2`, `sub:frt-sim-3+frt-store+glue-bundle` | Partial | F-006, F-015, F-010 | crates/frt-broker/src/serve/sync.rs:416-421, crates/frt-broker/tests/sync.rs:672. Memory is bounded, loop time is not |
| R-03 | **Test network.** `tests/net/setup.sh` creates three network namespaces with a switch and a router. It needs `sudo`, which the agent may use, and it removes everything at the end. Inside: finding each other, unplugging, a new address, 100 ms delay with 2% loss, and two devices behind different routers, which must report "not rea | `sub:frt-net+frt-sim-1`, `sub:frt-sim-2`, `sub:frt-sim-3+frt-store+glue-bundle` | Met | F-017 | tests/net/setup.sh:122-144 and 201-221, cleanup at 25-33. "not reachable" is printed by the example program (crates/frt-net/examples/node.rs:134), not by the product |
| R-04 | **Planted mistakes,** each in a copy of its own, plus an unchanged one: \| # \| Mistake \| \| --- \| --- \| \| 1 \| Use `presets::N0` instead of `Minimal` \| \| 2 \| Send `Have` before the commit \| \| 3 \| Do not check that the author of a message belongs to the connection \| \| 4 \| Accept messages of strangers while no invitation is open \| \|  | `sub:frt-net+frt-sim-1`, `sub:frt-sim-2`, `sub:frt-sim-3+frt-store+glue-bundle` | Partial | — | Tests for mistakes 7 and 9: crates/frt-store/tests/two_stores.rs:250, crates/frt-sync/src/members_tests.rs:775. My files hold no script that repeats the planted mistakes. The results say 5 new cases were not run |
| R-05 | Exit check: All runs and tests pass, all 18 mistakes are found, and the unchanged copy has none. `sync-hostile` of Y2 and the tests of S1 and B1 to B3 still pass. | `sub:frt-net+frt-sim-1`, `sub:frt-sim-2`, `sub:frt-sim-3+frt-store+glue-bundle` | Partial | — | "Still missing in H" in plans/sync_y3_results.md |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 5f38a7e^:plans/sync_y3_plan.md`) | `sub:frt-net+frt-sim-1`, `sub:frt-sim-2`, `sub:frt-sim-3+frt-store+glue-bundle` | Partial | F-011, F-006, F-016 | "Hostile partners, one test for each line … All pass" claims too much for line 1. The descriptions of `--test net` match the code. |

## 4. Canonical findings

### F-001 · Medium · A host's refusal is lost or cancels another valid invitation

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-net+frt-sim-1` / R-01
- **Location:** `crates/frt-net/src/links.rs:841`

**Issue.** A refusal names no space, so `refused` gives it to whichever voice has the turn ("Only one can be on its way"). This commit breaks that assumption. A space that was refused but has `has_joined` stays `admitted` and may send at any time. The store asks again for every space of a host on each device-level `Reached`.
Device A has joined space 2 from host H, but H's contact is not here yet, or A is leaving space 2 with its invitation still kept. In the same database, A also holds a valid invitation from H for space 3. After a reconnect or a store restart:
1. Space 2 asks and is refused, because H knows A already. It becomes `admitted`.
2. Space 3 gets its turn. The store hears `Reached(H)` and sends JoinRequest(2) again, together with JoinRequest(3).
3. H's service refuses space 2 at once. Its store is still working on space 3.
4. A books that refusal on space 3. The valid join ends as "refused", while H counts A as a member and the invitation as used.
5. `Lost(3)` makes `for_stores` add `Reached(2)`. The store asks for space 2 again, and that refusal is dropped because nobody has a turn. Space 2 then says nothing to H (or cannot leave) until the store sleeps or the connection ends.
Before this commit, the first refusal ended the state of space 2, so it was not asked again.

**Evidence.** links.rs:852-853 (`admitted`) → links.rs:1114, 1122 (`Reached(3)`) → crates/frt-net/src/service.rs:302 (device only) → crates/frt-store/src/outside.rs:411-419 (`lose_acceptance` and `ask` for all spaces) and 490-500, 518-526 (state stays after a refusal) → links.rs:980-983 (`link_to` lets an admitted voice send a JoinRequest) → at H, links.rs:1676-1686 (Refuse) → at A, links.rs:845, 859 (`Refused(3)`) → outside.rs:433 (`end(.., Stage::Refused)`).

All places: crates/frt-net/src/links.rs:841-861 (with 989-1005 and 1091-1126)

**Fix.** Let a JoinRequest out only for the voice in `asks`, and give an admitted voice that asks again a new turn. Or put the requested space into the refusal frame.

**Test.** In links_tests.rs, two hosted spaces, the first with `has_joined`. Refuse the first, send its JoinRequest again during the second's turn, refuse once. The second must not get `Refused`, and the first must. Add a two-store test in crates/frt-store/tests/joining.rs.

**At HEAD.** Still present (crates/frt-net/src/links.rs:844-867, crates/frt-store/src/outside.rs:411)

**Checked.** `refused` takes whichever voice has the turn, and the refusal names no space (links.rs:841-846). After `Reached`, the store asks again for all spaces of this device (outside.rs:411-417). The order of events was followed by reading and not run.

### F-002 · Medium · Random runs cannot notice wrong refusals or mixed-up host turns

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-net+frt-sim-1` / R-01
- **Location:** `crates/frt-sim/src/links.rs:1188`

**Issue.** This commit adds `quiet`, `outdated`, `has_joined`, `keep_spaces` and `for_stores`. The model-checked test never uses any of them. It builds each space with `..Space::default()`, so there is never a host, and it treats `Action::Refused` as an error (links.rs:640). `--test net` does have hosts, but only one database per computer (net.rs:52), so turns between databases are never random. It also counts every `Stage::Refused` as normal and forgets the join. At the end, it skips pairs where one side lacks the space. So the wrong refusal in F-001 passes.

**Evidence.** net.rs:1314-1316 (`counts.refused += 1`, `begun.remove`) → net.rs:1794-1832 (`check_away` sees only joins still open) → net.rs:1852-1858 (`check_pair` skips a missing side).
In addition, crates/frt-net/src/service_tests.rs:189 sends only `joined: false` and never `Out::Spaces`, so that mapping in service.rs:613, 624-633 has no direct test.

All places: crates/frt-sim/src/links.rs:1188-1199; crates/frt-sim/src/net.rs:1308-1317

**Fix.** Fail a run if a join is refused although its invitation is open and unused by others, or if the host counts the device as a member. Give `--test links` hosts in several databases.

**Test.** That check in net.rs, with several spaces of one host accepted at the same time.

**At HEAD.** Still present (crates/frt-sim/src/net.rs:1314; crates/frt-sim is unchanged since)

**Checked.** `--test net` books `Stage::Refused` as a normal end (net.rs:1314-1316), and `--test links` builds spaces without hosts (links.rs:1198).

### F-003 · Medium · Joins stuck in `Asking` are never reported at the end

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim-2` / R-01
- **Location:** `crates/frt-sim/src/net.rs:1797`

**Issue.** `check_away` skips a space if its stage is `Asking` and the invitation has expired ("Nobody answers anymore"). Invitations last 15 minutes and `finish` first runs 90, so the skip always applies. The reason is also wrong for an admitted device: the host still answers after expiry.
Scenario: The host admits J, the answer is lost, and the service never asks again. The home lists J forever, and the run passes. A join that stopped while copying also becomes `Asking` when its store reopens, and half of the runs reopen all stores just before the check.

**Evidence.** `INVITED_SECS` = 15 min (`crates/frt-sim/src/net_store.rs:43`) → 90 min (`net.rs:1659`) → skip (`:1799`). `check_pair` also skips J, which has no `told` (`:1856`). Host still answers: `inv.used_by == Some(device)` (`crates/frt-sync/src/decide.rs:358`). Reopening gives `receiver: None` → `Asking` (`crates/frt-store/src/outside.rs:641-646`, `:704`) → `net.rs:1328-1334`.

All places: `crates/frt-sim/src/net.rs:1797-1801`

**Fix.** Skip only if neither the host nor the home counts the device as a member. Count the skipped ones.

**Test.** Drop every `JoinResponse(Accepted)` after the admission; the run must fail.

**At HEAD.** Still present (`crates/frt-sim/src/net.rs:1799`)

**Checked.** An invitation lasts 15 minutes (net_store.rs:43), and the end begins with a run of 90 minutes (net.rs:1659), so the exception in net.rs:1799 always applies.

### F-004 · Medium · Rows left after leaving or removal are never noticed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim-2` / R-01
- **Location:** `crates/frt-sim/src/net.rs:1710`

**Issue.** The header promises that "nothing of them is left" (`:19`). `check_end` reads contents only for spaces in `told`, and a space that is gone was taken out of it. `leftovers` looks only at `frt_*` files and `frt_outside`.
Scenario: `purge_space` stops after the first table, or a crash during deletion loses the `Deleting` record. The `notes` of a left space stay on the device, and all runs pass.

**Evidence.** `Stage::Gone` → `told.remove` (`net.rs:1308-1310`) → loop over `told.keys()` (`:1710`) → `leftovers` (`crates/frt-sim/src/net_store.rs:645-659`). Deletion: `crates/frt-sync/src/join.rs:306-324`.

All places: `crates/frt-sim/src/net.rs:1710-1723`

**Fix.** At the end, fail if a shared or `frt_*` table has rows of a space that is neither in `told` nor in `away`.

**Test.** Skip the second table in `purge_space`; `--test net --store fdb` must fail.

**At HEAD.** Still present (`crates/frt-sim/src/net.rs:1710`)

**Checked.** Contents are read only for spaces in `told` (net.rs:1710), and `leftovers` looks only at files named `frt_*` and the table `frt_outside` (net_store.rs:645-659).

### F-005 · Medium · Contents sent by the service itself are not checked for membership

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim-2` / R-01
- **Location:** `crates/frt-sim/src/net.rs:556`

**Issue.** "Nobody but members gets them" (`:11`) is checked only for messages that a store says (`:1285-1291`). For a sleeping store, the service sends its last `Have` through `Action::Send`, which goes straight to `transmit`. `is_content` counts a `Have` as content (`:1939`).
Scenario: `greet` sends the `Have` of space 1 to a partner that is only in space 2. The receiver drops the unknown tag, and the run passes. `--test links` checks only that the link exists.

**Evidence.** `crates/frt-net/src/links.rs:1427-1441` → `net.rs:556` → `:703`. Other test: `crates/frt-sim/src/links.rs:2305-2309`.

All places: `crates/frt-sim/src/net.rs:556-566`

**Fix.** In `Action::Send`, require for contents that the receiver is in `told[about.1]`.

**Test.** Let `greet` use all spaces of the database; a run with two spaces must fail.

**At HEAD.** Still present (`crates/frt-sim/src/net.rs:565`)

**Checked.** `Action::Send` goes to `transmit` without a check (net.rs:556-566), while messages of a store are checked (net.rs:1285-1291).

### F-006 · Medium · "No store starts" is tested with a store that already runs

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim-2` / R-02
- **Location:** `crates/frt-sim/src/net_hostile.rs:282`

**Issue.** `Target::new` calls `node.opened(DB)`. The rules never emit `Start` for a store that is not asleep, so "Neither a message nor the start of a store" cannot fail on its second half.
Scenario: A change calls `want(database, Cause::Join)` as soon as an invited stranger connects. Then every silent stranger starts the store, and this test passes. `a_stranger_can_only_ask_to_join` also opens the database first.

**Evidence.** `net_hostile.rs:282` → `Store::Running` (`crates/frt-net/src/links.rs:519`) → `want` returns early (`:2019-2021`). Same gap: `crates/frt-net/src/links_tests.rs:612`.

**Fix.** End the store in order before the attempts, and repeat them.

**Test.** The same attempts with `Ending::InOrder`, expecting no `Event::Start`.

**At HEAD.** Still present (`crates/frt-sim/src/net_hostile.rs:282`)

**Checked.** `Target::new` opens the store (net_hostile.rs:282), and `want` returns early for every store that does not sleep (links.rs:2019-2021).

### F-007 · Medium · Join record never ends once the inviting host was removed

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim-3+frt-store+glue-bundle` / R-06
- **Location:** `crates/frt-store/src/outside.rs:491`

**Issue.** - J and H share space 1. H invites J to space 2, and J gets the copy.
- The connection breaks before H's last `Have` ends J's join record. An owner then removes H from space 2, and J learns that from the others.
- On each connection for space 1, J shows its invitation again and H refuses. Before this commit, that refusal ended the record. Now the record stays forever, also after restarts.
- J's service then wakes J's store about every 5 minutes, and the connection to H never rests on battery.

**Evidence.** - H's service refuses (crates/frt-net/src/links.rs:1667-1671), which leads to `Order::Refused` (outside.rs:432) and `known_by_host`.
- `has_contact(H)` is always false, because look_at keeps only contacts of members (crates/frt-store/src/sync.rs:1578). So it returns at outside.rs:499, before `set_outside(None)` at 502.
- `tell_partners` keeps naming the host. When the store ends, links.rs:578 marks it `outdated`, and links.rs:1083-1085 starts it again after 5 minutes. links.rs:1157 prevents resting.
- The random runs excuse this state: crates/frt-sim/src/net.rs:1680 and 1719 skip the rest and leftover checks while any host is set.

All places: crates/frt-store/src/outside.rs:491-500

**Fix.** Keep the host only while it is still an active member. Also end the record when the host's removal is applied.

**Test.** J has joined, the host is removed before its `Have`, then `refused(SPACE)`; `outside()` must be empty.

**At HEAD.** Still present (crates/frt-store/src/outside.rs:490-500)

**Checked.** `known_by_host` returns before the record is deleted as long as there is no contact of the host (outside.rs:491-500), and contacts are kept only for devices of members (sync.rs:1578-1581).

### F-008 · Medium · Random runs count internal store errors as ordinary refusals

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim-3+frt-store+glue-bundle` / R-01
- **Location:** `crates/frt-sim/src/net_memory.rs:1278`

**Issue.** - `perform(call).unwrap_or(Answer::No)` discards every error of a user call, also `Error::Bug`. The comment says a mistake shows in the end because something is missing. That is wrong for writes.
- Example: a regression makes `Session::local` fail with "a unique value is taken" or "the log has two entries". The write counts as `no_changes`, is never expected later, and all 200,000 runs pass.
- The real store's writes have the same gap: crates/frt-sim/src/net_store.rs:354-355 maps every answer except `Committed`, including `Internal`, to `No`.

**Evidence.** crates/frt-sync/src/tx_mem.rs:90-130 (`Error::Bug`) → net_memory.rs:1044 `write` → 1278 → crates/frt-sim/src/net.rs:1360-1385, where only `Done` enters `written`.

**Fix.** Turn only expected errors into `No`, and fail the run on `Bug`, `Unknown` and `Answer::Internal`.

**Test.** A transaction that returns `Error::Bug` for one local write must fail the run.

**At HEAD.** Still present (both files unchanged)

**Checked.** Both places discard the kind of the error (net_memory.rs:1278, net_store.rs:353-356).

### F-009 · Medium · Memory store believes removal notices that the real store ignores

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `test-gap` / `sub:frt-sim-3+frt-store+glue-bundle` / R-01
- **Location:** `crates/frt-sim/src/net_memory.rs:924`

**Issue.** - The file claims "the same rules" as `outside.rs`. While joining, it accepts any validly signed notice. The real store accepts only one by its own person or by the inviting owner.
- Example: owner O removes J while J copies from H, and H and J stay connected through another space. H passes on O's notice. The real J ignores it and asks for the part every 10 s for as long as the connection lasts. The memory J ends with `Refused`.
- So the 200,000 runs cannot see this state.

**Evidence.** Real: crates/frt-store/src/outside.rs:597-601 ignores it, then `ask` repeats at 783-788. Memory: net_memory.rs:924-925 → `ends`.

**Fix.** Share the acceptance rule between both stores, then decide what a joining device does with such a notice.

**Test.** A differential test that feeds the same messages to `Memory` and `Real` and compares stages.

**At HEAD.** Still present (crates/frt-sim/src/net_memory.rs:924, crates/frt-store/src/outside.rs:598)

**Checked.** The real store compares who has signed the notice (outside.rs:598), and the one in memory does not (net_memory.rs:924).

### F-010 · Medium · Hostile sync service can still keep the broker loop busy

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-sim-3+frt-store+glue-bundle` / R-02
- **Location:** `crates/frt-broker/src/serve/sync.rs:416`

**Issue.** - The correction removes duplicate `Need` requests, so memory is bounded. `read_sync` still reads until the socket is empty, without a limit per turn.
- A service that was taken over and sends from several threads faster than the broker reads keeps it in this loop. Apps, stores and timers then get no turn.
- The attacker in the test has one thread and alternates between sending 200 events and reading, so it does not show this.

**Evidence.** `sync_event` → `read_sync` (sync.rs:350-394, ends only on `Empty` or `Broken`) → `sync_says` → early return at 419 → next frame. crates/frt-ipc/src/channel.rs:494 has no limit for events. The loop itself is older; this commit claims the plan line as proven.

All places: crates/frt-broker/src/serve/sync.rs:416-420

**Fix.** Handle a fixed number of frames per turn, as `MAX_NOTIFS_PER_TICK` does for listeners.

**Test.** Let `frt-hostile-sync` send from four threads and require `store_status` within 2 s.

**At HEAD.** Still present (crates/frt-broker/src/serve/sync.rs:350)

**Checked.** `read_sync` has no limit for one turn (sync.rs:351-392). The loop is older than this commit, but the plan line that it should fulfil belongs to this one. Whether a sender is really faster than the broker was not measured.

### F-011 · Low · Two stores can still sleep with different rows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-net+frt-sim-1` / R-06
- **Location:** `crates/frt-net/src/links.rs:1929`

**Issue.** `speak_for` speaks only for voices in `unheard`. If a connection begins while the store runs, but the store ends in order before it handles `Reached`, the voice is not in `unheard`, and nobody greets. If the same happens on the other side at that moment, both stay silent and different until somebody writes or the connection begins anew. The results say of this problem "Now the service says it for this store".

**Evidence.** links.rs:1411, 1467-1474 (running store is told, no Have is sent) → links.rs:574-575 (`ended` clears `reached`) → links.rs:1938 (`unheard.remove` is false, so no greeting).

All places: crates/frt-net/src/links.rs:1929-1941

**Fix.** Remember per link which voices have not said a Have since `Reached`, and greet for those when the store ends. A greeting for everybody is too much.

**Test.** Two `Links` that both get `connected` and then `ended(InOrder)` before any `said`. One must send its Have.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1946), noted there and in plans/known_issues.md as a known gap that was never seen as a failure

### F-012 · Low · New port test can lose its port to another test

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-net+frt-sim-1` / —
- **Location:** `crates/frt-net/src/endpoint_tests.rs:64`

**Issue.** The test takes a port that the system chose, frees it after 300 ms, and expects `open_again` to get it back. `open_again` tries only every 50 ms. In between, any socket of a parallel test can get the same port from the system. Then `assert_eq!(again.port, port)` fails. test_ports.rs was added in this commit against exactly this, but is not used here.

**Evidence.** endpoint_tests.rs:65 → crates/frt-net/src/endpoint.rs:172 (`free_port`, a system port) → endpoint.rs:191-197 (after 6 s, another port).

All places: crates/frt-net/src/endpoint_tests.rs:64-75

**Fix.** Use `test_ports::free_port()`.

**Test.** The corrected test itself.

**At HEAD.** Fixed (bca5ac4)

### F-013 · Low · The final rest check cannot see most store starts

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim-2` / R-01
- **Location:** `crates/frt-sim/src/net.rs:1706`

**Issue.** `check_end` opens sleeping stores directly and sets `Phase::Running`, without a new life, an `Idle` event or word to the service. During the 41 quiet minutes, `start_store` returns early for them, so `store_starts` cannot grow. Only stores that still ran at the check are watched, which needs `opens_all` and the 2-minute idle time, about a quarter of the runs.

**Evidence.** `net.rs:1707` → `Action::Start` (`:584`) → `:945-947` → the counter at `:966` is never reached.

All places: `crates/frt-sim/src/net.rs:1706-1709`, `:1677-1692`

**Fix.** Close these stores and set them to `Asleep` after the comparison.

**Test.** A rule that starts a sleeping store every 5 minutes must fail with `opens_all == false`.

**At HEAD.** Still present (`crates/frt-sim/src/net.rs:1707`)

### F-014 · Low · The crash check ignores claims that are lost completely

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim-2` / R-01
- **Location:** `crates/frt-sim/src/net.rs:1133`

**Issue.** If the space is missing after a crash, or a device is missing in `seen`, nothing is reported. A device is in `seen` only after its first change.
Scenario: A store says `seen {A: 1}` before the commit and crashes. The reopened store has no A, `is_some_and` is false, and the lost claim passes. From the second change on, it is found.

**Evidence.** `crates/frt-sync/src/exchange.rs:1268-1270` → `net.rs:1158` → `:1137`.

All places: `crates/frt-sim/src/net.rs:1133-1138`

**Fix.** Count a missing device as 0. Accept a missing space only if it is leaving, deleting or gone.

**Test.** Send `Have` before the commit of a first change, then crash.

**At HEAD.** Still present (`crates/frt-sim/src/net.rs:1137`)

### F-015 · Low · Hostile tests keep the port race fixed elsewhere here

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-sim-2` / R-02
- **Location:** `crates/frt-sim/src/net_hostile.rs:258`

**Issue.** This commit gave the `frt-net` tests ports that the system does not hand out. This file still takes one from the system and frees it, while eight tests open sockets in parallel. If the port is taken, `endpoint::open` silently uses another one, but `Target` keeps the wished port. Attackers then call the wrong socket, and the test fails for no reason.

**Evidence.** `net_hostile.rs:272` → `crates/frt-net/src/endpoint.rs:168-176` → `net_hostile.rs:284`.

All places: `crates/frt-sim/src/net_hostile.rs:258-261`, `:272-284`

**Fix.** Use `port: node.port()`.

**Test.** Occupy the wished port before `Target::new`; `connect` must still work.

**At HEAD.** Still present (`crates/frt-sim/src/net_hostile.rs:284`)

### F-016 · Low · Leaving device believes a host that is no longer an owner

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-sim-3+frt-store+glue-bundle` / R-06
- **Location:** `crates/frt-sync/src/outside.rs:111`

**Issue.** - The spec says a notice of an unknown owner counts only if a device that could remove the leaver passes it on. `is_done_through` accepts the device from the invitation without checking that it is still an active owner.
- Example: H invited J and was removed later, while J's join record is still there (see F-017-007). J leaves. H sends a notice signed with any person key, and J stops asking. The real owners never hear the request, so J stays listed as a member and no new epoch begins.

**Evidence.** `Leaving::new` filters helpers with `can_help` (73-84) but stores `invitation` unchecked (97) → crates/frt-store/src/outside.rs:573-575 → `is_done_through` with `host == Some(from)` → `has_left`.

All places: crates/frt-sync/src/outside.rs:111-115

**Fix.** Drop the invitation in `Leaving::new` if `members` lists its device as inactive or not an owner's.

**Test.** Leave with an invitation of a removed host; its self-signed notice must not count.

**At HEAD.** Still present (crates/frt-sync/src/outside.rs:111-115)

### F-017 · Low · Delay and loss cases pass without any delay or loss

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim-3+frt-store+glue-bundle` / R-03
- **Location:** `tests/net/setup.sh:135`

**Issue.** The result of `tc qdisc add ... netem` is not checked, and the script has no `set -e`. On a kernel without `sch_netem`, both slow cases run on a perfect network. They still pass, because they only want "heard" within 5 s and no "lost".

**Evidence.** 135-136 → checks at 213-216 → `exit 0`.

All places: tests/net/setup.sh:135-136

**Fix.** Add `|| exit 2` to both lines and check a round trip of at least 90 ms with `ping`.

**Test.** Run with a `tc` that fails; the script must fail.

**At HEAD.** Still present (file unchanged)

### F-018 · Low · New tests took over the comments of two other tests

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim-3+frt-store+glue-bundle` / —
- **Location:** `crates/frt-store/tests/two_stores.rs:245`

**Issue.** Two tests were inserted between a comment and its test. The comment about files replaced by an old copy now describes `whoever_sends_a_little_all_day_is_never_ignored`. The one about the key of a new epoch describes the removal test.

**Evidence.** The original tests at 265 and 567 have no comment now.

All places: crates/frt-store/tests/two_stores.rs:245-250 and 537-540

**Fix.** Move both comments back.

**Test.** None needed.

**At HEAD.** Still present (crates/frt-store/tests/two_stores.rs:245 and 579)

**Seams between subsystems.** The service, the store and the random runs were compared with each other. The refusal without a space (F-001) is an error between service and store. A record that never ends (F-007) also means that the host keeps refusing, which is what F-001 needs to happen. The random runs find neither: they count refusals as normal (F-002) and skip checks while a host is set. The missing check for rows (F-004) also explains why rows that stay after an interrupted deletion were not found (see the report of ded3cbc).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-net+frt-sim-1`: F-001 (A host's refusal is lost or cancels another valid invitation); F-011 (Two stores can still sleep with different rows)
- `dom:testing`: F-002 (Random runs cannot notice wrong refusals or mixed-up host turns); F-003 (Joins stuck in `Asking` are never reported at the end); F-004 (Rows left after leaving or removal are never noticed); F-005 (Contents sent by the service itself are not checked for membership); F-006 ("No store starts" is tested with a store that already runs); F-008 (Random runs count internal store errors as ordinary refusals); F-009 (Memory store believes removal notices that the real store ignores); F-012 (New port test can lose its port to another test); F-013 (The final rest check cannot see most store starts); F-014 (The crash check ignores claims that are lost completely); F-015 (Hostile tests keep the port race fixed elsewhere here); F-017 (Delay and loss cases pass without any delay or loss); F-018 (New tests took over the comments of two other tests)
- `sub:frt-sim-3+frt-store+glue-bundle`: F-007 (Join record never ends once the inviting host was removed)
- `dom:security`: F-010 (Hostile sync service can still keep the broker loop busy); F-016 (Leaving device believes a host that is no longer an owner)

## 6. High-leverage tests to add

1. Property test on `Links`: a random mix of hosted spaces in several databases, repeated `Reached`, store restarts and refusals. Each refusal must reach exactly the voice whose request it answers.
2. End to end with two stores: leave a space directly after joining, then accept another invitation of the same host, with a connection break after the copy. The second join must succeed, and the leave must finish.
3. Service test with `Out::Spaces` in two parts after a crash, and `Out::Host { joined: true }` followed by a refusal. The missing space must be forgotten, and the store must still be able to speak.
4. Mutation tests of the end checks in `net.rs`: lose every `Accepted`, skip one table in `purge_space`, let `greet` ignore membership. Each must fail within a few hundred runs.
5. All attempts of `stranger_learns_nothing` against a sleeping store, with and without an open invitation.
6. fdb runs that crash at every write while a space with rows in both tables is deleted, then count its rows in all tables.
7. Remove the inviting owner at each step of a join, with a second shared space. Afterwards no join record is left, and the store is not started again within an hour.
8. Differential test: the same random calls and messages to `Memory` and `Real`, comparing stages, partners and answers.
9. Broker test with a service that sends `Need`, `Failed` and `Addresses` from several threads, with a time limit for unrelated calls.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- F-001 was traced through the code of both sides, but not run.
- `no_memory_is_reserved_for_a_length_before_it_is_checked` compares the peak address space of the whole process with a limit of about 2 GB. On a computer with many cores, thread memory of parallel tests might exceed that. Not measured.
- `endpoint::open_again` (endpoint.rs:183-198) can hold up the node's only worker for up to 6 s, plus 1 s for closing. I found no caller that fails because of it, but did not check all time limits of the broker.
- If the IPv4 port is free before the IPv6 one, `open_at` succeeds without IPv6, because that socket is optional (endpoint.rs:222-226). Whether iroh ever frees them apart was not checked.
- Nothing was run. Whether the mutations above really pass follows from reading only.
- `partner_uses_up_everything` counts reads, not messages (`crates/frt-sim/src/net_hostile.rs:781-783`, `:839`). Length and body are written separately (`crates/frt-net/src/wire.rs`, `write_all`). If they arrive as two reads, old ones pile up and hide a short stall of the honest partner. How often that happens depends on QUIC timing.
- `check_away` looks only at the first helper that could help (`crates/frt-sim/src/net.rs:1812-1825`). If that one cannot reach the home, a reachable home later in the list is ignored. I found no run where this matters.
- Whether several sending threads really outrun the broker in D. Nothing was run.
- All counts in the results (32 of 32, 37 of 37 planted mistakes, 10,000 runs with fdb). Nothing in my files can confirm them.
- How often the state in C occurs in the runs with fdb.
