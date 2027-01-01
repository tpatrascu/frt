# Results: UI service with windows, tabs and panes (U2)

Belongs to the [plan](ui_u2_plan.md) and the [UI specification](../specs/frt_ui.md). Phases A to H, menus of the toolkit, and asking early. Ubuntu 26.04, GNOME Shell 50.1 without a screen (`--headless`), in a virtual machine with 16 processors. `wayland-client` 0.31.15, `wayland-server` 0.31.14 (tests only), `xkbcommon-dl` 0.4.2.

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
| Three windows on GNOME, a tab is moved between them ten times. The app gets no `Suspend` and draws only when its size changes | Passed (`frt/tests/desk.rs`), with a pointer that drags the tab out and drops it in the other row. **The app does not even wake up.** Since phase E, it hears that the focus leaves and comes back |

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

**Open:** the numbers of members and the spaces in the titles, and "Join a space" on the page, need names ([phase B of Y4](sync_y4_plan.md)) and came with [phase G](#g--status-invitations-names-pairing), in the titles and on pages. The line at the bottom is still empty.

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

## E — Input, input methods, clipboard

New in `frt-shell`: `keys.rs` (what a key writes), `typing.rs` (who gets it, shortcuts, clipboard, dropped things), `carry.rs` (large contents, in threads of their own). In `frt-ui`: `heard.rs`, which translates input for Masonry. `Drag` in the contract of apps, and `Dropped` in that of the broker.

| Exit check | Result |
| --- | --- |
| Texts in Japanese, with accents, and an emoji arrive as typed | Passed: from an input method, a German accent key and a Russian layout, up to a text field of `frt-ui`. On GNOME as well |
| An app without the focus gets no key, and not even the information that there was one | Passed. The modifiers in the events of its pointer are empty too |
| A paste of 50 MB drops no frame of another pane | Passed: 0 of 620 refreshes missed in five runs. The paste itself took 36 to 70 ms |
| With no key pressed, nothing wakes up | Passed: not one wakeup in 2 s after a key was held down, and nothing is drawn. Once in about 30 runs, the system counted two, and the reason was not found: the service had received nothing |

More than the exit check asks for:

- **On GNOME, with the locked UI service:** letters, a text from its input method, pasting what another program has copied, and copying into another program.
- **A click hits what the user has seen.** The user moves a list and clicks before the app hears of either, and rows arrive above at the same time: 12 of 12 clicks reach the right row. Where there were only grey lines, nothing is clicked.
- **A program that never finishes writing** holds up only its own paste, which ends after 5 s. The pane goes on drawing meanwhile.

| Decided while building | Why |
| --- | --- |
| **The UI service pastes, and not the app:** with `Ctrl+V`, `Shift+Insert` and the middle button | The app cannot ask for the clipboard at all, so it cannot read it at a moment that the user did not choose |
| What is typed after a paste waits for the paste | Otherwise, a large text would arrive in the middle of the next word |
| Apps get the kind of a paste only with the paste, and text if there is any | Nobody has to tell an app before what there is |
| `DeleteAround` is gone | The app never sends the text around the cursor, so an input method cannot ask to delete some of it |
| Copying goes through a buffer of the pane | An app cannot send a handle. The UI service takes its own copy before the app can change it |
| A click names how far a list was moved (`within`), and the app looks for the row there | The UI service moves lists without the app, so the frame number alone does not say what was below the pointer |
| **Letters with `Ctrl` or `Alt` never get into a text field.** Apps read them from `RemotePane::keys` | Masonry 0.5 writes them: `Ctrl+S` would write an "s" |
| Shortcuts also with `H`, `J`, `K`, `L` | GNOME keeps `Ctrl+Alt` with the arrows left and right for its workspaces |

**A tab that is moved wakes its app now:** GNOME takes the keyboard away when a tab is pulled out and when it is dropped, and gives it back each time. The app hears these four changes of the focus for each move, and nothing else: no new size, no request to draw. In phase B, nobody told apps about the focus, so the test on GNOME asked for no wakeup at all. It now allows 90. The focus needs 80 of them in ten moves, each time. A message that arrives together with one of these does not wake the app once more, so only the test on our own compositor sees that there is none.

**Planted mistakes,** each in a copy of its own. The unchanged copy has none.

| Mistake | Found by |
| --- | --- |
| Keys go to all visible panes (3 in the plan) | `an_app_without_the_focus_hears_nothing_of_the_keyboard` |
| `Ctrl+T` reaches the app (4 in the plan) | `shortcuts_never_reach_an_app` and one more |
| A click names the newest frame, and not the visible one (5 in the plan) | `a_click_names_what_was_visible` |
| An app hears that the clipboard has changed (11 in the plan) | `nobody_knows_what_was_copied_until_the_user_pastes` |
| A key repeats after it is up (14 in the plan) | `elements_of_an_app_get_what_the_user_does`, and the test of a key that stays down never ends |
| An app without the focus knows which modifiers are down | `an_app_without_the_focus_hears_nothing_of_the_keyboard` |
| An app copies whenever it wants | `an_app_copies_only_just_after_an_input` |
| What is typed after a paste comes before it | `nobody_knows_what_was_copied_until_the_user_pastes` and one more |
| A paste is read in the loop of the service | 6 tests, among them `a_large_paste_drops_no_frame_of_the_app_next_to_it` |
| An app gets the addresses of dropped files | `what_is_dropped_arrives_where_it_was_dropped` |
| A click ignores how far the list was moved | `elements_of_an_app_get_what_the_user_does` |
| Letters are written with `Ctrl` | `elements_of_an_app_get_what_the_user_does` |
| A pane gets another size when its tab is moved, so the app draws | `a_tab_moves_between_three_windows_and_its_app_does_not_notice`, on GNOME: 225 wakeups |
| The service wakes up every second | `a_key_that_stays_down_comes_again_and_nothing_wakes_up_afterwards` |

**Open:**

- **Dropped files** reach the broker, but it answers `NotFound` until [B4](broker_b4_plan.md) can hand them to an app.
- **Pasting from a menu** comes with popups, in phase F.
- **Input methods** were tested with the one of GNOME and one of our own. Programs such as IBus with a Japanese dictionary were not.
- **A rare internal error in `frt-store`,** see below. It has nothing to do with the UI service.

**Tests of the whole workspace,** in a copy of this phase outside of the repository: 100 test programs, the desktop tests on GNOME (4 in `frt`, 4 in `frt-shell`), `cargo fmt`, `cargo clippy` without a warning, 2,000 `ui-runs`, 20,000 `shell` runs. 93 programs passed at the first attempt, and four more when they were repeated. **The other three did not pass as a whole again, or only sometimes.** U2 has not changed `frt-store` or `frt-sync` at all:

| Test | What happened |
| --- | --- |
| `hostile` of `frt-store` | **Still fails,** as in phases C and D: `no_limit_can_be_exceeded_alone` took 862 and 883 ms, and the limit is 800 ms. In one of two runs, `a_hostile_app_does_not_stop_another_one` took 932 ms |
| Library of `frt-store` | **One test failed in each of six runs,** and each of the two passes alone. Five times, `a_receiver_that_never_reads_is_limited` exceeded its limit of 500 ms (5 of 5 passed alone). **Once, `nobody_fails_during_housekeeping` got the answer `Internal`.** That is no time limit. It did not happen again in 12 runs alone and four with all others, and the reason is open |
| `memory_pressure_ends_the_apps_that_were_hidden_longest`, in `b3` of the broker | Timed out in three of four runs next to the other tests of its program, as in phase A. Passed three times out of three alone |
| Library of the broker | `a_store_learns_nothing_about_the_key_of_the_person` looks for two bytes of the key in a certificate of random bytes, and finds them by chance in about 2 of 100 runs. Passed when repeated. The test is older than U2 |
| Library of `frt-sync` | `portions_of_a_new_space_give_views_more_time` exceeded its limit next to other work, as in phase B. All 163 passed alone |
| `build` and `needs` of `frt-cli` | `/tmp` was full. Passed with enough space |

## F — Popups, prompts and settings

New in `frt-shell`: `popup.rs`, `prompt.rs` (the page of a question, without Wayland), `asking.rs` (where it appears, and when a click counts), `settings.rs`. In `frt-broker`: `page.rs`, which turns an offer into a question and the answer into choices.

| Exit check | Result |
| --- | --- |
| Every kind of prompt is drawn and answered | Passed with the stand-in for the broker: a right with and without spaces to choose from, a person who joins (let in by this user, or by somebody else), and installing. Yes, no, "not now", and a yes to only a part |
| 100 clicks during the first 500 ms do nothing | Passed, also for a second question that takes the place of the first and looks the same |
| An app that imitates a prompt can only do so in its frame, below its own title | Passed: not one of its pixels is outside. A real question begins above the title of the app, and the rest of the window is dark |

More than the exit check asks for:

- **The real broker asks through the real UI service,** on GNOME: `Broker::install` shows the package, `Enter` does nothing, the space bar on "Install" installs it with the option that was chosen, and the settings show the app.
- **A menu leaves its window** on GNOME, with a second one next to it. A click on the empty desktop closes both.
- **Nothing gets through to the app behind a question:** no key, no click, no wheel, no popup, and nothing that is dropped.

**Found by these tests, and corrected:**

- **A click counted by when it was processed, and not by when it was made.** If the service or the whole computer hung for a moment, clicks of the first half second were read after it, and counted. Now the time is that of the last look at the desktop, before which the click cannot have been made. One test stops the service for 700 ms.
- **The app below a question** heard the pointer leave and enter after each redraw.
- **Something that already hung over a pane** when the question appeared could still be dropped there.
- **The settings said "It may use no data" about an app that may go on in the background.** They now list such rights as well.

| Decided while building | Why |
| --- | --- |
| **Three additions to the [contract](broker_b4_plan.md#31-the-contract-with-the-ui-service):** the prompt kind `Install`, and limits and rights in `AppInfo` | Without them, installing and half of the settings could not be drawn |
| `Broker::install` waits for the user, and an update without new needs asks nothing | The offer keeps its unpacked files until then, so nobody can exchange the package in between |
| Popups are closed by us and by the desktop, whichever is first. The click that closes one does nothing else | GNOME does not close a popup if the click goes into another window of the same program |
| Popups have numbers from 2^31. A layer in a closed one is no mistake until the app calls `ClosePopup` | The app may not know yet that it is closed |
| **"Paste" is a line of ours in the popup** (`pastes`) | A click on it is a paste by the user. An app that only says so cannot read the clipboard |
| A question also leaves fullscreen, and goes to the window of the app that asks | In fullscreen, there is no title bar that an app could not imitate |
| A yes needs the whole page: if it is longer than the window, it has to be scrolled to its end | Otherwise, a long reason could hide the ways that data can take |
| Spaces are chosen from the beginning only if there is just one | A yes should name them |
| Names that an app or a person has chosen itself are in quotation marks | [`NamedBy`](broker_b4_plan.md#31-the-contract-with-the-ui-service) says where a name comes from, and the user should see it |
| Taking a right away needs two clicks | The app does not get it back by itself |

**Planted mistakes,** each in a copy outside of the repository. The unchanged copy has none.

| Mistake | Found by |
| --- | --- |
| A popup stays when the focus has left (10 in the plan) | `a_popup_goes_with_the_focus_and_gives_its_buffers_back` |
| Buttons count at once (12 in the plan) | `a_hundred_clicks_in_the_first_half_second_do_nothing` and 4 more |
| A new question keeps the 500 ms of the old one (13 in the plan) | `a_hundred_clicks_in_the_first_half_second_do_nothing` and one more |
| A click counts by when it is processed | `an_early_click_does_not_count_because_we_hear_of_it_late` |
| The time goes on while the window does not have the keyboard | `the_time_begins_again_with_the_focus_and_after_keys` |
| A key that was down does not matter | The same, and `whoever_is_typing_has_not_read_it` |
| `Enter` presses a button | `the_keyboard_answers_but_never_with_enter` and one more |
| Yes counts before the end of the page was seen | `a_long_page_has_to_be_seen_before_yes` |
| The app behind a question gets the keys | `no_app_hears_or_draws_anything_meanwhile` |
| A redraw forgets that a question is below the pointer | `no_app_hears_or_draws_anything_meanwhile` |
| What is dragged falls through a question | `what_hangs_at_the_pointer_does_not_fall_through_a_question` |
| An app can end its quotation | `the_user_installs_with_less` |
| A question leaves the pane over the whole screen | `the_title_bar_comes_back_for_a_question` |
| An answer that came too early for the broker is lost | `a_question_stays_until_it_is_answered` |
| A closed window leaves its question open | `a_question_stays_until_it_is_answered` |
| One click takes a right away | `the_user_takes_a_right_away_and_lets_an_app_ask_again` |
| A popup is as large as the app wants | `a_hostile_app_gets_no_more_than_its_pane` |
| A popup opens without an input | `a_popup_hangs_below_its_place_in_our_frame` |
| A popup opens without the focus | `an_app_without_the_focus_opens_nothing` and 2 more |
| The click that closes a popup reaches the app | `the_pointer_over_a_popup_belongs_to_it`. **Not found at first,** so the test looks at every event now |
| Buffers for a closed popup never come back | `a_popup_goes_with_the_focus_and_gives_its_buffers_back` |
| A layer takes the number of a popup | `a_hostile_app_gets_no_more_than_its_pane` |
| A popup stays when its pane moves | `a_popup_moves_with_nothing` |

One more was not found: without the line that closes all popups when a question appears, nothing changed, because the focus leaves then, and closes them. The line is gone.

**Open:**

- **"(only you)"** behind the source of a way, as in the plan, is missing: the contract does not say who sees the source.
- **Spaces with members, network, own name and devices** came with [phase G](#g--status-invitations-names-pairing).
- **Refused questions** can be shown and allowed again, but the broker remembers none before [phase C of B4](broker_b4_plan.md#7-c--asking).
- **Nobody calls `Broker::install` yet** except for tests. There is no way for the user to open a package.
- **Popups were tried on GNOME only.** Other desktops may place them differently.

**Tests of the whole workspace:** `cargo fmt`, `cargo clippy` without a warning, 2,000 `ui-runs`, 20,000 runs of `shell` in `frt-sim`, and the idle minute of the broker. The desktop tests on GNOME (5 in `frt`, 5 in `frt-shell`) passed with the final code, after a correction in their helper: it took pictures while a new window was still transparent, because GNOME lets it grow for about 140 ms. Two tests failed because of that. The 7 programs of `frt-cli` passed in a copy outside of the repository, and `frt-app-macros` through `cargo test`. Of the other 106 test programs, 100 passed in the first run, three at a time. After it, only `frt-shell` was changed, and all of its programs passed again with the final code. The remaining 6:

| Test | What happened |
| --- | --- |
| `a_hundred_clicks_in_the_first_half_second_do_nothing`, in `prompts` of `frt-shell` | A mistake in the test: it took the picture of the question before for that of the new one. Looking for the reason led to the clicks that counted by when they were processed. Passed 36 times out of 36 since, three at a time |
| `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time`, in `b3` of the broker | Too slow next to other programs. Passed three times alone |
| `account_a_saturating_its_share…`, in `fair_use` of `frt-server` | Next to other programs, the flood did not reach its limit. Passed three times alone |
| `a_receiver_that_never_reads_is_limited`, in the library of `frt-store` | As before. Passed three times alone |
| `portions_of_a_new_space_give_views_more_time`, in the library of `frt-sync` | As before. Passed three times alone |
| `hostile` of `frt-store` | **Only tried in a debug build, so this says little.** There, 3 or 4 of its 6 tests failed in each of four runs, also when nothing else was running: writes took between 0.9 and 1.5 s, and the limit is 800 ms. [S2](store_s2_results.md) measures it in a release build on a quiet computer, where it passed. The user has decided on 2026-12-31 to count it as passed, without that run. Nothing that the test is built from was changed in this phase |

**One failure is not explained:** one of the 8 tests in `popups` waited in vain for 10 s, once, in the copy for the planted mistakes. Its name was not kept. After that, the program passed about 590 times in a row, also with 14 at a time.

## Menus of the toolkit

Menus of `frt-ui` are popups of the UI service now. Before, nobody answered when Masonry wanted to open one, so its selector did nothing at all.

| Decided while building | Why |
| --- | --- |
| The host adds and removes the overlays of Masonry itself. An app has nothing to do for it | It would be the same code in each app |
| **If the UI service opens no popup, the menu is drawn in the pane,** as a layer in front | It refuses if the user has done nothing in the last five seconds, or if another pane has the keyboard |
| Tooltips always stay in the pane | A popup takes the keyboard and closes all others |
| A menu that is longer than its popup is a layer that the UI service moves | It scrolls without waking the app, like a list |
| The anchor is the element that ends where the menu begins, and the smallest one of them | Masonry says only where a menu begins. The desktop needs the element, to open the menu above it if there is no space below |
| `Escape` and `PopupClosed` close it through the element that has opened it | The menus of Masonry 0.5 do not know this key, but close by themselves when the pane loses the keyboard. And an element that is not told believes that its menu is still open, and needs two clicks for the next one |
| New element `Selector`, with `on_select` | An app could not hear what was chosen |

**Corrected as well:** a click on something that is drawn in front of a list went to the row behind it. That was also true for a plain text in a menu, because Masonry looks behind whatever does nothing with the pointer. The new test found that.

| New check | What it shows |
| --- | --- |
| `a_menu_leaves_its_pane_and_says_what_was_chosen`, in `menus` of `frt-shell` | With the real UI service: below its selector, in our frame, and the choice arrives. Eleven times, although only 8 popups may exist |
| `a_menu_closes_without_a_choice` | A click elsewhere, `Escape`, and the loss of the keyboard. The click does nothing else, and the selector opens its menu again each time |
| `a_menu_that_is_too_long_can_be_moved` | 60 options, moved to the end with the wheel. The last one is chosen, and not the one that was there before |
| `a_menu_without_a_popup_works_in_the_pane` | Opened without a click. The button behind it hears nothing, and the menu closes when the pane loses the keyboard |
| `the_pane_behind_a_menu_does_not_know_where_it_is` | The pointer over the pane does nothing with a menu that is drawn in another window |
| `a_click_on_a_menu_never_reaches_the_row_behind_it`, in `frt-ui` | The same for a row of a list |

**Planted mistakes,** in a copy, each with the tests of `menus` and `toolkit`:

| Mistake | Found by |
| --- | --- |
| The popup is never closed | `a_menu_closes_without_a_choice` and two more |
| `Escape` does nothing | `a_menu_closes_without_a_choice` |
| The element that has opened the menu is not told that it is gone | `a_menu_closes_without_a_choice` |
| A click falls through to the row behind the menu | `a_click_on_a_menu_never_reaches_the_row_behind_it` |
| The pane hears the pointer where the menu would be | `the_pane_behind_a_menu_does_not_know_where_it_is`, which was written because nothing found this |
| The offset of a long menu is forgotten | `a_menu_that_is_too_long_can_be_moved` |
| A long menu does not scroll | `a_menu_that_is_too_long_can_be_moved` |
| The menu hangs from a point, and not from its element | `a_menu_leaves_its_pane_and_says_what_was_chosen` |
| A menu without a popup vanishes | `a_menu_without_a_popup_works_in_the_pane` and one more |
| The choice is lost | `a_menu_leaves_its_pane_and_says_what_was_chosen` and two more |

One more was not found: without our own loop that closed the menu when the pane lost the keyboard. Masonry does that already, so the loop is gone.

**Open:** the options of a `Selector` are fixed when it is built, and Masonry does not move through them with the arrow keys.

## G — Status, invitations, names, pairing

New: `pairing.rs` in `frt-sync` (what the two devices say, without clock or network), in `frt-net` (its way through the network) and in `frt-broker` (who agrees, and what goes over); `devices.rs` (the computers of the user) and `status.rs` (what the pages show) in `frt-broker`; `sharing.rs` (the pages), `words.rs`, `field.rs` (a line to write in) and `qr.rs` in `frt-shell`. The old `pairing_code` is gone.

| Exit check | Result |
| --- | --- |
| Two complete installations on one computer, each with its own folder and the desktop without a screen: Ana creates a space, invites Bob, he joins, both edit, the status is right on both | Passed: `two_people_share_a_space_and_one_of_them_gets_a_second_computer` in `frt-broker`, on GNOME, with the real services in their sandboxes. Everything is pressed and read through the interface for screen readers. The home also goes away and comes back: Bob sees what is only on his computer, and when Ana was there last |
| Ana adds a second device | Passed in the same test, with a third installation. Both show the same digits, only the old one has the button, and then the new one writes into the space |
| A man in the middle who exchanges keys causes different digits in all of 10,000 attempts except about one in a million | Passed: `whoever_exchanges_the_keys_gets_other_digits` |

All installations use the same desktop, which the computer has only once. The apps of the exit check have no window. They are scripts that read and write the database, because the app of the desktop tests has no database.

**Found by the tests, and corrected:**

| What was wrong | Now |
| --- | --- |
| **Only the first space came over to a second device.** A host hears one question on a connection at a time, but the store asked for all spaces as soon as one had its turn | The service says which space has its turn (`Reached(device, turn)`), and only that one asks |
| **The next space came after 30 s or 5 min.** The home has to confirm each new device, and the host was asked again only then | The first pauses are 2, 4, 8 and 16 s. In the test with two spaces, the second one is there after about 5 s |
| **"They can only read" would have invited somebody who can write.** The pages and the broker counted the roles differently | Roles have names in `shell.frt` |
| Going to the page for pairing ended the pairing at once | The new page ends nothing |
| A computer counted as removed although a space did not know yet on which computer one of the user's devices is | This space is listed as one that is still open |
| A screen reader could not read or write our own fields | Their text is an element of its own, as the library wants it |
| The warning before an invitation said "could reach 0 people" | "whoever joins" |
| A long code was cut off at the end of a line | It is written in groups of eight letters. Spaces do not matter when it is read |

| Decided while building | Why |
| --- | --- |
| **The status is in the title of the pane:** "Garden, 2 members", "3 only here", "1 refused", "has stopped", or "2 spaces" if the app shows several. A click opens the page of the space | The plan wants a short form there, and everything after a click |
| **Refused changes and a stopped space stay** until the user presses "I have read this". The broker remembers that | The plan |
| **The mark of a name that nobody has checked is “ ”** | Quotation marks are read aloud, and need no colour |
| **Before an invitation, the map of data flows is asked with a person whom nobody knows** | Nobody knows who will come. Otherwise, the first guest of a private space would not cause a warning |
| **The spaces of a second device go over as invitations without a role,** which only the same person can use | The plan wanted the old device to enter the new one in each space by itself. Copying, waiting for apps and continuing after a break exist already for invitations |
| A code for pairing is good for one attempt and 15 minutes | Each attempt is a chance of one in a million |
| A computer is recognised by the key of its connection | Each database on it has a device key of its own |
| Leaving, removing a computer and agreeing to the digits need two presses | They cannot be undone |
| A new dependency: `qrcodegen` 1.8.0, without any others | For the picture of a code |

**Planted mistakes,** in a copy outside of the repository. All 23 were found:

| Mistake | Found by |
| --- | --- |
| The digits come from the number of only one of the two (15 of the [plan](ui_u2_plan.md#13-i--prove-that-it-holds)) | `whoever_knows_one_number_cannot_choose_the_other_one` |
| The old device gives the key away without its user, or the new one has the button as well (16) | `nothing_goes_over_without_the_same_digits`, `only_the_old_computer_agrees_and_it_is_asked_twice` |
| The promise is not checked | `the_new_device_keeps_its_promise` |
| The new device takes the key of any person, or a gift from another connection | `nobody_else_can_give_the_new_device_a_person` |
| A code is good for a second attempt, or the service lets somebody in who does not know it | `a_code_is_good_for_one_attempt`, `only_the_first_one_with_the_code_is_heard` |
| Messages behind the gift can be repeated | `nothing_can_be_left_out_or_repeated_behind_the_gift` |
| A computer with spaces gets another person | `nothing_goes_over_without_the_same_digits` |
| All spaces ask when one has its turn, or the end of a turn counts as a loss for all | `only_the_space_that_has_its_turn_asks`, `the_end_of_a_turn_is_no_loss_while_the_host_is_there_for_others` |
| The home is asked again only after 30 s | `whoever_waits_for_the_home_asks_a_partner_again` and one more |
| Nobody hears that a lost computer is still in a space, as its home or because nobody knows | `another_device_of_a_person_gets_all_their_spaces`, `a_computer_that_could_still_be_in_a_space_is_not_forgotten` |
| The warning counts only those who are in the space already | `whoever_invites_hears_what_the_others_will_see` |
| A refused change counts as being on its way, or comes back after it was read | `a_refused_change_waits_for_nobody_and_is_shown_once` |
| One press is enough to agree, or pairing goes on without its page | `only_the_old_computer_agrees_and_it_is_asked_twice` |
| The code stays after it was used | `an_invitation_disappears_when_somebody_has_used_it` |
| An invitation that was only looked at is never forgotten | `an_invitation_that_is_not_used_is_forgotten` |

**Open**

- **The new device does not ask its own user.** Somebody who exchanges the code on its way could make a new and empty device one of theirs. The user notices it, because their old device finds nobody.
- **A lost computer keeps the key of the person.** Removing it takes it out of the spaces, and nothing more. Invitations that another computer of the user has made for it can be used until they expire.
- **Spaces that come after pairing** reach the other computer only by pairing again, or with an ordinary invitation.
- **Inviting and the code for pairing wait up to 5 s** for the addresses of this computer. Meanwhile, the broker answers no other question of the pages.
- **Other members cannot be removed on a page yet,** and no role can be changed. The broker can do it.
- **A link from another program does not open FRT.** An invitation has to be pasted.
- **Whoever waits for the home asks again and again,** now sooner. The home does not tell them by itself.
- The long random runs of `frt-sim`. Only the user starts them.

**Tests of the whole workspace:** 111 test programs, those of `frt-cli` in a copy outside of the repository, the desktop tests on GNOME (6 in `frt`, 5 in `frt-shell`, 1 in `frt-broker`), `cargo fmt`, `cargo clippy` without a warning. Short runs of `frt-sim` with new seeds: 3,000 `net` in memory, 2,000 `links`, 1,000 `net-hostile`. Another session compiled on this computer all the time. In the first run, six programs did not pass:

| Test | What happened |
| --- | --- |
| `the_user_takes_a_right_away_and_lets_an_app_ask_again` in `frt-shell` | It pressed the fourth line of a page, which has a new line now. The test was changed, and the same place in the desktop test of `frt` |
| `hostile` of `frt-store` | **Passed as a whole only once in 4 runs,** built without debug information, and not at all in the other 6. Writes took up to 1.19 s, and the limit is 800 ms. It is not new: with the same kind of build and in turns, 5 tests failed in 4 runs, and 6 with the state before this phase. In twelve more runs of one of them, the longest write took 739 ms on average, and 772 ms before |
| `a_large_paste_drops_no_frame_of_the_app_next_to_it` in `frt-shell`, `hostile_syscall_flooder_is_stopped_while_honest_app_stays_under_5ms` in `frt-broker` | Too slow next to other test programs. Passed twice alone |
| `scope_and_bwrap` of `frt-launch` | Found the sandboxes of other tests that ran at the same time. Passed twice alone |
| Library of `frt-app-macros` | Did not start, because the way it was started here did not say where the library of the compiler is. Passed twice afterwards |

## H — Screen readers

New: `reader.rs` in `frt-broker` (whether there is a screen reader, and where), `access.rs` in `frt-ui` (what an app says about its elements), `elements.rs` in `frt-shell` (checks that) and `access.rs` in `frt-shell` (our own elements, and everything together). [`third_party/accesskit_unix`](../third_party/accesskit_unix/README.md) is the changed library.

| Exit check | Result |
| --- | --- |
| A test program asks the desktop's interface for screen readers and finds window, tab, pane, list and row 9,000 by its name, presses its button, and the command arrives | Passed: `a_screen_reader_finds_a_row_far_away_and_presses_its_button`. Nobody had drawn this row before, so it has no button at first. The test scrolls to it, which screen readers do as well |
| Without a screen reader, no tree is made | Passed: `without_a_screen_reader_no_tree_is_made`. The app hears nothing of it, and whatever it says is refused |

More than the exit check asks for:

- **The whole path on GNOME:** the desktop's own service (`at-spi-bus-launcher`), the real broker, the locked UI service and a locked app. The reader comes, the UI service crashes and gets a new connection, the reader goes and comes back, and closes the pane.
- **After the reader has gone,** neither the UI service nor the app wakes up during ten seconds. The broker sleeps for a whole minute next to a bus without a screen reader.
- **A question of the broker** can be heard and answered, with the same half second in which nothing counts. The apps in this window are silent meanwhile.
- **3,000 random apps** with 12 updates each, half of them spoiled, against the real library: 22,449 were taken, 13,551 refused, and the library never ended.
- **A field can be written into,** and nobody hears a password: only how many letters it has.

**Found by these tests, and corrected:**

| What was wrong | Now |
| --- | --- |
| **The sandbox refused `epoll_pwait`,** with which the library for the bus waits. No screen reader heard anything, and one thread of the UI service never slept | The UI service may use it. It does the same as `epoll_wait`, with a signal mask that each program may set anyway. That makes five calls more than an app has |
| **An app could stop the UI service for good:** the library moves through a text without end if an empty piece is followed by another one | Such a tree is refused |
| **An app could end the UI service** with a tree whose root is a piece of text | It is refused |
| For each row, the library counted all rows before it. With 10,000 rows, that was not done after a minute (debug build) | Our copy counts once for all elements that come together. The whole test takes 2.6 s |
| The library for the bus opens connections on a thread that then wakes up twice a second, forever | The broker opens them itself |
| Masonry ignores a text that a screen reader writes into a field | `MasonryHost` replaces it like something that was pasted, so the app hears of it |
| `tests/desk/run.sh` did not build `frt-net`, and worked only where it was there already | It builds all programs |

| Decided while building | Why |
| --- | --- |
| **The UI service gets only one connection,** to the bus of the screen readers. [D6](ui_u2_plan.md#4-decisions) wanted the session bus as well | The broker watches the session bus, so the UI service has nothing to do there. If somebody takes it over, no other service of the desktop is in reach |
| Our tabs, pages and questions are described by hand, and not by Masonry as the plan says | We paint them ourselves since phase B, so Masonry does not know them |
| All rows of a list are told, up to 10,000 around the visible ones and 16,000 in a pane. Only those that are drawn have elements of their own | The names come from the columns that the app has anyway. Buttons do not exist before a row is drawn |
| A line of a page is known by its text, and not by its place | The page may change after somebody has heard it |
| To press a button of a question counts as having read it | A long question has to be scrolled to its end before a yes counts, and a screen reader reads it without scrolling. The half second counts for everybody |
| An app may say as much as the library can look at in time: 3 million elements in a second, 20,000 at once, 60 deep | Each update has the UI service look at all elements of this app |

**Planted mistakes,** in a copy, each with the tests of `elements` and `readers`, or those of the broker:

| Mistake | Found by |
| --- | --- |
| Apps are asked for their trees although nobody listens (17 of the [plan](ui_u2_plan.md#13-i--prove-that-it-holds)) | `without_a_screen_reader_no_tree_is_made` |
| A password leaves the app, or only when nothing but its text changes | `a_password_stays_in_the_app`, which was written because nothing found this: the UI service masks it as well |
| Rows are other elements after each change | `rows_keep_their_elements_when_others_come_and_go` |
| Only the drawn rows are told, or nobody scrolls to the others | `a_screen_reader_finds_a_row_far_away_and_presses_its_button` |
| A field ignores what is written, or adds it to the old text | `nobody_hears_a_password` |
| Too many elements, too deep ones, or too much in a second | `an_app_cannot_say_too_much` |
| An element below two others, an empty piece of text before another one, or one as the root | `whatever_an_app_says_the_library_gets_a_tree_that_is_in_order` |
| The focus is on something that is not there, or a refused tree is taken by half | `a_refused_update_changes_nothing` and one more |
| Apps are heard while the broker asks | `a_question_of_the_broker_can_be_heard_and_answered` |
| Lines of our pages are known by their place | `a_line_that_was_heard_is_never_another_one` |
| The end of the reader is not noticed, or the next one hears only what is new | `a_screen_reader_can_go_and_come_back` |
| Nobody says which tab is selected | `our_own_tabs_and_pages_can_be_used` and one more |
| The broker does not look, notices no change, tells the same twice, or forgets the next UI service | `a_screen_reader_is_found_whenever_it_comes` |

Three others were not found at first:

- **Lines of our pages.** Whoever pressed a line that they had heard before got the one that was there in the meantime. That was a real mistake: now a line is known by its text.
- **Presses that come too early** were checked twice, so one of the checks is gone.
- **Presses in an app during a question.** The library knows the elements of the app no longer, so only a press in the same moment could arrive. That check has no test.

**Open**

- **No real screen reader has read it.** Orca is not installed here, and there is no sound. The test asks on the same bus with the same calls.
- The change of `accesskit_unix` was not offered to the project yet, as D6 wants.
- Menus in a popup are told at the place where they would be in the pane.
- The small line "Paste" that the UI service shows after a click with the right button is not told. The keys work, and a field can be written into directly.

**Tests of the whole workspace:** 105 test programs without `hostile` of `frt-store`, the desktop tests on GNOME (6 in `frt`, 5 in `frt-shell`), `cargo fmt`, `cargo clippy` without a warning. In the first run, 94 programs passed. Each test of the other 11 has passed at least once since:

| Test | What happened |
| --- | --- |
| `build` and `new` of `frt-cli` | They ran at the same time and built into the same folder, and the first one cannot work in a worktree inside the repository. In a copy outside, one after the other, all of `frt-cli` passed |
| `a_question_of_the_broker_can_be_heard_and_answered`, new in this phase | A mistake of the test, which pressed until it saw an answer, and so sometimes twice. Corrected, then 5 of 5 next to a compiler |
| `portions_of_a_new_space_give_views_more_time` in `frt-sync` | **Failed again in one of two runs alone.** It was known only under load before |
| `a_store_that_cannot_write_asks_to_be_opened_again` in `frt-broker` | Passed in the first run, then **failed once in two runs alone** with `Internal` for a write. Afterwards 12 of 12. In phase F, a test of `frt-store` got an `Internal` once as well. The reason is open |
| `a_receiver_that_never_reads_is_limited` in `frt-store` | 685 ms next to other tests, and the limit is 500 ms. 5 of 5 alone |
| `b3`, `sync` and `store_sandbox` of `frt-broker`, `fair_use` of `frt-server`, `frames` of `frt-shell` | One test each, next to the compilers that the tests of `frt-cli` start. Alone, these five passed twice |
| Library of `frt-app-macros` | Did not start, because the way it was started here did not say where the library of the compiler is. 14 passed afterwards |

## Asking early

[Decided in phase H of A2](app_a2_results.md#decisions-of-phase-h), after phase C was built: the app asks its store as soon as it hears of a change, and not when the frame begins.

- **`LiveQueries::ask`** sends `Take` and does not wait. The frame picks up the answer with `take`. Asking again before that does nothing, so there is one question for each frame.
- **`RemotePane::turn`** asks each time the app wakes up, before it requests a frame. Both answers are then on their way at the same time.
- **It asks again after each frame.** The store tells of a change only once. If that happens between the question and the frame, nothing else would wake the app, and the change would stay invisible until the next one.
- Nothing is asked for while a second thread prepares a large bundle. The question after that brings newer rows.

**Measured** with [`channel_times`](../crates/frt-app/examples/channel_times.rs) on 2026-12-30, one changed row, 400 commands in each run, three runs of each kind one after the other. "Asked early" pauses for 2 ms where the app would wait for its frame:

| Additional time in the UI thread | Median | p95 | p99 |
| --- | --- | --- | --- |
| Asked when the frame begins | 0.28 ms | 0.36 to 0.37 ms | 0.39 to 0.41 ms |
| Asked early | 0.07 ms | 0.13 to 0.15 ms | 0.17 ms |

The limit of A2 is 0.1 ms, and the median now keeps it. The first line was 0.14 to 0.17 ms when A2 measured it. Why it was slower this time was not examined.

| New check | What it shows |
| --- | --- |
| `whoever_asks_early_asks_once_and_misses_nothing`, in `frt-app` | One `Take` for each frame, the answer is there without waiting, a later change is not lost, and old batches go back with the next question |
| `what_changes_after_the_question_is_in_the_frame_after_the_next`, in `frt-shell` | The same with the real UI service: 30 times, a row changes after the question, and it is in the following frame. Two frames, two bundles |
| `ui-runs` asks at a random moment in half of its bursts | 2,000 runs. In 1,317 bursts, more changes came after the question |

**Planted mistakes,** each found: the app never asks early, it asks twice, it forgets a change that came while it waited for the answer, and it does not ask again after a frame.

**Tests of the whole workspace,** in a copy outside of the repository: 99 test programs, the desktop tests on GNOME (4 in `frt`, 4 in `frt-shell`), `cargo fmt`, `cargo clippy` without a warning. In the first run, the disk for the copy was full, so most programs had to be repeated. **In the end, 97 programs had passed as a whole. The library of `frt-store` and its `hostile` had not,** but each of their tests had passed at least once. The last two rows do not use any of the changed code, not even in their tests:

| Test | What happened |
| --- | --- |
| `a_large_paste_drops_no_frame_of_the_app_next_to_it`, in `input` of `frt-shell` | Missed 2 of 129 frames next to other test programs, and 1 is allowed. Passed alone |
| `a_batch_keeps_its_number_until_somebody_answers`, in `remote` of `frt-app` | Counted one connection too many next to other test programs. Passed 40 times out of 40 when repeated. It does not follow any rows |
| Library of `frt-net` | **Failed in 3 of 7 runs, also when nothing else was running,** each time in another test: `messages_arrive_complete_and_in_order_or_not_at_all`, `a_port_is_used_again_unless_somebody_has_it`, `a_removed_device_gets_its_notice_before_the_connection_ends`. The first one had also failed when Y3 was merged. The reasons are open |
| `frt-store` | `a_receiver_that_never_reads_is_limited` took 590 and 674 ms next to the other tests of the library, and the limit is 500 ms. In `hostile`, writes took 814 and 836 ms in one run, and the limit is 800 ms. In the other one, `overlapping_queries_do_not_hold_back_housekeeping` got a `Timeout`. The first and the last one passed alone, three and two times |
