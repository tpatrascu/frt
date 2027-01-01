# Audit of `d891b06` · sandbox implement phase C: bubblewrap, systemd user scopes, and startup checks

Commit of 2026-12-26, range `d891b06^..d891b06`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 5 Low

The commit adds the check and command line of `bwrap`, the start and stop of programs in scopes of `systemd --user`, the startup checks, and a test with real scopes. The command line of `bwrap` and the checks match the plan. The part around `systemd` has gaps that only show on other computers or after failures. Memory limits do not cover swap (F-001), `systemd-run` rewrites arguments with a dollar sign (F-002), and `stop_scope` reports success when `systemctl` itself fails (F-003). These three are still open today. F-006 and F-007 are fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The memory limit does not cover swap, so an app can fill it | `crates/frt-sandbox/src/systemd.rs:298` |
| F-002 | Medium | `systemd-run` replaces `$` in paths and arguments before `bwrap` sees them | `crates/frt-sandbox/src/systemd.rs:289` |
| F-003 | Medium | `stop_scope` reports success when `systemctl` itself fails | `crates/frt-sandbox/src/systemd.rs:369` |
| F-004 | Low | The startup checks do not notice that the kernel applies no limits | `crates/frt-sandbox/src/systemd.rs:104` |
| F-005 | Low | The test of the memory limit accepts every failure as a kill | `crates/frt-launch/tests/scope_and_bwrap.rs:291` |
| F-006 | Low | Processes left in the scope survive the drop of a reaped `ScopedChild` | `crates/frt-sandbox/src/systemd.rs:207` |
| F-007 | Low | The quick escape check accepts any program that ends with success | `crates/frt-sandbox/src/checks.rs:394` |
| F-008 | Low | The reason of a failed start of the sandbox is lost | `crates/frt-sandbox/src/checks.rs:257` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-launch+frt-sandbox` | `crates/frt-launch/Cargo.toml` (4)<br>`crates/frt-launch/tests/scope_and_bwrap.rs` (397)<br>`crates/frt-sandbox/src/bwrap.rs` (498)<br>`crates/frt-sandbox/src/checks.rs` (400)<br>`crates/frt-sandbox/src/lib.rs` (15)<br>`crates/frt-sandbox/src/systemd.rs` (456) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "7. C — `bubblewrap`, `systemd` user scopes and startup checks", as of d891b06^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `bwrap.rs` in `frt-sandbox`: - `check_bwrap()`: locates `/usr/bin/bwrap`, verifies `fstat`/`stat` shows **no setuid/setgid bit** (refuses to start if set — CVE-2026-41163), parses `bwrap --version` and records a warning if `< 0.12.0` (CVE-2026-87766). - Builds the exact `bwrap` command line: - `--unshare-all --unshare-user | `sub:frt-launch+frt-sandbox` | Met | — | crates/frt-sandbox/src/bwrap.rs:119-176 (check), 251-416 (command line). On the way through `systemd-run` the line can change, see F-002 |
| R-02 | (step 2) `check_systemd()`: verifies `systemctl --user is-system-running` (accepting `running` or `degraded`) and that creating a trivial scope in `frt.slice` succeeds. | `sub:frt-launch+frt-sandbox` | Met | — | crates/frt-sandbox/src/systemd.rs:89-136. The trivial scope sets no limits, see F-004 |
| R-03 | (step 2) `spawn_in_scope(unit_name, limits, cmd, keep_fds)`: runs `systemd-run --user --scope --quiet --slice=frt.slice --unit=<name> -p MemoryMax=... -p TasksMax=... -p CPUWeight=... -p CollectMode=inactive-or-failed -- <bwrap ...>`. | `sub:frt-launch+frt-sandbox` | Partial | F-001, F-002 | crates/frt-sandbox/src/systemd.rs:273-335 passes all properties of the plan, but not the exact arguments, and swap stays unlimited |
| R-04 | (step 2) `stop_scope(unit_name)`: calls `systemctl --user stop <name>.scope` and verifies the cgroup is gone so no background thread or process can outlive it. | `sub:frt-launch+frt-sandbox` | Partial | F-003, F-006 | crates/frt-sandbox/src/systemd.rs:366-421 checks the cgroup only if `systemctl` works |
| R-05 | (step 2) Startup self-check (`StartupChecks::run`): runs `check_bwrap`, checks unprivileged user namespaces work, checks Landlock ABI >= 6, checks `systemd --user`, and runs `frt-escape --quick` (wired in phase D). If any mandatory check fails, returns a clear error explaining why and refusing to launch apps. | `sub:frt-launch+frt-sandbox` | Met | F-007, F-008 | crates/frt-sandbox/src/checks.rs:101-150. `frt-escape --quick` is prepared and only gives a warning without `escape_bin`; the plan connects it in phase D |
| R-06 | Exit check: A Rust program spawned via `spawn_in_scope` runs inside `/user.slice/.../frt.slice/<unit>.scope` with `memory.max`, `pids.max` and `cpu.weight` matching `limits`, receives inherited FD 3 cleanly, gets OOM-killed when allocating past `MemoryMax = 64 MiB`, fails thread creation past `TasksMax = 16`, and disappears completely upon `stop_scope`. A mock setuid binary causes `check_bwrap` to refuse startup. | `sub:frt-launch+frt-sandbox` | Partial | F-001, F-005 | crates/frt-launch/tests/scope_and_bwrap.rs:180-363 checks every point. The end by the memory limit works only on a computer without swap |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d891b06^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-launch+frt-sandbox` | Met | — | The commit changes no plan, spec or results document. Nothing is hidden |

## 4. Canonical findings

### F-001 · Medium · The memory limit does not cover swap, so an app can fill it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-launch+frt-sandbox` / R-03, R-06
- **Location:** `crates/frt-sandbox/src/systemd.rs:298`

**Issue.** `spawn_in_scope` sets only `MemoryMax`. In cgroup v2 this does not limit swap, and the default for swap is unlimited. On a computer with swap, an app that allocates past its limit is not ended. The kernel moves its pages to swap, and the app goes on until the swap of the whole computer is full. Then the other programs of the user suffer. `lib.rs` calls the value a "hard memory ceiling", and the spec of the broker says "the kernel ends the process".

**Evidence.** The properties are in systemd.rs:298-305, and no `MemorySwapMax` exists in the crates. The promise is in crates/frt-sandbox/src/lib.rs:56 and specs/frt_broker.md:283. The test `test_memory_max_oom_kills_sandbox` passes because the machine of the tests has no swap (`/proc/swaps` is empty). With swap, `child_oom` would reach `oom-survived` (crates/frt-launch/tests/scope_and_bwrap.rs:97-112) and end with success.

**Fix.** Add `-p MemorySwapMax=0`, and name it in the plan and the spec.

**Test.** Read `memory.swap.max` in the cgroup of a started program and expect `0`.

**At HEAD.** Still present (crates/frt-sandbox/src/systemd.rs:400; `MemorySwap` occurs nowhere in `crates`).

### F-002 · Medium · `systemd-run` replaces `$` in paths and arguments before `bwrap` sees them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-launch+frt-sandbox` / R-03
- **Location:** `crates/frt-sandbox/src/systemd.rs:289`

**Issue.** `systemd-run` expands variables of the environment in the command. In the installed version 259.9 this is the default, and with `--scope` the program does it itself, with the environment of the broker. The code does not switch it off.
- The database folder `/home/u/a$$b` becomes `/home/u/a$b`. `bwrap` then mounts another folder with write access at `/db`, or the start fails.
- The argument `${NAME}` for the sandboxed program is replaced by the value from the environment of the broker. This undoes `--clearenv` for that value.
- An argument `$NAME` without a value disappears, so the following arguments move.

**Evidence.** `build_args` checks the original path with `db_dir.is_dir()` (crates/frt-sandbox/src/bwrap.rs:255) and puts paths and `target_args` into the list without a change (bwrap.rs:251-416). `spawn_in_scope` passes them to `systemd-run` (systemd.rs:289-310) without `--expand-environment=no`. The manual of the installed version describes the option, its default and the behaviour with `--scope`.

**Fix.** Add `--expand-environment=no` to the command, also to the one of the probe in `check_systemd`.

**Test.** Start a program with the arguments `$HOME`, `${HOME}` and `a$$b`, and compare them with what it receives.

**At HEAD.** Still present (crates/frt-sandbox/src/systemd.rs:390-411; the option occurs nowhere in `crates`).

**Checked.** Reproduced with the installed systemd 259: `systemd-run --user --scope` passes `$HOME` and `${HOME}` as the folder of the user, `a$$b` as `a$b`, and drops an unknown `$NAME`.

### F-003 · Medium · `stop_scope` reports success when `systemctl` itself fails

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-launch+frt-sandbox` / R-04
- **Location:** `crates/frt-sandbox/src/systemd.rs:369`

**Issue.** `stop_scope` must prove that nothing of the scope is left. If the user bus cannot be reached, for example without `XDG_RUNTIME_DIR`, every call of `systemctl` fails and prints nothing. The function takes the empty answer as "the scope is gone" and returns `Ok(())`, while the program still runs. `list_active_frt_scopes` has the same defect. It returns an empty list, so a check for leftover scopes passes as well.
`ScopedChild::stop` also kills its direct child. For a sandbox this is enough, because `bwrap` ends with it and takes its PID namespace along. A caller of the public `stop_scope` and programs without `bwrap` have no such protection.

**Evidence.** The error of the cgroup lookup becomes `None` (systemd.rs:369). The result of `systemctl stop` is ignored (371-376). A failed `systemctl show` gives an empty text (395-399). Without a cgroup, an empty state counts as gone (410-411). `list_active_frt_scopes` does not look at the exit status (424-445).

**Fix.** Check the exit status of every `systemctl` call. Return an error if the state cannot be read. Accept only a clear "not loaded" or "inactive" as gone.

**Test.** Start a scope, then call `stop_scope` and `list_active_frt_scopes` in a process whose `XDG_RUNTIME_DIR` points to an empty folder. Both must return an error.

**At HEAD.** Still present (crates/frt-sandbox/src/systemd.rs:496-551 and 554-575). Since `52dd43e` ("broker b3 phase A: notice every exit with its reason, end processes through cgroups and expire calls") running sandboxes are ended directly through their cgroup, so `stop_scope` only remains for scopes without a known cgroup.

### F-004 · Low · The startup checks do not notice that the kernel applies no limits

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-launch+frt-sandbox` / R-02, R-05
- **Location:** `crates/frt-sandbox/src/systemd.rs:104`

**Issue.** The probe scope of `check_systemd` sets no limits, and nothing reads limits back, neither here nor in `spawn_in_scope`. On a kernel without the `memory` controller, for example with `cgroup_disable=memory`, `systemd` accepts `MemoryMax` and does not apply it. The startup checks pass, and all apps run without this layer. The plan asks only for a trivial scope, so the requirement itself is met.

**Evidence.** The probe runs `/usr/bin/true` with only `CollectMode` (systemd.rs:104-123). `StartupChecks::run` accepts its result (crates/frt-sandbox/src/checks.rs:121). `spawn_in_scope` returns right after the start (systemd.rs:329-334).

**Fix.** Start the probe with small limits, and compare `memory.max`, `pids.max` and `cpu.weight` of its cgroup with them.

**Test.** Give the comparison a folder without `memory.max` and expect that the startup is refused.

**At HEAD.** Still present (crates/frt-sandbox/src/systemd.rs:108-124).

### F-005 · Low · The test of the memory limit accepts every failure as a kill

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-launch+frt-sandbox` / R-06
- **Location:** `crates/frt-launch/tests/scope_and_bwrap.rs:291`

**Issue.** The test only asserts that the program did not end with success. A panic, an aborted allocation or a kill by `seccomp` after the first message would pass as well. So the test cannot tell whether the limit of the scope ended the program.

**Evidence.** scope_and_bwrap.rs:291-295 checks `!status.success()` and prints the signal without a check. Nothing reads `memory.events` of the cgroup.

**Fix.** Assert that the signal is `SIGKILL`, and read `oom_kill` from `memory.events` while the scope still exists.

**Test.** This is the fix of the test itself. As a counter check, let `child_oom` panic after its first message; the test must fail.

**At HEAD.** Still present (crates/frt-launch/tests/scope_and_bwrap.rs:291-295).

### F-006 · Low · Processes left in the scope survive the drop of a reaped `ScopedChild`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-launch+frt-sandbox` / R-04
- **Location:** `crates/frt-sandbox/src/systemd.rs:207`

**Issue.** The comment of `ScopedChild` promises that no process outlives it. After `wait` or `try_wait` has seen the end of the direct child, nothing stops the scope any more. `Drop` only waits 500 ms and ignores the result. A program without `bwrap` that leaves a process in the background, such as `sh -c 'sleep 60 & exit 0'`, outlives its handle. In a sandbox the PID namespace ends everything, so sandboxed apps are not affected.

**Evidence.** `try_wait` sets `reaped` (systemd.rs:176-182). `wait` ignores the error of `ensure_scope_gone` (190). `Drop` only calls `ensure_scope_gone` for a reaped child (207-214). The promise is in 140-141.

**Fix.** Stop the scope in `wait` and `Drop` also after the direct child has ended.

**Test.** Start `sh -c 'sleep 60 & exit 0'` in a scope, wait for it, drop the handle, and assert that the cgroup is gone.

**At HEAD.** Fixed in `52dd43e` ("broker b3 phase A: notice every exit with its reason, end processes through cgroups and expire calls"): `Drop` and `end_scope` kill the whole cgroup (crates/frt-sandbox/src/systemd.rs:270-278, 305-315). Only if the cgroup was never found does it still just wait.

### F-007 · Low · The quick escape check accepts any program that ends with success

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-launch+frt-sandbox` / R-05
- **Location:** `crates/frt-sandbox/src/checks.rs:394`

**Issue.** `run_quick_escape` looks only at the exit status. If `escape_bin` points to a wrong program that ends with 0, the startup checks pass without a single tried attack. The function also reads the output only after the end of the program. If the program writes more than the pipe holds, it blocks, and the user sees only "timed out" without the output. No test of this commit runs this path, because the test uses no `escape_bin`.

**Evidence.** checks.rs:394-399 checks only `status.success()`. The output is read in 382-389, after the loop that waits for the end (359-380). The test uses `StartupCheckConfig::default()` (crates/frt-launch/tests/scope_and_bwrap.rs:336).

**Fix.** Require the result line of `frt-escape`, and read the output while the program runs.

**Test.** A startup check with a program that only returns 0 must be refused.

**At HEAD.** Fixed in `b22a105` ("sandbox implement phase D: frt-escape breakout suite and single-layer isolation tests") for the accepted programs: the output must contain "0 breakouts" (crates/frt-sandbox/src/checks.rs:456). I did not check again whether the output is read earlier.

### F-008 · Low · The reason of a failed start of the sandbox is lost

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-launch+frt-sandbox` / R-05
- **Location:** `crates/frt-sandbox/src/checks.rs:257`

**Issue.** If `bwrap` or `frt-launch` ends before it hands over its listener, for example because Landlock fails, it writes the reason to its error output. `spawn_sandboxed` then stops the scope and returns only the error of the socket, which says that the other side closed it. With `StdioMode::Piped` the text was available, but the function drops the child together with it. The startup checks promise a clear reason for a refusal.

**Evidence.** The error branch in checks.rs:257-262 calls `scoped.stop()` and returns the error of `recv_listener_fd`. Nothing reads `child_mut().stderr`.

**Fix.** In the error branch, read the error output if it is piped, and add it to the error.

**Test.** Use a launcher that prints a known text and ends with 1. The error must contain the text.

**At HEAD.** Still present (crates/frt-sandbox/src/checks.rs:269-275).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (The memory limit does not cover swap, so an app can fill it); F-004 (The startup checks do not notice that the kernel applies no limits)
- `sub:frt-sandbox`: F-002 (`systemd-run` replaces `$` in paths and arguments before `bwrap` sees them); F-003 (`stop_scope` reports success when `systemctl` itself fails); F-008 (The reason of a failed start of the sandbox is lost)
- `dom:testing`: F-005 (The test of the memory limit accepts every failure as a kill)

Nothing to do at HEAD: F-006, F-007

## 6. High-leverage tests to add

- All important tests are named in the findings (F-001), F-002 and F-003.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

Three findings were tried with the installed version 259.9 of `systemd`, with the same options that this commit uses:

- F-001: a scope with `MemoryMax=64M` has `memory.swap.max` = `max`, so swap has no limit.

- F-002: the program received `a$b` for `a$$b`, and the value from the environment of the caller for `${FOO}` and `$FOO`. An argument `$NOT_SET` disappeared.

- F-003: without a user bus, `systemctl --user show` prints nothing to its output and ends with 1. `stop_scope` takes exactly this empty text as proof that the scope is gone.

**Not verified:**

- `--die-with-parent` of `bwrap` reacts to the end of the thread that started it, not of the whole process. A sandbox started from a thread that ends soon would be killed. `spawn_sandboxed` does not say so. I found no such caller in this commit.
- `remap_keep_fds_in_pre_exec` (crates/frt-sandbox/src/systemd.rs:250-267) places the kept handles on the numbers from 3 on. If the pipe with which the standard library reports a failed `exec` has one of these numbers, it is overwritten, and a missing `systemd-run` would look like a successful start. The source of the standard library is not installed here.
- I did not try F-001 on a computer with swap, and F-004 not on a kernel without the controller.
