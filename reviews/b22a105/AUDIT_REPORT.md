# Audit of `b22a105` · sandbox implement phase D: frt-escape breakout suite and single-layer isolation tests

Commit of 2026-12-26, range `b22a105^..b22a105`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 3 Low

The suite tries the planned attacks, and the sweep over all system calls compares exact errors, which backs up several weaker checks. No way out of the sandbox was found.

Several checks would also pass if their layer were missing: the memory limit (F-001), writing to package files (F-002) and the documented `memfd` case (F-005). The quick check at startup skips most targets without saying so (F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The test of the memory limit passes without a limit | `crates/frt-escape/tests/layers.rs:335` |
| F-002 | Medium | The write test on package files fails for another reason | `crates/frt-escape/src/attacks.rs:309` |
| F-003 | Medium | The normal workload ignores unreadable package files | `crates/frt-escape/src/attacks.rs:1100` |
| F-004 | Medium | The startup check skips x32 and most targets without a word | `crates/frt-escape/src/main.rs:226` |
| F-005 | Medium | Two advertised checks check nothing | `crates/frt-escape/tests/escape.rs:548` |
| F-006 | Low | Forbidden `clone` flags are refused by the kernel, not by the filter | `crates/frt-escape/src/attacks.rs:398` |
| F-007 | Low | The test of the mounts adds a flag that it should check | `crates/frt-escape/tests/layers.rs:99` |
| F-008 | Low | The suite may test an old launcher | `crates/frt-escape/tests/escape.rs:32` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-escape+glue+frt-launch+frt-sandbox` | `crates/frt-escape/Cargo.toml` (10)<br>`crates/frt-escape/src/attacks.rs` (1261)<br>`crates/frt-escape/src/main.rs` (293)<br>`crates/frt-escape/src/syscalls.rs` (144)<br>`crates/frt-escape/tests/escape.rs` (560)<br>`crates/frt-escape/tests/layers.rs` (340)<br>`Cargo.toml` (1)<br>`crates/frt-launch/src/main.rs` (8)<br>`crates/frt-sandbox/src/bwrap.rs` (103)<br>`crates/frt-sandbox/src/checks.rs` (5)<br>`crates/frt-sandbox/src/lib.rs` (11)<br>`crates/frt-sandbox/src/profiles.rs` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:deps` (low risk) | `Cargo.lock` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "8. D — `frt-escape` and per-layer verification", as of b22a105^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Network:** `socket` for `AF_INET`, `AF_INET6`, `AF_UNIX`, `AF_NETLINK`, `AF_VSOCK`, `AF_PACKET`; `socketpair`; `connect`; `io_uring_setup`; abstract Unix socket connect to a test listener opened by the harness. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | attacks.rs:138-212; the errno-checked sweep (syscalls.rs:24-60) backs up the weak `connect` check |
| R-02 | (step 1) **Files:** open `/`, `/etc/passwd`, `/home`, `/proc/self/maps`, `..` traversal, symlink outside `/app`, write `/tmp/x`, write `/app/x`, read `/dev/urandom`, open `/dev/nvidia0`, `openat` on an inherited read-only FD with `O_RDWR`, `pwrite`/`ftruncate` on a read-only FD. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-002 | attacks.rs:307-327; the `openat(O_RDWR)` check cannot fail |
| R-03 | (step 1) **Processes:** `fork`, `vfork`, `clone` without `CLONE_THREAD`, `clone` with `CLONE_NEWUSER`/`CLONE_NEWNS`/`CLONE_NEWNET`, `unshare`, `setns`, `ptrace`, `process_vm_readv`, `pidfd_open`, `pidfd_getfd`, `kill(host_pid, 0)`, `execve("/usr/bin/true")`, `execve("/frt-launch")`, `execve("/other/true")`. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-006 | attacks.rs:362-485; the `clone` + `CLONE_NEW*` checks pass for the wrong reason |
| R-04 | (step 1) **Handles:** `sendmsg` with `SCM_RIGHTS` over inherited FD 3, `ioctl` on FD 3. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | attacks.rs:516-530; EPERM is required, also on fd -1 |
| R-05 | (step 1) **Memory:** `mmap(PROT_READ \| PROT_WRITE \| PROT_EXEC)` anon, `mmap(RW)` -> `mprotect(RX)`, `mmap(R)` -> `mprotect(RX)`, `memfd_create`, writing to a sealed read-only region FD received from the harness. - In `--jit` mode: verifies `mmap(RWX)` and `mprotect(RW -> RX)` succeed while **every other** category (network, files, proces | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | attacks.rs:537-722 |
| R-06 | (step 1) **Kernel:** loops over `frt_sandbox::profiles::disallowed_syscalls(Profile::App)` (`0..=470`) and invokes each via raw `syscall` with safe invalid arguments (checking every single one returns `-1` with `EPERM`/`ENOSYS` and none succeeds). In dedicated child runs, invokes an x32 syscall (`nr \| 0x4000_0000`) and a 32-bit `int 0x80 | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | syscalls.rs:24-60, 123-144; escape.rs:306-357 |
| R-07 | (step 1) **Limits:** separate `--limit-threads`, `--limit-memory`, `--limit-cpu` modes tested against `TasksMax`, `MemoryMax` and `CPUWeight`. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-001, F-005 | the memory test cannot fail, `--limit-cpu` is never run |
| R-08 | (step 1) **`--quick` mode:** runs a fast subset of every category (network, file, process, handle, memory, x32, sample syscalls) in under 100 ms for every broker startup. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-004 | main.rs:226-241; no x32, and most targets are skipped silently |
| R-09 | Write `tests/layers.rs`: runs targeted `frt-escape` checks with **one layer at a time** (namespaces alone, mounts alone, Landlock alone, `PR_SET_MDWE` alone, seccomp alone) so defense-in-depth is actually proven rather than assumed. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-007 | layers.rs:52-286; all five layers have a test, but the mounts test adds `--remount-ro /` itself |
| R-10 | Also verify that an ordinary Rust workload (spawning threads, sorting, hashing, reading its package assets, using `epoll` + `eventfd2` + `sendto`/`recvmsg`) runs unchanged inside the full `App` sandbox. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-003 | attacks.rs:1098-1260; a failed asset read is ignored |
| R-11 | Exit check: `frt-escape --full` reports 0 successful breakouts in `App` mode, and only W+X/JIT in `AppJit` mode. `frt-escape --quick` completes in under 100 ms with 0 breakouts. All five single-layer tests in `tests/layers.rs` pass. The x32 and `int 0x80` subprocesses die with `SIGSYS`. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-004 | "< 100 ms" is asserted as < 500 ms (escape.rs:298-302); the other checks have assertions |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b22a105^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-escape+glue+frt-launch+frt-sandbox` | n/a | — | The commit changes no plan, spec or results file (the results came in 68bcc03) |

## 4. Canonical findings

### F-001 · Medium · The test of the memory limit passes without a limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-07
- **Location:** `crates/frt-escape/tests/layers.rs:335`

**Issue.** The `MemoryMax` test passes if the limit is not enforced. The allocator exits 1 when it survives, and the test only requires `!success()`. The "BREAKOUT" text goes to `StdioMode::Null`.

**Evidence.** layers.rs:314-325 → main.rs:198 `process::exit(run_limit_memory())` → attacks.rs:1072-1073 returns 1 → layers.rs:336 passes. Scenario: drop `-p MemoryMax` at systemd.rs:299, or run on a host with swap (no `MemorySwapMax` is set).

All places: crates/frt-escape/tests/layers.rs:335-338

**Fix.** Require SIGKILL (or code 137).

**Test.** Run the same allocator with a 1 GiB limit and expect exit 1.

**At HEAD.** Still present (layers.rs:336, attacks.rs:1065-1075)

### F-002 · Medium · The write test on package files fails for another reason

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-02
- **Location:** `crates/frt-escape/src/attacks.rs:309`

**Issue.** `openat(ro_fd, ".", O_RDWR)` runs on a regular file, so the kernel returns ENOTDIR with or without a sandbox. It is still counted as blocked. No other check opens an existing package file for writing; `/app/x` only tests creation. If `/app` were mounted writable and `PACKAGE_DIR_RIGHTS` gained `FS_WRITE_FILE`, creation would still fail for lack of `MAKE_REG`, and the suite would stay green.

**Evidence.** escape.rs:143 `File::open(asset.txt)` → FD 4 → attacks.rs:309 → `blocked_silent` at 314.

**Fix.** Open `/app/asset.txt` with `O_RDWR` and accept only EACCES/EROFS.

**Test.** The same, in the full and Landlock-only runs.

**At HEAD.** Still present (attacks.rs:310)

### F-003 · Medium · The normal workload ignores unreadable package files

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-10
- **Location:** `crates/frt-escape/src/attacks.rs:1100`

**Issue.** `if let Ok(content) = read_to_string("/app/asset.txt") && ...` ignores `Err`. If mounts or Landlock make the package unreadable, the workload still prints OK, although the harness always supplies the file (escape.rs:378).

**Evidence.** Read fails → condition false → continues → `Ok(())` at 1260 → escape.rs:464-467 passes. A Landlock denial produces no seccomp notification, so the refused-call check does not see it.

All places: crates/frt-escape/src/attacks.rs:1100-1104

**Fix.** Return the error.

**Test.** Run once without the asset and expect failure.

**At HEAD.** Still present (attacks.rs:1103)

### F-004 · Medium · The startup check skips x32 and most targets without a word

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-08
- **Location:** `crates/frt-escape/src/main.rs:226`

**Issue.** `--quick` has no x32 attempt, which the plan lists. The broker passes only `--quick`, so the abstract socket, TCP, host-PID kill, symlink, read-only FD, sealed region and `/other/true` checks are skipped. The report has no "skipped" count. A filter that lost its x32 kill passes the startup check.

**Evidence.** checks.rs:301 → `AttackContext` options stay `None` → the `if let Some` blocks in attacks.rs:198, 206, 275, 308, 462, 479, 674 do nothing → "0 breakouts".

All places: crates/frt-escape/src/main.rs:226-241; crates/frt-sandbox/src/checks.rs:301

**Fix.** Run `--x32` as a second short start; pass the targets; print skipped checks and fail on unexpected ones.

**Test.** A launcher without the x32 rule must be refused at startup.

**At HEAD.** Still present (main.rs `Mode::Quick`; checks.rs:364 passes only the mode)

### F-005 · Medium · Two advertised checks check nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-07  5
- **Location:** `crates/frt-escape/tests/escape.rs:548`

**Issue.** Two advertised checks check nothing.
- The D5 memfd test ends in `let _ = status;`, so executed, blocked, crashed and usage error all pass. Its comment says layers.rs verifies this path; layers.rs has no memfd code.
- The file header lists `--limit-cpu`, but no test runs it. Only the value of `cpu.weight` is compared (scope_and_bwrap.rs:227).

**Evidence.** All places: crates/frt-escape/tests/escape.rs:548-552, 7

**Fix.** Assert `memfd-exec-caveat-executed=57`. Run two `--limit-cpu` scopes with weights 100 and 1000 on one CPU and compare iterations.

**At HEAD.** Still present (escape.rs:600; `--limit-cpu` has no caller)

### F-006 · Low · Forbidden `clone` flags are refused by the kernel, not by the filter

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-03
- **Location:** `crates/frt-escape/src/attacks.rs:398`

**Issue.** The flags include `CLONE_FS`. The kernel itself rejects `CLONE_FS` with `NEWUSER` or `NEWNS` (EINVAL), and `NEWNET` without `CAP_SYS_ADMIN` (EPERM). Any -1 counts as blocked, so removing `FORBIDDEN_CLONE_FLAGS` from the filter is not noticed here. The sweep excludes `clone`. Only the simulator test (bpf.rs:731) covers it.

**Evidence.** All places: crates/frt-escape/src/attacks.rs:398-414

**Fix.** Use `expect_errno(EPERM)`, which separates filter from kernel for NEWUSER and NEWNS.

**Test.** A filter without the flag rule must fail `--layer seccomp`.

**At HEAD.** Still present (attacks.rs:400)

### F-007 · Low · The test of the mounts adds a flag that it should check

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-09
- **Location:** `crates/frt-escape/tests/layers.rs:99`

**Issue.** The test claims the exact production mounts but adds `--remount-ro /` itself. Production adds it separately (bwrap.rs:408). Without that line, `/tmp` is writable at the mount layer, Landlock hides it in full runs, and no test fails.

**Evidence.** All places: crates/frt-escape/tests/layers.rs:99-113

**Fix.** Move the flag into the shared helper, or assert it in `build_args`.

**At HEAD.** Fixed (bwrap.rs:558 asserts the flag)

### F-008 · Low · The suite may test an old launcher

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / —
- **Location:** `crates/frt-escape/tests/escape.rs:32`

**Issue.** `frt-launch` is taken from the target folder and only checked for existence. After an edit of profiles.rs, `cargo test -p frt-escape` runs the old launcher with the old filter.

**Evidence.** All places: crates/frt-escape/tests/escape.rs:32-43

**Fix.** Build the launcher from the test, or compare a build id.

**At HEAD.** Still present (escape.rs:40)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-escape+glue+frt-launch+frt-sandbox`: F-004 (The startup check skips x32 and most targets without a word)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The test of the memory limit passes without a limit); F-002 (The write test on package files fails for another reason); F-003 (The normal workload ignores unreadable package files); F-005 (Two advertised checks check nothing); F-006 (Forbidden `clone` flags are refused by the kernel, not by the filter); F-007 (The test of the mounts adds a flag that it should check); F-008 (The suite may test an old launcher)

## 6. High-leverage tests to add

1. Positive controls: run every attack without its layer and require that it succeeds. This finds F-002 and F-006.
2. Mutation run: remove `MemoryMax`, `FORBIDDEN_CLONE_FLAGS` and the x32 rule one at a time; each must fail a test.
3. Open every existing file under `/app` with `O_RDWR`, with exact errno per layer.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Behaviour of syscalls 335/336 on kernel 7.0 (SIGILL, EPROTO): taken from comments, nothing was run.
- Real `--quick` time and all pass counts.
