# Audit of `cef2673` · ui: a field keeps what the user writes, and only that

Commit of 2027-01-01, range `cef2673^..cef2673`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 1 Low

The host now remembers what the user has written into each field, so it can recognise an older text that comes back from the app. An empty text after Enter works, and a reused row starts with an empty field. F-001 of `75db1bc` is corrected. F-002 of `ab0fac0` is corrected only in part. An app often cannot put back an earlier text after Escape F-001. For a column of a live row it cannot refuse an edit at all F-002. All three findings are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The app cannot restore a text that the user has passed through | `crates/frt-ui/src/host.rs:678` |
| F-002 | Medium | An edit that the app refuses stays in the field of a row | `crates/frt-ui/src/list.rs:1339` |
| F-003 | Low | Letters written right after Enter can be lost | `crates/frt-ui/src/host.rs:646` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/binding.rs` (24), `crates/frt-ui/src/frame.rs` (15), `crates/frt-ui/src/host.rs` (66), `crates/frt-ui/src/list.rs` (20), `crates/frt-ui/tests/toolkit.rs` (110) | R-01 to R-04 |
| `sub:docs` | `specs/frt_ui.md` (2) | R-01 to R-04 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-002 of `ab0fac0` (High) is corrected completely, for every way that the finding names: A bound text input overwrites typed text and cannot be cleared | Partial | F-001, F-002, F-003 | The echo and the empty text after Enter work (crates/frt-ui/src/host.rs:672-690, crates/frt-ui/src/binding.rs:823-829). Cancelling and refusing do not |
| R-02 | F-001 of `75db1bc` (High) is corrected completely, for every way that the finding names: Text typed in one row appears in another row and is saved there | Met | — | crates/frt-ui/src/list.rs:1280-1286 calls `show_text` with an empty text and `is_other_row` for each slot that gets another row |
| R-03 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Partial | F-001 | The message says that any other text counts, also the same one if the app sets it again. This is not true for a text that the user has passed through |
| R-04 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Partial | F-001 | Both old cases have a test that fails without the correction. Rule 1 in specs/frt_ui.md:114 promises more than the code does |

## 4. Canonical findings

### F-001 · Medium · The app cannot restore a text that the user has passed through

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ui` / R-01, R-03, R-04
- **Location:** `crates/frt-ui/src/host.rs:678`

**Issue.** `show_text` takes a value for an echo if the user has written exactly this text since the last reset. The list of these texts is only emptied on Enter. It stays after Escape and after a shortcut.
Example: a field shows "hello", and the app only listens to Enter and Escape. The user types "X", deletes it, types "Y" and presses Escape. The app sets "hello" again, but the field keeps "helloY".
The same happens with a draft that is "": the user types "a", deletes it, writes "Buy milk" and sends it with a shortcut. The app sets "", and the field stays full.

**Evidence.** `remember_typed` (crates/frt-ui/src/host.rs:636-651) handles only `Changed` and `Entered` → `typed` contains "helloX", "hello", "helloY" → `set_frame_state` queues the value → crates/frt-ui/src/binding.rs:823-829 calls `show_text` → crates/frt-ui/src/host.rs:678-683 finds "hello" in the list and returns without a change.

**Fix.** Empty the list on `Cancelled` too. Treat a value that equals the last bound value and is set again as a command of the app, and never as an echo.

**Test.** In `a_field_keeps_what_the_user_writes_and_shows_what_the_app_wants`, type a letter, delete it, type another one, press Escape and set the old text. The field has to show the old text.

**At HEAD.** Still present (crates/frt-ui/src/host.rs:678).

**Checked.** I ran the first example in a copy of `dfeb65f` outside the repository. The field shows "hello", the user types "X", deletes it, types "Y" and presses Escape, and the app sets "hello". The field still shows "helloY".

### F-002 · Medium · An edit that the app refuses stays in the field of a row

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-ui` / R-01
- **Location:** `crates/frt-ui/src/list.rs:1339`

**Issue.** F-002 also says that an app cannot refuse an edit by keeping the old value. This is corrected only for frame state. For a field that is bound to a column of a live row, nothing changes in the row, so no binding runs. Even a complete snapshot with the old value is skipped, because the binding compares it with its own last value. The user sees a title that was never saved, until the row changes or its slot gets another row.

**Evidence.** crates/frt-ui/src/list.rs:1339 skips if `last_value == new_val` and never asks `field_shows`. crates/frt-ui/src/binding.rs:768 passes `false` for `is_set_again` if a table has changed.

**Fix.** Compare a text field with the text that it shows whenever its binding runs. Give the app a way to reset the field of a row, for example by key.

**Test.** Type into the title of a row, answer with a snapshot that has the old title, and expect the old title in the field.

**At HEAD.** Still present (crates/frt-ui/src/list.rs:1346, crates/frt-ui/src/binding.rs:829).

### F-003 · Low · Letters written right after Enter can be lost

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ui` / R-01
- **Location:** `crates/frt-ui/src/host.rs:646`

**Issue.** Enter empties the list of written texts. If the app saves each change in the store, texts from before Enter can still be on their way. They are not known anymore, so the next one replaces the text and moves the caret to the end. Letters that the user has written since Enter disappear, at least until their own echo arrives.

**Evidence.** crates/frt-ui/src/host.rs:646-648 removes the list → a bundle with the text from before Enter reaches `show_text` → no entry is found → `reset_text` at crates/frt-ui/src/host.rs:684-688.

**Fix.** Keep the texts from before Enter as known echoes, but let a text that the app sets on purpose win.

**Test.** Type "ab", press Enter, type "c", then deliver a bundle with "ab". The field has to keep "abc".

**At HEAD.** Still present (crates/frt-ui/src/host.rs:646).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-001 (The app cannot restore a text that the user has passed through); F-002 (An edit that the app refuses stays in the field of a row); F-003 (Letters written right after Enter can be lost)

## 6. High-leverage tests to add

- The tests named in the findings.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing was built or run.

A test for F-001 was run in a copy of `dfeb65f` outside the repository, with `cargo test -p frt-ui --test toolkit`. It shows what the finding describes.

**Not verified:**

- I did not check how an input method reacts if the app resets the text during a composition.
