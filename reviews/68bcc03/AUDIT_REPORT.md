# Audit of `68bcc03` · sandbox implement phase G: release benchmarks, 60s idle wakeup check, results and spec updates

Commit of 2026-12-26, range `68bcc03^..68bcc03`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium, 2 Low

The measurements cover the planned cases, and idle processor time and wakeups are asserted as zero. The commit also corrects the start on an existing database of `fb0ad1e`, but only for a clean first start (F-001). The limit of 5 ms during a flood, which decides about the design, is printed and not asserted (F-002).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A store that is killed during its first start never opens again | `crates/frt-broker/src/store_host.rs:455` |
| F-002 | Medium | The 5 ms limit during a flood is printed, not asserted | `crates/frt-broker/tests/bench_g.rs:499` |
| F-003 | Low | The launch time includes the end of the app | `crates/frt-broker/tests/bench_g.rs:187` |
| F-004 | Low | The results describe a failed restart as a delay | `plans/sandbox_broker_b1_results.md:141` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sandbox` | `crates/frt-broker/src/store_host.rs` (25)<br>`crates/frt-broker/tests/bench_g.rs` (638)<br>`crates/frt-sandbox/src/landlock.rs` (12) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15 |
| `sub:docs` (low risk) | `plans/sandbox_broker_b1_results.md` (157)<br>`specs/frt_broker.md` (28)<br>`specs/frt_sandbox.md` (40) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "11. G — Measure and decide", as of 68bcc03^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `bwrap` + `frt-launch` + small app (no scope), | `sub:frt-broker+frt-sandbox` | Met | — | tests/bench_g.rs:132-159 |
| R-02 | (step 1) full launch with `systemd-run --user --scope` + `bwrap` + `frt-launch` + listener handoff, | `sub:frt-broker+frt-sandbox` | Partial | F-003 | :175-191 |
| R-03 | (step 1) `frt-escape --quick` at broker startup, | `sub:frt-broker+frt-sandbox` | Met | — | :199-215 |
| R-04 | (step 1) sandboxed `frt-store` start, open and first query over the direct channel. | `sub:frt-broker+frt-sandbox` | Met | — | :252-327 |
| R-05 | **Syscall overhead:** compare a CPU/IPC workload inside the full `App` sandbox vs unsandboxed, and measure `USER_NOTIF` latency on 1,000 refused syscalls. | `sub:frt-broker+frt-sandbox` | Met | — | :330-443 |
| R-06 | **Idle wakeups:** broker + 1 idle app + 1 idle store over 60 s (via `/proc/<pid>/task/*/schedstat` and `voluntary_ctxt_switches`) — must be 0 wakeups and 0 processor time. | `sub:frt-broker+frt-sandbox` | Met | — | :515-624, asserts 0 wakeups and 0 CPU |
| R-07 | **Refused-syscall flood:** 1 flooding app + 1 honest app on the broker — measure honest-app latency and verify the flooder is stopped or throttled. | `sub:frt-broker+frt-sandbox` | Partial | F-002 | :445-505 |
| R-08 | Write `sandbox_broker_b1_results.md`, and update [frt_sandbox.md] and [frt_broker.md] wherever anything differed. | `sub:frt-broker+frt-sandbox` | Met | — | plans/sandbox_broker_b1_results.md, both specs |
| R-09 | (step 6) `frt-escape --quick` takes more than **0.5 s** at broker startup, | `sub:frt-broker+frt-sandbox` | Unverified | — | :212, :194, :616-623 |
| R-10 | (step 6) full app sandbox launch takes more than **100 ms** median (in which case switch from `systemd-run` subprocess to direct systemd D-Bus), | `sub:frt-broker+frt-sandbox` | Unverified | — | :212, :194, :616-623 |
| R-11 | (step 6) a hostile app flooding refused syscalls can delay an honest app's broker calls by more than **5 ms**, | `sub:frt-broker+frt-sandbox` | Partial | F-002 | printed, not asserted |
| R-12 | (step 6) any idle sandboxed process or the broker wakes up while idle, or | `sub:frt-broker+frt-sandbox` | Unverified | — | :212, :194, :616-623 |
| R-13 | (step 6) any breakout in `frt-escape` succeeds. | `sub:frt-broker+frt-sandbox` | Unverified | — | — |
| R-14 | Exit check: every phase leaves all checks passing | `sub:frt-broker+frt-sandbox` | Unverified | — | — |
| R-15 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 68bcc03^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-broker+frt-sandbox` | Partial | — | D |

## 4. Canonical findings

### F-001 · Medium · A store that is killed during its first start never opens again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / —
- **Location:** `crates/frt-broker/src/store_host.rs:455`

**Issue.** `create_space` and `set_role` are two separate commits, but only the role is checked. If the store is killed between them, every later start finds no role, calls `create_space`, gets "space 7 exists" and exits. The database stays unusable. Also, `seed_demo: true` on an existing database always fails: `seed_demo_rows` creates space 8 again (:178-180).

**Evidence.** :459 → :461 → ordered.rs:70 → exit 1.

All places: crates/frt-broker/src/store_host.rs:455-470

**Fix.** Check space and role separately; seed only a new database.

**Test.** Kill between the calls; restart with the same `FixedConfig`.

**At HEAD.** First part fixed (`create_space` alone, store_host.rs:1076-1080). Seeding is still called unconditionally (:1082); its content at HEAD not checked

### F-002 · Medium · The 5 ms limit during a flood is printed, not asserted

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+frt-sandbox` / R-07, R-11
- **Location:** `crates/frt-broker/tests/bench_g.rs:499`

**Issue.** The 5 ms gate is only printed. A run with 50 ms maximum passes, although the plan makes this a reason to change the design.

**Evidence.** All places: tests/bench_g.rs:499-505

**Fix.** Assert `flood_maxs[4] < 5_000`.

**Test.** A delay in the listener path must fail it.

**At HEAD.** Not checked

### F-003 · Low · The launch time includes the end of the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:frt-broker+frt-sandbox` / R-02, R-10
- **Location:** `crates/frt-broker/tests/bench_g.rs:187`

**Issue.** "full launch" also times app exit and scope cleanup: `wait()` runs `systemctl show` (systemd.rs:185-192). 48.8 ms is therefore not the launch time given in specs/frt_broker.md. The error is on the safe side.

**Evidence.** All places: tests/bench_g.rs:187-188

**Fix.** Stop the clock after `spawn_sandboxed`.

**Test.** None needed.

**At HEAD.** Not checked

### F-004 · Low · The results describe a failed restart as a delay

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `missing-req` / `sub:docs` / R-15
- **Location:** `plans/sandbox_broker_b1_results.md:141`

**Issue.** It describes the old reopen problem as a delay and extra wakeups. By the code of fb0ad1e, reopening failed completely at `create_space`, before `set_role`. That fault is not recorded.

**Fix.** Correct the text.

**At HEAD.** Not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-004 (The results describe a failed restart as a delay)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker+frt-sandbox`: F-001 (A store that is killed during its first start never opens again); F-003 (The launch time includes the end of the app)
- `dom:testing`: F-002 (The 5 ms limit during a flood is printed, not asserted)

## 6. High-leverage tests to add

1. Kill the store at each write of its first start, then reopen.
2. Restart with an identical `FixedConfig`, including `seed_demo`.
3. Flood gate on the maximum, with a check that flood and honest calls overlap.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - All measured numbers and the "18 / 18 mutations" table: no logs or scripts in the permitted directories.
- The landlock.rs change (`& handled_fs`) looks harmless; not run.
