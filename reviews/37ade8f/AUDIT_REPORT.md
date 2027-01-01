# Audit of `37ade8f` · deps: update fdb to c7646b8

Commit of 2027-01-01, range `37ade8f^..37ade8f`. Line numbers refer to this commit unless noted. HEAD is `7489f99`.

## 1. Executive summary and verdict

**Pass**

The commit changes only `Cargo.lock`. The new revision of `fdb` brings faster first rows from tables in several parts and a better order for outer joins. All tests of the store and 1,800 short random runs pass with it, and I found no problem.

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (+8 −8) | R-01, R-02 |

## 3. Requirement compliance matrix

Source: the message of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | The project uses `fdb` `c7646b8` | `sub:deps` | Met | — | `Cargo.lock:1228`, and the three other crates of `fdb`. The revision is three commits after the one before |
| R-02 | Nothing in FRT had to change for it | `sub:deps` | Met | — | nothing else is changed, and everything builds and passes, see section 7 |

## 4. Canonical findings

None.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

Nothing.

## 6. High-leverage tests to add

None beyond those that are there.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator. `fdb` itself was not reviewed. The three commits between the two revisions are a plan, the first rows from several parts of a table, and the order of outer, semi and anti joins.

The checks ran with the code of `7489f99`, which uses the same revision of `fdb`.

| Check | Result |
| --- | --- |
| `cargo test --release -p frt-store` | 299 pass, 3 are ignored |
| `frt-sim --test apps`, `statements`, `twins` and `live`, 300 runs each with `fdb` | pass |
| `frt-sim --test app-views` and `app-table`, 300 runs each in memory | pass |

All runs use the seeds 880200 to 880499. `live` did not finish its 300 runs within the seven minutes that I had given it. The same seeds in twelve parts all pass, with about 1.4 seconds for each run, so it was only slow.

**Not verified:**

- The Windows part of the change. Three packages (`errno`, `rustls-platform-verifier`, `tempfile`) now use the older `windows-sys` 0.52.0 instead of 0.61.2. The message does not say so. `cargo update` has chosen it, both are allowed, and FRT is not built for Windows yet.
- The 20,000 and more random runs of the plans. Only the user starts long runs.
