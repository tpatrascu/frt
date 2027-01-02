# Audit of `522842d` · ui: text gets letters from all fonts of the app

Commit of 2027-01-01, range `522842d^..522842d`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit adds every font of the app to the fallbacks of all scripts, so Japanese letters and emoji no longer show boxes. It does this for the fonts at the start and for later ones, and the UI service uses the same list of scripts. F-001 of `0b60cd0` is corrected. One small gap remains: a font that an app registers after its first frame does not change what is already on the screen F-001. F-001 is still open today in part.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | A font registered after the first frame does not change visible text | `crates/frt-ui/src/host.rs:408` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ui` | `crates/frt-ui/src/host.rs` (20), `crates/frt-ui/src/paint.rs` (25), `crates/frt-ui/tests/toolkit.rs` (34) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `0b60cd0` (High) is corrected completely, for every way that the finding names: Fonts for other scripts are loaded but never used for text | Met | — | crates/frt-ui/src/host.rs:330-338 registers each font and appends its families; crates/frt-ui/src/paint.rs:53 adds them for all scripts |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Partial | F-001 | The message also names fonts that an app registers later. They work for text that is drawn afterwards |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `letters_that_the_first_font_lacks_come_from_the_others` in crates/frt-ui/tests/toolkit.rs compares the first font alone with both fonts, and fails without the fallbacks |

## 4. Canonical findings

### F-001 · Low · A font registered after the first frame does not change visible text

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-ui` / R-02
- **Location:** `crates/frt-ui/src/host.rs:408`

**Issue.** `register_font` adds the font and lets Masonry lay out everything again. It marks nothing as dirty. `FrameDriver::on_frame` draws only dirty parts and renewed rows, so the boxes stay until the text changes for another reason.

**Evidence.** crates/frt-ui/src/host.rs:408-411 → `needs_redraw` is set → `on_frame` in crates/frt-ui/src/frame.rs composes with an empty `DirtyRectTracker` and no renewed row → nothing is drawn. The new test registers the font before it draws. In the repository only tests call `register_font`.

**Fix.** Let the driver offer `register_font`, and call `draw_again` there.

**Test.** Draw a label and a list row with Japanese letters with only the first font. Register the second font, draw a frame, and compare with a full redraw.

**At HEAD.** Still present in part (crates/frt-ui/src/host.rs:415). Since `479229b` the base layer is drawn again if nothing else is dirty, but rows of lists keep their boxes.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ui`: F-001 (A font registered after the first frame does not change visible text)

## 6. High-leverage tests to add

- The test named in F-001.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The tests were not run. The new one needs `unifont_jp.otf` on the computer.
