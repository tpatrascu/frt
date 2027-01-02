# Audit of `bf6e01b` · sync and server spec: decide two contradictions

Commit of 2027-01-01, range `bf6e01b^..bf6e01b`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium

The commit decides what happens with a value from the future, and admits that an app can notice a server for the whole database. The second part is right. In the first part, a value far in the future is now kept instead of refused. Together with the rule that a clock is always higher than everything seen, one such value moves the clocks of all devices into the future (F-001). That is still open, but merged data is not built yet.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | One value far in the future stops honest new values from counting | `specs/frt_sync.md:328` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_server.md` (2), `specs/frt_sync.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-015 of `3719d76` (Low) is corrected completely, for every way that the finding names: Two promises contradict each other | Partial | F-001 | specs/frt_server.md:25 corrects the promise about the server. specs/frt_sync.md:328 names the result for a value from the future, but the rule now has a new problem |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Partial | F-001 | The new sentence and the first sentence of the same point do not fit together |

## 4. Canonical findings

### F-001 · Medium · One value far in the future stops honest new values from counting

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-01, R-02
- **Location:** `specs/frt_sync.md:328`

**Issue.** The clock of a device is "always higher than everything seen so far". A value more than five minutes ahead is now kept, so a device has seen it. If one member writes a value with a time ten years ahead, every device that gets it raises its clock above that. Everything these devices write afterwards is also ten years ahead. By the same rule, it does not count until then. Before this commit, such a value was refused until its time had come.

**Evidence.** Both rules are in the same point (specs/frt_sync.md:328). The text has no exception for values that do not count yet. This is a conclusion from the text, since no code exists.

**Fix.** Let only values that already count raise the clock. Say also how long a value from the future may be kept, and how many of them.

**Test.** For Y5: a member sends a value one year ahead. Another device then changes the same field, and all devices must show this change at once.

**At HEAD.** Still present (specs/frt_sync.md:337).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (One value far in the future stops honest new values from counting)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Nothing was built or run.

**Not verified:**

- Nothing further.
