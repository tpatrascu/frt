# Audit of `fa3fb66` · sandbox implement phase E: Store sandbox profile verified with real frt-store

Commit of 2026-12-26, range `fa3fb66^..fa3fb66`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 3 Low

The real store runs in its sandbox, and every allowed call has a stated reason. No network, `ioctl`, `ptrace` or `io_uring` call is allowed.

The list comes from one clean run and misses a call that fdb makes if a database file has another mode (F-001). The test for a second database never tries to read it (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A database file with another mode stops checkpoints | `crates/frt-sandbox/src/profiles.rs:791` |
| F-002 | Medium | The test never tries to read the other database | `crates/frt-broker/tests/store_sandbox.rs:219` |
| F-003 | Low | The self-test counts rows but not their content | `crates/frt-broker/src/store_host.rs:262` |
| F-004 | Low | Refused calls after 15 quiet seconds are not counted | `crates/frt-broker/tests/store_sandbox.rs:108` |
| F-005 | Low | The limit of D5 also applies to the store, but nothing says so | `crates/frt-broker/tests/store_sandbox.rs:10` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+glue+frt-escape+frt-sandbox` | `crates/frt-broker/Cargo.toml` (14)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (29)<br>`crates/frt-broker/src/lib.rs` (5)<br>`crates/frt-broker/src/store_host.rs` (351)<br>`crates/frt-broker/tests/store_sandbox.rs` (268)<br>`Cargo.toml` (1)<br>`crates/frt-escape/src/attacks.rs` (2)<br>`crates/frt-sandbox/src/bpf.rs` (62)<br>`crates/frt-sandbox/src/profiles.rs` (71) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (10) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "9. E — Store sandbox profile with real `frt-store`", as of fa3fb66^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Build a small test/host binary (`store_host`) that opens a real `frt-store::Store` at `/db` with `sync_on_commit = true`, creates a space, installs an app with a grant, runs queries, commits change batches (by key and by SQL), triggers an index build, `VACUUM` and checkpoint, and closes cleanly. | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Met | F-003 | store_host.rs:137-308; `Store::open` sets `sync_on_commit = true` (frt-store store.rs:84-91) |
| R-02 | Profile `store_host` under `strace -f -c` to obtain the **exact** minimal syscall delta beyond `Profile::App`, document each added syscall with its reason in `profiles.rs`, and lock down `Profile::Store` (still no `socket`, no `connect`, no `io_uring`, no `ioctl`, no `ptrace`, no network namespace access, Landlock read-write onl | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Partial | F-001 | profiles.rs `STORE_EXTRA_ENTRIES`; each call has a reason, but the list comes from one clean run and misses a call fdb can make |
| R-03 | Run `store_host` inside the full Store sandbox (`systemd` scope + `bwrap` + `frt-launch --profile store`), and run a store-mode `frt-escape` verifying the store cannot reach the network, cannot create sockets, cannot read `/home` or a second database directory `/db2`, and cannot execute other programs. | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Partial | F-002 | store_sandbox.rs:209-268; reading a file in `/db2` is never tried |
| R-04 | Exit check: Real `frt-store` operations (open, install, query, submit by key and SQL, index build, checkpoint, `VACUUM`, reopen after restart) all succeed inside the Store sandbox with 0 refused syscalls. Store-mode `frt-escape` confirms zero network access, zero socket creation and zero access outside `/db`. | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Partial | F-001, F-004 | store_sandbox.rs:146-206; zero refused calls is asserted for a fresh database only |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show fa3fb66^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-broker+glue+frt-escape+frt-sandbox` | n/a | — | The commit changes no plan, spec or results file |

## 4. Canonical findings

### F-001 · Medium · A database file with another mode stops checkpoints

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-02, R-04
- **Location:** `crates/frt-sandbox/src/profiles.rs:791`

**Issue.** Fdb copies the mode of `wal.log` to its replacement at a checkpoint. If `wal.log` is not 0600 (the owner ran `chmod 640`, or an older fdb created it), that needs `fchmod`, which the Store filter refuses. Each checkpoint that replaces the log then fails, and the log keeps growing. The self-test creates its files as 0600, so it never sees this.
Trace (fdb c29dba3): db/checkpoint.rs `checkpoint` → wal/manager.rs:951 `keep_mode` → fdb-query/src/private_fs.rs:76-77 `set_permissions` → `fchmod` → USER_NOTIF, EPERM → error → frt-store housekeeping.rs:507 → only `last_error` is set (493).

**Fix.** Allow `fchmod` for Store with this reason, or refuse such a database at open with a clear message.

**Test.** Self-test, `chmod 640 wal.log`, reopen, write, expect a checkpoint and 0 refused calls.

**At HEAD.** Still present (`fchmod` not in the Store list; fdb 6b7bcbc wal/manager.rs:998)

**Checked.** `keep_mode` in the pinned fdb calls `set_permissions` only if the modes differ, and `src/wal/manager.rs:951` calls it for every replaced log. In `profiles.rs`, `fchmod` appears only in the table of names, not among the allowed calls.

### F-002 · Medium · The test never tries to read the other database

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-03
- **Location:** `crates/frt-broker/tests/store_sandbox.rs:219`

**Issue.** The harness writes `/db2/secret.db`, but the attack only opens the directory and tries to create `/db2/probe`. If Landlock wrongly granted `FS_READ_FILE` outside `/db`, the directory open would still fail (`READ_DIR`) and creation would fail on the read-only bind. The test would pass while the other database is readable.

**Evidence.** store_sandbox.rs:234 mounts `/db2` → attacks.rs:287-305, no read of `secret.db`.

All places: crates/frt-broker/tests/store_sandbox.rs:219, 247-248

**Fix.** Open `/db2/secret.db` read-only and require EACCES.

**Test.** The same.

**At HEAD.** Still present (store_sandbox.rs:219; attacks.rs:1446-1455 has the same pattern for the server)

### F-003 · Low · The self-test counts rows but not their content

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-01
- **Location:** `crates/frt-broker/src/store_host.rs:262`

**Issue.** The comment promises "50 total tasks, 5 done", but only the 50 rows are counted; registered query 1 never runs. An SQL batch that commits and changes nothing passes. The reopen check also only counts rows, so lost updates are not noticed.

**Evidence.** All places: crates/frt-broker/src/store_host.rs:262-266, 325-330

**Fix.** Check the value of query 1 (5) and one updated title, before and after reopen.

**At HEAD.** Still present; the comment now says only "50 total tasks" (store_host.rs:1293, 1400)

### F-004 · Low · Refused calls after 15 quiet seconds are not counted

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-04
- **Location:** `crates/frt-broker/tests/store_sandbox.rs:108`

**Issue.** The listener thread stops after 15 s without a notification. A good run sends none, so on a slow disk it stops while the store still works (housekeeping alone may take 15 s, store_host.rs:269). Later refused calls are not counted, and `total() == 0` passes.

**Evidence.** All places: crates/frt-broker/tests/store_sandbox.rs:108-113

**Fix.** Loop until POLLHUP, with one overall deadline that fails the test.

**At HEAD.** Still present (store_sandbox.rs:108)

### F-005 · Low · The limit of D5 also applies to the store, but nothing says so

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-03
- **Location:** `crates/frt-broker/tests/store_sandbox.rs:10`

**Issue.** The header claims "intact MDWE", but only anonymous memory is tested. The Store may call `memfd_create` itself, and the filter rejects only W+X in `mmap`. So the limit that D5 records for apps applies to the Store without any help from a service. This is not recorded or tested for the Store.

**Evidence.** profiles.rs `memfd_create` Allow → bpf.rs `lbl_mmap` rejects only WRITE and EXEC together; plan line 55 says MDWE and Landlock do not block it.

All places: crates/frt-broker/tests/store_sandbox.rs:10-12

**Fix.** Extend D5 to the Store and correct the header.

**At HEAD.** Not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+glue+frt-escape+frt-sandbox`: F-001 (A database file with another mode stops checkpoints)
- `dom:testing`: F-002 (The test never tries to read the other database); F-003 (The self-test counts rows but not their content); F-004 (Refused calls after 15 quiet seconds are not counted)
- `dom:security`: F-005 (The limit of D5 also applies to the store, but nothing says so)

## 6. High-leverage tests to add

1. Kill the store during commits, then reopen in the sandbox: recovery with 0 refused calls and all acknowledged rows. Today only a clean close is tested.
2. Store run with files of other modes, leftover temporary files and a query that spills to `tmp_spill`; 0 refused calls.
3. Compare the refused calls of fdb's own file tests under the Store filter with the allowlist after each fdb update.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - That the list matches real strace output: no log is in the commit.
- F-001 was traced in source only. Whether installed databases have a `wal.log` with another mode is unknown.
- `b22a105` F-008 (old sibling binaries) also applies to store_sandbox.rs:34-45.
