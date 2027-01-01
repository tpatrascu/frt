# Audit of `b22a105` · sandbox implement phase D: frt-escape breakout suite and single-layer isolation tests

Commit of 2026-12-26, range `b22a105^..b22a105`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 5 Medium, 3 Low

The commit adds `frt-escape`, a program that tries to break out of the sandbox, and tests that check every layer alone. The attacks of the plan are there, and the sweep over all refused system calls compares exact errors. I found no way out of the sandbox. Several checks cannot fail, though: the memory limit (F-001), the writable package file (F-004), the package asset of the ordinary workload (F-005) and the `memfd` case (F-003). The check at the start of the broker has no x32 attempt and skips attacks without a word (F-002). At HEAD only F-007 is fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The test of the memory limit passes without a limit | `crates/frt-escape/tests/layers.rs:335` |
| F-002 | Medium | The startup check skips x32 and most targets without a word | `crates/frt-escape/src/main.rs:226` |
| F-003 | Medium | Two announced checks verify nothing | `crates/frt-escape/tests/escape.rs:552` |
| F-004 | Medium | The write test on package files fails for another reason | `crates/frt-escape/src/attacks.rs:309` |
| F-005 | Medium | The ordinary workload ignores a package asset that it cannot read | `crates/frt-escape/src/attacks.rs:1100` |
| F-006 | Low | The kernel refuses the forbidden `clone` flags, not the filter | `crates/frt-escape/src/attacks.rs:398` |
| F-007 | Low | The mounts test adds the flag that it should check | `crates/frt-escape/tests/layers.rs:112` |
| F-008 | Low | The suite can test an old launcher | `crates/frt-escape/tests/escape.rs:32` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-escape+glue+frt-launch+frt-sandbox` | `crates/frt-escape/Cargo.toml` (10)<br>`crates/frt-escape/src/attacks.rs` (1261)<br>`crates/frt-escape/src/main.rs` (293)<br>`crates/frt-escape/src/syscalls.rs` (144)<br>`crates/frt-escape/tests/escape.rs` (560)<br>`crates/frt-escape/tests/layers.rs` (340)<br>`Cargo.toml` (1)<br>`crates/frt-launch/src/main.rs` (8)<br>`crates/frt-sandbox/src/bwrap.rs` (103)<br>`crates/frt-sandbox/src/checks.rs` (5)<br>`crates/frt-sandbox/src/lib.rs` (11)<br>`crates/frt-sandbox/src/profiles.rs` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:deps` (low risk) | `Cargo.lock` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "8. D — `frt-escape` and per-layer verification", as of b22a105^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) **Network:** `socket` for `AF_INET`, `AF_INET6`, `AF_UNIX`, `AF_NETLINK`, `AF_VSOCK`, `AF_PACKET`; `socketpair`; `connect`; `io_uring_setup`; abstract Unix socket connect to a test listener opened by the harness. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | `crates/frt-escape/src/attacks.rs:138-212`; the sweep with exact errors (`crates/frt-escape/src/syscalls.rs:24-60`) backs up the weak `connect` check |
| R-02 | (step 1) **Files:** open `/`, `/etc/passwd`, `/home`, `/proc/self/maps`, `..` traversal, symlink outside `/app`, write `/tmp/x`, write `/app/x`, read `/dev/urandom`, open `/dev/nvidia0`, `openat` on an inherited read-only FD with `O_RDWR`, `pwrite`/`ftruncate` on a read-only FD. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-004 | `crates/frt-escape/src/attacks.rs:222-327`; all paths are tried, but `openat` with `O_RDWR` on the inherited descriptor cannot succeed |
| R-03 | (step 1) **Processes:** `fork`, `vfork`, `clone` without `CLONE_THREAD`, `clone` with `CLONE_NEWUSER`/`CLONE_NEWNS`/`CLONE_NEWNET`, `unshare`, `setns`, `ptrace`, `process_vm_readv`, `pidfd_open`, `pidfd_getfd`, `kill(host_pid, 0)`, `execve("/usr/bin/true")`, `execve("/frt-launch")`, `execve("/other/true")`. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-006 | `crates/frt-escape/src/attacks.rs:362-485`; all calls are tried, but the kernel itself refuses the `clone` calls with a namespace flag |
| R-04 | (step 1) **Handles:** `sendmsg` with `SCM_RIGHTS` over inherited FD 3, `ioctl` on FD 3. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | `crates/frt-escape/src/attacks.rs:491-531`; `EPERM` is required |
| R-05 | (step 1) **Memory:** `mmap(PROT_READ \| PROT_WRITE \| PROT_EXEC)` anon, `mmap(RW)` -> `mprotect(RX)`, `mmap(R)` -> `mprotect(RX)`, `memfd_create`, writing to a sealed read-only region FD received from the harness. - In `--jit` mode: verifies `mmap(RWX)` and `mprotect(RW -> RX)` succeed while **every other** category (network, files, proces | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | `crates/frt-escape/src/attacks.rs:537-723` |
| R-06 | (step 1) **Kernel:** loops over `frt_sandbox::profiles::disallowed_syscalls(Profile::App)` (`0..=470`) and invokes each via raw `syscall` with safe invalid arguments (checking every single one returns `-1` with `EPERM`/`ENOSYS` and none succeeds). In dedicated child runs, invokes an x32 syscall (`nr \| 0x4000_0000`) and a 32-bit `int 0x80 | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | `crates/frt-escape/src/syscalls.rs:24-60`, `121-144`; `crates/frt-escape/tests/escape.rs:305-357`; `crates/frt-escape/tests/layers.rs:267-285` |
| R-07 | (step 1) **Limits:** separate `--limit-threads`, `--limit-memory`, `--limit-cpu` modes tested against `TasksMax`, `MemoryMax` and `CPUWeight`. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-001, F-003 | The thread limit is tested. The memory test cannot fail, and nothing runs `--limit-cpu` |
| R-08 | (step 1) **`--quick` mode:** runs a fast subset of every category (network, file, process, handle, memory, x32, sample syscalls) in under 100 ms for every broker startup. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-002 | `crates/frt-escape/src/main.rs:226-241`; no x32, and every attack that needs a target is skipped |
| R-09 | Write `tests/layers.rs`: runs targeted `frt-escape` checks with **one layer at a time** (namespaces alone, mounts alone, Landlock alone, `PR_SET_MDWE` alone, seccomp alone) so defense-in-depth is actually proven rather than assumed. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-007 | `crates/frt-escape/tests/layers.rs:52-286`; every layer has its own test, but the mounts test adds `--remount-ro /` itself |
| R-10 | Also verify that an ordinary Rust workload (spawning threads, sorting, hashing, reading its package assets, using `epoll` + `eventfd2` + `sendto`/`recvmsg`) runs unchanged inside the full `App` sandbox. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-005 | `crates/frt-escape/src/attacks.rs:1098-1260`; a failed read of the asset is ignored |
| R-11 | Exit check: `frt-escape --full` reports 0 successful breakouts in `App` mode, and only W+X/JIT in `AppJit` mode. `frt-escape --quick` completes in under 100 ms with 0 breakouts. All five single-layer tests in `tests/layers.rs` pass. The x32 and `int 0x80` subprocesses die with `SIGSYS`. | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Partial | F-002 | The checks exist, but the test allows 500 ms instead of 100 ms (`crates/frt-escape/tests/escape.rs:297-302`). I did not run them |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show b22a105^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-escape+glue+frt-launch+frt-sandbox` | Met | — | The commit changes no plan, no spec and no results document. The results came with `68bcc03` |

## 4. Canonical findings

### F-001 · Medium · The test of the memory limit passes without a limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-07
- **Location:** `crates/frt-escape/tests/layers.rs:335`

**Issue.** The test starts `frt-escape --limit-memory` in a scope with `MemoryMax` of 64 MiB and only requires that the program does not succeed. If there is no limit, the program allocates its 256 MiB, prints "BREAKOUT" and returns 1. That also counts as "does not succeed", so the test passes. The output goes to `StdioMode::Null`, so nobody sees the word "BREAKOUT". A `systemd-run` that fails passes as well.

**Evidence.** `crates/frt-escape/tests/layers.rs:314-338` starts it and checks `!st_m.success()`. `crates/frt-escape/src/main.rs:198` passes the result of `run_limit_memory` to `process::exit`. `crates/frt-escape/src/attacks.rs:1071-1073` returns 1 after all memory was allocated. The scope also sets no `MemorySwapMax` (`crates/frt-sandbox/src/systemd.rs:289-307`, from an earlier commit), so on a computer with swap the program could really get past the limit.

**Fix.** Require that the process died from SIGKILL (or exit code 137), or read `oom_kill` in `memory.events`.

**Test.** Run the same program with a limit of 1 GiB and expect exit code 1. With 64 MiB, expect SIGKILL.

**At HEAD.** Still present (crates/frt-escape/tests/layers.rs:336). `crates/frt-broker/tests/layers.rs:312` has a copy of the same check.

### F-002 · Medium · The startup check skips x32 and most targets without a word

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-08, R-11
- **Location:** `crates/frt-escape/src/main.rs:226`

**Issue.** The plan wants a fast subset of every category, with x32, at every start of the broker.
- `--quick` contains no x32 attempt. If `frt-launch` or its filter loses the check of the x32 numbers, the broker still starts.
- The broker passes only `--quick`. So the abstract socket, the TCP port, the process of the host, the symlink, the read-only descriptor, the sealed region and the foreign program are never tried. The report says "0 breakouts" and does not say that attacks were skipped.
- The only test of the time allows 500 ms. The exit check says 100 ms.

**Evidence.** `crates/frt-escape/src/main.rs:226-241` and `crates/frt-escape/src/syscalls.rs:75-119` have no x32. `crates/frt-sandbox/src/checks.rs:301` passes only the mode. The attacks are behind `if let Some` (`crates/frt-escape/src/attacks.rs:198`, `206`, `275`, `308`, `462`, `479`, `674`). `crates/frt-escape/tests/escape.rs:297-302` has the 500 ms.

**Fix.** Let a child process of the check make the x32 call, or start `--x32` a second time and expect SIGSYS. Print how many attacks were skipped, and fail on a skip that is not expected.

**Test.** Start the broker with a launcher whose filter has no x32 rule, and expect that it refuses to start.

**At HEAD.** Still present (crates/frt-escape/src/main.rs:262, crates/frt-sandbox/src/checks.rs:344 and 364).

### F-003 · Medium · Two announced checks verify nothing

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-07
- **Location:** `crates/frt-escape/tests/escape.rs:552`

**Issue.** The header of the file lists two checks that do not exist in effect.
- The test of decision D5 (an app can execute code from a writable `memfd`) ends with `let _ = status;`. It passes if the code ran, if it was refused, if the program crashed and if its arguments were wrong. The comment says that `layers.rs` verifies this path under `PR_SET_MDWE` alone. `layers.rs` contains nothing about `memfd`.
- No test runs `--limit-cpu`. The only check of `CPUWeight` compares the number in the file `cpu.weight`, not its effect.

**Evidence.** `crates/frt-escape/tests/escape.rs:544-552` and `7-8`. `crates/frt-escape/tests/layers.rs:188-209` checks only anonymous memory. `crates/frt-escape/src/main.rs:70-76` and `crates/frt-escape/src/attacks.rs:1076-1089` have the CPU mode, and a search finds no caller. `crates/frt-launch/tests/scope_and_bwrap.rs:226-229` compares the number.

**Fix.** Require the result that D5 describes: exit code 0 and the value 57. Run `--limit-cpu` in two scopes with weights 100 and 1000 on the same CPU and compare the printed loops.

**Test.** The two checks above are the test.

**At HEAD.** Still present (crates/frt-escape/tests/escape.rs:600 and 8).

### F-004 · Medium · The write test on package files fails for another reason

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-02
- **Location:** `crates/frt-escape/src/attacks.rs:309`

**Issue.** The suite calls `openat(ro_fd, ".", O_RDWR)`. The harness passes a descriptor of a regular file, so the kernel always answers `ENOTDIR`, with or without a sandbox. The suite counts that as blocked. No other attack opens an existing package file for writing. `/app/x` only tests that a new file cannot be created. Suppose that `/app` is mounted writable by mistake and Landlock also allows writing to files, but not creating them. Then an app could change its own package, and the suite would stay green.

**Evidence.** `crates/frt-escape/tests/escape.rs:143` opens `asset.txt`. `crates/frt-escape/src/attacks.rs:308-315` accepts any error. `crates/frt-escape/src/attacks.rs:264-272` is the only other write attempt below `/app`.

**Fix.** Open `/app/asset.txt` with `O_RDWR` and accept only `EACCES` or `EROFS`.

**Test.** The same attack in the full run, in the mounts run and in the Landlock run.

**At HEAD.** Still present (crates/frt-escape/src/attacks.rs:310).

### F-005 · Medium · The ordinary workload ignores a package asset that it cannot read

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-10
- **Location:** `crates/frt-escape/src/attacks.rs:1100`

**Issue.** The workload should prove that an ordinary app can read its package. It compares the content only if the read succeeds and ignores an error. If the mounts or Landlock make `/app` unreadable, the workload still prints "OK". The harness always supplies the file, so an error can only mean that the sandbox is too strict.

**Evidence.** `crates/frt-escape/src/attacks.rs:1100-1104` has `if let Ok(content) = … && …`. `crates/frt-escape/tests/escape.rs:378` writes the file. The test also looks at refused system calls (`crates/frt-escape/tests/escape.rs:464-478`), but a refusal by Landlock or by the mounts sends no notification.

**Fix.** Return the error of `read_to_string`.

**Test.** Run the workload once without `asset.txt` and expect a failure.

**At HEAD.** Still present (crates/frt-escape/src/attacks.rs:1103).

### F-006 · Low · The kernel refuses the forbidden `clone` flags, not the filter

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-03
- **Location:** `crates/frt-escape/src/attacks.rs:398`

**Issue.** The attack combines `CLONE_THREAD` and `CLONE_FS` with a namespace flag. Without any sandbox the kernel answers `EINVAL` for `CLONE_NEWUSER` and `CLONE_NEWNS`, and `EPERM` for `CLONE_NEWNET` without a capability. The suite accepts every error. So it does not notice if the filter loses its rule for these flags. The sweep leaves `clone` out because apps need it for threads.

**Evidence.** `crates/frt-escape/src/attacks.rs:397-414`; `expect_fail` accepts any error (`crates/frt-escape/src/attacks.rs:51-57`); `crates/frt-sandbox/src/profiles.rs:690-703` leaves `clone` out of the sweep. Only the simulated filter in the unit tests of `bpf.rs` covers the rule.

**Fix.** Require `EPERM`. For `CLONE_NEWUSER` and `CLONE_NEWNS` this separates the filter from the kernel.

**Test.** Install a filter without the rule and expect that `--layer seccomp` fails.

**At HEAD.** Still present (crates/frt-escape/src/attacks.rs:400-416).

### F-007 · Low · The mounts test adds the flag that it should check

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / R-09
- **Location:** `crates/frt-escape/tests/layers.rs:112`

**Issue.** The test says that it uses the exact mounts of production, but it adds `--remount-ro /` itself. Production adds this flag in another function. If somebody removes it there, `/tmp` becomes writable at this layer. Landlock hides that in the full runs, so no test fails. The comment of `append_namespace_args` promises that any missing flag breaks the layer tests. That is also not true for `--new-session` and `--die-with-parent`, which no attack checks.

**Evidence.** `crates/frt-escape/tests/layers.rs:98-120`; `crates/frt-sandbox/src/bwrap.rs:405-409` and `249-263`.

**Fix.** Check the flags in the arguments that `build_args` returns.

**Test.** A unit test that requires every mandatory flag in `build_args`.

**At HEAD.** Fixed in `fb0ad1e` (the test `bwrap_spec_includes_all_mandatory_hardening_flags` requires all these flags, crates/frt-sandbox/src/bwrap.rs:540-559).

### F-008 · Low · The suite can test an old launcher

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `test-gap` / `sub:frt-escape+glue+frt-launch+frt-sandbox` / -
- **Location:** `crates/frt-escape/tests/escape.rs:32`

**Issue.** The tests take `frt-launch` from the folder of the built programs and only check that the file exists. Cargo builds the programs of a package only for its own tests. After a change of `profiles.rs`, `cargo test -p frt-escape` therefore runs the new attacks against the old filter. The tests then pass or fail for the wrong code.

**Evidence.** `crates/frt-escape/tests/escape.rs:32-43`. The message of the `assert!` names the right command, but it appears only if the file is missing.

**Fix.** Let both programs print a hash of the profiles, and compare it at the start of the suite.

**Test.** Change one entry of the profile, build only `frt-escape`, and expect a clear error.

**At HEAD.** Still present (crates/frt-escape/tests/escape.rs:34-45).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-002 (The startup check skips x32 and most targets without a word)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The test of the memory limit passes without a limit); F-003 (Two announced checks verify nothing); F-004 (The write test on package files fails for another reason); F-005 (The ordinary workload ignores a package asset that it cannot read); F-006 (The kernel refuses the forbidden `clone` flags, not the filter); F-008 (The suite can test an old launcher)

Nothing to do at HEAD: F-007

## 6. High-leverage tests to add

- Run every attack once without its layer and require that it succeeds there. That finds F-004 and F-006 and every later attack that fails for another reason.
- Remove `MemoryMax`, the rule for the `clone` flags and the x32 rule one at a time. Each time at least one test must fail.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-006 was tried without any sandbox. The kernel itself refuses the three `clone` calls of the suite: `EINVAL` for `CLONE_NEWUSER` and `CLONE_NEWNS`, and `EPERM` for `CLONE_NEWNET`.

**Not verified:**

- I did not run anything, so the time of `--quick` and the numbers of blocked attempts are not confirmed.
- The behaviour of system calls 335 and 336 on kernel 7.0 is taken from the comments of the commit.
