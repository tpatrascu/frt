# Audit of `9f6b7db` · sync y2 implement phase D: signed wire messages, Byzantine-safe Stop and flood limits

Commit of 2026-12-26, range `9f6b7db^..9f6b7db`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 3 Critical, 3 High, 3 Medium, 1 Low

Every message between devices is signed, and each device checks it before it uses it. The exchange converges in the normal and the random runs, and a home that signs two histories is noticed.

A member of two spaces can stop the honest devices of one space with a genuine checkpoint of the other one (F-001). The home can accept changes that it can never read again, and then nobody gets past them (F-003). Both were reproduced at HEAD with a test, see section 7. F-002 freezes a home that orders a rotation whose key it does not have; this is corrected today. Of the three High findings, F-006 is still open: the limit for bytes in flight has no effect.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Critical | A genuine checkpoint of another space stops honest devices | `crates/frt-sync/src/exchange.rs:459` |
| F-002 | Critical | The home orders a rotation without having the new key and freezes | `crates/frt-sync/src/exchange.rs:403` |
| F-003 | Critical | The home accepts changes that it can never decode again | `crates/frt-sync/src/ordered.rs:630` |
| F-004 | High | Genuine messages can be replayed by another member | `crates/frt-sync/src/exchange.rs:290` |
| F-005 | High | A wrapped key exists only in the memory of one session | `crates/frt-sync/src/exchange.rs:60` |
| F-006 | High | The limit for bytes in flight has no caller | `crates/frt-sync/src/limits.rs:260` |
| F-007 | Medium | Two owners that rotate at the same time can keep a wrong key | `crates/frt-sync/src/exchange.rs:809` |
| F-008 | Medium | A dropped message is never asked for again | `crates/frt-sync/src/exchange.rs:364` |
| F-009 | Medium | Signatures are checked before the limit for floods | `crates/frt-sync/src/exchange.rs:346` |
| F-010 | Low | Three attack tests leave out the case that fails | `crates/frt-sync/src/exchange_tests.rs:520` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sim+frt-sync` | `crates/frt-sim/examples/times.rs` (197)<br>`crates/frt-sim/src/device.rs` (2)<br>`crates/frt-sim/src/files.rs` (6)<br>`crates/frt-sim/src/run.rs` (2)<br>`crates/frt-sim/src/world.rs` (280)<br>`crates/frt-sync/src/envelope.rs` (159)<br>`crates/frt-sync/src/exchange.rs` (969)<br>`crates/frt-sync/src/exchange_tests.rs` (698)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/limits.rs` (464)<br>`crates/frt-sync/src/message.rs` (887)<br>`crates/frt-sync/src/ordered.rs` (340)<br>`crates/frt-sync/src/tx.rs` (7)<br>`crates/frt-sync/src/tx_fdb.rs` (15)<br>`crates/frt-sync/src/tx_tests.rs` (11) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "8. D — Signed exchange, Byzantine-safe `Stop` and flood limits", as of 9f6b7db^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) All wire messages (`Have`, `Changes`, `Entries`, `KeyWrap`, `JoinRequest`, `JoinResponse`, `RemovedNotice`) carry `space_tag` (or `space` only inside encrypted/authenticated join handshake) and are signed by their sender's `DeviceKey`. | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sync/src/message.rs:44-113, 61-74 |
| R-02 | (step 1) Reject and ignore any message whose signature fails or whose sender is not an active certified device of the space — **never** mutate state or trigger `Stop` on an unverified message. | `sub:frt-sim+frt-sync` | Partial | F-001 | Signature, active device and tag are checked first (crates/frt-sync/src/exchange.rs:293-335). Checkpoints and batches are not bound to the space. |
| R-03 | (step 1) `Have` carries the sender's `HomeCheckpoint` for `log_number` (plus `row_hash` = `LtHash16::digest()`, `epoch`, `seen`). | `sub:frt-sim+frt-sync` | Met | — | crates/frt-sync/src/message.rs:117-130, crates/frt-sync/src/exchange.rs:883-895 |
| R-04 | (step 1) **Byzantine-safe `Stop` rules ([D5]):** - `HistoriesDiffer`: triggered **only** when a valid `HomeCheckpoint` or `OrderBatch` signed by the space's `home` at `(term, number)` disagrees with our own home-signed log hash at `number`. - `NumberUsedTwice`: triggered **only** from a home-signed `OrderBatch` containing our own `Device | `sub:frt-sim+frt-sync` | Broken | F-001 | Another space's home signature triggers HistoriesDiffer. RowsDiffer was silently narrowed from "active member" to "home only" (crates/frt-sync/src/exchange.rs:489), which is sensible but recorded nowhere. NumberMissing also fires from the home's `Have.seen` (crates/frt-sync/src/exchange.rs:998-1016). |
| R-05 | (step 1) **Forwarding:** any member can relay valid signed `OrderBatch`es and `KeyWrap`s to peers; the home orders verified `Envelope`s from active members without decrypting if running as a blind home, or decrypts and applies when running as a member device. | `sub:frt-sim+frt-sync` | Partial | F-005 | Batches relay. KeyWraps never do. No blind home: on_changes always decrypts (crates/frt-sync/src/exchange.rs:583). |
| R-06 | Write `limits.rs` (per-device flood protection, [section 12]): - Per-device token bucket / quota on the home and on peers: max envelopes per second, max unconfirmed bytes in flight, and max `Changes` accepted per device per exchange round (fair round-robin across devices so one device's backlog never starves others). - Excess me | `sub:frt-sim+frt-sync` | Partial | F-006, F-008, F-009 | Token buckets only. In-flight cap and round-robin are dead code. |
| R-07 | Exit check: All Y1 exchange tests pass with full signatures and encryption. A hostile non-home device sending spoofed `Have` hashes, fake `Entries`, forged `seen` maps, or bit-flipped envelopes cannot stop any honest device. A compromised/old-copy home signing two different histories for the same `(term, number)` still triggers `HistoriesDiffer` on both sides. Under a flooding device, honest members continue exchanging changes smoothly until the owner removes the flooder. | `sub:frt-sim+frt-sync` | Broken | F-001, F-002, F-003, F-004, F-010 | Hostile non-home members can stop or freeze the space. With logs of unequal length only the home stops, not "both sides". |
| R-08 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 9f6b7db^:plans/sync_y2_plan.md`) | `sub:frt-sim+frt-sync` | Met | — | No plan, spec or results file changed; no results document exists yet. |

## 4. Canonical findings

### F-001 · Critical · A genuine checkpoint of another space stops honest devices

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `security` / `sub:frt-sim+frt-sync` / R-02, R-04
- **Location:** `crates/frt-sync/src/exchange.rs:459`

**Issue.** `HomeCheckpoint` and `OrderBatch` are accepted on home key and term only. Their signed `space_tag` is never compared with this space. Scenario: device H is home of spaces 7 and 8, and Bob is a member of both. Bob sends a `Have` tagged for space 7 with H's genuine checkpoint of space 8. The hash differs, so Ana and H both save `HistoriesDiffer`. If the foreign number is higher than H's log, `ends` freezes H instead.

**Evidence.** Handle:333 checks only the outer tag → on_have:460 `cp.verify(home)` → 469 → 383 `member.stop`. A foreign OrderBatch does the same via 350 → 664/671.

All places: crates/frt-sync/src/exchange.rs:459-474, 346-353, 663-687

**Fix.** Require the tag to be one of this space's epoch tags, or sign the space id.

**Test.** One home, two spaces, cross-replay a checkpoint and a batch.

**At HEAD.** Still present (crates/frt-sync/src/exchange.rs:698-713, 1024-1040)

**Checked.** Reproduced at HEAD: a test in a copy of the repository sends such a `Have` to Ana and to the home. Both stop with `HistoriesDiffer { number: 1 }`.

### F-002 · Critical · The home orders a rotation without having the new key and freezes

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `bug` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/exchange.rs:403`

**Issue.** The home orders an epoch-rotating op from another device without having the new key. Any member, even a Reader, may revoke an own device (crates/frt-sync/src/governance.rs:595). The home commits epoch 2. After that `have`, `connect`, `local` and `entries` all return `Error::Bug("missing epoch 2 key")`. An honest owner removing a flooder from a non-home device causes the same freeze: its wrap is only sent once its own epoch is 2, and the home can no longer send that entry.
Member variant: a hostile member relays the home-signed rotation batch under the old tag before the key arrives. The victim then cannot send `Have`, and drops the home's KeyWrap because `connect` tags it with the unknown new tag (152, 333).

**Evidence.** on_changes:623 → order_envelopes → apply_gov_delta(None) → write:649 → after → tell_all → have → epoch_tag Err.

All places: crates/frt-sync/src/exchange.rs:403-408, 638, 867-870; crates/frt-sync/src/ordered.rs:914, 990-1002

**Fix.** Do not order or apply a rotation until its key is there.

**Test.** A Reader revokes its own second device; the home must still accept changes.

**At HEAD.** Home case fixed (ordered.rs, `offered`/`Taken::NoKey`); member variant not checked

**Checked.** `ordered.rs:914` passes `None` for the key of the new epoch, and `epoch_tag` then returns an error in every later call.

### F-003 · Critical · The home accepts changes that it can never decode again

- **Severity / Confidence / Category / Slice / Req:** Critical / high / `bug` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/ordered.rs:630`

**Issue.** A `Changes` message may have 4,524,288 bytes, but a stored `OrderBatch` only decodes up to 4,327,696. Nothing checks this before signing and committing. Scenario: any active member sends two envelopes with a 4,000,000-byte and a 400,000-byte change (about 4.40 MB). The home commits them. For every device that lacks the entry, `entries()` then fails with `Bug("corrupt stored OrderBatch")`. Nobody gets past that log number.

**Evidence.** Changes::decode:509-546 (count limit only) → order_envelopes → encode_batch_head → commit → on_have:516 → entries:922 → decode_order_sig:69 → TooLarge.

All places: crates/frt-sync/src/ordered.rs:630-649; crates/frt-sync/src/envelope.rs:36, 825-828; crates/frt-sync/src/message.rs:30

**Fix.** End the batch before its encoded size exceeds the limit. Also ensure one batch always fits in an `Entries` wire message.

**Test.** `Changes` at exactly MAX_MESSAGE_BYTES, then a third device catches up.

**At HEAD.** Still present (crates/frt-sync/src/ordered.rs:574-720, crates/frt-sync/src/envelope.rs:894)

**Checked.** Reproduced at HEAD: `Changes` with 4,390,914 bytes is ordered by the home (log number 2). A device that connects afterwards gets nothing, because the home returns `Bug("corrupt stored OrderBatch: TooLarge")`.

### F-004 · High · Genuine messages can be replayed by another member

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sim+frt-sync` / R-06, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:290`

**Issue.** This commit dropped the connection's `from` argument. `WireMessage` has no recipient, sequence number or freshness, so genuine messages can be replayed.
(1) Bob replays a `Have` that he received from Ana to the home, 128 times and then 64 times per second. Ana's bucket is drained and her real `Changes` are dropped. crates/frt-sync/src/limits.rs:205-207 claims this is impossible.
(2) While the home recovers lost entries, replaying Ana's older `Have` lowers `ends[Ana]`. The home then reuses numbers, which leads to HistoriesDiffer.

**Evidence.** All places: crates/frt-sync/src/exchange.rs:290-297, 364-366, 496-499; crates/frt-sync/src/message.rs:53-66

**Fix.** Pass the authenticated peer and require it to equal `wire.from`; never lower `ends` from an older message.

**Test.** Replay Ana's `Have` 200 times as Bob, then Ana's change must be ordered.

**At HEAD.** Mitigated in the transport (frt-net/src/links.rs:1756-1784); `Session` itself still does not bind it

### F-005 · High · A wrapped key exists only in the memory of one session

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:60`

**Issue.** Wrapped epoch keys exist only in the RAM of the session where they were queued, and each partner gets only its own package. No relay ever holds another device's package. `Entries` carry the newest tag, which a device without the key drops (333). Ana, offline during a rotation, is silently cut off if the home's session restarts first, or if she only reaches relays.

**Evidence.** All places: crates/frt-sync/src/exchange.rs:60, 88, 151-158, 272-275, 505-508, 975

**Fix.** Persist packages, or let any key holder re-wrap.

**Test.** Rotate, restart the home's session, connect Ana; also Ana only via Bob.

**At HEAD.** Fixed (`next_key`/`wrap`, crates/frt-sync/src/exchange.rs:587-627)

### F-006 · High · The limit for bytes in flight has no caller

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:frt-sim+frt-sync` / R-06
- **Location:** `crates/frt-sync/src/limits.rs:260`

**Issue.** `reserve_in_flight`, `release_in_flight` and `FairQueue` have no caller outside limits.rs, so `max_in_flight_bytes` has no effect. Replies are not limited either: 64 small `Have{log_number: 0}` per second each make a peer read, sign and send up to 4 MB (about 256 MB/s).

**Evidence.** All places: crates/frt-sync/src/limits.rs:260-291, 298-370; crates/frt-sync/src/exchange.rs:514-521

**Fix.** Charge replies per partner and use the queue, or remove it and correct the plan.

**Test.** 100 `Have(0)` against a large log must have bounded reply bytes.

**At HEAD.** Still present (crates/frt-sync/src/limits.rs:260, 298 without callers)

### F-007 · Medium · Two owners that rotate at the same time can keep a wrong key

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-sim+frt-sync` / R-05
- **Location:** `crates/frt-sync/src/exchange.rs:809`

**Issue.** A non-home owner stores its proposed key for epoch 2 at once. If another owner's rotation wins, the winning KeyWrap is skipped because epoch 2 "is known". That owner then uses a wrong tag and key; both sides drop everything silently.

**Evidence.** All places: crates/frt-sync/src/exchange.rs:809-811 (with crates/frt-sync/src/ordered.rs:432-441 from the previous phase)

**Fix.** Bind the key to the op that won.

**Test.** Two owners rotate concurrently.

**At HEAD.** Fixed (key tag bound to the op, on_key_wrap)

### F-008 · Medium · A dropped message is never asked for again

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-sim+frt-sync` / R-06, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:364`

**Issue.** A drop gives no signal and nothing retries. If Ana makes 1,000 quick changes, the home gets 1,000 `Have`s against 128 + 64/s. If the last `Have` or `Changes` is dropped, her changes stay unconfirmed until some other event. More than 32 MB of backlog on a fast link does the same. The clock only moves if the caller moves it, and nothing in frt-sim does, so the random runs never test refill.

**Evidence.** All places: crates/frt-sync/src/exchange.rs:364-369

**Fix.** Remember the ignored partner and send `Have` when tokens return.

**Test.** Default limits, 1,000 local changes, must converge without reconnecting.

**At HEAD.** Fixed (`ignored`, crates/frt-sync/src/exchange.rs:527)

### F-009 · Medium · Signatures are checked before the limit for floods

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-sim+frt-sync` / R-06
- **Location:** `crates/frt-sync/src/exchange.rs:346`

**Issue.** Up to 500 batches (1,000 Ed25519 checks) are verified before the flood check, so dropped messages still cost that CPU time. Replayed batches beyond a gap are charged 0 bytes, although nothing is taken.

**Evidence.** All places: crates/frt-sync/src/exchange.rs:346-363

**Fix.** Charge first; refund only when the log advances.

**Test.** Replay batches beyond a gap and assert the byte bucket falls.

**At HEAD.** Fixed (`brings_more`, crates/frt-sync/src/exchange.rs:995-1007)

### F-010 · Low · Three attack tests leave out the case that fails

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sim+frt-sync` / R-07
- **Location:** `crates/frt-sync/src/exchange_tests.rs:520`

**Issue.** The "another space" test only changes the outer tag, so it misses A. The equivocation test accepts a stop on one side. The flood test asserts nothing about in-flight bytes, fairness or refill.

**Evidence.** All places: crates/frt-sync/src/exchange_tests.rs:520-541, 577-612, 1257-1327

**At HEAD.** Not checked

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A genuine checkpoint of another space stops honest devices); F-004 (Genuine messages can be replayed by another member)
- `sub:frt-sync`: F-002 (The home orders a rotation without having the new key and freezes); F-003 (The home accepts changes that it can never decode again); F-005 (A wrapped key exists only in the memory of one session)
- `dom:concurrency-perf`: F-006 (The limit for bytes in flight has no caller)

**Tier 2: optional and polish (Medium, Low)**

- `dom:concurrency-perf`: F-007 (Two owners that rotate at the same time can keep a wrong key); F-009 (Signatures are checked before the limit for floods)
- `sub:frt-sim+frt-sync`: F-008 (A dropped message is never asked for again)
- `dom:testing`: F-010 (Three attack tests leave out the case that fails)

## 6. High-leverage tests to add

1. Property: a hostile active member may replay, reorder or re-wrap every genuine signed object of all its spaces and epochs; no honest device stops or returns `Error::Bug`.
2. Boundary: everything the home accepts as `Changes` can be stored, decoded and sent as `Entries`.
3. Random runs with rotations from non-home devices, session restarts, relay-only topologies and default limits with a moving clock.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested.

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

**Not verified:** - F-003 with fdb: I found no row size limit in the pinned fdb by searching constants, but did not trace a write of a 4.4 MB value. The in-memory path is certain.
- `connect` sends a queued RemovedNotice before the removal is ordered (crates/frt-sync/src/exchange.rs:144-147). If the op is refused, a current member is told that it was removed. The effect depends on the next phase.
- Whether long catch-ups on fast links exceed 64 messages/s; this needs measurements.
