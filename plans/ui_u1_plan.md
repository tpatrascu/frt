# Implementation plan: user interface toolkit, first step

- **Specification:** [user interface](../specs/frt_ui.md), sections 3, 4.1 to 4.3, 4.5, 4.7, 5.1, 7 and step U1 of its [order of work](../specs/frt_ui.md#8-order-of-work). Part of step 3 of the [runtime design](../specs/frt_design_v1.md#13-order-of-work)
- **Depends on:** phase A of the [app library plan](app_a1_plan.md) (`LiveTable`, `Row`, `Bundle`, `ChangedRow`, `PreparedUpdate`). No dependency on Wayland, IPC or GPU
- **Base crates:** `masonry_core 0.5.0`, `masonry 0.5.0`, `imaging_vello_cpu 0.0.3` (`vello_cpu 0.4.0`), checked on Rust `1.100.1` and Ubuntu 26.04 ([section 2](#2-what-was-checked-beforehand))
- **Results:** record them in `ui_u1_results.md` in this directory
- **Decided:** D1 to D6 ([section 4](#4-decisions)), accepted on 2026-12-25
- **Waiting on you:** nothing

## 1. Goal

A library, `frt-ui`, that builds retained UI trees with column bindings, key-anchored virtualized lists, pull-on-frame bundle staging, dirty-rect CPU rasterization, and verified IME text input on top of Masonry Core — tested completely without a window and proven inside the minimal `bwrap` app sandbox.

**Done when**

- a commit that touches no visible row causes **0 layout passes, 0 widget paints, 0 rasterized pixels and 0 committed frames**,
- a list and its counter (two live queries in one group) **always agree** on every frame,
- **500 commits in a burst** cause **at most one update per frame**,
- composed text input (IME preedit, cancel, commit for CJK, accents and emoji, plus `ImeMoved` cursor geometry) works cleanly in headless tests,
- the rendered toolkit runs unchanged inside our minimal `bwrap` sandbox (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`, no GPU), and every planted mistake of [phase F](#10-f--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Headless Masonry host, in-memory fonts, `vello_cpu` dirty-rect drawing | Wayland UI service, windows, tabs, split views, subsurfaces | U2 |
| Retained element builders, column & frame-state bindings, `When` | Staged form edits, held rows under pointer, conflict UI, drafts | U3 |
| Virtualized `KeyedList` (recycling, pinned focus, key-anchored scroll) | Per-app locked GPU process, WebGPU scenes, pointer capture | U4 |
| `FrameDriver` (pull-on-frame, 1 version/frame, 2 ms budget, click-frame map) | Vello GPU rendering through U4, game loop, sound, gamepad | U5 |
| `LayerCommit` output (`Pixels`, `External3D` bounds, gated AccessKit) | Prompts, synchronization status bar, clipboard, drag & drop | U2, Broker B4 |
| IME preedit / cancel / commit tests and Masonry 0.5 workarounds | Live desktop Wayland input-method protocol plumbing | U2 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Headless Masonry host, in-memory fonts, `vello_cpu` dirty-rect rasterizer, IME wrapper | |
| **B** | Retained element builders, binding table (columns, frame state, `When`), value diffing | A, and [App A1](app_a1_plan.md) phase A |
| **C** | `KeyedList` widget: virtualization, row recycling, focused-row pinning, key-anchored scroll | A, B |
| **D** | `FrameDriver`: pull-on-frame coalescing, 1 version/frame, 2 ms budget, click-frame mapping | B, C |
| **E** | `LayerCommit` output (`Pixels`, scrollable list layer, `External3D` bounds, AccessKit gating) | A, C, D |
| **F** | Burst, invisible-row, IME, sandbox & random UI runs, planted mistakes | A to E |
| **G** | Measurements (1-row redraw, 10k-row update, burst coalescing, memory) and decision | F |

## 2. What was checked beforehand

I built and ran a headless spike with `masonry_core 0.5.0`, `masonry 0.5.0`, `imaging_vello_cpu 0.0.3` and `vello_cpu 0.4.0` on this computer (Rust `1.100.1`), both natively and inside `bwrap --unshare-all --unshare-user --disable-userns --cap-drop ALL --clearenv` with only `/usr/lib`, `/usr/lib64`, `/etc/ld.so.cache` and `/dev/null`.

| Fact | Consequence |
| --- | --- |
| **Zero window-system, GPU or async crates are pulled in:** no `wgpu`, `wayland`, `x11`, `winit` or `tokio` anywhere in `cargo tree` | Safe inside the untrusted app sandbox |
| **`fontique 0.12.0` fails to build without `libfontconfig-dev` unless `fontconfig-dlopen` is enabled.** With `fontique/fontconfig-dlopen` and `RenderRootOptions { use_system_fonts: false, .. }` plus an in-memory font blob, the spike compiled and rendered identically inside our minimal `bwrap` sandbox (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`) | Always enable `fontique/fontconfig-dlopen` and `use_system_fonts: false`, loading fonts solely from memory ([D1](#4-decisions)) |
| **`parley 0.12.0` defaults omit `complex-scripts`,** printing `ICU4X data error: No segmentation model for complex script: Chinese/Japanese` on CJK input. Enabling `parley/complex-scripts` eliminates it | Always enable `parley/complex-scripts` ([D1](#4-decisions)) |
| **`masonry_core 0.5.0` depends on `imaging 0.0.2`.** `imaging_vello_cpu 0.0.4` jumped to `imaging 0.0.3` + `vello_cpu 0.5.0`, whereas **`imaging_vello_cpu = "=0.0.3"` matches `imaging 0.0.2` and `vello_cpu 0.4.0`** | Pin `imaging_vello_cpu = "=0.0.3"` and `vello_cpu = "=0.4.0"` until Masonry moves to `imaging 0.0.3` ([D1](#4-decisions)) |
| **Found two real IME bugs in `masonry 0.5.0`'s `TextArea`:** (1) sending `Ime::Commit("日本 café 🎉")` while `Ime::Preedit("にほ", Some((0, 6)))` is active silently dropped the first 6 bytes (`" café 🎉"`), whereas sending `Ime::Preedit("", None)` immediately before `Ime::Commit` committed `"日本 café 🎉"` intact; (2) `Ime::Preedit` sets `edited = true` and emits `TextAction::Changed` with uncommitted preedit text despite its own comment saying not to | Wrap IME dispatch in `frt-ui`: always send `Ime::Preedit("", None)` before `Ime::Commit` when composing, and suppress `TextAction::Changed` during active composition ([D4](#4-decisions)) |
| **`masonry_core 0.5.0`'s `run_paint_pass` skips `Widget::paint()` on clean widgets via `scene_cache` and does not emit `RequestRedraw` on no-op frames,** **but** it does not yet compute invalidation rects (`// TODO - Handle invalidation regions`) and only emits one `VisualLayerKind::Scene` per subwindow (never emitting `VisualLayerKind::External` yet) | Track dirty widget rects, scrollable list layers and `External3D` bounds in `frt-ui` on top of Masonry so `vello_cpu` rasterizes only changed rows and U2 receives exact `LayerCommit`s ([D3](#4-decisions)) |
| **`masonry 0.5.0`'s `VirtualScroll` keys children by `usize` position and destroys/recreates them on scroll** | Write our own `KeyedList` widget on `masonry_core::core::Widget` with row-key identity, recycling, focused-row pinning and `(anchor_key, offset)` scroll anchoring ([D2](#4-decisions)) |
| **`masonry 0.5.0`'s `Checkbox` never mutates `checked` on click** (emits `CheckboxToggled(!self.checked)` only), **but `Checkbox::set_checked` calls `request_render()` unconditionally** even if the value is unchanged | Fits FRT's command-only handler rule natively; our binding table must compare old vs new values before invoking any Masonry mutator |

**Not checked:** multi-row layout and dirty-rect rasterization times for 29 visible rows in a 10,000-row `KeyedList` (measured in phase G).

## 3. Structure

```text
frt/crates/
  frt-ui/                      headless UI toolkit (depends on frt-app + masonry_core + masonry + vello_cpu)
    src/lib.rs                 Element builders (Row, Column, Label, Checkbox, Button, Badge, TextInput, When, List, External3D)
    src/host.rs                MasonryHost: RenderRoot wrapper, in-memory fonts, IME workaround, signal collector
    src/render.rs              DirtyRectTracker + VelloCpuRenderer clipped rasterization into RGBA8 layer buffers
    src/binding.rs             BindingTable: (LiveQueryId, RowKey, ColumnMask) -> property setter, frame state, value diffing
    src/list.rs                KeyedList widget on masonry_core::Widget (virtualization, recycling, pinned focus, key anchor)
    src/frame.rs               FrameDriver: pull-on-frame, 1 version/frame, 2 ms bundle budget, click-frame hit map
    src/layer.rs               LayerCommit, Layer (Pixels | Image | Color), scrollable 3-screen list layer, AccessKit gating
    tests/ime.rs               CJK preedit, cancel, commit, accents, emoji, selection replacement, ImeMoved geometry
    tests/toolkit.rs           invisible-row 0-work check, list+counter agreement, 500-commit burst, focus preservation
    tests/sandbox.rs           runs headless toolkit + vello_cpu inside minimal bwrap sandbox
  frt-sim/
    src/ui.rs                  random bundles, scrolls, clicks and bursts compared with a simple model (`--test ui-*`)
    examples/ui_times.rs       1-row redraw, full-pane redraw, 10k-row scroll/update and 500-commit burst benchmarks
```

**Frame pipeline inside `frt-ui`:**

```text
LiveGroup (Changed once, then silence)
   │
   ▼  Frame(frame_no, display_time)
FrameDriver
  1  Take(released) from FrameSource (2 ms budget; if late, skip data and still handle input)
  2  Apply merged Bundle at one Version to all LiveTables + LocalViewTables (or swap PreparedUpdate)
  3  BindingTable runs ONLY setters whose visible row key + ColumnMask changed, skipping equal values
  4  If nothing visible changed -> emit NO LayerCommit (0 layout, 0 paint, 0 pixels)
  5  Otherwise -> RenderRoot::redraw(), rasterize ONLY dirty rects via vello_cpu, emit LayerCommit
```

## 4. Decisions

D1 to D6 were accepted on 2026-12-25.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Pin `masonry_core 0.5.0`, `masonry 0.5.0`, `fontique/fontconfig-dlopen`, `parley/complex-scripts`, `imaging_vello_cpu = "=0.0.3"` and `vello_cpu = "=0.4.0"`** | Builds cleanly without `libfontconfig-dev`, runs inside our `bwrap` sandbox with zero font filesystem access, fixes ICU4X CJK segmentation, and keeps a single `imaging 0.0.2` graph with zero `wgpu`/Wayland deps | Build failure without `libfontconfig-dev`, broken CJK segmentation, or duplicated `imaging`/`vello_cpu` crates |
| **D2** | **Build `KeyedList` directly on `masonry_core::core::Widget` instead of using `masonry::widgets::VirtualScroll`** | `VirtualScroll` indexes by `usize` and destroys/recreates rows on scroll; FRT requires row-key identity, row-widget recycling, focused-row pinning and `(anchor_key, offset)` scroll anchoring | Focus/IME loss on scroll and viewport jumps on concurrent inserts |
| **D3** | **Track dirty widget rects, scrollable list layers and `External3D` bounds in `frt-ui` on top of Masonry's `VisualLayerPlan`** | Masonry 0.5's paint pass caches clean widget scenes but does not yet emit damage rects or `VisualLayerKind::External`. Tracking them in `frt-ui` enables 0.07 ms 1-row rasterization and clean U2 `LayerCommit`s without forking Masonry | Full-pane CPU redraws on every edit, or maintaining a Masonry fork |
| **D4** | **Work around Masonry 0.5's two `TextArea` IME bugs inside `frt-ui::host`** (inject `Preedit("", None)` before `Commit` when composing; suppress `TextAction::Changed` during preedit) | Prevents verified 6-byte CJK truncation on direct `Commit` and keeps uncommitted IME preedit out of staged edits/commands | Dropped CJK characters on commit and half-composed IME text firing app handlers |
| **D5** | **Wrap Masonry's built-in leaf widgets (`Label`, `Checkbox`, `Button`, `Badge`, `TextInput`, `Flex`) behind FRT's own element API** | Gets text shaping, focus, hit-testing and AccessKit immediately (`Checkbox` already follows FRT's command-only rule), while keeping FRT's API insulated if Masonry changes | Months rebuilding text editing, shaping, layout and accessibility from scratch |
| **D6** | **Drive U1 headlessly via a `FrameSource` trait (backed by `frt-app` `LiveTable`s + in-process store/simulator) with no window or IPC** | Matches U1's spec ("tested without a window") while matching the exact `Bundle` / `LayerCommit` / `InputEvent` shapes U2 will plug into | Block U1 on Wayland UI service U2 and Store S2 |

## 5. A — Headless Masonry host, in-memory fonts, `vello_cpu` dirty-rect drawing and IME

1. Create `crates/frt-ui` with the pinned crate set of [D1](#4-decisions) (and check `cargo tree` contains no `wgpu`, `wayland`, `x11`, `winit`, `tokio`, or `fdb`).
2. Write `host.rs` (`MasonryHost`):
   - Initializes `RenderRoot` with `use_system_fonts: false`, accepting one or more in-memory font `Blob<u8>`s (matching [frt_ui.md#7](../specs/frt_ui.md#7-everything-else-between-app-and-user): fonts arrive as read-only memory).
   - Collects `RenderRootSignal`s (`Action`, `RequestRedraw`, `StartIme`, `EndIme`, `ImeMoved`, `SetCursor`, `ClipboardStore`) into a typed per-frame queue.
   - Tracks `access_tree_active: bool` (off by default; toggled via `set_screen_reader_active`) so AccessKit trees are built only when needed.
   - **IME wrapper ([D4](#4-decisions)):** tracks `ime_composing: bool` per focused widget; before forwarding `Ime::Commit` while composing, injects `Ime::Preedit(String::new(), None)`; suppresses `TextAction::Changed` emitted during active preedit; forwards `StartIme`, `EndIme` and `ImeMoved(pos, size)`.
   - Exposes instrumentation counters (layout passes, paint calls, redraw calls, rasterized pixel area) for tests and benchmarks.
3. Write `render.rs`:
   - Wraps `VelloCpuRenderer` with persistent RGBA8 layer buffers.
   - Given a list of dirty widget rects (clipped to the layer bounds, merged when overlapping), clips the replay of `VisualLayerPlan` (or dedicated list layer `Scene`) to only the dirty region and copies only those damaged sub-rects, returning `changed_areas: Vec<Rect>`.
   - Full-layer rasterization runs only on first draw or resize.

**Exit check.** `tests/ime.rs` passes for CJK preedit -> update -> commit (`"日本 café 🎉"`), preedit -> cancel (`Preedit("", None)` and `Ime::Disabled`), inserting into middle of existing text, replacing a selection, dead-key accents, and verifying `StartIme`/`ImeMoved`/`EndIme` signals and zero `TextAction::Changed` fired during preedit. A dirty-rect draw of one changed label matches a full redraw pixel-for-pixel while touching only that label's pixels. `tests/sandbox.rs` runs `MasonryHost` + `VelloCpuRenderer` inside minimal `bwrap` with zero font files on disk.

## 6. B — Retained element tree and binding table

1. Write `binding.rs`:
   - Declarative element builders matching [section 3.1 of the spec](../specs/frt_ui.md#31-retained-tree-with-bindings): `Label`, `Checkbox`, `Button`, `Badge`, `TextInput`, `Row`, `Column`, `When`, `List`, `External3D`.
   - The screen description function runs **once** to construct the retained Masonry widget tree and populate a flat `BindingTable` (indexed by `LiveQueryId`, `RowKey`, `ColumnMask`, and `FrameStateId`).
   - Each binding records:
     - its source (`Column(col_bit)`, `FrameState(id)`, or pure derived function of columns/frame state),
     - its target `WidgetId` and setter,
     - its last applied value (for value diffing — skips calling Masonry mutators whenever `new == old`),
     - its work class (`PaintOnly`, `Layout`, or `Structure` for `When` show/hide!).
   - Handlers (e.g. `Checkbox::on_toggle`, `Button::on_click`) enqueue typed app commands into a `CommandOutbox` — they **never** mutate the bound widget property directly ([section 3.2](../specs/frt_ui.md#32-rules-for-elements)).
   - Frame-state bindings (`cx.state(Hover)`, etc.) update the same binding table without touching any `LiveTable`.
2. Verify `When::new(cond, || Badge::new("Overdue"))`: toggling the condition inserts/removes or stashes/unstashes only that child widget (marking `Structure`), leaving all sibling widgets untouched.

**Exit check.** Changing column `done` runs only the `Checkbox` binding (`PaintOnly`, 0 layouts); changing `title` runs only the `Label` binding (`Layout`); changing `due` without crossing `is_overdue` skips `When` completely (0 layout, 0 paint); changing an unbound column runs 0 bindings and emits 0 `RequestRedraw` signals. Clicking a `Checkbox` emits the command and leaves `Checkbox.checked` unchanged until the next bundle flips `done`.

## 7. C — `KeyedList` widget

1. Write `list.rs` implementing `KeyedList` directly on `masonry_core::core::Widget`:
   - **Data binding:** bound to a `LiveTable<R>` (by `LiveQueryId`) and a row-template closure built once per slot.
   - **Virtualization:** materializes row widgets only for the visible viewport plus overscan (configurable, default 1 screen above + 1 screen below, matching the 3-screen scrollable layer buffer of [section 5.2](../specs/frt_ui.md#52-who-puts-the-layers-together)). Rows outside that range have **no widgets** and cause **0 layout and 0 paint** when mutated!
   - **Row-widget recycling & focused-row pinning:**
     - Row widgets live in a flat pool (`Vec<RowSlot>`). When a row scrolls out of the materialized window, its widget moves to the free list and is rebound to an entering row (updating only properties whose values differ from what the recycled widget last showed!).
     - **Exception:** if a row contains the currently focused widget (e.g. an open `TextInput` with IME/cursor), it is **pinned** and never recycled while focused, keeping focus and cursor intact even when scrolled far away and back.
   - **Key-anchored scroll position:**
     - Stores `ScrollAnchor { key: Option<R::Key>, offset_px: f64 }` rather than an absolute pixel offset from row 0.
     - After applying a bundle to `LiveTable`, resolves `anchor.key` via `LiveTable::position_of(key)` to recompute pixel offset so rows inserted or deleted above the viewport never jump what the user is looking at! (If `anchor.key` itself was deleted, falls back cleanly to the nearest surviving neighbour key.)
   - **Dirty row propagation:** when `LiveTable::apply_bundle` reports `ChangedRow::Updated { key, columns }`:
     - If `key` is not in the materialized set -> do nothing (0 widget touches).
     - If `key` is materialized -> run only the row's bindings whose column mask intersects `columns`, and record that row's rect in `DirtyRectTracker`.
     - If `key` moved within the visible range or was inserted/removed inside it -> update slot order and mark only affected rows.

**Exit check.** With 10,000 rows in a `LiveTable` and 29 visible (overscan ~90 materialized): updating 1,000 off-screen rows triggers **0 widget edits, 0 layouts, 0 paints**; inserting 500 rows above the viewport keeps the exact same visible keys at the exact same pixel offsets; scrolling through all 10,000 rows reuses the same small pool of row widgets without unbounded widget allocation; a focused row scrolled 5,000 rows away and back retains its focus and cursor.

## 8. D — `FrameDriver`: pull-on-frame staging, single version and input mapping

1. Write `frame.rs` (`FrameDriver`):
   - **Pull-on-frame coalescing:**
     - Receives `notify_changed()` from `FrameSource` (sent once per silence window, matching `Viewer::Changed`), marks `pending_data = true` and requests a frame.
     - Does **not** touch `LiveTable`s or Masonry until `on_frame(frame_no, display_time)` runs.
     - On `on_frame`, pulls one merged `Bundle` via `FrameSource::take(released, deadline = 2 ms)` ([section 4.3](../specs/frt_ui.md#43-rules)):
       - If the bundle arrives within 2 ms: applies all parts together at the bundle's single `Version` across all `LiveTable`s and `LocalViewTable`s in the group (or installs a finished `PreparedUpdate` for >1,000-row changes), feeds released `BatchId`s back, and runs affected bindings.
       - If the 2 ms deadline expires before the bundle is ready: skips data for this frame so pending input/animations still commit on time, and applies the bundle at the next `on_frame`.
   - **One version per frame:** a `LiveTable` of tasks and a `LiveTable` (or `LocalViewTable`) of their `COUNT(*)` are always updated together from the same `Bundle.version` before any binding runs — they never disagree on any frame.
   - **Click-to-displayed-frame mapping ([section 4.3, rule 4](../specs/frt_ui.md#43-rules)):**
     - Retains a small ring buffer (last 8 frames) mapping `frame_no -> Vec<(RowKey, Rect)>` for interactive lists.
     - When `on_pointer_event(displayed_frame, event)` arrives, resolves row hit-testing against `displayed_frame`'s recorded row geometry (falling back to current geometry if older than 8 frames), so a click still targets the row the user actually saw even if a concurrent bundle shifted rows in between.
   - **No change, no frame:** if a bundle's changes cancel out or touch no visible element (and no input/animation dirtied anything), `on_frame` returns `None` (0 redraws, 0 `LayerCommit`s).

**Exit check.** Injecting 500 commits into a simulated `FrameSource` between two `on_frame` calls produces **exactly 1** `Take`, **1** bundle apply and **at most 1** frame commit. A task list and its count label always display matching totals on every single frame across 1,000 random mutations. A slow `FrameSource` (> 2 ms) lets input events proceed without blocking and delivers its bundle on the next frame. A click tagged with frame `N` hits the row that was at `(x, y)` in frame `N` even after frame `N + 1` moved that row.

## 9. E — `LayerCommit` output (`Pixels`, scrollable list layer, `External3D`, AccessKit)

1. Write `layer.rs` emitting the exact layer structures of [section 5.1 of the spec](../specs/frt_ui.md#51-what-an-app-hands-over):
   ```text
   LayerCommit { frame: u64, changed: Vec<Layer>, removed: Vec<LayerId>, a11y: Option<TreeUpdate> }
   Layer       { id, parent, order, position, clip, scroll_range, content }
   LayerContent = Pixels { size, rgba_buffer_id, changed_areas: Vec<Rect> }
                | Image  { external_id: u64 }
                | Color  { rgba: [u8; 4] }
   ```
2. **Layer extraction:**
   - Base chrome layer (`Pixels` with `changed_areas` from `DirtyRectTracker`).
   - Scrollable `KeyedList` layer (`Pixels`, up to 3 screens tall, exposing `scroll_range` so U2's compositor can scroll it without waking the app, and only updating `changed_areas` for changed rows).
   - `External3D` placeholder widget: participates in Masonry layout/sizing, paints nothing on CPU, and emits a `Layer { content: Image { external_id }, position, clip }` at its exact window-space rect from `WidgetState::window_transform`!
   - Masonry overlay subwindows (popups/tooltips) emit their own `Pixels` layers in painter order.
3. Only changed layers appear in `LayerCommit.changed`; unchanged frames emit no `LayerCommit` at all. `a11y` is `Some(TreeUpdate)` **only** when `access_tree_active == true`.

**Exit check.** A pane with header + 10,000-row `KeyedList` + `External3D` viewport emits all three layers with exact non-overlapping window coordinates; toggling one visible checkbox emits a `LayerCommit` containing **only** the list layer with a single row-sized `changed_area` rect; resizing updates `External3D`'s rect automatically; `a11y` is `None` until screen-reader mode is enabled, and then reflects every visible row's label and checkbox state.

## 10. F — Prove that it holds

1. **Random headless UI runs (`frt-sim --test ui-runs`).** 2,000 seeded runs driving a task list (up to 5,000 rows), a companion count label, an `External3D` pane, and a `TextInput` through random bursts (1 to 500 commits per frame), off-screen and on-screen edits, inserts above the scroll anchor, scrolls, focus changes, clicks tagged with slightly stale frame numbers, resizes, slow bundles (> 2 ms), and IME sequences. After every frame assert:
   - visible rows and their properties equal the reference `BTreeMap` at `Bundle.version`,
   - list count equals the count label on every frame,
   - off-screen-only frames produce `None` (0 layout, 0 paint, 0 `LayerCommit`),
   - scroll anchor stays pinned across inserts above,
   - focused row widget survives scrolling away and back.
2. **Sandbox test (`tests/sandbox.rs`).** Runs the full headless toolkit (`MasonryHost` + `KeyedList` + `vello_cpu` + IME) inside minimal `bwrap` (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`, no `/home`, no GPU).
3. **Planted mistakes.** Build each into an isolated copy with its own `CARGO_TARGET_DIR` (plus an unaltered control copy). Every one must fail the tests or random runs:

   | # | Mistake |
   | --- | --- |
   | 1 | Skip old-vs-new value equality check before calling Masonry widget mutators |
   | 2 | Call `RenderRoot::redraw()` even when no visible widget was dirtied |
   | 3 | Apply store changes immediately on arrival instead of pulling once at `on_frame` |
   | 4 | Apply two `LiveTable`s from different versions in the same frame |
   | 5 | Ignore the 2 ms bundle budget and block input waiting for a slow bundle |
   | 6 | Resolve clicks against current positions instead of the displayed `frame_no` map |
   | 7 | Materialize widgets for all rows instead of only visible rows + overscan |
   | 8 | Recycle the focused row widget when scrolled out of view |
   | 9 | Anchor scroll by absolute pixel offset instead of `(anchor_key, offset)` |
   | 10 | Omit `Ime::Preedit("", None)` before `Ime::Commit` when composing |
   | 11 | Emit `TextAction::Changed` to app handlers during active IME preedit |
   | 12 | Mutate `Checkbox.checked` directly in the click handler |
   | 13 | Re-run all bindings of a row instead of only those intersecting `changed_columns` |
   | 14 | Rasterize the entire layer rect instead of the single changed row's dirty rect |
   | 15 | Build the AccessKit `TreeUpdate` even when `access_tree_active == false` |
   | 16 | Set `use_system_fonts: true` (fails or probes host fonts inside `bwrap`) |

**Exit check.** All 2,000 `ui-runs`, `tests/ime.rs`, `tests/toolkit.rs` and `tests/sandbox.rs` pass. All 16 planted mistakes are caught, and the unaltered control copy has zero findings.

## 11. G — Measure and decide

On an idle computer (`cargo run --release -p frt-sim --example ui_times`), with a 1920 × 1080 pane showing a header and 29 visible rows out of 10,000 rows (matching [appendix A of the spec](../specs/frt_ui.md#appendix-a-measurements-and-tests)):

1. **One visible row changes** (checkbox toggle / title edit): total time from `on_frame` -> `LiveTable` apply -> bindings -> Masonry layout/paint -> `vello_cpu` dirty-rect rasterize -> `LayerCommit`. Separate binding/layout time from rasterization time.
2. **One off-screen row changes** (and 1,000 off-screen rows change): verify 0 layout, 0 paint, 0 draw, and measure index-only cost.
3. **500-commit burst** between two frames: verify 1 frame update and measure total frame time.
4. **Full-pane initial draw** (1920 × 1080 and 3840 × 2160) vs single-row dirty-rect draw, comparing directly with [appendix A of frt_ui.md](../specs/frt_ui.md#appendix-a-measurements-and-tests) (spec measured ~0.07 ms CPU for 1 row at 1080p, ~2.4 ms full screen).
5. **Memory:** resident memory of a 10,000-row `KeyedList` with 3-screen scrollable layer buffer (~24 MiB pixels at 1080p) and recycled widget pool.
6. Write `ui_u1_results.md`, and update [frt_ui.md](../specs/frt_ui.md) wherever Masonry 0.5 or timings differed.
7. **The design has to change before U2** if:
   - a single visible row edit (apply + bindings + layout + dirty-rect CPU draw) exceeds **2 ms p99** at 1080p (leaving plenty of margin inside an 8.3 ms 120 Hz frame),
   - an off-screen row edit causes any layout or drawing,
   - a 500-commit burst triggers more than one frame update, or
   - Masonry 0.5 exhibits a blocking layout, focus or IME bug that cannot be cleanly worked around in `frt-ui`.

## 12. Checks for every phase

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets -p frt-ui
cargo run --locked --release -p frt-sim -- --test ui-runs --runs 300   # from F
```

- Check `cargo tree -p frt-ui` never pulls in `wgpu`, `wayland-client`, `winit`, `tokio` or `fdb`.
- Copies with planted mistakes get their own `CARGO_TARGET_DIR`.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Masonry 0.5 is young and has subtle widget/IME bugs (two already found in section 2) | A, F (`tests/ime.rs`, `ui-runs`) | Keep all Masonry touchpoints behind `frt-ui`'s own `host.rs` / `binding.rs` wrappers so bugs are worked around in one place and Masonry can be upgraded or replaced cleanly |
| Masonry's `scene_cache` still replays the full `Scene` into `VelloCpuRenderer` even when only one row changed | A and G, 1-row draw benchmark | Clip `VelloCpuRenderer` to dirty rects, or paint only dirty row scenes into the list layer buffer |
| `KeyedList` widget recycling leaves stale focus, hover or accessibility state from the previous row | C and F, random scroll + focus runs | Pin focused rows (never recycle them) and reset transient widget state + update AccessKit nodes when rebinding a recycled slot |
| `vello_cpu 0.4.0` glyph cache behaviour differs from `0.5.0` measured in the spec | G, `ui_times` | Measure 1-row and full-screen CPU times explicitly in phase G; upgrade `imaging_vello_cpu` as soon as Masonry adopts `imaging 0.0.3` |
| `RenderRoot::redraw()` allocates a fresh `Scene` per frame even for small edits | G, allocations / frame time | Only call `redraw()` when `RequestRedraw` fired; measure allocation cost in phase G |
