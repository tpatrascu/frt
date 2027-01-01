# Audit of `c55e9b7` · ui u2 phase F: popups, prompts and settings

Commit of 2026-12-31, range `c55e9b7^..c55e9b7`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High, 7 Medium, 5 Low

Popups, questions to the user, the page for installing and a part of the settings are there, and a question cannot be answered in its first half second. An installation can fail although the user has agreed, because a window layout that was saved meanwhile makes the offer outdated (F-001). That is likely when FRT was not open before. The page for installing also leaves out two things that the user has to know: that access counts for all future spaces if there is none yet (F-005), and a way for data that appears while they read (F-003). All findings are still in the code of today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Installing fails after yes if a window layout was saved meanwhile | `crates/frt-broker/src/page.rs:248` |
| F-002 | Medium | `install` waits up to a day without a desktop, and blocks shutdown | `crates/frt-broker/src/page.rs:23` |
| F-003 | Medium | The page can hide a way that appears while the user reads | `crates/frt-broker/src/page.rs:257` |
| F-004 | Medium | A layer moved from a popup to its pane disappears | `crates/frt-shell/src/screen.rs:855` |
| F-005 | Medium | Install page hides that access is unlimited when no space exists | `crates/frt-shell/src/prompt.rs:683` |
| F-006 | Medium | Opening or closing a popup swallows the release of held keys | `crates/frt-shell/src/typing.rs:257` |
| F-007 | Medium | Names chosen by a space's owner look like the user's own | `crates/frt-shell/src/prompt.rs:107` |
| F-008 | Medium | Half of the settings moved out of the phase | `crates/frt-shell/src/settings.rs:17` |
| F-009 | Low | Path sentences do not say who sees the source | `crates/frt-shell/src/prompt.rs:141` |
| F-010 | Low | Leftover scrolling counts as having read the page | `crates/frt-shell/src/input.rs:601` |
| F-011 | Low | No test checks that the settings show the installed app | `crates/frt/tests/desk.rs:439` |
| F-012 | Low | Refusing buttons leave the page in narrow windows | `crates/frt-shell/src/prompt.rs:709` |
| F-013 | Low | A double click revokes a right without real confirmation | `crates/frt-shell/src/settings.rs:331` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker` | `crates/frt-broker/interfaces/shell.frt` (54)<br>`crates/frt-broker/src/ask.rs` (117)<br>`crates/frt-broker/src/bin/frt-b4-shell.rs` (20)<br>`crates/frt-broker/src/install.rs` (2)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/names.rs` (18)<br>`crates/frt-broker/src/page.rs` (269)<br>`crates/frt-broker/src/shell.rs` (18)<br>`crates/frt-broker/tests/shell.rs` (104) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:frt-shell+frt-ui+frt+tests-desk` | `crates/frt-shell/interfaces/pane.frt` (25)<br>`crates/frt-shell/src/ask.rs` (99)<br>`crates/frt-shell/src/asking.rs` (124)<br>`crates/frt-shell/src/chrome.rs` (61)<br>`crates/frt-shell/src/desk.rs` (165)<br>`crates/frt-shell/src/input.rs` (66)<br>`crates/frt-shell/src/lib.rs` (4)<br>`crates/frt-shell/src/pane.rs` (48)<br>`crates/frt-shell/src/place.rs` (11)<br>`crates/frt-shell/src/popup.rs` (482)<br>`crates/frt-shell/src/prompt.rs` (1143)<br>`crates/frt-shell/src/screen.rs` (272)<br>`crates/frt-shell/src/service.rs` (224)<br>`crates/frt-shell/src/settings.rs` (358)<br>`crates/frt-shell/src/typing.rs` (55)<br>`crates/frt-shell/tests/compositor/mod.rs` (178)<br>`crates/frt-shell/tests/compositor/user.rs` (4)<br>`crates/frt-shell/tests/compositor/writer.rs` (40)<br>`crates/frt-shell/tests/desk.rs` (127)<br>`crates/frt-shell/tests/popups.rs` (439)<br>`crates/frt-shell/tests/prompts.rs` (664)<br>`crates/frt-shell/tests/remote.rs` (3)<br>`crates/frt-shell/tests/setup/mod.rs` (98)<br>`crates/frt-ui/src/paint.rs` (2)<br>`crates/frt-ui/src/remote.rs` (4)<br>`crates/frt/tests/desk.rs` (88)<br>`tests/desk/desktop.rs` (18)<br>`tests/desk/run.sh` (6) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:docs` (low risk) | `plans/broker_b4_plan.md` (11)<br>`plans/broker_b4_results.md` (2)<br>`plans/implementation_order.md` (2)<br>`plans/ui_u2_plan.md` (5)<br>`plans/ui_u2_results.md` (90)<br>`specs/frt_broker.md` (2)<br>`specs/frt_ui.md` (4) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "10. F — Popups, prompts and settings", as of c55e9b7^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Popups** are `xdg_popup`s with the limits of the desktop, so they can leave the window. Only after an input, attached to a rectangle of the pane. They close when the focus leaves, and always have a border that we draw. | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Partial | F-004, F-006 | crates/frt-shell/src/desk.rs:594-639, crates/frt-shell/src/service.rs:1194-1235, crates/frt-shell/src/popup.rs:52-87,222-270 |
| R-02 | **Prompts** ([contract]): over the window and below its title bar, the pane behind it is darkened. No app can draw there. Name and publisher of the app, what it wants, the spaces to choose from, the paths, the reason as a quotation. | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Partial | F-007, F-012 | crates/frt-shell/src/screen.rs:494-534, crates/frt-shell/src/prompt.rs:107-113 |
| R-03 | **Buttons are inactive for 500 ms,** and again if the prompt changes, if the window has just got the focus, or if a key was down when it appeared. `Enter` never means yes. | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Partial | F-006, F-010 | crates/frt-shell/src/prompt.rs:375-399,486-499, crates/frt-shell/src/typing.rs:257-269 |
| R-04 | **Paths** as sentences: "Data from **Private notes** (only you) could reach **Eva** and 3 others in **Project X**, through Reports and Tasks." | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Partial | F-009 | crates/frt-shell/src/prompt.rs:140-173 |
| R-05 | **Installing** uses the same page, with the content of the [offer]. | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Broken | F-001, F-002, F-003, F-005 | crates/frt-shell/src/prompt.rs:683-689 |
| R-06 | **Settings:** apps with their grants, limits and refused questions. Spaces with members. All possible paths. Network, own name, devices. | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Partial | F-008, F-013 | crates/frt-shell/src/settings.rs:17-23,134-163 |
| R-07 | Exit check: With the stand-in of B4: every kind of prompt is drawn and answered. A test clicks 100 times during the first 500 ms and nothing happens. An app that imitates a prompt in its pane can only do so inside its frame, below its own title. | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Met | F-001 | crates/frt-broker/tests/shell.rs:536 |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show c55e9b7^:plans/ui_u2_plan.md`) | `sub:frt-broker`, `sub:frt-shell+frt-ui+frt+tests-desk` | Partial | F-001, F-008, F-011 | plans/ui_u2_results.md:264,321-322 |

## 4. Canonical findings

### F-001 · High · Installing fails after yes if a window layout was saved meanwhile

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker` / R-05
- **Location:** `crates/frt-broker/src/page.rs:248`

**Issue.** The offer is bound to the generation of the whole broker state. `install` now lets a person read a page between the offer and `accept`. Every save in that time makes the offer stale, also a new window layout.
1. **First installation while FRT is not open:** the question starts the UI service. It gets an empty layout and stores its own encoding of "no windows" (9 bytes) at once. The user clicks "Install" and the UI hears `Ok`, but `Broker::install` returns "stale offer" and nothing is installed.
2. **Later:** the user makes a window with an app larger to read a long page, or starts or closes another app. The same happens.

**Evidence.** `update` → `examine` stores `generation` (crates/frt-broker/src/offer.rs:265) → `ask` → UI starts → `saved = []` (crates/frt-shell/src/service.rs:385) → `bytes == self.saved` is false, since `encode` always begins with a version (crates/frt-shell/src/stored.rs:55) → `SetLayout` (crates/frt-shell/src/service.rs:564) → `Manager::set_layout` → `save` (crates/frt-broker/src/install.rs:545-553) → generation + 1 (crates/frt-broker/src/state.rs:671) → `accept` → `is_current` is false (crates/frt-broker/src/offer.rs:114, 171; crates/frt-broker/src/install.rs:186) → `stale()`. The desktop test opens the UI and waits for its page before it installs (crates/frt/tests/desk.rs:390-404), and the stand-in never calls `SetLayout`. So no test sees it.

All places: crates/frt-broker/src/page.rs:248-264

**Fix.** Do not count the layout as a change for offers. If something relevant has changed, examine the same files again, and ask again only if the page would be different.

**Test.** Call `Broker::install` on a new home without `open_ui`, let the stand-in send `SetLayout` before its answer, and expect `Ok(Some(app))`.

**At HEAD.** Still present (crates/frt-broker/src/page.rs:248-264, crates/frt-broker/src/install.rs:186, 545). Only tests call `install` so far.

**Checked.** The offer remembers the generation of the whole state (offer.rs:265), and `is_current` compares it (install.rs:186). `set_layout` saves the state (install.rs:545-553), and each save adds 1 (state.rs:671). A new home has an empty layout, and `encode` never gives an empty one (stored.rs:55), so the UI service saves it right after its start (service.rs:552-564). It was traced and not tried.

### F-002 · Medium · `install` waits up to a day without a desktop, and blocks shutdown

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-broker` / R-05
- **Location:** `crates/frt-broker/src/page.rs:23`

**Issue.** 1. **No desktop** (for example over SSH): the UI service ends with code 3, and the question stays open. `install` hangs for 24 hours without an error.
2. **The program wants to end:** `install` borrows the broker, so it cannot be shut down. `stop_offers` is documented as the call for exactly this ("cannot be dropped while another thread waits for an offer, so call this before"), but `install` does not notice it while it waits. Questions are only cleared when the UI thread is dropped, which needs the end of the broker. Both wait for each other for up to a day.

**Evidence.** `question.wait(LONG)` (261). No desktop: crates/frt-broker/src/shell.rs:316-320, where `has_no_desktop` only prevents another start and tells nobody. Shutdown: `stop_offers` only sets a flag (crates/frt-broker/src/offer.rs:146) that `go_on` reads during unpacking and checking. `Asks::clear` runs in `UiThread::drop` (crates/frt-broker/src/shell.rs:203), reached only through `Broker::shutdown(self)` (crates/frt-broker/src/lib.rs:448).

All places: crates/frt-broker/src/page.rs:23, 261

**Fix.** Let `stop_offers` clear the questions of offers, and answer them with an error when there is no desktop.

**Test.** `install` in a thread, then `stop_offers`: it returns within a second. The same with a UI service that ends with code 3.

**At HEAD.** Still present (crates/frt-broker/src/page.rs:261, crates/frt-broker/src/offer.rs:146)

**Checked.** `install` waits for 24 hours (page.rs:23, :261). `stop_offers` only sets a flag (offer.rs:146-150), and the questions are cleared only when the thread of the UI service is dropped (shell.rs:200-204). Without a desktop, the service is not started again (shell.rs:319), and nobody is told.

### F-003 · Medium · The page can hide a way that appears while the user reads

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-broker` / R-05
- **Location:** `crates/frt-broker/src/page.rs:257`

**Issue.** The ways are computed once, before the question. The user is alone in "Project X", and the page of Reports shows no way. While it is open, Eva joins Project X. The user presses "Install", and Reports can now carry private notes to Eva, which nobody was told. Members are not part of the broker state, so the offer does not become stale. The map also skips `settled`, which phase B requires if something changes while it is computed.

**Evidence.** `Known::of` copies rights and members once (257) → `prompt` (213) → `wait` (261) → `accept` (264), which compares only `state.generation` (crates/frt-broker/src/install.rs:186). Members come from the directory (`rights`, crates/frt-broker/src/spaces.rs:257).

All places: crates/frt-broker/src/page.rs:257-264

**Fix.** After the yes, compute the new ways again for the chosen rights. If there is one that the page did not show, ask again.

**Test.** Add a member with `govern` while the question is open, then answer. Expect a second question that names this person.

**At HEAD.** Still present (crates/frt-broker/src/page.rs:257-264)

**Checked.** The ways are computed once before the question (page.rs:257), and `accept` compares only the generation of the state. Members of spaces are not a part of that state.

### F-004 · Medium · A layer moved from a popup to its pane disappears

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-01
- **Location:** `crates/frt-shell/src/screen.rs:855`

**Issue.** The app shows layer 7 in an open popup, then commits layer 7 with `parent: None`. The reply is `Ok`, but the layer never appears in the pane. Later buffers for it are never attached, so `Released` never comes and the app runs out of buffers. Moving a layer from a later popup to an earlier one fails the same way.

**Evidence.** update_screen calls update_pane, then update_popups (crates/frt-shell/src/screen.rs:673-674) → the pane sees the layer as new, and add_surface replaces the popup's surface (872-877; crates/frt-shell/src/desk.rs:1213-1214) → the popup's `seen` still has 7, so it removes `Layer(n,7)`, now the pane's surface (855-858) → remove_surface does not check the window (crates/frt-shell/src/desk.rs:1281-1293) → later `show` finds no surface and returns `Ok` (1311-1313).

All places: crates/frt-shell/src/screen.rs:855-860

**Fix.** Remove a surface only if it still belongs to this window and parent.

**Test.** Move a pixel layer popup → pane and popup 2 → popup 1; expect it on screen and its old buffer released.

**At HEAD.** Still present (crates/frt-shell/src/screen.rs:855)

**Checked.** The surface of the layer has the same name in the popup and in the pane, and `show_layers` removes it for the popup without asking to whom it belongs (screen.rs:855-860, desk.rs:1281-1293).

### F-005 · Medium · Install page hides that access is unlimited when no space exists

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-05
- **Location:** `crates/frt-shell/src/prompt.rs:683`

**Issue.** "Everywhere, also where you join later" is drawn only if the item has spaces. The user installs Reports, which reads Tasks, before Tasks has any space. The page says only "tasks of Tasks: read ...". "Install" grants all present and future spaces, including private ones created later.

**Evidence.** `first: None` gives `all: true` (crates/frt-shell/src/prompt.rs:347-355) → no scope line (683) → yes() sends `spaces: None` (419-428) → the broker stores no limit (crates/frt-broker/src/page.rs:148-153). The contract says that means all, also later ones (crates/frt-broker/interfaces/shell.frt:56-57).

All places: crates/frt-shell/src/prompt.rs:683-689

**Fix.** Always write the scope if `first` is `None`.

**Test.** An item without spaces must show that sentence.

**At HEAD.** Still present (crates/frt-shell/src/prompt.rs:737)

**Checked.** The sentence is drawn only if the item has spaces (prompt.rs:683). Without a list, the choice is `all` (prompt.rs:351), and `yes` then sends no limit (prompt.rs:424), which means all spaces, also later ones (shell.frt:56).

### F-006 · Medium · Opening or closing a popup swallows the release of held keys

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-01, R-03
- **Location:** `crates/frt-shell/src/typing.rs:257`

**Issue.** A grabbing popup takes the keyboard from its window. This is treated as losing it. The user presses a key, the app opens or closes a menu on key-down, and the user releases it. The app never hears `down: false`, although it kept the focus. crates/frt-shell/interfaces/pane.frt:201-202 says keys are up only when the focus is lost. Repeating stops too. If a prompt appears while a key is held in a popup, its "key is down" flag is cleared, and the buttons become active with the key still down.

**Evidence.** Grab (crates/frt-shell/src/desk.rs:628-630) → Leave becomes NoKeys (2034) → `held` and `down` cleared, keys_up() called (crates/frt-shell/src/typing.rs:251-269) → focused() unchanged, because the window stays active (217-223) → key up finds nothing in `held` and returns (291-297). The key list of Enter is ignored (crates/frt-shell/src/desk.rs:2026-2033).

All places: crates/frt-shell/src/typing.rs:257-261

**Fix.** Keep `held` and `down` when the keyboard moves between a window and its popups; use the key list of Enter.

**Test.** Key down, open popup, key up; expect the event.

**At HEAD.** Still present (crates/frt-shell/src/typing.rs:257)

**Checked.** `Leave` always becomes `NoKeys` (desk.rs:2034), and `no_keys` clears both lists (typing.rs:257-261). That a desktop sends `Leave` to the window when a popup takes the keyboard follows from the protocol and was not tried.

### F-007 · Medium · Names chosen by a space's owner look like the user's own

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-02
- **Location:** `crates/frt-shell/src/prompt.rs:107`

**Issue.** The contract has User, Owner and Itself, and "the UI service shows the difference" (plans/broker_b4_plan.md:171). User and Owner are drawn identically. An invited space that its owner calls "Private notes" cannot be told from the user's own when choosing spaces or reading paths. Latent for now: this broker sends only `Itself` (crates/frt-broker/src/names.rs:35-63). The settings and start page ignore `by` completely (crates/frt-shell/src/settings.rs:143,296,306), so apps' own names stand there unquoted today.

**Evidence.** SpaceName.by → name() → space_name() → spaces() and path_text().

All places: crates/frt-shell/src/prompt.rs:107-113

**Fix.** Mark Owner names, and use app_name() in the settings.

**Test.** The three origins give three texts.

**At HEAD.** Still present (crates/frt-shell/src/prompt.rs:122)

**Checked.** `User` and `Owner` give the same text (prompt.rs:110). It has no effect yet, because the broker sends only `Itself`.

### F-008 · Medium · Half of the settings moved out of the phase

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-06, R-08
- **Location:** `crates/frt-shell/src/settings.rs:17`

**Issue.** Members of spaces, network, own name and devices are missing. The commit rewrites plan item 6 to say that they come with phase G. The results admit it, but section 11 (F-010) was not extended: it lists devices, but no network setting and no own name. Those can get lost.

**Evidence.** View has only Start, Settings, App and Paths; plans/ui_u2_plan.md item 10.6 against section 11.

All places: crates/frt-shell/src/settings.rs:17-23

**Fix.** Add these items and their exit check to phase G.

**Test.** Open each settings page with the stand-in.

**At HEAD.** Still present (crates/frt-shell/src/settings.rs:17; section 11 unchanged)

**Checked.** `View` has four pages (settings.rs:17-23). The plan now says that the others come with phase G, but the list of phase G names neither the network nor the own name.

### F-009 · Low · Path sentences do not say who sees the source

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-04
- **Location:** `crates/frt-shell/src/prompt.rs:141`

**Issue.** "Data from Private notes could reach Eva" lacks "(only you)", the contrast that the user has to judge. Disclosed as open.

**Evidence.** `Path` has no audience for `from` (crates/frt-broker/interfaces/shell.frt:34-41).

**Fix.** Add it to `Path`.

**Test.** The exact sentence of the plan.

**At HEAD.** Still present (crates/frt-shell/src/prompt.rs:153)

### F-010 · Low · Leftover scrolling counts as having read the page

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-03
- **Location:** `crates/frt-shell/src/input.rs:601`

**Issue.** The user scrolls a list when a long prompt appears. The remaining wheel events scroll the prompt to its end within the first 500 ms. "Allow" then becomes active, with the title already out of view.

**Evidence.** on_wheel → scroll → look() raises `seen` (crates/frt-shell/src/prompt.rs:545-558) without a time check → is_active (446-450).

All places: crates/frt-shell/src/input.rs:601-610

**Fix.** Ignore scrolling until is_ready().

**Test.** Wheel to the end at 100 ms; "Allow" stays inactive.

**At HEAD.** Still present (crates/frt-shell/src/input.rs:601)

### F-011 · Low · No test checks that the settings show the installed app

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-08
- **Location:** `crates/frt/tests/desk.rs:439`

**Issue.** The results claim "and the settings show the app" (plans/ui_u2_results.md:264). The test ends with `click(2); broker.shutdown();` and asserts nothing about that page. The paths page is opened by no test, and the stand-in always sends `rights: vec![]` (crates/frt-shell/tests/setup/mod.rs:112). An empty page would pass.

**Evidence.** until(is_open("Settings")) → click(2) → end.

All places: crates/frt/tests/desk.rs:439-440

**Fix.** Assert on lines of the page.

**Test.** Name, limits, one right and one path are visible.

**At HEAD.** Still present (crates/frt/tests/desk.rs:449)

### F-012 · Low · Refusing buttons leave the page in narrow windows

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-02
- **Location:** `crates/frt-shell/src/prompt.rs:709`

**Issue.** Buttons are placed from the right without a limit. Windows may be 204 points wide (crates/frt-shell/src/layout.rs:19,384-388), so the page is 172. "Allow" is visible, "Refuse" is cut and "Not now" lies outside. Escape still works.

**Evidence.** Place() (533-538) → `right` becomes negative (719-723).

All places: crates/frt-shell/src/prompt.rs:709-724

**Fix.** Put the buttons below each other if they do not fit.

**Test.** At the smallest window, all of them lie inside place().

**At HEAD.** Still present (crates/frt-shell/src/prompt.rs:773)

### F-013 · Low · A double click revokes a right without real confirmation

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell+frt-ui+frt+tests-desk` / R-06
- **Location:** `crates/frt-shell/src/settings.rs:331`

**Issue.** "Really take it away?" appears on the same line as "Take this away". A double click presses both, and the grant is gone "for good".

**Evidence.** click_line rewrites the page at once (crates/frt-shell/src/service.rs:453-479); is_double is ignored for lines (crates/frt-shell/src/input.rs:504).

All places: crates/frt-shell/src/settings.rs:331-335

**Fix.** Ignore the second click of a double click, or put the confirmation elsewhere.

**Test.** Two clicks 50 ms apart keep the grant.

**At HEAD.** Still present (crates/frt-shell/src/settings.rs:331)

**Seams between subsystems.** The broker binds an offer to everything in its state, and the UI service writes to the same state while its page is open. Neither side does anything wrong alone (F-001). The contract says that no list means all spaces, also later ones, but the page does not pass that on to the user (F-005). No test notices F-001: the stand-in for the UI service in the tests of the broker never saves a layout, and the test on a real desktop opens the window and waits for its page before it installs (crates/frt/tests/desk.rs:390-404).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker`: F-001 (Installing fails after yes if a window layout was saved meanwhile)
- `sub:frt-shell+frt-ui+frt+tests-desk`: F-008 (Half of the settings moved out of the phase); F-009 (Path sentences do not say who sees the source)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-002 (`install` waits up to a day without a desktop, and blocks shutdown)
- `dom:security`: F-003 (The page can hide a way that appears while the user reads); F-005 (Install page hides that access is unlimited when no space exists); F-007 (Names chosen by a space's owner look like the user's own)
- `sub:frt-shell+frt-ui+frt+tests-desk`: F-004 (A layer moved from a popup to its pane disappears); F-006 (Opening or closing a popup swallows the release of held keys); F-010 (Leftover scrolling counts as having read the page); F-012 (Refusing buttons leave the page in narrow windows); F-013 (A double click revokes a right without real confirmation)
- `dom:testing`: F-011 (No test checks that the settings show the installed app)

## 6. High-leverage tests to add

1. `Broker::install` on an empty home with the real UI service and without `open_ui` before it. This finds A.
2. While the page is open: resize a window, start and close an app, revoke a foreign grant, add a member. Each time, the user's yes counts, or a new page appears.
3. Property: for random manifests and answers, the rights after `accept` are exactly the lines that were chosen, and every right that `accept` stores has a line on the page.
4. Property: random commits that move layers between the pane and up to 3 popups. The desktop's picture equals a fresh `arrange`, and every replaced buffer is released.
5. Every key-down has one key-up or a loss of focus, for random orders of keys, popup open/close and prompts.
6. For random `Install` prompts: every choice that yes() returns, including "all spaces", appears as text on the page.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- Whether the page says that an app may use all future spaces if the database has no space yet. The line about "Everywhere" seems to be drawn only if there are spaces (crates/frt-shell/src/prompt.rs): other slice.
- Nothing was run, so A was found by reading only.
- No test was run, neither the desktop tests on GNOME nor the others.
- write_pages wraps up to 1,000 paths on the only UI thread, also at each new width (crates/frt-shell/src/settings.rs:172-187). It may stall all windows; not measured.
- If the desktop closes a popup just as the app opens one in it, stricter desktops may answer with a protocol error, which ends the UI service. Depends on the compositor.
