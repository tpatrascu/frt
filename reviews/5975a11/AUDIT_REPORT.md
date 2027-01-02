# Audit of `5975a11` · store and sync spec: an object belongs to a space, and its hash stays inside

Commit of 2027-01-01, range `5975a11^..5975a11`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The commit closes two gaps in the specifications for stored objects. An object now belongs to a space, so knowing a hash is not enough to read a file or to test whether it exists. A request between devices uses a name that only members can compute, and a server never gets the sum of the rows. Both findings are answered, and the text marks the parts that are not built. I found nothing wrong, and nothing is open.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_store.md` (2), `specs/frt_sync.md` (3) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-011 of `3719d76` (Medium) is corrected completely, for every way that the finding names: Whoever knows a hash can read the object, also from another space | Met | — | specs/frt_store.md:447 covers the own row with a foreign hash, the file of another space, and the test whether a file exists |
| R-02 | F-013 of `3719d76` (Medium) is corrected completely, for every way that the finding names: A server for messages sees hashes of contents | Met | — | specs/frt_sync.md:115 and :414 replace the plain hash in `Need`, and keep the sum of the rows away from servers |
| R-03 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Met | — | The new text has the mark "(Y5)" or belongs to S5, and agrees with decisions D2 and D4 in plans/store_s5_plan.md |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- Whether the later server will really get a `Have` without the sum of the rows. crates/frt-server/src has no `Have` yet.
