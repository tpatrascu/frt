# Audit of `216bbf7` · sandbox implement phase A: single-source syscall profiles and seccomp BPF compiler

Commit of 2026-12-26, range `216bbf7^..216bbf7`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The commit adds the crate `frt-sandbox` with the lists of allowed system calls and a small compiler for the seccomp filters. I followed the program of both filters instruction by instruction, and it is right: it checks the processor mode first, ends x32 calls, answers `clone3` with `ENOSYS`, allows `clone` only for threads, and refuses memory that is writable and executable. The list for apps has exactly the 54 calls of the spec. The main weakness is in the tests: they take their expected values from the tables that they should check (F-001). F-001 and F-002 are still open today, F-003 is fixed.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The tests compare the lists with themselves and miss a wrong entry | `crates/frt-sandbox/src/bpf.rs:775` |
| F-002 | Low | A comment promises long jumps that the assembler does not build | `crates/frt-sandbox/src/bpf.rs:223` |
| F-003 | Low | The list for the store contains guesses and lacks calls that it needs | `crates/frt-sandbox/src/profiles.rs:608` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sandbox+glue` | `crates/frt-sandbox/Cargo.toml` (9)<br>`crates/frt-sandbox/src/bpf.rs` (846)<br>`crates/frt-sandbox/src/doc_check.rs` (117)<br>`crates/frt-sandbox/src/lib.rs` (49)<br>`crates/frt-sandbox/src/profiles.rs` (818)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (7) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "5. A — Single-source syscall profiles and BPF filter builder", as of 216bbf7^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-sandbox` (`libc` only). | `sub:frt-sandbox+glue` | Met | — | crates/frt-sandbox/Cargo.toml:8-9, only `libc` |
| R-02 | (step 2) Each entry records `(syscall_nr, name, reason, rule)` where `rule` is `Allow`, `CloneThreadOnly`, `ErrNo(ENOSYS)`, or `DenyInFilter2`. | `sub:frt-sandbox+glue` | Met | — | `SyscallRule` and `SyscallEntry` (crates/frt-sandbox/src/profiles.rs:98-120) |
| R-03 | (step 2) Define `Profile::App` (the exact 54-call allowlist of [section 5], expanding `epoll_*` and `timerfd_*` explicitly), `Profile::AppJit` (same allowlist, `mdwe: false`), and `Profile::Store` (App allowlist plus `sendmsg`, `memfd_create`, and the minimal file syscalls verified in phase E). | `sub:frt-sandbox+glue` | Met | F-003 | All 54 calls equal section 5 of the sandbox spec (profiles.rs:141-541). `AppJit` differs only in `mdwe` (profiles.rs:36-41). The list for the store is preliminary, as the plan allows |
| R-04 | (step 2) Provide `disallowed_syscalls(profile)` iterating `0..=470` minus the profile's allowed numbers, consumed directly by `frt-escape`. | `sub:frt-sandbox+glue` | Met | — | `disallowed_syscalls` (profiles.rs:691-704) |
| R-05 | (step 2) Write a unit test (`doc_check.rs`) that checks every entry has a non-empty reason, no duplicate numbers, and prints/verifies the table for documentation. | `sub:frt-sandbox+glue` | Partial | F-001 | Reasons and duplicates are checked (crates/frt-sandbox/src/doc_check.rs:11-39). The check of the documentation compares the table with itself |
| R-06 | Write `bpf.rs`: - Emits x86_64 classic BPF (`sock_filter`) directly (no `libseccomp`): - Check `arch == AUDIT_ARCH_X86_64`, else `SECCOMP_RET_KILL_PROCESS`. - Check `(nr & 0x4000_0000) == 0` (block x32), else `SECCOMP_RET_KILL_PROCESS`. - For `SYS_clone3` -> `SECCOMP_RET_ERRNO \| ENOSYS`. - For `SYS_clone` -> verify `arg0_hi == 0 | `sub:frt-sandbox+glue` | Met | — | `build_filter1` and `build_filter2` (crates/frt-sandbox/src/bpf.rs:355-496) |
| R-07 | Exit check: The in-process BPF simulator agrees with `profiles.rs` on every syscall `0..=500`, kills non-x86_64 and x32 calls, returns `ENOSYS` for `clone3`, accepts only thread `clone` flags, and verifies Filter 1 + Filter 2 together match the exact profile allowlist with zero extra syscalls. | `sub:frt-sandbox+glue` | Partial | F-001 | All listed cases are tested (bpf.rs:598-845), but the flags of `clone` are tested against the constant that they should check |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 216bbf7^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-sandbox+glue` | Met | — | The commit changes no plan, no spec and no results document |

## 4. Canonical findings

### F-001 · Medium · The tests compare the lists with themselves and miss a wrong entry

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sandbox+glue` / R-05, R-07
- **Location:** `crates/frt-sandbox/src/bpf.rs:775`

**Issue.** Three tests take the expected value from the same table or constant that they check.
- Somebody removes `CLONE_NEWUSER` from `FORBIDDEN_CLONE_FLAGS`. The loop only visits bits that are still in the constant, so the test passes, and the filter lets the flag through.
- Somebody replaces `getpid` in `APP_ENTRIES` with `symlink`. The number stays 54, `symlink` is not among the 24 forbidden calls, and the test over all numbers follows the table.
- Somebody adds `prctl` or `execveat` to `STORE_EXTRA_ENTRIES`. No test has a number or a list for the store, and neither call is among the 24.
The file `doc_check.rs` says that it keeps the profile in agreement with the spec, but it never reads the spec. The test for the Markdown table looks for entries in a text that was made from the same entries, so it always holds.

**Evidence.** bpf.rs:775-777 uses `FORBIDDEN_CLONE_FLAGS & flag` as the condition. bpf.rs:638-649 takes `expected_rule` from `profile_entries`. doc_check.rs:43-72 has only the count and the 24 calls. doc_check.rs:100-116 compares `render_profile_markdown` with its own source.

**Fix.** Write the 54 names and the calls of the store as literal lists in the tests, or read the table of the spec. For `clone`, state which bits are allowed and check all 32.

**Test.** For each of the 32 bits that is not in a literal list of harmless flags, `PTHREAD_CLONE_FLAGS` with this bit must be refused.

**At HEAD.** Still present (crates/frt-sandbox/src/bpf.rs:1052-1055, crates/frt-sandbox/src/doc_check.rs). `frt-escape` now tries `CLONE_NEWUSER`, `CLONE_NEWNS` and `CLONE_NEWNET` by name (crates/frt-escape/src/attacks.rs:399-403), which covers a part of the first case.

### F-002 · Low · A comment promises long jumps that the assembler does not build

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sandbox+glue` / -
- **Location:** `crates/frt-sandbox/src/bpf.rs:223`

**Issue.** The comment says that `BpfAsm` inserts extra jumps if a distance exceeds 255. `finish` has no such code and panics instead. This is safe, because no wrong filter can result. But a profile that grows would stop the launcher, and the comment tells the developer that this cannot happen.

**Evidence.** bpf.rs:223-224 against `u8::try_from(rel).expect(..)` at bpf.rs:335-340. `BPF_JMP_JA` is only used in the simulator (bpf.rs:521).

**Fix.** Correct the comment.

**Test.** Build the filters of all profiles and check that the longest jump leaves some room below 255.

**At HEAD.** Still present (crates/frt-sandbox/src/bpf.rs:226 and 339-343).

### F-003 · Low · The list for the store contains guesses and lacks calls that it needs

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sandbox+glue` / R-03
- **Location:** `crates/frt-sandbox/src/profiles.rs:608`

**Issue.** The entries for the store were not taken from a real run, but their `reason` texts read like facts. The list has `unlinkat`, `renameat`, `renameat2` and `mkdirat`. The functions of Rust's `std::fs` use `unlink`, `rename`, `mkdir` and `readlink` on x86_64, and these four are missing. A store with this profile would get `EPERM` when fdb creates its first folder. No program uses the profile yet, and the plan leaves the check to phase E, so this is only Low.

**Evidence.** profiles.rs:607-634. Commit `fa3fb66` replaced these entries after a run under `strace` and named `rename`, `mkdir` and `readlink` as verified.

**Fix.** Take the list from a recorded run, and mark entries as assumed until then.

**Test.** Open, fill, clean up and reopen a real store under the filter.

**At HEAD.** Fixed in `fa3fb66` (the list comes from `strace`, and the four calls are in it).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The tests compare the lists with themselves and miss a wrong entry)
- `dom:architecture`: F-002 (A comment promises long jumps that the assembler does not build)

Nothing to do at HEAD: F-003

## 6. High-leverage tests to add

- Load both filters in a child process and compare the answers of the real kernel with `eval_stack` for all numbers and for random arguments of `clone`, `mmap` and `mprotect`.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- I evaluated the filters by reading. Whether the kernel accepts and runs them in the same way was not tried in this commit.
