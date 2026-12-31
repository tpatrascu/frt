# Audit of `d891b06` · sandbox implement phase C: bubblewrap, systemd user scopes, and startup checks

Commit of 2026-12-26, range `d891b06^..d891b06`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 4 Medium, 3 Low

The command line of bubblewrap matches the plan, and the startup checks look at every planned prerequisite. The part around `systemd` has gaps that show only on other computers or in failures, and most are still open today: arguments are rewritten on the way (F-001), swap is not limited (F-002), and a failed stop counts as success (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | `systemd-run` replaces `$` in paths and arguments | `crates/frt-sandbox/src/systemd.rs:289` |
| F-002 | Medium | The memory limit does not limit swap | `crates/frt-sandbox/src/systemd.rs:298` |
| F-003 | Medium | A scope that could not be stopped is reported as stopped | `crates/frt-sandbox/src/systemd.rs:369` |
| F-004 | Medium | The startup check does not notice missing limits | `crates/frt-sandbox/src/systemd.rs:104` |
| F-005 | Low | A process left behind by a program outlives its scope handle | `crates/frt-sandbox/src/systemd.rs:176` |
| F-006 | Low | The startup check of the escape program accepts any program | `crates/frt-sandbox/src/checks.rs:394` |
| F-007 | Low | The reason of a failed launch is lost | `crates/frt-sandbox/src/checks.rs:257` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-launch+frt-sandbox` | `crates/frt-launch/Cargo.toml` (4)<br>`crates/frt-launch/tests/scope_and_bwrap.rs` (397)<br>`crates/frt-sandbox/src/bwrap.rs` (498)<br>`crates/frt-sandbox/src/checks.rs` (400)<br>`crates/frt-sandbox/src/lib.rs` (15)<br>`crates/frt-sandbox/src/systemd.rs` (456) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "7. C — `bubblewrap`, `systemd` user scopes and startup checks", as of d891b06^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `bwrap.rs` in `frt-sandbox`: - `check_bwrap()`: locates `/usr/bin/bwrap`, verifies `fstat`/`stat` shows **no setuid/setgid bit** (refuses to start if set — CVE-2026-41163), parses `bwrap --version` and records a warning if `< 0.12.0` (CVE-2026-87766). - Builds the exact `bwrap` command line: - `--unshare-all --unshare-user | `sub:frt-launch+frt-sandbox` | Partial | F-001 | crates/frt-sandbox/src/bwrap.rs:119-176, 251-416. Checks and flags match the plan, but the command line does not always reach bwrap unchanged |
| R-02 | (step 2) `check_systemd()`: verifies `systemctl --user is-system-running` (accepting `running` or `degraded`) and that creating a trivial scope in `frt.slice` succeeds. | `sub:frt-launch+frt-sandbox` | Met | F-004 | crates/frt-sandbox/src/systemd.rs:89-136. The probe carries no limits |
| R-03 | (step 2) `spawn_in_scope(unit_name, limits, cmd, keep_fds)`: runs `systemd-run --user --scope --quiet --slice=frt.slice --unit=<name> -p MemoryMax=... -p TasksMax=... -p CPUWeight=... -p CollectMode=inactive-or-failed -- <bwrap ...>`. | `sub:frt-launch+frt-sandbox` | Met | F-001, F-002 | systemd.rs:273-335 |
| R-04 | (step 2) `stop_scope(unit_name)`: calls `systemctl --user stop <name>.scope` and verifies the cgroup is gone so no background thread or process can outlive it. | `sub:frt-launch+frt-sandbox` | Broken | F-003 | systemd.rs:366-421 |
| R-05 | (step 2) Startup self-check (`StartupChecks::run`): runs `check_bwrap`, checks unprivileged user namespaces work, checks Landlock ABI >= 6, checks `systemd --user`, and runs `frt-escape --quick` (wired in phase D). If any mandatory check fails, returns a clear error explaining why and refusing to launch apps. | `sub:frt-launch+frt-sandbox` | Partial | F-006, F-007 | crates/frt-sandbox/src/checks.rs:101-150. All checks present. Without `escape_bin` it only warns (wiring planned for D). A launcher failure loses its reason |
| R-06 | Exit check: A Rust program spawned via `spawn_in_scope` runs inside `/user.slice/.../frt.slice/<unit>.scope` with `memory.max`, `pids.max` and `cpu.weight` matching `limits`, receives inherited FD 3 cleanly, gets OOM-killed when allocating past `MemoryMax = 64 MiB`, fails thread creation past `TasksMax = 16`, and disappears completely upon `stop_scope`. A mock setuid binary causes `check_bwrap` to refuse startup. | `sub:frt-launch+frt-sandbox` | Met | F-002 | crates/frt-launch/tests/scope_and_bwrap.rs:180-363. The OOM part depends on the host having no swap |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d891b06^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-launch+frt-sandbox` | Met | — | No plan, spec or results change in this commit |

## 4. Canonical findings

### F-001 · Medium · `systemd-run` replaces `$` in paths and arguments

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-launch+frt-sandbox` / R-01, R-03
- **Location:** `crates/frt-sandbox/src/systemd.rs:289`

**Issue.** `systemd-run --scope` expands environment variables in the command since systemd 258 (NEWS: "changed to be enabled by default"). 259.9 is installed and is the plan's target, and the code does not pass `--expand-environment=no`. A database folder `/home/u/a$$b` becomes `/home/u/a$b`, so another folder is bound read-write at `/db`, or the start fails. A target argument `${NAME}` is replaced with the broker's environment value, which defeats the empty environment. An unset `$NAME` word disappears.

**Evidence.** `build_args` checks `db_dir.is_dir()` on the original (bwrap.rs:255) → args pass through `cmd.args(args)` systemd.rs:309 → systemd-run rewrites them → bwrap.

All places: systemd.rs:289-309

**Fix.** Add `--expand-environment=no`.

**Test.** Start a program with the arguments `$HOME`, `${HOME}` and `a$$b` and compare what it receives.

**At HEAD.** Still present (`spawn_in_scope`, systemd.rs ~:390-410; the option appears nowhere in crates)

**Checked.** Reproduced with the installed systemd 259: `systemd-run --user --scope` passes `$HOME` and `${HOME}` as the folder of the user, `a$$b` as `a$b`, and drops an unknown `$NAME`.

### F-002 · Medium · The memory limit does not limit swap

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-launch+frt-sandbox` / R-06
- **Location:** `crates/frt-sandbox/src/systemd.rs:298`

**Issue.** Only `MemoryMax` is set. In cgroup v2 it does not limit swap, whose default is unlimited. On a computer with swap, an app past its limit is swapped out instead of ended and can fill all swap. The broker spec 6.3 says "the kernel ends the process". The exit check passes here because `/proc/swaps` is empty.

**Evidence.** Limits → `-p MemoryMax=` :299 → no `MemorySwapMax` anywhere; `child_oom` would reach "oom-survived" and exit 0.

All places: systemd.rs:298-305

**Fix.** Add `-p MemorySwapMax=0`, also to the plan.

**Test.** Assert `memory.swap.max` is `0` in the scope.

**At HEAD.** Still present (systemd.rs:400)

### F-003 · Medium · A scope that could not be stopped is reported as stopped

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-launch+frt-sandbox` / R-04
- **Location:** `crates/frt-sandbox/src/systemd.rs:369`

**Issue.** `stop_scope` reports success when `systemctl` itself fails. Without a reachable user bus, `show` prints nothing on stdout and exits 1 (checked here). The code then has no cgroup hint and an empty state, which it treats as "gone", so it returns `Ok(())` while the scope still runs. `list_active_frt_scopes` likewise returns an empty list, so the "zero leftover" checks pass.

**Evidence.** `scope_cgroup_dir(..).ok()` = None :369 → stop status ignored :371 → `unwrap_or_default()` :399 → `state.is_empty()` :410 → Ok. `ScopedChild::stop` still kills the direct child, which covers bwrap sandboxes through `--die-with-parent`; the public function and programs without bwrap are not covered.

All places: systemd.rs:369-376, 395-412; same pattern at :424-445

**Fix.** Check the exit status, and return an error if the state cannot be read.

**Test.** Call it with `XDG_RUNTIME_DIR` pointing nowhere and expect an error.

**At HEAD.** Still present (systemd.rs:496-545, 554)

### F-004 · Medium · The startup check does not notice missing limits

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `missing-req` / `sub:frt-launch+frt-sandbox` / R-02
- **Location:** `crates/frt-sandbox/src/systemd.rs:104`

**Issue.** The probe scope sets no limits and reads none back. If the user manager lacks the `memory` or `pids` controller (`cgroup_disable=memory`, changed `Delegate=`), systemd accepts the properties without applying them. Startup passes and apps run without that layer.

**Evidence.** `StartupChecks::run` checks.rs:121 → `check_systemd` → `/usr/bin/true` succeeds; `spawn_in_scope` does not read the limits back either.

All places: systemd.rs:104-135

**Fix.** Start the probe with limits and compare `memory.max`, `pids.max` and `cpu.weight`.

**Test.** A probe whose cgroup lacks `memory.max` must refuse startup.

**At HEAD.** Still present (systemd.rs:107-124)

### F-005 · Low · A process left behind by a program outlives its scope handle

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-launch+frt-sandbox` / R-04
- **Location:** `crates/frt-sandbox/src/systemd.rs:176`

**Issue.** Once `try_wait` or `wait` has seen the direct child end, `Drop` only waits 500 ms and ignores the result; nothing stops the scope. A program without bwrap that leaves a background process behind outlives `ScopedChild`, against the doc comment at :140-141.

**Evidence.** `reaped = true` :179 → Drop :212, no stop.

All places: systemd.rs:176-192, 207-214

**Fix.** Always stop the scope in `Drop`.

**Test.** `sh -c 'sleep 60 & exit 0'`, wait, drop, assert the cgroup is gone.

**At HEAD.** Fixed where the cgroup is known; still present if `scope` is None (`Drop`, systemd.rs ~:305-314)

### F-006 · Low · The startup check of the escape program accepts any program

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-launch+frt-sandbox` / R-05
- **Location:** `crates/frt-sandbox/src/checks.rs:394`

**Issue.** The quick escape check trusts exit code 0 alone. A wrong `escape_bin`, for example `/usr/bin/true`, passes it.

**Evidence.** All places: checks.rs:394-399

**Fix.** Require the result line.

**Test.** `escape_bin = /usr/bin/true` must refuse startup.

**At HEAD.** Fixed (requires "0 breakouts")

### F-007 · Low · The reason of a failed launch is lost

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-launch+frt-sandbox` / R-05
- **Location:** `crates/frt-sandbox/src/checks.rs:257`

**Issue.** If frt-launch stops early ("landlock apply failed: ..."), its stderr is dropped. The user only sees "closed bootstrap socket without sending listener FD".

**Evidence.** All places: checks.rs:257-262

**Fix.** With `Piped`, add stderr to the error.

**Test.** A launcher that fails with a known text; expect it in the error.

**At HEAD.** Still present (checks.rs:269-274)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-launch+frt-sandbox`: F-002 (The memory limit does not limit swap); F-004 (The startup check does not notice missing limits)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-launch+frt-sandbox`: F-001 (`systemd-run` replaces `$` in paths and arguments); F-003 (A scope that could not be stopped is reported as stopped); F-005 (A process left behind by a program outlives its scope handle); F-006 (The startup check of the escape program accepts any program); F-007 (The reason of a failed launch is lost)

## 6. High-leverage tests to add

1. Arguments and paths containing `$`, `${X}` and `$$` arrive unchanged through systemd-run and bwrap (F-001).
2. `stop_scope` and `list_active_frt_scopes` without a reachable bus return errors (F-003).
3. All limit files, including `memory.swap.max`, read back in the startup probe (F-002, F-004).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - `--die-with-parent` follows the THREAD that spawned (prctl(2)), so a sandbox started from a short-lived thread would be killed. I found no such caller, and `spawn_in_scope` does not document it.
- `remap_keep_fds_in_pre_exec` could overwrite the Rust standard library's internal exec-error pipe if that pipe gets number 3 or higher within the target range. A failed exec of systemd-run would then look like a successful spawn. The library source is not installed here.
- Finding F-004: I did not reproduce a host without the controllers.
