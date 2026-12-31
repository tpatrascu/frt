# Audit of `2ec3f3b` · broker b2 phase B: manifest parser and grammar of needs (frt-package)

Commit of 2026-12-26, range `2ec3f3b^..2ec3f3b`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 3 Low

The manifest is read by a strict parser of its own with fixed limits, and unknown or repeated entries are refused.

When an app is updated, the optional rights that the user accepted before are kept one by one, without looking at what they depend on. The result can be a set that is refused, so the update cannot be offered (F-001). This is reachable at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Carried-over optional choices can make an update impossible to offer | `crates/frt-package/src/manifest.rs:646` |
| F-002 | Low | Package-level and UTF-8 errors always claim line 1 | `crates/frt-package/src/manifest.rs:692` |
| F-003 | Low | App names made of invisible characters are accepted | `crates/frt-package/src/manifest.rs:2119` |
| F-004 | Low | A quarter of the 100,000 random cases never reach the parser | `crates/frt-package/tests/manifest.rs:1799` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-package` | `crates/frt-package/src/lib.rs` (10)<br>`crates/frt-package/src/manifest.rs` (2958)<br>`crates/frt-package/src/verify.rs` (9)<br>`crates/frt-package/tests/manifest.rs` (1901) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "6. B — Manifest", as of 2ec3f3b^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write the TOML subset ([D3]). Strings use `"` with the escapes `\" \\ \n \t \uXXXX`. Numbers are decimal and not negative. Arrays contain strings and may span lines and end with a comma. Allow standard `[section]`, two-level `[database.<name>]`, and `[[provides]]` / `[[wants]]` / `[[outside]]` table headers. Refuse inline tables | `sub:frt-package` | Met | — | manifest.rs:1104-1615 (headers 1204, strings 1256, arrays 1343, numbers 1432, duplicates 1542-1601) |
| R-02 | (step 2) `[app]`: `name` (1 to 64 printable characters; refuse `/`, control chars, Unicode bidi/format chars and leading/trailing spaces), `publisher` (`ed25519:` and 64 lowercase hex digits), `version` (whole number, at least 1), `runtime` (must be 1), | `sub:frt-package` | Partial | F-003 | manifest.rs:1864-1900, 2096-2169. "Printable" is not fully enforced |
| R-03 | (step 2) `[database.<name>]`: `<name>` is 1 to 64 ASCII `[a-z0-9_-]`; exactly one of `defines = "schema.sql"` (at most one defining database per package in B2, requiring `schema.sql` in the package) and `uses = "ed25519:<hex>/<app name>/<db name>"`, then `needs` and `optional`, | `sub:frt-package` | Met | — | manifest.rs:1902-1976, 1706-1730, 2205-2249. `schema.sql` presence is checked at 688-699 through verify.rs:78-82 |
| R-04 | (step 2) `[[provides]]`, `[[wants]]` with `interface` and `optional`, `[rights]` with `needs` and `optional` from `3d`, `notifications`, `jit`, `background`, and `[[outside]]` with `server` and `optional`. | `sub:frt-package` | Met | — | manifest.rs:1978-2086 |
| R-05 | Parse needs ([D4]): lowercase `read`, `insert` and `update` with a non-empty list of unique column names, `delete` without one, `own queries` alone. Only `read` may have a non-empty `where <expr>`. Within `needs`, each table has at most one `read`, `insert`, `update` and `delete`; any `insert`/`update`/`delete` requires `read` o | `sub:frt-package` | Partial | F-001 | Grammar 2393-2626 and validation 2636-2958 are correct. The `TableGrant` conversion 510-643 is correct, but it refuses the output of its own helper for carrying choices over |
| R-06 | Define update need comparison: needs **grew** if the new version adds a database, adds a table/column/`delete`/`own queries`, adds a needed right/interface/connector, removes a `where` condition, or changes a `where` condition from `Some(a)` to any `Some(b)` where `a != b`. Needs **narrowed** if nothing grew and at least one dat | `sub:frt-package` | Met | — | manifest.rs:780-1019. Dropped own queries, interfaces and connectors also count as narrowed, which is sensible |
| R-07 | Report what this runtime cannot give yet (interfaces, connectors, 3D, notifications, background, own queries). A needed one stops the installation with a reason. An optional one is shown as not available. | `sub:frt-package` | Met | — | manifest.rs:709-777, 469-482 |
| R-08 | Exit check: Golden manifests pass, including the spec's example in the syntax of D4. Each refused form (including dotted keys, uppercase hex, `/` or bidi chars in `name`, empty column lists, duplicate verbs, empty `where`, and `where` widening on update) has a test with a readable error that names the line. Seeded random text and random changes of valid manifests (100,000 cases) never panic. | `sub:frt-package` | Partial | F-002, F-004 | Golden and refusal tests exist (tests:87-1163, 1292-1638). Three error kinds do not name the real line, and part of the 100,000 cases never reaches the parser |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 2ec3f3b^:plans/broker_b2_plan.md`) | `sub:frt-package` | Met | — | The commit changes only 4 files in `crates/frt-package`. It touches no plan or spec, and `broker_b2_results.md` does not exist yet |

## 4. Canonical findings

### F-001 · Medium · Carried-over optional choices can make an update impossible to offer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-package` / R-05
- **Location:** `crates/frt-package/src/manifest.rs:646`

**Issue.** `preserve_accepted_optional` keeps each old choice by exact equality and ignores dependencies between items. If an optional `read` changes but the accepted write that depends on it does not, the result is a set that `table_grants` refuses.
- v1: needs `read tasks(space, id, title)`, optional `read tasks(due)` and `update tasks(due)`. The user accepts both.
- v2: same needs, but the optional read becomes `read tasks(due, notes)`.
- `compare_needs` says `Unchanged`, so the update should install without a question. Preserving yields only `[update tasks(due)]`, and `table_grants` returns an error.
- The same happens when the `where` of a table changes, or when a needed `read` moves to optional while an accepted optional write stays.

**Evidence.** preserve_accepted_optional (manifest.rs:646-652) → table_grants (510) → `update` column not in `read` (628-638), or write without any read (606-615) → Err

**Fix.** After filtering, drop preserved writes whose table or columns are no longer readable from needs plus the preserved reads. Return the dropped items so the page can show them.

**Test.** Parse the v1/v2 pair above and assert `v2.table_grants(&v2.preserve_accepted_optional(&v1_accepted)).is_ok()`.

**At HEAD.** Still present (crates/frt-package/src/manifest.rs:680), and now reachable. crates/frt-broker/src/offer.rs:259 stores the preserved set. offer.rs:274 → 326 → crates/frt-broker/src/reconcile.rs:93 then fails, so the whole offer fails before the user could correct the choices.

### F-002 · Low · Package-level and UTF-8 errors always claim line 1

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-package` / R-08
- **Location:** `crates/frt-package/src/manifest.rs:692`

**Issue.** A manifest with `defines = "schema.sql"` on line 8, in a package without that file, gives `manifest.toml line 1: [database.x] defines "schema.sql", but ... is missing`. Invalid UTF-8 on line 2 also reports line 1. The exit check asks for errors that name the line, and the type's doc comment (57) promises a line. The `table_grants` errors (517, 608, 619, 631) also say line 1, although they concern the user's choice and not the file.

**Evidence.** verify.rs:78-82 → validate_against_header (676-698) → ManifestError::new(1, ..) → Display (75-79). Parsing discards the section line at 1969-1975.

**Fix.** Keep the line of `publisher` and `defines` in the parsed structs. For UTF-8, count newlines up to `valid_up_to()`. Give choice errors a type without a line.

**Test.** Assert `err.line` in the missing-schema case (tests:369-371 checks only kind and text) and in the UTF-8 case (tests:706-711 checks only the kind).

**At HEAD.** Still present (crates/frt-package/src/manifest.rs:713, 726, 1069)

### F-003 · Low · App names made of invisible characters are accepted

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-package` / R-02
- **Location:** `crates/frt-package/src/manifest.rs:2119`

**Issue.** The loop refuses only `/`, control characters, whitespace, format characters and noncharacters. `name = "\u3164"` (Hangul filler, renders blank) passes, as do private-use characters such as `\ue000`. `"Tasks\ufe0f"` also passes and normally looks the same as "Tasks" while being a different app identity. The plan asks for printable characters. The publisher key is a separate part of the identity, which limits the harm.

**Evidence.** parse_app_section (1868) → validate_app_name (2096-2169): U+3164 is not control, not `is_whitespace`, not in 2174-2196, not a noncharacter → Ok. `uses` takes the same path at 2242.

**Fix.** Also refuse private-use characters and the default-ignorable characters outside category Cf (U+034F, U+115F-1160, U+17B4-17B5, U+180B-180D, U+180F, U+3164, U+FE00-FE0F, U+FFA0, U+E0100-E01EF).

**Test.** Add `\u3164`, `\ufe0f` and `\ue000` to `bad_names` (tests:757).

**At HEAD.** Still present (crates/frt-package/src/manifest.rs:2250)

### F-004 · Low · A quarter of the 100,000 random cases never reach the parser

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-package` / R-08
- **Location:** `crates/frt-package/tests/manifest.rs:1799`

**Issue.** 25,000 cases are 0 to 255 uniformly random bytes. Almost all are invalid UTF-8, so `parse_manifest_bytes` returns at manifest.rs:1033 before any TOML code runs. The comment at tests:1823 promises "all downstream operations", but the loops never call `table_grants` with optional items or `preserve_accepted_optional`. That is why A was not found.

**Evidence.** Tests:1799-1806 → manifest.rs:1022-1039 → InvalidUtf8

**Fix.** Generate random `char` text instead of random bytes. For manifests that parse, call `table_grants` with all optional items and with preserved subsets.

**Test.** Count the inputs that get past UTF-8 decoding and assert a minimum.

**At HEAD.** Still present (crates/frt-package/tests/manifest.rs:1835-1843)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-package`: F-003 (App names made of invisible characters are accepted)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-package`: F-001 (Carried-over optional choices can make an update impossible to offer); F-002 (Package-level and UTF-8 errors always claim line 1)
- `dom:testing`: F-004 (A quarter of the 100,000 random cases never reach the parser)

## 6. High-leverage tests to add

1. Property: for random pairs of valid manifests and any v1 choice that `table_grants` accepts, the choices preserved for v2 are accepted by v2's `table_grants`.
2. Property against a simple model: random old and new needs as sets of (database, table, verb, column) plus conditions. `Grew` exactly when the new set has an extra element or a condition was removed or changed.
3. Differential: for every mutated manifest that `parse_manifest_bytes` accepts, `extract_manifest_publisher` (verify.rs:337) returns the same key. Two hand-written scanners now read the same field.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - `where` text may contain bidi characters inside a string literal: `parse_database_need` (manifest.rs:2401) refuses only control characters. At HEAD the shell passes this text through `clean_text` (crates/frt-shell/src/prompt.rs:729), whose body I did not read. Not reported as a finding.
- Column merging in `table_grants` is quadratic (manifest.rs:547-551). By estimate, a 64 KiB manifest with about 16,000 columns costs well under a second per call. Not measured.
- No test was run; all results come from reading the code.
