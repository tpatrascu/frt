# Audit of `9f6b7db` · sync y2 implement phase D: signed wire messages, Byzantine-safe Stop and flood limits

Commit of 2026-12-26, range `9f6b7db^..9f6b7db`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 3 Critical, 5 High, 8 Medium, 2 Low

Every message between devices is signed, and each device checks the signature, the membership and the tag before it uses it. The exchange converges in the normal and the random runs, and a home that signs two histories is noticed by the device with the longer log.

One member with valid keys can still break a space for everybody, in several ways:

- A genuine checkpoint of another space stops the honest devices for good (F-001).
- The home accepts changes that it can never read again, and nobody gets past them (F-003).
- A removal that arrives without its key freezes the home (F-002).
- Small changes in large envelopes make the home read gigabytes at once (F-005).
- With more than 4,096 devices, nobody can send its state anymore (F-008).

F-001 and F-003 were reproduced at HEAD with a test, see section 7. **F-001, F-003, F-005, F-007 and F-008 are still open at HEAD**, F-002 and F-006 are fixed, and F-004 is only prevented by the transport.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | A genuine checkpoint of another space stops honest devices | `crates/frt-sync/src/exchange.rs:459-474` |
| F-002 | Critical | A removal whose key is missing freezes the home | `crates/frt-sync/src/exchange.rs:403-408` |
| F-003 | Critical | The home accepts changes that it can never decode again | `crates/frt-sync/src/ordered.rs:630-640` |
| F-004 | High | Genuine messages can be replayed by another member | `crates/frt-sync/src/exchange.rs:290-369` |
| F-005 | High | Tiny changes in large envelopes make the home read gigabytes at once | `crates/frt-sync/src/exchange.rs:901` |
| F-006 | High | A wrapped key exists only in the memory of one session | `crates/frt-sync/src/exchange.rs:60-62` |
| F-007 | High | The limit for bytes in flight and the fair queue have no caller | `crates/frt-sync/src/limits.rs:260-291` |
| F-008 | High | With more than 4,096 devices, nobody can send its state anymore | `crates/frt-sync/src/message.rs:33` |
| F-009 | Medium | A dropped message is never asked for again | `crates/frt-sync/src/exchange.rs:364-369` |
| F-010 | Medium | Signatures are checked before the limit for floods | `crates/frt-sync/src/exchange.rs:341-369` |
| F-011 | Medium | Two owners that rotate at the same time can keep a wrong key | `crates/frt-sync/src/exchange.rs:809-811` |
| F-012 | Medium | An entry can be stored with the proof of another batch | `crates/frt-sync/src/ordered.rs:758-779` |
| F-013 | Medium | Removed devices still receive the state of the space | `crates/frt-sync/src/exchange.rs:203-209` |
| F-014 | Medium | Only one side notices that the histories differ | `crates/frt-sync/src/exchange.rs:467-474` |
| F-015 | Medium | A home without the keys cannot order anything, although the comment says so | `crates/frt-sync/src/exchange.rs:564-594` |
| F-016 | Medium | The flood test and the random runs leave out the cases that fail | `crates/frt-sim/src/world.rs:308` |
| F-017 | Low | A difference in the rows is not reported between members | `crates/frt-sync/src/exchange.rs:489` |
| F-018 | Low | Each signature of an envelope is checked twice | `crates/frt-sync/src/exchange.rs:570` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/examples/times.rs` (197)<br>`crates/frt-sim/src/device.rs` (2)<br>`crates/frt-sim/src/files.rs` (6)<br>`crates/frt-sim/src/run.rs` (2)<br>`crates/frt-sim/src/world.rs` (280)<br>`crates/frt-sync/src/envelope.rs` (159)<br>`crates/frt-sync/src/exchange.rs` (969)<br>`crates/frt-sync/src/exchange_tests.rs` (698)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/limits.rs` (464)<br>`crates/frt-sync/src/message.rs` (887)<br>`crates/frt-sync/src/ordered.rs` (340)<br>`crates/frt-sync/src/tx.rs` (7)<br>`crates/frt-sync/src/tx_fdb.rs` (15)<br>`crates/frt-sync/src/tx_tests.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "8. D — Signed exchange, Byzantine-safe `Stop` and flood limits", as of 9f6b7db^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) All wire messages (`Have`, `Changes`, `Entries`, `KeyWrap`, `JoinRequest`, `JoinResponse`, `RemovedNotice`) carry `space_tag` (or `space` only inside encrypted/authenticated join handshake) and are signed by their sender's `DeviceKey`. | `sub:frt-sim+frt-sync` | Partial | F-018 | every message is signed (message.rs:45-73, exchange.rs:294), but `KeyWrap` and `RemovedNotice` carry the plaintext space id (envelope.rs:388, message.rs:270) |
| R-02 | (step 1) Reject and ignore any message whose signature fails or whose sender is not an active certified device of the space — **never** mutate state or trigger `Stop` on an unverified message. | `sub:frt-sim+frt-sync` | Partial | F-001, F-004 | signature, membership and tag are checked first (exchange.rs:294-335), but a proof of another space can still cause `Stop` |
| R-03 | (step 1) `Have` carries the sender's `HomeCheckpoint` for `log_number` (plus `row_hash` = `LtHash16::digest()`, `epoch`, `seen`). | `sub:frt-sim+frt-sync` | Met | — | message.rs:117-130, exchange.rs:883-895 |
| R-04 | (step 1) **Byzantine-safe `Stop` rules ([D5]):** - `HistoriesDiffer`: triggered **only** when a valid `HomeCheckpoint` or `OrderBatch` signed by the space's `home` at `(term, number)` disagrees with our own home-signed log hash at `number`. - `NumberUsedTwice`: triggered **only** from a home-signed `OrderBatch` containing our own `Device | `sub:frt-sim+frt-sync` | Broken | F-001, F-017 | exchange.rs:459-493, 663-687 |
| R-05 | (step 1) **Forwarding:** any member can relay valid signed `OrderBatch`es and `KeyWrap`s to peers; the home orders verified `Envelope`s from active members without decrypting if running as a blind home, or decrypts and applies when running as a member device. | `sub:frt-sim+frt-sync` | Partial | F-006, F-015 | `OrderBatch` relay works. `KeyWrap` relay and blind home do not |
| R-06 | Write `limits.rs` (per-device flood protection, [section 12]): - Per-device token bucket / quota on the home and on peers: max envelopes per second, max unconfirmed bytes in flight, and max `Changes` accepted per device per exchange round (fair round-robin across devices so one device's backlog never starves others). - Excess me | `sub:frt-sim+frt-sync` | Partial | F-004, F-007, F-009, F-010 | token buckets only. In-flight cap and round-robin are not connected |
| R-07 | Exit check: All Y1 exchange tests pass with full signatures and encryption. A hostile non-home device sending spoofed `Have` hashes, fake `Entries`, forged `seen` maps, or bit-flipped envelopes cannot stop any honest device. A compromised/old-copy home signing two different histories for the same `(term, number)` still triggers `HistoriesDiffer` on both sides. Under a flooding device, honest members continue exchanging changes smoothly until the owner removes the flooder. | `sub:frt-sim+frt-sync` | Broken | F-001, F-002, F-003, F-008, F-014, F-016 | a single member can stop or wedge the space |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 9f6b7db^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync` | Met | — | no plan, spec or results file changed. `sync_y2_results.md` does not exist yet, so phase D has no recorded results |

## 4. Canonical findings

### F-001 · Critical · A genuine checkpoint of another space stops honest devices

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `security` / `sub:frt-sim+frt-sync` / R-04, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:459-474`

**Issue.** The `space_tag` inside a `HomeCheckpoint` or `OrderBatch` is signed but never compared with this space. Device keys are per device, not per space, so one home can serve spaces A and B. Bob is a member of both. He puts B's genuine checkpoint (term 1, number 5) into a `Have` for A, with matching `log_number` and `log_hash`. The home and every other device of F-001 then save `HistoriesDiffer` and stop for good. A B-batch inside `Entries` does the same.

**Evidence.** handle:333 checks only the outer tag -> on_have:460 `cp.verify(home)` ok -> 467-473 `Stop` -> 383 saved. For batches: 350 `verify_home` ok -> 671-674 `Stop`.

All places: exchange.rs:459-474, 346-353, 663-675

**Fix.** Require the checkpoint and batch tag to be one of this space's `frt_epochs` tags, and reject mismatches in `Entries::decode`.

**Test.** Two spaces with one home; cross-feed a checkpoint and a batch, and expect no `Stop`.

**At HEAD.** Still present (exchange.rs:698-712, 1024-1040)

**Checked.** Reproduced at HEAD: a test in a copy of the repository sends such a `Have` to Ana and to the home. Both stop with `HistoriesDiffer { number: 1 }`. Reproduced at HEAD: a test in a copy of the repository sends such a `Have` to Ana and to the home. Both stop with `HistoriesDiffer { number: 1 }`.

### F-002 · Critical · A removal whose key is missing freezes the home

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `bug` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/exchange.rs:403-408`

**Issue.** The epoch advances without its key, and then every `have()` fails with `Error::Bug`.
- Any member, even a Reader, sends `RemoveDevice` for an own device (an everyday action in the spec). The home applies it with key `None` and is at epoch 2 without a key. After that, connect, local and entries all fail on the home, and nobody ever receives the removal.
- An owner on a non-home device causes the same. Its package for the home is never sent, because 264 and 151 look up `meta.epoch`, which is still 1.
- `Session::local_gov` on the home with a rotating operation commits first and then returns `Err`.
- Bob relays the genuine removal batch under the old tag to Ana, who has no key 2 yet. Ana is wedged: she cannot send a `Have`, and the home's `connect` wrap uses the new tag (152-156), which she drops at 333.
- In this state a non-home `local` saves the change and then returns `Err` (194-198), so the user makes it twice.

**Evidence.** on_changes:623 -> order_envelopes -> apply_gov_delta(None) -> after -> tell_all -> have -> epoch_tag -> Bug.

All places: exchange.rs:403-408, 638, 867-871, 975; ordered.rs:594-614, 914

**Fix.** Do not order or apply a rotation before its key is there, and tag `Have` with the newest known epoch.

**Test.** A Writer on a non-home device revokes its own second device; everybody must still converge.

**At HEAD.** Fixed (ordered.rs:641-647, exchange.rs:1463)

**Checked.** At HEAD the home orders no removal without its key (`Taken::NoKey`), and a device without the newest key uses the newest epoch that it knows (`exchange.rs:1463-1475`). So the cases of the home and of Ana are both fixed.

### F-003 · Critical · The home accepts changes that it can never decode again

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `bug` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/ordered.rs:630-640`

**Issue.** The home signs and stores batches that it cannot read back. `Changes` may be 4,524,288 bytes long, but `OrderBatch::decode` refuses more than 4,327,696. Bob sends one `Changes` with two envelopes (4.0 MB and 0.4 MB). The home orders both in one batch. From then on, every device behind that entry makes `entries()` fail with `Error::Bug`, so nobody gets past it. A Reader can do this too, because refused payloads are still logged.

**Evidence.** handle -> on_changes:623 -> sign (no size check) -> encode_batch_head -> write; later on_have:516 -> entries:922 -> decode_order_sig -> TooLarge -> Bug.

All places: ordered.rs:630-640; envelope.rs:36, 673-723, 832-835; message.rs:509-546

**Fix.** Close a batch before it exceeds the limit, check the size in `sign`, and limit the total body size in `Changes::decode`.

**Test.** A 4.0 MB + 0.4 MB message from Bob, then a lagging Ana must catch up.

**At HEAD.** Still present (ordered.rs:696, envelope.rs:894, message.rs:693)

**Checked.** Reproduced at HEAD: `Changes` with 4,390,914 bytes is ordered by the home (log number 2). A device that connects afterwards gets nothing, because the home returns `Bug("corrupt stored OrderBatch: TooLarge")`. Reproduced at HEAD: `Changes` with 4,390,914 bytes is ordered by the home (log number 2). A device that connects afterwards gets nothing, because the home returns `Bug("corrupt stored OrderBatch: TooLarge")`.

### F-004 · High · Genuine messages can be replayed by another member

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync` / R-02, R-06, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:290-369`

**Issue.** A `WireMessage` names no recipient and has no freshness, and this commit removed the transport's `from`. Bob replays a `Have` that Ana once signed for him to the home, 64 times per second. Each copy is valid and is charged to Ana's bucket, so her real `Changes` are dropped. The home also sends its answers, up to 4 MB each, to Ana. If the home has lost entries, a replayed old `Have` lowers `ends` (498) and unfreezes it too early.

**Evidence.** 294 valid -> 318 Ana is active -> 333 old tag is retained -> 366 `check_message(ana)` debits.

All places: exchange.rs:290-369; message.rs:45-59

**Fix.** Sign recipient plus session nonce, or pass the authenticated peer and require it to equal `wire.from`.

**Test.** Bob replays one `Have` of Ana 200 times; Ana's next change must still be ordered.

**At HEAD.** Mitigated outside the session (crates/frt-net/src/links.rs:1765-1792 binds the author to the connection); the message itself is unchanged

### F-005 · High · Tiny changes in large envelopes make the home read gigabytes at once

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/exchange.rs:901`

**Issue.** A batch head stores the complete envelope even if only a slice is used, and `tx.log` counts only payload bytes. Bob sends envelopes (k-1, k) in which the already ordered item is a 3.9 MB filler and the new one is tiny. Each tiny entry then holds 3.9 MB of proof. After 500 of them (about 8 minutes within the default limits), one `Have` of a lagging device makes the home read about 2 GB and copy it again. It runs out of memory at every such contact. Splitting by row bytes also stores the full envelope once per split.

**Evidence.** order_envelopes:578-619 -> encode_batch_head; on_have:516 -> entries:901 -> log limit ignores `order_sig`.

All places: exchange.rs:901; tx_fdb.rs:1045-1053, 1073; ordered.rs:617-640

**Fix.** Count `order_sig` in the limit, read heads one at a time, and refuse or trim overlapping prefixes.

**Test.** 500 overlapping envelopes, then assert the bytes read by one `entries()` call.

**At HEAD.** Still present (exchange.rs:1313, ordered.rs:679)

**Checked.** The limit of `log` counts only the payload, in this commit (`tx_fdb.rs:1045-1054`) and at HEAD (`tx_fdb.rs:1403-1412`). The amount of 2 GB is calculated and was not measured.

### F-006 · High · A wrapped key exists only in the memory of one session

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:60-62`

**Issue.** Packages live only in memory and are sent only to their addressee, so the relay branch at 825 never receives anything. Ana is offline during a removal and the home restarts: no device can ever give her key 2. Meeting Bob does not help either. He has no package for her, and he tags all `Entries` with the new tag, so she drops even old ones that she could read.

**Evidence.** all four senders use `.get(&(epoch, partner))`.

All places: exchange.rs:60-62, 151-158, 504-510, 600-609, 825-828

**Fix.** Save wraps, or wrap again on demand from `frt_epochs`, and answer under the tag of the requester.

**Test.** Removal while Ana is offline, restart the home, Ana meets only Bob.

**At HEAD.** Fixed (exchange.rs:588-622, 1305)

### F-007 · High · The limit for bytes in flight and the fair queue have no caller

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sim+frt-sync` / R-06
- **Location:** `crates/frt-sync/src/limits.rs:260-291`

**Issue.** "max unconfirmed bytes in flight" and "fair round-robin across devices" exist only as helpers. `reserve_in_flight` and `FairQueue` have no caller outside limits.rs, and `max_in_flight_bytes` is never enforced. `on_changes` orders a whole message of one device synchronously.

**Evidence.** All places: limits.rs:260-291, 298-370

**Fix.** Use both in `on_changes`, or remove them and mark the requirement open.

**Test.** An interleaved backlog through `Session`, not through `FairQueue` alone.

**At HEAD.** Still present (limits.rs:260, 298, no callers)

**Checked.** Answers have no limit either: each small `Have` with an old log number makes the home read, sign and send up to 4 MB.

### F-008 · High · With more than 4,096 devices, nobody can send its state anymore

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/message.rs:33`

**Issue.** `Have` with more than 4,096 `seen` entries cannot be decoded, but the sender does not limit it. The limit is new in this commit. One member certifies 4,097 own devices (`AddDevice` needs no owner) and lets each send one change. From then on, every device's `Have` is refused by everybody, permanently. Each new device also brings its own flood quota.

**Evidence.** append:1046 adds to `seen` -> have_with sends all -> Have::decode `WrongCount`.

All places: message.rs:33, 472-475; exchange.rs:870, 874-895

**Fix.** Limit devices per person and space, and send `seen` in parts.

**Test.** A log with 4,097 authors must still synchronize.

**At HEAD.** Still present (message.rs:571)

**Checked.** At HEAD, `have_with` still sends all numbers (`exchange.rs:1268-1295`), `read_numbers` still refuses more than 4,096 (`message.rs:569-573`), and no rule limits the devices of a person.

### F-009 · Medium · A dropped message is never asked for again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-06, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:364-369`

**Issue.** Honest bursts are dropped with the default limits, and nothing asks again. 200 quick single changes on the home send 200 `Have` to each partner (burst 128, then 64/s). If the last `Have` or `Entries` is dropped, both sides stay different until the next contact or change. The same happens to a large backlog above 32 MiB that arrives faster than 4 MiB/s.

**Evidence.** local:203 one `Have` per change -> check_message `MessageRate` -> `Ok(vec![])`, no reminder.

All places: exchange.rs:364-369; limits.rs:36-48

**Fix.** Remember ignored senders and send them a `Have` later; combine own `Have`s.

**Test.** 200 changes at one moment with the default config, advance the clock, expect equality.

**At HEAD.** Fixed (exchange.rs:130, 205, 527)

### F-010 · Medium · Signatures are checked before the limit for floods

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync` / R-06
- **Location:** `crates/frt-sync/src/exchange.rs:341-369`

**Issue.** The quota is checked after the expensive work. A replayed `Entries` with 500 genuine single-entry batches costs 1,000 Ed25519 checks, even if it is then dropped. Bytes are charged as 0 if any batch is beyond our log, even behind a gap that brings nothing, so up to 64 messages of 4.5 MB per second are free.

**Evidence.** 346-353 `verify_home` for all -> 364 `check_message`.

**Fix.** Charge first, and refund only after the log has advanced.

**Test.** Count signature checks for a device over its quota.

**At HEAD.** Fixed (exchange.rs:995-1005)

### F-011 · Medium · Two owners that rotate at the same time can keep a wrong key

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:809-811`

**Issue.** The first key of an epoch wins forever. Owner Bob removes X while offline and stores his own key for epoch 2. Meanwhile, the home removes Y with another epoch-2 key. Bob ignores the home's package, because `contains_key(2)`. All tags differ for him, so he is cut off permanently.

**Evidence.** All places: exchange.rs:809-811; ordered.rs:432-441

**Fix.** Keep proposed keys apart until the operation is ordered, and identify keys by tag.

**Test.** Two owners rotate at the same time.

**At HEAD.** Fixed (key is matched by tag, exchange.rs:1105-1110)

### F-012 · Medium · An entry can be stored with the proof of another batch

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/ordered.rs:758-779`

**Issue.** `Ref(head) if head >= b.first_number` does not check that this head is the same batch. Ana has batch A = [1..2]. The home returns to an old copy and orders a delayed `Changes` as B = [1..3]. Ana stores entry 3 as `Ref(1)`, which is A. She can never relay entry 3. If the home loses it again, it waits for it forever and refuses local changes.

**Evidence.** receive_inner:774 -> entries:924 -> sends A -> the receiver already has it -> no answer.

**Fix.** Read the head and compare its first and last number and hash.

**Test.** This sequence, then Ana alone serves Bob.

**At HEAD.** Still present (ordered.rs:943)

### F-013 · Medium · Removed devices still receive the state of the space

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-sim+frt-sync` / -
- **Location:** `crates/frt-sync/src/exchange.rs:203-209`

**Issue.** Removed devices stay in `partners`. Only `connect` and `local_gov` leave them out. After Bob's removal, each later change sends him a readable `Have` with the epoch, log height and the change counts of all devices.

**Evidence.** All places: exchange.rs:203-209, 858-865

**Fix.** Filter partners by active membership in every sender.

**Test.** No message for Bob except the notice after his removal.

**At HEAD.** Fixed (exchange.rs:1230-1246)

### F-014 · Medium · Only one side notices that the histories differ

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/exchange.rs:467-474`

**Issue.** The exit check asks for `HistoriesDiffer` "on both sides". If the logs have different lengths, only the longer side stops. It then answers nothing, so the shorter side never learns of the fork. The test accepts one stop (`stops.contains`).

**Evidence.** All places: exchange.rs:467-474, 514-545; exchange_tests.rs:577-612

**Fix.** Send the conflicting home-signed proof when stopping.

**Test.** Assert both devices for `more_at_home = 2`.

**At HEAD.** Still present (exchange_tests.rs:569)

### F-015 · Medium · A home without the keys cannot order anything, although the comment says so

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:564-594`

**Issue.** There is no path for a blind home. `on_changes` must decrypt, and `after_hash` is calculated from the plaintext payload, so the format itself excludes it. The comment in envelope.rs:604-606 claims the opposite.

**Evidence.** All places: exchange.rs:564-594; ordered.rs:594-638

**Fix.** Chain over envelope hashes, or mark it open in the plan.

**Test.** Order with a home that has no epoch key.

**At HEAD.** Still present (exchange.rs:857-862)

### F-016 · Medium · The flood test and the random runs leave out the cases that fail

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sim/src/world.rs:308`

**Issue.** The flood test never removes the flooder and uses only a special config. The random runs have no hostile device, no rotation and no clock. The required rate for old copies was halved (1/50 to 1/100), and `Ref` heads are checked only for their number, which hides (F-012).

**Evidence.** All places: exchange_tests.rs:1257-1327; crates/frt-sim/src/world.rs:308-337, 624-628, 956-957

**Fix.** Cover the exit check literally, and check that each `Ref` head covers its entry.

**At HEAD.** Not checked

**Checked.** The test with a message of another space changes only the outer tag (`exchange_tests.rs:520-541`), so it misses (F-001).

### F-017 · Low · A difference in the rows is not reported between members

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:frt-sim+frt-sync` / R-04
- **Location:** `crates/frt-sync/src/exchange.rs:489`

**Issue.** The plan lets any active member's `Have` show `RowsDiffer`. Only the home's does, and a different peer is not reported in any way.

**Fix.** Report a difference without stopping.

**At HEAD.** Still present (exchange.rs:727)

### F-018 · Low · Each signature of an envelope is checked twice

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-sim+frt-sync` / R-01
- **Location:** `crates/frt-sync/src/exchange.rs:570`

**Issue.** Each envelope signature is checked twice, since `open` checks it again (envelope.rs:152). Plaintext space ids in `KeyWrap` also link epochs for a relay.

**Evidence.** All places: exchange.rs:570+583, 695+703

**Fix.** Check each signature once, and let `open` take an envelope whose signature is already checked.

**At HEAD.** Double check still present (847+860, 1048+1054); space id not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A genuine checkpoint of another space stops honest devices); F-004 (Genuine messages can be replayed by another member); F-008 (With more than 4,096 devices, nobody can send its state anymore)
- `sub:frt-sync`: F-003 (The home accepts changes that it can never decode again)
- `dom:concurrency-perf`: F-005 (Tiny changes in large envelopes make the home read gigabytes at once); F-007 (The limit for bytes in flight and the fair queue have no caller)
- `sub:docs`: F-014 (Only one side notices that the histories differ); F-015 (A home without the keys cannot order anything, although the comment says so); F-017 (A difference in the rows is not reported between members)

**Tier 2: optional and polish (Medium, Low)**

- `sub:docs`: F-012 (An entry can be stored with the proof of another batch)
- `dom:testing`: F-016 (The flood test and the random runs leave out the cases that fail)
- `dom:concurrency-perf`: F-018 (Each signature of an envelope is checked twice)

Nothing to do at HEAD: F-002, F-006, F-009, F-010, F-011, F-013

## 6. High-leverage tests to add

1. Hostile property test: one member with valid keys sends any decodable message, including proofs of a second space with the same home, replays of others, overlapping envelopes and maximum sizes. Honest devices must never stop or return `Bug`, and must converge.
2. Random runs with removals from every role and device, lost key wraps and restarts. Each active device must reach the current epoch.
3. Relay property: for every log number on every device, `entries(number - 1)` returns batches that contain it, within fixed byte and memory limits.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

F-001 and F-003 were reproduced at HEAD (`595e6f4`), in a copy outside of the repository. Both tests fail there. They can be added to `crates/frt-sync/src/exchange_tests.rs` as they are:

```rust
/// A device can be the home of several spaces, and a member of two of them can send anything that the
/// home has signed for the other one.
#[test]
fn a_checkpoint_of_another_space_stops_nobody() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let schema = schema();
    let mut world = in_memory(&schema);
    world.local(home, vec![insert(1, "a")]);
    world.local(home, vec![insert(2, "b")]);
    connect_all(&mut world);
    world.settle().unwrap();

    let other = space_tag(&EpochKey::from_bytes([0x66; 32]), 8);
    let foreign = HomeCheckpoint::sign(&secret_of(home), other, 1, 1, Hash([9; 32]));
    let messages = session(&schema, bob).connect(&world.txs[index(bob)], ana).unwrap();
    let have = messages.into_iter().find_map(|out| match out.message.message {
        Message::Have(have) => Some(have),
        _ => None,
    });
    let mut have = have.unwrap();
    have.checkpoint = Some(foreign);
    for to in [ana, home] {
        let bytes = WireMessage::sign(&secret_of(bob), Message::Have(have.clone())).encode();
        let _ = world.deliver(&Letter { from: bob, to, bytes });
    }
    assert_eq!([ana, home].map(|device| world.meta(device).stopped), [None, None]);
}

/// What the home accepts, it must be able to read and to send on.
#[test]
fn the_home_can_send_on_everything_that_it_orders() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let schema = schema();
    let mut world = in_memory(&schema);
    let seal = |id: u64, bytes: usize| {
        let long = [(NOTE, text(&"x".repeat(bytes)))];
        let steps = vec![insert(id, &format!("t{id}")), update(id, &long)];
        let items = [LogPayload::Data(change(steps)).encode()];
        Envelope::seal(7, 1, &epoch1_key(), &secret_of(ana), id, &items).unwrap()
    };
    let changes = Changes {
        space_tag: space_tag(&epoch1_key(), 7),
        envelopes: vec![seal(1, 3_990_000), seal(2, 400_000)],
    };
    let bytes = WireMessage::sign(&secret_of(ana), Message::Changes(changes)).encode();
    world.deliver(&Letter { from: ana, to: home, bytes }).unwrap();
    assert_eq!(world.meta(home).log_number, 2);

    world.letters.clear();
    world.connect(bob, home);
    assert_eq!(world.settle().map(|_| ()), Ok(()));
    assert_eq!(world.meta(bob).log_number, 2);
}
```

**Not verified:**

- Whether fdb accepts a log row with a 4 MB payload plus a 4.4 MB proof (F-003). With the memory store it does.
- Real CPU time for F-010. I only counted the signature checks.
- If an owner removes the home's person or device, `handle:318` makes everybody ignore the home. Nothing forbids it, but moving the home is planned for Y4, so this may be intended.
