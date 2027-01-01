# Audit of `68bcc03` · sandbox implement phase G: release benchmarks, 60s idle wakeup check, results and spec updates

Commit of 2026-12-26, range `68bcc03^..68bcc03`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 3 Medium, 3 Low

The commit adds release benchmarks, a check of 60 idle seconds, the results document and the updates of both specs. It also lets the store start again on an existing database. All planned measurements exist, and two gates are asserted. The idle check also passes if the app or the store has ended (F-001), and the 5 ms gate of the flood is only printed (F-002). A store that was killed in its first start never opened again (F-003); `cf395c1` fixed that. The other findings are still open at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The idle check passes if the app or the store has ended | `crates/frt-broker/tests/bench_g.rs:590` |
| F-002 | Medium | The 5 ms limit during a flood is printed but not checked | `crates/frt-broker/tests/bench_g.rs:499` |
| F-003 | Medium | A store that is killed during its first start never opens again | `crates/frt-broker/src/store_host.rs:455` |
| F-004 | Low | The launch time includes the end of the app and its scope | `crates/frt-broker/tests/bench_g.rs:187` |
| F-005 | Low | The results call a failed second start a slow one | `plans/sandbox_broker_b1_results.md:141` |
| F-006 | Low | The results and a spec claim more than the tests show | `plans/sandbox_broker_b1_results.md:7` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sandbox` | `crates/frt-broker/src/store_host.rs` (25)<br>`crates/frt-broker/tests/bench_g.rs` (638)<br>`crates/frt-sandbox/src/landlock.rs` (12) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15 |
| `sub:docs` (low risk) | `plans/sandbox_broker_b1_results.md` (157)<br>`specs/frt_broker.md` (28)<br>`specs/frt_sandbox.md` (40) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sandbox_broker_b1_plan.md, section "11. G — Measure and decide", as of 68bcc03^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `bwrap` + `frt-launch` + small app (no scope), | `sub:frt-broker+frt-sandbox` | Met | — | `crates/frt-broker/tests/bench_g.rs:132-160` |
| R-02 | (step 1) full launch with `systemd-run --user --scope` + `bwrap` + `frt-launch` + listener handoff, | `sub:frt-broker+frt-sandbox` | Partial | F-004 | `crates/frt-broker/tests/bench_g.rs:162-197`; the measured time also contains the end of the app and of its scope |
| R-03 | (step 1) `frt-escape --quick` at broker startup, | `sub:frt-broker+frt-sandbox` | Met | — | `crates/frt-broker/tests/bench_g.rs:199-215` |
| R-04 | (step 1) sandboxed `frt-store` start, open and first query over the direct channel. | `sub:frt-broker+frt-sandbox` | Met | — | `crates/frt-broker/tests/bench_g.rs:217-327` |
| R-05 | **Syscall overhead:** compare a CPU/IPC workload inside the full `App` sandbox vs unsandboxed, and measure `USER_NOTIF` latency on 1,000 refused syscalls. | `sub:frt-broker+frt-sandbox` | Met | F-006 | `crates/frt-broker/tests/bench_g.rs:330-443`; the result shows no cost at all, and the document does not explain it |
| R-06 | **Idle wakeups:** broker + 1 idle app + 1 idle store over 60 s (via `/proc/<pid>/task/*/schedstat` and `voluntary_ctxt_switches`) — must be 0 wakeups and 0 processor time. | `sub:frt-broker+frt-sandbox` | Partial | F-001 | `crates/frt-broker/tests/bench_g.rs:515-624`; zero is asserted, but threads that ended are not noticed |
| R-07 | **Refused-syscall flood:** 1 flooding app + 1 honest app on the broker — measure honest-app latency and verify the flooder is stopped or throttled. | `sub:frt-broker+frt-sandbox` | Partial | F-002 | `crates/frt-broker/tests/bench_g.rs:445-505`; the stop of the flooder is asserted, the delay is only printed |
| R-08 | Write `sandbox_broker_b1_results.md`, and update [frt_sandbox.md] and [frt_broker.md] wherever anything differed. | `sub:frt-broker+frt-sandbox` | Partial | F-004, F-005, F-006 | All three documents were written, but some statements are wrong |
| R-09 | (step 6) `frt-escape --quick` takes more than **0.5 s** at broker startup, | `sub:frt-broker+frt-sandbox` | Met | — | `crates/frt-broker/tests/bench_g.rs:212-215` asserts the gate; reported median 49.3 ms |
| R-10 | (step 6) full app sandbox launch takes more than **100 ms** median (in which case switch from `systemd-run` subprocess to direct systemd D-Bus), | `sub:frt-broker+frt-sandbox` | Met | F-004 | `crates/frt-broker/tests/bench_g.rs:194-197` asserts the gate; reported median 48.8 ms, which is too high and so on the safe side |
| R-11 | (step 6) a hostile app flooding refused syscalls can delay an honest app's broker calls by more than **5 ms**, | `sub:frt-broker+frt-sandbox` | Partial | F-002 | The reported maximum is 3.75 ms, but no test requires less than 5 ms |
| R-12 | (step 6) any idle sandboxed process or the broker wakes up while idle, or | `sub:frt-broker+frt-sandbox` | Partial | F-001 | Zero wakeups are reported; the check can pass for a process that ended |
| R-13 | (step 6) any breakout in `frt-escape` succeeds. | `sub:frt-broker+frt-sandbox` | Unverified | — | The document reports 0 breakouts. I may not run the suite |
| R-14 | Exit check: every phase leaves all checks passing | `sub:frt-broker+frt-sandbox` | Unverified | — | I may not run any checks |
| R-15 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 68bcc03^:plans/sandbox_broker_b1_plan.md`) | `sub:frt-broker+frt-sandbox` | Partial | F-005, F-006 | `plans/sandbox_broker_b1_results.md:7`, `63`, `141` |

## 4. Canonical findings

### F-001 · Medium · The idle check passes if the app or the store has ended

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+frt-sandbox` / R-06, R-12
- **Location:** `crates/frt-broker/tests/bench_g.rs:590`

**Issue.** The check lists the threads of the app and of the store before and after the 60 seconds. It then adds up the differences only for the threads that are in the second list.
1. The store wakes up after 10 seconds, fails and ends.
2. Its cgroup is gone, so the second list is empty.
3. The sum for the store is 0 wakeups and 0 ns, and the check passes.
The same happens with a single thread that woke up, worked and ended within the 60 seconds. So the check does not notice the very events that it should find.

**Evidence.** `snapshot_cgroup_threads` returns an empty list if it cannot read the cgroup (`crates/frt-broker/tests/bench_g.rs:103-124`). Only the first lists must not be empty (`558-562`). The loop goes over `after` (`571-607`). Nothing asks afterwards whether the app and the store still run.

**Fix.** Require that both lists contain the same threads. Report a missing or a new thread as a failure.

**Test.** Kill the store in the middle of the 60 seconds. The check must fail.

**At HEAD.** Still present (crates/frt-broker/tests/bench_g.rs:593).

### F-002 · Medium · The 5 ms limit during a flood is printed but not checked

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-broker+frt-sandbox` / R-07, R-11
- **Location:** `crates/frt-broker/tests/bench_g.rs:499`

**Issue.** The plan says that the design must change if a flooding app can delay an honest app by more than 5 ms. The benchmark computes the maximum and only prints it. A run with 50 ms passes. The benchmarks of the launch and of `--quick` do assert their gates. The ordinary test does not help either: its comment promises a maximum below 5 ms, but it checks only the median and the 95th percentile. The benchmark also does not show that both apps worked at the same time. 200 honest calls of 34 µs take about 7 ms and 1,001 refused calls about 22 ms, so the honest app has probably finished before the broker kills the flooder.

**Evidence.** `crates/frt-broker/tests/bench_g.rs:499-505` against `194-197` and `212-215`. `crates/frt-broker/tests/b1.rs:302` and `329-332`. `crates/frt-broker/src/bin/frt-b1-app.rs:242-261` prints only the median, the 95th percentile and the maximum.

**Fix.** Assert that the largest value is below 5,000 µs. Let the honest app continue until the flooder was stopped.

**Test.** Add a delay of 10 ms to the path that answers refused calls. The benchmark must fail.

**At HEAD.** Still present (crates/frt-broker/tests/bench_g.rs:506-509, crates/frt-broker/tests/b1.rs:331).

### F-003 · Medium · A store that is killed during its first start never opens again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker+frt-sandbox` / R-04
- **Location:** `crates/frt-broker/src/store_host.rs:455`

**Issue.** The commit wants to make a second start possible. It creates the space and the role only if the role is missing. These are two separate commits of the database.
1. The first start commits `create_space`.
2. The process is killed before `set_role` is committed.
3. The next start finds no role and calls `create_space` again.
4. That fails with "space 7 exists", and the program ends. Every later start does the same.
Nobody can repair this without deleting the files. Before this commit every second start failed in this way, so the commit repairs only the case of a clean first start.

**Evidence.** `crates/frt-broker/src/store_host.rs:455-466` has the condition and both calls. `crates/frt-sync/src/ordered.rs:70-73` refuses a space that exists.

**Fix.** Check the space and the role separately, or create both in one transaction.

**Test.** Stop the store between the two commits, start it again on the same folder, and expect that it serves queries.

**At HEAD.** Fixed in `cf395c1` (`create_space` writes the space and the role of the owner in one transaction, crates/frt-store/src/own.rs:1141-1151).

### F-004 · Low · The launch time includes the end of the app and its scope

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-broker+frt-sandbox` / R-02, R-08, R-10
- **Location:** `crates/frt-broker/tests/bench_g.rs:187`

**Issue.** The benchmark stops the clock only after the app has ended and its scope is gone. Waiting for the scope starts `systemctl` several times. The results and the spec call the number of 48.8 ms the time of a full launch. The real launch is faster. The gate of 100 ms is still safe, because the error makes the number larger. But the plan uses this number to decide whether `systemd-run` is good enough, and later comparisons will start from a wrong value.

**Evidence.** `crates/frt-broker/tests/bench_g.rs:177-191` calls `proc.scoped.wait()` before `elapsed()`. `crates/frt-sandbox/src/systemd.rs:185-192` calls `ensure_scope_gone`. `plans/sandbox_broker_b1_results.md:12` and `150` and `specs/frt_broker.md:255` give the number without this remark.

**Fix.** Take the time when `spawn_sandboxed` returns, and measure the cleanup separately.

**Test.** None needed. The benchmark should print both times.

**At HEAD.** Still present (crates/frt-broker/tests/bench_g.rs:188, specs/frt_broker.md:335 and 443).

### F-005 · Low · The results call a failed second start a slow one

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-08, R-15
- **Location:** `plans/sandbox_broker_b1_results.md:141`

**Issue.** The document says that the store "called `set_role` unconditionally on reopen", and that this only caused more wakeups. In the code of `fb0ad1e` a second start never reached `set_role`. It failed before, at `create_space`, because the space existed. So phase F delivered a store that could not open its own database again, and the document does not say that.

**Evidence.** `git show 68bcc03^:crates/frt-broker/src/store_host.rs`, lines 455 to 460, calls `create_space` without a condition and returns its error. `crates/frt-sync/src/ordered.rs:70-73` refuses a space that exists.

**Fix.** Correct the text and name the fault.

**Test.** Start the broker twice on the same folder and run a query after each start.

**At HEAD.** Still present (plans/sandbox_broker_b1_results.md:141).

### F-006 · Low · The results and a spec claim more than the tests show

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-05, R-08, R-15
- **Location:** `plans/sandbox_broker_b1_results.md:7`

**Issue.** Some statements have no test behind them, and open points are not named.
- Line 63 says that the `memfd` case of D5 was "explicitly reproduced". The test accepts every result (`b22a105` "Two announced checks verify nothing").
- `specs/frt_broker.md` says that `CPUWeight` is verified. Nothing runs `--limit-cpu`, and only the number in `cpu.weight` is compared.
- The section about `--quick` does not say that it has no x32 attempt, although the plan requires one (`b22a105` "The startup check skips x32 and most targets without a word").
- The workload is 13 % faster in the sandbox than outside (208.21 ms against 239.17 ms, five runs each). The document gives both numbers without a comment. So the cost of the sandbox is not known yet.
- Line 7 says that every gate passed "with comfortable margin". The flood has 3.75 ms of 5 ms.

**Evidence.** `plans/sandbox_broker_b1_results.md:7`, `13`, `58`, `63`, `153-154`; `specs/frt_broker.md:331`; `crates/frt-escape/tests/escape.rs:552`; `crates/frt-escape/src/main.rs:226-241`.

**Fix.** Name the open points in the document. Repeat the comparison with alternating runs and more samples.

**Test.** None needed for the text.

**At HEAD.** Still present (plans/sandbox_broker_b1_results.md:7 and 63, specs/frt_broker.md:446).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:architecture`: F-005 (The results call a failed second start a slow one); F-006 (The results and a spec claim more than the tests show)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The idle check passes if the app or the store has ended); F-002 (The 5 ms limit during a flood is printed but not checked)
- `sub:frt-broker`: F-004 (The launch time includes the end of the app and its scope)

Nothing to do at HEAD: F-003

## 6. High-leverage tests to add

- Kill the store after each write of its first start, and start it again each time with the same `FixedConfig`.
- Run the idle check once with a store that is killed after 30 seconds, and once with an app that wakes up once. Both must fail.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- All measured numbers and the table of planted mistakes. The repository has no raw output, and I may not run the benchmarks.
- Whether the honest calls really end before the flooder is killed (F-002). I computed this from the reported numbers.
