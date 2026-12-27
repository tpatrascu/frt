# Results: broker, step B3

Results of the [plan](broker_b3_plan.md). Measured on 2026-12-27 in the same virtual machine as [B2](broker_b2_results.md), debug build unless noted.

## Decision

**Keep the design. One limit is still slightly exceeded:** with all loads at the same time, about 1 of 30,000 answers to an honest app takes more than 5 ms, at most 6.4 ms. The broker no longer causes this by blocking. The app and the broker [wait for a processor](#why-an-answer-can-take-longer). One [wakeup in an idle minute](#hidden-and-idle) has no explanation yet.

| Limit of [section 12](broker_b3_plan.md#12-h--measure-and-decide) | Measured | Verdict |
| --- | --- | --- |
| 20 hidden apps use no processor time | 0 ns in 60 s | Holds |
| 20 hidden apps do not wake up | 0 wakeups of any app in 60 s | Holds |
| A hostile app runs at most 120 ms after it was hidden | 101 ms, longest of 200. 107 ms in an earlier run | Holds |
| Showing an app until the first answer of its store: 16 ms median | 0.4 ms | Holds |
| First request with a stopped store: 150 ms median | 59 ms | Holds |
| Saving again after the store was killed: 300 ms median | 90 ms | Holds |
| Revoking during an offer: 100 ms median | 13 to 15 ms in four runs, but 91 ms in one | Holds |
| An honest app's reply is delayed by at most 5 ms | 3.6 ms with one load at a time. With all at once **6.4 ms**, 5 of 146,668 answers over 5 ms | **Exceeded** |
| Nothing wakes up while idle | 0 wakeups in 60 s, but 1 in one of 7 runs | Holds, with [one exception](#hidden-and-idle) |

| Phase | Status |
| --- | --- |
| [A](#a--notice-exits-and-stop-quickly) | Done |
| [B](#b--offers-next-to-the-worker) | Done |
| [C](#c--stores-on-demand-idle-stop-and-restart) | Done |
| [D](#d--suspend-freeze-resume-and-stop) | Done |
| [E](#e--limits-background-and-memory-pressure) | Done |
| [F](#f--app-crashes-and-status) | Done |
| [G](#g--end-to-end-tests-and-planted-mistakes) | Done |
| [H](#h--measurements) | Done. One limit is exceeded, see [Decision](#decision) |

## A — Notice exits and stop quickly

- **The loop no longer spins.** It answers a call with `Timeout` after 30 s. With a frozen store, the loop used 999 ms of processor time per second before the fix, and less than 5 ms after it. If the store answers later, nobody gets a channel.
- **Every exit is noticed through a `pidfd`,** with its reason. For exit codes 0 and 1, an invalid memory access and `SIGKILL`, the broker knew the reason within 50 ms. Too much memory was told apart from a crash in 5 of 5 runs, without a check of the time.
- **An app that closes its channel to the broker** is killed after 1 s, a store after 10 s.
- **`AppCloses` grants** end with the last process of the app.
- **Ending a process** uses `cgroup.kill`. `systemctl` is only needed if a process has no scope yet. On shutdown, all processes are killed at once instead of one after another.
- **The state of the loop is one struct now.** Its functions took up to 12 arguments, and phases C to F add more state.

**Not in the plan: no more core dumps.** After a crash, the kernel gave the whole memory of the app to the crash handler of the system (Apport), outside the sandbox. This also held up the end of the process by about 0.1 s. `frt-launch` now sets the limit for core dumps to 1, which stops this. A limit of 0 does not, if the dump goes to a program. If the administrator has set a hard limit of 0, `frt-launch` cannot raise it, and the dumps remain.

**Planted mistakes:** four of five were caught.

| Mistake | Caught |
| --- | --- |
| Do not expire calls | Yes |
| End `AppCloses` grants with any process of the app | Yes |
| Do not kill a process without a channel | Yes |
| Call too little memory a crash | Yes |
| Do not read the last messages of a store when it ends | **No.** The loop normally gets the messages before the exit, so reading them again is only a precaution without a test |

**Also not tested:** a store that goes on after its channel has closed. It uses the same code as an app, only with 10 s.

**Checks:** formatting, clippy, and all tests of `frt-sandbox`, `frt-launch`, `frt-escape` and `frt-broker` pass, with 0 scopes left. The other crates did not change.

## B — Offers next to the worker

- **An offer runs on the thread of its caller,** one at a time. While one was held in the middle of unpacking, revoking, expiry, removing another app and starting an app all finished.
- **Choices that the user changes** are checked on the thread of the caller too. Otherwise the worker could wait 60 s for the checker.
- **`update` looks again once** if the state has changed. It does not unpack again. After a second change, it returns an error, and the old version stays.
- **Time limits after D4:** 60 s for opening a store and for the checker, 5 s for other commands. After a slow command, the store goes on. If it was to remove rights, it is killed.

**Different from the plan**

- **The state is copied after unpacking,** not before. Unpacking takes longest and needs no state, so a grant that expires meanwhile does not make the offer stale.
- **Stopping an offer has its own function,** `Broker::stop_offers`. Rust does not allow the broker to be dropped while another thread waits for an offer, so dropping cannot ask it to stop. Whoever shares a broker between threads calls the function first. The offer ends at its next read, not only between two files. A checker that already runs is not interrupted.

**Revoking 20 ms after an offer of 100 MB began** (release build, 10 times per run):

| | B2 | B3, quiet disk | B3, disk stalled |
| --- | --- | --- | --- |
| Last channel ended, median | 128 to 143 ms | 26 ms | 121 ms |
| Longest | 7.6 s | 92 ms | 3.7 s |
| Offer, median | | 133 ms | 957 ms |

**Still open**

- **A stalled disk also delays revoking.** The broker writes the state before the store removes the rights, on the same disk as the package. New requests are denied at once even then.
- **Accepting a package still runs on the worker.** If it brings a new database, revoking can wait up to 60 s for that store to open, instead of 5 s before. Phase C opens stores on their own thread.
- **A store that was killed** because it did not remove rights in time stays off until the broker restarts, as before. Phase C starts it again.

**Planted mistakes:** all seven were caught: copying the state too early, not stopping an offer, looking only once in `update`, ignoring a changed state, the short limit for the checker and for opening, and keeping a store that did not remove rights.

**Checks:** formatting, clippy, and all tests of `frt-sandbox` and `frt-broker` pass, including the crash tests of B2, with 0 scopes and temporary homes left. The other crates did not change.

## C — Stores on demand, idle stop and restart

- **Stores start when somebody needs them** and end 2 min after their last use. The rules are in `life.rs`, without a clock or processes.
- **A request waits for the start,** at most 30 s. Then, or if the start fails, the app gets `Unavailable`. An app without the right gets `Denied`, and no store starts.
- **Killed stores:** a store was killed 20 times while an app saved 600 rows. The app kept its process, sent each open batch again, and every row was there exactly once.
- **Failed writes:** a file size limit of 0 made the writes of a running store fail. It ended with code 75, a new one started, and all rows were there exactly once.
- **A damaged database** is not changed. The reason is in the log and in the new `Broker::store_status`. After the pause, the loop used less than 1 ms in 1.4 s, because nobody asked.
- **Revoking** does not start a store. An app that waits for a starting store gets `Denied` at once.

**Rules against the model:** 2,000 random runs with 300 events each. Never two processes for one database, no pause too short, every request answered once and in time, and no timer without a reason.

**Different from the plan**

- **The thread that starts a store stays,** asleep, until the store ends. `--die-with-parent` applies to the thread that started the sandbox, not to the whole broker.
- **There is no `timers.rs`.** The loop already sleeps until the next call is due, and the times of the stores use the same way.
- **The worker starts the thread,** not the loop, because only the worker has the state with the key of the database.
- **Revoking succeeds** also if the store had to be killed for it. In B2 it returned an error.
- **A new database that takes over 5 s to open** cannot be installed. The installation is undone, and the user has to try again. This follows from the limit of 5 s for the worker.

**Measured** (release build)

| | B2 | B3 |
| --- | --- | --- |
| `Broker::open` with 50 apps and 5 databases, median | 277 ms | 35 ms |
| The same until the first request is answered, median | 293 ms | 120 ms, longest 186 ms |
| Revoking until the last channel ended, median | 12 and 24 ms | 23 and 27 ms (passed on) |
| Wakeups in 60 s with 2 idle stores and an app | 0 | 0 |

Revoking during an offer of 100 MB took 21 ms median, but once 7.6 s when the disk stalled.

**Planted mistakes:** 11 of 12 were caught. One of them, a waiting request that keeps a revoked right, makes its test hang instead of fail.

| Not caught | Why |
| --- | --- |
| Do not kill a store that has lost its control channel, still runs, and would keep a revoked app connected | The tests have no store that behaves like this |

**Checks:** formatting, clippy, and all tests of `frt-sandbox` and `frt-broker` pass (B1 alone, see below), with 0 scopes left. The crash tests now also stop the broker at each step of a store start.

**The latency test of B1 can fail next to other suites.** `hostile_syscall_flooder_is_stopped_while_honest_app_stays_under_5ms` failed twice that way (p95 of 7.4 and 6.2 ms, limit 5 ms). The code of phase B does the same, so run this suite alone:

| 25 runs each | Phase B: median p95 / over 5 ms | Phase C: median p95 / over 5 ms |
| --- | --- | --- |
| Alone | 0.04 ms / 0 | 0.04 ms / 0 |
| Next to the crash tests | 0.8 ms / 0 | 1.0 ms / 0 |
| Next to three suites | 1.1 ms / 1 | 1.5 ms / 2 |

**On a busy disk, a test of B1 can fail.** `granted_app_talks_directly_to_sandboxed_store_and_enforces_rights` keeps its database on the disk and waits 15 s. While 1.5 GB were being written again and again, the store waited longer than that for the journal of the file system. In one more of about 35 such runs, the test failed after 1.5 s. The message was lost and it did not happen again, so the cause is not known.

## D — Suspend, freeze, resume and stop

- **A hidden app** gets `Suspend` and is frozen when it answers, at the latest after 100 ms. A visible one is thawed and gets `Resume`. The rules are in `life.rs`, like those for stores.
- **New functions:** `Broker::set_visible`, `Broker::close_app` and `Broker::app_phase`.
- **An answer counts only for the last request.** `Suspend` and `Stop` carry a number for this.
- **Messages to a frozen app** wait and do not thaw it. If more than 1 MiB waits, its channel closes and the app ends.
- **When the broker ends,** all apps get `Stop` at the same time, while their stores still work.
- **`Broker` is back at version 1,** with its three new events and `Ready`.

**Exit check** (debug build)

| Check | Result |
| --- | --- |
| 1,000 switches at random moments, for each of 5 apps that answer at once, after 3 ms, after 99 ms, never, or with a wrong number | Every 100 switches, the app was in the state asked for last |
| Time until an app that does not answer is frozen, 9 times each | Never before 100 ms, median below 110 ms |
| A frozen app that would use a whole processor | No processor time in 1 s |
| Revoke, remove, close and kill a frozen app | Each works in less than 100 ms, with the right reason |
| First message after thawing a revoked app | `Revoked` |
| Another app on the same store as a frozen one | Saved 20 rows in less than 1 s, start included, 5 of 5 times |
| Ending the broker with 20 apps, 19 of which never answer | Less than 1 s in all. The other one saved a row after `Stop` |
| Wakeups in 60 s with a visible idle app and 2 stores (release build) | 0 |

**Rules against the model:** 2,000 random runs with 200 events each. No hidden app goes on without a deadline, and no timer runs without a reason.

**Not in the plan**

- **An app that never connects** cannot get `Suspend`. If it is hidden, it is frozen after 10 s, because otherwise it could avoid being frozen.
- **If the channel of a frozen app ends,** the app is thawed and gets the usual second to end. Without that, the sandbox around a killed app would stay frozen, and the reason of its end would be wrong.
- **Closing the channel after `Stop`** gives an app no more time than the 100 ms.
- **An app that was asked to end** counts as `Closed`, also if it ends with an error.

**Still open**

- **Nobody calls `set_visible` yet.** That is the job of the UI service.
- **100 ms were tested only with a single row** in memory, not with a real app and a slow disk. A3 measures that.

**Planted mistakes:** all 12 were caught, among them accepting an old number, no timer, `Resume` without thawing, a message that thaws, losing a change during the start, and no `Stop` when the broker ends.

**Checks:** formatting, clippy, and all tests of `frt-sandbox` and `frt-broker` pass, `b3.rs` five more times, with 0 scopes left. The other crates did not change.

## E — Limits, background and memory pressure

- **Limits per app** are in the state file: memory, threads and weight. `Broker::set_limits` changes them. The weight counts at once, the others from the next start. An app that is removed and installed again keeps them.
- **The right `background`** can be installed now. The user must allow it if it is optional. Such an app is not frozen when it is hidden, but gets the weight 10, or its own if that is lower.
- **When memory runs low,** the broker ends the frozen app that has been hidden longest, with the reason `MemoryNeeded`. The rules are in `pressure.rs`.

**When does the broker end an app?**

| Moment | Condition |
| --- | --- |
| The kernel reports that processes waited for memory for 20 ms within 2 s | Less than 10% of the memory is available |
| An app or a store starts, or an app is frozen | Less than 5% is available |

One app ends each time. The kernel reports at most every 2 s, and only while an app is frozen.

**Exit check** (debug build)

| Check | Result |
| --- | --- |
| A visible app and one in the background, both computing on one processor | Shared 10.4 to 1 |
| An app over its limit of 64 MiB | Ends with `OutOfMemory`, the others go on |
| Three frozen apps and two events with real pressure from a small group | The two that were hidden longest end, in the right order. The third, a visible app and one in the background go on |
| Wakeups in 60 s with a visible idle app and 2 stores (release build) | 0 |

**What the measurements changed in the plan**

- **1% instead of 10%.** A group that did nothing but load the same pages again reached 5% once and 10% never. In a group that grew by 10 MB per second, 1% was reported 4.5 s before the kernel ended a process, and 10% never.
- **A quick shortage is not reported in time.** With 50 MB per second and 48 MB left, the kernel ended a process before any report. A normal user cannot get a window below 2 s. So the broker also looks at the free memory when something starts or is frozen.
- **Pressure alone is not enough.** One app over its own limit of 128 MiB raised the value of the whole computer by 277 ms in 9 s, with 14 GB available. Without the second condition, any app could end all hidden ones that way.
- **A new trigger can fire for no reason,** also with a threshold of 50%. The broker compares the total in the same file and ignores such events.
- **`systemctl --user daemon-reload` resets a weight** that was only written to the cgroup. A frozen group stays frozen. So the loop writes the weight at once, and the worker then tells systemd, which takes about 8 ms.

**Still open**

- **The limits of 10% and 5% are chosen, not measured.** Trying them would need a computer without free memory. The tests replace the file that says how much is left.
- **A very quick shortage** can still make the kernel end a process before the broker acts, if nothing starts or is hidden at that moment.
- **Swap** was not tested. This computer has none.
- **Nobody calls `set_limits` yet.** That is the job of the settings page.
- **`OutOfMemory` without a restart** matters only from phase F on, because nothing restarts apps yet.

**Planted mistakes:** all 12 were caught, among them ending the app that was hidden last, acting on pressure alone, believing a false event, keeping the low weight for a visible app, and not telling systemd the weight.

**Checks:** formatting, clippy, and all tests of `frt-sandbox`, `frt-package` and `frt-broker` pass, `b3.rs` three times in a row, with 0 scopes left. The other crates did not change.

## F — App crashes and status

The broker restarts an installed app only after `Crashed`. The pane keeps its launch number. The new process gets a fresh number for its channel, calls and pending database requests. The worker uses the original arguments and standard streams with the package, limits and rights installed at the time of the restart.

- **Three crashes in a rolling minute** stop automatic restarts across all launches of the app. A crash exactly 60 s old has expired. Opening the app explicitly resets the count. Other live processes keep running.
- **Hidden apps** wait until shown, including after a crash during `Suspend`. An app allowed to run in the background restarts hidden with its reduced weight.
- **The last process to close its channel** ends the app's `AppCloses` grants before the replacement can ask for a database.
- **The UI** can subscribe with `Broker::events()` and read `app_status(launch)` or the whole snapshot with `app_statuses()`. A stopped launch keeps its reason. A reader more than 1,024 changes behind gets `AppEvent::Resync` and should take a fresh snapshot. Other readers continue independently.

**Exit check** (debug build)

| Check | Result |
| --- | --- |
| 2,000 runs of 200 random events with an invented clock | The restart decisions agree with a model that keeps the whole history |
| Kill a process three times, updating the package between the first and second crash | Two replacements on the same launch, the second with the new package. The third crash leaves it stopped. A fresh launch can restart again |
| Two launches of one app, one in the background, with real exits at invented seconds 0, 30, 61 and 62 | The first three restart. The fourth stays closed |
| Crash during `Suspend`, then show or close | Only showing starts another process |
| Hide or close while the worker is starting a replacement | The replacement freezes or is discarded |
| Two processes with an `AppCloses` grant | The first crash keeps the grant. After the last process crashes, the grant is gone from the broker and store |
| 1,024 and 1,025 unread changes | Only the second reader needs a snapshot |

**Scope.** The fixed B1 test configuration has no package worker and runs its apps once. `wait_exit` and captured output refer to an individual process. Use the event receiver to follow a launch through replacements. If starting a replacement fails, the broker logs the error and leaves the launch stopped with `Crashed`.

**Checks.** Formatting, workspace Clippy and the launcher and escape builds passed. Across all targets of `frt-broker` and `frt-sandbox`, 124 tests passed, 0 failed and 9 were ignored. No scopes or temporary homes remained.

## G — End-to-end tests and planted mistakes

The [new B3 scenarios](../crates/frt-broker/tests/b3/scenarios.rs) use two databases, Tasks and Notes. Two Notes clients keep their channels open while a process dies. Both then write and read through those channels, and the second sees the first client's write. The clients and their store keep their process IDs. Tasks also accepts a new write.

**Process deaths.** Each state ran twice, first killing the indicated process and then killing the broker at the same point.

| Process | States |
| --- | --- |
| App | Starting, running, in the background, suspending, frozen, stopping |
| Store | Starting, running, stopping after an idle period |
| Checker | Checking an offer |

Before killing the broker, the child lists every PID in its scopes, including the sandbox wrappers. In all ten cases the parent saw every PID and scope disappear without reopening the home or doing any cleanup.

**Revocation.** The tests revoke a grant in all seven app states, including stopped, and with a store stopped, starting, running, stopping or waiting to restart. A channel that arrives late cannot restore the grant. An offer being checked when the grant changes becomes stale. Requests for foreign databases and requests after revocation start neither store.

**Hostile apps.** One app ignores `Suspend` and sends an unsolicited `Ready` followed by 10,000 more during suspension. Another keeps creating threads until frozen. The tests also cover a hidden app flooding the broker with refused calls, three deliberate crashes and an app exceeding its 64 MiB limit. The other database stays usable.

**Crash recovery.** The [B2 crash tests](../crates/frt-broker/tests/b2_crash.rs) interrupted 115 steps, including writes for changed limits and the background permission. They now stop before and after a store starts, when it opens and once its rights have been reconciled. After recovery, the saved state and store rights always agreed with either the complete old state or the complete new one.

**Planted mistakes.** All 20 were caught. Numbers 12, 15, 16 and 19 each have two variants, giving 24 changed copies. The unchanged copies before and after had zero findings. Each changed copy had to compile and fail the named test with the expected diagnostic. The [runner](../crates/frt-broker/tests/b3/mistakes.py) checks for leftover scopes and temporary homes after each copy.

| Mistakes in the [plan](broker_b3_plan.md#11-g--end-to-end-tests-and-planted-mistakes) | What caught them |
| --- | --- |
| 1 | Processor time while waiting for an unanswered call |
| 2–5 | Freeze deadline, save number, thaw order and visibility during startup |
| 6–7 | Exit reason of a replacement app and start of a store during an idle stop |
| 8–11 | Unauthorized starts, early or late channels and store rights after a concurrent revocation |
| 12–14 | Waiting requests, increasing pauses and failure count after an idle stop |
| 15 | Exit code 75 and an early request to reopen followed by a close |
| 16–18 | Order of eviction, freezing without background permission and restoring processor weight |
| 19 | Exit after exceeding the memory limit and restart decisions against the full crash history |
| 20 | Acceptance of a stale offer |

Run the copies on an idle test machine with the same prerequisites as the broker tests.

```sh
CARGO_TARGET_DIR=/var/tmp/frt/target python3 crates/frt-broker/tests/b3/mistakes.py
```

**IPC tests.** One test now waits for the wake callback after receiving an event. The other verifies channel removal and allows up to two seconds for the peer to see EOF because a concurrent fork can briefly hold a copy of the socket. The library tests passed 15 consecutive runs with 12 test threads.

**Earlier failures.** A control run exposed a race in the frozen-app test. The broker counted a channel while the app was still connecting to the store. The app now requests an unknown database after the handshake. The test waits for that request before freezing the app. A memory-pressure test also timed out in that run. The runner uses two test threads per copy.

Two `frt-store` tests timed out on writes while another build was running. With `RUST_TEST_THREADS=1` and the timing tests running alone, the full `frt-package`, `frt-ipc` and `frt-store` run passed with 240 tests and 11 ignored. The time limits are unchanged.

**Final checks.** Formatting, workspace Clippy and the launcher and escape builds passed. With `RUST_TEST_THREADS=2`, all targets of `frt-broker` and `frt-sandbox` finished with 136 tests passed, 0 failed and 10 ignored. No scopes or temporary homes remained.

## H — Measurements

[tests/bench_b3.rs](../crates/frt-broker/tests/bench_b3.rs) and, for numbers 6 and 7 of the plan, [tests/bench_b2.rs](../crates/frt-broker/tests/bench_b2.rs). Release build, homes on the disk, same virtual machine as before. Times in ms.

### Hidden and idle

Three brokers ran during the same 60 s, because nothing at all may happen in any of them. All 174 threads of the brokers, apps, stores and sandboxes had 0 context switches and used 0 ns in 6 of 7 runs.

| Broker | What it had |
| --- | --- |
| 1 | 20 hidden apps on 5 databases, all with an open channel. 10 of them had each been using a processor and ignored `Suspend` |
| 2 | 4 installed apps, one of them running, and no store |
| 3 | One app whose damaged database could not be opened twice. Nobody asked again |

**In one of the 7 runs, the loop of one broker woke up once,** for 0.06 ms. No app, store or other thread did. The cause is not known. The memory trigger would fit, because it is the only thing here that others can set off. But 300 such triggers without the broker never fired in 75 s, and six more minutes with old and new code side by side, three of them under the same conditions, had no wakeup. The test now prints whether any process on the computer waited for memory.

The idle test of B2, with a grant that expires in one hour, also had 0 wakeups.

### Freezing, starting and killing

| | Runs | Median | Longest |
| --- | --- | --- | --- |
| Hidden until frozen, app answers at once | 100 | 0.4 | 1.0 |
| Hidden until frozen, app never answers | 100 | 100.4 | 100.6 |
| The same, and it computes | 100 | 100.3 | 101.2 |
| Shown until the first answer of the store | 100 | 0.4 | 1.7 |
| **First request with a stopped store** of 1,000 rows, until the first answer | 40 | 59 | 80 |
| of this: sandbox | | 15 | 21 |
| of this: opening | | 40 | 59 |
| of this: reconciling | | 2.4 | 2.7 |
| of this: everything else | | 0.6 | |
| **Store killed until its app has saved again** | 40 | 90 | 132 |
| **Revoking** 20 ms after an offer of 100 MB began, until the last channel ended | 160 | 13 to 15 | 11,386 |
| `Broker::open` with 50 apps and 5 databases (B2: 277) | 10 | 32 | 35 |
| The same until the first request is answered (B2: 293) | 10 | 103 | 106 |

- **Killing a store** counts only the first death, which has no pause. After more deaths within a minute, the [pauses](#c--stores-on-demand-idle-stop-and-restart) come on top.
- **The longest revocation** happened during an offer that took 11.4 s instead of 0.13 s, so the disk stalled, as in [phase B](#b--offers-next-to-the-worker). The code before the [change below](#why-an-answer-can-take-longer) had the same median and also a stall, of 7.5 s. In one more run of 40, the median was 91 ms.

### Honest app

An app asks the broker about every 0.5 ms, for 5 s per case and 15 s for all loads together.

| Meanwhile | Answers | Median | p99 | Longest | Over 5 ms |
| --- | --- | --- | --- | --- | --- |
| Nothing | 8,347 | 0.03 | 0.1 | 2.6 | 0 |
| 20 apps hidden and shown again every 0.2 s | 8,510 | 0.02 | 0.1 | 1.6 | 0 |
| A store killed 45 times | 8,174 | 0.03 | 0.5 | 2.5 | 0 |
| 12 offers of 100 MB | 8,748 | 0.03 | 0.1 | 3.6 | 0 |
| All three | 23,593 | 0.03 | 0.9 | **5.2** | 1 |
| All three, and 10 of the 20 apps compute while visible | 7,114 | 0.03 | 2.3 | **12.2** | 15 |

The longest answer differs between runs, see the comparison below. The plan does not ask for the last case. Before the second fix below, one answer took 6.6 ms in a run with only a killed store.

### Why an answer can take longer

The first measurements found two places where the loop had to wait for the kernel.

**Fixed: removing the memory trigger.** While 20 apps were switched, up to 9 answers in 5 s took more than 5 ms, the longest 11.2 ms. When no app is frozen any more, the broker stops watching the memory pressure. The kernel makes whoever closes that file wait, here 4.8 ms median and 11.8 ms at most. This now happens on a short-lived thread. A new test fails if the loop does it itself.

**Fixed: writing to cgroup files.** `cgroup.freeze` and `cgroup.kill` normally take less than 0.1 ms. In a trace with all loads at once, 17 writes took more than 1 ms, the longest 8.0 ms, with only about 0.03 ms of processor time. So the loop was waiting. The likely reason is a lock of the kernel that systemd holds while it sets up or removes a scope. The trace does not show who holds it.

Now [a thread of its own](../crates/frt-broker/src/cgroups.rs) freezes, thaws, kills, sets weights and cleans up after ended processes, in the order in which the loop asks for it. This changes what the [plan](broker_b3_plan.md#2-what-was-checked-beforehand) decided.

- **The loop notes the reason** for killing a process before the thread does it. Nobody holds the lock of a process during such a write.
- **`set_visible` and `set_limits` return a moment earlier** than the change arrives in the kernel.
- **A new test** counts the write calls of the loop while apps are frozen, thawed, killed and cleaned up, and their weight changes. There must be none.

**Old and new code in turns,** 5 runs each. Five of the 20 apps may run in the background, so their weight changes too:

| | Answers | Over 5 ms | Longest in each run |
| --- | --- | --- | --- |
| All three loads, loop writes itself | 116,415 | 15 | 6.3, 6.6, 6.9, 6.9, 13.6 |
| All three loads, own thread | 123,075 | **4** | 3.1, 4.7, 5.0, 5.2, 6.4 |
| Also 10 computing apps, loop writes itself | 39,050 | 134 | 11.6 to 22.9 |
| Also 10 computing apps, own thread | 38,803 | 112 | 11.9 to 14.9 |

**Open: waiting for a processor.** With all three loads, the loop never worked or was blocked for more than 1.5 ms during an answer that took over 3 ms. In two traced runs with 18 such answers, the loop waited for a processor for 20% of their time. The other 80% passed outside the broker, most likely while the app itself waited for one. So a higher priority for the broker would help little. This virtual machine has 6 processors.

### Limits of these measurements

- **Stalls of the disk** disturbed some runs. In one of them, a store needed over 8 s to open, and the benchmark gave up. It now waits up to 60 s, and a stall shows as a slow result.
- **The app and the databases are small.** Showing a real app also has to draw, and a large database takes longer to open.

**Checks:** formatting, workspace Clippy and the launcher and escape builds passed. With `RUST_TEST_THREADS=2`, the tests of `frt-broker` and `frt-sandbox` finished with 138 passed and 0 failed. `b1`, `b3` and the crash tests ran alone, the others next to each other. All 24 changed copies of phase G and four new ones, in which the loop writes to cgroup files itself, were caught. The two unchanged copies had no findings. The [runner](../crates/frt-broker/tests/b3/mistakes.py) now tests three copies at a time if their test starts no processes. No scopes or temporary homes remained. The other crates did not change.
