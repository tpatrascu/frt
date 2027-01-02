# Audit of `16f6547` · ui: a new letter does not cost a whole frame

Commit of 2027-01-01, range `16f6547^..16f6547`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass**

The project now uses a changed copy of `vello_cpu` 0.4.0 whose atlas has pages of 512 x 512 pixels instead of 4096 x 4096. A frame with a new letter now processes 64 times fewer pixels for each page that it touches. F-001 of `d570f82` is corrected, and the measurements now have both missing cases and the maximum. The copy differs from the original only in these numbers, the README and the removed examples. I found no defect.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (2), `Cargo.toml` (2) | R-01 to R-03 |
| `sub:frt-sim` | `crates/frt-sim/examples/ui_times.rs` (122) | R-01 to R-03 |
| `sub:frt-ui` | `crates/frt-ui/tests/ime.rs` (51) | R-01 to R-03 |
| `sub:docs` | `plans/ui_u1_results.md` (17), `specs/frt_ui.md` (5) | R-01 to R-03 |
| `sub:vello_cpu` | 44 files in `third_party/vello_cpu` (14421) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the findings that the commit wants to correct, and its message.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | F-001 of `d570f82` (High) is corrected completely, for every way that the finding names: Each frame with a new glyph processes the whole 64 MiB atlas page | Met | — | third_party/vello_cpu/src/render.rs sets the page size, and third_party/vello_cpu/src/text.rs gives the same size to the allocator, with up to 64 pages. Only pages with new letters are processed. Cases 1d and 1e in crates/frt-sim/examples/ui_times.rs measure what the finding asks for |
| R-02 | What the message says is true, and the change breaks nothing that worked before (callers, other users of the changed code, limits for honest use) | Met | — | A letter that is larger than a page, or that finds no place, is drawn without the atlas. Regions of removed letters are cleared on their own page. plans/ui_u1_results.md corrects the old claim |
| R-03 | The new tests fail without the correction and do not pass by accident. Specifications and results that describe the changed behaviour are still true | Met | — | `the_renderer_is_the_one_that_was_changed` in crates/frt-ui/tests/ime.rs fails with the original. `many_letters_look_the_same_as_in_a_new_atlas` compares the pixels over several pages and removals |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

- Measure a frame at 4K and scale 2 in which a whole page of text with new letters appears, because then many pages are processed at once.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Nothing was built or run.

**Not verified:**

- I did not repeat the measurements. The numbers come from plans/ui_u1_results.md.
