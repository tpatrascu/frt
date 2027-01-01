# Audit of `e2d56e2` · broker b2 phase E: check package SQL and serve revocable multi-app stores

Commit of 2026-12-26, range `e2d56e2^..e2d56e2`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 3 Low

One store serves several apps, checks their packages in a process of its own, and takes rights away at once. The check of a package accepts some queries that the store refuses later, because only the check knows the types of the parameters (F-001). This is still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Checker accepts parameter queries that the store then refuses | `crates/frt-app-schema/src/store.rs:188` |
| F-002 | Low | Apps fails once all grants together exceed 64 KiB | `crates/frt-broker/src/store_host.rs:486` |
| F-003 | Low | Retrying an interrupted Remove reports failure although it succeeded | `crates/frt-broker/src/store_host.rs:513` |
| F-004 | Low | Submit never answers Denied, only text inside Rejected | `crates/frt-broker/src/store_host.rs:744` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | `crates/frt-app-schema/Cargo.toml` (11)<br>`crates/frt-app-schema/src/lib.rs` (3)<br>`crates/frt-app-schema/src/sql.rs` (3)<br>`crates/frt-app-schema/src/store.rs` (197)<br>`crates/frt-app-schema/tests/same_as_store.rs` (296)<br>`crates/frt-broker/Cargo.toml` (2)<br>`crates/frt-broker/interfaces/broker.frt` (38)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (43)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/process.rs` (67)<br>`crates/frt-broker/src/queries_file.rs` (272)<br>`crates/frt-broker/src/serve.rs` (51)<br>`crates/frt-broker/src/store_host.rs` (621)<br>`crates/frt-broker/tests/state_and_grants.rs` (54)<br>`crates/frt-broker/tests/store_host.rs` (508)<br>`crates/frt-ipc/src/loop.rs` (193)<br>`crates/frt-store/src/deep.rs` (3)<br>`crates/frt-store/src/grant.rs` (17)<br>`crates/frt-store/src/own.rs` (87)<br>`crates/frt-store/src/schema.rs` (33)<br>`crates/frt-store/src/store.rs` (5) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15, R-16 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (21) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "9. E — The store side", as of e2d56e2^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`queries.sql`.** Define the format that the build tool will write (A2) and parse it only inside the store/checker sandbox: ```sql -- frt queries 1 -- database tasks -- query 0: uint64 SELECT id, title, done FROM tasks WHERE space = $1 ORDER BY id; -- query 1: SELECT space, id, name FROM lists ORDER BY space, id; -- statement 0 | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | crates/frt-broker/src/queries_file.rs:109-194; 100,000 cases at :246 |
| R-02 | (step 2) Move `store_schema` out of the test into a fallible library function behind an optional `store` feature of `frt-app-schema` (or in `frt-store`), keeping `frt-app-schema`'s default dependencies (`fdb-query`, `sqlparser`) untouched so `frt-app-macros` never pulls in `fdb` or `frt-sync`. Handle all `ColumnType`s and `Value` default | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | crates/frt-app-schema/src/store.rs:17-94; `store` feature is optional in Cargo.toml |
| R-03 | (step 2) Add static checking against a grant in `frt-app-schema`: - validate the grant itself (tables/columns exist, primary key in `read`, `insert`/`update` subset of `read`, no key columns in `update`, non-defaulted columns present in `insert`), and type-check each table's `where` condition against the **full** table schema (so hidden  | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | store.rs:99-197, crates/frt-store/src/schema.rs:49-74, own.rs `validate_grant`/`validate_indexes` |
| R-04 | (step 2) Extend `same_as_store.rs` with narrowed grants: static check and fdb must agree on every case (accounting for the existing `FAIL_LATER` category where `LocalQuery::new` rejects runtime type errors statically). | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Partial | F-001 | tests/same_as_store.rs:306-472 agrees on its cases, but a class of disagreement is neither tested nor documented |
| R-05 | **`frt-store-host --check`.** Runs in **`Profile::App`** with **`MountLayout::AppBinary`** (no database dir, no `frt-sandbox` changes, 54-call allowlist). Handles one synchronous call on FD 3 without spawning `ServiceLoop`: `Check(schema: handle<file>, queries: handle<file>?, db_name: text, grant: StoreGrant) -> Ok \| Refused(rea | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | store_host.rs:277-404, process.rs `spawn_checker` |
| R-06 | (step 4) Add synchronous `ServiceContext::add_channel(&mut self, socket: Socket, mode: ChannelMode) -> ChannelId` in `frt-ipc/src/loop.rs` so `AddApp` registers app sockets immediately in `channels` (preventing a same-tick `AddApp` + `Remove` race from leaving a socket open). Set `allow_send_handles = false` on the store's control socket | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | crates/frt-ipc/src/loop.rs `ServiceContext::add_channel`/`register`; control socket `false` at store_host.rs:317 |
| R-07 | (step 4) `Open(schema: handle<file>, device_key: bytes32)` comes first, then `Store::open` with the converted schema and `Identity { device: device_key, person }`. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | store_host.rs:437-450 |
| R-08 | (step 4) `CreateSpace(space: u64)` and `SetRole(space: u64, role: u8?)` set up local spaces/roles without hardcoded B1 setup. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | store_host.rs:472-484, 547-557 |
| R-09 | (step 4) `Apps() -> [AppGrant]` lists installed apps and their grants, from the new `Store::installed_apps()`. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Partial | F-002 | store_host.rs:486-499 |
| R-10 | (step 4) `Install(app, grant, queries: handle<file>?, db_name)`, `ChangeGrant(app, grant)` and `OpenApp(app, queries: handle<file>?, db_name)`: `OpenApp` stores a new `Arc<App>` as the app's current handle while already-open channels keep their own `Arc<App>` (all sharing `Arc<Shared>` in `frt-store`, so `ChangeGrant` and `Remove` revoke | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | store_host.rs:452-470 |
| R-11 | (step 4) `AddApp(app, grant_id, number, channel) -> Ok \| Denied` attaches `app`'s current `Arc<App>` synchronously via `ServiceContext::add_channel`, and emits `event ChannelClosed(number)` when a channel closes. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | store_host.rs:590-612, 501-508 |
| R-12 | (step 4) `Remove(app) -> Removed(channels: u32)`: stop dispatching calls on `app`'s channels, call `Store::remove`, drop `app`'s `Arc<App>` handles, close every channel of `app` synchronously, then reply. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | F-003 | store_host.rs:510-526; see F-003 for a retry |
| R-13 | (step 4) Add `Revoked` to `Database::Query` and `Database::Submit` replies (mapped from `Answer::Revoked`) while keeping `Broker @2` backwards-compatible with B1's `Broker @1` (`event Revoked(grant: u64) @since 2`). | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | F-004 | store_host.rs:622-629, 743-748 |
| R-14 | Profile the store host and `--check` with `strace -f -c` again. B2 needs no new system call in `Profile::Store` or `Profile::App`. Every test checks 0 refused calls of the store. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | tests/store_host.rs:185-234 |
| R-15 | Exit check: A store opened from a `schema.sql` serves the B1 queries with the same results as the fixed B1 schema. `Check` accepts `where not archived` when `archived` is hidden, accepts one-off `ORDER BY` queries, and refuses a query on a column without a `read` right, an `UPDATE` on a read-only column, a condition that does not type-check and one index too many. `Remove` closes all channels of the app (including one added in the same batch) and leaves other apps working. | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | — | tests/store_host.rs:237-508, same_as_store.rs:306-472 |
| R-16 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show e2d56e2^:plans/broker_b2_plan.md`) | `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` | Met | F-001 | plans/broker_b2_results.md:13 |

## 4. Canonical findings

### F-001 · Medium · Checker accepts parameter queries that the store then refuses

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-03, R-04
- **Location:** `crates/frt-app-schema/src/store.rs:188`

**Issue.** The checker binds `$n` with its declared type. The store prepares the same text without types, and fdb then treats a selected `$n` as `VARCHAR`. Example, with a `uint64` parameter:
`WITH p AS (SELECT $1 AS space) SELECT space FROM p UNION ALL SELECT space FROM tasks`
`--check` answers `Ok`. `Install`/`OpenApp` then fails with incompatible types VARCHAR and BIGINT UNSIGNED. The user has already accepted a package that cannot be installed. `FAIL_LATER` covers only the opposite direction.

**Evidence.** - Checker: store.rs:188 `LocalQuery::new(&readable, &types, sql)` → fdb `bind_parameterized_definition` sets `ctx.parameters` → `p.space` is UInt64 → accepted.
- Store: crates/frt-store/src/app.rs:387 `session.fdb.prepare(&query.sql)` → `ctx.parameters` is None → fdb binder/query.rs:2238 `unwrap_or(VarChar)` → `combine_branches` (3037) → `unify_column_types` (1808) returns an error.
- fdb documents the difference in local.rs, section "Parameters".

**Fix.** Also bind the query with untyped parameters in the checker, or let the store prepare with the declared types.

**Test.** Add this query to `narrowed_grants_match_installation`.

**At HEAD.** Still present (crates/frt-store/src/app_schema.rs:231, crates/frt-store/src/app.rs:579; the same fdb default at the pinned revision)

**Checked.** The documentation of `fdb_query::local` (section "Parameters") describes this difference: in a statement, `$1` is a `VARCHAR` once it has become a column. The checker binds with types (store.rs:188), the store prepares without them (app.rs:387, today app.rs:579).

### F-002 · Low · Apps fails once all grants together exceed 64 KiB

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-09
- **Location:** `crates/frt-broker/src/store_host.rs:486`

**Issue.** Each `Install` fits in a message, but `Apps` returns all grants in one unary reply. About nine apps with 1,000 chosen spaces each (allowed by `MAX_SPACES`, grant.rs:38) exceed the limit. `Apps` then always answers `TooLarge`, and it is the only way for the broker to learn what is installed. The results document states the limit, but nothing in this commit prevents reaching it.

**Evidence.** `apps()` 486 → `Reply::Apps` 558 → `encode(1)` fails → `reply_error(TooLarge)` 780-782.

**Fix.** List in pages, or return only app numbers plus a query per app.

**Test.** Install apps with large space lists until the sum passes 64 KiB, then call `Apps`.

**At HEAD.** The call is unchanged, but the broker refuses such installs beforehand (crates/frt-broker/src/reconcile.rs:550-583)

### F-003 · Low · Retrying an interrupted Remove reports failure although it succeeded

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-12
- **Location:** `crates/frt-broker/src/store_host.rs:513`

**Issue.** `Remove` writes the state REMOVING, then `DROP USER` or a later delete fails, so the reply is `Refused`. The second `Remove` first finishes the interrupted removal, finds no grant and returns `NotInstalled`, so it is `Refused` again. The rights are gone, but the caller never gets `Removed`.

**Evidence.** store_host.rs:513 → `Store::remove` → own.rs:678 → `current` (631) → `finish` Removing arm (595-601) returns `(None, None)` → `ok_or(NotInstalled)` (681).

**Fix.** Treat a removal finished by `current` as success.

**Test.** Fail `Mutation::Delete` once, call `remove` twice, and expect the second to succeed.

**At HEAD.** Still present (crates/frt-store/src/own.rs:934-939). The effect is small, because the broker ends the store after a refused `Remove`.

### F-004 · Low · Submit never answers Denied, only text inside Rejected

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-app-schema+frt-broker+frt-ipc+frt-store` / R-13
- **Location:** `crates/frt-broker/src/store_host.rs:744`

**Issue.** `Submit` declares `Denied` (broker.frt:175). Its only use was for `Revoked`, which now has its own reply. A step without the right arrives as `Rejected { reason: "Denied" }`, while `Query` maps the same case to `Denied`. An app that matches on `Denied` never sees it.

**Evidence.** writer.rs:333-335 `Reject::Denied` → `Submitted::Rejected` → store_host.rs:740-742 formats it as text.

**Fix.** Map `Reject::Denied` and `Answer::Denied` to `DatabaseSubmitReply::Denied`, or drop the variant.

**Test.** Submit an insert without the insert right and expect `Denied`.

**At HEAD.** Code gone (the store has its own typed interface)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-app-schema+frt-broker+frt-ipc+frt-store`: F-001 (Checker accepts parameter queries that the store then refuses); F-003 (Retrying an interrupted Remove reports failure although it succeeded); F-004 (Submit never answers Denied, only text inside Rejected)
- `dom:architecture`: F-002 (Apps fails once all grants together exceed 64 KiB)

## 6. High-leverage tests to add

1. Differential: generate queries with parameters in select lists, CTEs, unions and subqueries. Whenever `check_package` accepts, `Store::install` must too.
2. Parser: mutate and join valid multi-database files (directives inside literals, block comments, lone CR). The current random cases add at most 60 characters after one directive and only check for panics.
3. Host: a package with two databases through `Check` and `Install`, and a `Remove` whose storage step fails once, checking that all channels close.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The strace results and the claim that no new system calls are needed (nothing was run).
- Whether a parameter CTE that is only joined, such as `ON t.space = p.space`, fails at run time in the store. I traced only the union case.
- How long the service thread blocks during `Install` with many queries that are slow to prepare. Each is limited to the query time, but I found no limit on the total.
