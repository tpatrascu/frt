# Audit of `60df082` · server: the folder for the data can be relative

Commit of 2027-01-01, range `60df082^..60df082`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The commit makes the folder for the data absolute before the server locks itself in. That removes the cause of F-001 in `reviews/fea2391`: the command of the page and a start without options both work. All paths of the server come from this one folder, so nothing is resolved later against another one. The new test uses the real program in its sandbox and fails without the correction. One small edge case is left: in a very deep folder the start still fails (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | In a very deep folder, the server cannot open its admin socket | `crates/frt-server/src/main.rs:306` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-server` | `crates/frt-server/src/main.rs` (5), `crates/frt-server/tests/operation.rs` (29) | R-01 to R-03 |

## 3. Requirement compliance matrix

Source: the message of the commit, and F-001 of reviews/fea2391.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | The server starts with a relative folder, also in the sandbox and with the way of installing in docs/server.md | Met | F-001 | `std::path::absolute` comes first in `run_server` (crates/frt-server/src/main.rs:304-307), before the folders, the socket and the sandbox. The service and the container use absolute folders |
| R-02 | No path is resolved against another folder later | Met | — | `mailbox_dir`, `connlog_dir`, `server_key_path` and `admin_socket_path` are all made from `data_dir` (crates/frt-server/src/config.rs:176-193). The commands for accounts do not lock themselves in, and use the folder in which they are called |
| R-03 | A test fails without the correction | Met | — | `the_program_alone_works_in_the_current_folder` (crates/frt-server/tests/operation.rs:82) waits for `LISTENING`, with `./data` and without options. Without the correction, the program ends before that |

## 4. Canonical findings

### F-001 · Low · In a very deep folder, the server cannot open its admin socket

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-server` / R-01
- **Location:** `crates/frt-server/src/main.rs:306`

**Issue.** The path of a Unix socket may have at most 107 bytes. Until now a relative folder gave the short path `./data/admin.sock`. Now it contains the whole current folder. If that one has more than 91 bytes, `./frt-server run --data-dir ./data` ends with an error about `SUN_LEN`. Without options, 80 bytes are the limit. The message names `admin.sock`, but not the cause. An absolute folder always had this limit.

**Evidence.** `cfg.data_dir` becomes absolute (crates/frt-server/src/main.rs:306), and `bind_admin_socket` gets the path made from it (main.rs:315-316). It calls `StdUnixListener::bind` with this path (crates/frt-server/src/admin.rs:55), and the standard library refuses longer ones.

**Fix.** If the path is too long, say so, and name a shorter folder as the way out. Or bind the socket with the relative path, before the folder becomes absolute.

**Test.** Start the program with `--data-dir ./data` in a folder whose path has 120 bytes.

**At HEAD.** Still present (crates/frt-server/src/main.rs:306).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-server`: F-001 (In a very deep folder, the server cannot open its admin socket)

## 6. High-leverage tests to add

- After the start with `./data`, run `frt-server account new --data-dir ./data` in the same folder. It must reach the running server.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- I did not start the program. That fdb no longer asks for the current folder follows from the absolute path and from the evidence in `reviews/fea2391`.
