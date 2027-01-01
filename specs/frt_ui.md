# FRT: user interface, V1

**Status:** U1 (headless retained toolkit on Masonry Core + Vello CPU) is implemented and verified ([results](../plans/ui_u1_results.md)); U2–U5 remain draft.
**Belongs to:** the [runtime design](frt_design_v1.md). This document replaces its former section on drawing and widgets.
**Based on:** fdb, read at commit `dc7b1a1` and compared with `7017bb2`, initial measurements on 2026-12-23, and U1 headless implementation measurements on 2026-12-26 ([appendix A](#appendix-a-measurements-and-tests)).
**Waiting on you:** nothing. Your decisions are in [section 9](#9-decided).

## 1. Summary

- **Windows** with tabs and split views, like a terminal. Each pane shows one app, with controls and 3D graphics mixed ([section 2.1](#21-windows-with-tabs-and-split-views)).
- **Toolkit.** Each app keeps a tree of UI elements. The code that describes a screen runs once. After that, changes from live queries set single properties of single elements. Nothing is described again and nothing is compared ([section 3](#3-the-toolkit)).
- **Staging.** Changes wait in the store, already merged, until the app is about to draw. It then takes all of them at once, so a window always shows one state of the database. Edits of the user are staged separately, on top of the data, until they are submitted ([section 4](#4-how-changes-are-staged)).
- **Drawing.** An app hands over **layers**: finished pictures and where they go. The GPU of the desktop puts them together. Scrolling and moving then need no drawing at all, which is where most of the gain is ([section 5](#5-layers)).
- **GPU for apps.** An app never opens the GPU. It sends WebGPU commands to a separate, locked-down **GPU process** that belongs to this app only. The picture becomes one more layer ([section 6](#6-secure-use-of-the-gpu)).

The same idea runs through all of it: keep the state, and pass on only what changed.

## 2. Who does what

```mermaid
flowchart LR
    S["Store<br/>commits, live queries"]
    subgraph app["Sandbox of one app"]
        A["App<br/>toolkit, element tree,<br/>draws with the CPU"]
    end
    G["GPU process of this app<br/>only with the right to 3D"]
    U["UI service<br/>windows, input, prompts,<br/>synchronization status"]
    D["Desktop compositor<br/>uses the GPU"]
    S -- "changes, read-only memory" --> A
    A -- "change batches" --> S
    A -- "layers" --> U
    U -- "input, frame times" --> A
    A -- "WebGPU commands" --> G
    G -- "finished images" --> U
    U -- "Wayland" --> D
```

| Process | Has the GPU? | Trusted? |
| --- | --- | --- |
| App | No | No |
| GPU process, one per app that may use 3D | Yes, and nothing else: no files, network, database, input or display | No. Assumed to be taken over at some point |
| UI service | No. It passes images on without looking into them | Yes |
| Desktop compositor (GNOME here) | Yes | Yes, it already sees everything |

The UI service has the display connection and all input, so it is the most valuable target. That is why it neither loads a graphics driver nor interprets drawing commands from apps.

### 2.1 Windows with tabs and split views

A window works like a modern terminal: it has tabs, and each tab can be split into **panes**. A pane shows one running app, with ordinary controls and 3D graphics mixed. Panes never overlap.

```text
+--[ Work ]--[ Model ]--[ + ]-------------------------------+
| Tasks       Project X, 5 members | Viewer      Project X  |
| [x] Prepare the report           |                        |
| [ ] Check the bridge model       |       (3D model)       |
|                                  |   [Rotate] [Measure]   |
|----------------------------------|                        |
| Costs                    private |                        |
| (chart)                          |                        |
+--------------- 3 changes only on this device -------------+
```

- **The row of tabs is the title bar of the window.** Its empty part moves the window, and the buttons to minimize, maximize and close are at its right end. GNOME draws no title bars for others, and a second row would only take space.
- **The UI service is the "terminal".** It draws tabs, borders, the title of each pane and the synchronization status, and it decides sizes. An app only knows the size of its own pane, not which other panes exist.
- **One pane has the focus** and gets the keyboard. The UI service marks it. Shortcuts for tabs and panes never reach an app, so no app can block or imitate them: everything with `Ctrl+Alt`, and `Ctrl+T`, `Ctrl+W` and `Ctrl+Tab`.
- **An app can ask for another pane**, for example for details. The user or the current layout decides where it goes. The same app can run in several panes.
- **There can be several windows,** from the first version on. A tab or pane can be dragged into another window or out into a new one, for example the 3D view to a second screen. The app keeps running and only gets a new size, scale and refresh rate.
  - All windows belong to the same UI service. There is one focus for all, and connected panes work across windows.
  - Each window has its own frame clock, since screens can differ. If an app has panes in two windows, both draw from the same `LiveTable`s, so they are at most one frame apart. Within a window, a frame still shows one version.
  - The desktop decides where a window appears. Under Wayland, a program cannot place its own windows, so the runtime remembers the content and size of a window, but not its position.
- **Hidden tabs cost almost nothing.** The app is frozen and its GPU process ends after a while. The last picture is kept, after five minutes only with half its width and height, so the pane is visible at once when the tab returns, and a moment later up to date.
- **Panes can work together** like programs connected by a pipe: a click in the task list selects the object in the 3D view. This uses the [channels between apps](frt_design_v1.md#54-messages-between-apps), and the user makes the connection.
- **The layout is stored by the broker**, next to the grants, at most once in a second. The UI service still needs no database. Windows come back when the user opens FRT, or when one of their apps starts. Apps that are not running say so in their pane, with a button that starts them.
- **Only the user closes a pane.** If an app ends, crashes or is stopped, its pane stays, says so, and offers to start it again.

Only visible panes draw, so usually two to six apps at a time. That also limits how many GPU processes are active.

## 3. The toolkit

### 3.1 Retained tree with bindings

"Retained" means that elements such as labels and lists live on between frames, together with what is expensive to rebuild: layout, shaped text, focus and cursor. The question is how they get updated:

| Way | Work for one changed cell | Verdict |
| --- | --- | --- |
| Describe the whole screen again and compare (React, virtual tree) | Proportional to the screen | The view change already says what changed. Computing it again wastes energy |
| Redraw everything per frame (immediate mode) | Proportional to the screen, at every frame | No |
| **Bind properties to columns** | Proportional to the change | Chosen |

```rust
fn task_list(cx: &Cx, list: ListId) -> impl Element {      // runs once
    List::new(cx.live(OpenTasks { list })).row(|row| (     // once per row template
        Checkbox::new(row.done()).on_toggle(CompleteTask(row.id())),
        Label::new(row.title()),
        When::new(row.due().map(is_overdue), || Badge::new("Overdue")),
    ))
}
```

`row.title()` does not return a text here but a **binding**: "column `title` of this row". From the template the toolkit builds a small table:

| Columns | Sets | Afterwards needs |
| --- | --- | --- |
| `done` | `Checkbox.checked` | Drawing |
| `title` | `Label.text` | Layout, drawing |
| `due` | Whether the badge exists | Structure, layout, drawing |

A changed row carries its old and new values, so the changed columns are known. The toolkit runs only the bindings that read them, and skips a property whose new value equals the old one.

A binding can read three sources: columns of a live query, **frame state** such as hover or drag position, and pure functions of these. Values that need many rows, such as a sum, belong in a view, where DBSP keeps them up to date.

### 3.2 Rules for elements

1. **An element does not own data.** It keeps the last value it drew and what it derived from it. A text field is the exception, because the user writes into it before the app knows. While they write, a text that they have written a moment ago does not replace the newer one. Any other text from the app does, and also the same one again, such as an empty one after Enter. A row that is used for other data starts with an empty field.
2. **Elements refer to rows by key**, never by position or pointer.
3. **Elements live in one array** and refer to each other by number. No reference counting, no cycles, and removing a subtree is cheap.
4. **Handlers send commands.** They never set the property they belong to. A checkbox changes when the row has changed.
5. **Each change is marked with the least work it needs:** structure, layout, drawing, or only moving a layer.

### 3.3 Lists

- **Only visible rows have elements**, plus a few above and below. Changes to other rows update the index of the `LiveTable` and draw nothing.
- **Row elements are reused** when rows scroll out, except the row with the focus.
- **The scroll position is a key and an offset**, not a number of pixels. Rows that a teammate inserts above do not move what the user is looking at.
- **The order comes from the index in the app**, not from SQL ([why](frt_design_v1.md#93-drawing-and-widgets)).

### 3.4 What to build it on

| Base | For | Against |
| --- | --- | --- |
| **[Masonry Core](https://docs.rs/masonry_core/latest/masonry_core/)** 0.5 (Apache-2.0) | Made as a base for other toolkits, without a window system inside. Takes input events and returns a **list of layers** and a tree for screen readers. Has a placeholder for content drawn elsewhere, as needed for 3D | Young, its interface still changes. Text input with composed characters (IME) needs a test first |
| [Slint](https://docs.rs/slint/latest/slint/) 1.19 | Mature, and its list model matches our changes | Its software renderer draws the window into one picture, so scrolling means drawing. Own language. Licence is GPL, commercial, or royalty-free with conditions |
| GPUI 0.3 (Apache-2.0) | Fast, proven in the Zed editor | Expects the GPU inside the app |
| Everything new | Full control | Text input, accessibility and layout alone take years |

**Decided: Masonry Core, plus our own bindings, lists and staging on top.** These three are what is new here, and they stay ours if the base has to be replaced. Drawing uses [Vello CPU](https://docs.rs/vello_cpu/latest/vello_cpu/), a renderer in Rust from the same project.

**Verified in U1 (`masonry_core 0.5.0`, `masonry 0.5.0`, `imaging 0.0.2`, `vello_cpu 0.4.0`):** Masonry Core runs headlessly inside a minimal `bwrap` sandbox with `use_system_fonts: false` and in-memory font blobs, with no dependency on `wgpu`, Wayland, X11, `winit`, `tokio`, or `fdb`. U1 uncovered and cleanly wrapped several Masonry 0.5 quirks inside `frt-ui`:
- `TextArea` had two IME bugs (`Ime::Commit` dropping leading bytes while composing, and `Ime::Preedit` emitting `TextAction::Changed`), both worked around in `MasonryHost::handle_text_event`.
- `VisualLayerPlan` outputs full scenes without dirty rects and `run_paint_pass` does not yet clip-cull off-screen children; `frt-ui` tracks dirty rects externally (`DirtyRectTracker`) and culls/clips `vello_cpu` via `RasterizerSettings::offset`, achieving pixel-for-pixel equality with full redraws.
- Stashing a widget clears Masonry focus, so `KeyedList` pins focused off-screen rows unstashed outside its viewport `clip_path` while stashing free-list recycled slots.
- `masonry 0.5.0` pins `imaging 0.0.2` (`vello_cpu 0.4.0`), where `GlyphRunBuilder::atlas_cache(true)` is opt-in. A new letter makes it read and write the whole page of its atlas, which has 4096 × 4096 pixels. That took 11 ms for each such frame, and 64 MiB per `Resources`. So FRT has [a copy with pages of 512 × 512](../third_party/vello_cpu/README.md), where it takes less than 1.4 ms; `LayerCompositor` shares one `Resources` across all layers. Upgrading to `vello_cpu 0.5` waits on Masonry adopting `imaging 0.0.3`.

This changes my earlier advice to start with Slint. The reasons are the layers and the placeholder for 3D.

## 4. How changes are staged

### 4.1 The stages

A change passes through six places. In the first two it can be merged with later changes. From the third on, it belongs to one frame.

| # | Stage | Where | Moves on when |
| --- | --- | --- | --- |
| 1 | **Collected** | Store. All changes since the last delivery, merged. Opposite changes cancel out | The app takes them |
| 2 | **Taken** | Shared memory, read-only for the app. One bundle for all its live queries | The indexes are updated |
| 3 | **Applied** | The `LiveTable`s have a new version. Result: a list of changed keys and columns | The bindings have run |
| 4 | **Marked** | Element tree. Properties are set, elements are marked for layout or drawing | Layout is done |
| 5 | **Drawn** | Unused picture buffers of the app. The changed parts only | The app commits the frame |
| 6 | **Shown** | UI service and desktop, all layers at once | The next frame replaces it. Buffers and old versions become free |

### 4.2 One frame

```mermaid
sequenceDiagram
    participant S as Store
    participant A as App
    participant U as UI service
    S->>A: Changed (once, then silence)
    A->>S: Take (batches no longer needed)
    A->>U: Request a frame
    S-->>A: Bundle for version 815
    Note over S: More commits, merged here for the next frame
    U->>A: Frame (number, time of display)
    A->>A: Apply, run bindings, layout, draw changed parts
    A->>U: Commit (layers, changed areas)
    U->>U: Check, pass on in one step
    U->>A: Shown (number)
    Note over A: Sleep
```

An app that has not just drawn gets its frame at once, and what it draws is in the next picture. Only one that has something on its way waits until the desktop takes that. So a change after a pause is not one refresh late.

**The app asks for the changes at once, and applies them at the start of the frame.** It sends `Take` as soon as it gets `Changed`, together with its request for a frame. So the UI thread does not wait for the store while it draws. It asks once per frame: a burst of 500 commits costs one bundle and one drawing for each frame, however many commits there are.

What is saved after the question is shown one frame later. The store tells of a change only once, and that may be before the frame. So the app asks again after each frame, and goes to sleep only if there is nothing more.

Live queries of one app on one database form a **group** that moves forward together. This changes the interface of the [runtime design](frt_design_v1.md#53-the-transport), which I have updated:

```text
interface LiveGroup {                         // one per app and database
  Add(query, params) -> LiveId
  Change(LiveId, params); Remove(LiveId)
  Take(released: [BatchId]) -> Bundle         // everything since the last Take, merged
  event Region(id, handle, size); event RegionGone(id)
  event Changed()
}
Bundle { version, parts: [LiveId, Snapshot | More | Delta | Ended(answer), BatchDesc], more }
```

### 4.3 Rules

1. **A frame shows one version.** If a list and its counter come from two queries, they never disagree on the screen. fdb supports this: every view change carries its commit number, and `view_applied_commit_ts` says how far a view has come. The store takes the lowest of these numbers in the group and delivers all views exactly up to it. Views with `REFRESH ASYNC` get a group of their own, because they would hold the others back. Two databases have no common version.
2. **Nothing changes during a frame.** Handlers read the version that is displayed.
3. **Input never waits for data.** If the bundle is not there about 2 ms after the frame began, the frame goes out without it, and the bundle is used in the next one.
4. **A click belongs to the frame that the user saw.** The UI service adds the number of the displayed frame to each event. If rows have moved since, the app finds the row by its old position.
5. **All layers of a commit appear together** or not at all.
6. **No change, no frame.** If the changes cancel out or affect no visible element, the app commits nothing.

### 4.4 When rows move under the pointer

In a shared app, a teammate can insert a row just as you click, and you hit the wrong one. So not every change may be shown at once:

| Change | Shown |
| --- | --- |
| Value in a visible row | At once |
| Row inserted, moved or removed outside the visible part | At once. Only the scroll bar changes |
| The same inside the visible part | At once, unless the user is busy with this list. Then it is **held** |
| The user's own change | Always at once |

"Busy" means that a button is pressed, the pointer moved over the list within the last half second, or a row has the focus. A held list stays in place and offers "3 new". Values keep updating. A row that somebody deleted stays visible in grey, without actions.

Held rows appear when the user clicks the note or leaves the list. Holding is on by default for lists from shared spaces, and an app can switch it off for a list, such as a live log.

Holding affects only which keys the list shows. The data behind it is always at the version of the frame.

### 4.5 Large changes

Updating the indexes for 1,000 changed rows takes about 1.5 ms in a list of 100,000 rows, and for 10,000 changed rows about 15 ms ([measurements](frt_app.md#42-applying-a-bundle)). So above about 1,000 changed rows, a second thread prepares the next version of the indexes while the current one stays on the screen, and the UI thread swaps them at the start of a frame. If more changes arrive meanwhile, they are merged in the store.

### 4.6 Edits by the user

Edits go the other way, and there are two kinds.

**Immediate edits**, such as ticking a checkbox, are sent as a change batch at once. Saving takes about 1.5 ms, so the result is normally there for the next frame. No guess about the result is needed.

**Staged edits** collect several inputs until the user confirms, as in a form or a text field. They are kept in a [staging area](frt_app.md#51-how-it-runs), lie on top of the data and never change the `LiveTable`:

```rust
struct StagedEdit {
    base:  Value,        // what the user saw when the edit began
    value: Value,        // what is displayed instead of the column
    state: EditState,    // Editing, Submitted(version), Conflict(theirs)
}
// key: (table, row key, column)      displayed = staged value, otherwise the column
```

| Event | What happens |
| --- | --- |
| Typing | Changes only `value`. Saved as a draft after a short pause, so a crash does not lose it |
| A teammate changes the same column | The edit stays. The field shows "Bob changed this to ..." and offers both values |
| A teammate changes another column | Shown normally. No conflict |
| Checking while typing | Pure functions at once. The store can test the whole batch without applying it (`check_zset` in fdb's [specification](../../fdb/specs/users_permissions.md)) |
| Confirm | One change batch with all staged columns, and `base` as precondition. State becomes `Submitted` |
| Saved | The edit is removed in the same frame that first shows this version or a later one, so the field never jumps back |
| Conflict | The edit stays, with the other value next to it |
| Cancel | The edit is dropped. The data was never touched |

If a [server holds the whole database](frt_design_v1.md#119-server-with-the-whole-database), saving takes a round trip through the network. The same mechanism covers this: the value stays `Submitted` and is marked as such until the server's answer arrives.

**Results that depend on staged edits**, such as the total of an order that is not saved yet, are not in any view. A [view in the app](frt_app.md#45-views-in-the-app) computes them from the data plus the staged edits.

### 4.7 Time and energy

From click to finished drawing, the measured parts add up to **about 2.2–2.5 ms**, or about 7 ms in slow cases: saving 1.5 ms (slow: 5.5 ms), messages about 0.15 ms, and the full client-side frame measured in U1 (`Take` + `LiveTable` apply + bindings + Masonry layout/paint + dirty-rect CPU draw + `LayerCommit`) taking **0.53–0.62 ms median (1.06–1.26 ms p99)** for a checkbox toggle or **0.67–0.95 ms median (1.25–1.74 ms p99)** for a title edit at 1080p on an AMD Ryzen 7 1700X VM (`vello_cpu 0.4.0`; isolated 1-row CPU draw was 0.07 ms on i7-1165G7 with `vello_cpu 0.5` and 0.23 ms on Ryzen 7 1700X with `vello_cpu 0.4.0`). Not included are the wait for the next frame to begin and the desktop compositor's own work. A frame lasts 16.7 ms at 60 Hz and 8.3 ms at 120 Hz.

| Situation | What wakes up |
| --- | --- |
| Nothing changes | Nothing |
| Changes to rows outside the visible part | The app, once per frame. It draws nothing |
| Window hidden or minimized | Nothing. The app is frozen and the store collects |
| Scrolling | The UI service. The app only when new rows are needed ([5.2](#52-who-puts-the-layers-together)) |
| Cursor blinking | The app twice per second, and not at all after some seconds without input |
| 3D view | The app at every frame while something moves, otherwise nothing |

## 5. Layers

### 5.1 What an app hands over

```text
Commit { frame, changed: [Layer], removed: [LayerId] }
Layer  { id, parent, order, position, clip, scroll, content }

scroll  = { length, offset, moved, row }          // only if the user may move its content

content = Pixels { buffer, size, changed areas }   // drawn by the app with the CPU
        | Image  { number }                        // from the app's GPU process
        | Color
```

A typical window has a handful: background, scrolling list, fixed header, popup, 3D view. The UI service keeps the layers, so a commit contains only those that changed.

**For drawing, this is all that the UI service has to check:** numbers, rectangles and buffer sizes. It parses no fonts, images, paths or shaders. The app does that in its own sandbox, and a mistake there harms only the app.

A later kind of content could be the window area of **another app**, embedded with a capability. The outer app would decide the position but could neither read the picture nor receive its input. A plugin could then have a visible part without a special mechanism.

### 5.2 Who puts the layers together

The desktop compositor already does this with the GPU. The UI service gives it each layer as a Wayland subsurface. I checked what GNOME 50 offers here:

| Needed for | Available |
| --- | --- |
| Moving and clipping layers, all in one step | Yes (`wl_subcompositor`, `wp_viewporter`) |
| Images from a GPU process without a copy, with proper waiting until they are finished | Yes (`zwp_linux_dmabuf_v1`, `wp_linux_drm_syncobj_manager_v1`) |
| Display times | Yes (`wp_presentation`) |
| Opacity of a whole layer | **No** (`wp_alpha_modifier_v1` is missing). A fading element must be drawn again |

**What GNOME needs besides** ([results](../plans/ui_u2_results.md#what-gnome-does)):

- **A layer that moves always reports one changed pixel.** Otherwise the desktop knows the new position but does not draw it.
- **Each window has one transparent pixel in front of everything.** All questions about frame times go through it, because GNOME never answers for a surface that is covered.
- **Buffers are only sealed against changing their size,** not against writing. The desktop maps every buffer for writing and refuses others. An app can therefore write into a picture that is being shown, which only spoils its own.

**Scrolling:** the app draws a list about three screens high and states how far it may be scrolled. The UI service moves it with the pointer, at the full rate of the display, even if the app is busy. The app only adds rows when the reserve gets short. This costs memory: 24 MiB for three screens at 1920 × 1080, 95 MiB at 3840 × 2160.

- **The list is one layer, and its rows lie in several buffers below it ("pages"),** each about half a screen high. The app draws only into rows that look different, and uses a page again elsewhere when it is no longer needed. Rows that are added above move the pages and draw nothing.
- **If the app is too slow,** grey lines take the place of missing rows. The list never waits and never jumps back.
- **Both sides may move the list at the same moment:** the user with the pointer, and the app because rows were added above. `Scrolled` therefore names the last frame that the UI service knew, and the app adds what it has moved since then. `Layer.scroll.moved` says the same in the other direction.

### 5.3 What drawing costs

A window with a task list of 29 rows, on a GeForce MX450 and one core of an i7-1165G7. The figures are **processor time per frame**, which I use as a rough stand-in for energy:

| | 1920 × 1080 | 3840 × 2160 |
| --- | --- | --- |
| Draw everything with the CPU | 2.4 to 2.8 ms, plus 1.6 ms to hand it to the GPU | 6 ms, plus 6 ms |
| Draw everything with the GPU | 0.8 to 1.0 ms | 0.9 to 1.7 ms |
| Draw **one changed row** with the CPU | 0.07 ms, plus 0.08 ms | 0.17 ms, plus transfer |
| **Move a finished layer** with the GPU | 0.03 ms | 0.04 to 0.11 ms |

- **Forms and lists do not need GPU drawing.** One changed row is cheap either way.
- **Layers bring the largest gain.** Moving one costs about a hundredth of drawing its content with the CPU.
- **Large areas that change constantly do need the GPU:** maps, charts, zooming, above all in 4K. Drawing and transferring a full 4K window with the CPU took about 13 ms, too long for 120 Hz.

### 5.4 Acceleration in two steps

| Step | What draws | New risk | Cost |
| --- | --- | --- | --- |
| **A. Layers** (first version) | The app with the CPU. The desktop moves and combines layers with the GPU | None. No app reaches the GPU | None |
| **B. GPU process of the app** | The app sends WebGPU commands, as for 3D. [Vello GPU](https://docs.rs/vello_gpu/latest/vello_gpu/) can draw the UI that way, since it is built on WebGPU | [Section 6](#6-secure-use-of-the-gpu) | About 15 MiB of video memory and 30 MiB of memory per app, plus what the app itself stores there |

**An app with the right to 3D gets B for its whole pane**, since its GPU process is running anyway. UI and 3D can then also be mixed within one picture, for example a panel that belongs to an object in the scene. Apps without that right stay with A.

An app does not notice which step is active, because the toolkit chooses the kind of layer.

I dropped the idea of a third step, a shared process that draws for all apps from a list of drawing commands. It was meant to save memory, and there is almost nothing to save ([6.4](#64-one-gpu-process-for-all-apps)).

## 6. Secure use of the GPU

### 6.1 What can go wrong

| Risk | Example |
| --- | --- |
| **Bugs in the kernel driver.** Any program that may open the GPU can reach them | [CVE-2026-46215](https://access.redhat.com/security/cve/CVE-2026-46215): according to [reports](https://cybersecuritynews.com/linux-kernel-bug-passwordless-root/), every program with access to the GPU's render node could become root, on kernels from 6.18 on, until the fixes in 6.18.32 and 7.0.9. The kernel here (7.0.14) has the fix |
| **Bugs in the graphics driver and its shader compiler.** Large libraries that process whatever the app sends | Chrome's security team names them as [a large attack surface](https://chromium.googlesource.com/chromium/src/+/main/docs/security/research/graphics/webgpu_technical_report.md) of WebGPU, while it found no simple holes in the checks before them |
| **Freezing.** A shader that runs for a long time can block the GPU for everybody, including the desktop | A [WebGPU page that froze Macs](https://hothardware.com/news/deathray-browser-attack-proves-mac-gpu-drivers-are-still-vulnerable) |
| **Leftover data** of other programs in GPU memory | [LeftoverLocals](https://blog.trailofbits.com/2024/01/16/leftoverlocals-listening-to-llm-responses-through-leaked-gpu-local-memory/) |
| **Measuring** what others display, through timing | [GPU.zip](https://www.hertzbleed.com/gpu.zip/) |

**On this machine** the NVIDIA device files can be opened by every user (`/dev/nvidia0` and others have mode `0666`). The sandbox must therefore give each app its own, almost empty `/dev`. Relying on file permissions is not enough.

### 6.2 Options for 3D

| | Option | Own shaders | Speed | Main weakness | Verdict |
| --- | --- | --- | --- | --- | --- |
| 1 | **Drawing in software** inside the app | Yes | Low | Uses much energy | Fallback if there is no usable GPU |
| 2 | **Fixed 3D scenes.** The app sends models, materials and lights. The runtime draws them with its own shaders | No | High | A 3D engine to build and maintain | Later, perhaps as a library |
| 3 | **WebGPU through a GPU process per app** | Yes, in WGSL | High, plus some checking | Driver bugs, but only from within an empty sandbox | **Decided** |
| 4 | **Direct access to the GPU** from the app's sandbox | Yes, everything | Highest | A driver bug leads from the app straight into the kernel | No |
| 5 | **Small virtual machine per app** with a virtual GPU ([Venus](https://docs.mesa3d.org/drivers/venus.html) and others) | Yes, full Vulkan | High | Protects the kernel from ordinary calls, but the commands still run in a driver on the host. Memory, slower start, support depends on the driver | No. Only existing Vulkan programs would need it |
| 6 | **Own GPU or hardware partition** per app | Yes | High | Hardly any PC has the hardware | No |

Option 3 is what browsers do, for the same reason: they run hostile programs. WebGPU was designed for it. Every command can be checked, shaders arrive in a language with defined behaviour, and memory is cleared before use.

### 6.3 The GPU process

```mermaid
flowchart LR
    A["App<br/>ordinary wgpu code"]
    subgraph gpu["GPU process, one per app"]
        C["Copy and check<br/>(wgpu)"] --> T["Translate shaders<br/>(naga)"] --> V["Driver<br/>(closed or C code)"]
    end
    A -- "commands and data<br/>in shared memory" --> C
    V -- "image handle" --> U["UI service"]
```

**For the developer** this is the usual `wgpu` library. It has a feature called [`custom`](https://docs.rs/crate/wgpu/31.0.1/features) that lets the calls go to a foreign implementation, here one that writes them into our channel. Engines built on `wgpu` could then run with few changes. I have not tried this.

**What the GPU process does with a command**

1. **Copy first, then check.** The app could still change shared memory during the check.
2. **Use only the checked interface of `wgpu`.** Shortcuts around it are exactly where Firefox had holes: a [size calculation that overflowed](https://bugzilla.mozilla.org/show_bug.cgi?id=2015959) and a [special path for shared images that skipped a check](https://bugzilla.mozilla.org/show_bug.cgi?id=2055704). So it is compiled with overflow checks, and an internal error ends this process only.
3. **Accept shaders only in WGSL**, with `wgpu`'s [runtime checks](https://docs.rs/wgpu/latest/wgpu/struct.ShaderRuntimeChecks.html) for memory bounds, loops and divisions switched on.
4. **Offer the same standard limits everywhere**, no exact timers and no name of the graphics card.
5. **Keep the images.** The GPU process allocates them and gives the handle to the UI service. The app only gets a number.

**Locked after the start.** Graphics drivers look for many files when they start, over a thousand in my test. Afterwards they need none. The process therefore starts with a prepared set of files, draws one test picture, and then gives up opening files, sockets and programs for good, before it receives the first command of the app. I tested this with the NVIDIA driver: it went on drawing and also compiled a new shader. In 50 frames it did not even call the kernel driver, so later the remaining driver calls can be limited too.

**Limits**

| Resource | Limit | How |
| --- | --- | --- |
| Memory of the GPU | Fixed amount per app | Counted in the GPU process. Linux has a limit per process group (`dmem`), but on this machine it lists neither of the two GPUs |
| Time | A job over one second ends the process. After three times the app loses the GPU until the user allows it again | Watchdog in the UI service |
| Priority | Lower than the desktop | Vulkan's global priority. The driver here offers it, its effect is untested |
| Frames | Two at a time, only while visible | The UI service requests each frame |
| Number of processes | Started on first use, ended when the app is hidden for some time | Starting one and drawing a first picture took 0.15 to 0.4 s |

If the process ends, the app gets "device lost", as WebGPU specifies, and can start again. The rest of its window keeps working.

### 6.4 One GPU process for all apps?

**Decided: each app has its own.** Sharing one would be possible. Browsers usually share one process between all websites, and the GPU process described here could serve several apps without a change to the protocol. I measured four apps, each with a small picture:

| | One shared process | Four processes |
| --- | --- | --- |
| Video memory, all together | 59 MiB | 60 MiB |
| Memory, all together | 82 MiB | 122 MiB |
| Start of one more app | 0.08 s | 0.15 to 0.4 s |
| A driver bug gives an attacker | The pictures and 3D data of **all** apps, and the power to change them | Only what the attacking app sent itself |
| A crash or a stopped endless job hits | All apps | One app |
| A frozen GPU hits | Everybody | Everybody |

Sharing would save 10 to 20 MiB of memory per app and at most about 0.3 s at the start. For that, it gives up the separation between apps that may be hostile. The start can be hidden by keeping one prepared process in reserve.

`wgpu` must be told to save memory (`MemoryHints::MemoryUsage`). By default it reserves large blocks, and each app then takes about 195 MiB of video memory, in both arrangements.

**Grouping remains a setting, not a design decision.** Apps that belong together, such as an app and its plugins, could share a process if the user agrees. Which apps share is decided by the broker, never by an app.

### 6.5 What remains

- **A hostile shader can probably still freeze the desktop for a moment,** until the watchdog or the kernel reacts. The kernel can only interrupt GPU jobs at certain points, and that depends on the hardware. I did not test this, because it would have hit your running desktop.
- **A driver bug can give an attacker control of the GPU process.** There they find no files, no network and no other app, only the data that this app sent anyway. From there they could look for a second bug, in the kernel driver.
- **Timing** can reveal how busy the GPU is, and maybe more.

So 3D graphics is a capability of its own, **off by default** and shown to the user. Most apps never need it. If a computer holds data that needs stronger protection, the right to 3D can be switched off for all apps.

### 6.6 3D and live data

A 3D view can be bound like a list. Each object is a row, with a key, a position and a model:

- A bundle changes the entries of the changed keys in the GPU's object buffer. Everything else stays there.
- Meshes and textures are written once and referred to by number.
- **Models of many GB are loaded in parts** ([store](frt_store.md#9-large-objects)):
  1. When the camera has moved, a query on the table of parts gives those in view, with the detail level that fits their distance.
  2. Parts that are missing are read and prepared on other threads, coarse ones first, and handed to the GPU process with a limit per frame. The picture gets sharper without stopping.
  3. Parts that were not visible for the longest time are removed when the app reaches its limit of video memory.

  The library does this for any table with a box, a level and a part. What a part contains and how it is drawn is code of the app.
- If neither data nor camera changes, no frame is drawn.

The 3D image and the rest of the window belong to the same commit. If the image is not ready in time, the desktop shows the previous one, and the UI does not wait. An app can request the opposite for a frame if text and image must match.

### 6.7 Models, data and games

| | Models and data | Games |
| --- | --- | --- |
| Draws | Only when data, camera or size change | Constantly while visible |
| State | In tables, through live queries | In the app's memory. Results and saved games go to fdb |
| Is WebGPU enough? | Yes | For many, but not for the newest effects, and shaders cannot be adjusted to one graphics card |
| Extra cost of the separate process | Hardly matters | Every command is checked and passed on. How much this costs has to be measured |
| Existing programs | Those built on `wgpu`, with small changes | The same. Games that use Vulkan, OpenGL or Steam do not run |

So viewers and charts decide the design, and games use the same path. Compatibility with existing games and programs is not a goal.

## 7. Everything else between app and user

| What | How | Why |
| --- | --- | --- |
| **Keyboard and pointer** | Only while the pane is focused or the pointer is over it | No app can listen in on others |
| **Capturing the pointer**, for games and for turning models | Only after a click into the pane. A fixed key always releases it. GNOME offers what is needed (`zwp_pointer_constraints_v1`, `zwp_relative_pointer_manager_v1`) | An app must not trap the user |
| **Gamepads, sound** | A capability each, only while the pane is visible | The same as for other devices |
| **Text input** | The UI service talks to the desktop's input method. The app gets composed and finished text | Needed for many languages, accents and emoji |
| **Screen readers** | The app sends a tree of names and roles ([AccessKit](https://github.com/AccessKit/accesskit)), only while a screen reader is active. The UI service publishes it | Apps have no access to the desktop's message bus |
| **Clipboard, drag and drop** | Reading only after paste or drop. Copying only in the 5 seconds after an input, and dragging only while the button is down in the pane. Dropped files go to the broker, as if they had been picked | Clipboard often contains secrets. An app must not replace what the user has copied |
| **Popups and menus** | The UI service places them, attached to their window, and closes them when the focus leaves. They open only in the 5 seconds after an input, are never larger than their pane, and have a frame that the UI service draws. A line "Paste" is one of ours | An app must not cover other windows, or draw something that looks like one |
| **Mouse pointer** | Chosen from a list of standard shapes | A fake pointer image could mislead clicks |
| **Fonts** | Read-only memory from the UI service. The app can bring its own, which only it reads | No access to files |
| **Fullscreen** | The user chooses it for any pane, in its title. An app that asks for it needs its own right. For 3 s, and whenever the pointer is at the upper edge, the UI service shows the name of the app and the way back | An app could imitate the desktop |
| **Spaces, people and computers** | On pages of the UI service: the status of each space, inviting, joining, names, pairing and the network. The title of a pane has a short form of the status, and a click on it opens the page. Refused changes and a stopped space stay there until the user has read them. A name that people have chosen themselves is in “ ” until the user confirms it | The broker does what the user presses, and no app hears of it |
| **Prompts, synchronization status** | Drawn by the UI service, outside the area of the app. A prompt hangs from the title bar, over the titles of all panes, and everything around it is dark. No app gets any input in this window meanwhile | An app could fake them otherwise |

## 8. Order of work

U1 to U4 are step 3 of the [runtime design](frt_design_v1.md#13-order-of-work), because the first app combines a table with a 3D view. U4 depends only on U2, so it can be built next to U3. U5 can follow at any time after step 4.

| Step | Content | Done when |
| --- | --- | --- |
| **U1** | Bindings, lists and bundles on Masonry Core, tested without a window. A short test of text input with an input method | **Done** ([results](../plans/ui_u1_results.md)). Off-screen commits cause 0 layout and 0 drawing; list and counter always agree across 2,000 random runs; 500-commit bursts cause 1 update; 1-row 1080p edits complete in <= 1.74 ms p99; 16/16 planted mistakes caught and minimal `bwrap` sandbox verified |
| **U2** | UI service with several windows, tabs, split views, layers, scrolling, popups and status | 10,000 rows scroll at the display's full rate while the app is busy. An unchanged window wakes nobody |
| **U3** | Staged edits, held rows, drafts | Two users edit the same form, and neither loses an input or clicks a wrong row |
| **U4** | GPU process per app, locked, with limits. Loading in parts. Capturing the pointer | Sample scenes run. A model larger than the video memory can be viewed without stopping. A test program with random commands ends at most its own GPU process. A shader that never ends does not stop the desktop for more than a few seconds |
| **U5** | The toolkit draws through U4 in apps with the right to 3D. Then a small game, with sound and gamepad | Energy and memory are compared with step A. The game holds the full rate of the display, and its delay from input to picture is measured |

The greatest uncertainty in U1 is Masonry's maturity, and in U4 the behaviour of the drivers. The freezing test in U4 should run on a second computer.

## 9. Decided

- 3D is mainly for models and data, but also for games.
- Each app has its own GPU process ([6.4](#64-one-gpu-process-for-all-apps)).
- The toolkit builds on Masonry Core.
- Several windows are possible from the first version on.
- Shared lists hold back moving rows while the user works in them.
- NVIDIA's driver comes first. AMD and Intel follow before others use the runtime, each tested on a computer of its own.
- Apps use WebGPU, through the `wgpu` library. Existing programs with Vulkan or OpenGL do not have to run.

## Appendix A: measurements and tests

Made on 2026-12-23 on an i7-1165G7 with a GeForce MX450 (2 GiB, driver 580.196.07), kernel 7.0, GNOME Shell 50.1. The computer is a virtual machine that has the graphics card to itself, and other programs were running. Drawing used Vello CPU 0.5 and Vello GPU 0.5 with `wgpu` 30, release build.

**Drawing.** A window with a heading and 29 rows, each with a checkbox, three texts and a coloured badge. 200 frames per run, or 1,000 for one row and 400 for a moved layer. Glyph cache switched on, one thread. "GPU" includes waiting until the GPU has finished. Ranges cover four runs:

| Case | Size | Time per frame, median | Processor time |
| --- | --- | --- | --- |
| CPU, everything | 1920 × 1080 | 2.3 to 2.4 ms | 2.4 to 2.8 ms |
| CPU, everything (three runs) | 3840 × 2160 | 5.5 to 5.8 ms | 5.9 to 6.1 ms |
| CPU, one row | 1920 × 36 | 0.07 to 0.08 ms | 0.07 to 0.08 ms |
| CPU, one row (three runs) | 3840 × 72 | 0.17 ms | 0.17 to 0.18 ms |
| GPU, everything | 1920 × 1080 | 1.1 to 1.2 ms | 0.8 to 1.0 ms |
| GPU, everything | 3840 × 2160 | 1.6 to 2.5 ms | 0.9 to 1.7 ms |
| GPU, move a finished layer | 1920 × 1080 | 0.24 to 0.27 ms | 0.03 to 0.04 ms |
| GPU, move a finished layer | 3840 × 2160 | 0.70 to 0.75 ms | 0.04 to 0.11 ms |

Without the glyph cache, a single run gave 3.8 ms for the CPU and 3.2 ms for the GPU at 1920 × 1080. Vello's authors still call the cache experimental.

**Handing pixels to the GPU** with `wgpu`, single run of 100: 0.11 ms for one row of 1920 × 36, 2.0 ms for 1920 × 1080 and 7.5 ms for 3840 × 2160 (processor time 0.08, 1.6 and 6.2 ms). The desktop may do this differently.

**Memory of GPU processes.** Each "app" opens its own `wgpu` device and draws one picture of 1280 × 800. Single run, sums over all processes:

| Arrangement | Setting of `wgpu` | Video memory | Private memory | Start |
| --- | --- | --- | --- | --- |
| 1 process, 1 app | Save memory | 15 MiB | 49 MiB | 0.14 s |
| 1 process, 4 apps | Save memory | 59 MiB | 82 MiB | 0.08 s for each app |
| 4 processes, 1 app each | Save memory | 60 MiB | 122 MiB | 0.4 s for all, started together |
| 1 process, 1 app | Default | 195 MiB | 75 MiB | 0.24 s |
| 1 process, 4 apps | Default | 715 MiB | 146 MiB | 0.10 to 0.15 s for each app |
| 4 processes, 1 app each | Default | 716 MiB | 226 MiB | 0.45 s for all, started together |

An earlier version of this document gave 196 MiB per process as a fixed cost. That was the default setting. Whether saving memory slows down drawing is not measured. With Vello GPU and the default setting, a process had up to 97 MiB of private memory after its first frame.

**Locked GPU process.** After six frames, a system-call filter for all threads refused opening files, sockets, new threads and programs. Another 50 frames and a new shader worked. A recording of a separate run without the filter showed 1,383 attempts to open files before that point and none after it, and no calls to the kernel driver during the 50 frames or while compiling the shader. The filter blocked chosen calls. The real one must allow only chosen calls.

**Limits for GPU memory.** The kernel has the `dmem` controller, but `/sys/fs/cgroup/dmem.capacity` is empty, so no driver here takes part.

**fdb.** Read in the code and documentation at `dc7b1a1`: view changes carry their commit number, and synchronous views are published in commit order. The changes up to `7017bb2` leave this as it is. They only add that a view ends when its creator loses a right. Since `867cf71`, fdb also [gives up a view](frt_store.md#8-limits-per-app) that fails or needs too much time or memory. I read that in its documentation only. I did not test bundles over several views. The times for saving and messages come from the [runtime design](frt_design_v1.md#appendix-a-measurements-and-tests).

**U1 headless toolkit measurements (`frt-sim --example ui_times`, 2026-12-26).** Measured on an AMD Ryzen 7 1700X (16-vCPU VM, kernel 7.0.0-56-generic) with `masonry_core 0.5.0` and `vello_cpu 0.4.0` (single-threaded, `.atlas_cache(true)`), release build, 1920 × 1080 pane with 36 px header + 29 visible rows out of 10,000 rows (each row: checkbox, three labels, conditional badge; ranges cover three idle runs):

| Case | Size | Median | p99 | Notes |
| --- | --- | --- | --- | --- |
| End-to-end 1-row checkbox toggle (`PaintOnly`, 0 layouts) | 1920 × 1080 (dirty 1920 × 38) | 0.53–0.62 ms | 1.06–1.26 ms | `apply` 23–28 µs, `bindings` 10–12 µs, Masonry redraw 195–261 µs, Vello dirty-rect draw + `LayerCommit` 291–315 µs |
| End-to-end 1-row title edit (`Layout`) | 1920 × 1080 (dirty 1920 × 38) | 0.67–0.95 ms | 1.25–1.74 ms | `apply` 29–44 µs, `bindings` 87–134 µs, Masonry redraw 236–379 µs, Vello dirty-rect draw + `LayerCommit` 314–367 µs |
| End-to-end 1-row badge toggle (`Structure`) | 1920 × 1080 (dirty 1920 × 38) | 0.62–0.97 ms | 1.11–1.70 ms | Mounts/unmounts `WhenSlot` badge |
| End-to-end 1-row title edit with a letter that is new, or not needed for a while (2027-01-01, small atlas pages) | 1920 × 1080 (dirty 1920 × 39) | 0.54–0.71 ms | 0.76–1.32 ms | The maximum of 3,120 frames was 2.35 ms, with other work on the computer. With the original page of 4096 × 4096, the median was 11.3 ms and the maximum 20 ms |
| 1 off-screen row / 1,000 off-screen rows | 10,000-row list | 11–17 µs / 1.06–1.22 ms | 0.18–0.29 ms / 1.20–1.53 ms | 0 layout, 0 paint, 0 draw, 0 `LayerCommit` |
| Isolated `vello_cpu 0.4.0` full pane / 1 row | 1920 × 1080 / 1920 × 36 | 5.35–5.44 ms / 0.23 ms | 6.23–7.55 ms / 0.28–0.54 ms | ~2.2× slower single-core Zen 1 vs Tiger Lake i7-1165G7; 1-row is 23× faster than full pane |
| Isolated `vello_cpu 0.4.0` full pane / 1 row (4K) | 3840 × 2160 / 3840 × 72 | 15.07–15.58 ms / 0.65–0.75 ms | 17.61–18.28 ms / 1.31–1.39 ms | Full 4K `on_frame` checkbox toggle: 1.28–1.41 ms median |
| Memory (10,000 rows, 1080p) | 3-screen list + chrome | 23.20 MiB pixel buffers | 145.5–146.1 MiB `VmRSS` | 88 recycled widget slots after scrolling all 10,000 rows; `VmRSS` then included a page of 64 MiB for letters. With the small pages and lists in pages it is 70–72 MiB (92.81 MiB pixel buffers at 4K) |

**Not measured:** power use, the extra cost of sending WebGPU commands to another process, the work of the desktop compositor, AMD and Intel graphics, a sandboxed GPU process with a complete filter, and what a shader that never ends does to the desktop.

## Appendix B: sources

- Toolkits: [Masonry Core `RenderRoot`](https://docs.rs/masonry_core/latest/masonry_core/app/struct.RenderRoot.html) and [`VisualLayerKind`](https://docs.rs/masonry_core/latest/masonry_core/app/enum.VisualLayerKind.html), [Slint software renderer](https://docs.rs/slint/latest/slint/platform/software_renderer/struct.SoftwareRenderer.html), [state of Vello, first quarter of 2026](https://linebender.org/blog/tmil-25/). Versions and licences from crates.io. The remarks on GPUI are from memory
- Layers kept by a trusted service, with commits from its clients: [Fuchsia's Flatland](https://fuchsia.dev/docs/concepts/ui/scenic/flatland), the closest existing design
- WebGPU: [security chapter of the specification](https://www.w3.org/TR/webgpu/#security-considerations), [Chrome's analysis](https://chromium.googlesource.com/chromium/src/+/main/docs/security/research/graphics/webgpu_technical_report.md), [WebGPU on Linux in Chrome 144](https://developer.chrome.com/blog/new-in-webgpu-144). That browsers share the process between websites is mentioned there in section 2.1.7.2. The Firefox bug reports and the report on frozen Macs I know only from search summaries
- Linux: [GPU resets and render nodes](https://docs.kernel.org/gpu/drm-uapi.html), [`dmem` controller](https://docs.kernel.org/admin-guide/cgroup-v2.html#dmem), [dma-buf in Wayland](https://wayland.app/protocols/linux-dmabuf-v1), [explicit synchronization](https://wayland.app/protocols/linux-drm-syncobj-v1)
- Virtual GPUs: [state of graphics virtualization](https://www.collabora.com/news-and-blog/blog/2025/01/15/the-state-of-gfx-virtualization-using-virglrenderer/)
