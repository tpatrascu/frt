# Audit of `c09db6d` · ui u2 phase A: contracts, program and sandbox of the UI service

Commit of 2026-12-29, range `c09db6d^..c09db6d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 Critical, 8 Medium, 3 Low

The UI service runs in its own sandbox, checks what apps send, and starts again after a crash. One app could end it for all others with a part of a picture that is less than 1/256 of a pixel wide (F-001); this is corrected today. So are layers within layers (F-002, F-003) and apps that stayed frozen after the service had been away (F-006). Still open: apps can create and free buffers without a limit per second (F-004), a very large pane can fail to change its size (F-007), and a removed layer can stay visible after a refused commit (F-008).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | One app can end the desktop connection for all apps | `crates/frt-shell/src/place.rs:48` |
| F-002 | Medium | A changed child of an unchanged layer is never shown | `crates/frt-shell/src/service.rs:129` |
| F-003 | Medium | Clipped parents move their children, and do not clip them | `crates/frt-shell/src/place.rs:24` |
| F-004 | Medium | RequestFrame and NewBuffer have no rate limit | `crates/frt-shell/src/service.rs:487` |
| F-005 | Medium | The test compositor accepts what the protocol does not | `crates/frt-shell/tests/compositor/mod.rs:322` |
| F-006 | Medium | Apps hidden while the UI service is away stay frozen forever | `crates/frt-broker/src/shell.rs:203` |
| F-007 | Medium | Resizing a very large pane exhausts the buffer limit and freezes it | `crates/frt-ui/src/layer.rs:95` |
| F-008 | Medium | Removed layers stay visible after a commit is refused as TooOften | `crates/frt-ui/src/remote.rs:229` |
| F-009 | Medium | Tests of U1 never run with RemotePane | `crates/frt-ui/tests/toolkit.rs:1` |
| F-010 | Low | Any start failure is reported as a missing desktop | `crates/frt-shell/src/main.rs:39` |
| F-011 | Low | A stopped pane disappears without a message and its app stays | `crates/frt-shell/src/service.rs:527` |
| F-012 | Low | Removed layers disappear before the rest of the commit | `crates/frt-shell/src/desk.rs:411` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/build.rs` (13)<br>`crates/frt-broker/interfaces/broker.frt` (4)<br>`crates/frt-broker/interfaces/shell.frt` (112)<br>`crates/frt-broker/src/install.rs` (75)<br>`crates/frt-broker/src/lib.rs` (21)<br>`crates/frt-broker/src/serve.rs` (20)<br>`crates/frt-broker/src/shell.rs` (526)<br>`crates/frt-broker/src/ui_life.rs` (155)<br>`crates/frt-broker/tests/state_and_grants.rs` (23) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:frt-shell` | `crates/frt-shell/Cargo.toml` (27)<br>`crates/frt-shell/build.rs` (15)<br>`crates/frt-shell/interfaces/pane.frt` (174)<br>`crates/frt-shell/src/desk.rs` (799)<br>`crates/frt-shell/src/fonts.rs` (170)<br>`crates/frt-shell/src/keys.rs` (7)<br>`crates/frt-shell/src/lib.rs` (24)<br>`crates/frt-shell/src/main.rs` (69)<br>`crates/frt-shell/src/newest.rs` (61)<br>`crates/frt-shell/src/pane.rs` (423)<br>`crates/frt-shell/src/place.rs` (124)<br>`crates/frt-shell/src/service.rs` (574)<br>`crates/frt-shell/tests/compositor/mod.rs` (877)<br>`crates/frt-shell/tests/desk.rs` (308)<br>`crates/frt-shell/tests/protocol.rs` (353)<br>`crates/frt-shell/tests/remote.rs` (433) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:frt-ui+frt+glue-bundle` | `crates/frt-ui/Cargo.toml` (5)<br>`crates/frt-ui/build.rs` (11)<br>`crates/frt-ui/src/frame.rs` (15)<br>`crates/frt-ui/src/host.rs` (38)<br>`crates/frt-ui/src/layer.rs` (180)<br>`crates/frt-ui/src/lib.rs` (13)<br>`crates/frt-ui/src/remote.rs` (387)<br>`crates/frt-ui/src/render.rs` (55)<br>`crates/frt-ui/tests/sandbox.rs` (2)<br>`crates/frt/Cargo.toml` (2)<br>`crates/frt/examples/desk_app.rs` (23)<br>`crates/frt/src/app.rs` (49)<br>`crates/frt/src/connection.rs` (64)<br>`crates/frt/src/database.rs` (9)<br>`crates/frt/src/lib.rs` (2)<br>`crates/frt/src/pane.rs` (5)<br>`crates/frt/src/windows.rs` (111)<br>`crates/frt/tests/desk.rs` (203)<br>`crates/frt/tests/pane.rs` (2)<br>`Cargo.toml` (10)<br>`crates/frt-app/src/live.rs` (19)<br>`crates/frt-escape/src/attacks.rs` (113)<br>`crates/frt-escape/src/main.rs` (41)<br>`crates/frt-escape/tests/escape.rs` (31)<br>`crates/frt-ipc/src/lib.rs` (2)<br>`crates/frt-ipc/src/loop.rs` (99)<br>`crates/frt-ipc/tests/watched.rs` (83)<br>`crates/frt-launch/src/main.rs` (7)<br>`crates/frt-sandbox/src/bpf.rs` (4)<br>`crates/frt-sandbox/src/bwrap.rs` (4)<br>`crates/frt-sandbox/src/doc_check.rs` (26)<br>`crates/frt-sandbox/src/landlock.rs` (25)<br>`crates/frt-sandbox/src/lib.rs` (18)<br>`crates/frt-sandbox/src/profiles.rs` (58)<br>`crates/frt-sim/src/ui.rs` (26)<br>`tests/desk/desktop.rs` (76)<br>`tests/desk/run.sh` (72) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (157) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/ui_u2_results.md` (53)<br>`specs/frt_ipc.md` (2)<br>`specs/frt_sandbox.md` (2)<br>`specs/frt_ui.md` (6) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "5. A — Contracts, program, sandbox", as of c09db6d^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Write `pane.frt` as in [3.1], and with B4 `shell.frt`. Whoever begins first writes the second one. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Partial | F-002, F-003 | crates/frt-shell/interfaces/pane.frt:133-174. `Why::InUse` (line 65) is declared but never returned. |
| R-02 | **Order at the start:** connect to Wayland, load `libxkbcommon`, open the folder with fonts, take the channel to the broker, then lock. After that, no new connection is possible. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Met | — | crates/frt-shell/src/main.rs:24-42: desktop, xkbcommon, fonts, broker channel, then lock. |
| R-03 | **`Profile::Ui`:** the app profile plus `sendmsg`, `memfd_create`, `ftruncate`, `fcntl` for seals, `pipe2` for the clipboard. Files: `/usr/share/fonts` and libraries, read-only. No `socket`, no `connect`, no `ioctl`. The exact list comes from `strace`, as in B1. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Met | — | crates/frt-sandbox/src/profiles.rs:817-850, 901-909; crates/frt-sandbox/src/landlock.rs:159-171; exact difference to the app profile tested in crates/frt-sandbox/src/doc_check.rs:169-188 |
| R-04 | The broker starts it when the user opens the first window, and restarts it with growing pauses. If Wayland is not there, it says so and does not try again. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Partial | F-010, F-006 | Starts with the first window, pauses grow from 100 ms to 30 s, no retry without a desktop: crates/frt-broker/src/ui_life.rs:45-92 |
| R-05 | **`RemotePane` in `frt-ui`** takes the place of the test window of U1: same `FrameDriver`, buffers in shared memory, `Commit` over the channel. The tests of U1 run with both. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Partial | F-007, F-008, F-009 | RemotePane is there (crates/frt-ui/src/remote.rs), but the tests of U1 do not run with it |
| R-06 | **`tests/desk`** starts GNOME Shell without a screen, in its own bus and folder, and ends it afterwards. If it is not installed, the tests are skipped and say so. A second, tiny compositor of our own (`wayland-server`) checks each request for mistakes in the order of the protocol. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Partial | F-005 | crates/frt-shell/tests/compositor/mod.rs:322-343, 639-643 |
| R-07 | Exit check: An app in the real sandbox shows a coloured area in a window of the desktop without a screen. `frt-escape --ui` passes: no file outside of the fonts, no network, no program, no new connection. 0 wakeups in 60 s. | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Unverified | — | No tests were run |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show c09db6d^:plans/ui_u2_plan.md`) | `sub:frt-broker`, `sub:frt-shell`, `sub:frt-ui+frt+glue-bundle` | Partial | F-005, F-010, F-006, F-009 | plans/ui_u2_results.md section A does not say that the U1 tests were not run with both |

## 4. Canonical findings

### F-001 · Critical · One app can end the desktop connection for all apps

- **Severity / Confidence / Category / Slice / Req:** Critical / Confidence / `security` / `sub:frt-shell` / —
- **Location:** `crates/frt-shell/src/place.rs:48`

**Issue.** - An app commits a `Pixels` layer with position (0,0,1000000,1000000), clip (0,0,100,100) and a 1x1 source in a valid buffer.
- All checks accept it. The cut source is 0.0001 pixels wide, which becomes 0 in Wayland's 1/256 steps.
- A zero width is the fatal protocol error `bad_value`. The UI service ends and every app loses its window.
- The app can repeat this after each restart, so the broker's pauses grow to 30 s.

**Evidence.** pane.rs:190-223 accepts it (`MAX_POINTS` is 1e6) → service.rs:168 `cut` → place.rs:60 → desk.rs:465 `set_source` → wayland-scanner common.rs:523 `(x * 256.) as i32` = 0 → viewporter.xml `set_source` "zero or negative ... raise the bad_value" → desk.rs:239 `Lost` → service.rs:456-457 `end` → exit code 1.

All places: crates/frt-shell/src/place.rs:48-61; crates/frt-shell/src/desk.rs:464-465

**Fix.** Clamp the source size to at least 1/256 and keep it inside the buffer.

**Test.** This exact commit against the test compositor, then assert no mistakes and that a second pane still draws.

**At HEAD.** Fixed (crates/frt-shell/src/place.rs:25-27, 77)

**Checked.** `cut` divides without a lower limit (place.rs:48-61). wayland-scanner writes `(x * 256.) as i32`, so a smaller width becomes 0, and `viewporter.xml` makes that the error `bad_value`. It was traced and not tried.

### F-002 · Medium · A changed child of an unchanged layer is never shown

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-shell` / R-01
- **Location:** `crates/frt-shell/src/service.rs:129`

**Issue.** - Layer 2 lies in layer 1. A later commit changes, moves or adds only layer 2.
- Only surface 2 is committed, then the window. Surface 1 is not committed.
- Synchronized state, position and order count only when the direct parent's state is applied. So the change waits until layer 1 next changes, while the app gets `Ok` and `Shown`.
- `frt-ui` sends only `parent: None` today, so this affects other users of the contract.

**Evidence.** service.rs:127-130 selects only `changed` or `again` → desk.rs:492 commits the child → desk.rs:358-359 commits only the front pixel and the window. Rule: wayland.xml, `wl_subsurface` ("double-buffered state of the parent surface").

All places: crates/frt-shell/src/service.rs:129-137; crates/frt-shell/src/desk.rs:350-361

**Fix.** Also commit every ancestor of a changed surface, from the inside out.

**Test.** Change only the colour and position of a nested layer, on a compositor that follows the rule (see F-010-005).

**At HEAD.** Fixed (crates/frt-shell/src/desk.rs:806-835)

**Checked.** `draw` calls `show` only for changed layers (service.rs:129), and `Desk::commit` commits only the first pixel and the window (desk.rs:358).

### F-003 · Medium · Clipped parents move their children, and do not clip them

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `bug` / `sub:frt-shell` / R-01
- **Location:** `crates/frt-shell/src/place.rs:24`

**Issue.** - `cut` moves a surface's origin to the corner of the clip. Children are placed relative to that surface.
- Parent at y=-100 with a clip starting at y=0, child at y=0: the child appears at 0 instead of -100.
- The parent's clip is never applied to the child either, although `pane.frt` says "Nothing outside of it is visible" and "From the corner of the parent".

**Evidence.** service.rs:168 cuts each layer alone → desk.rs:445 `set_position(place)` in the parent's already shifted surface.

All places: crates/frt-shell/src/place.rs:24-64; crates/frt-shell/src/service.rs:168-169

**Fix.** Compute absolute positions and inherited clips over the tree, then place surfaces from that.

**Test.** Nested layers with a partly clipped parent, comparing the child's place and source.

**At HEAD.** Fixed (`arrange`, crates/frt-shell/src/place.rs:108-140)

**Checked.** `cut` gets only the clip of the layer itself (service.rs:168).

### F-004 · Medium · RequestFrame and NewBuffer have no rate limit

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `security` / `sub:frt-shell` / —
- **Location:** `crates/frt-shell/src/service.rs:487`

**Issue.** - Only `Commit` is limited to 200 per second.
- Each `RequestFrame` makes a presentation request, damage and two commits, without any count.
- A loop over `RequestFrame`, or over `NewBuffer` and `FreeBuffer`, floods the desktop and the single thread that serves all panes.
- The client's Wayland output buffer has no size limit, so memory grows if the desktop falls behind.

**Evidence.** service.rs:487-491 → desk.rs:350-361. wayland-backend client_impl/mod.rs:153 creates the socket with `None` → socket.rs:221-224 `increase_capacity`.

All places: crates/frt-shell/src/service.rs:487-514

**Fix.** Commit at most once per loop turn and only for a new request, and count buffer calls per second.

**Test.** 100,000 `RequestFrame` calls in a second, then assert a bounded commit count and that a neighbour pane still gets frames.

**At HEAD.** `RequestFrame` fixed (crates/frt-shell/src/service.rs:1107). `NewBuffer`/`FreeBuffer` still not counted (service.rs:1113-1137).

**Checked.** `request_frame` commits each time (service.rs:487). Today it only sets a flag, but `new_buffer` and `free_buffer` are still not counted (HEAD service.rs:1113, 1128).

### F-005 · Medium · The test compositor accepts what the protocol does not

- **Severity / Confidence / Category / Slice / Req:** Medium / Confidence / `test-gap` / `sub:frt-shell` / R-06, R-08
- **Location:** `crates/frt-shell/tests/compositor/mod.rs:322`

**Issue.** - `apply` walks into all children, even when the surface between them was not committed.
- `SetPosition` and the order take effect at once. The comment "Nothing here looks before" is wrong.
- This hides B. tests/protocol.rs:300-304 adds layer 3 to the unchanged layer 1 and passes, although that surface waits for its parent under the protocol.
- The results document says that it keeps changes back "as the protocol demands".

**Evidence.** protocol.rs:301 → service.rs:130 (only layer 3) → compositor/mod.rs:340-342.

All places: crates/frt-shell/tests/compositor/mod.rs:322-343, 639-643

**Fix.** Collect children's state, position and order when their parent commits.

**Test.** B's case must fail with the old code.

**At HEAD.** Position and order fixed (crates/frt-shell/tests/compositor/mod.rs:925-962). The `apply` part was not fully checked.

**Checked.** `apply` goes into all children (compositor/mod.rs:340), and `SetPosition` counts at once (compositor/mod.rs:640).

### F-006 · Medium · Apps hidden while the UI service is away stay frozen forever

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-04, R-08
- **Location:** `crates/frt-broker/src/shell.rs:203`

**Issue.** - 5 s after the UI service has ended, the host calls `set_visible(false)` for every pane, so apps without background rights are suspended and frozen. When the service starts again, `start` only clears `hide_at`. Nobody calls `set_visible(true)`.
- Example: the broker runs before the desktop is there. App A starts, and the UI service exits with code 3. After 5 s, A is frozen. The user logs in and opens app B. The service starts and gets the panes of A and B.
- The window of A opens but stays empty. A is frozen, so it never reads its new `Pane` event.
- The same happens after a crash loop once a pause is longer than 5 s (from the seventh crash, 6.4 s).
- The results document says that apps run without a desktop. The test waits 2 s and only checks "not Stopped" (crates/frt/tests/desk.rs:198-201), so it misses this.

**Evidence.** `ended` sets `hide_at` (crates/frt-broker/src/shell.rs:379) → `work` (crates/frt-broker/src/shell.rs:203-207) → crates/frt-broker/src/serve.rs:1647-1658 → `suspend` (crates/frt-broker/src/life.rs:444), then `Freeze` (crates/frt-broker/src/life.rs:466). Restart: crates/frt-broker/src/shell.rs:313-316, without a call to show. The UI service does not send `SetVisible` in this commit: crates/frt-shell/src/service.rs:43-45 marks `launch` as dead code until phase B.

All places: crates/frt-broker/src/shell.rs:203-207, 307-317, 379

**Fix.** Remember that the host has hidden the apps, and set all launches with panes visible in `start` after the handover.

**Test.** Use a stand-in for the UI service that exits with 3. Wait until the app is `Frozen`, start a second app with a service that works, and expect the first app to be `Running`.

**At HEAD.** Fixed. The UI service sends `SetVisible(true)` for every pane that is shown (crates/frt-shell/src/service.rs:741-746, since 3e7d07e)

**Checked.** `start` clears only `hide_at` (shell.rs:313). At this commit, the UI service sends no `SetVisible`.

### F-007 · Medium · Resizing a very large pane exhausts the buffer limit and freezes it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+frt+glue-bundle` / R-05
- **Location:** `crates/frt-ui/src/layer.rs:95`

**Issue.** A layer gets its new buffer before the old one is given back. Old buffers are freed only after a successful commit. So old and new buffers of all layers must fit into 256 MiB together.
- Example: 5120x2880 pixels, a header, and a list about 2780 pixels high with the default overscan (3 screens). The list alone has 171 MB.
- Making the window slightly smaller needs almost the same again. `NewBuffer` answers `TooLarge`, and the frame fails.
- The old buffer is never freed, so every later attempt at a similar size fails too.
- The pane keeps its old picture until it becomes much smaller or gets a new channel. The app only prints a line.

**Evidence.** Kept::fit adds first (layer.rs:95) → SharedBuffers::add returns NoBuffer (remote.rs:77-80) → compose_frame `?` (layer.rs:458) → turn returns before commit (remote.rs:164) → `unused` is never drained (remote.rs:238) → only `eprintln!` (crates/frt/src/windows.rs:99). The limit is in crates/frt-shell/src/pane.rs:112-115 and counts old and new buffers.

All places: crates/frt-ui/src/layer.rs:95-97; crates/frt-ui/src/remote.rs:164-165, 238-241

**Fix.** If `NewBuffer` says `TooLarge`, commit without that layer, free its buffer, and try once more. Or fall back to a list buffer of one screen.

**Test.** RemotePane against the real `Pane` limits, 5120x2880 with a list, then 5120x2860. The new size must be shown.

**At HEAD.** The order "add, then free" is still there (crates/frt-ui/src/layer.rs:97, crates/frt-ui/src/pages.rs:167), as is the limit (crates/frt-shell/src/pane.rs:13). The new list pages were not traced to the end.

**Checked.** `fit` adds the new buffer before the old one is freed (layer.rs:95), and `add_buffer` counts both (pane.rs:112).

### F-008 · Medium · Removed layers stay visible after a commit is refused as TooOften

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+frt+glue-bundle` / R-05
- **Location:** `crates/frt-ui/src/remote.rs:229`

**Issue.** `compose_frame` has already replaced `active_layers` when the UI service refuses the commit. `draw_again` marks chrome, lists and images as changed, but does not restore the removed ids.
- On a 240 Hz screen, commits 201 to 240 of each second are refused while something changes in every frame.
- If one of them removes an overlay or an image layer, that removal is never sent again. The layer stays in front of the pane.
- The next accepted commit then calls `free_buffer` for the overlay's buffer, which is still shown. The service answers `Invalid`, `turn` fails, and the remaining ids of `unused` are lost as well.

**Evidence.** layer.rs:618-624 (`active_layers = next_active`) → remote.rs:229 → crates/frt-ui/src/frame.rs:738-742 → crates/frt-ui/src/layer.rs:274-280 (does not touch `active_layers`) → remote.rs:238-240 → crates/frt-shell/src/pane.rs:123-128 → crates/frt-shell/src/service.rs:508-511.

All places: crates/frt-ui/src/remote.rs:229-233

**Fix.** Keep `removed` of a refused commit and add it to the next one (without ids that are active again), or change `active_layers` only after `Ok`.

**Test.** A service that answers `TooOften` exactly to the commit that removes an overlay. After settling, the layers must equal those of a fresh pane. The existing test adds a second per frame on purpose, so it never sees `TooOften` (crates/frt-shell/tests/remote.rs, `commit`).

**At HEAD.** Still present (crates/frt-ui/src/remote.rs:600; crates/frt-ui/src/layer.rs:620). `not_shown` restores only lists.

**Checked.** `active_layers` is replaced before the answer is known (layer.rs:624), and `draw_again` does not bring the removed numbers back.

### F-009 · Medium · Tests of U1 never run with RemotePane

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui` / R-05, R-08
- **Location:** `crates/frt-ui/tests/toolkit.rs:1`

**Issue.** The plan says "The tests of U1 run with both". Only `RemotePane`'s own test (crates/frt-shell/tests/remote.rs) and the app use it.
- `ui-runs` uses `DeskBuffers` for every second seed. That is a local vector without a channel, `Commit`, `Released` or limits, and its `remove` does nothing.
- So mistakes in `RemotePane::commit`, such as F-008, cannot be found by the U1 tests. The results do not mention this deviation.

**Evidence.** `grep RemotePane` finds only remote.rs, lib.rs, windows.rs and crates/frt-shell/tests/remote.rs.

All places: crates/frt-ui/tests/toolkit.rs:1, crates/frt-ui/tests/ime.rs:1 (both unchanged); crates/frt-sim/src/ui.rs:439-452, 532-534

**Fix.** Run `toolkit.rs` and `ui-runs` through a RemotePane with a service in the same process, or write the deviation into the results.

**Test.** `ui-runs` with overlays, External3D and refusals, over a channel.

**At HEAD.** Still present for crates/frt-ui/tests (no use of `RemotePane` there). More tests exist in crates/frt-shell/tests.

### F-010 · Low · Any start failure is reported as a missing desktop

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `bug` / `sub:frt-shell` / R-04, R-08
- **Location:** `crates/frt-shell/src/main.rs:39`

**Issue.** - A failed sandbox and a missing `ABGR8888` format both end with code 3, like a missing desktop.
- The real reason goes to stderr, which the broker sends to `/dev/null`. The user reads only "there is no Wayland desktop".
- The results document says "the UI service says what is missing". Nobody can see that.

**Evidence.** main.rs:41 → crates/frt-broker/src/shell.rs:342 `StdioMode::Null` → crates/frt-sandbox/src/systemd.rs:414-416 → crates/frt-broker/src/shell.rs:376-377.

All places: crates/frt-shell/src/main.rs:39-41, 63-69

**Fix.** Use separate exit codes for "no desktop", "too old" and "cannot lock", each with its own broker message.

**Test.** A compositor without the format, then check the broker's message.

**At HEAD.** Still present (crates/frt-shell/src/main.rs:37-42, crates/frt-broker/src/shell.rs:484, 521)

### F-011 · Low · A stopped pane disappears without a message and its app stays

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `missing-req` / `sub:frt-shell` / —
- **Location:** `crates/frt-shell/src/service.rs:527`

**Issue.** - Plan 3.1 says the pane "is stopped with a message". Here the window simply closes.
- The broker is not told. It keeps the pane, and the app waits for a channel that never comes, running without a window.

**Evidence.** `Outcome::Stop` → `close_channel` → `on_closed` (no `PaneClosed`; only service.rs:345 sends it) → crates/frt/src/windows.rs:97-98 ignores `Closed`.

All places: crates/frt-shell/src/service.rs:527-530, 437-439, 442-449

**Fix.** Show a message in the window, or send `PaneClosed`.

**Test.** 301 commits in one second, then check that the user sees a message or the app ends.

**At HEAD.** Message fixed (crates/frt-shell/src/service.rs, `on_closed`). It still does not tell the broker there.

### F-012 · Low · Removed layers disappear before the rest of the commit

- **Severity / Confidence / Category / Slice / Req:** Low / Confidence / `bug` / `sub:frt-shell` / —
- **Location:** `crates/frt-shell/src/desk.rs:411`

**Issue.** - `wl_subsurface.destroy` "takes effect immediately", but the replacement layers wait for the window's commit.
- If the desktop draws in between, the user sees a hole. `pane.frt`:138 promises "All of it appears at once".

**Evidence.** service.rs:88 → desk.rs:414 → window commit only at service.rs:534.

All places: crates/frt-shell/src/desk.rs:411-418; crates/frt-shell/src/service.rs:86-90

**Fix.** Attach nothing, commit, and destroy after the window's commit.

**Test.** The test compositor notes when a visible subsurface is destroyed.

**At HEAD.** Fixed (`gone`, crates/frt-shell/src/desk.rs:806-850)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (One app can end the desktop connection for all apps)
- `sub:frt-ui`: F-009 (Tests of U1 never run with RemotePane)
- `sub:frt-shell`: F-011 (A stopped pane disappears without a message and its app stays)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-shell`: F-002 (A changed child of an unchanged layer is never shown); F-003 (Clipped parents move their children, and do not clip them); F-010 (Any start failure is reported as a missing desktop); F-012 (Removed layers disappear before the rest of the commit)
- `dom:security`: F-004 (RequestFrame and NewBuffer have no rate limit)
- `dom:testing`: F-005 (The test compositor accepts what the protocol does not)
- `sub:frt-broker`: F-006 (Apps hidden while the UI service is away stay frozen forever)
- `sub:frt-ui+frt+glue-bundle`: F-007 (Resizing a very large pane exhausts the buffer limit and freezes it); F-008 (Removed layers stay visible after a commit is refused as TooOften)

## 6. High-leverage tests to add

1. Property test: random accepted commits (extreme positions, clips, nested layers, tiny sources) through the real `Service` against the test compositor. No mistakes, and a second pane keeps drawing.
2. Differential test: after random nested commits, the picture equals the one from a fresh pane that gets only the final layers.
3. Flood test: unlimited `RequestFrame`, `NewBuffer` and `FreeBuffer` calls. Assert bounded commits, bounded memory and a responsive neighbour.
4. Broker tests with a stand-in for the UI service that need no desktop, since this slice adds none for `shell.rs`: crash, hang, closing the channel without exiting, `PaneClosed` for an old pane, and an app that crashes while the service pauses.
5. Random runs of `Host` and `UiLife`: opening, closing, crashes and pauses in any order. Whenever the service runs, each living app has exactly one pane and is not frozen because of an earlier end of the service.
6. Shutdown while the UI service is inside `Start`, `Layout` or `SetLayout`. It must end in time and leave no app running.
7. RemotePane against a service that randomly answers `TooOften` and `TooLarge`, compared with a fresh pane pixel by pixel. All buffers must be given back.
8. Resizing at 5K, with all buffers near the limit.
9. End the UI service during `NewBuffer`, `Commit` and `FreeBuffer`. Afterwards the pane must be complete.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Layers can be drawn outside of their window, because nothing cuts them at the pane. The plan schedules that for phase C, item 1, so it is not a finding here.
- Without `wp_presentation`, `on_the_way` (service.rs:535) is never emptied and `Shown` never comes. I know of no supported desktop without it.
- An app's commit between `ack_configure` (desk.rs:719) and `set_window` (service.rs:312) commits the old size. Whether a desktop treats that as an error for maximized windows was not checked.
- Nothing was run. The claims in the results document about `strace`, screenshots and 0 wakeups are unconfirmed.
- `Start` from the UI service between `stop_apps` and `ui = None` (crates/frt-broker/src/lib.rs:414-416) could launch one more app during shutdown. `stop_all` should still end it, but without time to save. I did not trace whether the loop refuses it.
- `me` is made from the first 8 bytes of the person key (crates/frt-broker/src/install.rs:421). I found no other definition of this number to compare it with.
- `Newest` (crates/frt-shell/src/newest.rs:29-41) sends the next `Configure` only after the app has made a call. If two sizes arrive in one round and the last one equals what the app already has, the app makes no call. The next size would then wait until the app calls for another reason. I could not show that GNOME produces this order.
- The claims "21 different system calls" and "0 wakeups" need a run.
