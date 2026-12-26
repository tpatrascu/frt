# Results: broker, step B3

Results of the [plan](broker_b3_plan.md). Measured on 2026-12-27 in the same virtual machine as [B2](broker_b2_results.md), debug build unless noted.

| Phase | Status |
| --- | --- |
| [A](#a--notice-exits-and-stop-quickly) | Done |
| [B](#b--offers-next-to-the-worker) | Done |
| C to H | Open |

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
