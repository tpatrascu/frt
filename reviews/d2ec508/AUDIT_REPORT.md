# Audit of `d2ec508` · broker b2 phase C: safe unpacking and read-only cleanup (frt-package)

Commit of 2026-12-26, range `d2ec508^..d2ec508`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 2 Low

Packages are unpacked into a folder of their own, checked completely, and moved into place in one step. Links, special files and paths out of the folder are refused.

Removing a package deletes it under its final name. If this stops halfway, the rest is later taken for a complete installation (F-001). The path is reachable at HEAD.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Half-removed package folder is later accepted as a complete installation | `crates/frt-package/src/unpack.rs:193` |
| F-002 | Low | Staging folder leaks when opening it fails after creation | `crates/frt-package/src/unpack.rs:958` |
| F-003 | Low | Disk-full test fails the reader, never the staging write | `crates/frt-package/tests/unpack.rs:786` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-package` | `crates/frt-package/Cargo.toml` (4)<br>`crates/frt-package/src/lib.rs` (7)<br>`crates/frt-package/src/unpack.rs` (1445)<br>`crates/frt-package/tests/unpack.rs` (987)<br>`crates/frt-package/tests/unpack_sandbox.rs` (219) | R-01, R-02, R-03, R-04, R-05, R-06, R-07 |

## 3. Requirement compliance matrix

Source: plans/broker_b2_plan.md, section "7. C — Unpacking", as of d2ec508^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `apps/.staging-<random>` (random bytes from `getrandom`) with mode `0700` on the same file system as `apps/` (`0700`). Walk every directory component one by one with `mkdirat` + `openat(..., O_RDONLY \| O_DIRECTORY \| O_NOFOLLOW \| O_CLOEXEC)` and create files with `openat(O_CREAT \| O_EXCL \| O_NOFOLLOW \| O_WRONLY \| O_CLOEXEC | `sub:frt-package` | Met | — | src/unpack.rs:930-973 (128-bit random name, 0700), :421-469 (`mkdirat` + `openat` with `O_NOFOLLOW` per component), :543-546 (leaf with `O_CREAT |
| R-02 | Stream each entry from `verify.rs` step 5 straight into its file. A wrong hash, a full disk or any error removes the whole staging folder. | `sub:frt-package` | Partial | F-002, F-003 | src/unpack.rs:577-590, :677, :698-708 stream entries and clean up through a guard. One failure before the guard exists leaks the folder. Disk full is not tested on the writing side |
| R-03 | Set modes via `fchmod` (files first: `0555` for `bin/app`, `0444` for everything else; directories bottom-up to `0555`, staging root last). Batch-sync files (`fdatasync`) and directories (`fsync`). | `sub:frt-package` | Met | — | src/unpack.rs:347-361 (files), :381-408 (directories, deepest first), :410-411 (staging root last), :609-623 and :365-379 (files beyond 256 descriptors) |
| R-04 | On acceptance, rename the staging folder to `apps/<hash>`. If `rename` fails with `EEXIST` or `ENOTEMPTY`, `apps/<hash>` already exists with identical contents by construction, so delete the staging folder. `fsync` `apps/`. | `sub:frt-package` | Partial | F-001 | src/unpack.rs:155-217 does what the plan says. "Identical contents by construction" does not hold after an interrupted in-place removal |
| R-05 | Write a dedicated `remove_readonly_tree` helper that walks top-down `chmod 0700` on directories before unlinking (since Linux returns `EACCES` when unlinking inside `0555` directories). Use it on unpack failure, `decline`, and at every broker start to delete `.staging-*` and every `apps/<hash>` that no installed version refers t | `sub:frt-package` | Met | F-001 | src/unpack.rs:840-870, :877-928, :985-1053. Used on failure (:649-655), on decline and drop (:220-232). The call at broker start belongs to phase F and is present at HEAD (crates/frt-broker/src/install.rs:650-652) |
| R-06 | Exit check: A symlink planted at a leaf file OR at an intermediate directory (`bin -> /tmp/...`) in a staging folder is not followed. Every failure leaves no staging folder (even after partial `chmod`). The installed folder and its files cannot be written by the user's own processes without `chmod`, `remove_readonly_tree` deletes them cleanly, and the app sees them read-only at `/app`. | `sub:frt-package` | Partial | F-002 | Links: tests/unpack.rs:411-590. Partial chmod: src/unpack.rs:1397-1419. No writing without chmod: tests/unpack.rs:230-292. `/app` read-only: tests/unpack_sandbox.rs:35-106. "Every failure leaves no staging folder" has the gap in B |
| R-07 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d2ec508^:plans/broker_b2_plan.md`) | `sub:frt-package` | Met | — | The commit changes no plan or spec. A results document does not exist yet; the plan puts it in phase H |

## 4. Canonical findings

### F-001 · Medium · Half-removed package folder is later accepted as a complete installation

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-package` / R-04, R-05
- **Location:** `crates/frt-package/src/unpack.rs:193`

**Issue.** `remove_readonly_tree` deletes `apps/<hash>` in place, under its final name. If it fails partway, a non-empty `apps/<hash>` with missing files remains. Example: `manifest.toml` is already unlinked, then opening `bin` gives `EMFILE`, or a call gives `EIO`. The next `commit()` of the same package gets `ENOTEMPTY`, checks only that the target is a directory, deletes the freshly verified staging copy, and returns `Ok` with `already_existed: true`. The caller then records a damaged package as installed. Start-up cleanup keeps it, because it is now referenced.

**Evidence.** :1035 unlinks some entries → :1021-1024 (or :1068-1070) returns the error → :858 returns before `rmdir`, so the name stays → later `commit` :173 gives `ENOTEMPTY` → :197-198 checks only `S_IFDIR` → :203 deletes the good copy → :206 `Ok`.
This commit has no caller outside its tests. At HEAD the path is reachable within one broker run: after a failed accept, crates/frt-broker/src/install.rs:925-926 removes the target in place and passes the error on. The next accept of the same file finds `existed == true` (:872) and commits at :883. A broker killed during removal is not affected, because the next start cleans up before any commit.

All places: src/unpack.rs:193-212 (with :840-870 and :1011-1050)

**Fix.** Before deleting, rename `apps/<hash>` to a fresh `.staging-<random>` name inside `apps/`, then remove that. A folder with a hash name is then always complete, and leftovers fall under the existing cleanup.

**Test.** Install a package, delete `bin/app` from `apps/<hash>` to imitate a stopped removal, commit the same package again, and require an error or a complete tree. For the fix itself, make removal fail after the first unlink and assert that `apps/<hash>` no longer exists.

**At HEAD.** Still present (src/unpack.rs:193-212, crates/frt-broker/src/install.rs:925-926)

### F-002 · Low · Staging folder leaks when opening it fails after creation

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-package` / R-02, R-06
- **Location:** `crates/frt-package/src/unpack.rs:958`

**Issue.** `create_staging_dir` creates the folder, then opens it and sets its mode. The cleanup guard is built only after the function returns. If the process has no free descriptor, `mkdirat` succeeds (it needs none) and `openat` fails with `EMFILE`. The error is returned and an empty `apps/.staging-<random>` stays until the next broker start. Each retry adds another. This breaks "every failure leaves no staging folder".

**Evidence.** `unpack_reader_inner` :676 → :943 `mkdirat` ok → :958 `openat` `EMFILE` → `?` at :964 → return before `StagingCleanupGuard::new` at :677.

All places: src/unpack.rs:958-965

**Fix.** Call `unlinkat(apps_fd, name, AT_REMOVEDIR)` on both error paths after `mkdirat`, or build the guard right after `mkdirat`.

**Test.** In a child process, set the soft `RLIMIT_NOFILE` so that only the descriptor for `apps/` still fits, call `unpack_reader`, and assert an error and an empty `apps/`.

**At HEAD.** Still present (src/unpack.rs:958-965)

### F-003 · Low · Disk-full test fails the reader, never the staging write

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-package` / R-02
- **Location:** `crates/frt-package/tests/unpack.rs:786`

**Issue.** The case labelled "simulated ENOSPC / disk failure" returns `ENOSPC` from the package reader. No test makes `write`, `fdatasync` or `fsync` in staging fail through `unpack_reader`. The link and `O_EXCL` tests drive `UnpackSink` on a hand-made folder, without the cleanup guard. If someone ignored the result of `fdatasync_retry` at src/unpack.rs:360 or :378, where a full disk can show up with delayed allocation, every test would still pass.

**Evidence.** `FailingReader::read` → `read_some` (src/verify.rs:228) → `PackageError::Io`. `UnpackSink::write_chunk` (src/unpack.rs:584) never returns an error in any test.

All places: tests/unpack.rs:786-795 (reader at :728-742)

**Fix.** Add a test with a real write error.

**Test.** In a child process, ignore `SIGXFSZ`, set `RLIMIT_FSIZE` to 64 KiB, unpack a package with a 200 KiB asset, and expect `PackageError::Sink` for that path and an empty `apps/`.

**At HEAD.** Still present (tests/unpack.rs:786-795)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-package`: F-001 (Half-removed package folder is later accepted as a complete installation); F-002 (Staging folder leaks when opening it fails after creation)
- `dom:testing`: F-003 (Disk-full test fails the reader, never the staging write)

## 6. High-leverage tests to add

1. Fault injection over the whole life of a package: fail the n-th system call (open, mkdir, write, chmod, sync, unlink) for every n during unpack, commit and remove. After each run, no `.staging-*` remains, and every folder with a hash name is byte-identical to the package.
2. The `RLIMIT_NOFILE` sweep from B: run unpacking with 0 to 300 free descriptors. Each run either succeeds completely or leaves `apps/` empty.
3. Differential test of the descriptor cap: unpack the same random package with caps 0, 1, 256 and "all", and compare paths, modes and contents. Then replace a closed overflow file with another regular file before `finalize` and expect an error from the `(dev, ino)` check (src/unpack.rs:369-377), which no test reaches today.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Durability of file modes after a power loss: files get `fchmod`, then only `fdatasync` (as the plan says), which does not promise to persist the mode. The later `fsync` of the directories probably covers it on ext4, XFS and btrfs. Not tested.
- Durability of `apps/` itself: `ensure_apps_dir` (src/unpack.rs:762) creates it without syncing its parent. I did not check whether the state file's own sync always covers this.
- Files beyond the 256-descriptor cap are closed before `fdatasync` and opened again. A writeback error in between could be lost if the kernel evicts the inode. I could not confirm this by reading.
- `cleanup_apps_dir` stops at the first entry it cannot remove (src/unpack.rs:911), and at HEAD this makes the broker's start fail (crates/frt-broker/src/install.rs:651-652). I found no realistic way for such an entry to appear without manual action as root.
- No tests were run (read-only review).
