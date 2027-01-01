# Audit of `d570f82` · ui u1 implement phase G: release benchmarks, glyph-cache optimization, ui_u1_results.md and frt_ui.md updates

Commit of 2026-12-26, range `d570f82^..d570f82`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 4 Low

The commit adds the benchmark `ui_times`, switches on the glyph atlas of `vello_cpu`, and records the results of step U1. The structure holds: a visible edit draws only its row, and an edit outside of the view draws nothing. The reported 2 ms only applies to glyphs that are already in the atlas. Each frame with a new glyph reads and writes a whole atlas page of 64 MiB F-001. The new skipping of clips and glyphs has no comparison of pixels (F-002), and every pane gets an atlas of its own (F-003). F-001, F-002 and F-003 are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Each frame with a new glyph processes the whole 64 MiB atlas page | `crates/frt-ui/src/render.rs:898` |
| F-002 | Medium | No test compares pixels with the new clip skipping and tighter glyph margins | `crates/frt-ui/src/render.rs:1074` |
| F-003 | Medium | Each pane allocates its own glyph atlas of 64 MiB | `crates/frt-ui/src/layer.rs:145` |
| F-004 | Low | Two thirds of the list buffer hold old pixels after a resize | `crates/frt-ui/src/layer.rs:392` |
| F-005 | Low | An open popup makes the shared drawing context start again twice per frame | `crates/frt-ui/src/layer.rs:515` |
| F-006 | Low | The checks of the burst can never fail | `crates/frt-sim/examples/ui_times.rs:823` |
| F-007 | Low | Three statements in the results do not match the benchmark | `plans/ui_u1_results.md:156` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-ui` | `crates/frt-sim/examples/ui_times.rs` (1013)<br>`crates/frt-ui/src/frame.rs` (35)<br>`crates/frt-ui/src/layer.rs` (29)<br>`crates/frt-ui/src/lib.rs` (2)<br>`crates/frt-ui/src/render.rs` (114) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:docs` (low risk) | `plans/ui_u1_results.md` (187)<br>`specs/frt_ui.md` (30) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "11. G — Measure and decide", as of d570f82^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **One visible row changes** (checkbox toggle / title edit): total time from `on_frame` -> `LiveTable` apply -> bindings -> Masonry layout/paint -> `vello_cpu` dirty-rect rasterize -> `LayerCommit`. Separate binding/layout time from rasterization time. | `sub:frt-sim+frt-ui` | Met | — | crates/frt-sim/examples/ui_times.rs:529-669 measures a checkbox, a title and a badge; the stages come from `FrameTimings` (crates/frt-ui/src/frame.rs:1126-1133) |
| R-02 | **One off-screen row changes** (and 1,000 off-screen rows change): verify 0 layout, 0 paint, 0 draw, and measure index-only cost. | `sub:frt-sim+frt-ui` | Met | — | crates/frt-sim/examples/ui_times.rs:677-775, with asserts at 707-712 and 760-768 |
| R-03 | **500-commit burst** between two frames: verify 1 frame update and measure total frame time. | `sub:frt-sim+frt-ui` | Met | F-006 | crates/frt-sim/examples/ui_times.rs:781-841 measures the burst; the asserts at 823-831 prove nothing |
| R-04 | **Full-pane initial draw** (1920 × 1080 and 3840 × 2160) vs single-row dirty-rect draw, comparing directly with [appendix A of frt_ui.md] (spec measured ~0.07 ms CPU for 1 row at 1080p, ~2.4 ms full screen). | `sub:frt-sim+frt-ui` | Met | — | crates/frt-sim/examples/ui_times.rs:410-483 and 929-984; comparison with appendix A in plans/ui_u1_results.md, part G.3 |
| R-05 | **Memory:** resident memory of a 10,000-row `KeyedList` with 3-screen scrollable layer buffer (~24 MiB pixels at 1080p) and recycled widget pool. | `sub:frt-sim+frt-ui` | Met | F-003 | crates/frt-sim/examples/ui_times.rs:847-916; the results do not say that each pane needs its own atlas |
| R-06 | Write `ui_u1_results.md`, and update [frt_ui.md] wherever Masonry 0.5 or timings differed. | `sub:frt-sim+frt-ui` | Met | F-007 | plans/ui_u1_results.md and specs/frt_ui.md are written |
| R-07 | (step 7) a single visible row edit (apply + bindings + layout + dirty-rect CPU draw) exceeds **2 ms p99** at 1080p (leaving plenty of margin inside an 8.3 ms 120 Hz frame), | `sub:frt-sim+frt-ui` | Partial | F-001 | The gate at crates/frt-sim/examples/ui_times.rs:987-1012 and plans/ui_u1_results.md:139-143 report 1.06 to 1.74 ms, but almost only for glyphs that are already in the atlas |
| R-08 | (step 7) an off-screen row edit causes any layout or drawing, | `sub:frt-sim+frt-ui` | Met | — | Same evidence as R-02 |
| R-09 | (step 7) a 500-commit burst triggers more than one frame update, or | `sub:frt-sim+frt-ui` | Met | F-006 | `on_frame` takes one bundle per call (crates/frt-ui/src/frame.rs:911-1146), and the toolkit test of the burst checks the version at the end |
| R-10 | (step 7) Masonry 0.5 exhibits a blocking layout, focus or IME bug that cannot be cleanly worked around in `frt-ui`. | `sub:frt-sim+frt-ui` | Met | — | plans/ui_u1_results.md:24-36 lists the problems of Masonry and a way around each of them |
| R-11 | Exit check: every phase leaves all checks passing | `sub:frt-sim+frt-ui` | Unverified | — | Builds and tests were not allowed |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d570f82^:plans/ui_u1_plan.md`) | `sub:frt-sim+frt-ui` | Partial | F-001, F-007 | plans/ui_u1_results.md:166 calls the cost of the atlas "one-time", and the PASS rests on known glyphs. The commit does not change the plan |

## 4. Canonical findings

### F-001 · High · Each frame with a new glyph processes the whole 64 MiB atlas page

- **Severity / Confidence / Category / Slice / Req:** High / high / `perf` / `sub:frt-sim+frt-ui` / R-07, R-12
- **Location:** `crates/frt-ui/src/render.rs:898`

**Issue.** `.atlas_cache(true)` makes a known glyph cheap and a new one very expensive.
- If a frame contains at least one outline glyph that is not in the atlas, `vello_cpu` draws it into the atlas page. To do so, it reads and writes all 4096 × 4096 pixels of the page. That is twice the number of pixels of a 4K window.
- The key of a glyph contains the glyph, the size and one of four horizontal positions inside a pixel. So typing often needs a new entry, also for a letter that was used before.
- An entry that was not used for more than 64 renders is removed. If one row changes for a while and then another one, the glyphs of the second row can be gone.

The commit measures 15 ms for drawing a full 4K window. So I expect several milliseconds to more than 10 ms for such a frame, which breaks the limit of 2 ms and also the 8.3 ms of a 120 Hz screen. Before this commit there was no atlas, and the p99 was 2.1 to 2.4 ms.

The benchmark hides this. The title edit changes only digits in a fixed sentence, and the other rows keep nearly all digits in the atlas. The example prints the maximum, but the results leave it out. They call the cost of the atlas a "one-time startup cost".

**Evidence.**

- crates/frt-ui/src/render.rs:898 switches the atlas on. On a miss, glifo-0.5.0 src/glyph.rs inserts an entry and records the glyph for its page.
- vello_cpu-0.4.0 src/render.rs:890 calls `before_render`. That calls `sync_glyph_cache` (src/text.rs:130-188), which runs `glyph_renderer.render_with(page, SrcOver)` with a context of page size.
- vello_cpu-0.4.0 src/region.rs:143-190 creates a region for each of the 1,024 rows of tiles. `rasterize_region` (src/fine/mod.rs:456-513) unpacks the full width of every region and packs it again, also if the row has no command.
- Eviction: glifo-0.5.0 src/atlas/cache.rs:64-71 and 343-390, with `max_entry_age: 64`.
- Benchmark: crates/frt-sim/examples/ui_times.rs:589-595 (text of the title), 299-307 (maximum printed), plans/ui_u1_results.md:139-143 and 166.

**Fix.** Do not process the page within a frame. Either use a much smaller page, which needs a patch in `vello_cpu`, or draw unknown glyphs directly and fill the atlas between frames. Correct the results, and report the maximum too.

**Test.** A title edit that brings in an unused character in each frame, and one that edits row 1 for 130 frames and then row 2. Both check p99 and maximum against 2 ms.

**At HEAD.** Still present (crates/frt-ui/src/render.rs:945 and 961, plans/ui_u1_results.md:166).

### F-002 · Medium · No test compares pixels with the new clip skipping and tighter glyph margins

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-ui` / R-11
- **Location:** `crates/frt-ui/src/render.rs:1074`

**Issue.** The commit adds several shortcuts to `CullingSink` and the renderer: it drops clips that do not touch the dirty area, counts nested dropped clips, cuts the margin around glyphs, and reuses a larger context. A mistake in any of them leaves wrong or missing pixels. The only test that compares a partial with a full drawing uses three labels in a `Flex`, without a clip, a list or an overlay, and not through `LayerCompositor`. Clips come from `KeyedList`, so the new code for clips never runs in that test. The specification and the results still promise equality pixel for pixel, based on this one test.

**Evidence.**

- New code: crates/frt-ui/src/render.rs:1074-1115 (`push_clip`, `pop_clip`), 1182-1192 (margins), 557-564 (`ensure_context_at_least`).
- The clip comes from crates/frt-ui/src/list.rs:260.
- Only comparison: crates/frt-ui/tests/ime.rs:261-375. crates/frt-ui/tests/sandbox.rs compares hashes of two processes that run the same code, and crates/frt-sim/src/ui.rs checks no pixels.

**Fix.** Draw the visible list and the header again with a new renderer after each random step of the simulation, and compare the pixels.

**Test.** Random edits, scrolling, sizes and scale factors through `FrameDriver`. After each frame, the visible part of each layer equals a fresh `render_full`.

**At HEAD.** Still present. crates/frt-ui/tests/ime.rs:331 is the only comparison with `render_full` in crates/frt-ui/tests.

### F-003 · Medium · Each pane allocates its own glyph atlas of 64 MiB

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-ui` / R-05
- **Location:** `crates/frt-ui/src/layer.rs:145`

**Issue.** The atlas belongs to a `CpuLayerRenderer`, and each `FrameDriver` creates one through its `LayerCompositor`. A program with five windows therefore needs 320 MiB only for glyphs, mostly the same ones. The first drawing of each pane also pays for creating the page, about 65 ms according to the results. A caller cannot share a renderer: `FrameDriver::new` takes one, reads its background colour and drops it. Before this commit there was no atlas. The results name 64 MiB per `Resources`, but not that each pane has one.

**Evidence.**

- crates/frt-ui/src/frame.rs:518-531 uses only `renderer.clear_color()`. crates/frt-ui/src/layer.rs:145 creates a new renderer, and crates/frt-ui/src/render.rs:367 creates its `Resources`.
- vello_cpu-0.4.0 src/text.rs:86-96 creates a `Pixmap` of 4096 × 4096 with the first glyph, and all of its pixels are written.

**Fix.** Share one `Resources` between all panes of a thread, or let `FrameDriver` keep the renderer that it gets. A smaller page also solves most of F-001.

**Test.** Open three panes with text and check that the memory grows by one atlas and not by three.

**At HEAD.** Still present (crates/frt-ui/src/layer.rs:206, crates/frt-ui/src/frame.rs:631, crates/frt/src/windows.rs:69).

### F-004 · Low · Two thirds of the list buffer hold old pixels after a resize

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sim+frt-ui` / R-05
- **Location:** `crates/frt-ui/src/layer.rs:392`

**Issue.** The buffer of a list is three screens high, but only the first screen is drawn. Before this commit, a full drawing at least cleared the rest. Now `mark_initialized` skips that. If a pane shrinks from 1920 × 1080 to 1280 × 720, the lower two screens keep the bytes of the old list, shifted by the new row length. The layer still reports the full size and a scroll range, and `changed_areas` names only the visible part. A compositor that scrolls within the buffer would show garbage. No such compositor exists in this commit.

**Evidence.** crates/frt-ui/src/layer.rs:382-398 and 437-449, crates/frt-ui/src/render.rs:242-255 (`resize` does not clear), crates/frt-ui/src/layer.rs:38-47 (meaning of the scroll range).

**Fix.** Clear the rest of the buffer after a resize and report it as changed, or report only the range that was drawn.

**Test.** Resize a pane and check that each pixel below the visible part has the background colour.

**At HEAD.** The code is gone. Since `3f85235` (ui u2 phase D: scrolling), crates/frt-ui/src/pages.rs draws lists.

### F-005 · Low · An open popup makes the shared drawing context start again twice per frame

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-sim+frt-ui` / -
- **Location:** `crates/frt-ui/src/layer.rs:515`

**Issue.** All layers now share one `RenderContext`. A popup is drawn with `render_full`, which demands a context of exactly its size. The next change in the list needs a larger one. So each frame with both creates two contexts and loses their buffers. The comment "so we never reallocate the context across frames" is wrong then.

**Evidence.** crates/frt-ui/src/layer.rs:514-517, crates/frt-ui/src/render.rs:407 and 546-555 (exact size), 477-490 and 557-564 (at least this size).

**Fix.** Let `render_full` accept a larger context too.

**Test.** Count the created contexts during 100 frames with an open popup and a changing row.

**At HEAD.** Still present (crates/frt-ui/src/render.rs:418 and 586-604, crates/frt-ui/src/layer.rs:587).

### F-006 · Low · The checks of the burst can never fail

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-ui` / R-03, R-09
- **Location:** `crates/frt-sim/examples/ui_times.rs:823`

**Issue.** The example calls `on_frame` once and then checks that there was one `Take`, one applied bundle and one frame. One call raises each of these counters by at most one. So the checks also pass if the driver leaves commits behind and needs a second frame. Nothing checks that the last version is displayed.

**Evidence.** crates/frt-sim/examples/ui_times.rs:816-831; the counters are at crates/frt-ui/src/frame.rs:958, 1002 and 1124.

**Fix.** Check that the displayed version is that of the last commit, and that a second `on_frame` returns `None`.

**Test.** The same checks in the burst test of crates/frt-ui/tests/toolkit.rs.

**At HEAD.** Still present (crates/frt-sim/examples/ui_times.rs:823).

### F-007 · Low · Three statements in the results do not match the benchmark

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-06, R-12
- **Location:** `plans/ui_u1_results.md:156`

**Issue.**

- The results say that the burst draws 7 visible rows. It is 6, because one of the seven rows is toggled eight times and ends as it was.
- The specification gives the dirty area 1920 × 38 for the badge, but the benchmark does not record the pixels of that case.
- The results say that an earlier run under load "is noted separately". Only its drawing times are noted, not its frame times.

**Evidence.** plans/ui_u1_results.md:135 and 156, crates/frt-sim/examples/ui_times.rs:789-800 (rows of the burst) and 630-669 (badge), the badge row in the table of specs/frt_ui.md.

**Fix.** Correct the number, print the pixels of the badge case, and add the frame times under load or remove the remark.

**Test.** None needed.

**At HEAD.** Still present (plans/ui_u1_results.md:135 and 156, specs/frt_ui.md:551).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (Each frame with a new glyph processes the whole 64 MiB atlas page)
- `sub:docs`: F-007 (Three statements in the results do not match the benchmark)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-002 (No test compares pixels with the new clip skipping and tighter glyph margins); F-006 (The checks of the burst can never fail)
- `sub:frt-ui`: F-003 (Each pane allocates its own glyph atlas of 64 MiB); F-005 (An open popup makes the shared drawing context start again twice per frame)

Nothing to do at HEAD: F-004

## 6. High-leverage tests to add

- Random nested clips and groups, drawn with and without `CullingSink`, must give the same pixels.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 was measured with the code of `d656ee4`, in a temporary test next to `crates/frt-ui/tests/toolkit.rs`. It was optimized (`--release`) and ran three times on an i7-1165G7 that had other work too. A pane of 1920 × 1080 had two labels, and each frame changed the text of one:
- only letters that are in the atlas: median 0.05 to 0.09 ms, p99 0.12 to 0.30 ms
- one new letter in each frame, 103 frames: median 9.9 to 10.0 ms, p99 10.9 to 16.3 ms
- the second label, with its old letters, after 220 frames in which only the first one changed: 8.8 to 11.8 ms, and 0.14 to 0.22 ms in the next frame

**Not verified:**

- All published times and R-11, because nothing was run.
- `render_mask` (crates/frt-ui/src/render.rs:692-706) creates new `Resources` for each mask. Text in a mask would therefore create a 64 MiB page for each drawing. I found no widget that does this.
- A filter near the lower edge of a dirty area could be cut off, because the context is only as high as the dirty area (crates/frt-ui/src/render.rs:480-490). I found no widget with such a filter.
