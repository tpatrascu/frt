# Audit of `4fcbf0d` · ui u2 phase C: layers and frames

Commit of 2026-12-29, range `4fcbf0d^..4fcbf0d`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

The service gives each app its frame with the time at which it will be seen, and a slow app does not hold up others. If a pane next to it is animated, a slow app can get a second frame before the first one was shown (F-001, still open). The scale of 150% that the plan names is not tested.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | An app next to an animated pane can have two frames underway | `crates/frt-shell/src/service.rs:575` |
| F-002 | Low | No test runs with 150% scale | `crates/frt-shell/tests/compositor/mod.rs:315` |
| F-003 | Low | Phase C results claim more than the tests show | `plans/ui_u2_results.md:112` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/interfaces/pane.frt` (5)<br>`crates/frt-shell/src/clock.rs` (52)<br>`crates/frt-shell/src/desk.rs` (16)<br>`crates/frt-shell/src/lib.rs` (1)<br>`crates/frt-shell/src/screen.rs` (31)<br>`crates/frt-shell/src/service.rs` (16)<br>`crates/frt-shell/tests/compositor/mod.rs` (135)<br>`crates/frt-shell/tests/desk.rs` (77)<br>`crates/frt-shell/tests/frames.rs` (418)<br>`crates/frt-shell/tests/protocol.rs` (456)<br>`crates/frt-shell/tests/remote.rs` (107)<br>`crates/frt-shell/tests/setup/mod.rs` (453)<br>`crates/frt-shell/tests/tasks/mod.rs` (106) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/ui_u2_results.md` (39)<br>`specs/frt_ui.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "7. C — Layers and frames", as of 4fcbf0d^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Each layer is a subsurface,** all of a pane below one for the pane, which cuts them off at its border. So an app can never draw outside, whatever it sends. | `sub:frt-shell` | Met | — | crates/frt-shell/src/place.rs:99-134, crates/frt-shell/src/screen.rs:441-445 |
| R-02 | **What is checked:** numbers of layers, parents without circles, rectangles within the buffer, sizes, `clip` within the parent. Everything else in a buffer is only pixels. | `sub:frt-shell` | Met | — | crates/frt-shell/src/pane.rs:169-253. `clip` is cut to the parent, not refused: place.rs:124-125 |
| R-03 | **All or nothing:** subsurfaces wait for their parent (`sync` mode), so a commit of an app appears in one frame. | `sub:frt-shell` | Met | — | crates/frt-shell/src/desk.rs:576-620, crates/frt-shell/tests/frames.rs:157-197 |
| R-04 | **Clock:** a window asks the desktop for a frame only if a pane has asked, a layer is moving, or we draw something ourselves. The app gets `Frame` with the time at which the picture will probably be seen. | `sub:frt-shell` | Met | — | screen.rs:384-406, crates/frt-shell/src/clock.rs:72-79 |
| R-05 | **A late app** does not hold up others. Its old picture stays, and its commit comes with the next frame. More than one frame is never on its way. | `sub:frt-shell` | Partial | F-001 | a slow app holds up nobody, but two frames can be on their way |
| R-06 | **`Shown`** has the number of the frame that is visible, from `wp_presentation`. Clicks carry it, and `FrameDriver` already uses it to find the row. | `sub:frt-shell` | Partial | F-003 | `Shown` works: crates/frt-shell/src/service.rs:578-600. No click reaches an app yet: service.rs says input comes with phase E |
| R-07 | **Colour layers** are one pixel large and stretched with `wp_viewporter`. | `sub:frt-shell` | Met | — | screen.rs:485-486, desk.rs:1035-1041 |
| R-08 | **Scale:** buffers have the real pixels of the screen, also at 150% (`wp_fractional_scale_v1`). If a window lies on two screens, the higher scale counts. | `sub:frt-shell` | Partial | F-002 | the code passes the scale on (desk.rs:1242-1244), but no test uses a scale other than 1 |
| R-09 | Exit check: An app with 20 layers changes all of them at once, 10,000 times. No picture shows two states. An app that needs 200 ms per frame does not slow down the pane next to it. A single changed row reaches the screen in the next frame. | `sub:frt-shell` | Met | F-003 | frames.rs:157, 245, 290 |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 4fcbf0d^:plans/ui_u2_plan.md`) | `sub:frt-shell` | Partial | F-003 | plans/ui_u2_results.md:112, 117, 134 |

## 4. Canonical findings

### F-001 · Medium · An app next to an animated pane can have two frames underway

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-shell` / R-05
- **Location:** `crates/frt-shell/src/service.rs:575`

**Issue.** `has_frame` should mean "has drawn, or is drawing, for the next picture". A `Frame` event of the window clears it for all panes, also for one that is still drawing, and a commit does not set it again. Pane F animates at 60 Hz. Pane S needs 20 ms for frame n. During that time F's callback clears S's `has_frame`. S commits n and asks again. Because `has_frame` is false, S gets n+1 at once, before the desktop has taken n. If n+1 is quick, it replaces n unseen, and S has drawn twice for one refresh. The plan says that more than one frame is never on its way, and the updated spec says that an app with something on its way waits.

**Evidence.** S gets n, screen.rs:399 (`has_frame = true`) → `DeskEvent::Frame` caused by F, service.rs:566-577 (`has_frame = false`) → S commits, `to_show = Some(n)`, screen.rs:391, 407-412 (committed, `has_frame` stays false) → S calls `request_frame` → screen.rs:395 is false → screen.rs:399-401 gives n+1 at once

**Fix.** Set `has_frame = true` whenever a commit of the app is taken into a window commit (screen.rs:407-412), and clear it only by the callback asked with that commit or a later one.

**Test.** The compositor of `frames.rs` with a 60 ms refresh, F animating, and S needing 80 ms and then 1 ms per frame. S must never get `Frame` n+1 before the tick that takes n.

**At HEAD.** Still present (crates/frt-shell/src/service.rs, `DeskEvent::Frame` branch; crates/frt-shell/src/screen.rs:738-742, commit loop below it)

**Checked.** A `Frame` event clears `has_frame` for all panes of the window (service.rs:574), also for one that is still drawing. The commit loop does not set it again (screen.rs:407-412).

### F-002 · Low · No test runs with 150% scale

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-shell` / R-08
- **Location:** `crates/frt-shell/tests/compositor/mod.rs:315`

**Issue.** The plan names 150% explicitly. The test compositor has `scale` and `rescale`, but no test sets either, so `wp_fractional_scale_v1` is never offered to the service in tests. An error in `PreferredScale`, in the size of our own strips, or in `Configure.scale` would pass everything. The results name only "two screens with different scales" as open, and mention in passing that only one scale was tested.

**Evidence.** mod.rs:211, 315-320 and the conditional global in `Compositor::start` have no user in crates/frt-shell/tests. Untested path: desk.rs:1242-1244 → service.rs:565 → screen.rs:427-434

**Fix.** Run the protocol tests at 120 and 180 steps, and call `rescale` in the middle.

**Test.** At 180, `Configure.scale` is 1.5, tab strips have 1.5 times the pixels, and places in points stay the same.

**At HEAD.** Still present for the service (crates/frt-shell/tests/compositor/mod.rs:382 has no caller). crates/frt-shell/tests/remote.rs now tests scales on the app's side only.

### F-003 · Low · Phase C results claim more than the tests show

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-10
- **Location:** `plans/ui_u2_results.md:112`

**Issue.** Three statements do not match the code.
1. "The changes come at any moment between two refreshes": the test uses only the first half of a refresh, and a refresh there is 60 ms long. The document mentions neither.
2. "An app that asks for frames and draws nothing causes no work after the first answer" (line 117): each further request asks for a callback and commits the window. The test itself expects 25 to 60 frames in 500 ms at a 10 ms refresh.
3. R-06 says that clicks carry the frame number. No input reaches apps in this phase, and "Open" does not say so.

**Evidence.** (1) frames.rs:292, 322, 328. (2) screen.rs:395-407 → desk.rs:556-564, 576; frames.rs:403-418. (3) the comment "Input comes with phase E" in crates/frt-ui/src/remote.rs `on_event`

**Fix.** Correct the three sentences.

**Test.** Count the compositor's `commits` for an app that asks once and draws nothing (no more after the answer), and for one that keeps asking (at most one per refresh).

**At HEAD.** (1) and (2) still present (plans/ui_u2_results.md:112, 117; crates/frt-shell/tests/frames.rs:322). (3) fixed in code (crates/frt-shell/src/input.rs:226).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:docs`: F-003 (Phase C results claim more than the tests show)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (An app next to an animated pane can have two frames underway)
- `dom:testing`: F-002 (No test runs with 150% scale)

## 6. High-leverage tests to add

1. Random timing of two or three panes in one window: for each pane, at most one frame between two desktop callbacks (F-001).
2. The 20-layer test with `keeps_buffers = true` and two buffers per layer. Today it runs only with a compositor that releases at once.
3. All protocol tests at 150%, with `rescale` while frames are on their way.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The GNOME timings and pass counts in the results. I ran nothing.
- Whether text is sharp at 150% when a pane starts at an odd point (a half pixel on the screen). That depends on how the desktop rounds.
- How often F-001 happens with real apps. It needs an animated neighbour and one frame that takes longer than a refresh.
