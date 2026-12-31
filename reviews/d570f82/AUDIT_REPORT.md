# Audit of `d570f82` · ui u1 implement phase G: release benchmarks, glyph-cache optimization, ui_u1_results.md and frt_ui.md updates

Commit of 2026-12-26, range `d570f82^..d570f82`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 2 Medium, 2 Low

The commit measures the frame times of the interface and speeds up text that is already in the atlas.

The target of 2 ms is reported as reached, but only edits with known glyphs were measured. Each new glyph processes a whole atlas page of 64 MiB (F-001). How long that takes was estimated, not measured. Two tests cannot fail as they are written.
A
B
C
D
E

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Every new glyph re-processes the whole 64 MiB atlas page | `crates/frt-ui/src/render.rs:898` |
| F-002 | Medium | Off-screen part of list buffer holds stale pixels after resize | `crates/frt-ui/src/layer.rs:392` |
| F-003 | Medium | New clip skipping and tighter glyph culling have no test | `crates/frt-ui/src/render.rs:1074` |
| F-004 | Low | Burst check cannot fail, because it calls on_frame once | `crates/frt-sim/examples/ui_times.rs:823` |
| F-005 | Low | Open popup makes the shared render context reallocate every frame | `crates/frt-ui/src/render.rs:407` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-ui` | `crates/frt-sim/examples/ui_times.rs` (1013)<br>`crates/frt-ui/src/frame.rs` (35)<br>`crates/frt-ui/src/layer.rs` (29)<br>`crates/frt-ui/src/lib.rs` (2)<br>`crates/frt-ui/src/render.rs` (114) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12 |
| `sub:docs` (low risk) | `plans/ui_u1_results.md` (187)<br>`specs/frt_ui.md` (30) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u1_plan.md, section "11. G — Measure and decide", as of d570f82^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **One visible row changes** (checkbox toggle / title edit): total time from `on_frame` -> `LiveTable` apply -> bindings -> Masonry layout/paint -> `vello_cpu` dirty-rect rasterize -> `LayerCommit`. Separate binding/layout time from rasterization time. | `sub:frt-sim+frt-ui` | Partial | F-001 | `FrameTimings` separates apply / bindings / redraw / raster (crates/frt-ui/src/frame.rs:1127), and cases 1a-1c are measured. The title edit only covers glyphs that are already cached |
| R-02 | **One off-screen row changes** (and 1,000 off-screen rows change): verify 0 layout, 0 paint, 0 draw, and measure index-only cost. | `sub:frt-sim+frt-ui` | Met | — | ui_times.rs sections 2a/2b assert 0 layout, compose, redraw, pixels and commits. Clean exit at crates/frt-ui/src/frame.rs:1060-1069 |
| R-03 | **500-commit burst** between two frames: verify 1 frame update and measure total frame time. | `sub:frt-sim+frt-ui` | Partial | F-004 | Frame time is measured. The "1 frame" asserts cannot fail |
| R-04 | **Full-pane initial draw** (1920 × 1080 and 3840 × 2160) vs single-row dirty-rect draw, comparing directly with [appendix A of frt_ui.md] (spec measured ~0.07 ms CPU for 1 row at 1080p, ~2.4 ms full screen). | `sub:frt-sim+frt-ui` | Met | — | `measure_isolated_vello` at 1080p and 4K, plus a 4K `on_frame` |
| R-05 | **Memory:** resident memory of a 10,000-row `KeyedList` with 3-screen scrollable layer buffer (~24 MiB pixels at 1080p) and recycled widget pool. | `sub:frt-sim+frt-ui` | Met | F-002 | Pixel bytes, slot pool and VmRSS are measured. The second and third screens hold no valid pixels |
| R-06 | Write `ui_u1_results.md`, and update [frt_ui.md] wherever Masonry 0.5 or timings differed. | `sub:frt-sim+frt-ui` | Met | F-001 | plans/ui_u1_results.md and specs/frt_ui.md written |
| R-07 | (step 7) a single visible row edit (apply + bindings + layout + dirty-rect CPU draw) exceeds **2 ms p99** at 1080p (leaving plenty of margin inside an 8.3 ms 120 Hz frame), | `sub:frt-sim+frt-ui` | Partial | F-001 | The 2 ms gate is reported as PASS, but only for warm-cache edits |
| R-08 | (step 7) an off-screen row edit causes any layout or drawing, | `sub:frt-sim+frt-ui` | Met | — | As R-02 |
| R-09 | (step 7) a 500-commit burst triggers more than one frame update, or | `sub:frt-sim+frt-ui` | Partial | F-004 | Code path looks correct (one Take per `on_frame`), but the check proves nothing |
| R-10 | (step 7) Masonry 0.5 exhibits a blocking layout, focus or IME bug that cannot be cleanly worked around in `frt-ui`. | `sub:frt-sim+frt-ui` | Met | — | No blocking Masonry bug found in this slice |
| R-11 | Exit check: every phase leaves all checks passing | `sub:frt-sim+frt-ui` | Unverified | — | See UNVERIFIED |
| R-12 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d570f82^:plans/ui_u1_plan.md`) | `sub:frt-sim+frt-ui` | Partial | F-001 | "One-time startup cost" (results:166) is wrong, and the PASS verdict (results:5) rests on warm glyphs |

## 4. Canonical findings

### F-001 · High · Every new glyph re-processes the whole 64 MiB atlas page

- **Severity / Confidence / Category / Slice / Req:** High / high / `perf` / `sub:frt-sim+frt-ui` / R-07, R-01, R-12
- **Location:** `crates/frt-ui/src/render.rs:898`

**Issue.** `.atlas_cache(true)` makes any frame with at least one uncached outline glyph read and rewrite the full 4096 × 4096 page (16.8M pixels, twice a 4K pane). The key includes glyph, size and one of 4 subpixel positions, so ordinary typing misses often. Entries unused for more than 64 `render_with` calls are also evicted. Example: row 3 changes for about 130 frames, then row 10 changes. Row 10's own glyphs are gone, and the page is processed again. The commit's own numbers give 15 ms for a full 4K draw of half as many pixels, so such an edit likely takes 10 ms or more. That breaks the 2 ms gate and the 8.3 ms frame. Before this commit no atlas existed, and the p99 was 2.1-2.4 ms.

**Evidence.** crates/frt-ui/src/render.rs:898 → glifo-0.5.0 glyph.rs:~505-530 (cache miss, insert) → vello_cpu-0.4.0 render.rs `render_with` → `before_render` → text.rs:131-188 `sync_glyph_cache`: `glyph_renderer.render_with(page, SrcOver)` → fine/mod.rs:456-513 `rasterize_region`, for all 1,024 strip rows, unpacks and packs the full width with no early exit. Eviction: glifo atlas/cache.rs, `max_entry_age: 64`.
Why the benchmark misses it: ui_times.rs:589-593 changes only digits in one fixed sentence, after 20 warm-up frames, and touches every row each 29 frames. The bench prints `max` (ui_times.rs:299), but the results tables leave it out.

**Fix.** Avoid whole-page replay: use a small atlas page if the dependency can be patched, or draw uncached glyphs directly and fill the cache outside the frame. Correct the results document.

**Test.** A title-edit benchmark that brings in unseen characters each frame, and one that edits row A 130 times and then row B, both reporting p99 and max.

**At HEAD.** Still present (crates/frt-ui/src/render.rs:945, :961; plans/ui_u1_results.md:166)

### F-002 · Medium · Off-screen part of list buffer holds stale pixels after resize

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-ui` / R-05
- **Location:** `crates/frt-ui/src/layer.rs:392`

**Issue.** `mark_initialized()` skips the full render that used to clear the 3-screen buffer. Resize the pane from 1920 × 1080 to 1280 × 720: `Vec::resize` keeps the old bytes, and only rows 0..684 are redrawn. Rows 684..1566 then show the old list, sheared by the new stride. On the first frame that area is transparent instead of the background. The commit still advertises `scroll_range` as "covered by the currently materialized buffer" (crates/frt-ui/src/layer.rs:41-43), while `changed_areas` names only the visible part. A compositor that scrolls inside the range shows garbage. No consumer exists yet at this commit. Before it the area was blank background, so missing overscan rows are older than this commit.

**Evidence.** crates/frt-ui/src/layer.rs:382 `buffer.resize` → crates/frt-ui/src/render.rs:242-255 (no clearing) → crates/frt-ui/src/layer.rs:387-398 → crates/frt-ui/src/render.rs:456 (full render not taken) → crates/frt-ui/src/layer.rs:437-449.

**Fix.** Clear the rest of the buffer on resize and report it as changed, or limit `scroll_range` to what was drawn.

**Test.** Resize, then assert that every pixel below the viewport is the clear colour or a correct row.

**At HEAD.** Code gone (lists are drawn by pages.rs since 3f85235)

### F-003 · Medium · New clip skipping and tighter glyph culling have no test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-ui` / R-11
- **Location:** `crates/frt-ui/src/render.rs:1074`

**Issue.** The commit adds skipped clips, disjoint-clip depth, and glyph margins cut from 2.5× to 1.2×/0.55× of the font size, but adds no test. The only dirty-versus-full pixel comparison is tests/ime.rs:318-334: three labels, no list and no clip path. A wrong push/pop pairing or a margin that is too tight in a `KeyedList` (clip set at crates/frt-ui/src/list.rs:260) would leave wrong pixels, and every test would still pass. tests/sandbox.rs:242-302 only hashes buffers, and frt-sim/src/ui.rs compares no pixels.

**Evidence.** crates/frt-ui/src/list.rs:260 → `CullingSink::push_clip` crates/frt-ui/src/render.rs:1074 → no pixel assertion on this path.

All places: crates/frt-ui/src/render.rs:1074-1115, :1182-1192

**Fix.** Compare the list layer with a fresh full render after each random step.

**Test.** First one under TESTS TO ADD.

**At HEAD.** ime.rs is still the only `render_full` comparison in crates/frt-ui/tests; frt-sim not re-checked

### F-004 · Low · Burst check cannot fail, because it calls on_frame once

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-ui` / R-03, R-09
- **Location:** `crates/frt-sim/examples/ui_times.rs:823`

**Issue.** One `on_frame` call raises `take_calls`, `bundles_applied` and `frames_committed` by at most 1 each (crates/frt-ui/src/frame.rs:958, 1002, 1124), so "== 1" holds for any burst that commits. If the driver left work behind and drew a second frame, neither this nor crates/frt-ui/src/toolkit.rs:1068 would notice. Merging is done by the in-memory test source, not the driver.

**Evidence.** ui_times.rs:816 (single call) → crates/frt-ui/src/frame.rs:911-1146.

All places: crates/frt-sim/examples/ui_times.rs:823-831

**Fix.** After the burst, assert `!driver.frame_requested()` and that a second `on_frame` returns `None`.

**Test.** The same.

**At HEAD.** Still present (ui_times.rs:823; crates/frt-ui/src/toolkit.rs:1120)

### F-005 · Low · Open popup makes the shared render context reallocate every frame

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-sim+frt-ui` / —
- **Location:** `crates/frt-ui/src/render.rs:407`

**Issue.** All layers now share one renderer. With a popup open, the list grows the context to pane size, then `render_full` for the popup replaces it with one of exactly popup size. The next list change allocates again, and all reused scratch memory is lost. This contradicts the comment "so we never reallocate the context across frames" (crates/frt-ui/src/render.rs:479). Before, each layer had its own context.

**Evidence.** crates/frt-ui/src/layer.rs:414 → `ensure_context_at_least` → crates/frt-ui/src/layer.rs:517 → `ensure_context` (exact size) → next frame repeats.

All places: crates/frt-ui/src/render.rs:407, :546-564; crates/frt-ui/src/layer.rs:514-517

**Fix.** Let `render_full` also accept a larger context.

**Test.** Count context creations over 100 frames with an open popup.

**At HEAD.** Still present (crates/frt-ui/src/render.rs:418, :586-606; crates/frt-ui/src/layer.rs:587)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (Every new glyph re-processes the whole 64 MiB atlas page)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-sim+frt-ui`: F-002 (Off-screen part of list buffer holds stale pixels after resize)
- `dom:testing`: F-003 (New clip skipping and tighter glyph culling have no test); F-004 (Burst check cannot fail, because it calls on_frame once)
- `dom:concurrency-perf`: F-005 (Open popup makes the shared render context reallocate every frame)

## 6. High-leverage tests to add

1. Property test: random edits, scrolls, resizes and scale factors through `FrameDriver`. After each frame, the visible list and chrome buffers must equal a fresh `render_full` with a new renderer.
2. Cold-glyph latency: edits with unseen characters, and edits after more than 64 renders of another row. Gate on p99 and max.
3. `CullingSink` differential test: random nested clips and groups (disjoint, containing, rotated), rendered with and without culling, must give equal pixels.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Real time per cache miss for A. The amount of work is certain from the code; the milliseconds are my estimate.
- Published timings and R-11 (fmt, clippy, tests): not run, by the rules.
- F-001 group inside a skipped disjoint clip is still forwarded without that clip (crates/frt-ui/src/render.rs:1117). A flood filter or destructive blend there would paint outside it. In Masonry 0.5 I only found groups in slider and scroll bar, with an opacity composite, so I found no reachable case.
- Single glyphs with ink above 1.2 em or wider than 1.25 em could now be culled wrongly at the edge of a dirty rect. I did not trace a concrete font and layout.
