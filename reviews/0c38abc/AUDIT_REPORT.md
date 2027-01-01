# Audit of `0c38abc` · ui u2: menus of the toolkit open as popups

Commit of 2026-12-31, range `0c38abc^..0c38abc`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

Menus of an app are shown as popups of the UI service, and a menu closes without a choice on a click elsewhere, on Escape, or when the focus leaves. A menu with several hundred options does not work: it needs a picture larger than the UI service allows, and every frame of the pane fails while it is open (F-001). It is still so in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | A menu with many options makes the pane fail | `crates/frt-ui/src/layer.rs:582` |
| F-002 | Low | The wheel over a menu still scrolls what is behind it | `crates/frt-ui/src/frame.rs:955` |
| F-003 | Low | No test shows that the pane stops drawing the menu | `crates/frt-shell/tests/menus.rs:193` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui+frt-shell` | `crates/frt-ui/src/binding.rs` (9)<br>`crates/frt-ui/src/elements.rs` (43)<br>`crates/frt-ui/src/frame.rs` (40)<br>`crates/frt-ui/src/host.rs` (170)<br>`crates/frt-ui/src/layer.rs` (78)<br>`crates/frt-ui/src/lib.rs` (4)<br>`crates/frt-ui/src/remote.rs` (147)<br>`crates/frt-ui/tests/toolkit.rs` (50)<br>`crates/frt-shell/Cargo.toml` (1)<br>`crates/frt-shell/tests/menus.rs` (320) | R-01, R-02, R-03, R-04, R-05 |
| `sub:deps` (low risk) | `Cargo.lock` (1) | claims and pins |
| `sub:docs` (low risk) | `plans/ui_u2_results.md` (47) | claims and pins |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The host answers Masonry's overlay requests itself: adds, removes, tells the opener | `sub:frt-ui+frt-shell` | Met | — | crates/frt-ui/src/host.rs:923-939, 827-832 |
| R-02 | Each menu is shown as a popup window of the UI service | `sub:frt-ui+frt-shell` | Partial | F-001 | crates/frt-ui/src/remote.rs:381-428 |
| R-03 | Without a popup, the menu is still drawn inside the pane | `sub:frt-ui+frt-shell` | Met | — | crates/frt-ui/src/layer.rs:556-560 |
| R-04 | New element `Selector` with `on_select`; a menu closes without a choice on a click elsewhere, Escape and focus loss | `sub:frt-ui+frt-shell` | Met | — | crates/frt-ui/src/elements.rs:209-247; crates/frt-ui/src/host.rs:592-602; crates/frt-shell/src/input.rs:433-437 |
| R-05 | Input on a menu never reaches the row or element behind it | `sub:frt-ui+frt-shell` | Partial | F-002 | crates/frt-ui/src/frame.rs:876-881, 951-968 |

## 4. Canonical findings

### F-001 · Medium · A menu with many options makes the pane fail

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+frt-shell` / R-02
- **Location:** `crates/frt-ui/src/layer.rs:582`

**Issue.** The whole menu goes into one buffer, at its full height and not at the height of the popup. An option is about 30 points high, and a buffer side may be at most 16,384 pixels. A `Selector` with more than about 546 options at scale 1, or 273 at scale 2 (time zones, for example), exceeds that. While the menu is open, every frame of the pane fails: the popup stays empty and the pane shows nothing new until the menu closes.

**Evidence.** `oh = rect.height() * scale` (crates/frt-ui/src/layer.rs:538-539) → `kept.fit(...)?` (582) → `SharedBuffers::add` turns every other reply into `RenderError::NoBuffer` (crates/frt-ui/src/remote.rs:78-82) → `new_buffer` answers `TooLarge` (crates/frt-shell/src/service.rs:1091-1095) because of `MAX_SIDE` (crates/frt-shell/src/pane.rs:15, 120-122) → `on_frame(...)?` returns the error from `turn` (crates/frt-ui/src/remote.rs:223).

**Fix.** Draw long menus in pages, as lists already do, or limit the drawn height to the visible part. A buffer that is refused must not fail the whole frame.

**Test.** A `Selector` with 600 options opens, scrolls to its end, and the chosen option arrives.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:538-539, 582; crates/frt-shell/src/pane.rs:15)

**Checked.** The picture has the full height of the menu (layer.rs:539, :582), and a side of more than 16,384 pixels is refused (pane.rs:15, :120). The `?` in remote.rs:223 then ends `turn` with an error. The number of options was calculated from a height of about 30 points and not measured.

### F-002 · Low · The wheel over a menu still scrolls what is behind it

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ui+frt-shell` / R-05
- **Location:** `crates/frt-ui/src/frame.rs:955`

**Issue.** `on_overlay_event` drops Down, Scroll and Gesture if the pointer is on a part of the overlay that does nothing, because Masonry would then look behind it. `pointer_position` returns `None` for Scroll and Gesture, so this check never applies to them. If the menu is drawn in the pane (no popup) above a `Portal`, turning the wheel over a text in the menu scrolls the content behind it.

**Evidence.** `on_pointer_event` cannot find the overlay for Scroll (crates/frt-ui/src/frame.rs:876-881) → `is_free = at.is_some_and(..)` is false when `at` is `None` (955) → the guard at 957-958 does not match → the event goes to Masonry, whose `Portal` handles `PointerEvent::Scroll` (masonry-0.5.0/src/widgets/portal.rs:427). Cause: crates/frt-ui/src/frame.rs:1246-1253.

All places: crates/frt-ui/src/frame.rs:955-958

**Fix.** Return `state.position` for Scroll and Gesture as well.

**Test.** Overlay with a label above a `Portal`; a wheel event over the label leaves the offset unchanged.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:1328-1335)

### F-003 · Low · No test shows that the pane stops drawing the menu

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-ui+frt-shell` / R-02
- **Location:** `crates/frt-shell/tests/menus.rs:193`

**Issue.** The comment says "The pane itself shows one layer, as before", but the test only asserts that `total_pixel_buffer_bytes()` is larger than 0. That is true whenever anything is drawn. If the menu were drawn both in the pane and in the popup, this assertion would still pass.

**Evidence.** crates/frt-shell/tests/menus.rs:194 → 195, no comparison with the layers of the pane.

All places: crates/frt-shell/tests/menus.rs:193-195

**Fix.** Assert the layers that the pane's own surface has.

**Test.** The number of layers without a popup as parent is the same before and after opening.

**At HEAD.** Still present (crates/frt-shell/tests/menus.rs:193-195)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui+frt-shell`: F-001 (A menu with many options makes the pane fail); F-002 (The wheel over a menu still scrolls what is behind it)
- `dom:testing`: F-003 (No test shows that the pane stops drawing the menu)

## 6. High-leverage tests to add

1. `Selector` with 600 options at scale 1 and 300 at scale 2: open, scroll to the end, choose the last one, no `PaneError`.
2. Differential test: the same clicks and wheel events on a menu in a popup and on one drawn in the pane give the same choice, and the elements behind never change.
3. Random opening and closing of nested menus with resizes and lost focus. Afterwards no popup, overlay or buffer is left over.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Whether a refused frame leaves an old picture or an empty popup on a real compositor. The error on each frame is traced, the picture is not.
- Very wide or many menus against `MAX_BUFFER_BYTES` and `MAX_BUFFERS` (crates/frt-shell/src/pane.rs:125): not calculated.
