# Audit of `216bbf7` · sandbox implement phase A: single-source syscall profiles and seccomp BPF compiler

Commit of 2026-12-26, range `216bbf7^..216bbf7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The filter was evaluated by hand and is right: the architecture is checked first, x32 is ended, all forbidden flags of `clone` are refused, and an overlong jump stops the build instead of jumping wrong. The 54 calls equal the list in the spec.

The tests take their expected values from the tables that they should check, so removing a rule would pass (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The tests compare the profile with itself | `crates/frt-sandbox/src/bpf.rs:774` |
| F-002 | Low | The list for the store was assumed and misses calls it needs | `crates/frt-sandbox/src/profiles.rs:608` |
| F-003 | Low | A comment promises long jumps that are not built | `crates/frt-sandbox/src/bpf.rs:223` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sandbox+glue` | `crates/frt-sandbox/Cargo.toml` (9)<br>`crates/frt-sandbox/src/bpf.rs` (846)<br>`crates/frt-sandbox/src/doc_check.rs` (117)<br>`crates/frt-sandbox/src/lib.rs` (49)<br>`crates/frt-sandbox/src/profiles.rs` (818)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (7) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "5. A — Single-source syscall profiles and BPF filter builder", as of 216bbf7^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-sandbox` (`libc` only). | `sub:frt-sandbox+glue` | Met | — | crates/frt-sandbox/Cargo.toml |
| R-02 | (step 2) Each entry records `(syscall_nr, name, reason, rule)` where `rule` is `Allow`, `CloneThreadOnly`, `ErrNo(ENOSYS)`, or `DenyInFilter2`. | `sub:frt-sandbox+glue` | Met | — | profiles.rs `SyscallRule`, `SyscallEntry` |
| R-03 | (step 2) Define `Profile::App` (the exact 54-call allowlist of [section 5], expanding `epoll_*` and `timerfd_*` explicitly), `Profile::AppJit` (same allowlist, `mdwe: false`), and `Profile::Store` (App allowlist plus `sendmsg`, `memfd_create`, and the minimal file syscalls verified in phase E). | `sub:frt-sandbox+glue` | Met | F-002 | profiles.rs:144-536 |
| R-04 | (step 2) Provide `disallowed_syscalls(profile)` iterating `0..=470` minus the profile's allowed numbers, consumed directly by `frt-escape`. | `sub:frt-sandbox+glue` | Met | — | profiles.rs `disallowed_syscalls` (its consumer comes later) |
| R-05 | (step 2) Write a unit test (`doc_check.rs`) that checks every entry has a non-empty reason, no duplicate numbers, and prints/verifies the table for documentation. | `sub:frt-sandbox+glue` | Partial | F-001 | doc_check.rs |
| R-06 | Write `bpf.rs`: - Emits x86_64 classic BPF (`sock_filter`) directly (no `libseccomp`): - Check `arch == AUDIT_ARCH_X86_64`, else `SECCOMP_RET_KILL_PROCESS`. - Check `(nr & 0x4000_0000) == 0` (block x32), else `SECCOMP_RET_KILL_PROCESS`. - For `SYS_clone3` -> `SECCOMP_RET_ERRNO \| ENOSYS`. - For `SYS_clone` -> verify `arg0_hi == 0 | `sub:frt-sandbox+glue` | Met | — | bpf.rs `build_filter1`, `build_filter2` |
| R-07 | Exit check: The in-process BPF simulator agrees with `profiles.rs` on every syscall `0..=500`, kills non-x86_64 and x32 calls, returns `ENOSYS` for `clone3`, accepts only thread `clone` flags, and verifies Filter 1 + Filter 2 together match the exact profile allowlist with zero extra syscalls. | `sub:frt-sandbox+glue` | Partial | F-001 | bpf.rs:774-786 |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 216bbf7^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-sandbox+glue` | n/a | — | — |

## 4. Canonical findings

### F-001 · Medium · The tests compare the profile with itself

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sandbox+glue` / R-05, R-07
- **Location:** `crates/frt-sandbox/src/bpf.rs:774`

**Issue.** The tests take their expected values from the constants and tables they should check.
Failure scenarios: (1) Delete `CLONE_NEWUSER` from `FORBIDDEN_CLONE_FLAGS` (bpf.rs:79). The loop visits only bits still in the constant, so all tests pass and `clone(CLONE_THREAD|CLONE_NEWUSER)` passes the filter. (2) Replace `getpid` in `APP_ENTRIES` with a call missing from the deny list, such as `symlink`. The count stays 54, the simulator test follows the table, and the Markdown test compares the table with itself.
doc_check.rs claims to keep the profile "synchronized with `specs/frt_sandbox.md#5`", but never reads the spec.

**Evidence.** All places: crates/frt-sandbox/src/bpf.rs:774-786; doc_check.rs:1-2, 42-44, 100

**Fix.** Literal lists in the tests: the 54 names (or parse the spec table), and an allowlist of permitted `clone` bits checked for all 32 bits.

**Test.** For each bit outside the pthread flags and an explicit harmless set, `PTHREAD_CLONE_FLAGS | bit` must be denied.

**At HEAD.** Still present (bpf.rs:1052-1055; no spec comparison in doc_check.rs). `frt-escape` (attacks.rs:400-402) now names `CLONE_NEWUSER`, `CLONE_NEWNS` and `CLONE_NEWNET` literally, which covers part of case 1.

### F-002 · Low · The list for the store was assumed and misses calls it needs

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sandbox+glue` / R-03
- **Location:** `crates/frt-sandbox/src/profiles.rs:608`

**Issue.** The Store list was written from assumption, but its `reason` texts state needs as fact. It allows `renameat`, `renameat2`, `mkdirat` and `unlinkat`. Rust `std::fs` with glibc on x86_64 uses `rename`, `mkdir`, `unlink` and `readlink`, which are missing. A store under this profile would get `EPERM` on fdb's first `mkdir` or `rename`. No caller exists yet, and the plan leaves verification to phase E.

**Evidence.** All places: crates/frt-sandbox/src/profiles.rs:608-629

**Fix.** Take the list from a trace.

**Test.** Run a real store under the filter.

**At HEAD.** Fixed (fa3fb66, phase E)

### F-003 · Low · A comment promises long jumps that are not built

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sandbox+glue` / —
- **Location:** `crates/frt-sandbox/src/bpf.rs:223`

**Issue.** The comment says `BpfAsm` emits `BPF_JMP_JA` trampolines for jumps over 255. `finish()` has no such code and panics. That is safe, but a growing profile would panic the launcher.

**Fix.** Correct the comment.

**Test.** Build every profile and assert a margin.

**At HEAD.** Still present (bpf.rs:226)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The tests compare the profile with itself)
- `sub:frt-sandbox+glue`: F-002 (The list for the store was assumed and misses calls it needs)
- `dom:architecture`: F-003 (A comment promises long jumps that are not built)

## 6. High-leverage tests to add

1. Literal 54-name list, or a parse of the spec table, compared with `APP_ENTRIES`.
2. All 32 `clone` bits against an explicit allowlist, plus random 64-bit values compared with a reference function.
3. Load both filters in a child process and compare real kernel results with `eval_stack`.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Possible design gap, not a deviation from the plan: an app holding a writable shared buffer (memfd) might map it once writable and once `PROT_READ|PROT_EXEC`. The filter rejects only W+X in one call. I did not check whether `PR_SET_MDWE` or a seal prevents this.
- Behaviour in the real kernel; I evaluated the program by reading only.
