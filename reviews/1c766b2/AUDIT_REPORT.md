# Audit of `1c766b2` · store spec: the store checks each migration itself

Commit of 2027-01-01, range `1c766b2^..1c766b2`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium · 1 Low

The commit says that the store checks each migration itself, before the installation and again before it runs. It allows only one form of statement, only tables of the same app, and only functions from a list. This closes the hole that a hostile developer could use. But the store shall run the statement in the session of the app, and the rights of an app can be different on each device (F-001). A statement with a limit and no full order can also give different rows (F-002). Both are still open, and nothing of it is built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A migration with the rights of the app gives different rows on each device | `specs/frt_store.md:343` |
| F-002 | Low | A `SELECT` with a limit and no complete order passes the check | `specs/frt_store.md:343` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_store.md` (3) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `2254ec2` (High) is corrected completely, for every way that the finding names: Only the build tool checks what a migration reads | Met | — | specs/frt_store.md:343 covers the check by the store, tables of other apps, other spaces and functions with changing results |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Partial | F-001, F-002 | The new text contradicts the rule that all devices get the same rows |

## 4. Canonical findings

### F-001 · Medium · A migration with the rights of the app gives different rows on each device

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-02
- **Location:** `specs/frt_store.md:343`

**Issue.** The store runs the `SELECT` in the session of the app. The rights of an app come from the user of each device and are never synchronized. Ana allows the app all rows, and Bob allows it only rows that are not archived. When both reach the entry for the new version, the copy of Bob lacks the archived rows. Their copies differ from then on, and the comparison of the copies shows an error that nobody has caused.

**Evidence.** specs/frt_design_v1.md:254 says that the rights of an app can differ and are never synchronized. The grants there can have a condition and single spaces. specs/frt_store.md:320 says that every device applies the migration at the same place, "so all get the same rows".

**Fix.** Run the `SELECT` with a user that may read exactly the old tables of this app in this space, without the conditions of the grant. This still protects the tables of other apps.

**Test.** Two devices with different grants for the same app apply the same migration. Their new tables must be equal.

**At HEAD.** Still present (specs/frt_store.md:343).

### F-002 · Low · A `SELECT` with a limit and no complete order passes the check

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_store.md:343`

**Issue.** The check restricts the form, the tables, the condition and the functions. A `LIMIT` without a complete `ORDER BY` is not forbidden. Two devices can then choose different rows, because fdb may read them in a different order.

**Evidence.** The list of conditions in specs/frt_store.md:343 names nothing about limits, order or windows.

**Fix.** Forbid `LIMIT` and window functions in a migration, or demand an order that includes the key.

**Test.** The check refuses a migration with `LIMIT 10` and no order.

**At HEAD.** Still present (specs/frt_store.md:343).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (A migration with the rights of the app gives different rows on each device)
- `sub:docs`: F-002 (A `SELECT` with a limit and no complete order passes the check)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
