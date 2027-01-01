# Audit of `a3d1c2d` · sandbox implement phase B: Landlock ABI 8, seccomp listener, and frt-launch

Commit of 2026-12-26, range `a3d1c2d^..a3d1c2d`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 1 Low

The commit adds the Landlock rules, the listener for refused system calls and the launcher `frt-launch`. The launcher applies its layers in the planned order, each error ends it, and the flags for tests are compiled out by default. Three points remain, and all are still open today. An app can grow the memory of the broker with invented call numbers (F-001). The test that guards the production launcher also passes if the launcher accepts the flags that switch off layers (F-002). Apps may also execute every program below `/usr/lib`, against the spec (F-003), but this gives them little, because all restrictions stay in force.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An app can grow the memory of the broker with invented call numbers | `crates/frt-sandbox/src/listener.rs:253` |
| F-002 | Medium | The test for the bypass flags also passes if the launcher accepts them | `crates/frt-launch/tests/launch.rs:336` |
| F-003 | Low | Apps may execute every program below `/usr/lib`, not only themselves | `crates/frt-sandbox/src/landlock.rs:278` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-launch+frt-sandbox+glue` | `crates/frt-launch/Cargo.toml` (20)<br>`crates/frt-launch/src/main.rs` (302)<br>`crates/frt-launch/tests/launch.rs` (355)<br>`crates/frt-sandbox/src/landlock.rs` (333)<br>`crates/frt-sandbox/src/lib.rs` (57)<br>`crates/frt-sandbox/src/listener.rs` (546)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:deps` (low risk) | `Cargo.lock` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "6. B — `frt-launch`", as of a3d1c2d^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) Queries `landlock_create_ruleset(NULL, 0, VERSION)`. Requires ABI >= 6 (scopes); uses all ABI 8 flags (`FS` including `TRUNCATE` and `IOCTL_DEV`, `NET` `BIND_TCP \| CONNECT_TCP`, `SCOPE` `ABSTRACT_UNIX_SOCKET \| SIGNAL`), gracefully masking only flags above the running kernel's ABI if needed and reporting the detected ABI. | `sub:frt-launch+frt-sandbox+glue` | Met | — | `crates/frt-sandbox/src/landlock.rs:139` to `:189` query the ABI and mask the flags, and `:236` to `:270` refuse an ABI below 6. `apply` returns the ABI, but the launcher does not use it. |
| R-02 | (step 1) Rules for `App` / `AppJit`: - `/usr/lib` (and `/usr/lib64` if present): `READ_FILE \| READ_DIR \| EXECUTE` - `/etc/ld.so.cache`: `READ_FILE` - `/dev/null`: `READ_FILE \| WRITE_FILE` - `/app` (package directory): `READ_FILE \| READ_DIR` - `/app/bin/app` (target executable): `READ_FILE \| EXECUTE` - **Not** `/frt-launch` (so the app ca | `sub:frt-launch+frt-sandbox+glue` | Met | F-003 | `crates/frt-sandbox/src/landlock.rs:277` to `:298` follow the list of the plan. The rule for `/usr/lib` contradicts the spec. |
| R-03 | (step 1) Rules for `Store`: same library/null/target rules, plus `/db` with full file/dir read-write-create-remove-truncate rights (`IOCTL_DEV` and `EXECUTE` still omitted on `/db`). | `sub:frt-launch+frt-sandbox+glue` | Met | — | `crates/frt-sandbox/src/landlock.rs:72` to `:80` and `:293`. Other profiles cannot get writable directories (`:247`). No test of this commit uses the profile `store`. |
| R-04 | (step 1) Support test-only flags (`--no-landlock`, `--no-seccomp`, `--no-mdwe`) compiled behind a test/dev feature or gated strictly to non-broker tests so phase D can verify each layer independently. | `sub:frt-launch+frt-sandbox+glue` | Met | F-002 | Feature `test-layer-bypass` in `crates/frt-launch/Cargo.toml`, used at `crates/frt-launch/src/main.rs:128` to `:133`. The test for it proves nothing. |
| R-05 | Create `crates/frt-launch` (~300 lines, `libc` + `frt-sandbox`): - Parses fixed, non-ambiguous arguments: profile (`app` \| `app-jit` \| `store`), `keep-fds` count (e.g. FD 3), optional `boot-fd` (FD 4 for listener handoff), target path (`/app/bin/app`), and target argv. - Strict startup sequence, aborting immediately on any error | `sub:frt-launch+frt-sandbox+glue` | Met | — | `crates/frt-launch/src/main.rs:189` to `:302` in the order of the plan, with an empty environment. If the broker closes the socket without an answer, the launcher stops, which is stricter than the plan. |
| R-06 | Exit check: Spawning a small Rust program with threads via `frt-launch` succeeds; threads start (`clone3 -> ENOSYS` falls back to `clone`), `sendto` on FD 3 works, `env` is empty, stray FD 7 opened before launch is closed (`EBADF`), `sendmsg` returns `EPERM`, `socket` traps to the listener FD, and `execve` of another mounted binary returns `EACCES`. | `sub:frt-launch+frt-sandbox+glue` | Partial | F-003 | `crates/frt-launch/tests/launch.rs:47` to `:191` check each point. The last one, `EACCES` for another mounted program, does not hold for programs below `/usr/lib`. |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a3d1c2d^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-launch+frt-sandbox+glue` | Met | F-002 | The commit changes no plan and no spec. The later results (`plans/sandbox_broker_b1_results.md:37` at HEAD) state correctly that the flags are compiled out, but they cite the test of F-002 as proof. |

## 4. Canonical findings

### F-001 · Medium · An app can grow the memory of the broker with invented call numbers

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-launch+frt-sandbox+glue` / -
- **Location:** `crates/frt-sandbox/src/listener.rs:253`

**Issue.** The broker counts refused calls in a `BTreeMap` with the raw call number as the key, and the app chooses this number. A hostile app calls `syscall(n)` with a new `n` each time, about 900 times per second:
- The limit for floods stops an app only above 1,000 calls per second, so it never acts.
- The warning about many different calls comes once, and nothing else follows from it.
- Each call adds an entry that stays as long as the app runs. This is about 78 million entries per day, or roughly 2 GB in the trusted broker (my estimate).
The numbers do not run out. Only numbers with bit 30 end the process, so about a billion others remain below that bit.

**Evidence.** Every number that is not in the list falls through to `SECCOMP_RET_USER_NOTIF` (`crates/frt-sandbox/src/bpf.rs:418`), and seccomp sees the number before the kernel checks whether the call exists → `drain_and_deny` passes `notif.data.nr as u32` on (`crates/frt-sandbox/src/listener.rs:176`) → `record` inserts it (`:253`) → the limit applies only to `window_count > limit` (`:265`), and the warning comes once (`:270`).

**Fix.** Count all numbers above `MAX_TESTED_SYSCALL_NR` under one common key. That limits the map to about 470 entries.

**Test.** Record 1,000,000 different numbers with a simulated clock at 900 per second. `distinct_count()` must stay below 500.

**At HEAD.** Still present (`crates/frt-sandbox/src/listener.rs:263`, used by `listener_event` in `crates/frt-broker/src/serve.rs:2227`).

### F-002 · Medium · The test for the bypass flags also passes if the launcher accepts them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-launch+frt-sandbox+glue` / R-04, R-07
- **Location:** `crates/frt-launch/tests/launch.rs:336`

**Issue.** `test_production_launcher_rejects_bypass_flags` checks only that the exit code is not 0. The target is the test program itself, without `--child-probe`. If the launcher accepted a flag, this program would run its own `main` inside the remaining layers and panic there:
- With `--no-landlock` or `--no-mdwe`, seccomp refuses `readlink`, so `env::current_exe().unwrap()` panics.
- With `--no-seccomp`, Landlock refuses to execute `frt-launch`, so `.expect("spawn frt-launch failed")` panics.
In all three cases the exit code is 101 and the test passes. So it cannot notice a production launcher that switches off a whole layer on request.

**Evidence.** Arguments at `crates/frt-launch/tests/launch.rs:331` to `:333` → `main` without `--child-probe` starts the tests again (`:351`) → panic at `:329` or `:335` → `!out.status.success()` holds (`:336`). The list for apps in `crates/frt-sandbox/src/profiles.rs` has no `readlink`.

**Fix.** Require the exit code 126 and the text `unknown option` on stderr.

**Test.** Build the launcher with `--features test-layer-bypass` and run the same test. It must fail.

**At HEAD.** Still present (`crates/frt-launch/tests/launch.rs:328`).

### F-003 · Low · Apps may execute every program below `/usr/lib`, not only themselves

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-launch+frt-sandbox+glue` / R-02, R-06
- **Location:** `crates/frt-sandbox/src/landlock.rs:278`

**Issue.** The ruleset grants `FS_EXECUTE` on all of `/usr/lib`, and the sandbox mounts this directory. This computer has 970 executable files there that are no libraries, such as `/usr/lib/systemd/systemd` and the programs in `/usr/lib/cargo/bin/coreutils/`. An app can start each of them with `execve`. The spec says that Landlock executes only "the program and the loader", and that an app executes "Only itself". The exit check of the plan says that `execve` of another mounted program returns `EACCES`. The plan itself prescribes the rule for `/usr/lib`, so plan and spec contradict each other. The harm is small: Landlock, seccomp, `no_new_privs` and the refusal of writable and executable memory also apply to the started program.

**Evidence.** `LIB_DIR_RIGHTS` at `crates/frt-sandbox/src/landlock.rs:63` → `add_path_rule` for `/usr/lib` at `:278` and `/usr/lib64` at `:280` → `execve` is in the list for apps. The test tries only `/usr/bin/true` (`crates/frt-launch/tests/launch.rs:143`), which has no rule. Spec: `specs/frt_sandbox.md:25`, `:36` and `:56`.

**Fix.** Grant `EXECUTE` only on the loader, and `READ_FILE | READ_DIR` on the directories. Landlock does not check the mapping of libraries. An app can still load such a program through the loader, so the spec should describe this limit, or the sandbox should mount only the libraries that an app needs.

**Test.** Inside the sandbox, call `execve` on an existing program below `/usr/lib`, and expect `EACCES`.

**At HEAD.** Still present (`crates/frt-sandbox/src/landlock.rs:322`). `frt-escape` tries no path below `/usr/lib` either (`crates/frt-escape/src/attacks.rs`, `attack_processes_execve`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sandbox`: F-001 (An app can grow the memory of the broker with invented call numbers)
- `dom:testing`: F-002 (The test for the bypass flags also passes if the launcher accepts them)
- `dom:security`: F-003 (Apps may execute every program below `/usr/lib`, not only themselves)

## 6. High-leverage tests to add

- Launch a probe with `--profile store` and `--rw-dir`, and check that it can create, rename, truncate and delete files there, but cannot execute one. No test of this commit covers the rules for stores.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

For two findings, the crates `frt-sandbox` and `frt-launch` of this commit were built in a copy outside of the repository. The results:

- F-001: a tracker with the normal limits got 900 different numbers per second for six simulated hours. It kept all 19,440,000 entries, and its memory grew by 536 MiB. That is about 2.1 GB per day. There was one warning, and the limit for floods never acted.

- F-002: a launcher with `test-layer-bypass` accepts `--no-landlock`, `--no-mdwe` and `--no-seccomp` and starts the program each time. `test_production_launcher_rejects_bypass_flags` still reports "ok" for it.

**Not verified:**

- Nothing further.
