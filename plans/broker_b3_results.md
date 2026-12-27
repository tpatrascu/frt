# Results: broker, step B3

Results of the [plan](broker_b3_plan.md). Measured on 2026-12-27 in the same virtual machine as [B2](broker_b2_results.md), debug build unless noted.

| Phase | Status |
| --- | --- |
| [A](#a--notice-exits-and-stop-quickly) | Done |
| [B](#b--offers-next-to-the-worker) | Done |
| [C](#c--stores-on-demand-idle-stop-and-restart) | Done |
| D to H | Open |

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
