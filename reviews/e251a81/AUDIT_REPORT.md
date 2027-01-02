# Audit of `e251a81` · server o1: news wait for traffic instead of losing their contents

Commit of 2027-01-01, range `e251a81^..e251a81`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 2 Low

The news now wait until the account has traffic again, and small pieces always come with their contents. Both ways of F-001 in `reviews/7489f99` are closed: used up traffic, and too many waiting bytes. Order and completeness stay right, also while news wait. Two Medium findings are still open today. Devices that fetch a lot can hold back the news of their whole account for as long as they fetch (F-001). And a busy space does hold up other spaces if they belong to the same account, although the message and the plan say otherwise (F-002). F-003 and F-004 are small gaps under overload, and also open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Devices that fetch a lot stop the news of their whole account | `crates/frt-server/src/fair.rs:453` |
| F-002 | Medium | A busy space still holds up other spaces of the same account | `crates/frt-server/src/fair.rs:434` |
| F-003 | Low | A device that is behind waits and pays for news that are not sent | `crates/frt-server/src/node.rs:369` |
| F-004 | Low | With open registration, large pieces are refused while news wait | `crates/frt-server/src/fair.rs:453` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-box` | `crates/frt-box/src/feed.rs` (217), `crates/frt-box/src/message.rs` (4), `crates/frt-box/tests/random_shelf.rs` (22) | R-01 to R-06 |
| `sub:frt-server` | `crates/frt-server/src/fair.rs` (102), `crates/frt-server/src/node.rs` (86), `crates/frt-server/tests/busy_team.rs` (170), `crates/frt-server/tests/many_leftovers.rs` (9), `crates/frt-server/tests/server_protocol.rs` (21) | R-01 to R-06 |
| `sub:docs` | `plans/server_o1_plan.md` (6), `plans/server_o1_results.md` (27), `specs/frt_server.md` (2) | R-01 to R-06 |

## 3. Requirement compliance matrix

Source: the message of the commit, its change of plans/server_o1_plan.md and specs/frt_server.md, and F-001 of reviews/7489f99.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | If the traffic of the account is used up, the news wait instead of coming without contents, and the connections take turns | Partial | F-001 | `take_news_bytes` waits in turn (fair.rs:426-432), and contents are never left out (feed.rs:174-178). While calls use all traffic, the wait has no end |
| R-02 | A quarter of the traffic stays free for calls | Partial | F-004 | `byte_burst / 4` stays free (fair.rs:453). For accounts with open registration this is less than the largest piece |
| R-03 | Each space waits on its own, so a busy team does not hold up another one on the same device | Partial | F-002 | Each tag waits in a task of its own (node.rs:374-379). The turn belongs to the account, not to the space |
| R-04 | If more than 1,000 pieces or 1 MB wait for a connection, the space with the most of it is told that it is behind, and memory per connection stays limited | Partial | F-003 | `push` and `lose` keep the limit of 1 MB (feed.rs:163-197). The 1,000 pieces count for each space, not for the connection. The device learns late that it is behind |
| R-05 | No position is left out silently or comes out of order, also while news wait | Met | — | `take` only removes from the front, `batch` stops at the first piece that does not fit, and only one message per tag waits (feed.rs:85-96, 213-227; node.rs:366-399) |
| R-06 | With changes of 4 KB there are still at most 60 calls per second and none is refused, and a test would notice if not. Documents are true | Partial | F-002 | busy_team.rs fails if contents are missing or a call is refused. The run with 1,000 devices and 4 KB was done once by hand and is not in the repository. One sentence of the plan is not true |

## 4. Canonical findings

### F-001 · Medium · Devices that fetch a lot stop the news of their whole account

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-server` / R-01, R-02
- **Location:** `crates/frt-server/src/fair.rs:453`

**Issue.** News need a quarter of the burst plus their own bytes in the traffic bucket. Answers to `Get` are only subtracted afterwards and can always empty the bucket. So calls come first without a limit, and nothing is kept for the news.
1. Two devices of a team come back after two weeks. Together they fetch more than 20 MB per second. With open registration the limit is 4 MB per second, and one device is enough.
2. Each answer sets the bucket back to nearly 0. The next `Get` still passes, because it only needs its own few bytes.
3. The bucket never reaches 5 MB. So no connection of the account gets news with contents, until the two devices have finished.
4. If this takes long enough, more than 1 MB waits for the others. They are told that they are behind, and have to use `List` and `Get`, which costs more traffic.

A hostile member can do this without end, by fetching the same piece again and again. Before this commit, the news came at once without contents, so a small team could still work.

**Evidence.** `handle_stream` takes only the size of the request (crates/frt-server/src/node.rs:484-520) and subtracts the answer later (node.rs:564-568) with `debit_saturating`, which stops at 0 (crates/frt-server/src/fair.rs:133-137). `news_bytes` needs `byte_burst / 4` on top (fair.rs:442-454). `take_news_bytes` repeats this without a limit (fair.rs:426-432).

**Fix.** Give the news a share of their own, for example a second bucket with a quarter of the rate. Or let `Get` wait until the traffic of the last answers is paid, so that the bucket can become negative.

**Test.** As in busy_team.rs, but one device fetches large pieces in a loop. A change of 1 KB must reach the other devices within a few seconds.

**At HEAD.** Still present (crates/frt-server/src/fair.rs:426-454, crates/frt-server/src/node.rs:564-568).

### F-002 · Medium · A busy space still holds up other spaces of the same account

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-server` / R-03, R-06
- **Location:** `crates/frt-server/src/fair.rs:434`

**Issue.** The message and the plan say that each space waits on its own, and that a busy team does not hold up another one on the same device. This is only true if the two teams have different accounts.
1. One account has a space with 1,000 devices that sends too much, and a small space with three devices. An account may have 32 spaces.
2. 1,000 connections wait in the line of the account, each with up to 256 KB.
3. Somebody changes something in the small space. Its news go to the end of this line. At 20 MB per second they come after up to 13 s, although they are only 1 KB.

There is a second, weaker case on a slow connection. `next` always begins with the lowest tag. As long as the space with the lower tag always has something new, the other one is not sent, until the first one is empty or behind.

**Evidence.** `news_turn` belongs to `AccountBuckets` (crates/frt-server/src/fair.rs:145-152, 434-438). Whoever does not get it at once waits in the same line (fair.rs:407-432). `Feed::next` goes through the tags in their order (crates/frt-box/src/feed.rs:201-210). The test gives the other team an account of its own (crates/frt-server/tests/busy_team.rs:74-80). The promise is at plans/server_o1_plan.md:231.

**Fix.** Let the spaces of an account take turns, and the connections within each space. In `Feed::next`, begin after the tag that was sent last. Otherwise correct the plan.

**Test.** The test of busy_team.rs with both teams in one account.

**At HEAD.** Still present (crates/frt-server/src/fair.rs:434-438, crates/frt-box/src/feed.rs:201-210).

### F-003 · Low · A device that is behind waits and pays for news that are not sent

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-server` / R-04
- **Location:** `crates/frt-server/src/node.rs:369`

**Issue.** When a space is behind, everything that waited is dropped, and only a short message has to go out. But if the connection already waits for traffic, the tag stays excluded until it is its turn. Then the account pays for up to 256 KB, and the server sends only `Behind`.
1. A team of 1,000 devices sends twice as much as allowed for about 50 s.
2. More than 1 MB waits for nearly all connections at the same time, so all of them are behind.
3. The whole line is paid nevertheless. That is up to 256 MB, or 13 s in which the account sends no contents. Some devices learn only at the end of it that they have to ask again.

**Evidence.** `next(&without_traffic)` leaves the tag out also in the state `Lost` (crates/frt-server/src/node.rs:369, crates/frt-box/src/feed.rs:201-204). The waiting task keeps its old number of bytes (node.rs:376-379). Then `take` returns `Batch::Behind` (feed.rs:216-219).

**Fix.** Let `next` return tags that are behind even if they are excluded, and end the waiting task of this tag.

**Test.** A connection waits for traffic, and then its space gets behind. `Behind` must come at once, and the bucket must not lose anything.

**At HEAD.** Still present (crates/frt-server/src/node.rs:369-399).

### F-004 · Low · With open registration, large pieces are refused while news wait

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-server` / R-02
- **Location:** `crates/frt-server/src/fair.rs:453`

**Issue.** A quarter of the traffic stays for calls. For accounts with open registration this is 2 MB, but one piece may have 4.5 MB, and a `Put` needs its whole size at once. While news wait, they take everything above the 2 MB. So a piece of 3 MB is answered with `RateLimited` each time, until no news wait any more. For other accounts the quarter is 5 MB, which is enough.

**Evidence.** `open_bytes_burst` is 8,000,000 (crates/frt-server/src/config.rs:80). `try_take_account_request` needs all inbound bytes (crates/frt-server/src/fair.rs:354-384). A refused `Put` waits at most 25 ms and does not try again (crates/frt-server/src/node.rs:484-498).

**Fix.** Keep at least `MAX_MESSAGE_BYTES` free, or a quarter if that is more.

**Test.** An account with open registration whose news wait all the time. A `Put` of 4 MB must be accepted within a few seconds.

**At HEAD.** Still present (crates/frt-server/src/fair.rs:453, crates/frt-server/src/config.rs:80).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-001 (Devices that fetch a lot stop the news of their whole account); F-002 (A busy space still holds up other spaces of the same account)
- `sub:frt-server`: F-003 (A device that is behind waits and pays for news that are not sent); F-004 (With open registration, large pieces are refused while news wait)

## 6. High-leverage tests to add

- A run of large_team.rs with changes of 4 KB as a test that stays in the repository. It should count the calls, as the changed exit check asks.

## 7. Validation results and unverified areas

This commit was audited by reading: by one reviewer at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- The numbers of the run with 1,000 devices and 4 KB. The repository has no test that repeats it.
- How long F-001 lasts in practice. That depends on how the devices of phase C fetch what they have missed.
