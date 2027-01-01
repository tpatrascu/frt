# Audit of `e2d56e2` · broker b2 phase E: check package SQL and serve revocable multi-app stores

Commit of 2026-12-26, range `e2d56e2^..e2d56e2`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 3 Low

The static check and the store share the code that validates grants, statements and indexes, and the tests compare both case by case. Removing an app closes all its channels before the answer, also one that was added in the same batch.

Revoking has a gap in time: calls of apps and commands of the broker share one thread, and a busy app can keep it from ever reaching the command (F-001). The plan names this risk, but assumes that the delay is limited.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A busy app can delay its own revocation without limit | `crates/frt-broker/src/store_host.rs:639` |
| F-002 | Medium | Installations that each succeed can make `Apps` impossible to answer | `crates/frt-broker/src/store_host.rs:486` |
| F-003 | Low | `Install` can answer `Refused` although the app is installed | `crates/frt-broker/src/store_host.rs:462` |
| F-004 | Low | The 100,000 random files only show that nothing panics | `crates/frt-broker/src/queries_file.rs:269` |
| F-005 | Low | No test of the host for a command that fails | `crates/frt-broker/tests/store_host.rs:295` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:store-side` | `crates/frt-app-schema/Cargo.toml` (11)<br>`crates/frt-app-schema/src/lib.rs` (3)<br>`crates/frt-app-schema/src/sql.rs` (3)<br>`crates/frt-app-schema/src/store.rs` (197)<br>`crates/frt-app-schema/tests/same_as_store.rs` (296)<br>`crates/frt-broker/Cargo.toml` (2)<br>`crates/frt-broker/interfaces/broker.frt` (38)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (43)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/process.rs` (67)<br>`crates/frt-broker/src/queries_file.rs` (272)<br>`crates/frt-broker/src/serve.rs` (51)<br>`crates/frt-broker/src/store_host.rs` (621)<br>`crates/frt-broker/tests/state_and_grants.rs` (54)<br>`crates/frt-broker/tests/store_host.rs` (508)<br>`crates/frt-ipc/src/loop.rs` (193)<br>`crates/frt-store/src/deep.rs` (3)<br>`crates/frt-store/src/grant.rs` (17)<br>`crates/frt-store/src/own.rs` (87)<br>`crates/frt-store/src/schema.rs` (33)<br>`crates/frt-store/src/store.rs` (5) | R-01 to R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (3) | claims and pins |
| `sub:docs` (low risk) | `plans/broker_b2_results.md` (21) | R-11 |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "9. E — The store side", with decisions D4, D6 to D8 and D10.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | `queries.sql`: format, scopes, numbers without gaps, 9 types, limits, `--` inside a literal, 100,000 inputs | `sub:store-side` | Met | F-004 | crates/frt-broker/src/queries_file.rs:37-64, :84-107, :109-194, :246-271. The limits of 1,000 count for the whole file, which is stricter than the plan and documented |
| R-02 | `store_schema` is a library function that can fail, behind an optional feature, without clamping `VARCHAR` | `sub:store-side` | Met | — | crates/frt-app-schema/Cargo.toml, src/store.rs:17-32, :58-94 |
| R-03 | Static check of grant, `where` against the full schema, queries, parameters, DML and indexes | `sub:store-side` | Met | — | crates/frt-app-schema/src/store.rs:99-197, crates/frt-store/src/schema.rs:49-74, own.rs:250-289, app.rs:129-143 |
| R-04 | `same_as_store.rs` compares both with narrowed grants | `sub:store-side` | Met | — | crates/frt-app-schema/tests/same_as_store.rs:207-472 |
| R-05 | `--check` in `Profile::App` with `AppBinary`, one call, files up to 1 MiB, then exit | `sub:store-side` | Met | — | crates/frt-broker/src/store_host.rs:277-292, :337-404, and `spawn_checker` in process.rs |
| R-06 | `ServiceContext::add_channel` works at once, and the control socket sends no handles | `sub:store-side` | Met | — | crates/frt-ipc/src/loop.rs:314-346, crates/frt-broker/src/store_host.rs:317, :600 |
| R-07 | `Open` first and once, `CreateSpace`, `SetRole`, `Apps`, `Install`, `ChangeGrant`, `OpenApp` | `sub:store-side` | Partial | F-002, F-003, F-005 | crates/frt-broker/src/store_host.rs:431-470, :486-499, :574-589 |
| R-08 | `AddApp`, `ChannelClosed`, and `Remove`, which closes everything before it answers | `sub:store-side` | Partial | F-001 | crates/frt-broker/src/store_host.rs:501-526, :590-618. The order is right, but the command can wait without limit |
| R-09 | `Revoked` in answers and as an event since version 2 | `sub:store-side` | Met | — | crates/frt-broker/src/store_host.rs:624, :743, src/serve.rs:324-336, :373-381. An event before the handshake is now kept, which corrects F-007 of `a10b5fc` |
| R-10 | Exit check | `sub:store-side` | Met | F-005 | crates/frt-broker/tests/store_host.rs:237-285, :295-508. No path on which `Install`, `OpenApp` or `Open` fails is tested |
| R-11 | The results describe the phase truthfully | `sub:docs` | Met | F-002 | plans/broker_b2_results.md. The limit of 64 KiB for `Apps` is named, but not what follows from it |

## 4. Canonical findings

### F-001 · Medium · A busy app can delay its own revocation without limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:store-side` / R-08
- **Location:** `crates/frt-broker/src/store_host.rs:639`

**Issue.** One thread serves the control channel and all channels of apps. It answers `Query` and `Submit` before it reads on, and the loop reads a channel until nothing is left. The loop is older. New is that `Remove`, `ChangeGrant` and `ChannelClosed` wait behind it.

**Scenario.** An app sends queries without a pause and reads the answers on another thread. While one query runs, the next ones arrive, so the loop never leaves this channel. `Remove` for this app is not read, the app keeps its access, and all other apps of the store stand still.

**Evidence.** crates/frt-ipc/src/loop.rs:685 `while let Some(entry)` → :714 `on_call` → store_host.rs:785 → :639 `next_batch` waits → `reply_final` takes the call out of `active_inbound` (crates/frt-ipc/src/channel.rs:665), so the limit of open calls (:356) never applies → back to :685. The loop only ends when nothing is left to read or the channel fails.

Rated Medium, because section 14 of the plan names the risk, and the broker of phase F ends a store that has not confirmed after 5 s. Until then, it also means that one app can take the store away from all others.

**Fix.** Handle only a limited number of messages for each channel and round. `epoll` reports the rest again. Serve the control channel first.

**Test.** One app sends slow queries without a pause. `Remove` must be answered within about the time of one query, and a second app must still get answers.

**At HEAD.** Partly fixed. Queries and changes no longer block the thread since S2, and the broker ends a store that does not confirm (crates/frt-broker/src/reconcile.rs:578-593). The loop without a limit is still there (crates/frt-ipc/src/loop.rs:780), so a flood of cheap calls may still delay others.

### F-002 · Medium · Installations that each succeed can make `Apps` impossible to answer

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:store-side` / R-07
- **Location:** `crates/frt-broker/src/store_host.rs:486`

**Issue.** `Apps` puts all grants into one answer of at most 64 KiB, and `Install` and `ChangeGrant` do not look at the sum. The broker needs `Apps` at every start to compare the rights.

**Scenario.** A grant may name 1,000 spaces, which are about 8 KB. After nine such apps, every `Apps` gives `TooLarge`, and the broker can no longer open this database.

**Evidence.** `Call::Apps` → :486 `apps()` → `encode(1)` exceeds the limit of a message → :780 `reply_error(TooLarge)`.

**Fix.** Send the list in parts, or refuse a grant that no longer fits.

**Test.** Install apps with 1,000 spaces each until one is refused. `Apps` must still answer.

**At HEAD.** Fixed for installing by `check_capacity` (crates/frt-broker/src/reconcile.rs:551-576), since phase F.

### F-003 · Low · `Install` can answer `Refused` although the app is installed

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:store-side` / R-07
- **Location:** `crates/frt-broker/src/store_host.rs:462`

**Issue.** `Store::install` takes the app out again only for a wrong query, statement or index. If the disk is full after the grant was saved, while the indexes are noted, the app stays installed with its rights. The answer is `Refused`, `AddApp` is denied, and a second `Install` fails because the app exists. `Store::install` is older, but this commit makes it reachable from the broker.

**Evidence.** crates/frt-store/src/store.rs:188 `own.install` saves → :212 `request_indexes` fails → :190 matches only `Query`, `Statement` and `Index` → store_host.rs:466 `Refused`.

**Fix.** Take the app out after every error, or answer "installed, but not opened".

**Test.** Let `Mutation::RequestIndex` fail once, then compare `installed_apps()` and install again.

**At HEAD.** Still present (crates/frt-store/src/store.rs:263-274). The broker copes with it, because it uses `OpenApp` for apps that are already listed.

### F-004 · Low · The 100,000 random files only show that nothing panics

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:store-side` / R-01
- **Location:** `crates/frt-broker/src/queries_file.rs:269`

**Issue.** The result is thrown away (`let _ = parse(..)`), and hardly any of these files is valid. If a line inside a literal were taken for a directive, this test would not notice.

**Fix.** Create valid files with `--` lines in literals and comments, parse them, and compare with what was meant.

**Test.** As above.

**At HEAD.** Still present (crates/frt-broker/src/queries_file.rs:496). `write` now reads its own output again, which makes such a test easy.

### F-005 · Low · No test of the host for a command that fails

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:store-side` / R-07, R-10
- **Location:** `crates/frt-broker/tests/store_host.rs:295`

**Issue.** Not tested: `Install` with wrong SQL (nothing may stay), `OpenApp` with wrong SQL (the old version must go on), a second `Open`, and a file whose size changes. By reading, all four behave correctly.

**Fix.** Add these cases.

**Test.** As above.

**At HEAD.** No test for the case of `Install` was seen in tests/store_host.rs. The file was not read completely.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001, what is left of it in `frt-ipc`
- `dom:testing`: F-004, F-005
- `sub:frt-store`: F-003
- Nothing to do at HEAD: F-002

## 6. High-leverage tests to add

1. One app sends queries and changes without a pause while the control channel sends `ChangeGrant` and `Remove`. Limit the time until the answer, and check that a second app goes on.
2. Random grants, conditions and queries over random schemas: `check_package` and `Store::install` must agree.
3. Write `queries.sql` with lines that look like directives in every kind of quotes, with CRLF and several databases, and read it again.
4. Random orders of `Open`, `Install`, `ChangeGrant`, `OpenApp`, `AddApp` and `Remove` with a failing write at each `Mutation`, compared with a model. Each `ChannelClosed` arrives exactly once.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- No test was run. The results of `strace` and the 0 refused calls are taken from the document.
- Whether SQL from a package can make the parser panic. With `--serve`, that would end the thread of the loop, and the process would wait for ever (store_host.rs:871). No such SQL was found.
- Time and memory of `--check` for hostile SQL. The checker has no limit of its own.
- Whether fdb can refuse a table that `AppSchema::parse` accepts.
