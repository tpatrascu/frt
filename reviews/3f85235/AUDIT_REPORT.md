# Audit of `3f85235` · ui u2 phase D: scrolling

Commit of 2026-12-30, range `3f85235^..3f85235`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 Critical, 2 High, 2 Medium, 3 Low

Lists scroll in the UI service without waiting for the app, and rows that are missing appear as grey lines. One app can end the UI service for all others, because the height of a row is accepted up to a thousand million points (F-001), and probably also by a rounding error at the edge of a buffer (F-003). On screens that are not at 100%, a move by one pixel can stop all later messages about scrolling, and the grey lines then stay (F-002). All three are still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | One app can end the UI service with a huge row height | `crates/frt-shell/src/screen.rs:823` |
| F-002 | High | A one-pixel scroll can stop all later Scrolled events | `crates/frt-ui/src/list.rs:966` |
| F-003 | High | Rounding tolerance lets a source rectangle leave its buffer | `crates/frt-shell/src/place.rs:77` |
| F-004 | Medium | A refused commit that drops a page ends the pane | `crates/frt-ui/src/frame.rs:725` |
| F-005 | Medium | About eight scrolled lists exceed the limit of 64 layers | `crates/frt-ui/src/pages.rs:136` |
| F-006 | Low | Removing only a page leaves its rows counted as drawn | `crates/frt-shell/src/screen.rs:345` |
| F-007 | Low | Results leave out skipped refreshes and the buffer check | `plans/ui_u2_results.md:149` |
| F-008 | Low | First offset is clamped before the app's own movement counts | `crates/frt-shell/src/screen.rs:330` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell+frt-ui+frt-sim` | `crates/frt-shell/interfaces/pane.frt` (34)<br>`crates/frt-shell/src/desk.rs` (72)<br>`crates/frt-shell/src/input.rs` (60)<br>`crates/frt-shell/src/lib.rs` (1)<br>`crates/frt-shell/src/pane.rs` (53)<br>`crates/frt-shell/src/place.rs` (114)<br>`crates/frt-shell/src/screen.rs` (368)<br>`crates/frt-shell/src/scroll.rs` (508)<br>`crates/frt-shell/src/service.rs` (67)<br>`crates/frt-shell/tests/compositor/user.rs` (20)<br>`crates/frt-shell/tests/desk.rs` (79)<br>`crates/frt-shell/tests/frames.rs` (4)<br>`crates/frt-shell/tests/protocol.rs` (4)<br>`crates/frt-shell/tests/remote.rs` (367)<br>`crates/frt-shell/tests/scrolling.rs` (318)<br>`crates/frt-shell/tests/setup/mod.rs` (12)<br>`crates/frt-shell/tests/tasks/mod.rs` (48)<br>`crates/frt-ui/src/frame.rs` (331)<br>`crates/frt-ui/src/layer.rs` (240)<br>`crates/frt-ui/src/lib.rs` (4)<br>`crates/frt-ui/src/list.rs` (241)<br>`crates/frt-ui/src/pages.rs` (387)<br>`crates/frt-ui/src/remote.rs` (37)<br>`crates/frt-ui/src/render.rs` (166)<br>`crates/frt-ui/tests/sandbox.rs` (10)<br>`crates/frt-ui/tests/toolkit.rs` (103)<br>`crates/frt-sim/examples/ui_times.rs` (4)<br>`crates/frt-sim/src/ui.rs` (21) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/ui_u2_plan.md` (12)<br>`plans/ui_u2_results.md` (42)<br>`specs/frt_ui.md` (8) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "8. D — Scrolling", as of 3f85235^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **First check whether one buffer is enough** ([D4]): how long does GNOME hold it after a commit, and does writing into the invisible part disturb the visible one? | `sub:frt-shell+frt-ui+frt-sim` | Partial | F-007 | No measurement of how long GNOME holds a buffer, or of writing into the invisible part. plans/ui_u2_results.md:158 only gives the replacement design |
| R-02 | **`scroll.rs`** moves the visible part with wheel, touchpad or bar, within `scroll_range`, in every frame and without asking the app. Touchpads go on by themselves for a while, as in other programs. | `sub:frt-shell+frt-ui+frt-sim` | Met | — | crates/frt-shell/src/scroll.rs:69-330, crates/frt-shell/src/input.rs `on_wheel` (vertical only) |
| R-03 | **Reserve:** one screen above and one below. If less than half of a screen is left in the direction of moving, the app gets `Scrolled` with the range that it should draw. It draws only what is missing. | `sub:frt-shell+frt-ui+frt-sim` | Broken | F-002, F-006 | crates/frt-shell/src/scroll.rs:291, crates/frt-shell/src/newest.rs:37 |
| R-04 | **If the app is too slow,** scrolling goes on, and the missing part shows the background of the list with grey lines instead of text. When rows arrive, they appear in place. The list never jumps back. | `sub:frt-shell+frt-ui+frt-sim` | Partial | F-002, F-006 | Lines work, but can stay for good (F-002) or be missing (F-006) |
| R-05 | **Jumping** with the bar, or to an end: the app gets the new position at once. The old rows stay for at most 50 ms, then the grey lines. | `sub:frt-shell+frt-ui+frt-sim` | Met | — | crates/frt-shell/src/scroll.rs `jump`, HOLD 50 ms |
| R-06 | **Rows that are added or removed above** move the list so that the visible rows stay. The app sends the new offset with the commit (`KeyedList` has it already). | `sub:frt-shell+frt-ui+frt-sim` | Partial | F-008 | Correct except for the first commit to a new UI service |
| R-07 | **The bar** is drawn by us, from `scroll_range`. | `sub:frt-shell+frt-ui+frt-sim` | Met | — | crates/frt-shell/src/screen.rs:190-240, 798 |
| R-08 | Every movement reports one pixel ([D3]). | `sub:frt-shell+frt-ui+frt-sim` | Met | — | crates/frt-shell/src/desk.rs:945 |
| R-09 | Exit check: 10,000 rows, 60 s of scrolling at different speeds, while the app computes for 300 ms of every second: every frame of the display is used, except at most 1 in 1,000. A slow, simple program draws the same list for 100 random positions, and the pictures are equal. | `sub:frt-shell+frt-ui+frt-sim` | Partial | F-007 | Own compositor passes with refreshes left out. GNOME misses 1 in 330 and its test allows 1 in 100 |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 3f85235^:plans/ui_u2_plan.md`) | `sub:frt-shell+frt-ui+frt-sim` | Partial | F-007 | The GNOME miss and the change to D4 are disclosed. The left-out refreshes and the unanswered step 1 are not |

## 4. Canonical findings

### F-001 · Critical · One app can end the UI service with a huge row height

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `security` / `sub:frt-shell+frt-ui+frt-sim` / R-04
- **Location:** `crates/frt-shell/src/screen.rs:823`

**Issue.** `Scroll.row` is accepted up to 1e9. The grey-line buffer is `(height + row) * scale` pixels high, without a limit and outside `MAX_BUFFER_BYTES`. An app commits one visible layer with `scroll { length: 1000, offset: 0, moved: 0, row: 1e9 }` and no pages. The buffer needs about 4 GB, `i32::try_from` fails, and the error ends the UI service with the windows of all apps. It can be repeated after each restart. With `row = 1e8`, each of up to 64 layers makes the service allocate and paint about 400 MB.

**Evidence.** crates/frt-shell/src/pane.rs:213 accepts → crates/frt-shell/src/screen.rs:813 `has_gap` is true → :823-837 `new_own_buffer(..)?` → crates/frt-shell/src/desk.rs:1008, 1055 InvalidInput → crates/frt-shell/src/service.rs:731 `map_err(lost)?` → :952-953 `end(why)`.

**Fix.** Limit `row` to a sane height, cap the buffer near the view height, and do not let an error of one pane end the service.

**Test.** Commit `row = 1e9` and `1e8` in one pane; another pane must keep drawing and memory must stay small.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:971, crates/frt-shell/src/pane.rs:248)

**Checked.** `MAX_POINTS` is 1e9 (pane.rs:17), and the row is checked only against it (pane.rs:213). `wanted` is then about 1e9 pixels of 4 bytes, which does not fit into an `i32` (desk.rs:1055). The `?` in screen.rs:837 leads to `end` in service.rs:953. It was traced and not tried.

### F-002 · High · A one-pixel scroll can stop all later Scrolled events

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-shell+frt-ui+frt-sim` / R-03, R-04
- **Location:** `crates/frt-ui/src/list.rs:966`

**Issue.** `Scrolled` waits in a `Newest`, which sends nothing more until the app makes a call. The app calls only if `frame_requested()` is true. Rows are placed at `scroll_y.round()`, so a small move can change nothing in the app. At scale 2, the list rests at 1.5 and the user moves it one pixel to 2.0. Both round to 2, so the app requests no frame and makes no call. From then on every `wanted` is held back. The user scrolls on, sees grey lines, and they stay until something else makes the app call, for example a data change. The same happens at 125% (1.6 → 2.4) and 150% (0.667 → 1.333).

**Evidence.** crates/frt-shell/src/scroll.rs:291 tells at rest from half a pixel → crates/frt-shell/src/newest.rs:37 `sent` → crates/frt-ui/src/remote.rs:209 → crates/frt-ui/src/list.rs:1332 `follow` → :1149-1168 no slot moves, :1249 metadata equal → :1347 `needs_draw` false, because `moved()` is 0 → crates/frt-ui/src/frame.rs:673 false → crates/frt-ui/src/remote.rs:164 no call → crates/frt-shell/src/service.rs:874 `reacted` never runs.

All places: crates/frt-ui/src/list.rs:966 (with crates/frt-shell/src/service.rs:828, 874)

**Fix.** Acknowledge `Scrolled` explicitly, or always request a frame after `follow`.

**Test.** Real service and `RemotePane` at scale 2; scroll 1.5 → 2.0, let it rest, then scroll 5,000 points; the rows must arrive. The tests at 125% and 150% use a fake service without `Newest`.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1011, crates/frt-shell/src/service.rs:978). Input calls from phase E may hide it sometimes.

**Checked.** The formula of `tell` and the rounding of `placed_at` were calculated for 1.5 → 2.0 at scale 2, 1.6 → 2.4 at 1.25, and 0.667 → 1.333 at 1.5. In each case the service tells the app, and the app has nothing to draw. `Newest::take` then returns nothing until `reacted`, which only a call of the app causes (service.rs:874).

### F-003 · High · Rounding tolerance lets a source rectangle leave its buffer

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:frt-shell+frt-ui+frt-sim` / —
- **Location:** `crates/frt-shell/src/place.rs:77`

**Issue.** For content that moves, `cut` widens edges by 1e-6 before `floor`, then computes the source from the widened edge without limiting it. An app shows a 1 x 16384 buffer in a layer of height 1 - 9.9e-7 inside a scroll layer. The height becomes 1 point and the source 16384.016 pixels, which is 4194308/256 on the wire, more than the buffer has. Wayland defines `out_of_buffer` as a fatal error, so the desktop would end the connection for all windows. Phase B's results name this class of attack for another case.

**Evidence.** crates/frt-shell/src/pane.rs:201 accepts the height → crates/frt-shell/src/place.rs:58-68 → :77-78 → crates/frt-shell/src/desk.rs:937 `set_source`.

**Fix.** Limit `length` to `pixels` and `from + length` to the source.

**Test.** Property test of `arrange` with heights near whole numbers and sides up to 16,384; the source always lies in the buffer after conversion to 1/256.

**At HEAD.** Still present (crates/frt-shell/src/place.rs:77)

**Checked.** `cut` was calculated with the values of the example: the source is 16384.0162 pixels high, which is 4194308 steps of 1/256, and the buffer has 4194304. Whether the version of GNOME ends the connection for this was not tried. The protocol demands it.

### F-004 · Medium · A refused commit that drops a page ends the pane

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell+frt-ui+frt-sim` / R-03
- **Location:** `crates/frt-ui/src/frame.rs:725`

**Issue.** `not_shown` takes back the list offsets, but not the compositor's `active_layers`. If a commit that removes a page is refused as `TooOften`, the removal is never sent again, while the page's buffer is already in `unused`. The next accepted commit frees that buffer, although the old layer still shows it. The service answers `Invalid`, and the pane fails. This needs more than 200 commits in a second, so a display above 200 Hz while scrolling. Pages make removals routine.

**Evidence.** crates/frt-ui/src/pages.rs:279 → crates/frt-ui/src/layer.rs:560-566 → crates/frt-ui/src/remote.rs:235-238 → next commit :244-246 → crates/frt-shell/src/pane.rs:130 false → crates/frt-shell/src/service.rs:992 → `PaneError::Refused`.

**Fix.** Keep removals pending until a commit is accepted.

**Test.** Refuse exactly the commit that recycles a page, then go on; there is no error and no old layer.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs:831, crates/frt-ui/src/layer.rs:620)

**Checked.** The same cause as `c09db6d` F-008. With pages, layers are removed far more often.

### F-005 · Medium · About eight scrolled lists exceed the limit of 64 layers

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-shell+frt-ui+frt-sim` / —
- **Location:** `crates/frt-ui/src/pages.rs:136`

**Issue.** Each list had one layer before. Now it has one plus 6 to 7 pages when scrolled to the middle: 600 points and 24-point rows give 76 rows in pages of 13. A board with 8 such columns needs up to 8 x 8 + 1 = 65 layers. The commit is refused with `TooManyLayers`, which `RemotePane` treats as fatal, so the pane fails while the user scrolls.

**Evidence.** crates/frt-ui/src/list.rs:949 (3 screens) → crates/frt-ui/src/pages.rs:136, 244-249 → crates/frt-shell/src/pane.rs:192 → crates/frt-ui/src/remote.rs:240.

**Fix.** Raise the limit, or use larger pages when a pane has many lists.

**Test.** 10 lists side by side, all scrolled to the middle.

**At HEAD.** Still present (crates/frt-ui/src/pages.rs:136, crates/frt-shell/src/pane.rs:224)

**Checked.** A page has about half a screen (pages.rs:136), and a list draws up to three screens. The limit is 64 layers (pane.rs:11), and any refusal other than `TooOften` ends the pane (remote.rs:240).

### F-006 · Low · Removing only a page leaves its rows counted as drawn

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell+frt-ui+frt-sim` / R-03, R-04
- **Location:** `crates/frt-shell/src/screen.rs:345`

**Issue.** `drawn` is renewed only if the list or one of its layers is in `changed`. A commit that only removes a page leaves the old range. `frt-ui` sends one near the end of a list when the first kept row is also the first row of a page. If the user then scrolls up quickly, the app hears up to half a screen too late, and the missing part shows plain background without lines.

**Evidence.** crates/frt-shell/src/service.rs:1014 (`removed` unused) → crates/frt-shell/src/screen.rs:345-352 skipped → crates/frt-shell/src/scroll.rs:291 and `has_gap` use old parts.

**Fix.** Renew `drawn` after every accepted commit.

**Test.** Commit `changed = []`, `removed = [page]`; grey lines appear there.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:400)

### F-007 · Low · Results leave out skipped refreshes and the buffer check

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-01, R-09, R-10
- **Location:** `plans/ui_u2_results.md:149`

**Issue.** "3,316 of 3,316" leaves out three refreshes after every change of speed (crates/frt-shell/tests/scrolling.rs:306), about 250 in 60 s. A comment in the test explains it, the document does not. The first step of the plan, measuring how long GNOME holds a buffer, has no result. The GNOME test accepts 1% (crates/frt-shell/tests/desk.rs:469) instead of 1 in 1,000, which is disclosed.

**Evidence.** Compared with section 8 of the plan before this commit.

**Fix.** State the left-out refreshes and record the measurement, or say that it was not made.

**Test.** Use steps that never repeat a picture, and count every refresh.

**At HEAD.** Still present (plans/ui_u2_results.md:149)

### F-008 · Low · First offset is clamped before the app's own movement counts

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-shell+frt-ui+frt-sim` / R-06
- **Location:** `crates/frt-shell/src/screen.rs:330`

**Issue.** A new scroller starts at `offset - moved`, clamped to the new end, and then `moved` is added. The UI service restarts while a list is at its end, and 10 rows above are deleted before the first new frame. With new end E and `moved = -m`, E + m is clamped to E and then becomes E - m, while the app believes E. `told` moves along, so no event corrects it. The list jumps by 10 rows until the next scroll.

**Evidence.** crates/frt-shell/src/screen.rs:327-344 → crates/frt-shell/src/scroll.rs:69-86 → :129-139 → `tell` returns None.

**Fix.** Start a new scroller at `rows.offset` and ignore `moved` for it.

**Test.** First commit with offset E and moved -240; the visible offset is E.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:385)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (One app can end the UI service with a huge row height); F-003 (Rounding tolerance lets a source rectangle leave its buffer)
- `sub:frt-shell+frt-ui+frt-sim`: F-002 (A one-pixel scroll can stop all later Scrolled events)
- `sub:docs`: F-007 (Results leave out skipped refreshes and the buffer check)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-shell+frt-ui+frt-sim`: F-004 (A refused commit that drops a page ends the pane); F-005 (About eight scrolled lists exceed the limit of 64 layers); F-006 (Removing only a page leaves its rows counted as drawn); F-008 (First offset is clamped before the app's own movement counts)

## 6. High-leverage tests to add

1. Real service with a real `RemotePane` at scales 1, 1.25, 1.5 and 2: random one-pixel moves, rests and jumps. After each rest, no grey lines remain and both sides agree on the offset.
2. Hostile property test: random accepted layers with extreme `row`, `length` and fractional sizes. The service never ends, its own memory stays limited, and every source lies within its buffer.
3. Fault injection: refuse random commits as `TooOften` while pages are recycled and rows change above. Then compare layers, buffers and picture with a pane drawn at once.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- F-003: I did not confirm in Mutter's source that this version raises `out_of_buffer`. The protocol requires it.
- Touchpads and "continuous" devices that never send `axis_stop`: `fingers` is then never emptied, so the app may not hear the final offset. I do not know which devices do this.
- No tests were run, so the measured numbers in the results are not reproduced.
