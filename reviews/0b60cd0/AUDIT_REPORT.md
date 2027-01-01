# Audit of `0b60cd0` · ui u1 implement phase A: MasonryHost, in-memory fonts, dirty-rect Vello CPU renderer and IME workarounds

Commit of 2026-12-26, range `0b60cd0^..0b60cd0`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 6 Medium

The commit adds `frt-ui`: a host for Masonry without a window, a renderer that draws only changed areas, and workarounds for two errors of Masonry with input methods. One window with one text field works, also in the sandbox. The most important defect is F-001: only the first font is ever used for ordinary text, so Chinese, Japanese or emoji letters appear as boxes even if a font for them is loaded. F-002 and F-005 lose text of the user while an input method is active, F-003 can make slanted text vanish, and F-004 keeps an old layout after a change of the scale. The pixel tests cannot find mistakes in the copied drawing code (F-006), and the counters are incomplete (F-007). All seven are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Fonts for other scripts are loaded but never used for text | `crates/frt-ui/src/host.rs:303` |
| F-002 | Medium | A cancelled composition over a selection deletes text without telling the app | `crates/frt-ui/src/host.rs:476` |
| F-003 | Medium | Lines of slanted text vanish when only their left part is drawn again | `crates/frt-ui/src/render.rs:1101` |
| F-004 | Medium | A new scale with the same pixel size keeps the old layout | `crates/frt-ui/src/host.rs:434` |
| F-005 | Medium | Pasting during a composition loses a part of the pasted text | `crates/frt-ui/src/host.rs:505` |
| F-006 | Medium | The pixel tests compare the copied renderer only with itself | `crates/frt-ui/tests/ime.rs:329` |
| F-007 | Medium | Paint calls are not counted, and two counters miss most of the work | `crates/frt-ui/src/host.rs:123` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui+glue` | `crates/frt-ui/Cargo.toml` (20)<br>`crates/frt-ui/src/host.rs` (760)<br>`crates/frt-ui/src/lib.rs` (12)<br>`crates/frt-ui/src/render.rs` (1160)<br>`crates/frt-ui/tests/ime.rs` (375)<br>`crates/frt-ui/tests/sandbox.rs` (286)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (1944) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "5. A — Headless Masonry host, in-memory fonts, `vello_cpu` dirty-rect drawing and IME", as of 0b60cd0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-ui` with the pinned crate set of [D1] (and check `cargo tree` contains no `wgpu`, `wayland`, `x11`, `winit`, `tokio`, or `fdb`). | `sub:frt-ui+glue` | Met | — | `crates/frt-ui/Cargo.toml` has the set of D1. `Cargo.lock` contains no `wgpu`, `wayland`, `x11`, `winit` or `tokio` at all, and `frt-ui` reaches only `fdb-query` through `frt-app`, not `fdb` |
| R-02 | (step 2) Initializes `RenderRoot` with `use_system_fonts: false`, accepting one or more in-memory font `Blob<u8>`s (matching [frt_ui.md#7]: fonts arrive as read-only memory). | `sub:frt-ui+glue` | Partial | F-001 | `crates/frt-ui/src/host.rs:279-306`. System fonts are off and several fonts are accepted, but only the first one is used |
| R-03 | (step 2) Collects `RenderRootSignal`s (`Action`, `RequestRedraw`, `StartIme`, `EndIme`, `ImeMoved`, `SetCursor`, `ClipboardStore`) into a typed per-frame queue. | `sub:frt-ui+glue` | Met | — | `crates/frt-ui/src/host.rs:79-119, 685-759` |
| R-04 | (step 2) Tracks `access_tree_active: bool` (off by default; toggled via `set_screen_reader_active`) so AccessKit trees are built only when needed. | `sub:frt-ui+glue` | Met | — | `crates/frt-ui/src/host.rs:362-374, 545-549` |
| R-05 | (step 2) **IME wrapper ([D4]):** tracks `ime_composing: bool` per focused widget; before forwarding `Ime::Commit` while composing, injects `Ime::Preedit(String::new(), None)`; suppresses `TextAction::Changed` emitted during active preedit; forwards `StartIme`, `EndIme` and `ImeMoved(pos, size)`. | `sub:frt-ui+glue` | Partial | F-002, F-005 | `crates/frt-ui/src/host.rs:459-512` has all named steps, but they miss a cancelled composition over a selection and pasting |
| R-06 | (step 2) Exposes instrumentation counters (layout passes, paint calls, redraw calls, rasterized pixel area) for tests and benchmarks. | `sub:frt-ui+glue` | Partial | F-007 | `crates/frt-ui/src/host.rs:123-138`. There is no counter for paint calls |
| R-07 | (step 3) Wraps `VelloCpuRenderer` with persistent RGBA8 layer buffers. | `sub:frt-ui+glue` | Partial | F-006 | `crates/frt-ui/src/render.rs:340-349, 590-912`. The buffers persist, but the code copies `VelloCpuRenderer` instead of wrapping it. `plans/ui_u1_results.md` gives a good reason later |
| R-08 | (step 3) Given a list of dirty widget rects (clipped to the layer bounds, merged when overlapping), clips the replay of `VisualLayerPlan` (or dedicated list layer `Scene`) to only the dirty region and copies only those damaged sub-rects, returning `changed_areas: Vec<Rect>`. | `sub:frt-ui+glue` | Partial | F-003 | `crates/frt-ui/src/render.rs:429-525` clips, copies and reports the areas. The clipping can drop slanted text |
| R-09 | (step 3) Full-layer rasterization runs only on first draw or resize. | `sub:frt-ui+glue` | Met | — | `crates/frt-ui/src/render.rs:447-466` |
| R-10 | Exit check: `tests/ime.rs` passes for CJK preedit -> update -> commit (`"日本 café 🎉"`), preedit -> cancel (`Preedit("", None)` and `Ime::Disabled`), inserting into middle of existing text, replacing a selection, dead-key accents, and verifying `StartIme`/`ImeMoved`/`EndIme` signals and zero `TextAction::Changed` fired during preedit. A dirty-rect draw of one changed label matches a full redraw pixel-for-pixel while touching only that label's pixels. `tests/sandbox.rs` runs `MasonryHost` + `VelloCpuRenderer` inside minimal `bwrap` with zero font files on disk. | `sub:frt-ui+glue` | Partial | F-002, F-006 | All named tests exist, but the cancel test has no selection, and no test uses `VelloCpuRenderer` |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 0b60cd0^:plans/ui_u1_plan.md`) | `sub:frt-ui+glue` | Met | — | The plan asks for `ui_u1_results.md` only in phase G (`plans/ui_u1_plan.md:232`), and `d570f82` adds it. This commit changes neither plan nor specs |

## 4. Canonical findings

### F-001 · High · Fonts for other scripts are loaded but never used for text

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui+glue` / R-02
- **Location:** `crates/frt-ui/src/host.rs:303`

**Issue.** The comment calls the further fonts "CJK or emoji fallback fonts". In fact only the first font is ever chosen for ordinary text.
1. An app creates the host with a Latin font and a font for Chinese and Japanese.
2. The host gives the first one to Masonry as `test_font`. Masonry makes it the font of all generic families and the fallback for Latin.
3. The host only registers the second one. It is in no generic family and in no list of fallbacks.
4. A label with "日本" asks for `SystemUi` and for the fallbacks of the script `Hani`. The first has only the Latin font, the second is empty. So the label shows boxes for missing letters.
The same happens to emoji. Only text whose style names the family of the other font is drawn correctly.

**Evidence.** `crates/frt-ui/src/host.rs:292` → `masonry_core-0.5.0/src/app/render_root.rs:443-468`. `crates/frt-ui/src/host.rs:305` and 332 → `RenderRoot::register_fonts`, which only calls `collection.register_fonts` → `fontique-0.12.0/src/collection/mod.rs:728-757` adds no fallback. Default style: `masonry-0.5.0/src/theme.rs:423`. Choice of the font: `parley-0.12.0/src/shape/mod.rs:311` → `fontique-0.12.0/src/collection/query.rs:96-115` → `fallback_families` returns nothing without system fonts (`collection/mod.rs:435-463`).

**Fix.** Collect the families of all registered fonts and set a font stack with all of them as the default style of text. Otherwise get access to the fallbacks of the font collection in `RenderRoot`.

**Test.** Draw a label "日本" once with the Latin font alone and once with both fonts. The pictures must differ.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:363-366 and 397). The UI service now offers Noto Sans CJK and an emoji font (`crates/frt-shell/src/fonts.rs`), and `MarkPainter` adds all fonts as fallbacks (`crates/frt-ui/src/paint.rs:64-76`), but only for its own text.

### F-002 · Medium · A cancelled composition over a selection deletes text without telling the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / R-05, R-10
- **Location:** `crates/frt-ui/src/host.rs:476`

**Issue.** The host drops every `TextAction::Changed` that comes from a `Preedit`, and a cancel sends none.
1. The field contains "hello world", and "world" is selected.
2. `Preedit("せ")` replaces the selection. Masonry reports `Changed("hello ")`, which is the correct text without the composition. The host drops it.
3. `Preedit("")` or `Ime::Disabled` removes only the composed letters. Nothing is reported.
4. The field shows "hello ", but the app still has "hello world". It learns of the change only with the next edit. If the user saves before that, the app saves the old text.
`Ime::Disabled` also comes from Masonry itself when the focus moves during a composition.

**Evidence.** `parley-0.12.0/src/editing/editor.rs:351-384` (`set_compose` replaces the selection) and 401-410 (`clear_compose` removes only the composition). `masonry-0.5.0/src/widgets/text_area.rs:736-760` (only a `Preedit` with text and a `Commit` report a change). `TextArea::text()` at 250 leaves the composition out. `crates/frt-ui/src/host.rs:471-476, 498-503` and the filter in `drain_raw_signals_inner`.

**Fix.** Remember the last text that the app knows when a composition begins. After a cancel or `Disabled`, compare it with the field and send one `Changed` if it differs.

**Test.** Exactly this sequence, once with `Preedit("")` and once with `Ime::Disabled`. The test at `crates/frt-ui/tests/ime.rs:114-155` uses only a cursor without a selection.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:563 and 589).

### F-003 · Medium · Lines of slanted text vanish when only their left part is drawn again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / R-08
- **Location:** `crates/frt-ui/src/render.rs:1101`

**Issue.** `CullingSink` leaves out text whose box does not touch the changed area. It applies `glyph_transform` to the positions of the letters. The renderer applies it only to the outline of each letter, around its own origin. Masonry uses this transformation to slant a font that has no italic version. So the computed box moves to the right by a quarter of the distance from the top of the text.
Example: a slanted label with several lines and 16 px letters. At 400 px below its top, the box begins about 50 px to the right of the line. If the changed area ends before that, the host clears the area and skips the line. Its letters are gone until the next complete drawing. The documentation of `CpuLayerRenderer` promises the same pixels as a complete drawing.

**Evidence.** `masonry_core-0.5.0/src/core/text.rs:94-120` (skew apart from the positions) → `crates/frt-ui/src/render.rs:1093-1108` (`draw.transform * gt` over the box of positions, margin of 2.5 times the font size, then an early return). `glifo-0.5.0/src/glyph.rs:1655-1666` and 1782-1786 place each letter with the transformation of the run only. `imaging-0.0.2/src/paint.rs:599` documents the same.

**Fix.** Transform the positions with `draw.transform` only, and enlarge the margin by what `glyph_transform` does to a single letter.

**Test.** A slanted label with 30 lines. Draw it completely, then again with a changed area of 20 px at its left edge. The pixels must be the same.

**At HEAD.** Still present (crates/frt-ui/src/render.rs:1240-1244). The margin is only half the font size on the left now, so it already begins after a few lines.

### F-004 · Medium · A new scale with the same pixel size keeps the old layout

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / -
- **Location:** `crates/frt-ui/src/host.rs:434`

**Issue.** `handle_window_event` passes `Rescale` on to Masonry. Masonry then only paints again. It computes the layout again only after `Resize`. A full-screen window of 1920 × 1080 pixels that goes from scale 1 to 2 keeps a layout of 1920 × 1080 points, and the renderer draws it at twice the size. Three quarters of the content are outside of the picture, and pointer positions do not fit either.

**Evidence.** `crates/frt-ui/src/host.rs:434-443` → `masonry_core-0.5.0/src/app/render_root.rs`, `WindowEvent::Rescale` calls only `request_render_all`, which sets no layout flag (1050-1073) → `passes/layout.rs:541` returns early. `get_kurbo_size` (945-951) would give the new size in points.

**Fix.** After a `Rescale`, the host also sends `Resize` with the present size.

**Test.** Create a host at scale 1, send `Rescale(2.0)` without a new size, and compare the places of the elements with those of a new host at scale 2. All tests here use scale 1.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:521-530). `crates/frt-ui/src/remote.rs:271-276` sends `Resize` only if the size in pixels has changed, so a user who changes the scale of a full-screen window gets this.

### F-005 · Medium · Pasting during a composition loses a part of the pasted text

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / R-05
- **Location:** `crates/frt-ui/src/host.rs:505`

**Issue.** The host ends a composition before `Commit`, because Masonry otherwise cuts off the beginning of the text. Pasting goes through the same function of `parley`, but without this workaround.
1. `Preedit("にほ", Some((0, 6)))` selects the six bytes of the composition.
2. The user pastes "日本 café 🎉". The text replaces the selection, but the composition keeps its range from 0 to 6.
3. The first six bytes of the pasted text now count as composed. The app gets `Changed(" café 🎉")`.
4. The next `Commit` or cancel removes these bytes, so "日本" is also lost in the field.

**Evidence.** `crates/frt-ui/src/host.rs:505-510` → `masonry-0.5.0/src/widgets/text_area.rs`, `TextEvent::ClipboardPaste` calls `insert_or_replace_selection` and does not look for a composition → `parley-0.12.0/src/editing/editor.rs:1103-1130` changes nothing if the new text is longer → `text()` at 921-930 cuts the range out.

**Fix.** If a composition is active, send `Preedit("")` before `ClipboardPaste`, as before `Commit`.

**Test.** This sequence. The app and the field must both have the whole pasted text.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:608-613). `crates/frt-ui/src/remote.rs` sends pastes of the user this way.

### F-006 · Medium · The pixel tests compare the copied renderer only with itself

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ui+glue` / R-07, R-10
- **Location:** `crates/frt-ui/tests/ime.rs:329`

**Issue.** `render.rs` does not wrap `VelloCpuRenderer`. It contains its own copy of about 300 lines, `VelloSink`. The pixel test draws both pictures with `CpuLayerRenderer`, and the sandbox test compares two runs of the same code. `render_scene_reference` uses the original, but nothing calls it. So a mistake in the copy that affects both pictures stays hidden.
One such mistake exists: the copy does not pass on `font_embolden`, although the culling code reads it. An element that draws bold letters this way gets thin ones. Masonry's own text does not use it, so only own elements are affected today.

**Evidence.** `crates/frt-ui/src/render.rs:844-899` against `imaging_vello_cpu-0.0.3/src/lib.rs:399-404` and 418-423, `crates/frt-ui/src/render.rs:573-587` (no caller), `crates/frt-ui/tests/ime.rs:324-334`, `crates/frt-ui/tests/sandbox.rs:279-284`.

**Fix.** Compare `render_full` with `render_scene_reference` in a test, and pass on `font_embolden`.

**Test.** A scene with text, bold text, clips, a group with opacity, a mask and a blur. Both renderers must give the same pixels.

**At HEAD.** Still present. No test calls `render_scene_reference` (crates/frt-ui/src/render.rs:649), and `glyph_run` at 919 does not set `font_embolden`.

### F-007 · Medium · Paint calls are not counted, and two counters miss most of the work

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui+glue` / R-06
- **Location:** `crates/frt-ui/src/host.rs:123`

**Issue.** The plan asks for a counter of paint calls. `HostStats` has none, and `InstrumentedRoot::paint` is empty. Two other counters say less than their names. `accessibility_passes` is described as the number of tree builds, but it counts only calls for the outermost element. If a screen reader is active and `Checkbox::set_checked` changes one box, Masonry builds an update for this box, and the counter stays the same. `compose_passes` has the same problem. A test that expects 0 can therefore pass although work was done.

**Evidence.** `crates/frt-ui/src/host.rs:123-138, 215-240`. `masonry_core-0.5.0/src/passes/accessibility.rs:32-60` calls `accessibility` only for an element with `request_accessibility`. `masonry-0.5.0/src/widgets/checkbox.rs:69-73` requests it for the box alone. `layout_passes` is correct, since a new layout always begins at the outermost element.

**Fix.** Count the tree updates that `redraw()` returns, and add a counter for paint passes there.

**Test.** With an active screen reader, change one `Checkbox` and draw. `accessibility_passes` must grow by 1.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:173-187, 265-290). `crates/frt-ui/tests/toolkit.rs:1800` expects 0 `accessibility_passes`.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui`: F-001 (Fonts for other scripts are loaded but never used for text); F-007 (Paint calls are not counted, and two counters miss most of the work)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-002 (A cancelled composition over a selection deletes text without telling the app); F-003 (Lines of slanted text vanish when only their left part is drawn again); F-004 (A new scale with the same pixel size keeps the old layout); F-005 (Pasting during a composition loses a part of the pasted text)
- `dom:testing`: F-006 (The pixel tests compare the copied renderer only with itself)

## 6. High-leverage tests to add

- Random compositions, pastes, selections and changes of the focus. After each step without an active composition, the last reported text must be the text of the field.
- Random scenes with slanted text, clips and blur at the scales 1, 1.25 and 2, with random changed areas. The partial picture, the full one and that of `render_scene_reference` must be the same.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001, F-002, F-004 and F-005 were reproduced with the code of `d656ee4`, in four temporary tests next to `crates/frt-ui/tests/ime.rs`:
- F-001: a label "日本" gave exactly the same picture with Nimbus Sans alone and with Nimbus Sans and the Japanese Unifont. With Unifont as the first font, the picture was different.
- F-002: after the cancelled composition over "world", the field had "hello ", and the app got no message, both with an empty `Preedit` and with `Ime::Disabled`.
- F-004: after `Rescale(2.0)`, the text field kept its place, from 25 to 615 points. After a `Resize` with the same size, it went from 25 to 295 points.
- F-005: the app got " café 🎉" instead of "日本 café 🎉". After the cancel, the field had the same shortened text.

**Not verified:**

- Whether letters with tall accents can reach out of the `bounding_box` of their element, so that a changed area would miss a part of them.
