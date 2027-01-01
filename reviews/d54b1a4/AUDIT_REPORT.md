# Audit of `d54b1a4` · server o1 phase A: mailbox protocol, signed space lists and pure shelf (frt-box)

Commit of 2026-12-29, range `d54b1a4^..d54b1a4`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 8 Medium, 2 Low

The protocol, the signed lists and the rules for deleting are clear, and damaged messages are refused. One member of a space can fill it with pieces that are never evicted, so that nobody else can store anything (F-001). The shelf keeps every payload in memory, with a default limit of 10 GB for each account (F-002). The random runs accept almost any answer of the shelf (F-009, F-010), so they do not prove what the results say. All findings are still open.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | One member can wedge a space with protected pieces or streams | `crates/frt-box/src/shelf.rs:1224` |
| F-002 | High | Shelf holds every stored payload in memory | `crates/frt-box/src/shelf.rs:261` |
| F-003 | Medium | Fourth sender's newest Latest piece is refused | `crates/frt-box/src/shelf.rs:1134` |
| F-004 | Medium | Limits ignore bookkeeping for tiny pieces and retired tags | `crates/frt-box/src/shelf.rs:2072` |
| F-005 | Medium | 65th rotation in 30 days is refused | `crates/frt-box/src/shelf.rs:1650` |
| F-006 | Medium | Retrying an accepted Register returns Refused | `crates/frt-box/src/shelf.rs:1494` |
| F-007 | Medium | List hides streams that lost all their pieces | `crates/frt-box/src/shelf.rs:992` |
| F-008 | Medium | Every Done rescans all stored pieces of the stream | `crates/frt-box/src/shelf.rs:1433` |
| F-009 | Medium | Random runs never check what Register deletes or whom it removes | `crates/frt-box/tests/random_shelf.rs:711` |
| F-010 | Medium | Random runs accept any Put answer, even if nothing was stored | `crates/frt-box/tests/random_shelf.rs:549` |
| F-011 | Low | Get returns empty when the first number exceeds the budget | `crates/frt-box/src/shelf.rs:1371` |
| F-012 | Low | Stream limit above 8,192 makes List answers undecodable | `crates/frt-box/src/account.rs:290` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-box-1` | `crates/frt-box/Cargo.toml` (12)<br>`crates/frt-box/src/account.rs` (613)<br>`crates/frt-box/src/lib.rs` (236)<br>`crates/frt-box/src/message.rs` (1068)<br>`crates/frt-box/src/shelf.rs` (3058) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:frt-box-2+glue` | `crates/frt-box/tests/damaged_messages.rs` (346)<br>`crates/frt-box/tests/random_shelf.rs` (1432)<br>`Cargo.toml` (1) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |
| `sub:deps` (low risk) | `Cargo.lock` (10) | claims and pins |
| `sub:docs` (low risk) | `plans/implementation_order.md` (2)<br>`plans/server_o1_results.md` (36) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/server_o1_plan.md, section "5. A — Mailbox without a network", as of d54b1a4^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **`shelf.rs`:** streams, numbers, sizes, who has what. Input: a call and the time. Output: an answer and changes for the disk. | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-002 | state machine shelf.rs:795-1461; keeps payloads, not only sizes, shelf.rs:259-265 |
| R-02 | **Deleting and eviction:** a piece goes when all keys on the list have said `Done`, or after 30 days. When a space reaches its 1 GB quota (or the account's storage limit), the shelf evicts the oldest numbered pieces (envelopes and log) first while protecting latest-only streams (contacts, receipts, name cards) and per-device epo | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-009 | Put/Done/read deletions checked at random_shelf.rs:163-401. Deletions by `Register` are not |
| R-03 | **A new list for the same space** (`replaces`) moves nothing. The old tag stays readable for those who are on **both** lists, until they have collected their new key, at most 30 days. Whoever was removed gets `Unknown` for both, at once. | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-009 | removal through `replaces` covered at random_shelf.rs:1102-1267. Same-tag removal is untested, and "moves nothing" is not checked for numbered pieces |
| R-04 | **Limits per account:** bytes, spaces, keys per space (1,000), pieces and bytes per device and hour (so one hostile member cannot rapidly flush the shelf). Per piece `MAX_MESSAGE_BYTES`. | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-001, F-004 | limits exist account.rs:244-259, 1167-1181; bookkeeping uncapped |
| R-05 | **`Full`** is returned only if protected streams alone would exceed the quota (never evicting protected metadata or epoch-key wraps). Numbered streams evict their oldest pieces instead so new edits keep flowing. | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-010 | random runs never check whether `Full` was justified, random_shelf.rs:551-556 |
| R-06 | **Checks of messages** as in Y2: sizes before memory, no recursion, everything else refused. | `sub:frt-box-1`, `sub:frt-box-2+glue` | Met | — | message.rs:307-325, 445-467, 549 |
| R-07 | Exit check: 100,000 random runs with up to 20 devices: a piece is never deleted before all have it, 30 days are over, or the 1 GB quota evicts oldest numbered pieces; protected metadata and epoch-key wraps are never evicted; nothing is ever readable for others, and the counted bytes are right. 1,000,000 damaged messages cause no crash. | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-009, F-010 | 100,000 runs and 1,000,000 messages exist, but the runs do not prove all they claim |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d54b1a4^:plans/server_o1_plan.md`) | `sub:frt-box-1`, `sub:frt-box-2+glue` | Partial | F-009, F-010 | plans/server_o1_results.md:30 claims "every step checked", "no premature deletion" and `Unknown` for removed devices. The random runs do not establish this. This commit does not change the plan |

## 4. Canonical findings

### F-001 · High · One member can wedge a space with protected pieces or streams

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-box-1` / R-04R-058
- **Location:** `crates/frt-box/src/shelf.rs:1224`

**Issue.** There is no per-device share of protected bytes or streams.
(1) Mallory puts 4.5 MB `Latest` pieces under random StreamIds at the allowed 100 MB/h. In about 10 h, protected bytes reach 1 GB. All numbered pieces are evicted, then every Put (numbered too) gets `Full`, for up to 30 days. Removing her does not free the bytes until survivors confirm or leave the old tag.
(2) On an open account, 512 one-byte pieces in new streams fit in the first burst (1,200 pieces). Every new stream, including the owner's `ForDevice` key wraps, then gets `Refused`. The default cap of 8,192 is reached in about 80 minutes.

**Evidence.** Put 1019 → cap 1157 / quota 1222-1233 → eviction 1257; the count spans superseded tags (2069-2070); cleanup 1859 needs all remaining keys.

All places: crates/frt-box/src/shelf.rs:1224, 1157

**Fix.** Cap protected bytes and streams per sender; reserve room for wraps.

**Test.** A hostile member fills both; an honest numbered Put and a wrap must still be `Ok`.

**At HEAD.** Still present (shelf.rs:1188, 1255)

**Checked.** Neither the limit for streams (shelf.rs:1157) nor the one for protected bytes (shelf.rs:1224) looks at the sender.

### F-002 · High · Shelf holds every stored payload in memory

- **Severity / Confidence / Category / Slice / Req:** High / high / `architecture` / `sub:frt-box-1` / R-01
- **Location:** `crates/frt-box/src/shelf.rs:261`

**Issue.** `Variant.bytes` keeps the full payload, and `from_records` needs all of them at start. The default account limit is 10 GB (account.rs:21); the plan's target computer has 4 GB. One account storing more than RAM gets the server killed, and it reloads the same data at restart. The plan asks for "streams, numbers, sizes".

**Evidence.** Put 1284-1296 → insert_variant 2063 (plus a clone at 2051); restart → from_records 541-547.

**Fix.** Keep length and hash in the shelf; read payloads from disk in Get.

**Test.** Store N MB and assert shelf heap stays far below N.

**At HEAD.** Still present (shelf.rs:261; frt-server/src/engine.rs:483)

### F-003 · Medium · Fourth sender's newest Latest piece is refused

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-box-1` / R-02
- **Location:** `crates/frt-box/src/shelf.rs:1134`

**Issue.** Bob, Carol and Dave each stored an older version (1, 2, 3) of a `Latest` stream. Ana puts version 4 and gets `Refused`; the stale ones stay until all confirm or 30 days. Three hostile keys can block a stream indefinitely by refreshing.

**Evidence.** Put 1111 → distinct_senders 1115-1123 → 1134-1141.

**Fix.** Let a newer number displace the lowest-numbered other sender, while keeping a slot safe from inflated numbers.

**Test.** Four senders with rising numbers; the newest must be stored.

**At HEAD.** Still present (shelf.rs:1165)

### F-004 · Medium · Limits ignore bookkeeping for tiny pieces and retired tags

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-box-1` / R-04
- **Location:** `crates/frt-box/src/shelf.rs:2072`

**Issue.** Only payload bytes count. A 1-byte piece costs over 500 bytes in three indexes plus `Variant` (my estimate from field sizes). A free account (4 spaces, 32 keys, 1,200/h) may add 153,600 pieces per hour while counting 0.15 MB. Retired tags are never deleted, so rotating a one-key space adds a permanent record each time, under no limit.

**Evidence.** insert_variant 2066-2083; retire_tag 1907-1924 keeps the entry; only remove_account 694 deletes.

All places: crates/frt-box/src/shelf.rs:2072, 1912

**Fix.** Charge fixed overhead per piece, cap pieces per space, and cap or prune tombstones.

**Test.** 100,000 rotations and 1-byte pieces hit a limit.

**At HEAD.** Still present (shelf.rs:1927; frt-server limits only the request rate)

### F-005 · Medium · 65th rotation in 30 days is refused

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-box-1` / R-03
- **Location:** `crates/frt-box/src/shelf.rs:1650`

**Issue.** One device stays offline, so no superseded tag retires. After 64 rotations, the `Register` that removes Bob returns `LimitReached`, and Bob keeps full access to the head tag. That is about two departures a day in a 1,000-key space. The results document does not mention this cap.

**Evidence.** Register 922 → register_with_replace 1650-1652, before the head changes at 1689.

**Fix.** Retire the oldest superseded tag instead.

**Test.** 65 rotations with one absent device; the removed key gets `Unknown`.

**At HEAD.** Still present (shelf.rs:1681)

### F-006 · Medium · Retrying an accepted Register returns Refused

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:frt-box-1` / R-03
- **Location:** `crates/frt-box/src/shelf.rs:1494`

**Issue.** The server commits the list but the connection drops before `Ok`. The owner resends the identical list and gets `Refused`, the same answer as for an outdated list. By plan 7.5 the owner uses the new tag only after registering, so it can stall.

**Evidence.** Register 918 → 1494 (same number) or 1636 (tag exists) → `Refused`.

All places: crates/frt-box/src/shelf.rs:1494, 1636

**Fix.** Answer `Ok` without changes if number, keys and predecessor match.

**Test.** Register the same list twice, with and without `replaces`.

**At HEAD.** Still present (shelf.rs:1525, 1667)

**Checked.** A list with the same number is refused at shelf.rs:1494, and a tag that exists at shelf.rs:1636, without comparing the contents.

### F-007 · Medium · List hides streams that lost all their pieces

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `missing-req` / `sub:frt-box-1` / R-02
- **Location:** `crates/frt-box/src/shelf.rs:992`

**Issue.** Ana's five envelopes are evicted or expire while Eva is away, and Ana writes nothing newer. Eva's `List` has no entry for that stream, exactly as if nothing were missing, so she does not learn that she "needs another way".

**Evidence.** remove_variant_inner 2117-2119 drops the stream → list 992-1010 iterates stored streams only.

**Fix.** Keep a small "lost up to" number per stream and report it.

**Test.** Evict a whole stream; List must reveal the gap.

**At HEAD.** Still present (shelf.rs, `list`)

### F-008 · Medium · Every Done rescans all stored pieces of the stream

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-box-1` / —
- **Location:** `crates/frt-box/src/shelf.rs:1433`

**Issue.** With one absent device, a log of 1 KB pieces grows to about 1M pieces. Each `Done` from any other device collects all IDs up to its number (about 144 MB at 144 bytes each), including pieces it already confirmed. A member can repeat this at will.

**Evidence.** Done 1433-1454 → mark_variant_done_by 1977, per piece.

**Fix.** Store a confirmed-up-to number per device and stream.

**Test.** A second identical Done does work independent of the backlog.

**At HEAD.** Still present (shelf.rs:1470, called from engine.rs:1387)

### F-009 · Medium · Random runs never check what Register deletes or whom it removes

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-box-2+glue` / R-02, R-03, R-07, R-08
- **Location:** `crates/frt-box/tests/random_shelf.rs:711`

**Issue.** After `Register`, the test compares only byte and piece totals with a mirror built from the shelf's own `DiskOp`s. Whether a caller is authorized is also read from that mirror, not from the signed list. Two mistakes pass every test in this commit:
(1) `update_tag_keys` keeps removed devices on the list when the same tag is registered with fewer keys. The emitted `SpaceRecord` still names the removed device, so the test expects it to be authorized. No other test covers same-tag removal.
(2) `intersect_superseded_tag` drops all `Numbered` pieces of the old tag at a rotation, so unconfirmed log pieces are lost.
The probe commented "outsiders & removed devices" uses only `devices[20..24]`, which are never on any list.

**Evidence.** random_shelf.rs:713 `register` → shelf.rs:1555 `update_tag_keys` / 1694 `intersect_superseded_tag` → `mirror.apply` (714) → `check_mirror_sync` (715, totals only). No `verify_*_deletions` call follows. The tests with fixed rotations (shelf.rs:2539, random_shelf.rs:1102) hold no unconfirmed numbered piece at the rotation.

All places: crates/frt-box/tests/random_shelf.rs:711-722, 541-545, 593-597, 622-625, 752-768

**Fix.** Keep an independent model of tag → allowed keys from the accepted signed lists. After each `Register`, allow deletions only for expiry, pieces for removed devices, or pieces that all remaining keys have confirmed. Probe every removed key on every tag of the space.

**Test.** Register [ana, bob, eva], put log 1, re-register the same tag with [ana, eva]. Bob gets `Unknown` on all calls and log 1 is still there for Eva. Repeat with `replaces`.

**At HEAD.** Still present (crates/frt-box/tests/random_shelf.rs:711-722; test files unchanged)

### F-010 · Medium · Random runs accept any Put answer, even if nothing was stored

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-box-2+glue` / R-05, R-07, R-08
- **Location:** `crates/frt-box/tests/random_shelf.rs:549`

**Issue.** For an authorized `Put`, the test requires only that the answer is not `Unknown`.
- On `Ok`, it looks only at pieces from before the call. It never checks that the new piece is in the mirror.
- On `Full`, it never checks that protected bytes alone exceed a quota.
- Eviction is checked for order, not for need.
- The `Get` check says "verify exact bytes" but compares only `got[0].number`.
Concrete miss: suppose shelf.rs:1223 subtracted the numbered bytes of the space instead of those of the account. An account filled by numbered pieces of another space would then get a wrong `Full`, which R-05 forbids. The two dedicated quota tests use one space each, where both values are equal, and the random runs ignore `Full`.
A shelf that answers `Ok` and stores nothing would also pass the random runs. The dedicated tests would catch that one.

**Evidence.** random_shelf.rs:537 `put` → 551-556 → `verify_put_deletions` iterates `before.pieces` only (201).

All places: crates/frt-box/tests/random_shelf.rs:549-557, 201-289, 656-676

**Fix.** On `Ok`, require the piece with equal bytes in the mirror, unless all recipients already have it. On `Full`, recompute the protected bytes from the mirror. Before accepting an eviction, require that the quota would have been exceeded. Compare all variants returned by `Get`.

**Test.** Two spaces in one account. Fill the account with numbered pieces in space 1, then put in space 2: expect `Ok` and the oldest piece of space 1 evicted.

**At HEAD.** Still present (same lines)

**Checked.** random_shelf.rs:550 accepts everything except `Unknown`, and `verify_put_deletions` looks only at pieces from before the call.

### F-011 · Low · Get returns empty when the first number exceeds the budget

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-box-1` / —
- **Location:** `crates/frt-box/src/shelf.rs:1371`

**Issue.** With `max_bytes` 65,536 and a 100 KB piece, the answer is `Pieces([])`, the same as "nothing there". Hostile variants enlarge the group, so any budget below 13.5 MB can be stalled.

**Fix.** Return a distinct "needs N bytes" answer.

**Test.** Budget one byte below the group size.

**At HEAD.** Still present (shelf.rs:1402)

### F-012 · Low · Stream limit above 8,192 makes List answers undecodable

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-box-1` / R-04
- **Location:** `crates/frt-box/src/account.rs:290`

**Issue.** `validate` does not bound `max_streams_per_space` by `MAX_LIST_STREAMS`. With 10,000 streams on one tag, clients reject the answer with `WrongCount` (message.rs:314, 772).

**Fix.** Bound it in `validate`.

**Test.** The limit 8,193 is invalid.

**At HEAD.** Still present (`validate` unchanged; the limit can be set in frt-server/src/main.rs:238)

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (One member can wedge a space with protected pieces or streams)
- `dom:architecture`: F-002 (Shelf holds every stored payload in memory)
- `sub:frt-box-1`: F-007 (List hides streams that lost all their pieces)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-box-1`: F-003 (Fourth sender's newest Latest piece is refused); F-005 (65th rotation in 30 days is refused); F-006 (Retrying an accepted Register returns Refused); F-011 (Get returns empty when the first number exceeds the budget); F-012 (Stream limit above 8,192 makes List answers undecodable)
- `dom:concurrency-perf`: F-004 (Limits ignore bookkeeping for tiny pieces and retired tags); F-008 (Every Done rescans all stored pieces of the stream)
- `dom:testing`: F-009 (Random runs never check what Register deletes or whom it removes); F-010 (Random runs accept any Put answer, even if nothing was stored)

## 6. High-leverage tests to add

1. Hostile-member property test: whatever one key does within its limits, an honest numbered Put and key wrap still succeed.
2. Model test that predicts the exact Put outcome. The random runs accept any `Refused`, `Full` or `RateLimited` as long as nothing was deleted (tests/random_shelf.rs:550-556).
3. Repeat every accepted request once (lost answer) and compare outcome and state.
4. Differential run against a small independent model (signed lists, pieces, done sets) that predicts every outcome and every deletion.
5. Same-tag key removal and re-adding with pending `Numbered`, `Latest` and `ForDevice` pieces, probing removed keys on all tags.
6. Account quota across several spaces: `Full` exactly when protected bytes require it, and the smallest possible eviction.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- IPv4-mapped IPv6 addresses all fall into one signup bucket (shelf.rs:240-244), so IPv4 users would share 5 signups per hour. Not confirmed whether iroh ever passes such addresses.
- `Hello` on a new tag drops the caller's unread pieces on the old tag (1795-1817). This matches the wording of R-03 but strains R-07; it depends on the phase C client reading the old tag first.
- Memory and time figures are calculated from type sizes, not measured.
- The mutations above were traced by reading, not run (no builds allowed).
- The run times and pass results in the results document.
