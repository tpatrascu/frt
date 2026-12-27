# Results: broker, step B3

Results of the [plan](broker_b3_plan.md). Measured on 2026-12-27 in the same virtual machine as [B2](broker_b2_results.md), debug build unless noted.

| Phase | Status |
| --- | --- |
| [A](#a--notice-exits-and-stop-quickly) | Done |
| [B](#b--offers-next-to-the-worker) | Done |
| [C](#c--stores-on-demand-idle-stop-and-restart) | Done |
| [D](#d--suspend-freeze-resume-and-stop) | Done |
| [E](#e--limits-background-and-memory-pressure) | Done |
| [F](#f--app-crashes-and-status) | Done |
| [G](#g--end-to-end-tests-and-planted-mistakes) | Done |
| H | Open |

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
