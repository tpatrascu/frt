# Audit of `9209d91` · ui u2 phase E: input, input methods and clipboard

Commit of 2026-12-30, range `9209d91^..9209d91`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 8 Medium, 5 Low

Keys, pointer, input methods, clipboard and dragging reach the right app, and an app learns nothing about the clipboard before the user pastes. The end of a slow drop can end the next drag as well, so what was dropped second is lost (F-001). With some keyboard layouts, shortcuts do nothing or the wrong thing (F-004, F-008), and an app cannot easily mark a password field as one (F-009). All findings are still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A finished drop ends whichever drag is current now | `crates/frt-shell/src/typing.rs:440` |
| F-002 | Medium | Refused drags or copies stay "our current content" forever | `crates/frt-shell/src/desk.rs:1035` |
| F-003 | Medium | A hidden pane never hears Up or Leave | `crates/frt-shell/src/input.rs:248` |
| F-004 | Medium | With Dvorak and US layouts, Ctrl+comma closes the tab | `crates/frt-shell/src/keys.rs:284` |
| F-005 | Medium | Changing the field within a pane does not reset the input method | `crates/frt-shell/src/typing.rs:376` |
| F-006 | Medium | Copy answers Ok before large contents are copied | `crates/frt-shell/src/carry.rs:182` |
| F-007 | Medium | F11 and F12 switch on Masonry's developer tools in every app | `crates/frt-ui/src/host.rs:590` |
| F-008 | Medium | Ctrl+C, Ctrl+X and Ctrl+A do nothing with a non-Latin layout | `crates/frt-ui/src/host.rs:89` |
| F-009 | Medium | The toolkit's text field cannot be marked as a password | `crates/frt-ui/src/remote.rs:182` |
| F-010 | Low | After a dead key, Ctrl+Tab reaches the app | `crates/frt-shell/src/keys.rs:179` |
| F-011 | Low | Pressing Shift stops a key that repeats | `crates/frt-shell/src/typing.rs:244` |
| F-012 | Low | More than 200 dropped files are silently cut | `crates/frt-shell/src/typing.rs:453` |
| F-013 | Low | A moved row loses its click if the pointer moves meanwhile | `crates/frt-ui/src/frame.rs:877` |
| F-014 | Low | Unfinished input method text survives a restart of the UI service | `crates/frt-ui/src/remote.rs:144` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-shell` | `crates/frt-shell/Cargo.toml` (2)<br>`crates/frt-shell/interfaces/pane.frt` (29)<br>`crates/frt-shell/src/carry.rs` (371)<br>`crates/frt-shell/src/chrome.rs` (16)<br>`crates/frt-shell/src/desk.rs` (694)<br>`crates/frt-shell/src/input.rs` (246)<br>`crates/frt-shell/src/keys.rs` (530)<br>`crates/frt-shell/src/lib.rs` (2)<br>`crates/frt-shell/src/main.rs` (4)<br>`crates/frt-shell/src/screen.rs` (30)<br>`crates/frt-shell/src/service.rs` (190)<br>`crates/frt-shell/src/typing.rs` (671)<br>`crates/frt-shell/tests/compositor/mod.rs` (13)<br>`crates/frt-shell/tests/compositor/user.rs` (104)<br>`crates/frt-shell/tests/compositor/writer.rs` (411)<br>`crates/frt-shell/tests/desk.rs` (102)<br>`crates/frt-shell/tests/input.rs` (850)<br>`crates/frt-shell/tests/protocol.rs` (6)<br>`crates/frt-shell/tests/remote.rs` (9)<br>`crates/frt-shell/tests/setup/mod.rs` (28) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:frt-ui+glue-bundle` | `crates/frt-ui/src/frame.rs` (263)<br>`crates/frt-ui/src/heard.rs` (182)<br>`crates/frt-ui/src/host.rs` (62)<br>`crates/frt-ui/src/lib.rs` (6)<br>`crates/frt-ui/src/list.rs` (64)<br>`crates/frt-ui/src/remote.rs` (196)<br>`crates/frt-ui/tests/toolkit.rs` (7)<br>`crates/frt-broker/interfaces/shell.frt` (3)<br>`crates/frt-broker/src/shell.rs` (5)<br>`crates/frt-ipc/src/loop.rs` (6)<br>`crates/frt-ipc/src/staging.rs` (2)<br>`crates/frt-sim/src/ui.rs` (2)<br>`crates/frt/tests/desk.rs` (6)<br>`tests/desk/desktop.rs` (16) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10 |
| `sub:docs` (low risk) | `plans/broker_b4_plan.md` (1)<br>`plans/implementation_order.md` (2)<br>`plans/ui_u2_plan.md` (9)<br>`plans/ui_u2_results.md` (69)<br>`specs/frt_ui.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "9. E — Input", as of 9209d91^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Pointer and keys** go only to the pane below the pointer or with the focus. Shortcuts of [D10] are taken out before. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | F-003, F-004, F-010 | keys: crates/frt-shell/src/typing.rs:243-299; pointer: crates/frt-shell/src/input.rs:142-216. Leave/Up are lost when a pane gets hidden; two ways a shortcut goes wrong |
| R-02 | **Keys** come with the text that they produce. The key map is read once per change. Repeating is our task under Wayland, with one timer that runs only while a key is down. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | F-011, F-007, F-008 | crates/frt-ui/src/heard.rs:61-82; map and repeating: other slice |
| R-03 | **Input methods** (`zwp_text_input_v3`): the app says where the cursor is and what kind of field it is. Passwords have their own kind and are never remembered. The two workarounds for Masonry from [U1] stay in the app. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | F-005, F-009, F-014 | both workarounds stay in crates/frt-ui/src/host.rs:543-577; purposes in crates/frt-ui/src/remote.rs:182, 327-336 |
| R-04 | **Clipboard:** an app learns nothing about its content until the user pastes with the key, the menu or the middle button. Then it gets exactly this one, as read-only memory, at most 64 MB. Copying needs an input within the last 5 s. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | F-002, F-006 | the app only gets `Paste` (crates/frt-ui/src/remote.rs:289-298). Pasting from a menu is open until phase F, and the results say so. Limits: other slice |
| R-05 | **Large contents** from other programs arrive through a pipe. They are read in steps, without holding up a frame, and given up after 5 s. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Met | — | crates/frt-shell/src/carry.rs:244-267 (own thread, 256 KiB steps, 5 s, 64 MiB) |
| R-06 | **Files from the file manager** dropped on a pane go to the broker as if they had been picked. The app gets a handle for each. The UI service sees only their addresses. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | F-001, F-002, F-012 | crates/frt-broker/src/shell.rs `dropped` always answers `NotFound`, so no app gets a handle. Results list it as open until B4 |
| R-07 | **Dragging from an app** into another one shows a picture that we draw, not one of the app. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Met | — | crates/frt-shell/src/typing.rs:508-525, crates/frt-shell/src/chrome.rs:446 |
| R-08 | **Pointer shapes** from the list of `wp_cursor_shape_v1`. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Met | — | crates/frt-shell/src/desk.rs:877-904 |
| R-09 | Exit check: Texts in Japanese, with accents, and an emoji arrive as typed. An app without focus gets no key, and not even the information that there was one. A paste of 50 MB drops no frame of another pane. With no key pressed, nothing wakes up. | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | — | tests exist for all four parts in crates/frt-shell/tests/input.rs. The one for "nothing wakes up" passes if one of three intervals is quiet (:333). Not run |
| R-10 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 9209d91^:plans/ui_u2_plan.md`) | `sub:frt-shell`, `sub:frt-ui+glue-bundle` | Partial | F-006 | open points are mostly listed honestly, but "takes its own copy before the app can change it" is false above 256 KiB |

## 4. Canonical findings

### F-001 · High · A finished drop ends whichever drag is current now

- **Severity / Confidence / Category / Slice / Req:** High / medium / `concurrency` / `sub:frt-shell` / R-06
- **Location:** `crates/frt-shell/src/typing.rs:440`

**Issue.** The user drops something from a slow program, which may take up to 5 s. Meanwhile they drag a second thing, or one of our tabs, over our window. When the first read ends, `end_drop` takes the only `heard.offer`, which now belongs to the second drag.
- Something foreign and accepted: `finish()` and `destroy()` are sent before it is dropped. The second drop is lost. The desktop may also raise `invalid_finish`, which ends the connection and so the UI service with all panes.
- One of our tabs: its offer is destroyed, and its later `Drop` finds nothing.

**Evidence.** `on_dropped` crates/frt-shell/src/typing.rs:587 → `Enter` in crates/frt-shell/src/desk.rs replaces `heard.offer` → `arrived` crates/frt-shell/src/typing.rs:440 → `end_drop` crates/frt-shell/src/desk.rs:1070 (no identity check).

**Fix.** Give each drop a number, keep dropped offers apart from the hovering one, and end only that one.

**Test.** A hanging drop, then a second accepted drag; after 5 s the second one still drops.

**At HEAD.** Still present (crates/frt-shell/src/typing.rs:483, crates/frt-shell/src/desk.rs:1172)

**Checked.** `Enter` replaces `heard.offer` (desk.rs:2002-2007), and `end_drop` takes whatever is there (desk.rs:1071) without asking to which drop it belongs. So the loss of the second drag follows from this code. Whether the desktop also ends the connection was not tried.

### F-002 · Medium · Refused drags or copies stay "our current content" forever

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-shell` / R-04, R-06
- **Location:** `crates/frt-shell/src/desk.rs:1035`

**Issue.** `carried()` and `own_content()` only ask whether a source of ours still exists. A source goes away only with `cancelled` or `dnd_finished`. A desktop may ignore a request with an unsuitable serial without sending either.
- Drag: hold left, press middle, and the app calls `Drag`. `pressed` is then the serial of the second button, not that of the grab, so `start_drag` can be ignored. The same happens if the button is already up at the desktop. From then on, every file or text dropped from another program is replaced by this app's old content, in any pane. Files never reach the broker.
- Copy: the user copies in another program, and an app calls `Copy` within its 5 s with the older serial. If that is ignored, `Ctrl+V` in all panes gives the app's content instead of the real clipboard.

**Evidence.** `carry` crates/frt-shell/src/desk.rs:1004 sets `icon` whatever happens → `on_dropped` crates/frt-shell/src/typing.rs:565 prefers `carried()`. `copy` crates/frt-shell/src/desk.rs:997 → `paste` crates/frt-shell/src/typing.rs:403 prefers `own_content()`.

**Fix.** Mark each source with a private kind, and use our own content only if the current offer has it. Use the serial of the first button.

**Test.** A compositor that silently ignores `start_drag`; a foreign file dropped afterwards reaches the broker.

**At HEAD.** Still present (crates/frt-shell/src/desk.rs:1078, :1137)

**Checked.** The reviewer rated this High. It was lowered, because it needs a desktop that ignores the request without sending `cancelled`, and that was not tried. The code of the service matches: `own_content` (desk.rs:976) and `carried` (desk.rs:1035) only ask whether a source still exists, and `icon` is set in any case (desk.rs:1028).

### F-003 · Medium · A hidden pane never hears Up or Leave

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell` / R-01
- **Location:** `crates/frt-shell/src/input.rs:248`

**Issue.** The user holds the button in app A (marking text) and presses `Ctrl+Tab`. `follow_pointer` calls `let_buttons_go` exactly when A is no longer in `places`. `tell_pointer` then looks for A in the same `places`, finds nothing and returns. `buttons` is cleared, but `Up` is never sent. `Leave` from `go_inside` is lost in the same way, also without a button and when a tab moves to another window. The app keeps its pressed or hover state. This breaks the `Up` contract in crates/frt-shell/interfaces/pane.frt:104.

**Evidence.** `follow_pointer` :248 → `let_buttons_go` :306 → `tell_pointer` :194 → `place_in` :552 gives `None`.

All places: crates/frt-shell/src/input.rs:248-251

**Fix.** Send `Up` and `Leave` with the last known place if the pane has none.

**Test.** Press in A, `Ctrl+Tab`; A hears `Up` and `Leave`.

**At HEAD.** Still present (crates/frt-shell/src/input.rs:197-202, :323, :583)

**Checked.** `let_buttons_go` is called because the pane is gone from `places` (input.rs:247-251), and `tell_pointer` returns without an event if the pane is not in the same `places` (input.rs:196-200).

### F-004 · Medium · With Dvorak and US layouts, Ctrl+comma closes the tab

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-shell` / R-01
- **Location:** `crates/frt-shell/src/keys.rs:284`

**Issue.** `letter` looks in other layouts whenever the current symbol is no ASCII letter or digit, so also for punctuation. With `us(dvorak),us`, the comma key is `w` in the second layout. `Ctrl+,` becomes `Shortcut::CloseTab`, and the app never gets its own shortcut.

**Evidence.** `pressed` → `letter` crates/frt-shell/src/keys.rs:261 → `shortcut` crates/frt-shell/src/typing.rs:159 → `close_tab`.

All places: crates/frt-shell/src/keys.rs:284-291

**Fix.** Use another layout only if the current symbol is a non-Latin letter.

**Test.** Dvorak and US, `Ctrl` with key 17 gives no shortcut.

**At HEAD.** Still present (crates/frt-shell/src/keys.rs:284-291)

**Checked.** `letter` goes through all layouts until one gives an ASCII letter or digit (keys.rs:284-291). A comma is neither, so the next layout decides.

### F-005 · Medium · Changing the field within a pane does not reset the input method

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-shell` / R-03
- **Location:** `crates/frt-shell/src/typing.rs:376`

**Issue.** `is_same` compares only panes. The user composes "にほん" in a text field and clicks the password field of the same app. The kind and rectangle are updated, but no `enable` is sent. The protocol demands one for each new field "including within the current surface", because it resets the preedit. The unfinished text can go on, and be committed, in the password field.

**Evidence.** `follow_text` → `set_text_place(place, true)` crates/frt-shell/src/desk.rs:924 → `tell(is_new = false)` → no `enable()`.

All places: crates/frt-shell/src/typing.rs:376-378

**Fix.** Let `SetTextArea` name the field, or treat at least another `purpose` as a new one, with disable and enable.

**Test.** Preedit, change to Password; the compositor sees a reset, and an old commit is dropped.

**At HEAD.** Still present (crates/frt-shell/src/typing.rs:418)

**Checked.** `is_same` compares only the pane (typing.rs:376). The text of the protocol was not read again for this.

### F-006 · Medium · Copy answers Ok before large contents are copied

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-shell` / R-04, R-10
- **Location:** `crates/frt-shell/src/carry.rs:182`

**Issue.** Above 256 KiB, a thread copies from memory that the app can still write, and the app already has `Ok`. An app that uses the buffer again after `Ok` puts mixed bytes on the clipboard. pane.frt does not warn of this, and crates/frt-shell/interfaces/pane.frt has no event for the end. If 8 threads are busy, the false result of `start` is ignored: the app hears `Ok`, and nothing is copied. (`RemotePane::copy` only frees the buffer, so it is safe from the first case.)

**Evidence.** `App::take` in crates/frt-shell/src/service.rs → `Carrier::copy` → `start` crates/frt-shell/src/carry.rs:125 → `true`.

All places: crates/frt-shell/src/carry.rs:182-186

**Fix.** Answer after the copy, or tell when the buffer is free. Refuse if no thread can start.

**Test.** Copy 32 MiB, overwrite at once after `Ok`, compare; and copy with 8 hanging receivers.

**At HEAD.** Still present (crates/frt-shell/src/carry.rs:185)

**Checked.** Above `SMALL`, `copy` returns before the thread has read the buffer, and the result of `start` is not used (carry.rs:182-186).

### F-007 · Medium · F11 and F12 switch on Masonry's developer tools in every app

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue-bundle` / R-02
- **Location:** `crates/frt-ui/src/host.rs:590`

**Issue.** This commit is the first to pass keys of a pane to Masonry. If the user presses F11, Masonry switches on its widget picker. Pointer moves are then swallowed, and the next click is eaten. F12 draws coloured debug frames over the app until it is pressed again. Neither key reaches `RemotePane::keys`, so no app can use them as shortcuts.

**Evidence.** crates/frt-ui/src/remote.rs:279-286 → crates/frt-ui/src/host.rs:590-591 (`is_command` only filters letters, :83-86) → masonry_core-0.5.0/src/passes/event.rs:353-371 (no debug gate, `Handled::Yes`) → the same file :165-190 swallows moves and the next `Down`; paint.rs:144 draws the frames.

**Fix.** Take F11 and F12 out in `handle_text_event` and push them to `unused_keys`.

**Test.** Send F11, then a click on a button. The command must arrive, and `keys()` must contain F11.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:604-608)

**Checked.** The source of Masonry 0.5.0 switches both on without asking for a debug build (passes/event.rs:353-371). The UI service does not keep these keys for itself, because its shortcuts all need `Ctrl` (typing.rs:136).

### F-008 · Medium · Ctrl+C, Ctrl+X and Ctrl+A do nothing with a non-Latin layout

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui+glue-bundle` / R-02
- **Location:** `crates/frt-ui/src/host.rs:89`

**Issue.** With a Russian layout, the C key arrives as the name "с" (Cyrillic) without text. `is_command` compares it with the Latin x, c and a, so the key goes to `unused_keys` and nothing is copied. Ctrl+V works in the same layout, because the UI service checks the Latin letter of the key. Shortcuts of apps, such as Ctrl+S, arrive under the wrong name too.

**Evidence.** crates/frt-shell/src/keys.rs:251 (name from the active layout) → crates/frt-shell/src/typing.rs `tell_key` drops `key.letter` → crates/frt-ui/src/heard.rs:68-71 → crates/frt-ui/src/host.rs:586-589. Compare `pastes` in crates/frt-shell/src/typing.rs:170, which uses `letter`.

All places: crates/frt-ui/src/host.rs:89-92

**Fix.** With Ctrl, Alt or Logo held, send the Latin letter as the key name, or as an extra field.

**Test.** Layout "ru", select text, Ctrl+C on the C key. The clipboard must have the text.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:83; `Key` in crates/frt-shell/interfaces/pane.frt:318 has no letter)

**Checked.** `tell_key` sends only `name` and `text` (typing.rs:287-298), and `name` comes from the layout in use (keys.rs:251-258). `is_command` compares it with the Latin letters x, c and a (host.rs:89-92).

### F-009 · Medium · The toolkit's text field cannot be marked as a password

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `missing-req` / `sub:frt-ui+glue-bundle` / R-03
- **Location:** `crates/frt-ui/src/remote.rs:182`

**Issue.** `set_purpose` needs the id of Masonry's inner `TextArea`. `TextInput` creates that id and does not give it out. An app that passes the id of the field itself gets no error: the lookup by focused widget misses, and `Purpose::Text` is sent. The input method then treats a password as normal text and may learn it. The only way is to walk the widget tree by position before the driver is built.

**Evidence.** crates/frt-ui/src/elements.rs:291-293 (`area_id` stays local) → crates/frt-ui/src/remote.rs:328-329 (`unwrap_or(Purpose::Text)`) → :335 → crates/frt-shell/src/desk.rs:1793 (`ContentPurpose::Normal`). No code or test in this commit calls `RemotePane::set_purpose`.

All places: crates/frt-ui/src/remote.rs:182-184

**Fix.** Add `TextInput::purpose(..)`, and register it for `area_id` in the bindings.

**Test.** A `TextInput` with the password kind gets the focus, and the compositor must see `ContentPurpose::Password`.

**At HEAD.** Still present (crates/frt-ui/src/elements.rs:332). Only crates/frt-shell/tests/readers.rs:96 sets a purpose, with an id found by position

**Checked.** `area_id` is not given out by `TextInput::build` (elements.rs:291), and `set_purpose` looks for the focused widget itself (remote.rs:328). At this commit nothing calls `set_purpose`.

### F-010 · Low · After a dead key, Ctrl+Tab reaches the app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell` / R-01
- **Location:** `crates/frt-shell/src/keys.rs:179`

**Issue.** Dead accent, then `Ctrl+Tab`. The accent is cancelled and the name becomes "Unidentified". `shortcut` finds `Tab` only by name, so the app gets the key and the tab stays. `Ctrl+Alt` with an arrow does nothing. Backspace, Enter and arrows after an accent also lose their names.

**Evidence.** `pressed` → `shortcut` crates/frt-shell/src/typing.rs:155-160 → `None` → `tell_key` :273.

All places: crates/frt-shell/src/keys.rs:179-183

**Fix.** Replace the name only if the key writes a character.

**Test.** Accent, then `Ctrl+Tab` changes the tab.

**At HEAD.** Still present (crates/frt-shell/src/keys.rs:179-183)

### F-011 · Low · Pressing Shift stops a key that repeats

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell` / R-02
- **Location:** `crates/frt-shell/src/typing.rs:244`

**Issue.** Hold ArrowDown, then add Shift to extend a selection. Any key that goes down clears `repeat`, and Shift itself does not repeat, so the movement stops.

**Evidence.** All places: crates/frt-shell/src/typing.rs:244-252

**Fix.** Clear it only for keys that repeat themselves.

**Test.** Hold an arrow, press Shift; "again" continues with shift set.

**At HEAD.** Still present (crates/frt-shell/src/typing.rs:276-283)

### F-012 · Low · More than 200 dropped files are silently cut

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell` / R-06
- **Location:** `crates/frt-shell/src/typing.rs:453`

**Issue.** Of 300 dropped files, the broker gets 200. Neither it, the app nor the user hears of the rest. The same happens above 48 KiB of addresses.

**Evidence.** All places: crates/frt-shell/src/typing.rs:453-458

**Fix.** Send several messages, or refuse the whole drop visibly.

**Test.** Drop 201 files.

**At HEAD.** Still present (crates/frt-shell/src/typing.rs:495-499)

### F-013 · Low · A moved row loses its click if the pointer moves meanwhile

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ui+glue-bundle` / —
- **Location:** `crates/frt-ui/src/frame.rs:877`

**Issue.** A row is inserted in the middle of a list. The user presses on row X in frame N, and the app already has N+1. `Down` is moved to the new place of X. Then N+1 is shown, and the hand moves by a pixel. `Move` and `Up` name N+1, where another row is at that point, so they are not moved. X is no longer hovered, and its button does not fire. The parent commit kept the offset until `Up` (`active_pointer_remap`).

**Evidence.** crates/frt-ui/src/frame.rs:858 (row of N+1) → :883 (no way to go) → masonry-0.5.0/src/widgets/button.rs:137 (`is_active() && is_hovered()` is false).

All places: crates/frt-ui/src/frame.rs:877-907

**Fix.** Remember the pressed row at `Down`, and place `Move` and `Up` relative to that row.

**Test.** As `frame_driver_click_tagged_with_displayed_frame_hits_original_row_after_shift`, but with a 1 px `Move` and `Up` that name frame 3.

**At HEAD.** Still present (crates/frt-ui/src/frame.rs `on_pointer_event`)

### F-014 · Low · Unfinished input method text survives a restart of the UI service

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ui+glue-bundle` / R-03
- **Location:** `crates/frt-ui/src/remote.rs:144`

**Issue.** The UI service ends while a word is being composed, and the app gets a new channel. `reconnect` resets the cursor shape and the text place, but not the composition. The unfinished text stays in the field, and Masonry ignores every key while it composes. Typing without an input method then does nothing until the focus changes.

**Evidence.** crates/frt-ui/src/remote.rs:144-155 → `ime_composing` is still true in crates/frt-ui/src/host.rs:548 → masonry-0.5.0/src/widgets/text_area.rs:525 (`is_composing()` returns early). The new service does not know of it, so `follow_focus` sends no empty `Preedit`.

All places: crates/frt-ui/src/remote.rs:144-155

**Fix.** Send `Ime::Preedit("", None)` and `WindowFocusChange(false)` to the host in `reconnect`.

**Test.** `Preedit("に")`, reconnect, focus, key "a". The field must contain "a".

**At HEAD.** Still present (crates/frt-ui/src/remote.rs:168-182)

**Seams between subsystems.** The UI service knows the Latin letter of a key and uses it for its own shortcuts and for pasting, but does not send it to the app. So the two sides treat the same key differently (F-008). The app side of copying frees its buffer only after the answer, so apps that use `frt-ui` are safe from the first case of F-006, and others are not.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (A finished drop ends whichever drag is current now)
- `sub:frt-ui+glue-bundle`: F-009 (The toolkit's text field cannot be marked as a password)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-shell`: F-002 (Refused drags or copies stay "our current content" forever); F-003 (A hidden pane never hears Up or Leave); F-004 (With Dvorak and US layouts, Ctrl+comma closes the tab); F-005 (Changing the field within a pane does not reset the input method); F-006 (Copy answers Ok before large contents are copied); F-010 (After a dead key, Ctrl+Tab reaches the app); F-011 (Pressing Shift stops a key that repeats); F-012 (More than 200 dropped files are silently cut)
- `sub:frt-ui+glue-bundle`: F-007 (F11 and F12 switch on Masonry's developer tools in every app); F-008 (Ctrl+C, Ctrl+X and Ctrl+A do nothing with a non-Latin layout); F-013 (A moved row loses its click if the pointer moves meanwhile); F-014 (Unfinished input method text survives a restart of the UI service)

## 6. High-leverage tests to add

1. A compositor that silently ignores requests with old serials, with random orders of copy, drag, release and foreign drops. What arrives must always be what the desktop offers.
2. Overlapping drops: the first one hangs, the second is a file, a text or a tab.
3. Random pointer and shortcut sequences: for each pane, every Down has an Up and every Enter a Leave, also when tabs change or move.
4. Every named key (F1 to F24, Tab, Escape, Enter) through `RemotePane`: each one is either used by an element or in `keys()`, and no pixel changes otherwise.
5. A random test of `on_pointer_event`: insertions, removals, scroll offsets and frames that change between `Down`, `Move` and `Up`. Only the row that was seen at `Down` may fire.
6. Copy, cut, select all and paste with the layouts us, ru and gr.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- F-001: whether Mutter really answers the early `finish` with a protocol error. Its library contains "premature finish request", but its condition was not read. That the second drag is destroyed follows from our code alone.
- F-002: that desktops ignore old serials without `cancelled` is from memory of Mutter and Weston. The protocol text only demands a matching grab for `start_drag`.
- Measured numbers in the results (0 of 620 refreshes, wakeups, GNOME runs): nothing was run.
- If the keyboard leaves while the window stays active, `NoKeys` clears our held keys without telling the app. No desktop was confirmed to do this.
- Pasting while composing: `ClipboardPaste` has no workaround like `Commit`. If the cursor is inside the unfinished text, parley-0.12.0 does not extend its compose range (src/editing/editor.rs:1103-1130). `clear_compose` could then cut inside a letter and panic. I could not confirm that a desktop allows a paste in this state.
- Cut deletes the text before `copy` is allowed or refused (`NotAllowed`, or no buffer). I did not find a realistic way to be refused right after a key.
