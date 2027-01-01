# Results: headless UI toolkit (U1)

Belongs to the [plan](ui_u1_plan.md) and the [UI specification](../specs/frt_ui.md). Covers phases A through G on Linux `7.0.0-56-generic` (Ubuntu 26.04, `x86_64`, AMD Ryzen 7 1700X 16-vCPU VM), Rust `1.100.1`, Bubblewrap `0.11.1`, with `masonry_core 0.5.0`, `masonry 0.5.0`, `imaging 0.0.2`, `imaging_vello_cpu = "=0.0.3"`, `vello_cpu = "=0.4.0"`, `fontique` (`fontconfig-dlopen`), and `parley` (`complex-scripts`).

**Decision gate verdict (Phase G): PASS — proceed to U2 without design changes.**
- Single visible row edit at 1920 × 1080 (10,000-row `KeyedList`, end-to-end `on_frame`: `Take` + `LiveTable` apply + bindings + Masonry layout/paint + `vello_cpu` dirty-rect rasterization + `LayerCommit`): **0.53–0.62 ms median / 1.06–1.26 ms p99** (`PaintOnly` checkbox toggle), **0.67–0.95 ms median / 1.25–1.74 ms p99** (`Layout` title edit), and **0.62–0.97 ms median / 1.11–1.70 ms p99** (`Structure` `When` badge toggle) on idle runs — all below the **2.0 ms p99** gate.
- Off-screen row edits (1 row and 1,000 rows): **0 layout, 0 compose, 0 paint, 0 draw, 0 `LayerCommit`**.
- 500-commit burst between two frames: **1 `Take`, 1 bundle apply, and at most 1 frame commit** (0 frames when opposite commits cancel).
- All Masonry 0.5 quirks (two `TextArea` IME bugs, initial `needs_anim`, pre-paint `RequestRedraw`, stashed-focus clearing, and lack of scene-level dirty rects) are cleanly encapsulated inside `frt-ui` with zero blocking issues.
- `cargo tree -p frt-ui` pulls in none of `wgpu`, `wayland-client`, `x11`, `winit`, `tokio`, or `fdb` (`fdb-query` via `frt-app` only).

## A — `MasonryHost`, in-memory fonts, dirty-rect Vello CPU and IME workarounds

**Done** in commit `0b60cd0`. New crate: `crates/frt-ui` (`host.rs`, `render.rs`), `tests/ime.rs`, `tests/sandbox.rs`.

| Exit check | Result |
| --- | --- |
| `MasonryHost` sets `use_system_fonts: false` unconditionally and renders from in-memory font blobs | Passed. Verified both natively and inside minimal `bwrap` without `/etc/fonts`, `/usr/share/fonts`, `/proc`, `/home`, or GPU |
| Clean frames run 0 redraws and 0 AccessKit builds (`access_tree_active == false` by default) | Passed. `InstrumentedRoot` tracks exact atomic `layout_passes`, `compose_passes`, and `accessibility_passes`; `redraw_if_needed()` returns `None` when clean |
| Dirty-rect CPU rasterization matches full redraw bit-for-bit | Passed (`tests/ime.rs`: `dirty_rect_redraw_matches_full_redraw_pixel_for_pixel`). Single `vello_cpu::RenderContext` + persistent `Resources` with `RasterizerSettings::offset` and `CullingSink` keeps exact layer coordinates (0 pixel diffs out of 240,000 px) while rasterizing strictly fewer pixels than a full draw |
| Masonry 0.5 IME workarounds (D4) across CJK preedit/commit, cancel, middle insert, selection replace, dead-key accents, and lifecycle signals (`Start`, `Moved`, `End`) | Passed all 5 tests in `tests/ime.rs`. Injecting `Ime::Preedit("", None)` before `Ime::Commit` when composing preserves all leading bytes; suppressing preedit `TextAction::Changed` prevents uncommitted preedit text from reaching app handlers |
| Minimal `bwrap` sandbox test (`tests/sandbox.rs`, `harness = false`) | Passed with bit-for-bit identical RGBA8 hashes and committed CJK + accented + emoji text (`日本 café 🎉`) between native execution and `bwrap`, empty stderr, and explicit empty-font system-font-leak probe |

### Masonry 0.5 findings & workarounds

| Finding | Impact | Workaround in `frt-ui` |
| --- | --- | --- |
| `TextArea` `Ime::Commit` drops leading bytes while a compose range is active (`masonry 0.5.0`) | CJK commit text corruption | `MasonryHost::handle_text_event` injects `Ime::Preedit("", None)` before `Ime::Commit` whenever `ime_composing == true` (D4) |
| `TextArea` emits `TextAction::Changed` during `Ime::Preedit` despite its own doc comment (`masonry 0.5.0`) | Uncommitted preedit leaks to app handlers | `MasonryHost::handle_text_event` suppresses `TextAction::Changed` while draining signals from `Ime::Preedit` / `Ime::Disabled` (D4) |
| `RenderRoot::redraw()` runs `run_rewrite_passes()` before `run_paint_pass()`, emitting a `RequestRedraw` for the paint pass about to run | `needs_redraw()` stays permanently true | `MasonryHost::redraw()` ignores that immediately-satisfied `RequestRedraw` |
| `WidgetState::new` sets `request_anim = true, needs_anim = true` on every new widget | Spurious `RequestAnimFrame` on static trees | `MasonryHost::new` executes a single `WindowEvent::AnimFrame(Duration::ZERO)` on startup and tracks `needs_redraw` independently of `RequestAnimFrame` |
| Stashing a widget clears focus (`is_still_interactive` checks `!is_stashed`) | Recycling or stashing a focused off-screen list row loses focus/cursor/IME | `KeyedList` pins the focused off-screen slot unstashed outside `KeyedListWidget`'s viewport `clip_path`, while stashing only free-list recycled slots |
| `imaging_vello_cpu::VelloCpuRenderer::resize` recreates `vello_cpu::Resources` (dropping glyph cache), and translating a scene by `(-x0, -y0)` alters `f32` exponents by 1 LSB on glyph edges | Lost glyph cache and 1-LSB AA drift between dirty-rect and full draws | `CpuLayerRenderer` drives `vello_cpu::RenderContext::render_with` directly with `RasterizerSettings::offset`, `CullingSink`, and one shared persistent `Resources` |
| `vello_cpu 0.4.0` defaults `GlyphRunBuilder::atlas_cache_enabled = false` and uses a hardcoded `4096 × 4096` (64 MiB) atlas page | *(Since 2027-01-01, a changed copy has pages of 512 × 512, see section 1.)* Without `.atlas_cache(true)`, 1-row draw took 1.0 ms instead of 0.23–0.33 ms; enabling it adds ~64 MiB RSS per `Resources` | `VelloSink::glyph_run` enables `.atlas_cache(true)` explicitly, and `LayerCompositor` shares one `CpuLayerRenderer` / `Resources` across chrome, list, and overlay layers |
| `masonry_core 0.5.0` `run_paint_pass` does not skip children outside `clip_path` (`TODO` in `passes/paint.rs`) and allocates a fresh `Scene` per `redraw()` | Overscan rows in `KeyedList` still copy cached scenes into `full_scene` (~200–350 µs at 1080p) | `MasonryHost::redraw_if_needed()` skips `redraw()` completely on clean/off-screen frames; `CullingSink` drops off-dirty-rect commands before `vello_cpu` |
| Ubuntu 26.04 `bwrap` requires `/lib -> usr/lib` and `/lib64 -> usr/lib64` symlinks | Dynamic loader fails without them | `tests/sandbox.rs` passes `--symlink usr/lib /lib --symlink usr/lib64 /lib64` with `--ro-bind /usr/lib /usr/lib`, `--ro-bind /usr/lib64 /usr/lib64`, `--ro-bind /etc/ld.so.cache /etc/ld.so.cache`, `--dev-bind /dev/null /dev/null`, and `--remount-ro /` |

## B — Declarative retained elements, `BindingTable`, `WhenSlot` and `External3D`

**Done** in commit `ab0fac0`. Added `binding.rs`, `elements.rs`, and `tests/toolkit.rs`.

| Exit check | Result |
| --- | --- |
| Work classes (`PaintOnly`, `Layout`, `Structure`), `ColumnMask` filtering, and old-vs-new value diffing | Passed (`bindings_respect_work_classes_value_diffing_when_and_unbound_columns`). Unbound column changes run 0 bindings; equal recomputed values skip widget mutators; `done` toggle causes 0 layout passes; `When` toggles mount/unmount cleanly; `FrameState` updates run without touching `LiveTable`s |
| Command-only handlers (no direct widget state mutation) | Passed (`checkbox_click_emits_command_only_without_mutating_checked`). Clicking a `Checkbox` emits `TaskCmd::Toggle` into `CommandOutbox` while AccessKit confirms the checkbox remains `Toggled::False` until the subsequent bundle arrives |
| `External3D` placeholder participates in layout and paints zero CPU pixels | Passed (`external_3d_participates_in_layout_and_paints_zero_cpu_pixels`). Verified exact `window_transform` bounds and 0 non-background pixels inside the 3D rect |

## C — Virtualized `KeyedList` with recycling, focus pinning and key-anchored scroll

**Done** in commit `75db1bc`. Added `list.rs` (`KeyedListWidget` on `masonry_core::core::Widget` and typed `KeyedList<R, C>`).

| Exit check | Result |
| --- | --- |
| 10,000 rows, 29 visible, bounded slot pool, 1,000 off-screen updates -> 0 work | Passed (`keyed_list_10k_rows_offscreen_zero_work_recycling_and_anchor_stability`). Pool stays <= 100 slots (88 materialized across a full 10,000-row scroll); 1,000 off-screen edits trigger 0 widget edits, 0 layouts, 0 paints, 0 redraws |
| Key-anchored scroll across 500 inserts above viewport + deleted-anchor neighbor fallback | Passed. Visible row keys and exact sub-row pixel offsets remain unchanged across 500 inserts above; deleting the anchored row itself preserves its surviving neighbor without jumping to row 0 |
| Focused row scrolled 5,000 rows away and back retains focus and cursor | Passed (`keyed_list_pins_focused_row_across_5000_row_scroll_and_preserves_cursor`). Text input focus, cursor position, and subsequent typing survive a 5,000-row round trip while surrounding rows recycle |

## D — `FrameDriver`: pull-on-frame coalescing, single version, 2 ms budget and click-frame map

**Done** in commit `b1a8e58`. Added `frame.rs` (`FrameDriver`, `FrameSource`, `CoalescingFrameSource`, `GroupBundle`, `TakeOutcome`).

| Exit check | Result |
| --- | --- |
| 500-commit burst between two `on_frame` calls | Passed (`frame_driver_500_commit_burst_coalesces_to_one_take_and_one_frame`). Exactly 1 `Take`, 1 bundle apply, and 1 frame commit displaying the final version |
| List and `COUNT(*)` label agree on every frame + reject mismatched versions | Passed (`frame_driver_list_and_counter_agree_across_1000_random_mutations_and_reject_mismatched_version`). All 1,000 random mutations display matching counts; mismatched part versions return `FrameError::MismatchedVersion` atomically before touching any table |
| 2 ms bundle budget lets input proceed without blocking | Passed (`frame_driver_2ms_budget_lets_input_proceed_and_applies_bundle_next_frame`). Slow bundle (> 2 ms) times out `Take`, commits pending input on time, and applies the bundle on the next frame |
| Click tagged with displayed `frame_no` hits original row after shift | Passed (`frame_driver_click_tagged_with_displayed_frame_hits_original_row_after_shift`). 8-frame hit ring buffer remaps pointer coordinates onto the shifted row so the user clicks what they saw |
| Cancelling changes and off-screen edits emit no frame | Passed (`frame_driver_cancelling_changes_and_offscreen_edits_emit_no_frame`). Returns `Ok(None)` with 0 layout, 0 redraws, 0 pixels |
| Background `PreparedUpdate` commits atomically across tables in a group | Passed (`frame_driver_background_prepared_update_commits_atomically`) |

## E — `LayerCommit` output (`Pixels`, scrollable 3-screen list layer, `External3D`, overlays, AccessKit)

**Done** in commit `cb4209b`. Added `layer.rs` (`LayerCommit`, `Layer`, `LayerContent`, `LayerId`, `RgbaBufferId`, `ScrollRange`, `LayerCompositor`).

| Exit check | Result |
| --- | --- |
| Header + 10,000-row `KeyedList` + `External3D` emit three non-overlapping layers | Passed (`layer_commit_header_10k_list_external3d_dirty_row_resize_and_a11y`). Toggling one visible checkbox emits ONLY the list layer (`changed.len() == 1`) with 1 binding evaluated and a single row-sized `changed_area` rect, omitting chrome and `External3D` |
| Resize updates `External3D` rect automatically | Passed |
| Overlay subwindows appear in painter order and report `removed` when dismissed | Passed (`layer_commit_overlay_subwindows_appear_in_order_and_report_removal`) |
| `a11y` is `None` until screen-reader mode is enabled, then reflects every visible row | Passed. Verified 0 accessibility passes while inactive and accurate `Role::CheckBox` / `Toggled` + labels once enabled |

## F — Prove that it holds

**Done** in commit `36ccfdc`. Added `crates/frt-sim/src/ui.rs` (`--test ui-runs`) and expanded `tests/sandbox.rs`.

### Random headless UI runs (`frt-sim --test ui-runs --runs 2000`)

Passed **2,000 seeded runs** (25,071 steps in 79.5 s, zero invariant violations, zero rare events):

| Counter | Count |
| --- | ---: |
| Frames committed | 27,786 |
| Off-screen-only frames skipped (0 layout, 0 redraw, 0 pixels, 0 `LayerCommit`) | 3,576 |
| Multi-commit bursts coalesced (1 to 500 commits merged into 1 `Take` / 1 apply) | 3,120 |
| Individual commits merged into bursts | 184,705 |
| Visible row edits verified against reference `BTreeMap` | 2,978 |
| Off-screen row edits | 3,576 |
| Inserts above scroll anchor verified (pinned visible keys & pixel offsets) | 2,426 |
| Scroll actions | 2,516 |
| Focused-row scroll-away & back round-trips | 2,499 |
| Stale-frame clicks remapped via 8-frame displayed-frame hit map | 1,954 |
| Pane resizes with `External3D` bounds & non-overlap verified | 1,429 |
| Slow (> 2 ms) bundle timeouts (input proceeded unblocked, bundle applied next frame) | 1,780 |
| IME preedit / commit / cancel sequences | 1,330 |
| AccessKit screen-reader toggles | 943 |

**Real bugs caught while running `ui-runs`:**
1. **Seed 7 (`off-screen edit caused work: layout=0, redraw=1, pixels=0`):** A pointer hover/click on a row checkbox dirtied Masonry (`host.needs_redraw() == true`) without marking that row's `list_dirty` rect, leaving `needs_redraw` pending into the following off-screen frame. Fixed `FrameDriver::on_pointer_event` to route pointer-induced redraws into `list_dirty` (or `dirty`).

### Planted mistakes (16/16 caught + unaltered control copy passed)

Each of the 16 planted mistakes from [ui_u1_plan.md section 10](ui_u1_plan.md#10-f--prove-that-it-holds) was applied to an isolated workspace copy with its own independent `CARGO_TARGET_DIR` (in `/tmp` `tmpfs`), alongside an unaltered control copy (`CONTROL: PASS`, 0 findings). All 16 were caught:

| # | Planted mistake | Caught by |
| ---: | --- | --- |
| 1 | Skip old-vs-new value equality check before Masonry mutators | `toolkit::bindings_respect_work_classes_value_diffing_when_and_unbound_columns` |
| 2 | Call `RenderRoot::redraw()` even when no visible widget dirtied | `toolkit::frame_driver_cancelling_changes_and_offscreen_edits_emit_no_frame` |
| 3 | Fail to coalesce burst commits before `on_frame` | `toolkit::frame_driver_500_commit_burst_coalesces_to_one_take_and_one_frame` |
| 4 | Apply two `LiveTable`s from different versions in the same frame | `toolkit::frame_driver_list_and_counter_agree_across_1000_random_mutations_and_reject_mismatched_version` |
| 5 | Ignore 2 ms bundle budget and block input waiting for slow bundle | `toolkit::frame_driver_2ms_budget_lets_input_proceed_and_applies_bundle_next_frame` |
| 6 | Resolve clicks against current positions instead of displayed `frame_no` | `toolkit::frame_driver_click_tagged_with_displayed_frame_hits_original_row_after_shift` |
| 7 | Materialize widgets for all rows instead of visible + overscan | `toolkit::frame_driver_cancelling_changes_and_offscreen_edits_emit_no_frame` |
| 8 | Recycle the focused row widget when scrolled out of view | `toolkit::keyed_list_pins_focused_row_across_5000_row_scroll_and_preserves_cursor` |
| 9 | Anchor scroll by absolute pixel offset instead of `(anchor_key, offset)` | `toolkit::keyed_list_10k_rows_offscreen_zero_work_recycling_and_anchor_stability` |
| 10 | Omit `Ime::Preedit("", None)` before `Ime::Commit` when composing | `ime::ime_cjk_preedit_update_commit_preserves_full_text_and_suppresses_preedit_changed` |
| 11 | Emit `TextAction::Changed` during active IME preedit | `ime::ime_cjk_preedit_update_commit_preserves_full_text_and_suppresses_preedit_changed` |
| 12 | Mutate `Checkbox.checked` directly in click handler | `toolkit::checkbox_click_emits_command_only_without_mutating_checked` |
| 13 | Re-run all row bindings instead of only those intersecting `changed_columns` | `toolkit::layer_commit_header_10k_list_external3d_dirty_row_resize_and_a11y` |
| 14 | Rasterize entire layer rect instead of single changed row dirty rect | `ime::dirty_rect_redraw_matches_full_redraw_pixel_for_pixel` |
| 15 | Build AccessKit `TreeUpdate` even when `access_tree_active == false` | `toolkit::layer_commit_header_10k_list_external3d_dirty_row_resize_and_a11y` |
| 16 | Set `use_system_fonts: true` in `RenderRootOptions` (even leaving `uses_system_fonts() == false`) | `sandbox` (`verify_no_system_font_fallback` panicked on leaked system glyphs) |

## G — Measurements (`frt-sim --example ui_times`)

Measured in release mode (`cargo run --locked --release -p frt-sim --example ui_times`) on an AMD Ryzen 7 1700X (16-vCPU VM, Linux `7.0.0-56-generic`, `vello_cpu 0.4.0` single-threaded with `.atlas_cache(true)`). Pane: 1920 × 1080 logical (36 px header + 29 visible rows × 36 px out of 10,000 rows; each row has a `Checkbox`, 3 `Label`s, and a conditional `Badge`, plus a companion `COUNT(*)` live table). Ranges below cover three back-to-back idle runs (one earlier loaded run with ~50% host CPU contention is noted separately).

### 1. End-to-end single-row edits (`FrameDriver::on_frame`, 1920 × 1080, 10,000 rows)

| Case | Median | p95 | p99 | CPU avg | Breakdown (median: apply / bindings / Masonry redraw / Vello raster+commit) | Gate (<= 2.0 ms p99) |
| --- | --- | --- | --- | --- | --- | --- |
| **1a. Checkbox toggle (`PaintOnly`, 0 layouts)** (`n=1,000`) | 0.53–0.62 ms | 0.85–1.04 ms | **1.06–1.26 ms** | 0.57–0.69 ms | 23–28 µs / 10–12 µs / 195–261 µs / 291–315 µs | **PASS** |
| **1b. Title text edit (`Layout`)** (`n=1,000`) | 0.67–0.95 ms | 1.06–1.44 ms | **1.25–1.74 ms** | 0.73–1.00 ms | 29–44 µs / 87–134 µs / 236–379 µs / 314–367 µs | **PASS** |
| **1c. Overdue badge toggle (`Structure`, `When`)** (`n=400`) | 0.62–0.97 ms | 1.02–1.45 ms | **1.11–1.70 ms** | 0.69–1.01 ms | 24–45 µs / 45–76 µs / 198–389 µs / 356–429 µs | **PASS** |
| **4K checkbox toggle (`3840 × 2160`, scale 2.0)** (`n=200`) | 1.28–1.41 ms | 1.61–1.91 ms | 1.83–2.03 ms | 1.32–1.43 ms | 45–51 µs / 19–20 µs / 410–450 µs / 793–868 µs | — |

- Every visible row edit emitted a `LayerCommit` with **only** the list layer (`changed.len() == 1`) and at most **72,960 dirty pixels** (`1920 × 38` px, 3.5% of a 1080p pane).
- Checkbox toggle ran **0 layout passes** across all 1,000 iterations.
- **Optimization found during Phase G:** Before enabling `.atlas_cache(true)` on `vello_cpu 0.4.0`'s `GlyphRunBuilder`, tightening `CullingSink`'s vertical glyph margin, and sizing the shared `RenderContext` to active dirty bounds instead of the 3-screen buffer height, 1-row `vello_raster+commit` took `1.01–1.03 ms` median (`on_frame` p99 `2.10–2.37 ms`). Those three fixes cut `vello_raster+commit` by **3.2×** (to `291–367 µs`) and brought 1080p `on_frame` p99 cleanly to `1.06–1.74 ms`.
- **Correction (2027-01-01).** These cases have nearly no new letters, so they hid the price of the atlas: a letter that is not in it makes `vello_cpu` process the whole page of 4096 × 4096 pixels. This also happens to letters that nobody needed for 64 frames, and 1 of 100 badge toggles had it. Now there are two more cases, and [a copy of `vello_cpu`](../third_party/vello_cpu/README.md) with pages of 512 × 512. Both were measured with a load of 8 to 10 from other programs, the small pages three times:

| Case (`n=520`) | Page of 4096: median / p99 / maximum | Pages of 512: median / p99 / maximum |
| --- | --- | --- |
| 1a. Checkbox toggle (`n=1,000`) | 0.88 / 1.34 / 4.86 ms | 0.53–0.83 / 0.72–0.99 / 0.79–2.01 ms |
| 1b. Title edit (`n=1,000`) | 1.10 / 1.55 / 4.07 ms | 0.59–0.95 / 0.72–1.12 / 0.95–1.54 ms |
| 1c. Badge toggle (`n=400`) | 0.62 / **11.4** / 12.0 ms | 0.53–0.97 / 0.71–1.41 / 0.77–2.30 ms |
| 1d. A title with a new letter in each frame | **11.3 / 13.6 / 20.0 ms** | 0.67–0.71 / 0.86–1.04 / 0.98–1.16 ms |
| 1e. One row for 130 frames, then another one | 1.03 / **11.0** / 11.3 ms | 0.54–0.56 / 0.76–1.32 / 0.83–2.35 ms |
| First frame (1080p) | 82–120 ms | 28–53 ms |
| Memory after all rows (`VmRSS`) | 134 MiB | 70–72 MiB |

### 2. Off-screen edits & 500-commit burst (1920 × 1080, 10,000 rows)

| Case | Median | p95 | p99 | CPU avg | Assertions verified |
| --- | --- | --- | --- | --- | --- |
| **2a. 1 off-screen row changes** (`n=500`) | 10.6–17.4 µs | 20.5–24.1 µs | 180–287 µs | 16.8–26.0 µs | 0 layout, 0 compose, 0 redraw, 0 pixels, 0 `LayerCommit` |
| **2b. 1,000 off-screen rows change** (`n=100`) | 1.06–1.22 ms | 1.16–1.51 ms | 1.20–1.53 ms | 1.07–1.26 ms | 0 layout, 0 compose, 0 redraw, 0 pixels, 0 `LayerCommit` |
| **3. 500-commit burst** (`n=50`) | 8.92–9.70 ms | 10.6–13.5 ms | 10.8–16.5 ms | 9.01–10.2 ms | 1 `Take`, 1 bundle apply, 1 frame commit (`apply` 6.67–7.48 ms across 500 uncompacted micro-batches in `CoalescingFrameSource`, `bindings` 0.14–0.15 ms, `masonry_redraw` 0.47–0.49 ms, `vello_raster+commit` 1.59–1.63 ms across 7 visible rows) |

### 3. Full-pane vs 1-row dirty-rect CPU rasterization (isolated `CpuLayerRenderer` vs `frt_ui.md` Appendix A)

| Case | Size | U1 measured median (Ryzen 7 1700X, `vello_cpu 0.4.0`) | U1 CPU avg | Spec Appendix A (i7-1165G7, `vello_cpu 0.5`) | Notes |
| --- | --- | --- | --- | --- | --- |
| CPU, full pane (`n=200`) | 1920 × 1080 | 5.35–5.44 ms | 5.48–5.54 ms | 2.3–2.4 ms | ~2.2× slower host CPU (2017 Zen 1, 128-bit double-pumped AVX2) vs Tiger Lake i7-1165G7 |
| CPU, one row (`n=1,000`) | 1920 × 36 | **0.23 ms** (232–233 µs) | 0.24–0.25 ms | 0.07–0.08 ms | **23× faster** than full pane; includes `CullingSink` traversal of all 59 rows in Masonry's `Scene` + `CommandBucketer` reset over the 1080p context |
| CPU, full pane (`n=200`) | 3840 × 2160 | 15.07–15.58 ms | 15.32–15.58 ms | 5.5–5.8 ms | Same ~2.6× host/version ratio |
| CPU, one row (`n=1,000`) | 3840 × 72 | **0.65–0.75 ms** | 0.68–0.80 ms | 0.17 ms | **20× faster** than full 4K pane |
| Initial cold 1080p `on_frame` (10k snapshot + atlas init) | 1920 × 1080 | 84.8–90.8 ms | 84.8–90.8 ms | — | ~65–67 ms is `vello_cpu 0.4.0` allocating/zeroing its 64 MiB `4096 × 4096` glyph atlas page on first draw |
| Initial cold 4K `on_frame` (10k snapshot + atlas init) | 3840 × 2160 | 136–146 ms | — | — | Same one-time atlas allocation + 8.29M pixel full draw |

*(Under transient host load ~8–11 in one run, isolated 1080p full-pane rose to 8.5–8.6 ms and 1-row to 0.42–0.46 ms; the numbers in the table reflect the quiet runs on the same VM.)*

### 4. Memory & widget slot pool (10,000-row `KeyedList`, 1920 × 1080)

| Metric | Measured | Spec expectation |
| --- | --- | --- |
| Chrome pixel buffer (`1920 × 36`) | **0.26 MiB** | — |
| Scrollable 3-screen list pixel buffer (`1920 × 3132`) | **22.94 MiB** | ~24 MiB (`frt_ui.md#52`) |
| Total persistent pixel buffers (1080p) | **23.20 MiB** | ~24 MiB |
| Total persistent pixel buffers (4K, `3840 × 2160`) | **92.81 MiB** | ~95 MiB (`frt_ui.md#52`) |
| Recycled widget slot pool (before -> after scrolling all 10,000 rows) | **59 -> 88 slots** | Bounded (~3 screens) |
| Process `VmRSS` / peak `VmHWM` (before -> after 10,000-row scroll) | 5.14 -> **145.5–146.1 MiB** | Includes 23.2 MiB pixel buffers + 10k Arrow rows + Masonry tree + `vello_cpu 0.4.0`'s hardcoded 64 MiB `4096 × 4096` glyph atlas & atlas `RenderContext` |

## Open items for U2 / later

- **Upgrade `vello_cpu` from `0.4.0` to `0.5.x` (and smaller glyph atlas pages):** Currently pinned by `masonry 0.5.0 -> imaging 0.0.2 -> imaging_vello_cpu 0.0.3 -> vello_cpu 0.4.0`. Once Masonry adopts `imaging 0.0.3` / `vello_cpu 0.5`, upgrading should shrink the one-time 64 MiB glyph atlas allocation (`DEFAULT_GLYPH_ATLAS_SIZE = 4096`) and cold-start draw time (~65 ms) as well as further reduce per-row rasterization time. *(Done for the atlas on 2027-01-01 with a changed copy, see section G.1.)*
- **Dirty-rect scene generation inside Masonry:** `masonry_core 0.5.0` still walks all unstashed children (including clipped overscan rows) and rebuilds a fresh `Scene` in `run_paint_pass()` (~200–350 µs at 1080p). If U2 needs even tighter 120 Hz headroom on low-power CPUs, painting only visible/dirty rows into the list layer (or upstreaming clip-culling in Masonry) would cut both `masonry_redraw` and `CullingSink` overhead roughly in half.
- **Scrollable 3-screen buffer refill protocol (U2):** U1 allocates the 3-screen `KeyedList` layer buffer (`22.94 MiB` at 1080p), rasterizes the visible viewport (`0..lh_visible`), and emits `ScrollRange`; U2's Wayland UI service will drive compositor-side scrolling within `scroll_range` and wake the app to populate newly exposed bands when the reserve runs short.
- **Staged edits and held rows (U3):** Deferred to U3 as planned (`frt_ui.md#44`, `#46`, `#8`).
