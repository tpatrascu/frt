# Audit of `ec19e30` · sync y3: the service sleeps longer on battery

Commit of 2027-01-01, range `ec19e30^..ec19e30`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

The repository now has a copy of `netwatch` 0.20.3 in which iroh's monitor looks at the clock every hour instead of every 15 s. The change is sound: apart from this number, the copied code is the same as the original, nothing is lost on Linux, and `frt-net` has its own way to notice sleep. Two small things are left. The new test notices if the original library comes back, but not if somebody copies a new version and forgets to change the number (F-001). And some places in the results still describe the old state (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The test passes if somebody forgets to change the number in a new copy | `crates/frt-net/src/endpoint_tests.rs:105` |
| F-002 | Low | The results still describe the old state in three places | `plans/sync_y3_results.md:748` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-net` | `Cargo.toml` (5)<br>`crates/frt-net/src/endpoint_tests.rs` (14)<br>`crates/frt-net/src/network.rs` (3) | R-01, R-03, R-04 |
| `sub:netwatch` | `27 files in third_party/netwatch/` (6147), compared with the original | R-01, R-02, R-07 |
| `sub:docs` (low risk) | `Cargo.lock` (2)<br>`plans/known_issues.md` (10)<br>`plans/sync_y3_results.md` (17) | R-05, R-06, claims and pins |

## 3. Requirement compliance matrix

Source: derived from the message of the commit, plans/sync_y3_plan.md:317 and :381, and the known issue that it removes (plans/known_issues.md at ec19e30^).

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | iroh's monitor looks at the clock every hour instead of every 15 s | `sub:netwatch` | Met | — | third_party/netwatch/src/netmon/actor.rs:34. `Cargo.lock` has only this `netwatch`, and iroh 1.7.0 (src/socket.rs:1038) is the only one that uses its monitor |
| R-02 | Only one number of the library is different | `sub:netwatch` | Met | — | compared with the package from crates.io: besides the number, only the README and two entries for tests in `Cargo.toml` differ, and the tests are left out |
| R-03 | Nothing is lost by this on Linux | `sub:frt-net` | Met | — | the clock of tokio stands still during sleep, so the look could not notice it. crates/frt-net/src/wake.rs does, and `on_slept` (crates/frt-net/src/node.rs:919) tells iroh |
| R-04 | A test notices if an update of iroh brings the original back | `sub:frt-net` | Partial | F-001 | crates/frt-net/src/endpoint_tests.rs:105. It fails if `netwatch` in `Cargo.lock` has a source again (tried) |
| R-05 | Fewer than 30 wakeups per minute with one idle partner on battery | `sub:docs` | Met | — | by the documented measurements: 14.0 and 16.1, and next to strangers 18.9 and 20.6. Not measured again |
| R-06 | The known issue is removed, and the results explain it | `sub:docs` | Partial | F-002 | plans/known_issues.md, plans/sync_y3_results.md:820-830 |
| R-07 | Origin, licence and change of the copy are written down | `sub:netwatch` | Met | — | third_party/netwatch/README.md, in the same way as third_party/accesskit_unix/README.md. The original package contains no licence texts either |

## 4. Canonical findings

### F-001 · Low · The test passes if somebody forgets to change the number in a new copy

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-net` / R-04
- **Location:** `crates/frt-net/src/endpoint_tests.rs:105`

**Issue.** The README says what to do with a new version of iroh: copy the version that it needs, and change the number again. If the second step is forgotten, `Cargo.lock` still has one `netwatch` without a source, so the test passes. The service then wakes up every 15 s again, and nobody notices.

**Evidence.** The test reads only `Cargo.lock` (:106-113). The energy test is switched off by default, and its limit of 0.5 per second was also kept before this change, with 0.44. tests/planted/mistakes.py ends with number 45, although it also has the mistakes that undo later corrections.

**Fix.** Also read `third_party/netwatch/src/netmon/actor.rs` in the test, and require the hour. Give the check for exactly one `netwatch` a message that says what to do.

**Test.** Planted mistake 46: `from_secs(60 * 60)` becomes `from_secs(15)`.

**At HEAD.** Still present at `fcb0fe6`.

### F-002 · Low · The results still describe the old state in three places

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-06
- **Location:** `plans/sync_y3_results.md:748`

**Issue.** Three places do not know of the correction:
- :748 says that more devices that announce themselves would exceed the limit on battery, "see the known issues".
- :781 says that the limit for wakeups on battery holds "only just", and derives from it what Y4 has to do.
- :785 lists the known issues as open.

The list of known issues is empty now, and the new table has 20.6 and 18.9 next to strangers. The explanation at :830 does not fit the table either: with 8.9 wakeups in silence and two or three connections of about 70 wakeups in 10 minutes, it would be 23 to 30 per minute. Measured were 14.0 and 16.1 alone.

**Evidence.** plans/sync_y3_results.md:748, :781, :785 against :824-828 and plans/known_issues.md:7. 8.9 + 2 × 70 / 10 = 22.9, and 8.9 + 3 × 70 / 10 = 29.9.

**Fix.** Mark the three places as corrected later, as the commit does in the list above them. Correct the number or the cost of the connections at :830.

**Test.** None.

**At HEAD.** Still present at `fcb0fe6`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The test passes if somebody forgets to change the number in a new copy)
- `sub:docs`: F-002 (The results still describe the old state in three places)

## 6. High-leverage tests to add

1. A check of the number in the copy, and a planted mistake for it (F-001).
2. A test that iroh looks at its networks again after a sleep of more than 9 s while the addresses stay the same.

## 7. Validation results and unverified areas

This commit was audited by one independent reviewer (effort xhigh), who read the changes and the code around them. The orchestrator then checked every finding in the code. The copy was compared with the package from crates.io file by file. From a clean copy of `ec19e30`, without optimization, all 101 tests of `frt-net` and all 33 checks of `tests/net/node.sh` pass. With the original library in `Cargo.lock`, the new test fails as it should.

**Not verified:**

- All measured wakeups. Counting them with `examples/node.rs` showed nothing, because this program wakes itself up about 2,300 times per minute.
- What cargo does if a newer version fits too, such as 0.20.4. It probably keeps the copy without saying so.
