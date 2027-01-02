# Audit of `46ec78b` · sync: two devices do not ask each other for names forever

Commit of 2027-01-01, range `46ec78b^..46ec78b`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit stops two devices from asking each other for contacts and names without end. A question that brought nothing now waits for a second before the same partner gets it again, unless this device has received something new. This ends the loop that seed 1945 found, and the tests cover both causes. One small part stays open: on a slow connection, the question still goes around once per round trip while the news cannot be taken (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | With a slow connection, two devices still ask once per round trip | `crates/frt-sync/src/exchange.rs:882` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim` | `crates/frt-sim/src/world.rs` (45) | R-01 to R-03 |
| `sub:frt-sync` | `crates/frt-sync/src/exchange.rs` (23), `crates/frt-sync/src/names_tests.rs` (77) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the message of the commit.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | Two devices that both lack log entries do not ask each other for contacts or names forever, and the same question to the same partner waits for a second | Met | F-001 | The pause is in crates/frt-sync/src/exchange.rs:872-886, and `connect` and `disconnect` clear it (:249, :256). The other side always answers, so one side that waits is enough |
| R-02 | The pause never stops a device from getting names or contacts that it needs | Met | — | A changed set of own contacts or cards ends the pause at once (crates/frt-sync/src/exchange.rs:882). A new connection clears it |
| R-03 | A test fails without the correction | Met | — | crates/frt-sync/src/names_tests.rs:180 and :199 end in a check for fewer than 1,000 messages (crates/frt-sync/src/members_tests.rs:141-142). crates/frt-sim/src/world.rs:2206 repeats the seed |

## 4. Canonical findings

### F-001 · Low · With a slow connection, two devices still ask once per round trip

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-sync` / R-01
- **Location:** `crates/frt-sync/src/exchange.rs:882`

**Issue.** The pause is a fixed second. If a round trip takes longer than that, each answer arrives after the pause is over. The two devices then ask each other again for as long as the news cannot be taken. Each round costs a few small messages, so the damage is little.

**Evidence.** `lacks_cards` looks at the members of the log (exchange.rs:847-850). `take_cards` looks at `expected_members` (exchange.rs:1450-1460). So the card of a person whose removal still waits for the home is asked for, but never taken. The check `now < at + ASK_AGAIN_MS` (exchange.rs:882) is false if the answer needs more than a second. The tests use a clock that stands still.

**Fix.** Do not ask again for the same news from the same partner until something has changed or the connection is new. Or use the same set of members in both places.

**Test.** Two devices that both lack log entries, a card that `take_cards` refuses, and a delivery time of 1.5 seconds. Count the messages in one minute.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:973-977, `take_cards` at :1544).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sync`: F-001 (With a slow connection, two devices still ask once per round trip)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
