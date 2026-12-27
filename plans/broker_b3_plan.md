# Implementation plan: broker, step B3

- **Specification:** [broker](../specs/frt_broker.md), section [6](../specs/frt_broker.md#6-life-of-a-process), the `Lifecycle` part of section [5](../specs/frt_broker.md#5-interface), and step B3 of its [order of work](../specs/frt_broker.md#8-order-of-work)
- **Depends on:** B2 ([results](broker_b2_results.md)). No change in fdb or `frt-store`. Additions to `frt-sandbox`
- **Includes:** phase D of the [fdb improvements plan](improvements_for_fdb1_plan.md#5-d--replace-the-store-process-with-b3), as part of [phase C](#7-c--stores-on-demand-idle-stop-and-restart) here
- **Overlaps:** phase D of the [plan for live queries](store_s2_plan.md) changes `store_host.rs` and `serve.rs` too. Do not work on both at once
- **Results:** record them in `broker_b3_results.md` in this directory
- **Decided:** D1 to D12 as proposed, on 2026-12-27 ([section 4](#4-decisions)). D4, D6 and D9 change what the spec or B2 says
- **Changed later:** the loop no longer writes to cgroup files itself, against [section 2](#2-what-was-checked-beforehand) and D1. A thread of its own does ([why](broker_b3_results.md#why-an-answer-can-take-longer))
- **Waiting on you:** whether the remaining excess of one limit of [phase H](#12-h--measure-and-decide) is acceptable ([results](broker_b3_results.md#decision))

## 1. Goal

The broker notices when a process ends and does the right thing. Stores run only while somebody needs them, and hidden apps are frozen.

**Done when**

- 20 hidden apps use no processor time and wake up 0 times in 60 s, also if they are hostile and ignore `Suspend`,
- killing any process (app, store, checker) leaves the others working. After a store was killed, its apps can write again without being restarted, and a repeated batch is saved exactly once,
- a store starts when an app with a grant asks for its database, and ends some minutes after the last channel closed,
- a store that asks to be reopened, crashes or cannot open is started again after 0, 1, 2, 4 … 60 s, and never without somebody waiting for it,
- an app that crashes three times within a minute stays closed until it is opened again,
- limits can be set per app, survive a restart, and hold,
- too little memory in the system ends frozen apps, the longest hidden one first, and no visible app,
- revoking a grant works in every state: hidden, frozen, starting, stopped, and while a package is being unpacked,
- the gates of B1 and B2 still hold: 0 wakeups while idle, an honest app's broker replies stay under 5 ms, 0 scopes are left over,
- every planted mistake of [phase G](#11-g--end-to-end-tests-and-planted-mistakes) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Noticing every exit, with its reason | Drawing "Reports has stopped" and the start button | UI service |
| `set_visible` as a library API | Knowing which panes are visible | UI service |
| `Suspend`, `Resume`, `Stop` and `Ready` between broker and app, used by the test app | Saving drafts within the 100 ms | App library A3 |
| Freezing, background weight, limits per app, ending frozen apps when memory runs out | Ending the GPU process of a hidden app | GPU process |
| Stores on demand, idle stop, restart with growing pauses | Starting a store because a message has arrived; limits of the sync service | Sync service |
| Offers next to the management worker | Calls of apps off the store's service thread | Store S2 |
| | The broker surviving its own crash ([6.4](../specs/frt_broker.md#64-if-the-broker-itself-fails)) | Later |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Notice exits, find the reason, stop quickly, and expire calls | |
| **B** | Offers off the worker, and what a slow disk means | |
| **C** | Stores: on demand, idle stop, restart | A, B |
| **D** | Apps: suspend, freeze, resume, stop | A |
| **E** | Limits per app, background, memory pressure | D |
| **F** | App crashes and the status for the UI | A, D |
| **G** | End-to-end tests and planted mistakes | A to F |
| **H** | Measurements and decision | G |

## 2. What was checked beforehand

I read the code at `a9df139` and ran small programs on this computer (kernel `7.0.0-56-generic`, a virtual machine without swap) as a normal user.

**What the broker does today**

| Fact | Consequence |
| --- | --- |
| **A killed store is never replaced.** One second later the app still gets `Denied`, and `store_apps` fails with "store offline". `revoke` returns an error too, although the grant is gone | [Phase C](#7-c--stores-on-demand-idle-stop-and-restart). Revoking must not depend on a running store ([D6](#4-decisions)) |
| **The broker loop spins at 100% of a processor** once a call of an app has waited for 30 s. I froze a store and let an app ask for its database: 0 ms of processor time before the deadline, 1,999 ms in 2 s after it. [serve.rs](../crates/frt-broker/src/serve.rs) takes its timeout from `next_deadline()` but never calls `expire_deadlines()` | An existing bug. Fixed first, in [phase A](#5-a--notice-exits-and-stop-quickly) |
| **Nobody watches for exits.** The loop only sees that a channel closes. `wait_app` asks every 5 ms | A `pidfd` for each process in the same `epoll` |
| **`AppCloses` grants end when any process of the app closes its channel,** even if another one of the same app is still running | They end with the last one |
| All stores start one after another in `Broker::open`. If one does not open, the broker does not start | Neither remains with stores on demand |
| `Settings::on_reopen` exists in `frt-store`, but [store_host.rs](../crates/frt-broker/src/store_host.rs) does not use it | Connect it in phase C |
| An offer is refused as stale if the state changed after it was made. Its state is only read | It can run outside the worker without new rules |
| **`frt-ipc` has no calls from a service to an app.** The app's loop drops them | `Suspend`, `Resume` and `Stop` are events, and `Ready` is a call of the app ([D5](#4-decisions)) |
| `background` is already a right in the manifest, but nothing stores whether the user accepted it | One more field in the state, like `allow_jit` |

**What the system can do**

| Fact | Consequence |
| --- | --- |
| **Writing `cgroup.freeze` until the group reports `frozen`:** median 0.03 to 0.06 ms, max 3.7 ms. Thawing: the same median, max 3.2 ms. A frozen busy loop used no processor time in 2 s | The loop writes it itself, without waiting for the report |
| **Freezing works while a refused system call waits for the broker.** 200 of 200 times under a constant flood, at most 9.2 ms. Afterwards the app went on | The open risk from B1 is settled |
| **A frozen scope can be ended in every way:** `cgroup.kill` 11 ms until the scope is gone (0.3 ms until the process is), `SIGKILL` to the outer `bwrap` 12 ms, `systemctl stop` 12 ms. If the starting process is killed, the frozen scope is gone after 11 ms | No thawing before killing. If the broker dies, frozen apps die too |
| `systemctl stop` takes 6 ms for a scope that is not frozen, `cgroup.kill` 1.5 ms | `cgroup.kill` replaces it, without starting a program |
| **`cpu.weight`, `memory.max` and `pids.max` of a running scope can be written directly** (0.02 ms). `cpu.weight` only if the scope was started with `CPUWeight=` | It always is. No `systemctl set-property` needed |
| **Exit codes pass through `bwrap`:** 75 stays 75, a process killed by signal 9 or 11 gives 137 or 139 | The store can say "open me again" with its exit code |
| **A process killed for too much memory looks like any `SIGKILL`.** The counter `oom_kill` in `memory.events` of its scope could still be read in 7 of 10 cases, then the folder was gone. The counter of `frt.slice` includes it and stays | Read the scope's counter first, then compare the slice's ([D10](#4-decisions)) |
| **Memory pressure can be watched as a normal user,** on `/proc/pressure/memory` and on `frt.slice`, but only with windows of 2 s. An event arrived 1.7 s after the pressure began, with a threshold of 1%. With 10%, my test load did not cause one | Usable, but slow. The threshold is found in phase E |
| `systemd-oomd` is not running here | The broker cannot rely on it |
| Memory of an idle store: 24 MiB, of the small test app: 1.3 MiB | Ending idle stores pays off, but not within seconds |

**Not checked:** whether `systemctl --user daemon-reload` resets a weight that was written directly or thaws a group ([phase E](#9-e--limits-background-and-memory-pressure)), how early pressure is reported when the whole system runs out of memory, computers with swap, and suspend to RAM.

## 3. Structure

```text
frt/crates/
  frt-sandbox/src/
    scope.rs               new: freeze, thaw, kill, set weight and limits, oom_kill counter (cgroup files only)
    systemd.rs             ScopedChild + pidfd(), stops through scope.rs
  frt-broker/
    interfaces/broker.frt  Broker: + Unavailable, Suspend, Resume, Stop, Ready. State: + limits, background
    src/life.rs            new: rules for stores and apps. Pure: event and time in, actions out
    src/timers.rs          new: one timerfd for all times of life.rs, not armed if nothing waits
    src/serve.rs           pidfds, waiting requests, does what life.rs says
    src/offer.rs           from install.rs: offers on the thread of the caller
    src/reconcile.rs       opens a store on its own thread, sets the rights on the worker
    src/pressure.rs        new: memory pressure, registered only while an app is frozen
    src/store_host.rs      on_reopen, exit code 75
    src/bin/frt-b1-app.rs  new script commands: suspend, slow-suspend, crash, eat-memory, spin
    tests/life.rs  tests/b3.rs  tests/bench_b3.rs
```

**`life.rs` decides, `serve.rs` acts.** The rules have no clock, no files and no processes. Tests feed them random events with invented times and compare them with a slow, simple model. This also covers pauses of 60 s without waiting for them.

**Life of a store**

```mermaid
stateDiagram-v2
    [*] --> Stopped
    Stopped --> Starting: request with a grant, or the worker needs it
    Starting --> Running: opened, rights reconciled
    Starting --> Waiting: failed
    Running --> Waiting: ended without being asked
    Waiting --> Starting: pause over and somebody waits
    Waiting --> Stopped: pause over and nobody waits
    Running --> Stopping: 2 min without a channel
    Stopping --> Stopped: ended, or killed after 10 s
```

A request that arrives during `Stopping` waits and starts the store again after the old process has ended. Two processes never have the same database open. `Stopped` after `Waiting` keeps the count of failures, so asking again does not avoid the next pause.

**A request while the store is stopped**

```mermaid
sequenceDiagram
    participant A as App
    participant L as Loop
    participant T as Thread for this start
    participant W as Worker
    participant S as Store
    A->>L: RequestDatabase
    L->>L: grant active? otherwise Denied, and nothing starts
    L->>T: start
    T->>S: sandbox, then Open
    S-->>T: Ok
    T->>W: opened
    W->>S: reconcile with the state as it is now
    W->>L: ready
    L->>L: grant still active?
    L->>S: AddApp
    L-->>A: Granted
```

The slow part, opening the files, holds up nobody else. **Only the worker changes rights,** as in B2, so a grant that is revoked during the start is not in the state that the worker uses.

**Life of an app**

| State | Leaves it when |
| --- | --- |
| `Starting` | The channel is ready. If the app was hidden meanwhile, it is suspended at once |
| `Running` | Hidden: `Suspending`, or lower weight with the right `background` |
| `Suspending` | `Ready` or 100 ms: `Frozen`. Visible again: `Running`, with `Resume` |
| `Frozen` | Visible: thaw, `Resume`, `Running`. Memory needed: ended |
| `Stopping` | Exit, or killed after 100 ms |
| `Stopped(reason)` | Opened again, or restarted after a crash |

## 4. Decisions

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Every process has a `pidfd` in the broker's `epoll`,** and processes are ended with `cgroup.kill` | An exit is known at once, without asking regularly and without a thread per process. Killing needs no `systemctl`, so the loop can do it | A waiting thread for each process, or only looking at channels as today |
| **D2** | **The rules are in one file without side effects** ([section 3](#3-structure)) | Most mistakes here concern order and time. They can be tested in milliseconds with a random generator, as with grants in B2 | Rules spread over `serve.rs`, tested only with real processes |
| **D3** | **An offer runs on the thread of its caller,** one at a time, with a copy of the state. `accept` stays on the worker | In B2, revoking waited 128 to 143 ms for an offer of 100 MB, once 7.6 s. `Broker::offer` blocks its caller anyway, so no new thread is needed | Send the worker's queue in small steps between the files of a package |
| **D4** | **Time limits depend on what waits.** Opening a store: 60 s. Removing rights: 5 s, then the store is killed and starts again. Other commands: 5 s, then an error for the caller, and the store goes on | A slow disk must not end a healthy store, except when a revoked app would otherwise keep its access. A restart then costs its apps a short break, no data | 5 s for everything as today, or no limit when removing rights |
| **D5** | **`Suspend(deadline_ms)`, `Resume` and `Stop(deadline_ms)` are events of `Broker`, and `Ready(number)` is a call of the app.** The interface stays one, and its version goes back to 1 | `frt-ipc` knows only calls from apps to services. The number belongs to one `Suspend`, so a late `Ready` does not count for the next one. The [policy](../AGENTS.md) wants version 1 without `@since` | Calls in both directions in `frt-ipc`, or a second channel for `Lifecycle` |
| **D6** | **Revoking does not start a stopped store.** The new state is what counts. The rights inside the database are removed at its next start, before any app gets a channel | Only the store opens the files, and it gets its rights from the state before it serves anybody. Starting every store to remove rights would take longer than revoking itself | Start the store for each revocation. B2 promised "the store holds no rights for it" right after revoking |
| **D7** | **A store ends 2 min after its last channel closed.** Hidden and frozen apps keep their channels, so their store goes on | 24 MiB for an idle store. Its cleaning starts after 10 s without writing, so it is usually done by then. An app that returns finds its changes collected | 5 or 10 min. Or close the channels of frozen apps, which then load everything again |
| **D8** | **Requests wait for a starting store,** also during a pause, but at most 30 s. Then, or if the start fails, they get a new answer: `Unavailable` | The app needs no timer of its own. `Denied` would tell it that it has lost its right | Answer `Unavailable` at once, and let the app ask again |
| **D9** | **No limit in time for frozen apps.** They end only when memory is needed or the user closes them | Until A3 there are no drafts, so ending an app loses what is on the screen. The [spec](../specs/frt_broker.md#6-life-of-a-process) says "or unused for long". This part moves to A3 | End them after 30 min already now |
| **D10** | **Reasons for an end:** `Closed`, `Crashed`, `OutOfMemory`, `Flooded`, `MemoryNeeded`, `Revoked` (app removed). If the scope's counter is gone, a higher `oom_kill` of `frt.slice` since the last exit counts as `OutOfMemory`. If two processes end at the same moment, the reason can be wrong | The spec treats exceeding the memory limit differently from a crash: no restart. A wrong reason has harmless results: a restart too many, or a start button instead of a restart | Always call a `SIGKILL` a crash |
| **D11** | **After a crash, the broker starts the app again at once, with its currently installed version.** The third crash within 60 s closes it. Counted per app, not per process. It keeps its launch number, so a pane does not have to be connected again. Inside, every process gets a fresh number | The spec's rule only makes sense with an automatic restart. Without fresh numbers, an event of the old process could reach the new one | Never restart, and always show the button |
| **D12** | **Limits per app are in the state file** (memory, threads, weight), and stores keep fixed ones. A new weight applies at once, memory and threads from the next start | Lowering the memory limit of a running app could end it immediately | Apply everything at once |

## 5. A — Notice exits and stop quickly

1. **Fix the spinning loop.** Call `expire_deadlines()` for apps and stores in every round and send the answers. A request that has timed out is removed from `pending`, so a late `AddApp` answer opens nothing. First write the test that shows the bug: a frozen store, a waiting app, shorter time limit.
2. **`scope.rs`:** `freeze`, `thaw`, `kill`, `set_weight`, `set_limits`, `oom_kills`, all through an open handle of the scope's folder. A folder that is gone means "already ended" and is no error.
3. **`pidfd`** for each child, opened right after the start and before anybody can call `wait`. In the loop it is a new kind of entry next to channels and listeners.
4. **On exit:** read the channel to its end first, so that last messages count. Then get the exit status and the reason, kill what is left in the scope, close listener and channel, and report the exit to `life.rs`.
5. **A closed channel without an exit:** the process gets 1 s, a store 10 s to finish saving. Then it is killed. Nothing runs without a channel to the broker.
6. `wait_app` waits for a message of the loop. `AppCloses` grants end with the last process of the app.
7. Stopping floods, `remove_app`, `stop_store` and shutdown use `kill`. `systemctl` remains for starting and for the leftovers of an older broker.

**Exit check.** The loop uses no processor time after an expired request. For exit 0, exit 1, signals 9 and 11, too much memory and a closed channel, the right reason arrives within 50 ms and the scope is gone. All tests of B1 and B2 pass.

## 6. B — Offers next to the worker

1. Move `offer` to `offer.rs`. It takes a copy of the state from the worker, then unpacks and checks on the thread of the caller. A lock allows one offer at a time.
2. The checker has its own slot in the loop and 60 s.
3. `accept` compares the generation, as today. `update` repeats its offer once if the state has changed meanwhile, for example because a grant has expired. A second change returns an error.
4. Deleting packages at start happens before the first offer is possible. Dropping the broker waits for a running offer to stop: it is asked between two files.
5. Time limits after [D4](#4-decisions).

**Exit check.** While an offer is held in the middle of unpacking, revoking, expiry, removing another app and starting an app all finish. A crash during an offer leaves nothing behind after the next start. The crash tests of B2 pass.

## 7. C — Stores on demand, idle stop and restart

1. **`Broker::open` starts no store.** Schema copies are still completed there, because this concerns files only.
2. **Starting** as in [section 3](#3-structure). The grant is checked before the start, so an app cannot start a store it has no right to. All requests for the same database wait for the same start.
3. **The worker** needs a store for `accept`, `create_space`, `set_role` and `store_apps`. It uses the same way and waits at most 5 s. If `accept` fails, it undoes everything as today.
4. **Revoking and expiry** look at the state of the store:

   | Store | What happens |
   | --- | --- |
   | Running | As in B2. If it does not confirm within 5 s, it is killed and starts again if it is needed |
   | Starting | The new state is saved. Reconciling uses it |
   | Stopping, stopped, waiting | The new state is saved, nothing else |

5. **Idle:** after 2 min without a channel or a request, the broker closes the control channel. The store finishes and ends by itself.
6. **The store asks for reopening:** `on_reopen` only sets a flag and wakes the main thread. It closes all channels, drops the store and ends with exit code 75. A reopening requested before the loop is ready must not be lost. Apps see their channel close, not a refused batch.
7. **Restart after an unexpected end:** at once, then after 1, 2, 4, 8, 16, 32 and 60 s. One minute of healthy service starts the count again. Ending a store because of [D4](#4-decisions) counts like a crash. Stopping it when idle does not.
8. **Only if somebody waits.** Apps that had a channel count only once they ask again. So a broken database does not wake up the computer once a minute.
9. **A damaged or unsuitable database** is never recreated or changed. The reason goes to the log and into the status, and the pauses apply.
10. The fixed configuration of B1 keeps its stores without a restart. Its tests need nothing else.

**Exit check.** Random events against the model in `life.rs`: never two processes for one database, never a pause that is too short, no timer without a waiting request, and no request without an answer. With real processes: a store killed 20 times during writes, and one that requests reopening. The app keeps its process, sends the same batch again, and it is there exactly once.

## 8. D — Suspend, freeze, resume and stop

1. **Interface:**

   ```text
   interface Broker @1 {
     RequestDatabase(name: text) -> Granted(channel: handle<channel>) | Denied | Unavailable
     Ready(number: u64) -> Ok
     event Revoked(grant: u64)
     event Suspend(number: u64, deadline_ms: u32)
     event Resume()
     event Stop(number: u64, deadline_ms: u32)
   }
   ```

2. **`set_visible(launch, bool)`** for the later UI service. The last call counts, also while the app is starting.
3. **Hiding:** send `Suspend`, start the timer of 100 ms, freeze after `Ready` or the timer. Only the `Ready` with the current number counts. The loop goes on meanwhile.
4. **Showing:** thaw first, then `Resume`. While suspending, only `Resume` is sent.
5. **Messages to a frozen app** wait in its socket. `Revoked` is not lost and does not thaw it. If more than 1 MiB waits, the channel closes as for any app, and the frozen app is ended.
6. **`close_app`:** `Stop` with 100 ms, then kill. A frozen app is killed at once, because it has already saved. On shutdown, all apps get `Stop` at the same time, so 20 apps do not take 2 s.
7. The test app answers `Suspend` according to its script: at once, late, never, or with a wrong number.

**Exit check.** Switching 1,000 times at random moments ends in the state that was asked for last. An app that ignores `Suspend` is frozen after 100 to 110 ms. Revoking, removing, closing and killing work for a frozen app, and a frozen app that was revoked gets `Revoked` as its first message after thawing. A frozen app does not delay queries and commits of another one on the same store.

## 9. E — Limits, background and memory pressure

1. **State:** `AppRecord` gets `limits: AppLimits?` with memory (64 MiB to 16 GiB), threads (8 to 1,024) and weight (1 to 100). Values outside are refused when writing and when reading. `InstalledApp` gets `allow_background`. The choices of an offer contain it next to `allow_jit`.
2. `set_limits(app, limits)` on the worker, applied as in [D12](#4-decisions).
3. **With the right `background`,** a hidden app gets no `Suspend` and the weight 10, or its own if that is lower. Visible again: its normal weight.
4. **Memory pressure:** `pressure.rs` registers a trigger on `/proc/pressure/memory` while at least one app is frozen, and removes it afterwards. Then the kernel has nothing to watch while no app is hidden.
5. **At an event,** the broker ends the app that was hidden longest, with the reason `MemoryNeeded`. The next one ends only at the next event, so after 2 s at the earliest. Visible apps, apps in the background and stores are never ended this way.
6. **Find the threshold:** start with 10% (200 ms in 2 s). Create real pressure inside a scope with a memory limit, and test the reaction in the broker with a trigger on this scope. **Never fill the memory of the whole computer for this.**
7. Check once whether `systemctl --user daemon-reload` changes a written weight or a frozen group. If so, use `systemctl --user set-property --runtime` for the weight and note the cost.

**Exit check.** A background app and a visible one that both compute on one processor share it about 1 to 10. An app over its memory limit ends with `OutOfMemory` and is not restarted, and the others go on. With three frozen apps and two pressure events, exactly the two longest hidden ones end, in the right order.

## 10. F — Crashes of apps and the status

1. **Restart** after `Crashed`, with the arguments and visibility of the old process. No restart after any other reason.
2. **Third crash within 60 s:** the app stays closed. Opening it again starts the count from zero.
3. A crash of a hidden background app counts too. An app that crashes during `Suspend` is only started again when it is shown.
4. `AppCloses` grants end with the crash, even if the app is started again.
5. **Status:** `app_status(launch)` returns the state and reason. `Broker::events()` returns a receiver of changes: launch, state, reason. At most 1,024 wait. If nobody reads, old ones are dropped, and the receiver is told to ask for the full status.

**Exit check.** Random crashes with invented times against the model. With real processes: two crashes restart the app, the third closes it, and a crash 61 s after the first does not count as the third (with an invented clock). An update between two crashes starts the new version.

## 11. G — End-to-end tests and planted mistakes

`tests/b3.rs`, always with several apps and two databases:

- **Kill each process** in each state and check that all others still read and write: app, store, checker, frozen app, starting store, store that is ending.
- **Kill the broker** in each of these states: no process and no scope is left.
- **Hostile app:** ignores `Suspend`, sends `Ready` without being asked and in floods, starts threads while being frozen, floods with refused calls while hidden, asks for foreign databases (no store may start), fills its memory, crashes on purpose.
- **Revoking** in every state of the store and the app, also at the same time as a start, an idle stop and an offer.
- **Crash tests of B2** again, with a new step for each new state write and each start of a store.

**Planted mistakes,** each in a copy of its own, with unchanged copies as a control as in B2:

| # | Mistake |
| --- | --- |
| 1 | Do not expire calls in the loop |
| 2 | Freeze only after `Ready` |
| 3 | Accept a `Ready` with an old number |
| 4 | Send `Resume` without thawing |
| 5 | Lose a `set_visible` during the start |
| 6 | Use the exit of the old process for its successor |
| 7 | Start a new store before the old one has ended |
| 8 | Start a store before checking the grant |
| 9 | Give out a channel before the rights are reconciled |
| 10 | Do not check the grant again after the start |
| 11 | Reconcile with the state from the beginning of the start |
| 12 | Restart a store without a pause, or without a waiting request |
| 13 | Start the pauses from the beginning after every successful start |
| 14 | Count an idle stop as a crash |
| 15 | Ignore exit code 75, or lose an early reopening request |
| 16 | End the app that was hidden last instead of longest, or a visible one |
| 17 | Give a hidden app without the right `background` only a lower weight |
| 18 | Keep the low weight when the app is visible again |
| 19 | Restart after `OutOfMemory`, or without a limit |
| 20 | Let `accept` use an offer although the state has changed |

**Exit check.** All tests pass, all 20 mistakes are caught, the control copies have 0 findings, and 0 scopes are left.

## 12. H — Measure and decide

On an idle computer, release build:

1. **Hidden:** 20 apps, half of them busy loops that ignore `Suspend`, on 5 databases. For 60 s, processor time and wakeups of all processes.
2. **Freezing:** from `set_visible(false)` to frozen, for an app that answers at once and one that never does. From `set_visible(true)` to the first answer of the store. 100 times each.
3. **First request** with a stopped store: median and maximum of 40, split into sandbox, opening and reconciling.
4. **After killing a store** during writes: time until the app has saved again, 40 times.
5. **Honest app:** broker latency while 20 apps are switched, a store is killed again and again, and 100 MB are being unpacked.
6. **Revoking** during an offer of 100 MB, 40 times.
7. **`Broker::open`** with 50 apps and 5 databases, to compare with 277 ms in B2.
8. **Idle:** 60 s with no running store, and 60 s with one app and a database that cannot be opened and that nobody asks for.
9. Write `broker_b3_results.md`. Update [frt_broker.md](../specs/frt_broker.md): sections 5, 6 and 4.3 (revoking with a stopped store), and appendix A. Mark phase D in the [fdb improvements plan](improvements_for_fdb1_plan.md#5-d--replace-the-store-process-with-b3) and number 2 of its [specification](../specs/improvements_for_fdb1.md#2-open-the-database-again-after-a-failed-write) as done.
10. **The design has to change before B4** if:
    - the 20 hidden apps use any processor time or wake up,
    - a hostile app still runs **120 ms** after it was hidden,
    - showing an app until the first answer of its store takes more than **16 ms** median, one frame at 60 Hz,
    - the first request with a stopped store takes more than **150 ms** median,
    - an app needs more than **300 ms** median to save again after its store was killed,
    - revoking during an offer takes more than **100 ms** median,
    - an honest app's broker reply is delayed by more than **5 ms**,
    - anything wakes up while idle.

## 13. Checks for every phase

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo build --locked -p frt-launch -p frt-escape
cargo test --locked --all-targets -p frt-sandbox -p frt-broker
cargo test --locked -p frt-package -p frt-ipc -p frt-store      # after changes there, and in G
```

- Run tests with `CARGO_TARGET_DIR=/var/tmp/frt/target`, and with the test homes in memory, as in B2.
- After every run, `systemctl --user list-units 'frt-*.scope'` shows no unit, and no temporary home folder is left. This matters more than before: a forgotten frozen process is easy to miss, because it uses no processor time.
- Tests with pauses use the invented clock or shorter times from a setting for tests. No test waits a minute.
- Two tests of `frt-ipc` fail now and then under load ([B2 results](broker_b2_results.md)). Fix them before G, so that a failure there means something.
- Each phase leaves everything passing and is one commit.

## 14. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| The loop, the worker and the starting thread disagree about the state of a store | C, G | Only `life.rs` in the loop knows it. The others report events with the number of the process, and reports with an old number are ignored |
| Pressure is reported too late, and the kernel ends a visible app first | E | Windows of 2 s are the shortest for a normal user. If phase E shows that this is too slow, also look at `MemAvailable` whenever an app is hidden or started |
| Killing a store because a revocation takes over 5 s hits all apps of this database, for example with long queries in the queue | C | At most a short break without loss. Store S2 moves calls off the service thread |
| A store is ended while cleaning up after 2 min | C | The random runs of [S1](store_s1_results.md) crashed the store thousands of times and it always recovered. G ends a store in the middle of its cleaning, to test it with real processes |
| An app that only listens is hidden while its store asks for reopening, and misses the closed channel | C, D | It sees it after thawing and asks for a new channel, which starts the store |
| 100 ms are not enough for a real app to save | D, later A3 | The number is one constant. A3 measures it with real drafts |
| Direct writes to cgroup files conflict with systemd | E | Checked in E. Starting, slices and names stay with systemd |
