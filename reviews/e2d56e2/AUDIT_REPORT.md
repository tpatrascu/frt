# Audit of `e2d56e2` · broker b2 phase E: check package SQL and serve revocable multi-app stores

Commit of 2026-12-26, range `e2d56e2^..e2d56e2`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 5 Low

One store serves several apps, checks their packages in a process of its own sharing validation code with the store, and removes an app's channels before answering `Remove`, even one added in the same batch.

Three medium issues stand out: the static check accepts some parameterized queries that the store later refuses because only the check binds parameter types (F-001, still open); calls of apps and commands of the broker share one thread, so a busy app can keep it from reaching `Remove` (F-002, partly fixed); and individually valid installs can make `Apps` exceed the 64 KiB reply limit (F-003, fixed in phase F).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Checker accepts parameter queries that the store then refuses | `crates/frt-app-schema/src/store.rs:188` |
| F-002 | Medium | A busy app can delay its own revocation without limit | `crates/frt-broker/src/store_host.rs:639` |
| F-003 | Medium | Installations that each succeed can make `Apps` impossible to answer | `crates/frt-broker/src/store_host.rs:486` |
| F-004 | Low | Retrying an interrupted `Remove` reports failure although it succeeded | `crates/frt-broker/src/store_host.rs:513` |
| F-005 | Low | `Install` can answer `Refused` although the app is installed | `crates/frt-broker/src/store_host.rs:462` |
| F-006 | Low | `Submit` never answers `Denied`, only text inside `Rejected` | `crates/frt-broker/src/store_host.rs:744` |
| F-007 | Low | The 100,000 random files only show that nothing panics | `crates/frt-broker/src/queries_file.rs:269` |
| F-008 | Low | No test of the host for a command that fails | `crates/frt-broker/tests/store_host.rs:295` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | `crates/frt-app-schema/Cargo.toml` (11)<br>`crates/frt-app-schema/src/lib.rs` (3)<br>`crates/frt-app-schema/src/sql.rs` (3)<br>`crates/frt-app-schema/src/store.rs` (197)<br>`crates/frt-app-schema/tests/same_as_store.rs` (296)<br>`crates/frt-broker/Cargo.toml` (2)<br>`crates/frt-broker/interfaces/broker.frt` (38)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (43)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/process.rs` (67)<br>`crates/frt-broker/src/queries_file.rs` (272)<br>`crates/frt-broker/src/serve.rs` (51)<br>`crates/frt-broker/src/store_host.rs` (621)<br>`crates/frt-broker/tests/state_and_grants.rs` (54)<br>`crates/frt-broker/tests/store_host.rs` (508)<br>`crates/frt-ipc/src/loop.rs` (193)<br>`crates/frt-store/src/deep.rs` (3)<br>`crates/frt-store/src/grant.rs` (17)<br>`crates/frt-store/src/own.rs` (87)<br>`crates/frt-store/src/schema.rs` (33)<br>`crates/frt-store/src/store.rs` (5) | R-01 to R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (21) | R-11 |

## 3. Requirement compliance matrix

Source: `plans/broker_b2_plan.md`, section "9. E — The store side", as of `e2d56e2^`, with decisions D4, D6 to D8 and D10.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `queries.sql`: format, scopes, numbers without gaps, 9 types, limits, `--` inside a literal, 100,000 inputs | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | F-007 | crates/frt-broker/src/queries_file.rs:37-64, :84-107, :109-194, :246-271. The limits of 1,000 count for the whole file, which is stricter than the plan and documented |
| R-02 | `store_schema` is a fallible library function behind an optional `store` feature, keeping default deps clean, without clamping `VARCHAR` | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | crates/frt-app-schema/Cargo.toml, src/store.rs:17-32, :58-94 |
| R-03 | Static check of grant, `where` against the full schema, queries, parameters, DML and indexes | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Partial | F-001 | crates/frt-app-schema/src/store.rs:99-197, crates/frt-store/src/schema.rs:49-74, own.rs:250-289, app.rs:129-143 |
| R-04 | `same_as_store.rs` compares static check and store with narrowed grants | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Partial | F-001 | crates/frt-app-schema/tests/same_as_store.rs:207-472 agrees on its cases, but a class of disagreement is neither tested nor documented |
| R-05 | `frt-store-host --check` in `Profile::App` with `AppBinary`, one call on FD 3, files up to 1 MiB, then exit | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | crates/frt-broker/src/store_host.rs:277-292, :337-404, and `spawn_checker` in process.rs |
| R-06 | `ServiceContext::add_channel` registers synchronously, and `allow_send_handles = false` on the control socket | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | crates/frt-ipc/src/loop.rs:314-346, crates/frt-broker/src/store_host.rs:317, :600 |
| R-07 | `Open` first and once, `CreateSpace`, `SetRole`, `Apps`, `Install`, `ChangeGrant`, `OpenApp` | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Partial | F-003, F-005, F-008 | crates/frt-broker/src/store_host.rs:431-499, :547-589 |
| R-08 | `AddApp`, `ChannelClosed`, and `Remove` closing everything synchronously before answering | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Partial | F-002, F-004 | crates/frt-broker/src/store_host.rs:501-526, :590-618. The order is right, but `Remove` can wait without limit behind an app and fails on retry after an interrupted removal |
| R-09 | `Revoked` in `Query`/`Submit` replies and as an event since version 2 | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | F-006 | crates/frt-broker/src/store_host.rs:622-629, :743-748, src/serve.rs:324-336, :373-381. An event before the handshake is now kept, which corrects F-007 of `a10b5fc` |
| R-10 | Exit check and `strace` profile (0 refused calls) | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | F-008 | crates/frt-broker/tests/store_host.rs:185-508, same_as_store.rs:306-472. No path on which `Install`, `OpenApp` or `Open` fails is tested |
| R-11 | The results document describes this phase truthfully | `sub:docs` | Met | F-001, F-003 | plans/broker_b2_results.md:13. The limit of 64 KiB for `Apps` is named, but not what follows from it |

## 4. Canonical findings

### F-001 · Medium · Checker accepts parameter queries that the store then refuses

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-03, R-04
- **Location:** `crates/frt-app-schema/src/store.rs:188`

**Issue.** The checker binds `$n` with its declared type. The store prepares the same text without types, and fdb then treats a selected `$n` as `VARCHAR`. Example, with a `uint64` parameter:
`WITH p AS (SELECT $1 AS space) SELECT space FROM p UNION ALL SELECT space FROM tasks`
`--check` answers `Ok`. `Install`/`OpenApp` then fails with incompatible types `VARCHAR` and `BIGINT UNSIGNED`. The user has already accepted a package that cannot be installed. `FAIL_LATER` covers only the opposite direction.

**Evidence.**
- Checker: store.rs:188 `LocalQuery::new(&readable, &types, sql)` → fdb `bind_parameterized_definition` sets `ctx.parameters` → `p.space` is `UInt64` → accepted.
- Store: crates/frt-store/src/app.rs:387 `session.fdb.prepare(&query.sql)` → `ctx.parameters` is `None` → fdb `binder/query.rs:2238` `unwrap_or(VarChar)` → `combine_branches` (3037) → `unify_column_types` (1808) returns an error.
- fdb documents the difference in `fdb_query::local`, section "Parameters".

**Fix.** Also bind the query with untyped parameters in the checker, or let the store prepare with the declared types.

**Test.** Add this query to `narrowed_grants_match_installation`.

**At HEAD.** Still present (crates/frt-store/src/app_schema.rs:231, crates/frt-store/src/app.rs:579; the same fdb default at the pinned revision).

### F-002 · Medium · A busy app can delay its own revocation without limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-08
- **Location:** `crates/frt-broker/src/store_host.rs:639`

**Issue.** One thread serves the control channel and all channels of apps. It answers `Query` and `Submit` before it reads on, and the loop reads a channel until nothing is left. The loop is older; new is that `Remove`, `ChangeGrant` and `ChannelClosed` wait behind it.

**Scenario.** An app sends queries without a pause and reads the answers on another thread. While one query runs, the next ones arrive, so the loop never leaves this channel. `Remove` for this app is not read, the app keeps its access, and all other apps of the store stand still.

**Evidence.** crates/frt-ipc/src/loop.rs:685 `while let Some(entry)` → :714 `on_call` → store_host.rs:785 → :639 `next_batch` waits → `reply_final` takes the call out of `active_inbound` (crates/frt-ipc/src/channel.rs:665), so the limit of open calls (:356) never applies → back to :685. The loop only ends when nothing is left to read or the channel fails.

Rated Medium because section 14 of the plan names the risk, and the broker of phase F ends a store that has not confirmed after 5 s. Until then, it also means that one app can take the store away from all others.

**Fix.** Handle only a limited number of messages for each channel and round (`epoll` reports the rest again), and serve the control channel first.

**Test.** One app sends slow queries without a pause. `Remove` must be answered within about the time of one query, and a second app must still get answers.

**At HEAD.** Partly fixed. Queries and changes no longer block the thread since S2, and the broker ends a store that does not confirm (crates/frt-broker/src/reconcile.rs:578-593). The loop without a limit is still there (crates/frt-ipc/src/loop.rs:780), so a flood of cheap calls may still delay others.

### F-003 · Medium · Installations that each succeed can make `Apps` impossible to answer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-07
- **Location:** `crates/frt-broker/src/store_host.rs:486`

**Issue.** `Apps` puts all grants into one unary reply of at most 64 KiB, and `Install` and `ChangeGrant` do not check the total. The broker needs `Apps` at every start to compare rights. About nine apps with 1,000 chosen spaces each (allowed by `MAX_SPACES`, grant.rs:38, ~8 KB each) exceed the limit. `Apps` then always answers `TooLarge`, and the broker can no longer open the database.

**Evidence.** `Call::Apps` → :486 `apps()` → `Reply::Apps` :558 → `encode(1)` exceeds the message limit → :780-782 `reply_error(TooLarge)`.

**Fix.** Send the list in pages, or refuse a grant that no longer fits.

**Test.** Install apps with 1,000 spaces each until one is refused or the sum passes 64 KiB; `Apps` must still answer.

**At HEAD.** Fixed for installing by `check_capacity` (crates/frt-broker/src/reconcile.rs:550-583), since phase F.

### F-004 · Low · Retrying an interrupted `Remove` reports failure although it succeeded

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-08
- **Location:** `crates/frt-broker/src/store_host.rs:513`

**Issue.** `Remove` writes the state `REMOVING`, then `DROP USER` or a later delete fails, so the reply is `Refused`. The second `Remove` first finishes the interrupted removal, finds no grant and returns `NotInstalled`, so it is `Refused` again. The rights are gone, but the caller never gets `Removed`.

**Evidence.** store_host.rs:513 → `Store::remove` → own.rs:678 → `current` (631) → `finish` Removing arm (595-601) returns `(None, None)` → `ok_or(NotInstalled)` (681).

**Fix.** Treat a removal finished by `current` as success.

**Test.** Fail `Mutation::Delete` once, call `remove` twice, and expect the second to succeed.

**At HEAD.** Still present (crates/frt-store/src/own.rs:934-939). The effect is small, because the broker ends the store after a refused `Remove`.

### F-005 · Low · `Install` can answer `Refused` although the app is installed

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-07
- **Location:** `crates/frt-broker/src/store_host.rs:462`

**Issue.** `Store::install` takes the app out again only for a wrong query, statement or index. If the disk is full after the grant was saved, while the indexes are noted, the app stays installed with its rights. The answer is `Refused`, `AddApp` is denied, and a second `Install` fails because the app exists. `Store::install` is older, but this commit makes it reachable from the broker.

**Evidence.** crates/frt-store/src/store.rs:188 `own.install` saves → :212 `request_indexes` fails → :190 matches only `Query`, `Statement` and `Index` → store_host.rs:466 `Refused`.

**Fix.** Take the app out after every error, or answer "installed, but not opened".

**Test.** Let `Mutation::RequestIndex` fail once, then compare `installed_apps()` and install again.

**At HEAD.** Still present (crates/frt-store/src/store.rs:263-274). The broker copes with it, because it uses `OpenApp` for apps that are already listed.

### F-006 · Low · `Submit` never answers `Denied`, only text inside `Rejected`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-09
- **Location:** `crates/frt-broker/src/store_host.rs:744`

**Issue.** `Submit` declares `Denied` (broker.frt:175). Its only use was for `Revoked`, which now has its own reply. A step without the right arrives as `Rejected { reason: "Denied" }`, while `Query` maps the same case to `Denied`. An app that matches on `Denied` never sees it.

**Evidence.** writer.rs:333-335 `Reject::Denied` → `Submitted::Rejected` → store_host.rs:740-742 formats it as text.

**Fix.** Map `Reject::Denied` and `Answer::Denied` to `DatabaseSubmitReply::Denied`, or drop the variant.

**Test.** Submit an insert without the insert right and expect `Denied`.

**At HEAD.** Code gone (the store has its own typed interface).

### F-007 · Low · The 100,000 random files only show that nothing panics

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-01
- **Location:** `crates/frt-broker/src/queries_file.rs:269`

**Issue.** The result is thrown away (`let _ = parse(..)`), and hardly any of these files is valid. If a line inside a literal were taken for a directive, this test would not notice.

**Fix.** Create valid files with `--` lines in literals and comments, parse them, and compare with what was meant.

**Test.** As above.

**At HEAD.** Still present (crates/frt-broker/src/queries_file.rs:496). `write` now reads its own output again, which makes such a test easy.

### F-008 · Low · No test of the host for a command that fails

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-07, R-10
- **Location:** `crates/frt-broker/tests/store_host.rs:295`

**Issue.** Not tested: `Install` with wrong SQL (nothing may stay), `OpenApp` with wrong SQL (the old version must go on), a second `Open`, and a file whose size changes. By reading, all four behave correctly.

**Fix.** Add these cases.

**Test.** As above.

**At HEAD.** No test for the case of `Install` was seen in tests/store_host.rs (the file was not read completely).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-schema+frt-broker+frt-ipc+frt-store`: F-001 (Checker accepts parameter queries that the store then refuses); F-004 (Retrying an interrupted `Remove`); F-005 (`Install` answers `Refused` when installed)
- `dom:concurrency-perf`: F-002, what is left of it in `frt-ipc`
- `dom:testing`: F-007, F-008
- Nothing to do at HEAD: F-003 (fixed by `check_capacity`), F-006 (code gone)

## 6. High-leverage tests to add

1. Differential: generate random grants, conditions and queries with parameters in select lists, CTEs, unions and subqueries. Whenever `check_package` accepts, `Store::install` must too.
2. One app sends queries and changes without a pause while the control channel sends `ChangeGrant` and `Remove`. Limit the time until the answer, and check that a second app goes on.
3. Parser: mutate and join valid multi-database `queries.sql` files with lines that look like directives in every kind of quotes, block comments, CRLF and lone CR, and round-trip them.
4. Host: random orders of `Open`, `Install`, `ChangeGrant`, `OpenApp`, `AddApp` and `Remove` (including packages with two databases) with a failing write at each `Mutation`, compared with a model, checking that all channels close and each `ChannelClosed` arrives once.

## 7. Validation results and unverified areas

This commit was audited by reading: independent reviewers per slice, then verification of findings in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- No test was run. The `strace` results and the 0 refused calls are taken from the document.
- Whether a parameter CTE that is only joined, such as `ON t.space = p.space`, fails at run time in the store. Only the union case was traced.
- How long the service thread blocks during `Install` with many queries that are slow to prepare, and time/memory of `--check` for hostile SQL (the checker has no limit of its own).
- Whether SQL from a package can make the parser panic. With `--serve`, that would end the thread of the loop, and the process would wait for ever (store_host.rs:871). No such SQL was found.
- Whether fdb can refuse a table that `AppSchema::parse` accepts.
