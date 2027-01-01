# Audit of `6576516` · store find out why a large index holds up writes

Commit of 2026-12-25, range `6576516^..6576516`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit documents why creating a large index holds up writes: fdb adds the entries in the order of the rows, and so it writes 42 GB for an index of 0.4 GB. This fits to the code of fdb, and the numbers agree with each other. The specification takes over the longest wait and the written bytes, but not the new duration (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | The specification says about a minute, but the new runs took up to two | `specs/frt_store.md:124` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/store_s1_results.md` (30)<br>`specs/frt_store.md` (2) | R-01 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The cause is documented and the spec numbers follow | `sub:docs` | Partial | F-001 | The cause is at plans/store_s1_results.md:469-494, and `IndexBuild::fill` in fdb adds the entries in this order (`src/db/index_build.rs:213` at `e2eed3d`). 1.36 million pages of 32 KB are 42 to 44 GB. One number in the specification does not follow |

## 4. Canonical findings

### F-001 · Low · The specification says about a minute, but the new runs took up to two

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:124`

**Issue.** The commit rewrites the row "Creating an index" with the longest wait and the 42 GB from the new runs, but it keeps "About a minute". The same six runs took 72 to 121 s. So the row mixes the wait of the new runs with the duration of the old ones, which was 45 to 71 s.

**Evidence.** specs/frt_store.md:124 against plans/store_s1_results.md:482 (new runs) and :311 (old runs).

**Fix.** Write "one to two minutes".

**Test.** None, this is text.

**At HEAD.** The text is still there (specs/frt_store.md:157). fdb sorts the entries now, and later builds took 57 and 61 s (plans/improvements_for_fdb2_results.md:427). So the duration is right again, but the 42 GB and the 5.7 s in the same row are old.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-001 (The specification says about a minute, but the new runs took up to two)

## 6. High-leverage tests to add

- None, the commit changes only text.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The measurements themselves, and the trial with sorted entries. Its code is not in the repository.
