# Audit of `0b60cd0` · ui u1 implement phase A: MasonryHost, in-memory fonts, dirty-rect Vello CPU renderer and IME workarounds

Commit of 2026-12-26, range `0b60cd0^..0b60cd0`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 6 Medium

One window with one text field runs inside the sandbox, draws only what has changed, and handles composed input. The workarounds for Masonry are described where they are used.

Only the first font is ever used for ordinary text, so Chinese or Japanese labels show empty boxes even if a font for them is loaded (F-001). F-002 and F-005 lose text of the user in a text field. All three are still present at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Fonts for other scripts are loaded but never used | `crates/frt-ui/src/host.rs:303` |
| F-002 | Medium | Cancelled input over a selection deletes text without telling the app | `crates/frt-ui/src/host.rs:471` |
| F-003 | Medium | Glyphs with their own transformation can be cut off | `crates/frt-ui/src/render.rs:1101` |
| F-004 | Medium | A new scale with the same pixel size keeps the old layout | `crates/frt-ui/src/host.rs:434` |
| F-005 | Medium | Pasting while composing loses a part of the text | `crates/frt-ui/src/host.rs:505` |
| F-006 | Medium | The pixel tests compare the renderer with itself | `crates/frt-ui/tests/ime.rs:324` |
| F-007 | Medium | There is no counter for paint calls | `crates/frt-ui/src/host.rs:123` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui+glue` | `crates/frt-ui/Cargo.toml` (20)<br>`crates/frt-ui/src/host.rs` (760)<br>`crates/frt-ui/src/lib.rs` (12)<br>`crates/frt-ui/src/render.rs` (1160)<br>`crates/frt-ui/tests/ime.rs` (375)<br>`crates/frt-ui/tests/sandbox.rs` (286)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11 |
| `sub:deps` (low risk) | `Cargo.lock` (1944) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "5. A — Headless Masonry host, in-memory fonts, `vello_cpu` dirty-rect drawing and IME", as of 0b60cd0^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-ui` with the pinned crate set of [D1] (and check `cargo tree` contains no `wgpu`, `wayland`, `x11`, `winit`, `tokio`, or `fdb`). | `sub:frt-ui+glue` | Met | — | crates/frt-ui/Cargo.toml. Cargo.lock reaches none of wgpu, wayland, x11, winit, tokio. `fdb` is reached only through dev-dependencies of frt-app-schema |
| R-02 | (step 2) Initializes `RenderRoot` with `use_system_fonts: false`, accepting one or more in-memory font `Blob<u8>`s (matching [frt_ui.md#7]: fonts arrive as read-only memory). | `sub:frt-ui+glue` | Partial | F-001 | host.rs:279-306 |
| R-03 | (step 2) Collects `RenderRootSignal`s (`Action`, `RequestRedraw`, `StartIme`, `EndIme`, `ImeMoved`, `SetCursor`, `ClipboardStore`) into a typed per-frame queue. | `sub:frt-ui+glue` | Met | — | host.rs:79-119, 685-759 |
| R-04 | (step 2) Tracks `access_tree_active: bool` (off by default; toggled via `set_screen_reader_active`) so AccessKit trees are built only when needed. | `sub:frt-ui+glue` | Met | — | host.rs:362-374, 545-549 |
| R-05 | (step 2) **IME wrapper ([D4]):** tracks `ime_composing: bool` per focused widget; before forwarding `Ime::Commit` while composing, injects `Ime::Preedit(String::new(), None)`; suppresses `TextAction::Changed` emitted during active preedit; forwards `StartIme`, `EndIme` and `ImeMoved(pos, size)`. | `sub:frt-ui+glue` | Partial | F-002, F-005 | host.rs:459-512 |
| R-06 | (step 2) Exposes instrumentation counters (layout passes, paint calls, redraw calls, rasterized pixel area) for tests and benchmarks. | `sub:frt-ui+glue` | Partial | F-007 | host.rs:123-138 |
| R-07 | (step 3) Wraps `VelloCpuRenderer` with persistent RGBA8 layer buffers. | `sub:frt-ui+glue` | Met | F-006 | own sink on `RenderContext` instead of `VelloCpuRenderer`, render.rs:340-349, 590-912 |
| R-08 | (step 3) Given a list of dirty widget rects (clipped to the layer bounds, merged when overlapping), clips the replay of `VisualLayerPlan` (or dedicated list layer `Scene`) to only the dirty region and copies only those damaged sub-rects, returning `changed_areas: Vec<Rect>`. | `sub:frt-ui+glue` | Partial | F-003, F-005 | render.rs:429-525 |
| R-09 | (step 3) Full-layer rasterization runs only on first draw or resize. | `sub:frt-ui+glue` | Met | F-004 | render.rs:447-449 |
| R-10 | Exit check: `tests/ime.rs` passes for CJK preedit -> update -> commit (`"日本 café 🎉"`), preedit -> cancel (`Preedit("", None)` and `Ime::Disabled`), inserting into middle of existing text, replacing a selection, dead-key accents, and verifying `StartIme`/`ImeMoved`/`EndIme` signals and zero `TextAction::Changed` fired during preedit. A dirty-rect draw of one changed label matches a full redraw pixel-for-pixel while touching only that label's pixels. `tests/sandbox.rs` runs `MasonryHost` + `VelloCpuRenderer` inside minimal `bwrap` with zero font files on disk. | `sub:frt-ui+glue` | Partial | — | tests exist, but they miss A to F |
| R-11 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 0b60cd0^:plans/ui_u1_plan.md`) | `sub:frt-ui+glue` | Missing | — | no `ui_u1_results.md`; d570f82 adds it later |

## 4. Canonical findings

### F-001 · High · Fonts for other scripts are loaded but never used

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-ui+glue` / R-02
- **Location:** `crates/frt-ui/src/host.rs:303`

**Issue.** Only the first font is ever used for ordinary text. The others are registered but are in no generic family and no fallback list, although the comment calls them "CJK or emoji fallback fonts". With `[DejaVuSans, NotoCJK]`, a label "日本" shows missing-glyph boxes.

**Evidence.** host.rs:292 `test_font` → masonry_core render_root.rs:443-468 adds only that font to `Latn` and the generic families. host.rs:305 → render_root.rs:681-689 only registers. The default style is `SystemUi` (masonry theme.rs:423). parley shape/mod.rs:311 asks for the fallbacks of `Hani`, which are empty without system fonts, so the first font is chosen with no coverage.

All places: crates/frt-ui/src/host.rs:303-306 (also 331-334)

**Fix.** Give text styles a font stack that names all registered families, or get fallback access into `RenderRoot`.

**Test.** "日本" with a Latin and a CJK font must differ from the Latin font alone.

**At HEAD.** Still present (host.rs:363-366, 397). `MarkPainter` (paint.rs:64-76) does it right for its own text only.

### F-002 · Medium · Cancelled input over a selection deletes text without telling the app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / R-05
- **Location:** `crates/frt-ui/src/host.rs:471`

**Issue.** Composing over a selection and then cancelling deletes the selected text, and the app is never told. "hello world" with "world" selected → `Preedit("せ")` → `Preedit("")`: the field shows "hello ", the app still has "hello world".

**Evidence.** Parley editor.rs:365-369 replaces the selection. Masonry text_area.rs:744-760 sends `Changed("hello ")`; `text()` already leaves out the preedit (editor.rs:921). host.rs:476 drops it. The cancel (text_area.rs:741-742) sends nothing.

All places: host.rs:471-476, 498-503

**Fix.** Remember the text before composing, and send one `Changed` after a cancel if it differs.

**Test.** Exactly this sequence; the present cancel test uses only a collapsed cursor.

**At HEAD.** Still present (host.rs:563, 589).

### F-003 · Medium · Glyphs with their own transformation can be cut off

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / R-08
- **Location:** `crates/frt-ui/src/render.rs:1101`

**Issue.** The culling box applies `glyph_transform` to glyph positions, but the renderer applies it only to outlines. With slanted text made from an upright font (skew 14°), the box moves by about 0.25 × y. At 16 px and y = 400 in one label, it moves 100 px against a margin of 40. A dirty rect over the left ~58 px of that line clears the background and skips the text, so letters vanish.

**Evidence.** masonry_core text.rs:94-120 (positions contain the baseline, skew is separate) → render.rs:1102 → 1106 returns early. glifo glyph.rs:1637-1661 positions with the run transform only.

All places: render.rs:1101-1108

**Fix.** Box = `draw.transform` × (positions + margin widened by the skew).

**Test.** Partial against full draw of a 20-line italic label, with a narrow rect at the left.

**At HEAD.** Still present (render.rs:1240-1244), and the smaller margin there makes it start after about two lines.

### F-004 · Medium · A new scale with the same pixel size keeps the old layout

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / —
- **Location:** `crates/frt-ui/src/host.rs:434`

**Issue.** `Rescale` without a change of the physical size never lays out again. A 1920×1080 pane going from scale 1 to 2 keeps its layout of 1920 points and is drawn at 2×, so three quarters are outside the buffer. The buffer also stays "initialized", so without a caller's `mark_full` nothing is redrawn.

**Evidence.** host.rs:440 → masonry_core render_root.rs:581-584 (`request_render_all`, no layout) → layout.rs:541 returns early.

All places: host.rs:434-443

**Fix.** After `Rescale`, also send `Resize(self.size())`.

**Test.** Rescale with the same physical size, then compare with a new host at that scale. All tests here use scale 1.0.

**At HEAD.** Still present; remote.rs:271-276 sends `Resize` only if the pixel size differs. The redraw part is fixed (frame.rs:870-872).

### F-005 · Medium · Pasting while composing loses a part of the text

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue` / R-05
- **Location:** `crates/frt-ui/src/host.rs:505`

**Issue.** The truncation that D4 works around for `Commit` also happens for `ClipboardPaste`. `Preedit("にほ", Some((0,6)))`, then paste "日本 café 🎉" → the app gets " café 🎉", and the next cancel deletes "日本" from the field.

**Evidence.** text_area.rs:770-783 does not check composing → parley editor.rs:1132-1145 → `update_compose_for_replaced_range` (1123-1129) keeps compose at 0..6 → `text()` cuts it out.

All places: host.rs:505-510

**Fix.** Clear the composition before a paste too.

**Test.** This sequence.

**At HEAD.** Still present (host.rs:644 and remote.rs:362 send pastes the same way).

### F-006 · Medium · The pixel tests compare the renderer with itself

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-ui+glue` / R-07, R-10
- **Location:** `crates/frt-ui/tests/ime.rs:324`

**Issue.** Both sides of the pixel test use the same `VelloSink`, and the sandbox test compares the hash of the same code run twice. The independent `render_scene_reference` is exported but never called. So mistakes in the copied sink are invisible. One exists: it drops `font_embolden` (render.rs:867-878), which `imaging_vello_cpu` lib.rs:401 passes on.

**Evidence.** All places: tests/ime.rs:324-334; render.rs:573-587; tests/sandbox.rs:279-284

**Fix.** Compare `render_full` with `render_scene_reference` for text, clips, groups, masks and blur, and pass on `font_embolden`.

**At HEAD.** Still present; no test calls the reference, and the sink does not set `font_embolden`.

### F-007 · Medium · There is no counter for paint calls

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ui+glue` / R-06
- **Location:** `crates/frt-ui/src/host.rs:123`

**Issue.** There is no counter for paint calls, although the plan asks for one. `accessibility_passes` and `compose_passes` count only calls on the wrapper: `Checkbox::set_checked` with a screen reader active builds a tree update, but the counter stays the same. Checks for "0 passes" can then pass wrongly.

**Evidence.** checkbox.rs:69-73 `request_render` sets `request_accessibility` on the checkbox only → masonry_core accessibility.rs:35 skips the wrapper's `accessibility()`.

All places: host.rs:123-138, 215-240

**Fix.** Count tree updates in `redraw()`, and add a paint counter.

**Test.** Toggle with the reader active → +1.

**At HEAD.** Still present (host.rs:177-179, 266, 288).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ui+glue`: F-001 (Fonts for other scripts are loaded but never used); F-007 (There is no counter for paint calls)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui+glue`: F-002 (Cancelled input over a selection deletes text without telling the app); F-003 (Glyphs with their own transformation can be cut off); F-004 (A new scale with the same pixel size keeps the old layout); F-005 (Pasting while composing loses a part of the text)
- `dom:testing`: F-006 (The pixel tests compare the renderer with itself)

## 6. High-leverage tests to add

1. Random scenes (skewed text, clips, blur, scale 1.25 and 2) with random dirty rects: partial = full = `render_scene_reference`.
2. Random IME, paste, key and focus sequences: the last `Changed` always equals the text of the field.
3. One glyph per script from the second and third font.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Nothing was built or run; all traces are from reading the sources, including the registry crates.
- Whether filter groups are identical when drawn with a negative `offset`.
- Whether ink can reach more than 1 px outside `bounding_box` (tall accents), which a dirty rect of the widget would miss.
