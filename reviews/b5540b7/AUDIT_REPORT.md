# Audit of `b5540b7` · sync implement phase D

Commit of 2026-12-24, range `b5540b7^..b5540b7`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 4 Medium, 1 Low

This commit adds the three messages `Have`, `Changes` and `Entries`, and the `Session` that decides who sends what. It also saves the reason why a space has stopped. The exchange follows the plan: it comes to rest, known entries have no effect, and each rule of the plan has a test. The worst defect is F-001: `Session::local` can report a saved change as not saved, so the user makes it twice. Four more findings concern devices that return to older files: the home can wait forever (F-002, F-003), it forgets after a restart that it lacks entries (F-004), and a device with reused numbers still gets changes into the log (F-006). F-005 is a performance problem: a burst of changes makes the partner send the same data again and again. F-001, F-002 and F-006 are fixed today, and the store has softened (F-005). F-003 and F-004 are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A saved change is reported to the user as not saved | `crates/frt-sync/src/exchange.rs:87` |
| F-002 | Medium | The home waits forever for lost entries that nobody has any more | `crates/frt-sync/src/exchange.rs:141` |
| F-003 | Medium | A forked home with the shorter log blocks the space without a stop | `crates/frt-sync/src/exchange.rs:133` |
| F-004 | Medium | After a restart, the home forgets that it lacks entries | `crates/frt-sync/src/exchange.rs:49` |
| F-005 | Medium | A burst of changes makes the partner send everything again for each of them | `crates/frt-sync/src/exchange.rs:157` |
| F-006 | Low | A device with reused numbers sends later changes before it notices the contradiction | `crates/frt-sync/src/exchange.rs:156` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync+frt-sim` | `crates/frt-sync/src/apply.rs` (4)<br>`crates/frt-sync/src/change.rs` (45)<br>`crates/frt-sync/src/errors.rs` (5)<br>`crates/frt-sync/src/exchange.rs` (335)<br>`crates/frt-sync/src/exchange_tests.rs` (817)<br>`crates/frt-sync/src/lib.rs` (4)<br>`crates/frt-sync/src/message.rs` (380)<br>`crates/frt-sync/src/ordered.rs` (43)<br>`crates/frt-sync/src/ordered_tests.rs` (48)<br>`crates/frt-sync/src/tx.rs` (30)<br>`crates/frt-sync/src/tx_fdb.rs` (97)<br>`crates/frt-sync/src/tx_mem.rs` (19)<br>`crates/frt-sync/src/tx_tests.rs` (46)<br>`crates/frt-sim/src/device.rs` (7)<br>`crates/frt-sim/src/run.rs` (17)<br>`crates/frt-sim/src/store.rs` (6) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/sync_two_stores_plan.md` (11)<br>`plans/sync_two_stores_results.md` (50) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_two_stores_plan.md, section 7 "D", at this commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Messages Have/Changes/Entries; Have answered with entries after its number and, if it is the home, outbox changes after `seen`; at most 500 entries or 4 MB per message | `sub:frt-sync+frt-sim` | Met | F-005 | `crates/frt-sync/src/exchange.rs:147-165` answers with entries or, for the home, with changes after `seen`. `crates/frt-sync/src/message.rs:23-26` and `crates/frt-sync/src/tx.rs:92` set the limits, and the decoder refuses more than 500 (`message.rs`, `count`) |
| R-02 | After each saved batch a new Have is sent; no other acknowledgement; the exchange comes to rest | `sub:frt-sync+frt-sim` | Partial | F-001 | `exchange.rs:222-235` sends a new `Have` after entries and changes were saved. A failing read after `local` has saved a change gives an error and no `Have` |
| R-03 | Running hashes compared at the shorter log -> HistoriesDiffer; same number -> row hashes compared -> RowsDiffer | `sub:frt-sync+frt-sim` | Partial | F-003 | `exchange.rs:133-138` compares both hashes. Only the device with the longer log notices a different history, and it tells nobody |
| R-04 | Own entry back with other content or a number never given out -> NumberUsedTwice | `sub:frt-sync+frt-sim` | Met | F-006 | `crates/frt-sync/src/ordered.rs:226-263` and `exchange.rs:142-145`. The device stops, but some of its later changes can be in the log by then |
| R-05 | A home that lost its last entries takes them over first, gives out no numbers until then, and its own entries among them raise next_number | `sub:frt-sync+frt-sim` | Partial | F-002, F-003, F-004 | `exchange.rs:78`, `exchange.rs:182` and `ordered.rs:247-251` do it within one session. The guard is never lowered and does not survive a restart |
| R-06 | Only what is safely on disk is sent; `SyncStore::open` refuses sync_on_commit=false except for tests | `sub:frt-sync+frt-sim` | Met | — | `crates/frt-sync/src/tx_fdb.rs:71-76` refuses a database that does not sync its commits. Messages are built from what was read after the commit |
| R-07 | A stopped space keeps its data and can be read | `sub:frt-sync+frt-sim` | Met | — | `ordered.rs:205-223` saves the stop and refuses changes. Reading through `Tx` does not check it |
| R-08 | Exit check: a test per rule; duplicates, reverse order, other portions, lost answer, third store, both sending at once | `sub:frt-sync+frt-sim` | Met | F-003 | `crates/frt-sync/src/exchange_tests.rs:189-375` and `:463-723` contain every named case. The forked home with the shorter log is missing |

## 4. Canonical findings

### F-001 · High · A saved change is reported to the user as not saved

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-sync+frt-sim` / R-02
- **Location:** `crates/frt-sync/src/exchange.rs:87`

**Issue.** `Session::local` first commits the change and then reads the database again to build its `Have`. If one of these reads fails, the caller gets `Error::Device`. This error means "Nothing was written. Record nothing and try again later". The user or the app makes the change again. An "add 1" then counts twice on all devices.

**Evidence.** `self.member.local` commits (`exchange.rs:84`) → `tell_all` or `tell` (`:87`, `:90`) → `have` (`:251`) → `self.member.meta(tx)?` and `tx.seen()?` return `Err(Device)` → `?` throws away `Outcome::Applied`. The meaning of the error is at `crates/frt-sync/src/errors.rs:16-18`. The test `after_a_problem_of_a_device_a_new_contact_is_enough` (`exchange_tests.rs:786`) lets calls fail only while messages are delivered, and never during `local`.

**Fix.** Read everything that the message needs before the commit. After the commit, nothing may fail any more.

**Test.** Let each database call during `local` fail once, and require that the row exists only if the result was `Ok(true)`.

**At HEAD.** Fixed in `b535dbe`. `local` reads `seen` before it saves, and gets the new state from the call that saves (today `crates/frt-sync/src/exchange.rs:272`).

### F-002 · Medium · The home waits forever for lost entries that nobody has any more

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync+frt-sim` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:141`

**Issue.** `lost_up_to` only grows. The home returns to an older copy, and Ana says that she has the log up to 5. Before her entries arrive, she returns to an older copy too. Now nobody has these entries, and Ana says so in her next `Have`. The home keeps the old maximum. It refuses every change of its user and ignores the changes of all others until its session begins anew.

**Evidence.** `self.lost_up_to = self.lost_up_to.max(number)` (`exchange.rs:141`) → `has_lost_entries` stays true (`:119-121`) → `local` returns `Error::Device` (`:78-83`) and `on_changes` returns an empty answer (`:182-184`).

**Fix.** Keep the last reported end of each partner, and not one maximum for all.

**Test.** The home and Ana both return to old copies after Ana has reported a longer log. Connect everybody and require that `local` on the home succeeds.

**At HEAD.** Fixed in `b535dbe`, which keeps the last end of each device in `ends`. That fix has a gap of its own, see F-001 of `b535dbe` (sync implement phase E).

### F-003 · Medium · A forked home with the shorter log blocks the space without a stop

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync+frt-sim` / R-03, R-05, R-08
- **Location:** `crates/frt-sync/src/exchange.rs:133`

**Issue.** Only the device with the longer log can compare the hashes, and it does not tell the other one when it stops. This sequence blocks the space:
1. The home returns to a copy with 3 entries, and its user makes a change. It becomes another entry 4.
2. Ana has 5 entries of the old history. Both say what they have.
3. Ana finds that entry 4 differs. She stops with `HistoriesDiffer` and sends nothing.
4. The home sees only the higher number 5, and sets `lost_up_to` to 5.
From then on, the home refuses each change of its user with "the home first fetches the entries up to 5". It also drops the changes of all other devices without a sign. Neither the home nor the others record a stop, so nobody learns that the histories differ. This lasts until the home is restarted. The results name a part of this as open for Y4.

**Evidence.** Ana: `on_have` → `hash_at` differs (`exchange.rs:133-135`) → `Err(Stop)` and no message (`:113-116`). Home: `number > meta.log_number`, so nothing is compared → `:141` → `local` fails (`:78`) and `on_changes` returns `Ok(vec![])` (`:182-184`). `disconnect` (`:64`) does not reset the number.

**Fix.** Let a device that stops with `HistoriesDiffer` send its own `Have` or a proof once, so that the home can notice the difference and stop too. At least lower the guard when the partner who reported the end is disconnected.

**Test.** Extend `different_histories_stop_the_longer_log` by a home that is forked and shorter, with a third device that has a waiting change. Require that the home stops with `HistoriesDiffer`.

**At HEAD.** Still present. Only ends that the home has signed count today, but a forked home has signed both histories (`crates/frt-sync/src/exchange.rs:736` and `:564`).

### F-004 · Medium · After a restart, the home forgets that it lacks entries

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync+frt-sim` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:49`

**Issue.** The plan says that a home with lost entries gives out no numbers until it has them again. The knowledge about this exists only in the session. The home learns from Ana that it lacks 1,000 entries and fetches the first 500. Then its process ends, or Ana goes away and the computer restarts. Now the user makes a change before the next contact. The home gives it a number that is already used. At the next contact the space stops with `HistoriesDiffer`, and no repair exists yet.

**Evidence.** `Session::new` sets `lost_up_to: 0` (`exchange.rs:45-51`) → `has_lost_entries` is false → `local` (`:84`) → `append` gives the next number of the log (`crates/frt-sync/src/ordered.rs:288`). `Meta` has no field for it (`crates/frt-sync/src/tx.rs:29-43`).

**Fix.** Save the known end in the state of the space, and clear it when the log has reached it. The user also needs a way to give up the lost entries on purpose.

**Test.** End the session of the home between two portions of `Entries`, begin a new one, call `local`, and require a refusal.

**At HEAD.** Still present. `ends` is empty in every new session (`crates/frt-sync/src/exchange.rs:153`).

### F-005 · Medium · A burst of changes makes the partner send everything again for each of them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sync+frt-sim` / R-01
- **Location:** `crates/frt-sync/src/exchange.rs:157`

**Issue.** Every saved change sends a `Have` at once, every `Have` gets a full answer, and nobody remembers what is on its way. Ana makes 200 changes before the first answer of the home arrives. The home answers each of her 200 messages with a `Have` that still says "nothing seen". She answers each of these with all waiting changes, up to 500 or 4 MB. So about 40,000 changes are sent instead of 200, and she reads her whole outbox 200 times. The same happens in the other direction when the home makes many changes. The result is always right, but the cost grows with the square of the burst. The specification says that nothing is sent twice for long.

**Evidence.** `local` → `tell` for each change (`exchange.rs:89-91`). Home: `lacks_changes` is true until the first `Changes` is saved (`:160-165`). Ana: `changes(tx, meta, ours_there)` begins at the same number each time (`:156-158`) and reads `tx.outbox()` completely (`:293`). Entries: the same with `:148-155`.

**Fix.** Send at most one `Have` for several changes, for example after 50 ms as in section 5.4 of the specification. Also do not answer with the same range again while an answer to this partner is still on its way.

**Test.** Make 200 changes on a connected device before any message is delivered. Count the changes in all messages and require at most a small multiple of 200.

**At HEAD.** Mitigated in `cf395c1`. The store now collects own changes and tells others about them at most every 50 ms (`crates/frt-store/src/sync.rs:47`, `Session::announce`). The session itself still answers each `Have` completely.

### F-006 · Low · A device with reused numbers sends later changes before it notices the contradiction

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync+frt-sim` / R-04
- **Location:** `crates/frt-sync/src/exchange.rs:156`

**Issue.** Ana returns to a copy in which she has made one change, and makes three new ones with the numbers 2, 3 and 4. The home already has another change 2 from her. Its `Have` says that it has seen number 2. Ana at once sends her new changes 3 and 4, and the home puts them into the log. Only when the entries arrive does she see that her number 2 was used twice, and she stops. The log now contains changes 3 and 4 for good. They were made on top of a change 2 that nobody else has.

**Evidence.** `on_have` with a longer log of the home → no comparison is possible → `changes(tx, meta, 2)` (`exchange.rs:156-158`) → the home calls `order` with `first = 3`, which follows its last number (`:185`). The test `a_device_notices_that_it_is_an_old_copy` runs this case with `new = 3` (`exchange_tests.rs:566`), but does not look at the log of the home.

**Fix.** Send own changes only if the own log is as long as that of the home.

**Test.** Require in that test that the log of the home is the same before and after the contact.

**At HEAD.** Fixed in `9f6b7db`, which added the condition `number <= meta.log_number` (today `crates/frt-sync/src/exchange.rs:798`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-003 (A forked home with the shorter log blocks the space without a stop); F-004 (After a restart, the home forgets that it lacks entries)
- `dom:concurrency-perf`: F-005 (A burst of changes makes the partner send everything again for each of them)

Nothing to do at HEAD: F-001, F-002, F-006

## 6. High-leverage tests to add

- Let each database call fail once between two portions of one `Entries` message, and require that a new contact is enough. The test for failures uses seven changes, so a message never needs a second transaction there.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The 27 planted mistakes and the repeated runs in the results. Nothing in the commit shows them, and this audit runs no tests.
- Nothing is signed in this phase, so any partner can stop a space or block the home with a false `Have`. The results say so and leave it to Y2. It is not a finding here.
