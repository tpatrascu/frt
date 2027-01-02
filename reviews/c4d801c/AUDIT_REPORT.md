# Audit of `c4d801c` · sync spec: merged changes have a count of their own

Commit of 2027-01-01, range `c4d801c^..c4d801c`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit gives merged changes a count of their own, separate from ordered changes. So a merged change no longer looks like a gap while the home is away. This solves the finding as a design, and the text marks it for Y5. Other passages that use the number of an envelope do not say yet which of the two counts they mean (F-001). That is still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The envelope does not say to which of the two counts its number belongs | `specs/frt_sync.md:89` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `specs/frt_design_v1.md` (2), `specs/frt_sync.md` (2) | R-01 to R-02 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-007 of `3719d76` (Medium) is corrected completely, for every way that the finding names: One counter for ordered and merged changes makes false gaps | Met | — | specs/frt_sync.md:89 and specs/frt_design_v1.md:761 separate the two counts, also in `seen` |
| R-02 | The new text fits the code of today and the rest of the specifications, or says clearly that it is not built, and no other passage contradicts it | Partial | F-001 | The text says "(Y5)", but the envelope, `frt_seen` and section 12 still know only one count |

## 4. Canonical findings

### F-001 · Low · The envelope does not say to which of the two counts its number belongs

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `architecture` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:89`

**Issue.** An author can now have an ordered change 5 and a merged change 5. The layout of the envelope has one field `number` and no sign for the count. Section 12 says that two envelopes with the same number show a cheater, who is then blocked. Whoever builds Y5 from this text would block honest authors.

**Evidence.** The layout of `Envelope` is a few lines above specs/frt_sync.md:89. `frt_seen (space, device, number)` is at :195. The rule about two envelopes with the same number is at :434.

**Fix.** Add the count to the envelope, to `frt_seen` and to the rule in section 12, each marked with "(Y5)".

**Test.** For Y5: one author sends an ordered and a merged change with the same number, and nobody blocks it.

**At HEAD.** Still present (specs/frt_sync.md:89, :202, :450).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The envelope does not say to which of the two counts its number belongs)

## 6. High-leverage tests to add

None beyond the regression tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- Nothing further.
