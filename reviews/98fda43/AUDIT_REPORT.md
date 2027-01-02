# Audit of `98fda43` · server o1 phase B2: changes reach 1,000 devices

Commit of 2027-01-01, range `98fda43^..98fda43`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High · 4 Medium · 3 Low

The commit gives each piece a position in its tag, sends small pieces along with the news, and lets a device confirm everything with one number. The main path works: `Shelf`, `Feed` and the engine keep the order of the positions, no position is used twice for a connected device, and the counter survives a restart.

One High finding is still open today: any account can end the connections of devices of another account, as often as it wants (F-001). A Medium one is open too: `List` gives a position that covers a second content which it does not show (F-002). Two others were corrected later: news without contents in `e251a81` (F-003), and the large deletion after one `Done` in `b9ff542`, with a rest (F-004). The check for the second account hardly checks anything (F-005). F-006, F-007 and F-008 are small and also still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Any account can end the connections of devices of another account | `crates/frt-box/src/shelf.rs:1807` |
| F-002 | Medium | `List` hides a second content, but its position confirms it | `crates/frt-box/src/shelf.rs:1106` |
| F-003 | Medium | Under load, news without contents bring the flood of calls back | `crates/frt-server/src/node.rs:383` |
| F-004 | Medium | One `Done` can delete very many pieces at once and stop the server | `crates/frt-box/src/shelf.rs:1515` |
| F-005 | Medium | The check for the second account accepts three times the waiting time | `crates/frt-server/tests/large_team.rs:356` |
| F-006 | Low | News can arrive before the answer to the `List` that started them | `crates/frt-server/src/node.rs:531` |
| F-007 | Low | What waits for a connection can hold 16 MB instead of 256 KB | `crates/frt-box/src/feed.rs:145` |
| F-008 | Low | The daily numbers of an account leave out the traffic of the news | `crates/frt-server/src/node.rs:383` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-box` | `crates/frt-box/src/feed.rs` (291), `crates/frt-box/src/lib.rs` (32), `crates/frt-box/src/message.rs` (243), `crates/frt-box/src/shelf.rs` (599), `crates/frt-box/tests/damaged_messages.rs` (50), `crates/frt-box/tests/random_shelf.rs` (584) | R-01 to R-10 |
| `sub:frt-server` | `crates/frt-server/src/bin/frt-box-client.rs` (163), `crates/frt-server/src/check.rs` (26), `crates/frt-server/src/client.rs` (18), `crates/frt-server/src/disk.rs` (153), `crates/frt-server/src/engine.rs` (53), `crates/frt-server/src/fair.rs` (36), `crates/frt-server/src/node.rs` (171), `crates/frt-server/src/watch.rs` (5), `crates/frt-server/src/wire.rs` (2), `crates/frt-server/tests/crash_200_kills.rs` (65), `crates/frt-server/tests/large_team.rs` (359), `crates/frt-server/tests/server_protocol.rs` (136) | R-01 to R-10 |
| `sub:docs` | `docs/server_privacy.md` (1), `plans/implementation_order.md` (6), `plans/server_o1_plan.md` (6), `plans/server_o1_results.md` (70) | R-01 to R-10 |

## 3. Requirement compliance matrix

Source: plans/server_o1_plan.md, section "6.1 B2 — A space with 1,000 devices", as of 98fda43^.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | (B2.1) Measured first: `tests/large_team.rs` with 10 changes per second for 30 s in a release build, and the numbers of the code before B2 are written down | Met | — | plans/server_o1_results.md, table "Measured first", and crates/frt-server/tests/large_team.rs:31-33. I did not repeat the measurement |
| R-02 | (B2.2) Positions: each piece gets the next position of its tag, and nothing shows one team how busy the others are. The counter survives when all pieces are deleted and after a restart | Met | — | One counter per tag (shelf.rs:1374). After a start it is as high as the pieces and confirmations that are left (shelf.rs:322-323, 638). `insert_seq` stays inside the server |
| R-03 | (B2.3) `News` with contents: pieces up to 16 KB are in it, in the order of positions, beginning after the `List` of the connection. No position is left out silently. The author gets only the position. The bytes are shared and not copied. Traffic counts for the account. Whoever is too far behind gets `Behind` and no more news until the next `List` | Partial | F-002, F-003, F-006, F-007, F-008 | Order, beginning after `List`, own pieces and `Behind` work (feed.rs:86-187). Gaps: second contents, news that overtake the answer, contents that are left out, memory and daily numbers. While they wait, the bytes are shared. For each message they are copied (node.rs:391) |
| R-04 | (B2.4) `Done` with a position: one number per tag and device. A piece goes when the smallest number of all keys on the list has reached it, and pieces for one device wait only for that one. A position above the newest one is refused. A server that was set back does no harm. A second content has a position of its own | Partial | F-002, F-004 | One number per tag and device (shelf.rs:1499-1524), refusal above the newest position (shelf.rs:1500), pieces for one device (shelf.rs:1515-1519). The promise for second contents does not hold after a new connection |
| R-05 | (B2.5) When a device confirms: every 30 s if there is something new, at a random start, and before it ends the connection. A lost `Done` only keeps the piece longer | Met | — | `CONFIRM_EVERY_MS` and `first_confirm_ms` in crates/frt-box/src/lib.rs, used in large_team.rs:131-142 and 193. Real devices come with phase C |
| R-06 | (B2.6) The limits stay: 500 calls and 20 MB per second for an account | Met | — | The limits in crates/frt-server/src/config.rs are unchanged |
| R-07 | Exit check: 1,000 devices, 10 changes of 1 KB per second for 30 s, each on all devices within 1 s, no call refused, at most 60 calls per second. Nothing is left after the last `Done` | Met | — | large_team.rs:333-353 checks 1 s, 60 calls, no refused call and no piece left. I did not run it |
| R-08 | Exit check: a second account is at most 10% slower | Partial | F-005 | The measured values are below 10%, but the test also accepts 5 ms more |
| R-09 | Exit check: the random runs have ends of connections between `News` and `Done`, pieces for one device, second contents and a server that is set back. The 200 `SIGKILL`s also check confirmed pieces. Damaged messages cover the new calls | Partial | F-002 | Ends of connections, pieces for one device and a server that is set back are in the runs, also the kills and the damaged messages. No device ever says what it has in `List` |
| R-10 | The message, `plans/server_o1_results.md` and the changed plan describe the phase truthfully | Partial | F-002, F-007 | The message and the results name the open points honestly. The plan promises more for second contents, and the results more for memory, than the code does |

## 4. Canonical findings

### F-001 · High · Any account can end the connections of devices of another account

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-box` / R-03
- **Location:** `crates/frt-box/src/shelf.rs:1807`

**Issue.** Since this commit, a device that is taken off a list loses all its connections, also if it is still in other spaces. The server does not check that the account may name this device. So another account can use this:
1. Mallory has an account on the same server and knows the connection keys of a team. Every present or former member knows them, and the code of a new device contains its key.
2. She registers a space of her own with these keys, up to 1,000 at once.
3. She registers the same tag again without them. The server ends all connections of these devices, also those that only belong to the other team.
4. She repeats this every second. Each device waits up to 30 s before it connects again, and is then thrown out again.

Two cheap calls are enough for a whole team. No data is lost, but the team gets no lasting connection to the server. Before this commit, a device was only disconnected when it was on no list at all.

**Evidence.** `SpaceList::verify` only checks the signature of the account. `update_tag_keys` calls `disconnect` for each removed key (crates/frt-box/src/shelf.rs:1805-1808), and so do `retire_tag` (shelf.rs:1959-1965) and `remove_account` (shelf.rs:768-772). `on_disconnect_keys` removes and closes every connection of the key, whatever account it belongs to (crates/frt-server/src/node.rs:131-144).

**Fix.** End only the news of this tag on the connection, and send `Behind` for it. The device then has to ask with `List` again, which is all that the rule wants to reach. Close the connection only if the device is on no list any more.

**Test.** Bob is in a space of account 1 and connected. Account 2 registers a space with Bob's key and then without it. Bob's connection must stay, and he must still get news of the first space.

**At HEAD.** Still present (crates/frt-box/src/shelf.rs:1854, crates/frt-server/src/node.rs:132-145).

**Checked.** The reviewer called it Medium. It is High here, because two cheap calls per second keep a whole foreign team away from the server for as long as somebody wants. F-007 of `bc42a75` has the same effect and is High as well. `Shelf::register` checks the signature and the limits of the account, and nothing asks the devices.

### F-002 · Medium · `List` hides a second content, but its position confirms it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-box` / R-03, R-04, R-09
- **Location:** `crates/frt-box/src/shelf.rs:1106`

**Issue.** `List` leaves out a stream if its highest number is not above what the device has. But the returned position is always the newest one of the tag, and the device may confirm it.
1. Bob saves piece 5 of a stream, confirms and goes offline.
2. Another device brings a different content for the same number 5. It gets a position of its own.
3. Bob comes back and calls `List` with the number 5 for this stream. The stream is not in the answer, and the position covers the second content.
4. Bob has everything in the answer, so he confirms the position. When the others have confirmed too, the server deletes the second content. Bob was never told about it.

The same happens in a `Latest` stream with two senders, if the new piece has a lower number than the one that Bob has. It also happens on an open connection: a repeated `List` removes the waiting news up to its position, and the answer does not show the second content. The plan promises that a `Done` for the first content never deletes the second one. Before this commit such a piece stayed for up to 30 days, because nobody confirmed it.

**Evidence.** `if last > caller_have` and `position: newest` (crates/frt-box/src/shelf.rs:1105-1117), the same in the fast path (crates/frt-server/src/engine.rs:165-174). `Feed::start` drops what waits up to the position (crates/frt-box/src/feed.rs:107-112). The documentation says "Whoever has all of `streams` may confirm it" (crates/frt-box/src/message.rs:168-169). The random runs cannot find it, because every device asks with `have: vec![]` (crates/frt-box/tests/random_shelf.rs:1086).

**Fix.** Also list a stream if it has a piece that waits for this device and lies above its confirmed position, even if the number is not higher. The server knows both values. In the random runs, let the devices say what they have.

**Test.** Bob has number 5 and has confirmed it. Ana brings a second content for number 5. Bob's `List` with `have` = 5 must name the stream.

**At HEAD.** Still present (crates/frt-box/src/shelf.rs:1147-1157, crates/frt-server/src/engine.rs:170-178).

### F-003 · Medium · Under load, news without contents bring the flood of calls back

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-server` / R-03
- **Location:** `crates/frt-server/src/node.rs:383`

**Issue.** If the account has no traffic left, or more than 256 KB wait for a connection, small pieces are only announced. Then each device fetches each piece with a call of its own. With 1,000 devices, a pause of the server of about 1.5 s is enough: 999 devices call `Get` for the same piece, but the account may make 500 calls per second. So most calls are refused, just when there is too much to do already. This is F-001 in `reviews/7489f99/AUDIT_REPORT.md`, which was written before this commit.

**Evidence.** `try_take_news_bytes` returns `false`, and `NewsPiece.bytes` becomes `None` (crates/frt-server/src/node.rs:383-391). The second way is `Told::Announced` above `MAX_WAITING_BYTES` (crates/frt-box/src/feed.rs:145-152).

**Fix.** Let the news wait for traffic, and leave out only the contents of pieces above 16 KB.

**Test.** Changes with twice the allowed traffic. No small piece may come without its contents, and no call may be refused.

**At HEAD.** Fixed in `e251a81` (news wait in turn, both ways are closed). See there for what is left.

### F-004 · Medium · One `Done` can delete very many pieces at once and stop the server

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-box` / R-04
- **Location:** `crates/frt-box/src/shelf.rs:1515`

**Issue.** If one device was the last one that had not confirmed, its `Done` deletes everything that waited for it in one step. The server has one thread for writing, so nobody else can write or confirm meanwhile. The results name 1.0 s for 50,000 pieces and about 20 s for a full space of small ones. Before this commit it was the same for one stream. Now one call does it for all streams of a tag. The commit message names this openly.

**Evidence.** `done` collects all pieces up to the position and calls `remove_variant` for each, then `remove_done_by_all` does the same for the rest (crates/frt-box/src/shelf.rs:1515-1523, 1922-1929). All of it is part of one commit (crates/frt-server/src/engine.rs:1132).

**Fix.** Save only the confirmation, and delete in portions.

**Test.** 50,000 pieces wait for one `Done`, and another account writes meanwhile.

**At HEAD.** Fixed in `b9ff542` for `Done`, for removed devices and for deleted spaces. Adding a device still deletes everything in one step, see F-002 of `b9ff542`.

### F-005 · Medium · The check for the second account accepts three times the waiting time

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-server` / R-08
- **Location:** `crates/frt-server/tests/large_team.rs:356`

**Issue.** The exit check asks for at most 10% more time for a second account. The test also passes if the time is at most 5 ms longer. On the development computer the other account needs about 2.4 ms alone, as the results of `e251a81` show. So 7.4 ms would pass, which is 208% more. A mistake that lets a busy team slow down all others would not be noticed. The results say that the test accepts 5 ms, but they do not say what this means for such short times.

**Evidence.** `slowdown <= 10.0 || shared <= alone + Duration::from_millis(5)` (crates/frt-server/tests/large_team.rs:355-358). Both values are medians of one `Put` and one `Get` (large_team.rs:264-274).

**Fix.** Make the second limit relative to the measured time, for example 50% and at least 1 ms. Or repeat the measurement, and count the best of three runs against 10%.

**Test.** Plant a pause of 3 ms for each piece in `on_news`. The test must fail.

**At HEAD.** Still present (crates/frt-server/tests/large_team.rs:356).

### F-006 · Low · News can arrive before the answer to the `List` that started them

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-server` / R-03
- **Location:** `crates/frt-server/src/node.rs:531`

**Issue.** The server starts the news of a tag first and writes the answer to `List` afterwards, on another stream. So a device can get `News` with position 6 while the answer with position 5 is still on the way. The documentation says that with these pieces and those of the news before, the device has been told about everything up to this position. That is not true yet. If the device confirms 6 before it has worked on the answer, for example because its 30 s are over or the connection ends, the server deletes pieces that the device never had. The test clients wait for the answer first, so no test shows it.

**Evidence.** `feed.start` and `notify_one` (crates/frt-server/src/node.rs:531-532) come before `write_response` (node.rs:546). The news use a stream of their own (node.rs:402-411). The promise is in crates/frt-box/src/message.rs:209-210.

**Fix.** Write down in `News` and in the plan for phase C that a device confirms nothing of a tag until it has worked on the answer to its `List`. Calling `start` after `write_response` also helps, but QUIC can still deliver the streams in another order.

**Test.** A client reads the news before it reads the answer to `List`. It must not confirm anything before both are there.

**At HEAD.** Still present (crates/frt-server/src/node.rs:555-570, crates/frt-box/src/message.rs:209-210).

### F-007 · Low · What waits for a connection can hold 16 MB instead of 256 KB

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-box` / R-03, R-10
- **Location:** `crates/frt-box/src/feed.rs:145`

**Issue.** A piece that is only announced, or that the device sent itself, does not count as waiting bytes. But the queue still keeps the whole `NewsItem` with up to 16 KB of contents. So 1,000 waiting pieces can hold 16 MB for each space, also after the shelf has deleted them. The results say that at most 256 KB wait for a connection. Connections that wait for the same pieces share them, so this is not multiplied by the number of devices.

**Evidence.** `push` stores `Arc::clone(item)` for each kind of `Told` (crates/frt-box/src/feed.rs:145-154). `bytes_of` counts only `Told::WithBytes` (feed.rs:191-196).

**Fix.** For own and announced pieces, keep only the position, or an item without its contents.

**Test.** A device that does not read its news sends 1,000 own pieces of 16 KB, and confirms on another connection. The memory that the feed keeps must stay below the limit.

**At HEAD.** Still present for own pieces (crates/frt-box/src/feed.rs:174-182). Announced pieces have no contents since `e251a81`.

### F-008 · Low · The daily numbers of an account leave out the traffic of the news

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-server` / R-03
- **Location:** `crates/frt-server/src/node.rs:383`

**Issue.** The server keeps the sent bytes per account and day. Only answers to `Get` are counted there. Since this commit nearly everything goes out with the news, so a team that causes 10 MB per second looks as if it had received almost nothing. Whoever looks for the account that causes the traffic does not find it. The limit itself counts the bytes correctly.

**Evidence.** `bytes_out` is only set for `Get` (crates/frt-server/src/engine.rs:735-743, 1392-1403). `run_news_sender` only takes from the traffic bucket (crates/frt-server/src/node.rs:383-386).

**Fix.** Add up the sent bytes in `run_news_sender`, and hand them to `RecordAccountDelta` now and then.

**Test.** Send pieces of 1 KB to ten devices with news, and compare `bytes_out` of the account with 10 KB per piece.

**At HEAD.** Still present (crates/frt-server/src/engine.rs:745 and 1411 are the only places).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (Any account can end the connections of devices of another account)
- `sub:frt-server`: F-008 (The daily numbers of an account leave out the traffic of the news)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-box`: F-002 (`List` hides a second content, but its position confirms it); F-007 (What waits for a connection can hold 16 MB instead of 256 KB)
- `dom:testing`: F-005 (The check for the second account accepts three times the waiting time)
- `sub:frt-server`: F-006 (News can arrive before the answer to the `List` that started them)

Nothing to do at HEAD: F-003, F-004

## 6. High-leverage tests to add

- Random runs in which the devices call `List` with the numbers that they have saved, in streams with several senders (F-002).
- Two accounts that name the same device, and one of them removes it (F-001).

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The measured numbers of the results document, the 100,000 random runs and the 200 kills. I ran nothing.
- How the devices of phase C handle `Behind` while a `List` is on the way. There is no such code yet.
