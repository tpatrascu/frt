# Results: UI service with windows, tabs and panes (U2)

Belongs to the [plan](ui_u2_plan.md) and the [UI specification](../specs/frt_ui.md). Phases A to E. Ubuntu 26.04, GNOME Shell 50.1 without a screen (`--headless`), in a virtual machine with 16 processors. `wayland-client` 0.31.15, `wayland-server` 0.31.14 (tests only), `xkbcommon-dl` 0.4.2.

## What GNOME does

Found while building. None of it is in the protocol.

| Fact | Consequence |
| --- | --- |
| On a quiet screen, a commit in which nothing has changed gets no answer: neither the frame nor the time at which it was shown | Every commit reports one changed pixel ([D3](ui_u2_plan.md#4-decisions)) |
| **A surface that is completely covered is left out,** and GNOME then never answers for it. An app that fills its pane covers the surface of its window | Each window has one transparent pixel in front of everything. Frames, times and the changed pixel all go through it |
| Shared memory is copied at once. A buffer comes back about 2 ms after the commit | One buffer per layer is enough. The app waits for `Released` before it draws again |
| It begins with an overview in which no window has the focus | The tests close it first |

`tests/desk` needs a desktop that takes red as the first byte (`ABGR8888`), as GNOME does. There is **no fallback** for others: the UI service says what is missing and does not start.

## A — Contracts, program, sandbox

New: `crates/frt-shell` (the UI service), `frt-ui/src/remote.rs` (the app's side), `frt-broker/src/shell.rs` and `ui_life.rs`, `Profile::Ui`, `frt-escape --ui`, `tests/desk/`.

| Exit check | Result |
| --- | --- |
| An app in the real sandbox shows a coloured area in a window of the desktop without a screen | Passed (`frt/tests/desk.rs`). Real broker, real package, both programs locked. The colours are read from a screenshot |
| `frt-escape --ui` passes | Passed: no file outside of fonts and libraries, no network, no program, no new connection. Also with the numbers of 32-bit and x32 calls |
| 0 wakeups in 60 s | Passed: **0 in the app and 0 in the UI service** |

More than the exit check asks for:

- **The UI service can be killed.** It starts again, the app gets a new channel and draws everything again, in the same process.
- **Without a desktop,** apps run, the broker says so once and does not try again.
- **A small compositor of our own** (`frt-shell/tests/compositor`) keeps changes back until the window commits, as the protocol demands, and notes each mistake in the order.
- **A remote pane shows the same as one that is drawn at once:** 120 steps of changed rows, other sizes and new UI services, each compared pixel by pixel. All buffers are given back.
- After locking itself, the UI service makes 21 different system calls, all in its profile (`strace`). Of its additional rights, only `pipe2` is unused until phase E.

| Decided while building | Why |
| --- | --- |
| The UI service is served by a thread of its own in the broker | The loop of the broker never waits for it |
| **A new event `Pane` on the channel to the broker** gives the app its pane, with the space and the number of the person | The UI service has no other way to an app, and after it has started again, the same pane needs a new channel |
| Until the user can choose, a pane shows the first space that its app may see | Choosing comes with the start page |
| `Newest`: the UI service keeps the last `Configure`, `Frame` and `Shown` itself, and sends the next one after the app has reacted | `@coalesce` in `frt-ipc` keeps the oldest event, not the newest |
| `vello_cpu` is optimized in debug builds as well | One frame took 3 s in tests, now 0.08 s |

**Open:** emoji and letters that the first font does not have. Masonry 0.5 uses only the first font for all kinds of text. The others are registered, but found by name only.

**Tests of the whole workspace:** 98 test programs, `cargo fmt`, `cargo clippy` without a warning, 2,000 `ui-runs`. All passed except the last one here, but not all at the first attempt:

| Test | What happened |
| --- | --- |
| `hostile` of `frt-store` | One write took 817 ms, which is over its limit, with four tests at once. Passed twice with `--test-threads=1` (longest 729 ms), as it is meant to run |
| `memory_pressure_ends_the_apps_that_were_hidden_longest` of the broker | Timed out next to other programs. Passed three times out of three alone |
| `scope_and_bwrap` of `frt-launch`, `new` of `frt-cli` | Two programs at once got in each other's way: one saw the scope of another, one lost a file in the shared build folder. Both passed alone |
| `the_broker_starts_a_new_app_with_exactly_its_needs` of `frt-cli` | **Still fails in this worktree.** The [known mistake](sync_y3_results.md) is corrected: the workspace excludes `target`. But the worktree is inside the main checkout, and `cargo` then finds the `Cargo.toml` of that one |
