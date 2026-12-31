# Implementation plan: UI service with windows, tabs and panes

- **Specification:** [user interface](../specs/frt_ui.md), sections [2](../specs/frt_ui.md#2-who-does-what), [4.3](../specs/frt_ui.md#43-rules), [5](../specs/frt_ui.md#5-layers) and [7](../specs/frt_ui.md#7-everything-else-between-app-and-user), and step U2 of its [order of work](../specs/frt_ui.md#8-order-of-work); profile *UI service* in the [sandbox](../specs/frt_sandbox.md#4-profiles)
- **Depends on:** phases A to E: U1, B3 and [S2](store_s2_plan.md). Phase F: the [contract of B4](broker_b4_plan.md#31-the-contract-with-the-ui-service). Phase G: [Y3](sync_y3_plan.md#31-what-other-plans-can-build-on) and [phase B of Y4](sync_y4_plan.md#6-b--names-of-people-and-spaces)
- **Overlaps:** phase A adds `shell.frt` to the broker, together with B4. Phase G changes `frt-net` and `frt-sync` for pairing, so not at the same time as Y4
- **Results:** record them in `ui_u2_results.md` in this directory
- **Decisions:** [D1 to D11](#4-decisions) were accepted on 2026-12-29. D2, D4 and D6 change what the spec says. [Phase H](ui_u2_results.md#h--screen-readers) gives the UI service only one of the two connections of D6
- **Waiting on you:** a laptop with a battery and GNOME for [phase J](#14-j--measure-and-decide). This computer is a virtual machine without power sensors

## 1. Goal

Apps get windows. The user arranges them in tabs and panes, scrolls, types, invites people and answers prompts, and no app can disturb or imitate any of it.

**Done when**

- 10,000 rows scroll at the display's full rate while the app is busy,
- an unchanged window wakes nobody: neither app nor UI service nor store,
- power use is measured,
- a tab can be dragged out into a new window, and the app goes on running,
- text in Japanese and with accents can be typed, and a screen reader reads the list,
- an app that sends nonsense, floods, hangs or ends harms only its own pane,
- a person can be invited, join, and add a second device, all with the mouse,
- the UI service can end and start again. Afterwards, the same windows are there and no app has noticed more than a hidden phase,
- every planted mistake of [phase I](#13-i--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Windows, tabs, panes, layers from the CPU, scrolling, popups | Images from the GPU, capturing the pointer | U4 |
| Keyboard, pointer, input methods, clipboard, drag and drop of text and files | Sound, gamepads | U5 |
| Drawing prompts, settings with all grants | Deciding what is asked, and the paths | [B4](broker_b4_plan.md) |
| Status of each space, inviting, joining, names, pairing | Held rows, staged edits, conflicts in a form | U3 |
| Screen readers | Panes connected with each other | B5 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Contracts, program, sandbox | |
| **B** | Windows, tabs and panes | A |
| **C** | Layers and frames | B |
| **D** | Scrolling | C |
| **E** | Input, input methods, clipboard | C |
| **F** | Popups, prompts, settings | E, contract of B4 |
| **G** | Status, invitations, names, pairing | F, Y3, Y4 B |
| **H** | Screen readers | E |
| **I** | Random runs, hostile apps, planted mistakes | A to H |
| **J** | Measurements and decision | I |

A to E are the "core" that can be built before Y3. With the stand-in for the broker from B4, F can be too.

## 2. What was checked beforehand

I asked the running desktop (GNOME Shell 50.1) for its list of protocols, without opening a window. For everything else I started a second GNOME Shell without a screen, with its own bus, folder and settings (`gnome-shell --headless --virtual-monitor 1920x1080@60`), and let a small client draw in it. It uses the virtual graphics card of this computer.

**What the desktop offers**

| Fact | Consequence |
| --- | --- |
| Everything that the [spec](../specs/frt_ui.md#52-who-puts-the-layers-together) needs is there: subsurfaces, `wp_viewporter`, `wp_presentation`, `zwp_text_input_manager_v3`, `wp_cursor_shape_manager_v1`, `wp_fractional_scale_manager_v1`, `xdg_activation_v1`, clipboard and primary selection | No reason to change the plan |
| **No `zxdg_decoration_manager_v1`.** The desktop draws no title bar and no frame | We draw them. The row of tabs is also the title bar, with moving, resizing, maximizing and closing |
| **`xdg_toplevel_drag_manager_v1` exists** | A tab can be dragged out as a window that follows the pointer. No trick needed |
| `zxdg_exporter_v2` exists | The file dialog of [B4](broker_b4_plan.md#9-e--picking-files) can be attached to a window |
| Shared memory in the order red, green, blue, alpha (`AB24`, `XB24`) is accepted, which is what `vello_cpu` draws | No swapping of colours. The protocol does not promise it, so there is a fallback |

**Layers and scrolling.** A window of 1920 × 1000 with a header and one subsurface, whose buffer is three times as high (22 MB). In each frame, only the visible part of the buffer moves.

| What the client did | Frames in 7 to 8 s | Gap (median, p99) | Processor per second: desktop, client |
| --- | --- | --- | --- |
| Moved the visible part, nothing else | **2 to 3 shown, more than 410 thrown away** | | 25 to 34 ms, 3 to 5 ms |
| **The same, and reported one pixel as changed** | **421 of 420** | **16.7, 17.3 ms** | **76 ms, 1 to 3 ms** |
| Handed over the whole buffer again in each frame | 479 of 480 | 16.7, 18.7 ms | 307 ms, 19 ms |
| Nothing | 0 | | 1 ms, 0 ms. The client woke up once in 10 s |

| Fact | Consequence |
| --- | --- |
| **Moving a layer alone does not make GNOME draw.** It knows the new position, screenshots show it, but it reports no frame until a pixel changes | Always report one pixel of a moved layer ([D3](#4-decisions)). A test checks that frames are shown, not only sent |
| **Moving costs a quarter of handing over everything,** and hardly anything in our process | The design of the spec holds |
| **The desktop refuses sealed memory:** "failed mmap: Operation not permitted", both with `F_SEAL_WRITE` and `F_SEAL_FUTURE_WRITE`. It maps every buffer for writing | Buffers for pixels are only sealed against changing their size. An app can write into a buffer that is being shown. That only spoils its own picture |
| A whole second desktop runs without a screen, next to the real one | Tests with a real compositor, without touching the session of whoever runs them |

**Libraries**

| Fact | Consequence |
| --- | --- |
| `wayland-client` 0.31.15 with its own implementation of the protocol: 30 lines of dependencies, no C library | Used directly. `smithay-client-toolkit` 0.21 would bring an event loop of its own |
| Key maps need `libxkbcommon`. `xkbcommon-dl` 0.4 loads the one of the system, `kbvm` 0.2 is written in Rust | The first one. It is what every other program uses |
| **`accesskit_unix` 0.24.2 opens a second connection to the message bus when a screen reader starts,** at an address that it asks for then | Impossible in the sandbox, which allows no new connections. It needs a small change ([D6](#4-decisions)) |
| `MasonryHost` copies each font into the memory of the app | With fonts for Chinese and Japanese that would be tens of MB per app. Mapped files instead ([D7](#4-decisions)) |
| `LayerBuffer` of U1 is ordinary memory | It moves into shared memory. The drawing code stays |
| `Broker::set_visible` exists since B3, and nobody calls it. The state of the broker has a field `layout` that nobody fills | Both are used here |

**Not checked**

- Real graphics cards, real screens, 120 Hz, two screens with different scales.
- Whether one buffer is enough, or whether GNOME holds it for so long that a second one is needed. Phase D begins with this.
- Sending keys and pointer movements to the desktop without a screen. GNOME has an interface for it (`org.gnome.Mutter.RemoteDesktop`). If it does not work, input is tested with a compositor of our own.
- Input methods and screen readers with our own window. Fractional scales such as 150%.
- KDE, Sway and others. This plan is made for GNOME ([D11](#4-decisions)).

## 3. Structure

```text
frt/crates/
  frt-shell/                 new crate: the UI service
    interfaces/pane.frt      Pane, between app and UI service
    src/main.rs              open connections, lock, then the loop
    src/desk.rs              Wayland: windows, surfaces, buffers. The only file with wayland-client
    src/layout.rs            windows, tabs, panes, focus. Pure: event in, actions out
    src/pane.rs              one app: checks its messages, its layers, its limits
    src/scroll.rs            moves layers, asks for more rows. Pure
    src/input.rs, keys.rs    pointer, keyboard, shortcuts, input method
    src/typing.rs            who gets keys and text, clipboard, drag and drop
    src/carry.rs             large contents from and to other programs, in threads of their own
    src/frame/               what we draw ourselves: tabs, status, prompts, settings, with frt-ui
    src/access.rs            screen readers
  frt-ui/src/
    remote.rs                new: the app's side of Pane: shared buffers, frames, input
    layer.rs, host.rs        buffers in shared memory, mapped fonts
  frt-broker/                shell.frt (with B4), starts the UI service, pairing in person.rs
  frt-sandbox/               Profile::Ui
  frt-escape/src/            --ui
  tests/desk/                starts the desktop without a screen
```

**`layout.rs` and `scroll.rs` are pure,** as `life.rs` is in the broker. Neither knows Wayland.

```mermaid
sequenceDiagram
    participant D as Desktop
    participant S as UI service
    participant A as App
    A->>S: RequestFrame
    D-->>S: time for a frame
    S-->>A: Frame(17)
    A->>A: Take, update, draw changed rows into the buffer
    A->>S: Commit(17, changed layers)
    S->>S: check numbers and rectangles
    S->>D: attach, damage, commit
    D-->>S: shown at ...
    S-->>A: Shown(17)
    Note over S,D: Meanwhile, the pointer scrolls: S moves the layer in every frame, without A
```

### 3.1 The interface for apps

```text
interface Pane @1 {
  // Frames
  RequestFrame()
  NewBuffer(width, height)      -> Buffer(id, handle<staging>) | TooLarge
  FreeBuffer(id)
  Commit(frame, changed: [Layer], removed: [u32]) -> Ok | Refused(reason)
  event Configure(width, height, scale, dark)        @coalesce
  event Frame(number, shown_at)                      @coalesce
  event Shown(number, at)                            @coalesce
  event Released(buffer)
  event Scrolled(frame, layer, offset, wanted_from, wanted_to)

  // Input. Each event names the frame that was visible then
  event Pointer(frame, kind, x, y, within?, buttons, modifiers)   // within: how far a list was moved
  event Key(frame, key, text?, modifiers, down, repeated)
  event Compose(Preedit(text, cursor) | Commit(text))
  event Focus(bool)
  SetCursor(shape), SetTextArea(rect?, purpose)

  // Clipboard and drag
  Copy(kinds, buffer, length), Drag(kinds, buffer, length)   -> Ok | NotAllowed
  event Paste(kind, handle<region>), Drop(x, y, kind, handle<region>)

  // The rest
  Popup(parent, anchor, size, pastes) -> Opened(id, size) | NotAllowed   // its layers have the popup as parent
  ClosePopup(id)
  event PopupClosed(id)
  Fonts() -> [FontInfo], Font(id) -> handle<file>
  AccessTree(buffer), event AccessWanted(bool), event AccessAction(...)
}
```

- **The app never sends a handle.** Buffers come from the UI service, as in the [IPC](../specs/frt_ipc.md).
- **Limits per pane:** 64 layers, 8 popups, 256 MB of buffers, 200 commits per second. Beyond that, `Refused`, and after 100 refusals in a second the pane is stopped with a message.

## 4. Decisions

**All accepted on 2026-12-29.**

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Wayland directly with `wayland-client`,** our own loop | 10 protocols, of which we use a small part. The loop of `frt-ipc` can wait for one more handle | `smithay-client-toolkit`. Less code for windows, but a second loop and more dependencies in a trusted program |
| **D2** | **We draw the frame of the window ourselves.** The row of tabs is the title bar | GNOME offers nothing else | None on GNOME |
| **D3** | **A moved layer always reports one changed pixel** | Without it, GNOME did not draw in my trial. Costs nothing measurable | Hand over the whole layer. Four times the work for the desktop |
| **D4** | **A list has one buffer that is used in a circle.** If the end is reached, drawing goes on at the beginning. It is shown with two subsurfaces where the seam is visible | New rows are drawn only where nobody looks. No second copy of 22 MB, at 4K of 95 MB, and nothing has to be moved | Two buffers and copying. Simpler, twice the memory. This is the fallback if GNOME holds buffers for too long. **Built instead: several buffers per list** ([why](ui_u2_results.md#d--scrolling)) |
| **D5** | **Our own controls are drawn with `frt-ui`,** in the same process | One toolkit, and we use it ourselves before others do | GTK. Many libraries in a trusted program |
| **D6** | **The UI service gets connections to the message bus from the broker,** through its channel, and `accesskit_unix` is changed to accept them | The sandbox stays without new connections. The change is small and useful for others, so we offer it to the project | Allow Unix sockets. Then a UI service that was taken over could talk to every service of the desktop |
| **D7** | **Fonts are mapped files,** read-only, handed out by the UI service: one for text, one for code, emoji, and others only when an app needs their letters | The memory exists once for all apps | Copies in each app, as in U1 |
| **D8** | **If the UI service ends, apps go on.** They get a new channel and draw everything again. The layout is stored after each change, at most once a second | A mistake in it must not cost anybody their work | Restart all apps. They would have to save drafts first (A3) |
| **D9** | **Pairing copies the key of the person to the second device,** after both sides have compared six digits | Otherwise only the first device can invite or remove. If it is lost, so is the space | The second device gets only a certificate. Safer if it is stolen, but then the recovery code is needed for everything |
| **D10** | **Shortcuts begin with one key that apps never get: `Ctrl+Alt`,** except `Ctrl+T`, `Ctrl+W` and `Ctrl+Tab`, as in browsers | People know these three. Everything else stays free for apps | `Super`, which GNOME uses itself |
| **D11** | **GNOME first.** Others may work, but are neither tested nor promised before the first release | The computer here runs it, and everything above was measured with it. The specs name no desktop | Test KDE from the beginning. It has other protocols, for example title bars from the desktop |

## 5. A — Contracts, program, sandbox

1. Write `pane.frt` as in [3.1](#31-the-interface-for-apps), and with B4 `shell.frt`. Whoever begins first writes the second one.
2. **Order at the start:** connect to Wayland, load `libxkbcommon`, open the folder with fonts, take the channel to the broker, then lock. After that, no new connection is possible.
3. **`Profile::Ui`:** the app profile plus `sendmsg`, `memfd_create`, `ftruncate`, `fcntl` for seals, `pipe2` for the clipboard. Files: `/usr/share/fonts` and libraries, read-only. No `socket`, no `connect`, no `ioctl`. The exact list comes from `strace`, as in B1.
4. The broker starts it when the user opens the first window, and restarts it with growing pauses. If Wayland is not there, it says so and does not try again.
5. **`RemotePane` in `frt-ui`** takes the place of the test window of U1: same `FrameDriver`, buffers in shared memory, `Commit` over the channel. The tests of U1 run with both.
6. **`tests/desk`** starts GNOME Shell without a screen, in its own bus and folder, and ends it afterwards. If it is not installed, the tests are skipped and say so. A second, tiny compositor of our own (`wayland-server`) checks each request for mistakes in the order of the protocol.

**Exit check.** An app in the real sandbox shows a coloured area in a window of the desktop without a screen. `frt-escape --ui` passes: no file outside of the fonts, no network, no program, no new connection. 0 wakeups in 60 s.

## 6. B — Windows, tabs and panes

1. **`layout.rs`:** windows contain tabs, tabs contain a tree of splits, leaves are panes. Operations: open, close, split, resize a border, move a tab or pane, also into another window. Each operation gives new rectangles. At least 200 × 120 points per pane.
2. **Drawn by us:** row of tabs, borders, title of each pane (name of the app, its spaces, number of members), a line at the bottom. The pane with the focus is marked by its frame **and** its title, not by colour alone.
3. **Window:** move, resize at eight edges, maximize, fullscreen, close, minimize. Fullscreen of a pane needs its right and shows the name of the app for 3 s.
4. **Dragging a tab** out of the window uses `xdg_toplevel_drag_v1`. The pane keeps its channel and gets a new `Configure` at most.
5. **Changing the size:** the app gets the new size and has 100 ms. Until then, the old picture is cut or gets a border in the colour of the background, never stretched.
6. **Hidden tabs:** `SetVisible(false)`. The last picture stays in its buffer. After 5 minutes it is reduced to a quarter of its size, and the large buffers are given back.
7. **Layout** goes to the broker with `SetLayout`. A window that is opened again has its content and size. The desktop decides where.
8. **The start window** lists installed apps, what was open last, and "Join a space".

**Exit check.** 100,000 random sequences of operations on `layout.rs`: rectangles never overlap, nothing is lost, there is exactly one focus. On the desktop without a screen: three windows, a tab is moved between them ten times, and the app gets no `Suspend` and draws only when its size changes.

## 7. C — Layers and frames

1. **Each layer is a subsurface,** all of a pane below one for the pane, which cuts them off at its border. So an app can never draw outside, whatever it sends.
2. **What is checked:** numbers of layers, parents without circles, rectangles within the buffer, sizes, `clip` within the parent. Everything else in a buffer is only pixels.
3. **All or nothing:** subsurfaces wait for their parent (`sync` mode), so a commit of an app appears in one frame.
4. **Clock:** a window asks the desktop for a frame only if a pane has asked, a layer is moving, or we draw something ourselves. The app gets `Frame` with the time at which the picture will probably be seen.
5. **A late app** does not hold up others. Its old picture stays, and its commit comes with the next frame. More than one frame is never on its way.
6. **`Shown`** has the number of the frame that is visible, from `wp_presentation`. Clicks carry it, and `FrameDriver` already uses it to find the row.
7. **Colour layers** are one pixel large and stretched with `wp_viewporter`.
8. **Scale:** buffers have the real pixels of the screen, also at 150% (`wp_fractional_scale_v1`). If a window lies on two screens, the higher scale counts.
9. **Asking early** ([decided](app_a2_results.md#decisions-of-phase-h) on 2026-12-30, after measuring): when `Changed` arrives, the app sends `Take` together with `RequestFrame`, and picks up the bundle after `Frame`. It asks once per frame. Built after phase E ([results](ui_u2_results.md#asking-early)).

**Exit check.** An app with 20 layers changes all of them at once, 10,000 times. No picture shows two states. An app that needs 200 ms per frame does not slow down the pane next to it. A single changed row reaches the screen in the next frame.

## 8. D — Scrolling

1. **First check whether one buffer is enough** ([D4](#4-decisions)): how long does GNOME hold it after a commit, and does writing into the invisible part disturb the visible one?
2. **`scroll.rs`** moves the visible part with wheel, touchpad or bar, within the length that the app has named, in every frame and without asking the app. Touchpads go on by themselves for a while, as in other programs.
3. **Reserve:** one screen above and one below. If less than half of a screen is left in the direction of moving, the app gets `Scrolled` with the range that it should draw. It draws only what is missing.
4. **If the app is too slow,** scrolling goes on, and the missing part shows the background of the list with grey lines instead of text. When rows arrive, they appear in place. The list never jumps back.
5. **Jumping** with the bar, or to an end: the app gets the new position at once. The old rows stay for at most 50 ms, then the grey lines.
6. **Rows that are added or removed above** move the list so that the visible rows stay. The app sends the new offset with the commit (`KeyedList` has it already).
7. **The bar** is drawn by us, from this length.
8. Every movement reports one pixel ([D3](#4-decisions)).

**Exit check.** 10,000 rows, 60 s of scrolling at different speeds, while the app computes for 300 ms of every second: every frame of the display is used, except at most 1 in 1,000. A slow, simple program draws the same list for 100 random positions, and the pictures are equal.

## 9. E — Input

1. **Pointer and keys** go only to the pane below the pointer or with the focus. Shortcuts of [D10](#4-decisions) are taken out before.
2. **Keys** come with the text that they produce. The key map is read once per change. Repeating is our task under Wayland, with one timer that runs only while a key is down.
3. **Input methods** (`zwp_text_input_v3`): the app says where the cursor is and what kind of field it is. Passwords have their own kind and are never remembered. The two workarounds for Masonry from [U1](ui_u1_results.md#a--masonryhost-in-memory-fonts-dirty-rect-vello-cpu-and-ime-workarounds) stay in the app.
4. **Clipboard:** an app learns nothing about its content until the user pastes with the key, the menu or the middle button. Then it gets exactly this one, as read-only memory, at most 64 MB. Copying needs an input within the last 5 s.
5. **Large contents** from other programs arrive through a pipe. They are read in steps, without holding up a frame, and given up after 5 s.
6. **Files from the file manager** dropped on a pane go to the broker as if they had been picked. The app gets a handle for each. The UI service sees only their addresses.
7. **Dragging from an app** into another one shows a picture that we draw, not one of the app.
8. **Pointer shapes** from the list of `wp_cursor_shape_v1`.

**Exit check.** Texts in Japanese, with accents, and an emoji arrive as typed. An app without focus gets no key, and not even the information that there was one. A paste of 50 MB drops no frame of another pane. With no key pressed, nothing wakes up.

## 10. F — Popups, prompts and settings

1. **Popups** are `xdg_popup`s with the limits of the desktop, so they can leave the window. Only after an input, attached to a rectangle of the pane. They close when the focus leaves, and always have a border that we draw.
2. **Prompts** ([contract](broker_b4_plan.md#31-the-contract-with-the-ui-service)): over the window and below its title bar, the pane behind it is darkened. No app can draw there. Name and publisher of the app, what it wants, the spaces to choose from, the paths, the reason as a quotation.
3. **Buttons are inactive for 500 ms,** and again if the prompt changes, if the window has just got the focus, or if a key was down when it appeared. `Enter` never means yes.
4. **Paths** as sentences: "Data from **Private notes** (only you) could reach **Eva** and 3 others in **Project X**, through Reports and Tasks."
5. **Installing** uses the same page, with the content of the [offer](../specs/frt_broker.md#32-installing-and-updating).
6. **Settings:** apps with their grants, rights, limits and refused questions. All possible paths. Spaces with members, network, own name and devices come with phase G.

**Exit check.** With the stand-in of B4: every kind of prompt is drawn and answered. A test clicks 100 times during the first 500 ms and nothing happens. An app that imitates a prompt in its pane can only do so inside its frame, below its own title.

## 11. G — Status, invitations, names, pairing

1. **Status** of each space from `SpaceState`: "Project X, 5 members. 3 changes only on this device. Bob last seen 14:02." In the title of the pane only a short form, all of it after a click. Refused changes and a stopped space are shown until the user has seen them.
2. **Inviting:** choose a role, then a link and a QR code. The warning of [B4](broker_b4_plan.md#8-d--when-the-audience-grows) comes first. The code disappears after use.
3. **Joining:** paste or open a link. `Look` shows name, owner, members and size. Then a bar with the progress. "Waiting for Bob's desktop" if the home is not reachable. Reading a QR code needs a camera, and that is not part of V1.
4. **Names** from Y4. A name that a person has chosen has a small mark until the user confirms it or gives another one. If two in a space look alike, a part of the key is shown too.
5. **Pairing** a second device of the same person, new in `frt-net`, `frt-sync` and `person.rs`:
   - The new device shows a code with its address, its connection key and the **hash of a random number**. The old one reads it.
   - The old one connects and sends its own random number. Only then does the new one reveal its number, and the old one checks the hash. So neither can choose its number to fit the digits.
   - Both show six digits, computed from both numbers and both keys. The user compares them and agrees **on the old device**.
   - The key of the person goes over, encrypted for the new device ([D9](#4-decisions)). The old one signs its certificate and enters it in each space (`AddDevice`). Then the spaces are copied as when joining.
   - `pairing_code` of today takes one number from one side only. It is replaced.
6. **Devices:** list with last contact, renaming, and removing a lost one from all spaces at once.

**Exit check.** Two complete installations on one computer, each with its own folder and desktop without a screen: Ana installs, creates a space, invites Bob, he joins, both edit, the status is right on both. Ana adds a second device. A man in the middle who exchanges keys causes different digits in all of 10,000 attempts except about one in a million.

## 12. H — Screen readers

1. Change `accesskit_unix` ([D6](#4-decisions)): it gets both connections from outside. The broker opens them and watches `org.a11y.Status`. Only while a screen reader is active do apps get `AccessWanted(true)`.
2. The tree of an app comes through a buffer. We check its size, the numbers and that it has no circles, and hang it below the node of its pane. An app cannot give its nodes the names of ours.
3. The parts that we draw ourselves (tabs, status, prompts) have a tree too, from Masonry.
4. Actions such as "press" go back to the app like a click.

**Exit check.** A test program asks the desktop's interface for screen readers and finds window, tab, pane, list and row 9,000 by its name, presses its button, and the command arrives. Without a screen reader, no tree is made.

## 13. I — Prove that it holds

1. **Random runs (`--test shell`):** `layout.rs`, `scroll.rs` and `pane.rs` with 1 to 6 invented apps that commit, scroll, open popups, are slow and end, and a desktop that changes sizes, scales and screens. 200,000 runs against a simple model. 1,000 more against our small compositor, which reports every mistake in the protocol.
2. **Hostile apps** in the real sandbox:

   | Attempt | Result |
   | --- | --- |
   | Layers outside of the pane, negative sizes, 2³¹ pixels, circles of parents | Refused or cut. Others see nothing |
   | A rectangle beyond the end of the buffer | Refused before the desktop hears of it |
   | Changes the buffer while it is shown | Its own picture is spoiled |
   | 100,000 commits per second | Its limit, then it is stopped |
   | Never answers `Frame`, or needs 10 s | Its old picture stays |
   | A popup over the whole screen, or without a click | `NotAllowed`, or cut to the size of the pane and marked |
   | Reads the clipboard without a paste | There is no call for it |
   | Draws a prompt that looks like ours | Only in its pane, below its title. The rest of the window stays bright |
   | A tree for screen readers with a million nodes | At most 20,000 |
   | An endless animation while hidden | Frozen by the broker |

3. **If the UI service ends** 1,000 times at random moments: afterwards the same windows, no lost input that was already confirmed to the app, no app was restarted.
4. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Do not report a pixel when a layer moves |
   | 2 | Ask for a frame although nothing has changed |
   | 3 | Send keys to all visible panes |
   | 4 | Let `Ctrl+W` through to the app |
   | 5 | Give a click the number of the newest frame instead of the visible one |
   | 6 | Check a rectangle with 32 bits, so that it overflows |
   | 7 | Commit layers one by one |
   | 8 | Use a page of a list again while it is visible |
   | 9 | Jump back when rows arrive late |
   | 10 | Keep a popup after the focus has left |
   | 11 | Tell an app that the clipboard has changed |
   | 12 | Activate the buttons of a prompt at once |
   | 13 | Keep the old prompt's 500 ms when a new one appears |
   | 14 | Let the timer for repeating keys run on |
   | 15 | Compute the pairing digits from one number only |
   | 16 | Agree to pairing on the new device alone |
   | 17 | Send trees for screen readers although nobody listens |
   | 18 | Report a pane as visible while its tab is hidden |
   | 19 | Seal the buffers for pixels against writing |

**Exit check.** All runs and tests pass, all 19 mistakes are found, and the unchanged copy has none. The tests of U1 and B3 still pass.

## 14. J — Measure and decide

On a real laptop with a battery, in a release build. What works in the desktop without a screen is also measured there, for comparison over time.

| | The design has to change before U3 if |
| --- | --- |
| Frames that were missed while scrolling 10,000 rows, app busy, 60 Hz | More than 1 in 1,000 |
| The same at 120 Hz or more | More than 1 in 100 |
| Wakeups with an unchanged window, in 60 s | More than 0 in the app, more than 1 in the UI service |
| Key press until the changed row is on the screen, commit included | More than 50 ms (p95) |
| Processor time of the UI service while scrolling | More than 5% of one core |
| Power while scrolling, compared with a list in GNOME Files | More than 1.5 times as much |
| Power with an unchanged window, compared with none | A difference that can be measured |
| Memory of the UI service with 2 windows and 6 panes, without buffers | More than 120 MB |
| Buffers per visible pane with a list, 1920 × 1080 | More than 40 MB |
| Opening a hidden tab until its old picture is there | More than 2 frames |

Also without a limit: two screens with different scales, 4K, memory at 4K, and all of it on the NVIDIA card of this computer.

Then write `ui_u2_results.md` and correct the specs: [UI](../specs/frt_ui.md) (2.1 title bar, 5.2 the changed pixel and unsealed buffers, 7, order of work), [sandbox](../specs/frt_sandbox.md#4-profiles) (new profile), [IPC](../specs/frt_ipc.md) (interface `Pane`) and [sync](../specs/frt_sync.md#3-people-and-devices) (pairing).

## 15. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --test ui-runs --runs 2000
cargo run --locked --release -p frt-sim -- --test shell --runs 20000      # from B
tests/desk/run.sh                                                         # from A, needs gnome-shell
```

- **Tests never open a window in the session of whoever runs them,** and end only the desktop that they have started.
- After building, run the test programs next to each other, each with its own folder. Measurements run alone.
- Each phase leaves everything passing and is one commit.

## 16. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Other surprises like the one with the moved layer, on real graphics cards | C, D, J | The laptop is needed early: a short trial after phase D, not only at the end |
| Many subsurfaces are slow or flicker while the size changes | C | Fewer layers: everything that does not scroll goes into one |
| Fractional scales leave a line between two pages of a list | D | Two pages lie over each other by two points |
| The step is large. It has more parts than any before | All | A to E are useful alone. F to H can be results of their own |
| A change in GNOME breaks something | Later | `tests/desk` runs with whatever version is installed |
| Pairing is cryptography of our own | G | The usual order (first commit, then reveal), and the [review by a specialist](../specs/frt_sync.md#4-keys) before real use |
