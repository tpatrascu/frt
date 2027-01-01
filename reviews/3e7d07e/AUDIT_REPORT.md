# Audit of `3e7d07e` · ui u2 phase B: windows, tabs and panes

Commit of 2026-12-29, range `3e7d07e^..3e7d07e`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 4 High, 4 Medium, 4 Low

Windows, tabs, splits and the start page work, and moving a tab between windows keeps the pane alive. The model of the layout is tested with random runs. Four serious mistakes are still in the code of today: a real click on "Leave fullscreen" does nothing (F-001), the title of a pane can show the name of another app (F-002), a pane that is hidden while it draws can stay on its small picture (F-003), and one app can use up the memory of the UI service (F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | "Leave fullscreen" ignores real mouse clicks | `crates/frt-shell/src/screen.rs:292` |
| F-002 | High | A pane title can show another app's name | `crates/frt-shell/src/screen.rs:612` |
| F-003 | High | A pane hidden mid-frame stays frozen on its small picture | `crates/frt-shell/src/screen.rs:676` |
| F-004 | High | One app can exhaust the UI service's memory | `crates/frt-shell/src/service.rs:948` |
| F-005 | Medium | Apps that start in a hidden tab are never suspended | `crates/frt-shell/src/service.rs:654` |
| F-006 | Medium | Choosing an "is open" app may show nothing and drop focus | `crates/frt-shell/src/service.rs:434` |
| F-007 | Medium | Shrinking a hidden pane blocks every window | `crates/frt-shell/src/still.rs:32` |
| F-008 | Medium | Opening FRT is lost if the UI service fails at start | `crates/frt-broker/src/shell.rs:275` |
| F-009 | Low | The small picture is not cut when its pane shrinks | `crates/frt-shell/src/screen.rs:702` |
| F-010 | Low | The layout encoder writes layouts that the decoder rejects entirely | `crates/frt-shell/src/stored.rs:52` |
| F-011 | Low | Painting an empty text in a negative width panics | `crates/frt-ui/src/paint.rs:118` |
| F-012 | Low | Tab-move tests never move between windows of different sizes | `crates/frt-shell/tests/protocol.rs:575` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell-1` | `crates/frt-shell/Cargo.toml` (4)<br>`crates/frt-shell/interfaces/pane.frt` (3)<br>`crates/frt-shell/src/ask.rs` (101)<br>`crates/frt-shell/src/chrome.rs` (514)<br>`crates/frt-shell/src/desk.rs` (886)<br>`crates/frt-shell/src/fonts.rs` (10)<br>`crates/frt-shell/src/input.rs` (405)<br>`crates/frt-shell/src/layout.rs` (971)<br>`crates/frt-shell/src/lib.rs` (7)<br>`crates/frt-shell/src/main.rs` (2)<br>`crates/frt-shell/src/newest.rs` (25)<br>`crates/frt-shell/src/pane.rs` (9)<br>`crates/frt-shell/src/place.rs` (264)<br>`crates/frt-shell/src/screen.rs` (742)<br>`crates/frt-shell/src/service.rs` (1017)<br>`crates/frt-shell/src/still.rs` (162) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | `crates/frt-shell/src/stored.rs` (268)<br>`crates/frt-shell/tests/compositor/mod.rs` (275)<br>`crates/frt-shell/tests/compositor/user.rs` (337)<br>`crates/frt-shell/tests/desk.rs` (43)<br>`crates/frt-shell/tests/protocol.rs` (627)<br>`crates/frt-shell/tests/remote.rs` (20)<br>`crates/frt-sim/Cargo.toml` (1)<br>`crates/frt-sim/src/main.rs` (12)<br>`crates/frt-sim/src/shell.rs` (373)<br>`crates/frt-ui/src/host.rs` (13)<br>`crates/frt-ui/src/lib.rs` (3)<br>`crates/frt-ui/src/mapped.rs` (60)<br>`crates/frt-ui/src/paint.rs` (259)<br>`crates/frt-ui/src/remote.rs` (66)<br>`Cargo.toml` (1)<br>`crates/frt-broker/interfaces/shell.frt` (2)<br>`crates/frt-broker/src/lib.rs` (6)<br>`crates/frt-broker/src/shell.rs` (25)<br>`crates/frt/tests/desk.rs` (202)<br>`tests/desk/desktop.rs` (53) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/ui_u2_results.md` (51)<br>`specs/frt_ui.md` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "6. B — Windows, tabs and panes", as of 3e7d07e^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`layout.rs`:** windows contain tabs, tabs contain a tree of splits, leaves are panes. Operations: open, close, split, resize a border, move a tab or pane, also into another window. Each operation gives new rectangles. At least 200 × 120 points per pane. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Met | — | crates/frt-shell/src/layout.rs:444-883 |
| R-02 | **Drawn by us:** row of tabs, borders, title of each pane (name of the app, its spaces, number of members), a line at the bottom. The pane with the focus is marked by its frame **and** its title, not by colour alone. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-002, F-011 | crates/frt-ui/src/paint.rs:131-184. Members and spaces in the titles are declared open in plans/ui_u2_results.md |
| R-03 | **Window:** move, resize at eight edges, maximize, fullscreen, close, minimize. Fullscreen of a pane needs its right and shows the name of the app for 3 s. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-001 | Move, resize, maximize, minimize and close work. The way out of fullscreen is broken F-001 |
| R-04 | **Dragging a tab** out of the window uses `xdg_toplevel_drag_v1`. The pane keeps its channel and gets a new `Configure` at most. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Met | — | crates/frt-shell/src/desk.rs:747-770, input.rs:138-187 |
| R-05 | **Changing the size:** the app gets the new size and has 100 ms. Until then, the old picture is cut or gets a border in the colour of the background, never stretched. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-009 | The old picture is cut, never stretched (screen.rs:440-497). The 100 ms wait was dropped, which the results document states |
| R-06 | **Hidden tabs:** `SetVisible(false)`. The last picture stays in its buffer. After 5 minutes it is reduced to a quarter of its size, and the large buffers are given back. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Broken | F-003, F-004, F-005, F-007 | F-003, F-004, F-005 |
| R-07 | **Layout** goes to the broker with `SetLayout`. A window that is opened again has its content and size. The desktop decides where. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-010 | crates/frt-shell/src/stored.rs:52-73 |
| R-08 | **The start window** lists installed apps, what was open last, and "Join a space". | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-006, F-008 | "Join a space" is declared open. Opening FRT: crates/frt-broker/src/shell.rs:255-279 |
| R-09 | Exit check: 100,000 random sequences of operations on `layout.rs`: rectangles never overlap, nothing is lost, there is exactly one focus. On the desktop without a screen: three windows, a tab is moved between them ten times, and the app gets no `Suspend` and draws only when its size changes. | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-012 | the random runs are sound (crates/frt-sim/src/shell.rs:341-358). The desktop part never changes a size |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 3e7d07e^:plans/ui_u2_plan.md`) | `sub:frt-shell-1`, `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` | Partial | F-001, F-003 | Deviations are stated. Fullscreen "with its banner" and "the small picture" are reported as passing, but F-001 and F-003 break them in real use |

## 4. Canonical findings

### F-001 · High · "Leave fullscreen" ignores real mouse clicks

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-shell-1` / R-03
- **Location:** `crates/frt-shell/src/screen.rs:292`

**Issue.** `update_screen` recomputes `hover` with `chrome::spot`, which knows no banner, so `Spot::Banner` becomes `Spot::Pane`. A real click has loop turns between motion, press and release. On release, `Click(Banner) != Pane`, so nothing happens. This is the only way out that FRT itself offers in this phase.

**Evidence.** input.rs:78-83 → input.rs:116 (hover = Banner) → service.rs:692 → screen.rs:294 (hover = Pane) → input.rs:277-279 (comparison fails)

All places: crates/frt-shell/src/screen.rs:292-295

**Fix.** Recompute hover with `Service::spot` semantics, including the banner.

**Test.** Point, press and release at the banner, waiting for a loop turn between each. The existing test (crates/frt-shell/tests/protocol.rs:734) sends all three in one batch, which hides the bug.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:637, input.rs:518)

**Checked.** Each turn of the loop calls `update`, which sets `hover` with `chrome::spot`, and that does not know the banner (screen.rs:294). `on_up` compares it with the pressed place (input.rs:279). The same is in HEAD screen.rs:633-638 and input.rs:518. It was traced and not tried on a desktop.

### F-002 · High · A pane title can show another app's name

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-shell-1` / R-02
- **Location:** `crates/frt-shell/src/screen.rs:612`

**Issue.** `paint` takes any buffer of the right size with `!is_used`. GNOME releases a buffer about 2 ms after the commit, so buffers that other strips still name count as free. Take panes A above B with equally wide titles. Hovering A's cross may repaint A into B's buffer, depending on map order. Dragging the border then moves B's title with unchanged marks, so B's old buffer is shown again, now with A's name. The trusted title names the wrong app.

**Evidence.** service.rs:609-612 → screen.rs:124 (is_used = false) → 612-616 (B's buffer chosen) → 536-547 (B reuses `old.buffer`) → 565

All places: crates/frt-shell/src/screen.rs:612-618

**Fix.** Exclude buffers named by any entry of `screen.strips`.

**Test.** Stack two panes, hover the upper cross repeatedly, drag the border, then compare the pixels of the lower title.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:1128-1133, 1063)

**Checked.** `released` only sets `is_used` to false (screen.rs:122), and `paint` takes any such buffer of the same size (screen.rs:614), also one that `strips` still names. A strip that only moves shows `old.buffer` again (screen.rs:547). It needs a desktop that releases a buffer while it is still shown, as GNOME does.

### F-003 · High · A pane hidden mid-frame stays frozen on its small picture

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-shell-1` / R-06
- **Location:** `crates/frt-shell/src/screen.rs:676`

**Issue.** An app gets a Frame, the user switches tabs, and the app's commit arrives while it is hidden. Its buffers enter `waits_for`, but the desktop never gets them. After 5 minutes `reduce` clears `to_show` without releasing them. On return the app asks for a frame, but `RemotePane` draws only when `in_use` is empty. No `Released` ever comes, so the pane keeps the half-size picture until its app or the UI service restarts.

**Evidence.** service.rs:954-957 → screen.rs:682-689 → 429-432 (early return) → crates/frt-ui/src/remote.rs:156 (`in_use` never empty)

All places: crates/frt-shell/src/screen.rs:676-689

**Fix.** In `reduce`, release every `waits_for` buffer the desktop does not hold.

**Test.** Use a real `RemotePane`, switch tabs between Frame and commit, wait for the reduction, return, and expect a full picture.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:1193-1207, crates/frt-ui/src/remote.rs:229)

**Checked.** A buffer leaves `waits_for` only when the desktop releases it (service.rs:606) or when its layer is not visible (screen.rs:499). `reduce` does neither and sets `to_show` to `None`, so `update_pane` leaves early (screen.rs:430), and `RemotePane` waits for `in_use` to be empty.

### F-004 · High · One app can exhaust the UI service's memory

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:frt-shell-1` / R-06
- **Location:** `crates/frt-shell/src/service.rs:948`

**Issue.** Each commit appends its `changed` rectangles to `open.changed`, which is cleared only at the end of `update_pane`. While a still is shown, `update_pane` returns early for commits with `frame <= still.asked`, and such old frame numbers are accepted. After its pane was hidden for 5 minutes and shown again, a hostile app can send 200 commits/s of up to 64 KiB, roughly 12 MB/s. The service has a 2 GiB limit, so all windows go down.

**Evidence.** pane.rs:176 → service.rs:948-953 → screen.rs:429-432, never reaching 498

All places: crates/frt-shell/src/service.rs:948-953

**Fix.** Cap the list and collapse it to one whole-source rectangle.

**Test.** Show a still, send many commits with an old frame, and check that the list stays bounded.

**At HEAD.** Still present (crates/frt-shell/src/service.rs:1156-1161, screen.rs:797-800)

**Checked.** `commit` only appends to `open.changed` (service.rs:953), and only the end of `update_pane` clears it (screen.rs:498). The check of the frame allows any old number (pane.rs:176). The speed was calculated from the limits.

### F-005 · Medium · Apps that start in a hidden tab are never suspended

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-shell-1` / R-06
- **Location:** `crates/frt-shell/src/service.rs:654`

**Issue.** `SetVisible(false)` goes only to launches that were visible before, while the broker starts every launch as visible. Click "Start it" and switch tabs before the app arrives, or start an app whose restored tab is inactive. It runs unsuspended until it is shown once.
If such an app commits a colour layer without waiting for `Configure`, then after 5 minutes `reduce` returns without a still because `shape` is `None`. `next_time` stays in the past, and the UI service spins at full CPU.

**Evidence.** service.rs:643-661; crates/frt-broker/src/life.rs:370-380. Spin: service.rs:757-761 → screen.rs:651-653 → service.rs:716-721 → crates/frt-ipc/src/loop.rs:177

**Fix.** Remember what each launch was told, starting from "visible", and make `rests_at` require a shape.

**Test.** Start an app into an inactive tab and expect `(launch, false)`.

**At HEAD.** Still present (crates/frt-shell/src/service.rs:747, screen.rs:1167)

**Checked.** `tell_who_is_seen` sends `false` only for launches that were visible before (service.rs:654), and `AppLife::new` begins as visible (life.rs:373).

### F-006 · Medium · Choosing an "is open" app may show nothing and drop focus

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-shell-1` / R-08
- **Location:** `crates/frt-shell/src/service.rs:434`

**Issue.** `Act::Go` closes the page and makes the other window current only in the layout. The desktop is never asked to raise it, so a covered or minimized window stays out of sight. If the old window has other tabs, it stays active on the desktop, so `SetFocus(None)` is sent while its pane is still painted as focused.

**Evidence.** service.rs:434 → layout.rs:726, 708 → service.rs:663-669; screen.rs:303

All places: crates/frt-shell/src/service.rs:434-437

**Fix.** Ask for activation with `xdg_activation_v1`, and change `current` only when the desktop confirms.

**Test.** Two windows, go from a page in one to an app in the other, and check focus and activation.

**At HEAD.** Still present for raising the window (crates/frt-shell/src/service.rs:483-486). Focus part not checked

**Checked.** `Act::Go` changes only the layout (service.rs:434-437), and nothing in the crate uses `xdg_activation`, also not today.

### F-007 · Medium · Shrinking a hidden pane blocks every window

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `perf` / `sub:frt-shell-1` / R-06
- **Location:** `crates/frt-shell/src/still.rs:32`

**Issue.** `reduce` blends every layer pixel by pixel on the only UI thread, without skipping covered layers. 64 full-size layers in a 4K pane are about 130 million samples of four reads each, which I estimate at seconds. Panes hidden together are all reduced in one turn.

**Evidence.** service.rs:694, 707-712 → screen.rs:671 → still.rs:32-64

All places: crates/frt-shell/src/still.rs:32-64

**Fix.** Do it on a worker, or skip covered layers and limit the work per turn.

**Test.** 64 opaque layers, with a bound on the loop turn.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:1188)

**Checked.** The loop goes through all layers and all pixels, without a look at what is covered (still.rs:32-64). The duration is an estimate.

### F-008 · Medium · Opening FRT is lost if the UI service fails at start

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` / R-08
- **Location:** `crates/frt-broker/src/shell.rs:275`

**Issue.** `has_to_show` means "the UI service has not heard yet". It is cleared as soon as `Opened` is queued, right after the spawn. No app is running, the user opens FRT, and the UI service crashes while starting (any exit code except 3). The wish is already gone, and with no panes the life goes to `Idle`. No window appears and nothing retries. If the spawn itself fails, the flag stays set, but the life also goes to `Idle`, so there is no retry either. With an app pane, the same crash is retried after 100 ms.

**Evidence.** `Order::Show` shell.rs:255-262 → `start` → `show` shell.rs:340 → `mem::take(has_to_show)` shell.rs:276 → process ends → `life.ended(code, !self.panes.is_empty(), now)` shell.rs:399 (spawn error: shell.rs:345) → crates/frt-broker/src/ui_life.rs:61-69 gives `State::Idle`

**Fix.** Count a pending show as "needed" in both `life.ended` calls. Clear the flag only when the UI service has made its first call (for example `Layout`).

**Test.** A shell binary that exits with 1 on its first start and works on the second. After `open_ui()` with no app, a window must appear.

**At HEAD.** Still present (crates/frt-broker/src/shell.rs:379-381, 392). `is_needed` counts panes and prompts, not `has_to_show`.

**Checked.** `show` takes `has_to_show` right after the start (shell.rs:276), and without panes `ended` goes to `Idle` (ui_life.rs:68). Today `is_needed` still does not count this wish (HEAD shell.rs:379).

### F-009 · Low · The small picture is not cut when its pane shrinks

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell-1` / R-05
- **Location:** `crates/frt-shell/src/screen.rs:702`

**Issue.** `show_still` returns if its surface exists. If the pane shrinks before a slow app redraws, the old picture extends over the neighbouring area.

**Evidence.** screen.rs:429-431 → 702-704

All places: crates/frt-shell/src/screen.rs:702-704

**Fix.** Compare the place and show it again.

**Test.** Shrink the pane while a still is visible.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:1219-1221)

### F-010 · Low · The layout encoder writes layouts that the decoder rejects entirely

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` / R-07
- **Location:** `crates/frt-shell/src/stored.rs:52`

**Issue.** `encode` limits only closed windows and bytes. `decode` rejects everything if there are more than 64 open windows or more than 256 tabs in one window. With 65 stored windows (open ones plus those still waiting), the next start decodes to an empty layout, so all windows are lost, closed ones too. The service then stores that empty layout over the old bytes. Any other undecodable bytes are overwritten the same way, although the comment there says "What cannot be read must not be replaced either". If the open windows alone exceed 63 KiB, the broker refuses the layout and the UI service drops the error.

**Evidence.** stored.rs:56-64 (no limit) → stored.rs:147 `windows(MAX_WINDOWS)?` / stored.rs:162 → stored.rs:72 `unwrap_or_default` → crates/frt-shell/src/service.rs:305-310 (`can_save` depends only on whether the broker answered) → service.rs:513-525 `SetLayout`. Refusal: crates/frt-broker/src/shell.rs:523, result ignored in crates/frt-shell/src/ask.rs (`Question::Tell`).

**Fix.** Apply the same limits in `encode` by leaving out the last windows and tabs. Let `decode` return an `Option`, and do not save over non-empty bytes that could not be read.

**Test.** A property test that `decode(encode(x))` keeps the first 64 windows for any `x`, including 65 windows and 257 tabs.

**At HEAD.** Still present (crates/frt-shell/src/stored.rs:52, 147, 162; crates/frt-shell/src/service.rs:398-404)

### F-011 · Low · Painting an empty text in a negative width panics

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` / R-02
- **Location:** `crates/frt-ui/src/paint.rs:118`

**Issue.** For empty text and a place with negative width, `0 <= width` is false, `ends` is empty, and `cut(0)` indexes `ends[0]`. The status line is always the empty text, in a place from x = 10 to `width - 10`. A window narrower than 20 points therefore panics the UI service, and all windows are gone. Only a desktop that ignores the minimum size can cause this, but `layout.rs` explicitly allows for that.

**Evidence.** crates/frt-shell/src/layout.rs:778-781 (clamps to at least 1) → crates/frt-shell/src/screen.rs:342 (status `""`) → crates/frt-shell/src/chrome.rs:236, 245 → paint.rs:172 → paint.rs:114-128

**Fix.** Skip a text if it is empty or `place.width() <= 0`.

**Test.** Paint `Mark::Text` with `""` and `Rect::new(10, 0, 5, 20)`.

**At HEAD.** Still present (crates/frt-ui/src/paint.rs:117-128, crates/frt-shell/src/chrome.rs:256, 265)

### F-012 · Low · Tab-move tests never move between windows of different sizes

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle` / R-09
- **Location:** `crates/frt-shell/tests/protocol.rs:575`

**Issue.** The exit check says the app "draws only when its size changes". In both tests all windows have the same size, so only "draws nothing" is checked. A pane that keeps its old size after a move, or gets several `Configure` events, would pass. After the first drag only two windows are left, so the other nine moves do not run with three.

**Evidence.** protocol.rs:575-576 (one size for all), protocol.rs:616-618 (`numbers() == [2, 3]`), protocol.rs:628-632 (only `Shown` allowed). crates/frt/tests/desk.rs:233-245 opens three windows at the default size, and desk.rs:299-305 expects two.

**Fix.** Give the windows different sizes and expect exactly one `Configure` with the right size per move. Keep a second tab in the source window so that three windows remain.

**At HEAD.** Still present (crates/frt-shell/tests/protocol.rs:138-141)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-shell-1`: F-001 ("Leave fullscreen" ignores real mouse clicks); F-002 (A pane title can show another app's name); F-003 (A pane hidden mid-frame stays frozen on its small picture); F-005 (Apps that start in a hidden tab are never suspended)
- `dom:security`: F-004 (One app can exhaust the UI service's memory)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-shell-1`: F-006 (Choosing an "is open" app may show nothing and drop focus); F-009 (The small picture is not cut when its pane shrinks)
- `dom:concurrency-perf`: F-007 (Shrinking a hidden pane blocks every window)
- `sub:frt-shell-2+frt-sim+frt-ui+glue-bundle`: F-008 (Opening FRT is lost if the UI service fails at start); F-010 (The layout encoder writes layouts that the decoder rejects entirely); F-011 (Painting an empty text in a negative width panics)
- `dom:testing`: F-012 (Tab-move tests never move between windows of different sizes)

## 6. High-leverage tests to add

1. Pointer tests in which every event is followed by a full loop turn, for all `Spot` kinds.
2. A property test over random hovers, focus changes and border moves: each strip's buffer holds its own marks, and no two strips share a buffer.
3. Random tab switches, commits and reductions with a real `RemotePane`: a visible pane always reaches a full picture.
4. Broker with a shell binary that crashes N times: `open_ui()` without apps must end in a window.
5. Property test of `Stored` beyond all limits (windows, tabs, bytes): decoding never loses more than what is over the limit.
6. Tab moves between three windows of different sizes and scales: exactly one `Configure` per move, no `Suspend`.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Nothing was built or run (read-only brief), so all findings come from reading the code.
- F-004: growth rate is calculated from the limits, not measured.
- F-006: which window GNOME activates after a drop or a new window.
- F-007: the duration is an estimate.
- Whether an app stopped for refused commits really ends: `Outcome::Stop` closes the channel without `PaneClosed` (service.rs:942-945), yet the page says "It was stopped" (service.rs:851).
- The 100,000 random runs and the GNOME runs claimed in the results. I ran nothing.
- Whether a real desktop ever gives a window less than 20 points of width (F-011).
