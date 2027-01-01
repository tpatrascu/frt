# Audit of `2ec3f3b` · broker b2 phase B: manifest parser and grammar of needs (frt-package)

Commit of 2026-12-26, range `2ec3f3b^..2ec3f3b`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 3 Low

This commit adds the strict parser for `manifest.toml`, the grammar of needs, the conversion into `TableGrant`, the comparison of needs for updates, and the report of what the runtime cannot give yet. The parser and the comparison follow the plan. I found no input that is parsed wrongly and no way to widen rights without a question. The most important finding is F-001: the helper that carries accepted optional items into a new version can return a set that `table_grants` refuses, so a valid update cannot be offered. F-002 is a hole in the tests of the update comparison. Three smaller points follow: wrong line numbers in some errors (F-003), names that nobody can see (F-004), and random tests that mostly stop before the interesting code (F-005). All five are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Optional choices that are carried over can make a valid update impossible to offer | `crates/frt-package/src/manifest.rs:646` |
| F-002 | Medium | No test notices an update that gains `insert` or `delete` without a question | `crates/frt-package/tests/manifest.rs:1292` |
| F-003 | Low | Some errors always name line 1, although the mistake is elsewhere | `crates/frt-package/src/manifest.rs:692` |
| F-004 | Low | App names that nobody can see are accepted | `crates/frt-package/src/manifest.rs:2119` |
| F-005 | Low | About half of the 100,000 random cases end before the code that they should test | `crates/frt-package/tests/manifest.rs:1798` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-package` | `crates/frt-package/src/lib.rs` (10)<br>`crates/frt-package/src/manifest.rs` (2958)<br>`crates/frt-package/src/verify.rs` (9)<br>`crates/frt-package/tests/manifest.rs` (1901) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "6. B — Manifest", as of 2ec3f3b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write the TOML subset ([D3]). Strings use `"` with the escapes `\" \\ \n \t \uXXXX`. Numbers are decimal and not negative. Arrays contain strings and may span lines and end with a comma. Allow standard `[section]`, two-level `[database.<name>]`, and `[[provides]]` / `[[wants]]` / `[[outside]]` table headers. Refuse inline tables | `sub:frt-package` | Met | — | crates/frt-package/src/manifest.rs:1104-1615: headers 1204, strings 1256, arrays 1343, numbers 1432, duplicate tables 1542, duplicate keys 1595 |
| R-02 | (step 2) `[app]`: `name` (1 to 64 printable characters; refuse `/`, control chars, Unicode bidi/format chars and leading/trailing spaces), `publisher` (`ed25519:` and 64 lowercase hex digits), `version` (whole number, at least 1), `runtime` (must be 1), | `sub:frt-package` | Partial | F-004 | crates/frt-package/src/manifest.rs:1864-1900 and 2096-2202. All named characters are refused, but "printable" is not enforced |
| R-03 | (step 2) `[database.<name>]`: `<name>` is 1 to 64 ASCII `[a-z0-9_-]`; exactly one of `defines = "schema.sql"` (at most one defining database per package in B2, requiring `schema.sql` in the package) and `uses = "ed25519:<hex>/<app name>/<db name>"`, then `needs` and `optional`, | `sub:frt-package` | Met | — | crates/frt-package/src/manifest.rs:1706-1730, 1902-1976, 2205-2249. The presence of `schema.sql` is checked in 688-699, called from crates/frt-package/src/verify.rs:78-82 |
| R-04 | (step 2) `[[provides]]`, `[[wants]]` with `interface` and `optional`, `[rights]` with `needs` and `optional` from `3d`, `notifications`, `jit`, `background`, and `[[outside]]` with `server` and `optional`. | `sub:frt-package` | Met | — | crates/frt-package/src/manifest.rs:1978-2086, 2251-2356 |
| R-05 | Parse needs ([D4]): lowercase `read`, `insert` and `update` with a non-empty list of unique column names, `delete` without one, `own queries` alone. Only `read` may have a non-empty `where <expr>`. Within `needs`, each table has at most one `read`, `insert`, `update` and `delete`; any `insert`/`update`/`delete` requires `read` o | `sub:frt-package` | Met | — | Grammar in crates/frt-package/src/manifest.rs:2393-2626, rules between needs in 2636-2958, conversion in 510-643. Optional items can never change an existing `where` (2808). F-001 concerns carrying choices over to a new version, which this requirement does not name |
| R-06 | Define update need comparison: needs **grew** if the new version adds a database, adds a table/column/`delete`/`own queries`, adds a needed right/interface/connector, removes a `where` condition, or changes a `where` condition from `Some(a)` to any `Some(b)` where `a != b`. Needs **narrowed** if nothing grew and at least one dat | `sub:frt-package` | Met | F-002 | crates/frt-package/src/manifest.rs:780-1019. Dropped interfaces, connectors and own queries count as narrowed too, which makes sense. The tests do not cover all cases, see F-002 |
| R-07 | Report what this runtime cannot give yet (interfaces, connectors, 3D, notifications, background, own queries). A needed one stops the installation with a reason. An optional one is shown as not available. | `sub:frt-package` | Met | — | crates/frt-package/src/manifest.rs:709-777 and 462-483. Only `jit` counts as supported, as in the plan |
| R-08 | Exit check: Golden manifests pass, including the spec's example in the syntax of D4. Each refused form (including dotted keys, uppercase hex, `/` or bidi chars in `name`, empty column lists, duplicate verbs, empty `where`, and `where` widening on update) has a test with a readable error that names the line. Seeded random text and random changes of valid manifests (100,000 cases) never panic. | `sub:frt-package` | Partial | F-003, F-005 | The golden manifests and the refusals with line numbers are in crates/frt-package/tests/manifest.rs:87-1163. Some errors name a wrong line, and about half of the 100,000 cases end before the code that they should test |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 2ec3f3b^:plans/broker_b2_plan.md`) | `sub:frt-package` | Met | — | The commit changes only four files in crates/frt-package. The plan is unchanged, and no results document exists yet |

## 4. Canonical findings

### F-001 · Medium · Optional choices that are carried over can make a valid update impossible to offer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-package` / -
- **Location:** `crates/frt-package/src/manifest.rs:646`

**Issue.** `preserve_accepted_optional` keeps each accepted item if the new version has exactly the same item. It does not check whether the remaining items still fit together. If an optional `read` changes and the accepted write that depends on it stays the same, the result is a set that `table_grants` refuses.
- Version 1 needs `read tasks(space, id, title)`. It has the optional items `read tasks(due)` and `update tasks(due)`. The user accepts both.
- Version 2 has the same needs, but the optional read is now `read tasks(due, notes)`.
- `compare_needs` says `Unchanged`, so the update should be installed without a question.
- `preserve_accepted_optional` returns only `update tasks(due)`. `table_grants` then fails, because nobody may read `due`.

The same happens if the `where` of the table changes, because it is part of the optional `read`. It even happens if only the order of the columns changes, such as `read tasks(notes, due)` instead of `read tasks(due, notes)`. `compare_needs` ignores the order of columns, but `DatabaseNeed` compares them as lists.

**Evidence.** `preserve_accepted_optional` (crates/frt-package/src/manifest.rs:646-652) → `table_grants` (510) → "'update' column requires 'read'" (628-638), or "requires accepting 'read'" if no read is left (606-615). The existing test (crates/frt-package/tests/manifest.rs:1279-1284) keeps only reads and never gives the result to `table_grants`.

**Fix.** After filtering, drop the preserved writes whose table or columns can no longer be read from the needs and the preserved reads. Compare columns as sets. Return what was dropped, so that the page can show it.

**Test.** Parse the two versions above and check that `v2.table_grants(&v2.preserve_accepted_optional(&accepted))` is `Ok`. Do the same with reordered columns and with a changed `where`.

**At HEAD.** Still present (crates/frt-package/src/manifest.rs:680). The broker now uses it: crates/frt-broker/src/offer.rs:259 stores the set, and 274 → 326 → crates/frt-broker/src/reconcile.rs:93 fails. So `offer` and `update` return an error before the user can change a choice. `frt build` does not write optional database needs yet (crates/frt-cli/src/build.rs:168), so only manifests from elsewhere are affected.

### F-002 · Medium · No test notices an update that gains `insert` or `delete` without a question

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-package` / R-06, R-08
- **Location:** `crates/frt-package/tests/manifest.rs:1292`

**Issue.** `compare_needs` decides whether an update is installed without asking. Its test never adds an `insert` column or a `delete` to a table that the app already has. No manifest in this test contains `insert` at all, and `delete` is only dropped. If somebody removed the comparison of `insert`, or ignored a new `delete`, every test would still pass. An update could then silently get the right to create or delete rows. The code itself is correct today.

**Evidence.** Version 1 has `read`, `update` and `delete` on `tasks` (crates/frt-package/tests/manifest.rs:1307-1312). The versions that grow change a `where` (1404-1470), add a `read` column (1483), or add a table, own queries, a database, a right, an interface or a connector (1503-1574). The unprotected code is crates/frt-package/src/manifest.rs:929-937 and 947-951.

**Fix.** Add one small case for each kind of growth, each with exactly one change, and compare the whole `added` list.

**Test.** Start from `read t(a, b)`. Add `insert t(a)`, `update t(a)` and `delete t` one at a time. Each must give `Grew` with exactly one entry in `added`.

**At HEAD.** Still present (crates/frt-package/tests/manifest.rs:1327). The broker tests only cover a changed `where` and a new database (crates/frt-broker/tests/b2.rs:124, 299).

### F-003 · Low · Some errors always name line 1, although the mistake is elsewhere

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-package` / R-08
- **Location:** `crates/frt-package/src/manifest.rs:692`

**Issue.** If a package has `defines = "schema.sql"` on line 8 but no such file, the error says `manifest.toml line 1: [database.x] defines "schema.sql", but ... is missing`. Invalid UTF-8 on any line is also reported for line 1. The plan asks for errors that name the line, and the comment of `ManifestError` promises it. The errors of `table_grants` say line 1 too, although they concern a choice of the user and not the file.

**Evidence.** crates/frt-package/src/verify.rs:78-82 → `validate_against_header` (manifest.rs:676-698) → `ManifestError::new(1, ..)` → `Display` (75-79). UTF-8: manifest.rs:1033-1039. Choices: 516, 607, 618, 630. The tests check only the kind and the text there (crates/frt-package/tests/manifest.rs:369-371, 706-711).

**Fix.** Keep the lines of `publisher` and `defines` in the parsed structs. For UTF-8, count the newlines up to `valid_up_to()`. Give errors about choices a type without a line.

**Test.** Check `err.line` for a missing `schema.sql` with `defines` on line 8, and for an invalid byte on line 2.

**At HEAD.** Still present (crates/frt-package/src/manifest.rs:713, 726, 1069).

### F-004 · Low · App names that nobody can see are accepted

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-package` / R-02
- **Location:** `crates/frt-package/src/manifest.rs:2119`

**Issue.** The plan allows only printable characters in `name`. The check refuses `/`, control characters, whitespace, format characters and noncharacters. Some other characters are invisible too and pass. `name = "\u3164"` (Hangul filler) is a valid name that looks empty. `"Tasks\ufe0f"` normally looks like `Tasks` but is another app. Private characters such as `\ue000` pass as well. The harm is small, because the publisher's key is part of the identity.

**Evidence.** `parse_app_section` (1868) → `validate_app_name` (2096-2169). U+3164 is a letter for Unicode. It is not control, not whitespace, not in the list at 2174-2196 and not a noncharacter. `uses` takes the same way (2242).

**Fix.** Also refuse private characters and the invisible characters outside of category Cf: U+034F, U+115F to U+1160, U+17B4 to U+17B5, U+180B to U+180D, U+180F, U+2800, U+3164, U+FE00 to U+FE0F, U+FFA0 and U+E0100 to U+E01EF.

**Test.** Add `\u3164`, `\ufe0f` and `\ue000` to `bad_names` (crates/frt-package/tests/manifest.rs:757).

**At HEAD.** Still present (crates/frt-package/src/manifest.rs:2250). The shell does not remove these characters either (crates/frt-shell/src/chrome.rs:555-577), so such an app has an empty title.

### F-005 · Low · About half of the 100,000 random cases end before the code that they should test

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-package` / R-08
- **Location:** `crates/frt-package/tests/manifest.rs:1798`

**Issue.** The first 50,000 cases are random text.
- 25,000 of them are 0 to 255 random bytes. Almost all are invalid UTF-8, so no code of the parser runs.
- The other 25,000 are random tokens. They need a section header in the first place and then correct lines, so nearly all end with a syntax error in the first line.

Random text therefore practically never reaches the grammar of needs. Only the 50,000 changed manifests do. Their base has no `uses`, so `parse_database_ref` is practically untested too. The loops also never call `table_grants` with optional items or `preserve_accepted_optional`, which is why they could not find (F-001).

**Evidence.** crates/frt-package/tests/manifest.rs:1799-1806 → manifest.rs:1033 → `InvalidUtf8`. crates/frt-package/tests/manifest.rs:1807-1812 → `parse_doc` (manifest.rs:1524). Base manifest: crates/frt-package/tests/manifest.rs:1696-1732. Calls after parsing: 1813-1818 and 1893-1899.

**Fix.** Give random tokens directly to `parse_database_need` and `parse_database_ref`, and put random need strings into an otherwise valid manifest. Add a `uses` section to the base. Call `table_grants` with random choices.

**Test.** Count the cases that reach `build_manifest` and those that parse, and require a minimum for both.

**At HEAD.** Still present (crates/frt-package/tests/manifest.rs:1835-1854).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-package`: F-004 (App names that nobody can see are accepted)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-package`: F-001 (Optional choices that are carried over can make a valid update impossible to offer); F-003 (Some errors always name line 1, although the mistake is elsewhere)
- `dom:testing`: F-002 (No test notices an update that gains `insert` or `delete` without a question); F-005 (About half of the 100,000 random cases end before the code that they should test)

## 6. High-leverage tests to add

- Property: for random pairs of valid manifests and every choice that `table_grants` accepts for the old one, the preserved choice is accepted for the new one.
- Property against a simple model: needs as sets of (database, table, verb, column) plus conditions. `Grew` must appear exactly when the new set has an extra element, or when a condition was removed or changed.
- For every changed manifest that `parse_manifest_bytes` accepts, `extract_manifest_publisher` (crates/frt-package/src/verify.rs:337) must return the same key. Two parsers read this field.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 and F-002 were checked with the code of `d656ee4`:
- F-001: the user had accepted `read tasks(due, notes)` and `update tasks(due)`. The new version had the optional read `tasks(due, notes, votes)`, or only another order, `tasks(notes, due)`. In both cases, `compare_needs` said `Unchanged`, one of the two choices was kept, and `table_grants` refused it, because `update` needs `read` on `due`.
- F-002: in a copy, the comparison of `insert` was switched off, and a new `delete` was ignored. All 13 tests of `crates/frt-package/tests/manifest.rs` still passed. The tests of the broker were not run with this change.

**Not verified:**

- `table_grants` merges columns in quadratic time (crates/frt-package/src/manifest.rs:547-551). By my estimate, a manifest of 64 KiB with about 17,000 columns costs around a second at most. I did not measure it.
