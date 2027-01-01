# Audit of `bc42a75` · server o1 phase B: mailbox server program, Profile::Server sandbox and fair use (frt-server)

Commit of 2026-12-29, range `bc42a75^..bc42a75`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 8 High, 11 Medium, 5 Low

The server stores pieces safely before it answers, and its sandbox limits files and programs. It does not hold what the results promise about fair use. A stranger can use up its memory with requests that never end (F-006), a member can block an account by not reading the answers (F-005), one full account locks devices out of others (F-007), and downloads are practically not limited (F-008). Deleted pieces never free disk space (F-001), each confirmation writes the whole piece again (F-002), and all payloads are kept in memory (F-003). Nothing of this has changed since.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Deleted pieces never free disk space | `crates/frt-server/src/disk.rs:388` |
| F-002 | High | Each Done rewrites the whole piece on disk | `crates/frt-server/src/disk.rs:345` |
| F-003 | High | The server keeps every stored payload in memory | `crates/frt-server/src/engine.rs:480` |
| F-004 | High | A failed commit is silent and can later become Ok | `crates/frt-server/src/engine.rs:1139` |
| F-005 | High | Unread responses hold in-flight permits forever and block an account | `crates/frt-server/src/node.rs:447` |
| F-006 | High | Unfinished requests exhaust server memory without any authorization | `crates/frt-server/src/node.rs:382` |
| F-007 | High | One account at its connection cap locks out other accounts' devices | `crates/frt-server/src/node.rs:284` |
| F-008 | High | Traffic bucket does not limit downloads or rejected uploads | `crates/frt-server/src/node.rs:382` |
| F-009 | Medium | Server sandbox allows every IP and netlink protocol, not only UDP/TCP | `crates/frt-sandbox/src/bpf.rs:468` |
| F-010 | Medium | Refused connections can fill the disk | `crates/frt-server/src/connlog.rs:130` |
| F-011 | Medium | Every list change rebuilds a server-wide index under lock | `crates/frt-server/src/engine.rs:264` |
| F-012 | Medium | Get takes quadratic time on network threads | `crates/frt-server/src/disk.rs:142` |
| F-013 | Medium | Log maintenance stalls all writes every minute | `crates/frt-server/src/connlog.rs:191` |
| F-014 | Medium | Newly registered devices keep the global unregistered connection slot | `crates/frt-server/src/node.rs:280` |
| F-015 | Medium | Default setup code advertises 0.0.0.0 as the server address | `crates/frt-server/src/main.rs:394` |
| F-016 | Medium | A failed first start never shows the setup code again | `crates/frt-server/src/main.rs:293` |
| F-017 | Medium | Forged Register requests drain another account's request bucket | `crates/frt-server/src/node.rs:396` |
| F-018 | Medium | Exit-check tests prove less than the results document claims | `crates/frt-server/tests/fair_use.rs:147` |
| F-019 | Medium | Server runs unsandboxed without warning on non-x86_64 | `crates/frt-server/src/main.rs:304` |
| F-020 | Low | Locked server can change resource limits of the user's other programs | `crates/frt-sandbox/src/profiles.rs:838` |
| F-021 | Low | Path traversal attack aims at a file that does not exist | `crates/frt-escape/src/attacks.rs:1401` |
| F-022 | Low | Authorization exists twice | `crates/frt-server/src/engine.rs:81` |
| F-023 | Low | Connection counter stays zero and logs are world-readable | `crates/frt-server/src/connlog.rs:64` |
| F-024 | Low | Swallowed setup-code errors, mistyped commands, duplicate authorization | `crates/frt-server/src/main.rs:386` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-escape+frt-sandbox` | `crates/frt-escape/src/attacks.rs` (269)<br>`crates/frt-escape/src/main.rs` (54)<br>`crates/frt-escape/tests/escape.rs` (78)<br>`crates/frt-sandbox/src/bpf.rs` (110)<br>`crates/frt-sandbox/src/bwrap.rs` (6)<br>`crates/frt-sandbox/src/doc_check.rs` (51)<br>`crates/frt-sandbox/src/landlock.rs` (41)<br>`crates/frt-sandbox/src/lib.rs` (45)<br>`crates/frt-sandbox/src/profiles.rs` (175) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:frt-server-1` | `crates/frt-server/Cargo.toml` (26)<br>`crates/frt-server/src/admin.rs` (415)<br>`crates/frt-server/src/bin/frt-box-client.rs` (347)<br>`crates/frt-server/src/client.rs` (217)<br>`crates/frt-server/src/config.rs` (436)<br>`crates/frt-server/src/connlog.rs` (493)<br>`crates/frt-server/src/disk.rs` (954)<br>`crates/frt-server/src/engine.rs` (1406)<br>`crates/frt-server/src/fair.rs` (539)<br>`crates/frt-server/src/lib.rs` (241) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:frt-server-2+glue+frt-box+frt-launch` | `crates/frt-server/src/main.rs` (542)<br>`crates/frt-server/src/node.rs` (490)<br>`crates/frt-server/src/setup.rs` (438)<br>`crates/frt-server/src/wire.rs` (100)<br>`crates/frt-server/tests/crash_200_kills.rs` (411)<br>`crates/frt-server/tests/fair_use.rs` (320)<br>`crates/frt-server/tests/server_protocol.rs` (670)<br>`Cargo.toml` (2)<br>`crates/frt-box/src/account.rs` (12)<br>`crates/frt-box/src/lib.rs` (3)<br>`crates/frt-box/src/shelf.rs` (31)<br>`crates/frt-launch/src/main.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:deps` (low risk) | `Cargo.lock` (2562) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/server_o1_results.md` (34) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/server_o1_plan.md, section "6. B — The server program", as of bc42a75^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`disk.rs`:** three tables in fdb for the mailbox, plus a separate on-disk connection/IP log auto-pruned after the configured retention window (30 days by default, [D9]). `Ok` is sent only after the commit. Puts that arrive together share one. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-001, F-002, F-010, F-013, F-023 | three tables disk.rs:200-249, one commit before replies engine.rs:1105-1124, pruning connlog.rs:219; space never reclaimed |
| R-02 | **First start:** creates the key of the server and shows a code: key, addresses, and a code for the first account. As text and as a QR code in the terminal. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-015, F-016 | main.rs:293, setup.rs:244, lib.rs:109-125 |
| R-03 | **`frt-server account new\|list\|limit\|remove`, plus `CreateAccount`:** invite-only by default (self-hosted); when `open_registration = true` (hosted), `CreateAccount` creates accounts with tight default limits subject to a per-IP signup rate limit and a global free-tier cap ([D5]). Removing an account shows what will be deleted a | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Met | F-024 | admin.rs:106-174 and 296-415, main.rs:469-516, shelf.rs:825-918 |
| R-04 | **Who may do what:** `Register` only with the signature of an account. All else only with a connection key that is on the list of this tag. The check is one function, used by every call. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-024 | behaviour matches, but two gates: shelf.rs:1503 and engine.rs:81 |
| R-05 | **Fair use:** traffic, requests and open connections per account with a bucket each. One account that uses all of its share does not slow down another by more than 10%. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Broken | F-005, F-006, F-007, F-008, F-002, F-014, F-011, F-012, F-017, F-018 | node.rs:284, 382, 447, 470 |
| R-06 | **Sandbox:** the program locks itself after its start with a new `Profile::Server`: its folder, UDP and TCP, no programs, no other files. `frt-escape --server` tests it. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-019 | main.rs:304-312 (x86_64 only); profile itself: other slice |
| R-07 | **Ends at any time.** Nothing is lost that was answered with `Ok`. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-004, F-018 | engine.rs:1139-1153 |
| R-08 | Exit check: Three processes on one computer: server, Ana, Bob, with a small test client. The server is killed 200 times while pieces arrive. Afterwards, every confirmed piece is there. A text search over its mailbox folder for names, titles and keys of persons finds nothing, and expired entries in the separate connection log are pruned automatically. | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-018 | crash_200_kills.rs:232-271 |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show bc42a75^:plans/server_o1_plan.md`) | `sub:frt-escape+frt-sandbox`, `sub:frt-server-1`, `sub:frt-server-2+glue+frt-box+frt-launch` | Partial | F-003, F-018 | server_o1_results.md overstates fair use and kills |

## 4. Canonical findings

### F-001 · High · Deleted pieces never free disk space

- **Severity / Confidence / Category / Slice / Req:** High / high / `perf` / `sub:frt-server-1` / R-01
- **Location:** `crates/frt-server/src/disk.rs:388`

**Issue.** Fdb vacuums only when its host asks, and nothing in frt-server does. Every confirmed, evicted or expired piece stays in `data.pax`. A busy mailbox grows until the disk is full, although its quota looks fine. Deleted ciphertext also stays on disk, and `Get` walks dead index entries.

**Evidence.** engine.rs:1137 → disk.rs:380-392 only checkpoints; fdb docs/OPERATIONS.md:134-190 (explicit call, freed pages reused only after it).

**Fix.** Run `vacuum_step` on the three tables during maintenance.

**Test.** Put and confirm 100 MB twenty times, file size stays bounded.

**Checked.** A search for `vacuum` in `crates/frt-server` finds nothing.

### F-002 · High · Each Done rewrites the whole piece on disk

- **Severity / Confidence / Category / Slice / Req:** High / high / `perf` / `sub:frt-server-1` / R-05
- **Location:** `crates/frt-server/src/disk.rs:345`

**Issue.** The comment at disk.rs:28 says the payload is not rewritten. fdb copies the full row into a new version, including overflow data. In a space with 3 or more devices, one device catching up on 1 GB and sending a single `Done(last)` rewrites up to 1 GB in one transaction on the only writer thread. All other accounts' Puts wait. With F-001, each copy is also permanent.

**Evidence.** shelf.rs:1464-1485 → disk.rs:354 → fdb src/btree/mod.rs:1382 `update_row` → `insert_row(new_vals)` → src/page/pax_leaf.rs `store_varbytes` → `write_overflow`.

All places: crates/frt-server/src/disk.rs:345-359

**Fix.** Keep `done_by` apart from the payload, and split large Dones.

**Test.** Bytes written per Done stay independent of piece size.

**Checked.** disk.rs:354 updates only the column `done_by`. That fdb writes the complete row again was read in fdb and not measured.

### F-003 · High · The server keeps every stored payload in memory

- **Severity / Confidence / Category / Slice / Req:** High / high / `architecture` / `sub:frt-server-1` / R-09
- **Location:** `crates/frt-server/src/engine.rs:480`

**Issue.** `Shelf` holds the bytes of all pieces (shelf.rs:259-265). The default account may store 10 GB; the plan's test computer has 4 GB. An account within its quota gets the server killed for lack of memory. Each restart loads everything again, so it cannot come back. The offline account commands load everything too.

**Evidence.** disk.rs:271-291 → engine.rs:483 → shelf.rs:541-547.

All places: crates/frt-server/src/engine.rs:480-483

**Fix.** Keep only length and hash in `Shelf`, read bytes from fdb.

**Test.** 1 GB stored, resident memory below a fixed limit.

**Checked.** This comes from the shelf of `d54b1a4`, which keeps the bytes of each piece.

### F-004 · High · A failed commit is silent and can later become Ok

- **Severity / Confidence / Category / Slice / Req:** High / medium / `bug` / `sub:frt-server-1` / R-07
- **Location:** `crates/frt-server/src/engine.rs:1139`

**Issue.** After a failed sync, fdb refuses all writes until it is reopened. The server never reopens it, exits or logs; clients only see stream resets. If the reload fails too, line 1142 ignores that and the uncommitted piece stays in `Shelf`. The client's retry finds an identical piece, produces no disk change, and gets `Ok` for something not on disk.

**Evidence.** engine.rs:1142 → shelf.rs:1118-1136 → disk.rs:316-318 → engine.rs:1122. The silent outage is certain; the false `Ok` needs the reload to fail as well.

All places: crates/frt-server/src/engine.rs:1139-1153

**Fix.** Log it and stop the process, or reopen fdb; never continue with an unreloaded shelf.

**Test.** Inject commit and reload failures, retry, expect no `Ok`.

**Checked.** engine.rs:1142 ignores a reload that fails, and the loop goes on with the old shelf. Nothing is written to a log.

### F-005 · High · Unread responses hold in-flight permits forever and block an account

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05
- **Location:** `crates/frt-server/src/node.rs:447`

**Issue.** A hostile member opens 16 `Hello` streams with a QUIC stream window of 0 and keeps the connection alive. All 16 account permits stay taken. Every Put waits forever, and so does the owner's `Register` that would remove that member. Callers without an account share ONE global semaphore, so any stranger can block `CreateAccount` for everybody.

**Evidence.** Permit node.rs:447 → `write_response` :473 → noq send_stream.rs:160 pending → fair.rs:392-396 waits without a timeout.

All places: crates/frt-server/src/node.rs:447, 473

**Fix.** Release the permit after `engine.call`, and put a timeout on the write.

**Test.** 16 zero-window Hellos, then another device's Put must finish.

**Checked.** Two reviewers found this independently. The permit is taken at node.rs:447 and lives until the answer has been written (node.rs:473), which has no time limit. All callers without an account share one semaphore (fair.rs:205, 392).

### F-006 · High · Unfinished requests exhaust server memory without any authorization

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05
- **Location:** `crates/frt-server/src/node.rs:382`

**Issue.** A stranger announces a 4.77 MB frame, sends all but the last byte and waits. There is no read timeout, and buckets are only checked after the full read. 32 streams x 128 connections per IP is about 19 GB.

**Evidence.** node.rs:382 → wire.rs:39-49; config.rs:77-80.

All places: crates/frt-server/src/node.rs:382; crates/frt-server/src/wire.rs:46

**Fix.** Read timeout, small limit for unregistered keys, and a byte budget before reading.

**Test.** Stalled frames must be reset and memory stay bounded.

**Checked.** `read_framed` reserves the announced length before the first byte has arrived (wire.rs:46), and the limits are checked only after `read_request` has returned (node.rs:382, 412).

### F-007 · High · One account at its connection cap locks out other accounts' devices

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05
- **Location:** `crates/frt-server/src/node.rs:284`

**Issue.** A connection needs a free slot in EVERY account that lists its key, and `Register` needs no consent from the keys. Account E lists Bob's key and fills its own 32 slots; Bob is then closed with "connection limit" for his own team too. E must know Bob's key, which any teammate does. It also happens innocently to a person in two teams.

**Evidence.** shelf.rs:921-957 → engine.rs:322-348 → node.rs:280-294.

All places: crates/frt-server/src/node.rs:284; crates/frt-server/src/fair.rs:280-286

**Fix.** Admit if any account has room, and charge only those.

**Test.** E full, Bob on both lists, Bob's Hello works.

**Checked.** Two reviewers found this independently. fair.rs:280 needs room in every account of the key.

### F-008 · High · Traffic bucket does not limit downloads or rejected uploads

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05
- **Location:** `crates/frt-server/src/node.rs:382`

**Issue.** Outbound debit stops at 0 and creates no debt. The next Get needs only its ~100 request bytes, so 500 Gets/s of up to 13.5 MB pass a 20 MB/s limit. Malformed, rate-limited and unauthorized uploads are read but their bytes are never charged.

**Evidence.** All places: crates/frt-server/src/node.rs:382-388, 412-421, 435, 470; crates/frt-server/src/fair.rs:110-114

**Fix.** Allow a negative balance, and charge bytes as they are read.

**Test.** Loop large Gets; throughput stays near `bytes_per_sec`.

**Checked.** Two reviewers found this independently. `debit_saturating` stops at 0 (fair.rs:113), so what is above the balance is never paid.

### F-009 · Medium · Server sandbox allows every IP and netlink protocol, not only UDP/TCP

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-escape+frt-sandbox` / R-06
- **Location:** `crates/frt-sandbox/src/bpf.rs:468`

**Issue.** The filter checks only the first argument of `socket`. Type and protocol are free, and Landlock handles no network rights for this profile. A compromised server can therefore call `socket(AF_INET, SOCK_STREAM, IPPROTO_SCTP)`, use DCCP or ping sockets where the kernel offers them, and open any `AF_NETLINK` protocol instead of only the route one. If the server runs as root, raw sockets and administrative netlink work too, because `apply_server_sandbox` drops no capabilities. The plan allows only UDP and TCP.

**Evidence.** main.rs:306 → lib.rs:152 `apply_server_sandbox` → `build_filter1(Profile::Server)` → bpf.rs:470 tests arg0 only → `lbl_allow`. landlock.rs sets `handled_net = 0` for Server. `attack_server` (attacks.rs:1357-1361) tries only AF_UNIX, AF_VSOCK and AF_PACKET.

All places: crates/frt-sandbox/src/bpf.rs:468-478 (rule used at profiles.rs:702-708)

**Fix.** Also check arg1 (masking `SOCK_NONBLOCK|SOCK_CLOEXEC`) and arg2: `SOCK_DGRAM` with 0/UDP, `SOCK_STREAM` with 0/TCP, and netlink only with `NETLINK_ROUTE`.

**Test.** In `attack_server` and the BPF simulator, SCTP, DCCP, `SOCK_RAW`, ICMP and `NETLINK_NETFILTER` must return `EPERM`.

**At HEAD.** Still present (crates/frt-sandbox/src/bpf.rs:479-486). A later rule for the sync service, `SocketUdpAndRoute`, already checks type and protocol, but Server does not use it.

### F-010 · Medium · Refused connections can fill the disk

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-server-1` / R-01
- **Location:** `crates/frt-server/src/connlog.rs:130`

**Issue.** Each refused attempt writes a line of about 65 bytes, with no size cap. 1,000 attempts/s make about 170 GB in 30 days, on the disk the mailbox needs. The writer thread also opens the file once per event.

**Evidence.** node.rs:229-243 → engine.rs:794 → engine.rs:1117-1119 → connlog.rs:133.

**Fix.** Count refusals per address and minute, cap the log.

**Test.** 100,000 refusals give a bounded file.

**Checked.** The second reviewer adds that `Incoming::retry()` is never used, so the sender address of a refused attempt is not proven, and forged ones can use up the limits of somebody else's address.

### F-011 · Medium · Every list change rebuilds a server-wide index under lock

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-server-1` / R-05
- **Location:** `crates/frt-server/src/engine.rs:264`

**Issue.** Any `PutSpace` rebuilds the maps for all tags and keys of all accounts while holding the write lock that every request needs. One default account may hold 32 x 1,000 keys plus superseded tags, and may send 500 Registers/s. (Duration not measured.)

**Evidence.** engine.rs:1110-1113 → engine.rs:322-349; readers at engine.rs:602 and node.rs:393.

All places: crates/frt-server/src/engine.rs:264-267

**Fix.** Update only the changed tags.

**Test.** Hello latency during Registers with 100,000 keys.

**Checked.** engine.rs:322 builds `key_accounts` and `space_tags` for all accounts again.

### F-012 · Medium · Get takes quadratic time on network threads

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-server-1` / R-05
- **Location:** `crates/frt-server/src/disk.rs:142`

**Issue.** For each row, all earlier rows are summed again. With 4,096 one-byte pieces that is about 8 million steps, twice, per 120-byte request. It runs synchronously on tokio threads.

**Evidence.** node.rs:450 → engine.rs:701-703 → disk.rs:108-149.

All places: crates/frt-server/src/disk.rs:142-148

**Fix.** Running totals, and a blocking pool.

**Test.** Time for 4,096 pieces is about 4 x that for 1,024.

### F-013 · Medium · Log maintenance stalls all writes every minute

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-server-1` / R-01
- **Location:** `crates/frt-server/src/connlog.rs:191`

**Issue.** The writer thread rewrites and syncs up to 31 daily files each minute, though only today's changed. It also reads the whole oldest event file and rewrites it if lines expired.

**Evidence.** lib.rs:169-183 → engine.rs:1072 → connlog.rs:220, 245-272.

All places: crates/frt-server/src/connlog.rs:191-210

**Fix.** Write only changed days, on another thread.

**Test.** 31 days loaded, one request, one file written.

### F-014 · Medium · Newly registered devices keep the global unregistered connection slot

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05
- **Location:** `crates/frt-server/src/node.rs:280`

**Issue.** The slot is chosen once, at connect. After `Register` the connection still counts as unregistered (cap 256) and never against its account. 256 such connections, or two IPs with 128 idle ones, refuse every new device. fair_use.rs:100 hides this by reconnecting.

**Evidence.** All places: crates/frt-server/src/node.rs:280-295

**Fix.** Reassign the guard after Register; time out idle unregistered connections.

**Test.** Cap 1, register, a second new device connects.

### F-015 · Medium · Default setup code advertises 0.0.0.0 as the server address

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-02
- **Location:** `crates/frt-server/src/main.rs:394`

**Issue.** With the default bind and no name, the code contains `0.0.0.0:4433`, which no other device can use, and there is no warning. `account new` also ignores the live server's `--port`/`--name`. Tests always bind 127.0.0.1.

**Evidence.** All places: crates/frt-server/src/main.rs:394; crates/frt-server/src/lib.rs:123

**Fix.** Detect real addresses, or refuse and ask for one.

**Test.** A default-bind code contains no unspecified address.

### F-016 · Medium · A failed first start never shows the setup code again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-02
- **Location:** `crates/frt-server/src/main.rs:293`

**Issue.** `server.key` is written first. If the port is taken or the sandbox fails, the next start has `is_first_start = false`: no first account, no code.

**Evidence.** All places: crates/frt-server/src/main.rs:293; crates/frt-server/src/lib.rs:105-109

**Fix.** Decide by a persisted "setup complete" marker.

**Test.** Occupy the port, fail, restart, expect SETUP_CODE.

### F-017 · Medium · Forged Register requests drain another account's request bucket

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05
- **Location:** `crates/frt-server/src/node.rs:396`

**Issue.** `list.account` is charged before its signature is checked (shelf.rs:926, on the writer). Whoever knows the public account key can make the victim's Puts return `RateLimited`.

**Evidence.** All places: crates/frt-server/src/node.rs:396-398

**Fix.** Verify before attribution, otherwise charge the IP.

**Test.** Forged Registers leave the victim's bucket full.

### F-018 · Medium · Exit-check tests prove less than the results document claims

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-05, R-08, R-09
- **Location:** `crates/frt-server/tests/fair_use.rs:147`

**Issue.** Fair use measures only B's Gets, which bypass the writer, with undisclosed reduced limits. The +250 µs floor allows about 14% at the reported 1.80 ms baseline. B's Puts wait for A's commit (engine.rs:1105) and are never measured. The kill test has 174 confirmations for 200 kills, two thirds of rounds wait only 40 ms, and nothing asserts that a Put was in flight. Searching random ciphertext for `ana`/`bob` fails by chance in about 4% of runs (my estimate).

**Evidence.** All places: crates/frt-server/tests/fair_use.rs:147-158, 242-314; crates/frt-server/tests/crash_200_kills.rs:238, 268, 376-397

**Fix.** Measure B's Puts at default limits, count kills with a Put in flight, use longer search words.

### F-019 · Medium · Server runs unsandboxed without warning on non-x86_64

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-06
- **Location:** `crates/frt-server/src/main.rs:304`

**Issue.** The lock call is compiled out, and no error or message replaces it.

**Evidence.** All places: crates/frt-server/src/main.rs:304-312

**Fix.** Refuse to start, or require an explicit flag.

**Test.** A cfg check that the other branch returns an error.

### F-020 · Low · Locked server can change resource limits of the user's other programs

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `security` / `sub:frt-escape+frt-sandbox` / R-06
- **Location:** `crates/frt-sandbox/src/profiles.rs:838`

**Issue.** `prlimit64` is allowed with any arguments. The app profiles run in bubblewrap with `--unshare-all`, so they see no foreign processes. The server locks itself in place, without a process namespace. If it runs under a normal user account and is taken over, `prlimit(pid, RLIMIT_CPU, {1,1})` can make the kernel kill that user's other programs. This bypasses the Landlock signal scope. A dedicated system user avoids it.

**Evidence.** APP_ENTRIES:534 (`Allow`) → profile_entries(Server):838-846 skips only sendmsg, execve and seccomp → kernel permits it when the IDs match. No `prlimit` attempt exists in frt-escape, although `--host-pid` is passed.

All places: crates/frt-sandbox/src/profiles.rs:838-846 (inherits `prlimit64` from line 534)

**Fix.** For Server, allow `prlimit64` only with pid 0, or only with a null new-limit pointer.

**Test.** In `attack_server`, `prlimit(host_pid, RLIMIT_CORE, &new, NULL)` must fail with `EPERM`.

**At HEAD.** Still present (profiles.rs:556-561, 1000-1011)

### F-021 · Low · Path traversal attack aims at a file that does not exist

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-escape+frt-sandbox` / R-06
- **Location:** `crates/frt-escape/src/attacks.rs:1401`

**Issue.** The test uses `/var/tmp/frt-escape-srv-test-<pid>/data`, so `../../etc/passwd` becomes `/var/tmp/etc/passwd`. The default folder gives `/var/etc/passwd`. Both normally fail with `ENOENT`, and any error counts as blocked. The check passes even with no sandbox. The direct `/etc/passwd` and symlink checks still work.

**Evidence.** tests/escape.rs:569 → attacks.rs:1401 → `try_open` (1424) → `blocked_silent`.

All places: crates/frt-escape/src/attacks.rs:1401-1430

**Fix.** Build the path with enough `..` to reach `/`, and require `EACCES`.

**Test.** Open the same path before locking and require success, then require `EACCES` after locking.

**At HEAD.** Still present (attacks.rs:1403-1431)

### F-022 · Low · Authorization exists twice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-server-1` / R-04
- **Location:** `crates/frt-server/src/engine.rs:81`

**Issue.** Hello, List and Get use a second check, against the plan and the comment at engine.rs:8. I traced both and they agree today; a later change to one can open a gap.

**Evidence.** All places: crates/frt-server/src/engine.rs:81-92

**Fix.** One shared function.

**Test.** Differential test below.

### F-023 · Low · Connection counter stays zero and logs are world-readable

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-server-1` / R-01
- **Location:** `crates/frt-server/src/connlog.rs:64`

**Issue.** Nothing ever increments `connections`. Log files with IP addresses and connection keys get default permissions (0644 with the usual umask).

**Evidence.** All places: crates/frt-server/src/connlog.rs:64, 133

**Fix.** Count connections; use modes 0600 and 0700.

**Test.** Check both.

### F-024 · Low · Swallowed setup-code errors, mistyped commands, duplicate authorization

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-server-2+glue+frt-box+frt-launch` / R-03, R-04
- **Location:** `crates/frt-server/src/main.rs:386`

**Issue.** `account new` exits 0 without printing the only copy of the seed if `encode` fails (for example 9 advertised addresses). `frt-server acount list` starts a server. `has_account` and `Shelf::accounts_for_key` have no callers, while `AuthBindings` repeats the authorization check.

**Evidence.** All places: crates/frt-server/src/main.rs:386-408, 535; crates/frt-box/src/shelf.rs:741, 758

**Fix.** Return the error, reject unknown positionals, share one gate.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:concurrency-perf`: F-001 (Deleted pieces never free disk space); F-002 (Each Done rewrites the whole piece on disk)
- `dom:architecture`: F-003 (The server keeps every stored payload in memory)
- `sub:frt-server-1`: F-004 (A failed commit is silent and can later become Ok)
- `dom:security`: F-005 (Unread responses hold in-flight permits forever and block an account); F-006 (Unfinished requests exhaust server memory without any authorization); F-007 (One account at its connection cap locks out other accounts' devices)
- `sub:frt-server-2+glue+frt-box+frt-launch`: F-008 (Traffic bucket does not limit downloads or rejected uploads); F-015 (Default setup code advertises 0.0.0.0 as the server address)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-009 (Server sandbox allows every IP and netlink protocol, not only UDP/TCP); F-010 (Refused connections can fill the disk); F-017 (Forged Register requests drain another account's request bucket); F-019 (Server runs unsandboxed without warning on non-x86_64); F-020 (Locked server can change resource limits of the user's other programs)
- `dom:concurrency-perf`: F-011 (Every list change rebuilds a server-wide index under lock); F-012 (Get takes quadratic time on network threads); F-013 (Log maintenance stalls all writes every minute)
- `sub:frt-server-2+glue+frt-box+frt-launch`: F-014 (Newly registered devices keep the global unregistered connection slot); F-016 (A failed first start never shows the setup code again)
- `dom:testing`: F-018 (Exit-check tests prove less than the results document claims); F-021 (Path traversal attack aims at a file that does not exist)
- `dom:architecture`: F-022 (Authorization exists twice); F-024 (Swallowed setup-code errors, mistyped commands, duplicate authorization)
- `sub:frt-server-1`: F-023 (Connection counter stays zero and logs are world-readable)

## 6. High-leverage tests to add

1. Socket matrix of domain, type and protocol, in the BPF simulator and in the live process.
2. `prlimit64` against the harness pid.
3. A check that every file attack target opens before the lock and fails with `EACCES` after it.
4. Differential: random calls through `ShelfEngine` and a plain `Shelf`; identical answers for Hello, List and Get, including removal, rotation and expiry.
5. Fault injection: commit, sync and reload fail at random points; after a restart every `Ok` piece exists.
6. Long run: weeks of simulated Put, Done and expiry; disk size and memory stay bounded.
7. Hostile QUIC client: zero windows, stalled frames, malformed 4 MB frames; a second account's Put and Get latency stays bounded.
8. Property test: random Register/expire/remove sequences; `AuthBindings` and `Shelf::authorize` always agree.
9. First-start fault injection: fail after each step; a later start always yields a usable code.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- The kernel's permission rule for `prlimit64` and the absence of a Landlock hook for it come from my knowledge of the kernel, not from reading its source here.
- Which extra protocols are reachable depends on the modules of the host kernel.
- main.rs:304 applies the lock only on x86_64 Linux and prints nothing on other CPUs. I did not check whether the program builds there. main.rs belongs to slice 3.
- "428 attempts blocked" was not re-run.
- Real delays for B, I, J and M: nothing was run.
- Whether refused attempts can use forged source addresses (F-010): iroh's address validation was not checked.
- How often a reload fails after a failed sync (F-004). fdb documents that reads can fail when only unsynced changed pages are left in its pool.
- Nothing was run; all findings come from reading the code, iroh 1.7.0 and noq 1.7.0.
- Whether fdb compresses column data, which would make the plaintext search in the crash test weaker.
- Whether the whole server builds on aarch64 (F-019).
- How long a spoofed handshake really holds its slot (noq's default idle timeout is 30 s).
- File modes: connlog and mailbox files get no explicit mode (connlog.rs:133), so they are probably world-readable under umask 022. fdb's own modes were not checked.
