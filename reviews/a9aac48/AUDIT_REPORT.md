# Audit of `a9aac48` · store add plan for step S1

Commit of 2026-12-25, range `a9aac48^..a9aac48`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 2 Low

The commit plans step S1 of the store in seven phases and corrects the specification. The plan is complete, measures before it decides, and names the change in fdb that it needs. Some limits do not hold as they are written: the 0.5 s of a batch leave out writing and undoing (F-001), and an older batch can be saved twice (F-002). F-001, F-002, F-003 and F-006 were corrected while building. Still open are the used bytes that only grow (F-004), the log that grows while queries overlap (F-005) and the preview that can wait forever (F-007).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The limit of 0.5 s leaves out writing and undoing | `plans/store_s1_plan.md:204` |
| F-002 | Medium | A batch that is repeated late is saved a second time | `plans/store_s1_plan.md:174` |
| F-003 | Medium | An app can fill the database with new sessions | `plans/store_s1_plan.md:122` |
| F-004 | Medium | An app that only updates rows becomes full at some time | `plans/store_s1_plan.md:175` |
| F-005 | Medium | Queries that overlap all the time let the log grow | `plans/store_s1_plan.md:144` |
| F-006 | Low | Three repeats do not fit an exit check without errors | `plans/store_s1_plan.md:135` |
| F-007 | Low | A preview can wait forever | `plans/store_s1_plan.md:205` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/store_s1_plan.md` (279)<br>`specs/frt_store.md` (9) | R-01, R-02, R-03, R-04 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | an app cannot exceed a limit | `sub:docs` | Partial | F-003, F-004, F-005 | Limits and their tests are planned (plans/store_s1_plan.md:149, :221), and the open one for memory is named (:113) |
| R-02 | repeating is safe | `sub:docs` | Partial | F-002 | plans/store_s1_plan.md:174 |
| R-03 | exit checks can be met | `sub:docs` | Partial | F-001, F-006 | plans/store_s1_plan.md:138, :221, :255 |
| R-04 | fair writer | `sub:docs` | Partial | F-001, F-007 | Apps take turns (plans/store_s1_plan.md:161), but one turn can take seconds |

## 4. Canonical findings

### F-001 · Medium · The limit of 0.5 s leaves out writing and undoing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:docs` / R-03, R-04
- **Location:** `plans/store_s1_plan.md:204`

**Issue.** A batch may use the writer thread for 0.5 s. The plan applies this only to the computing of SQL statements. Changes by key, the check of the rights and the writing have no limit for time. For an SQL step after other steps, the store even writes the earlier steps and always rolls them back. That is the slow undoing that decision D1 wants to avoid. So one app can still hold up everybody for seconds.

**Evidence.** plans/store_s1_plan.md:111 (D4) → :203 (0.5 s only for statements) → :204 (apply earlier steps, then roll back) → :50 (undoing 2,000 rows of 100 KB took 3 to 5 s). The limit of 32 MB for rows comes only in step 6 of the path (:95), after step 4 (:93). The exit checks at :221 and :255 demand 0.5 s. plans/store_s1_results.md:404 at today's state later measured 2.9 s for one batch, of which 2.5 s were writing.

**Fix.** Count the time until the commit, and look at it between portions of rows. Limit the bytes of all rows that a batch touches before anything is written.

**Test.** One app sends batches that change 2,000 rows of 100 KB by key and then run an SQL step. Another app writes meanwhile, and must not wait longer than 0.5 s plus a commit.

**At HEAD.** Fixed in `6e31c9d` (8 MB of rows per batch) and after it (specs/frt_store.md:366, the time counts until the commit).

### F-002 · Medium · A batch that is repeated late is saved a second time

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02
- **Location:** `plans/store_s1_plan.md:174`

**Issue.** The store remembers the last 32 batches of a session. The plan has no rule for an older number, so such a batch counts as new. An app can have 32 waiting batches and one that is running. If the store saves all 33 and the answers get lost, the app sends all of them again. The first one is forgotten and is saved twice. An addition then counts double.

**Evidence.** plans/store_s1_plan.md:174 (keeps the last 32) → :91 (same number as before) → :161 (32 waiting batches per app). plans/store_s1_results.md:131 at today's state confirms the case of 32 waiting batches and one that runs.

**Fix.** Keep more numbers than can be on their way. Refuse every number that is older than the oldest one that is kept.

**Test.** Save 33 batches that add 1, lose all answers, and send them again. The counter must be 33.

**At HEAD.** Fixed in `6cc6b18` (64 numbers, and `Forgotten` for older ones).

### F-003 · Medium · An app can fill the database with new sessions

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01
- **Location:** `plans/store_s1_plan.md:122`

**Issue.** The app chooses the number of its session. The store keeps up to 32 rows per session and never deletes those of old sessions. These rows do not count as used bytes of the app. An app that takes a new session for each batch lets this table grow without an end.

**Evidence.** plans/store_s1_plan.md:122 (`frt_answers` has no column for the app) → :174 (random session number, the last 32 of a session) → :175 (used bytes count rows and changes, not answers).

**Fix.** Add the app to the key, and keep only a fixed number of sessions per app.

**Test.** Send 10,000 batches, each with its own session. The table must stay below a fixed number of rows.

**At HEAD.** Fixed in `6cc6b18` (the last 32 sessions of an app).

### F-004 · Medium · An app that only updates rows becomes full at some time

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-01
- **Location:** `plans/store_s1_plan.md:175`

**Issue.** The used bytes of an app contain every encoded change. Nothing subtracts them when the log is shortened. An app that changes the same rows again and again uses no more space for its rows, but its number only grows. After 1 GiB, it gets `Full`. Deleting rows does not give back the bytes of old changes.

**Evidence.** plans/store_s1_plan.md:175 (rows added, less those removed, plus the encoded change) → :171 (`Rejected(Full)`) → specs/frt_store.md, section 8 (1 GiB). With 50 changes per second of 100 bytes each, this takes two and a half days. A program that saves a draft of 10 KB needs about 100,000 changes.

**Fix.** Subtract the bytes of a change when its log entry is deleted, or count changes with a limit of their own for a period of time.

**Test.** Update one row without end, with a limit of a few megabytes and a log that is shortened. The app must never become full.

**At HEAD.** Still present (crates/frt-store/src/writer.rs:573, :667). The log itself is not shortened before Y4.

### F-005 · Medium · Queries that overlap all the time let the log grow

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:docs` / R-01
- **Location:** `plans/store_s1_plan.md:144`

**Issue.** A query can be open for 30 s, because it holds back checkpoints, `VACUUM` and the removal of indexes. An app may have four at a time. If it always opens the next one before the last one ends, there is never a gap. The store then can never begin a new log or remove an index, and the files grow. The plan waits for a gap and has no answer if none comes.

**Evidence.** plans/store_s1_plan.md:58 (`drop_index` fails while any transaction is open) → :142 (four queries per app) → :144 (30 s, holds back checkpoints) → :213 (try again when no query is open, never hold one up). plans/store_s1_results.md:353 at today's state measured 211 MB after 30 s.

**Fix.** If housekeeping has waited for too long, let new queries wait for a moment, or end the oldest query.

**Test.** One app overlaps queries for ten minutes while another one writes. The log must stay below a fixed size, and a dropped index must disappear.

**At HEAD.** Still present (specs/frt_store.md:391 names it as open).

### F-006 · Low · Three repeats do not fit an exit check without errors

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-03
- **Location:** `plans/store_s1_plan.md:135`

**Issue.** A call is repeated at most three times after a change of rights. The exit check changes the rights 1,000 times during queries of another app and demands that this app never gets an error. Each change affects the statements of all apps. Four changes during one call are enough to break the check.

**Evidence.** plans/store_s1_plan.md:57 and :135 against :138.

**Fix.** After the third time, the next change of rights waits until this call is done.

**Test.** The exit check itself, with changes that follow each other without a pause.

**At HEAD.** Fixed (after three changes, the next one waits, plans/store_s1_results.md:42).

### F-007 · Low · A preview can wait forever

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:docs` / R-04
- **Location:** `plans/store_s1_plan.md:205`

**Issue.** `Preview` runs after all waiting changes of all apps. If one app always has a batch waiting, previews of other apps never get a turn.

**Evidence.** plans/store_s1_plan.md:205 → :161 (up to 32 waiting batches per app, turns are only for changes).

**Fix.** Let a preview take part in the turns after it has waited for a fixed time.

**Test.** One app keeps a batch waiting all the time. The preview of another app must get an answer within a second.

**At HEAD.** Still present (crates/frt-store/src/turns.rs:90, the comment says so).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-004 (An app that only updates rows becomes full at some time)
- `dom:concurrency-perf`: F-005 (Queries that overlap all the time let the log grow); F-007 (A preview can wait forever)

Nothing to do at HEAD: F-001, F-002, F-003, F-006

## 6. High-leverage tests to add

- One hostile app uses long rows, new sessions, overlapping queries and endless updates at the same time. Measure the size of all files and the longest wait of another app (F-001, F-003, F-004, F-005).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- Four queries of one app with 64 MiB each reach the whole memory limit of 256 MiB (plans/store_s1_plan.md:117, :142). fdb moves large sorts to the disk before that, so I could not confirm that another app gets an error.
- The measured times of section 2 were taken on a busy computer, as the plan says, and were not repeated.
