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
| Showing the same buffer in another surface releases it once more | Only what the app itself has shown goes back to it as `Released` |
| Pictures of a window contain its transparent margin | The tests count from there |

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
| `the_broker_starts_a_new_app_with_exactly_its_needs` of `frt-cli` | **Still fails in this worktree.** The [known mistake](sync_y3_results.md) is corrected: the workspace excludes `target`, and in a copy of this commit outside of the repository, the test passes. But the worktree is inside the main checkout, and `cargo` then finds the `Cargo.toml` of that one |

## B — Windows, tabs and panes

New in `frt-shell`: `layout.rs`, `chrome.rs`, `still.rs` and `stored.rs`, which know no desktop, `screen.rs`, which brings the desktop to what they say, `input.rs` and `ask.rs`. In `frt-ui`: `paint.rs`, which draws tabs, titles and lines without a widget tree. In `frt-sim`: `--test shell`.

| Exit check | Result |
| --- | --- |
| 100,000 random sequences of operations on the layout | Passed: 4,000,000 steps. Nothing overlaps, nothing is lost, one focus. Storing and reading a window is part of it |
| Three windows on GNOME, a tab is moved between them ten times. The app gets no `Suspend` and draws only when its size changes | Passed (`frt/tests/desk.rs`), with a pointer that drags the tab out and drops it in the other row. **The app does not even wake up** |

More than the exit check asks for:

- **The same on our own compositor,** and also: a pane next to another one, borders, fullscreen with its banner, starting from the page, windows of the day before, the small picture. The compositor has a user with a pointer now, and shows what is in a surface only when each surface around it was committed in the right order.
- **On GNOME with the real broker:** FRT opens without an app, a click starts one, and the next day its window is there again.

**Found by these tests, and corrected:**

| Mistake | What it would have caused |
| --- | --- |
| A tab that waited for its new window counted as hidden | A `Suspend` with each drag |
| A size that changes and changes back while an app is busy was sent twice | The app does nothing about a size that it has, so it would never have heard of the next one |
| When a pane moved, `Released` went to the app for a buffer that we had shown again | The app could draw into a buffer that is still read |
| A pane went away with its app | When the broker ended, an empty layout was stored. After a crash, the app came back in another place |
| A pixel stretched over kilometres has a visible part of size 0 | The desktop ends the connection for that, so one app could have closed all windows |

| Decided while building | Why |
| --- | --- |
| **A new size counts at once,** without the 100 ms of the plan. The old picture is cut, or the background is seen next to it | With the wait, all panes of a window would follow the slowest app |
| **Only the user closes a pane.** If its app ends, it stays, with "is not running" and "Start it" | See above |
| An app that is started from a page takes its place. One that is started from outside gets a new window | Nothing jumps |
| A pane that covers the screen is chosen by the user, with a button or a double click on its title | The right for an app that asks for it comes with the prompts (phase F) |
| Around each window is a transparent margin of 8 points | There the user takes its edges. GNOME offers nothing for windows without its title bar |
| If the broker cannot say what the layout was, nothing is stored either | An error must not delete it |
| At most 256 buffers for each pane | Each one is a file and a mapping |
| New: `Redraw` for apps, `Opened` for the UI service, `Broker::open_ui` | For buffers that were given back, and for opening FRT without an app |

**Open:** the numbers of members and the spaces in the titles, and "Join a space" on the page, need names ([phase B of Y4](sync_y4_plan.md)) and come with phase G. The line at the bottom is empty until then.

**Tests of the whole workspace,** in a copy of this phase outside of the repository: 97 test programs, the desktop tests on GNOME (4 in `frt`, 2 in `frt-shell`), `cargo fmt`, `cargo clippy` without a warning, 2,000 `ui-runs`, 20,000 `shell` runs. 92 programs passed at the first attempt, and the other five when they were repeated. This phase changes none of their crates:

| Test | What happened |
| --- | --- |
| `hostile` of `frt-store` | One write took 896 ms, which is over its limit. Alone, all 6 passed (longest 798 ms). It is close to the limit even then |
| `portions_of_a_new_space_give_views_more_time` of `frt-sync` | Exceeded its limit of 100 ms, and once more next to a build. Passed three times out of three alone. [Known since Y3](sync_y3_results.md) |
| `the_user_interface_never_waits` of `frt-app` | Exceeded its time limit next to other work. Passed three times out of three alone |
| `memory` of `frt-store` | `/tmp` was full. Passed with enough space |
| `frt-app-macros` | The script that ran the programs did not name the folder of the compiler's library. All 11 passed with it |

## C — Layers and frames

New in `frt-shell`: `clock.rs`, which says when a picture will be seen, and `tests/frames.rs`. Layers, parents, colours, cutting off and the checks were already there since phase A. Our own compositor has a fixed rhythm now, with any time between two pictures, and says when each was seen.

| Exit check | Result |
| --- | --- |
| 20 layers change all at once, 10,000 times. No picture shows two states | Passed: 4 apps with 2,500 states each, and every picture of the compositor is looked at |
| An app that needs 200 ms per frame does not slow down the pane next to it | Passed: in six runs, the fast one used at least 281 of 282 refreshes |
| A single changed row reaches the screen in the next frame | Passed: 0 of 80 rows came later, in every run. The changes come at any moment between two refreshes |

More than the exit check asks for:

- **`Frame` says the right time:** 81 to 90 of 99 pictures were seen exactly when it was promised, at most 3 of them later, the others earlier.
- **An app that asks for frames and draws nothing** causes no work after the first answer.
- **On GNOME, with the locked UI service,** a layer that changes 200 times with a pause before each, and 200 times without one:

| Milliseconds: median, 95%, longest | With pauses | Without a pause |
| --- | --- | --- |
| The app waits for `Frame` | 1.4, 3.0, 5.1 | 1.3, 2.7, 4.7 |
| From the change until it is seen | 3.3, 7.3, 58.1 | 15.4, 16.6, 19.0 |
| Seen earlier than promised | 9.4, 17.3, 18.3 | 0.0, 1.2, 3.2 |

The error after a pause comes from this desktop and not from our clock. Without a screen it has no rhythm while it rests, and draws at once: the pictures are then spread evenly between two refreshes. **What a real screen does there is measured in phase J.**

| Decided while building | Why |
| --- | --- |
| **An app that has nothing on its way gets `Frame` at once.** The desktop is only asked when a commit is on its way | Before, it had to wait for the desktop first, and then its picture came one refresh later than possible. With this mistake planted, the test finds 80 of 80 rows late, and 0 of 80 without it |
| A picture counts as reachable until a quarter of a refresh before it is seen | The desktop puts it together a few milliseconds earlier |
| `Why::InUse` is gone: an app may draw into a buffer that is still visible | It spoils only its own picture, and checking it would need a lock for each buffer |

**Open:** a window on two screens with different scales. The desktop decides which scale it gets (`wp_fractional_scale_v1`), and the desktop without a screen was only tested with one.

**Tests of the whole workspace,** in a copy of this phase outside of the repository: 98 test programs, the desktop tests on GNOME (4 in `frt`, 2 in `frt-shell`), `cargo fmt`, `cargo clippy` without a warning, 2,000 `ui-runs`, 20,000 `shell` runs. **97 programs pass, and one does not:**

| Test | What happened |
| --- | --- |
| `no_limit_can_be_exceeded_alone`, in `hostile` of `frt-store` | **Fails:** its longest write took 848 to 914 ms in six runs, five of them alone, and the limit is 800 ms. This phase does not change `frt-store`, and it is the same program file that passed in phase B with 798 ms. Next to it, the desktop of the computer used two to three processors all the time. **The limit is too close to what the store needs, and that is open** |
| 32 other programs | Failed at the first attempt and passed when they were repeated. For most of them `/tmp` was full. `a_receiver_that_never_reads_is_limited` of `frt-store` had taken 530 ms next to other work |

## D — Scrolling

New: `scroll.rs` in `frt-shell`, which moves lists without the app, draws the scrollbar, and shows grey lines where rows are missing. `pages.rs` in `frt-ui`: a list is drawn in pages of their own layers, and only pages that nobody sees are drawn again. `Scrolled` in the contract, which tells the app what the user has moved and which rows are wanted next.

| Exit check | Result |
| --- | --- |
| 10,000 rows, 60 s at different speeds, while the app computes for 300 ms of every second: every refresh is used, except at most 1 in 1,000 | Passed with our own compositor: 3,316 of 3,316. **On GNOME, 3,583 of 3,594 were used, 1 in 330 was not.** GNOME misses as many alone, see below |
| A simple program draws the same list for 100 random positions, and the pictures are equal | Passed for 420 positions, with scales of 100, 125 and 150%. Pixels differ by at most 1 of 255, because the renderer works in tiles of 4 × 4 pixels |

**What GNOME misses by itself:** in the same desktop without a screen, a square that GNOME moves without any of our programs got 3,583 of 3,595 refreshes, and its longest pause was 68 ms. With our list it was 3,583 of 3,594 and 77 ms. The test on GNOME therefore allows 1 in 100. **Whether a real screen misses any is measured in phase J.**

In these 60 s, the app drew 612 frames on our compositor and 274 on GNOME. In 1,018 of the 3,316 pictures, some rows were not there yet, and there were grey lines instead: the test jumps far on purpose, and the app is busy for a third of the time.

| Decided while building | Why |
| --- | --- |
| **A list has several pages, each with its own buffer** and about half a screen high, instead of one buffer that is used in a circle ([D4](ui_u2_plan.md#4-decisions)) | Rows that are added above only move the pages, and nothing is drawn again. A page that nobody sees can be drawn while the visible ones stay as they are |
| **Both sides may move a list at the same moment.** `Scrolled` names the last frame that the UI service knew, and the app adds what it has moved since then | Without it, rows that arrive above the visible ones made the list jump when the user scrolled just then |
| The list moves by whole pixels of the screen | Otherwise, text is blurred while it moves |
| Fingers on the touchpad move the list once for each picture, and the wheel glides | A touchpad reports more often than the screen shows something |

**Planted mistakes,** each in a copy of its own. The unchanged copy has none.

| Mistake | Found by |
| --- | --- |
| No pixel is reported when only a layer has moved (1 in the plan) | `a_list_moves_without_its_app` and the 60 s of scrolling |
| A page that is visible is drawn into (8 in the plan) | `a_list_looks_the_same_wherever_the_user_has_moved_it` and `a_remote_pane_shows_the_same_as_one_that_is_drawn_at_once` |
| The list jumps back when its rows arrive late (9 in the plan) | 4 tests, among them `a_jump_does_not_wait_for_the_app` |
| The app does not add what it has moved since the frame | `a_list_looks_the_same_wherever_the_user_has_moved_it` |
| The app forgets what it has moved, but not drawn yet | **At first, nothing found it.** `the_user_and_the_app_move_a_list_before_the_next_frame` is new because of that |
| Rows lie between two points | `a_list_looks_the_same_wherever_the_user_has_moved_it` |
| Fingers do not wait for the next picture | The 60 s of scrolling |

**The simulator had to learn something:** since this phase, a list draws the rows that nobody sees yet in frames after the first one. `ui-runs` did not wait for them, took them for the answer to a change, and failed. It waits for them now.

**Tests of the whole workspace,** in a copy of this phase outside of the repository: 98 test programs, the desktop tests on GNOME (4 in `frt`, 3 in `frt-shell`), `cargo fmt`, `cargo clippy` without a warning, 2,000 `ui-runs`, 20,000 `shell` runs. **97 programs pass, and one does not.** This phase changes none of the crates below:

| Test | What happened |
| --- | --- |
| `no_limit_can_be_exceeded_alone`, in `hostile` of `frt-store` | **Still fails,** as in phase C: 860 ms, and 893 ms alone, and the limit is 800 ms |
| Library of `frt-store`, library of `frt-sync` | Four tests and one test exceeded their time next to other work. All 233 and 163 passed alone |
| `broken`, `new` and `needs` of `frt-cli` | `/tmp` was full. Passed with enough space |
