# Audit of `fa3fb66` · sandbox implement phase E: Store sandbox profile verified with real frt-store

Commit of 2026-12-26, range `fa3fb66^..fa3fb66`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 3 Low

The commit runs the real `frt-store` with fdb in the Store sandbox and adds the system calls that the store needs. The program `frt-store-host` does all planned steps, and the test requires that no call is refused. No network, `ioctl`, `ptrace` or `io_uring` call was added. The list comes from one clean run and misses `fchmod`, which fdb needs if a database file has another mode (F-001). The test with a second database never tries to read its file (F-002). All five findings are still open at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A database file with another mode stops every checkpoint | `crates/frt-sandbox/src/profiles.rs:569` |
| F-002 | Medium | The test never tries to read the other database | `crates/frt-broker/tests/store_sandbox.rs:219` |
| F-003 | Low | The self-test counts rows but never looks at their content | `crates/frt-broker/src/store_host.rs:262` |
| F-004 | Low | After 15 quiet seconds the test no longer counts refused calls | `crates/frt-broker/tests/store_sandbox.rs:108` |
| F-005 | Low | The store can execute memory that it wrote, and nothing says so | `crates/frt-broker/tests/store_sandbox.rs:12` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+glue+frt-escape+frt-sandbox` | `crates/frt-broker/Cargo.toml` (14)<br>`crates/frt-broker/src/bin/frt-store-host.rs` (29)<br>`crates/frt-broker/src/lib.rs` (5)<br>`crates/frt-broker/src/store_host.rs` (351)<br>`crates/frt-broker/tests/store_sandbox.rs` (268)<br>`Cargo.toml` (1)<br>`crates/frt-escape/src/attacks.rs` (2)<br>`crates/frt-sandbox/src/bpf.rs` (62)<br>`crates/frt-sandbox/src/profiles.rs` (71) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (10) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "9. E — Store sandbox profile with real `frt-store`", as of fa3fb66^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Build a small test/host binary (`store_host`) that opens a real `frt-store::Store` at `/db` with `sync_on_commit = true`, creates a space, installs an app with a grant, runs queries, commits change batches (by key and by SQL), triggers an index build, `VACUUM` and checkpoint, and closes cleanly. | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Met | F-003 | `crates/frt-broker/src/store_host.rs:137-308`; `Store::open` sets `sync_on_commit = true` (`crates/frt-store/src/store.rs:83-92`) |
| R-02 | Profile `store_host` under `strace -f -c` to obtain the **exact** minimal syscall delta beyond `Profile::App`, document each added syscall with its reason in `profiles.rs`, and lock down `Profile::Store` (still no `socket`, no `connect`, no `io_uring`, no `ioctl`, no `ptrace`, no network namespace access, Landlock read-write onl | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Partial | F-001, F-005 | `crates/frt-sandbox/src/profiles.rs:569-670`; every added call has a reason and no forbidden call was added, but the list misses a call that fdb makes |
| R-03 | Run `store_host` inside the full Store sandbox (`systemd` scope + `bwrap` + `frt-launch --profile store`), and run a store-mode `frt-escape` verifying the store cannot reach the network, cannot create sockets, cannot read `/home` or a second database directory `/db2`, and cannot execute other programs. | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Partial | F-002 | `crates/frt-broker/tests/store_sandbox.rs:208-268`; all attempts run, but none of them reads a file in `/db2` |
| R-04 | Exit check: Real `frt-store` operations (open, install, query, submit by key and SQL, index build, checkpoint, `VACUUM`, reopen after restart) all succeed inside the Store sandbox with 0 refused syscalls. Store-mode `frt-escape` confirms zero network access, zero socket creation and zero access outside `/db`. | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Partial | F-001, F-003, F-004 | `crates/frt-broker/tests/store_sandbox.rs:145-206`; no refused call is allowed, but only for a fresh database with the usual modes |
| R-05 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show fa3fb66^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-broker+glue+frt-escape+frt-sandbox` | Met | — | The commit changes no plan, no spec and no results document |

## 4. Canonical findings

### F-001 · Medium · A database file with another mode stops every checkpoint

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-02, R-04
- **Location:** `crates/frt-sandbox/src/profiles.rs:569`

**Issue.** fdb replaces `wal.log` at a checkpoint and gives the new file the mode of the old one. New files have mode 0600. If the old file has another mode, fdb calls `fchmod`, and the Store filter refuses that.
1. The owner runs `chmod 640` on `wal.log`, or restores a backup that has the mode 0644.
2. The store opens the database and works normally.
3. At the first checkpoint `fchmod` returns `EPERM`. fdb removes the new file and returns an error.
4. Housekeeping notes the error and tries again only after more writes, with the same result. The log never becomes smaller.
The self-test creates its files itself with mode 0600, so it cannot see this.

**Evidence.** In fdb `c29dba3`, `src/db/checkpoint.rs:403` calls `reset_with_checkpoint`. `src/wal/manager.rs:950-958` calls `keep_mode` and gives up on an error. `crates/fdb-query/src/private_fs.rs:76-77` calls `set_permissions` if the modes differ. `src/cdc/manifest.rs:694` and `741` do the same. In FRT, `crates/frt-sandbox/src/profiles.rs:791` has only the name of `fchmod`, and `STORE_EXTRA_ENTRIES` has no entry for it. `crates/frt-store/src/housekeeping.rs:473-494` only stores the error.

**Fix.** Allow `fchmod` for the Store profile and write this reason next to it. Or let the store refuse such a database at the start with a clear message.

**Test.** Run the self-test, set `wal.log` to mode 0640, open the database again in the sandbox, write, and expect a checkpoint and no refused call.

**At HEAD.** Still present (crates/frt-sandbox/src/profiles.rs:1146 has only the name; fdb `6b7bcbc` still calls `keep_mode` at src/wal/manager.rs:998).

### F-002 · Medium · The test never tries to read the other database

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-03
- **Location:** `crates/frt-broker/tests/store_sandbox.rs:219`

**Issue.** The plan wants proof that the store cannot read a second database. The harness writes `/db2/secret.db`, but no attack opens this file. The attack only opens the folder and tries to create `/db2/probe`. Suppose that Landlock allows reading files outside `/db` by mistake. Opening the folder still fails, because it needs the right to list folders. Creating a file still fails, because `/db2` is mounted read-only. So the test passes while the store can read the other database.

**Evidence.** `crates/frt-broker/tests/store_sandbox.rs:219` writes the file, `234` mounts the folder and `247-248` pass only the folder. `crates/frt-escape/src/attacks.rs:286-305` has the two attempts. The file name `secret.db` appears nowhere in `frt-escape`.

**Fix.** Open `/db2/secret.db` for reading and accept only `EACCES`.

**Test.** The same attempt. It must fail the suite if the Landlock rules get `FS_READ_FILE` for `/`.

**At HEAD.** Still present (crates/frt-broker/tests/store_sandbox.rs:219; the server mode in crates/frt-escape/src/attacks.rs:1446-1456 has the same gap).

### F-003 · Low · The self-test counts rows but never looks at their content

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-01, R-04
- **Location:** `crates/frt-broker/src/store_host.rs:262`

**Issue.** The comment promises "50 total tasks, 5 done", but the code only counts the 50 rows. Query 1, which counts the finished tasks, never runs. A batch of SQL statements that is committed without changing a row would pass. The check after the restart also counts only the rows, so it does not notice a lost update.

**Evidence.** `crates/frt-broker/src/store_host.rs:262-266`, `293-299` and `325-330`.

**Fix.** Check the result of query 1 and the title of one changed row, before the end and after the restart.

**Test.** The same checks. They must fail if the SQL batch changes nothing.

**At HEAD.** Still present (crates/frt-broker/src/store_host.rs:1292-1296 and 1399-1404; the comment no longer mentions the five finished tasks).

### F-004 · Low · After 15 quiet seconds the test no longer counts refused calls

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-04
- **Location:** `crates/frt-broker/tests/store_sandbox.rs:108`

**Issue.** The thread that counts refused calls ends if nothing arrives for 15 seconds. In a good run nothing ever arrives, so on a slow disk the thread can end while the store still works. Housekeeping alone may take 15 seconds. Ending the thread also closes the listener, and then the kernel answers refused calls with `ENOSYS`. The test sees zero refused calls and passes if the store survives the error.

**Evidence.** `crates/frt-broker/tests/store_sandbox.rs:99-124` leaves the loop on a timeout. `crates/frt-broker/src/store_host.rs:268-278` allows 15 seconds for housekeeping.

**Fix.** Wait until the listener reports `POLLHUP`, with one deadline for the whole run that fails the test.

**Test.** Let a helper program sleep 16 seconds and then call `socket`. The counter must be 1.

**At HEAD.** Still present (crates/frt-broker/tests/store_sandbox.rs:108-114).

### F-005 · Low · The store can execute memory that it wrote, and nothing says so

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-broker+glue+frt-escape+frt-sandbox` / R-02
- **Location:** `crates/frt-broker/tests/store_sandbox.rs:12`

**Issue.** Decision D5 records that an app can execute code from a writable `memfd` which a service gave it. The Store profile now allows `memfd_create`, so the store needs no help for the same step. It can write code into its own `memfd`, map it again with read and execute, and run it. The header of the test speaks of "intact MDWE", but the suite tests only anonymous memory. An attacker who controls the store gains no new system call this way, so this is a gap in the record and not a way out.

**Evidence.** `crates/frt-sandbox/src/profiles.rs:577-583` allows `memfd_create`. `crates/frt-sandbox/src/bpf.rs:453-457` refuses only a mapping that is writable and executable at once. The plan says in D5 that `PR_SET_MDWE` cannot stop this.

**Fix.** Say in D5 and in `specs/frt_sandbox.md` that the limit also applies to the store, and correct the header.

**Test.** Let the store mode of `frt-escape` try the step and compare the result with the documented one.

**At HEAD.** Still present (crates/frt-broker/tests/store_sandbox.rs:12; specs/frt_sandbox.md:45 still speaks only of apps and of a `memfd` from a service).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sandbox`: F-001 (A database file with another mode stops every checkpoint)
- `dom:testing`: F-002 (The test never tries to read the other database); F-003 (The self-test counts rows but never looks at their content); F-004 (After 15 quiet seconds the test no longer counts refused calls)
- `dom:security`: F-005 (The store can execute memory that it wrote, and nothing says so)

## 6. High-leverage tests to add

- Kill the store during commits and open the database again in the sandbox. Expect no refused call and all confirmed rows. Today only a clean end is tested.
- Run the store in the sandbox with files of other modes, with leftover temporary files and with a query that writes to the disk. Expect no refused call.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- The comments say that `strace` confirmed the list. The repository has no output of it, and the entries for `sendmsg`, `memfd_create` and `ftruncate` do not claim to be confirmed.
- I followed F-001 only in the source. I do not know whether a real database with another mode exists.
