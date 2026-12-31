# Audit of `a3d1c2d` · sandbox implement phase B: Landlock ABI 8, seccomp listener, and frt-launch

Commit of 2026-12-26, range `a3d1c2d^..a3d1c2d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium

The launcher applies its layers in the planned order, every error ends it, and a missing answer stops the start. The rules for the package, the database and scoped signals match the plan.

Three points remain, all still open today: the broker counts refused calls in a map that a hostile app can grow (F-001), a test that cannot fail guards the production launcher (F-002), and apps may start every program below `/usr/lib` (F-003).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An app can grow the memory of the broker with invented call numbers | `crates/frt-sandbox/src/listener.rs:251` |
| F-002 | Medium | The test for the bypass flags also passes if they are accepted | `crates/frt-launch/tests/launch.rs:328` |
| F-003 | Medium | Apps may start every program below `/usr/lib`, not only themselves | `crates/frt-sandbox/src/landlock.rs:63` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-launch+frt-sandbox+glue` | `crates/frt-launch/Cargo.toml` (20)<br>`crates/frt-launch/src/main.rs` (302)<br>`crates/frt-launch/tests/launch.rs` (355)<br>`crates/frt-sandbox/src/landlock.rs` (333)<br>`crates/frt-sandbox/src/lib.rs` (57)<br>`crates/frt-sandbox/src/listener.rs` (546)<br>`Cargo.toml` (2) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |
| `sub:deps` (low risk) | `Cargo.lock` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "6. B — `frt-launch`", as of a3d1c2d^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) Queries `landlock_create_ruleset(NULL, 0, VERSION)`. Requires ABI >= 6 (scopes); uses all ABI 8 flags (`FS` including `TRUNCATE` and `IOCTL_DEV`, `NET` `BIND_TCP \| CONNECT_TCP`, `SCOPE` `ABSTRACT_UNIX_SOCKET \| SIGNAL`), gracefully masking only flags above the running kernel's ABI if needed and reporting the detected ABI. | `sub:frt-launch+frt-sandbox+glue` | Met | — | crates/frt-sandbox/src/landlock.rs:139-189, 236-270 (ABI returned by `apply`, though frt-launch ignores it) |
| R-02 | (step 1) Rules for `App` / `AppJit`: - `/usr/lib` (and `/usr/lib64` if present): `READ_FILE \| READ_DIR \| EXECUTE` - `/etc/ld.so.cache`: `READ_FILE` - `/dev/null`: `READ_FILE \| WRITE_FILE` - `/app` (package directory): `READ_FILE \| READ_DIR` - `/app/bin/app` (target executable): `READ_FILE \| EXECUTE` - **Not** `/frt-launch` (so the app ca | `sub:frt-launch+frt-sandbox+glue` | Met | F-003 | landlock.rs:277-298. The plan's rule contradicts the spec |
| R-03 | (step 1) Rules for `Store`: same library/null/target rules, plus `/db` with full file/dir read-write-create-remove-truncate rights (`IOCTL_DEV` and `EXECUTE` still omitted on `/db`). | `sub:frt-launch+frt-sandbox+glue` | Met | — | landlock.rs:72-80, 247-252, 293-295. No test in this commit applies the Store rules |
| R-04 | (step 1) Support test-only flags (`--no-landlock`, `--no-seccomp`, `--no-mdwe`) compiled behind a test/dev feature or gated strictly to non-broker tests so phase D can verify each layer independently. | `sub:frt-launch+frt-sandbox+glue` | Met | F-002 | crates/frt-launch/Cargo.toml `test-layer-bypass`; main.rs:128-133. The test that guards it proves nothing |
| R-05 | Create `crates/frt-launch` (~300 lines, `libc` + `frt-sandbox`): - Parses fixed, non-ambiguous arguments: profile (`app` \| `app-jit` \| `store`), `keep-fds` count (e.g. FD 3), optional `boot-fd` (FD 4 for listener handoff), target path (`/app/bin/app`), and target argv. - Strict startup sequence, aborting immediately on any error | `sub:frt-launch+frt-sandbox+glue` | Met | — | main.rs:189-302. Order is close_range, NNP, Landlock, MDWE, Filter 1, handoff, Filter 2, execve. Every error path ends in `_exit(126)`. EOF instead of an ack aborts, which is stricter than the plan |
| R-06 | Exit check: Spawning a small Rust program with threads via `frt-launch` succeeds; threads start (`clone3 -> ENOSYS` falls back to `clone`), `sendto` on FD 3 works, `env` is empty, stray FD 7 opened before launch is closed (`EBADF`), `sendmsg` returns `EPERM`, `socket` traps to the listener FD, and `execve` of another mounted binary returns `EACCES`. | `sub:frt-launch+frt-sandbox+glue` | Partial | F-003 | crates/frt-launch/tests/launch.rs:47-191. "`execve` of another mounted binary returns EACCES" is false for binaries under `/usr/lib` |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show a3d1c2d^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-launch+frt-sandbox+glue` | Met | F-002 | No plan, spec or results change in this commit. The later results file (HEAD plans/sandbox_broker_b1_results.md:37) cites the test of finding F-002 as proof |

## 4. Canonical findings

### F-001 · Medium · An app can grow the memory of the broker with invented call numbers

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-launch+frt-sandbox+glue` / —
- **Location:** `crates/frt-sandbox/src/listener.rs:251`

**Issue.** The broker-side `counts: BTreeMap<u32, u64>` is keyed by the raw syscall number, which the app chooses. An app calls `syscall(n)` with a new `n` each time, just under 1,000 per second. The flood guard never trips and `WarnDistinct` fires only once. The trusted broker gains about 86 million entries a day, roughly 2 GB (estimate). With `max_per_second = None` there is no bound on the rate at all.

**Evidence.** Seccomp runs before the kernel's range check → any number not in the list and without bit 30 gets USER_NOTIF (bpf.rs default action) → `drain_and_deny` :176-177 → `record` :253 inserts; the limit check at :265 is only `> limit`.

All places: crates/frt-sandbox/src/listener.rs:251-253 (map at :216)

**Fix.** Put numbers above `MAX_TESTED_SYSCALL_NR` in one "other" bucket, or cap the map size.

**Test.** Record 1,000,000 distinct numbers at 900/s of simulated time and assert the map stays bounded.

**At HEAD.** Still present (listener.rs:263; caller frt-broker/src/serve.rs `listener_event`)

### F-002 · Medium · The test for the bypass flags also passes if they are accepted

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-launch+frt-sandbox+glue` / R-04
- **Location:** `crates/frt-launch/tests/launch.rs:328`

**Issue.** `test_production_launcher_rejects_bypass_flags` also passes with a launcher that ACCEPTS `--no-landlock`, `--no-mdwe` and `--no-seccomp`. The target is the test binary itself without arguments. If the flag is accepted, that binary runs `main` inside the sandbox, tries to spawn frt-launch again, panics and exits 101. The test only checks `!success()`.

**Evidence.** :331-334 → accepted flag → execve(self_exe) → main :351 → `Command::output` :335 fails (seccomp refuses the pipes, or Landlock refuses the exec under `--no-seccomp`) → `.expect` panics → non-zero → assert :336 holds.

All places: crates/frt-launch/tests/launch.rs:328-341

**Fix.** Assert exit code 126 and stderr containing `unknown option`.

**Test.** The same test against a build with the feature on must fail.

**At HEAD.** Still present (launch.rs:328)

### F-003 · Medium · Apps may start every program below `/usr/lib`, not only themselves

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-launch+frt-sandbox+glue` / R-02, R-06
- **Location:** `crates/frt-sandbox/src/landlock.rs:63`

**Issue.** `FS_EXECUTE` is granted on all of `/usr/lib`, which is also mounted. An app can execve any program there. This computer has 971 executable non-`.so` files there, including `/usr/lib/cargo/bin/coreutils/*`. specs/frt_sandbox.md says "Landlock allows executing one file" and "Executes programs: Only itself"; plan D2 says no host executables exist in the mount namespace. Landlock, seccomp, NNP and MDWE stay in force, so this is not an escape by itself.

**Evidence.** `add_path_rule("/usr/lib", READ|DIR|EXECUTE)` :278 → execve is allowed in Filter 1 → the kernel permits it. The test tries only `/usr/bin/true` (launch.rs:143).

All places: crates/frt-sandbox/src/landlock.rs:63, 278-281

**Fix.** Grant EXECUTE only on the resolved ELF loader; library mapping does not need it. Correct the plan too, since it prescribes this rule.

**Test.** Execve of an existing ELF under `/usr/lib` must return EACCES.

**At HEAD.** Still present (landlock.rs:63, 322). frt-escape also tries no path under `/usr/lib` (attacks.rs:469-484)

**Checked.** Such programs exist here, for example in `/usr/lib/cargo/bin/coreutils/`. All other layers stay in force for them.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (An app can grow the memory of the broker with invented call numbers); F-003 (Apps may start every program below `/usr/lib`, not only themselves)
- `dom:testing`: F-002 (The test for the bypass flags also passes if they are accepted)

## 6. High-leverage tests to add

1. Distinct-number storm against `SyscallTracker` with a bound on memory (F-001).
2. Bypass flags: exit code 126 plus message, and a counter-check with the feature on (F-002).
3. From inside the sandbox, execve every executable file found under the mounts; only the target and the loader may start (F-003).

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - None that affect the findings. I did not run any of the code.
