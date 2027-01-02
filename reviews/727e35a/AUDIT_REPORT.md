# Audit of `727e35a` · sync: a home remembers the entries that it has lost

Commit of 2027-01-01, range `727e35a^..727e35a`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 2 Low

The commit makes a home remember that others have entries which it has lost. It stores who has shown more, ignores messages that arrive late, and waits for at most 7 days. A device that stops because the histories differ now shows the home why. The main cases work, and the tests cover them. But the explanation never reaches the home if the lost entries begin a new epoch (F-001). While the home waits, all changes fail as "busy" for up to 7 days, and nothing tells the user why (F-002). Both are still open, as well as two small points (F-003, F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The home never learns that the histories differ if a new epoch began there | `crates/frt-sync/src/exchange.rs:287` |
| F-002 | Medium | For up to 7 days, every change fails as busy, and nobody says why | `crates/frt-store/src/writer.rs:470` |
| F-003 | Low | A wrong clock ends the wait at once or makes it very long | `crates/frt-sync/src/exchange.rs:668` |
| F-004 | Low | The results still say that the home waits until it is restarted | `plans/sync_two_stores_results.md:174` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `crates/frt-net/src/links_tests.rs` (1), `crates/frt-net/src/news.rs` (4), `crates/frt-net/src/service_tests.rs` (1) | R-01 to R-08 |
| `sub:frt-sim` | `crates/frt-sim/examples/times.rs` (1), `crates/frt-sim/src/device.rs` (1), `crates/frt-sim/src/files.rs` (11), `crates/frt-sim/src/hostile.rs` (3), `crates/frt-sim/src/links.rs` (1), `crates/frt-sim/src/run.rs` (1), `crates/frt-sim/src/world.rs` (48) | R-01 to R-08 |
| `sub:frt-store` | `crates/frt-store/src/sync.rs` (31), `crates/frt-store/tests/two_stores.rs` (60) | R-01 to R-08 |
| `sub:frt-sync` | `crates/frt-sync/src/exchange.rs` (126), `crates/frt-sync/src/exchange_tests.rs` (128), `crates/frt-sync/src/join.rs` (1), `crates/frt-sync/src/message.rs` (8), `crates/frt-sync/src/ordered.rs` (1), `crates/frt-sync/src/tx.rs` (20), `crates/frt-sync/src/tx_fdb.rs` (45), `crates/frt-sync/src/tx_tests.rs` (7) | R-01 to R-08 |
| `sub:docs` | `specs/frt_sync.md` (9) | R-01 to R-08 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-003 of `3c79a81` (Medium) is corrected completely, for every way that the finding names: The home can wait for lost entries without an end | Partial | F-002 | The wait ends after 7 days (crates/frt-sync/src/exchange.rs:57, :666). The finding also asks for an error that the user sees, and there is none |
| R-02 | F-003 of `b5540b7` (Medium) is corrected completely, for every way that the finding names: A forked home with the shorter log blocks the space without a stop | Partial | F-001 | `proof` shows the home the signed entries (crates/frt-sync/src/exchange.rs:273-291), but not in every case |
| R-03 | F-004 of `b5540b7` (Medium) is corrected completely, for every way that the finding names: After a restart, the home forgets that it lacks entries | Met | — | `Meta.lost` is saved in the same database (crates/frt-sync/src/tx.rs:84, crates/frt-sync/src/exchange.rs:703-711), so a restart does not forget it |
| R-04 | F-001 of `b535dbe` (Medium) is corrected completely, for every way that the finding names: A late `Have` lets the home give out numbers that are already used | Met | — | Each `Have` says when it was made, and an older one changes nothing (crates/frt-sync/src/exchange.rs:683-694) |
| R-05 | F-001 of `3f13753` (Low) is corrected completely, for every way that the finding names: The check of the home uses the same rule as the library | Met | — | The check compares with the logs that the devices really have (crates/frt-sim/src/world.rs:931-968) |
| R-06 | F-003 of `734e0f5` (Low) is corrected completely, for every way that the finding names: The specification was not corrected in three places | Met | — | The three passages in specs/frt_sync.md now agree with the code |
| R-07 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Partial | F-001, F-002, F-003 | "So that nobody waits forever" is right. "Shows the home what the home has signed there" is not right for each case |
| R-08 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-004 | crates/frt-sync/src/exchange_tests.rs:1126, :1135 and :1171 cover the new rules. A results document still describes the old behaviour |

## 4. Canonical findings

### F-001 · Medium · The home never learns that the histories differ if a new epoch began there

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sync` / R-02, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:287`

**Issue.** The home returns to a copy with 3 entries and makes its own entries 4 and 5. Ana has the old entry 4, which removes a member, and the old entry 5 in the new epoch. She sees that entry 5 differs, and stops. Her proof shall show the home its own signature for the old entry 5. But she reads her log only up to the epoch that the home knows, and entry 5 is newer. So the proof is empty, and she does not try again on this connection. The home keeps waiting for up to 7 days, and then goes on with a different history.

**Evidence.** `proof` calls `entries` with the epoch of the home (exchange.rs:285-287). `entries` ends at the first batch with a newer epoch (:1726-1731), so it has no batch and returns `None`. `told_home` is already true (:283). After a restart of her store, `self.epochs` is empty, so the message gets the tag of the new epoch. The home does not know this tag and drops the message.

**Fix.** Send the proof with a tag that the home knows, and without the limit for epochs. The home needs only its own signature to see the difference, and not the contents.

**Test.** Like the test for a forked home, but the old entry 4 is a removal and entry 5 uses the new key. Require that the home stops with `HistoriesDiffer`, also after Ana has restarted.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:276-294, :1746).

### F-002 · Medium · For up to 7 days, every change fails as busy, and nobody says why

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-store` / R-01, R-07
- **Location:** `crates/frt-store/src/writer.rs:470`

**Issue.** While the home waits for lost entries, it answers each change of its own apps with `Busy`, and it ignores the changes of all others. The app tells its user that the store is busy. No state or event says that the home waits, for whom, or until when. The user also cannot give up the lost entries on purpose, as the finding F-004 of `b5540b7` asks. Before this commit, a restart ended the wait. Now it does not.

**Evidence.** `has_lost_entries` leads to `Refusal::Busy` (writer.rs:470-472). `on_changes` of the home returns nothing (crates/frt-sync/src/exchange.rs:1068). `SpaceState` has no field for the wait (crates/frt-store/src/sync.rs:155-174).

**Fix.** Put the wait into `SpaceState`, with the devices that have shown more and the end of the time. Add a call that gives up the lost entries, and use an own reason instead of `Busy`.

**Test.** A home with lost entries whose partner is gone. Ask for the state of the space, and require the reason and the end of the wait. Give up, and require that the next change is saved.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:470, `SpaceState` at crates/frt-store/src/sync.rs:155).

### F-003 · Low · A wrong clock ends the wait at once or makes it very long

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sync` / R-07
- **Location:** `crates/frt-sync/src/exchange.rs:668`

**Issue.** The 7 days use the clock of the home. After a computer was restored, this clock is often wrong at first. If it was a year behind when the wait began, the wait is over as soon as the clock is right, and the home gives out numbers twice. If it was a year ahead, the home waits for a year and 7 days.

**Evidence.** `since_ms` is the time of the first message (exchange.rs:696-698), and only `now < since + 7 days` is compared (:667-669).

**Fix.** If the clock is before `since_ms`, set it again. Or count only the time in which the store was open.

**Test.** Begin the wait with a clock one year ahead, correct the clock, and require that the wait ends after 7 days.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:669-671, :700).

### F-004 · Low · The results still say that the home waits until it is restarted

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-08
- **Location:** `plans/sync_two_stores_results.md:174`

**Issue.** Two lines still list as open that a stopped device tells nobody, and that the home waits until it is restarted. This commit has changed both. A restart does not help anymore, so the advice is now wrong.

**Evidence.** plans/sync_two_stores_results.md:174 and :230 against crates/frt-sync/src/exchange.rs:666-713.

**Fix.** Mark both lines as solved by this commit, and name the 7 days.

**Test.** None.

**At HEAD.** Still present (plans/sync_two_stores_results.md:174, :230).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-store`: F-002 (For up to 7 days, every change fails as busy, and nobody says why)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-001 (The home never learns that the histories differ if a new epoch began there); F-003 (A wrong clock ends the wait at once or makes it very long)
- `sub:docs`: F-004 (The results still say that the home waits until it is restarted)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
