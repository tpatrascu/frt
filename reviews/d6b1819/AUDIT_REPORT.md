# Audit of `d6b1819` · sync y2 implement phase B: encrypted envelopes, HPKE epoch key wraps and home signatures

Commit of 2026-12-26, range `d6b1819^..d6b1819`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 2 High, 2 Medium, 1 Low

The commit adds the encrypted and signed `Envelope`, the HPKE package for epoch keys, and the signatures of the home over order batches and checkpoints. Encoding, encryption and signatures are correct: I found no field that is left out of a signature or of the authenticated header.
The contracts around the home signatures have gaps. The verify functions accept a signature that the home made for another space (F-001). `OrderBatch::sign` creates batches that `OrderBatch::decode` refuses (F-002). A home that cannot decrypt cannot compute the hash that it must sign (F-003).
Nothing calls this code yet in this commit. F-001 and F-002 take effect with `9f6b7db` (sync y2 implement phase D: signed wire messages, Byzantine-safe Stop and flood limits), and a hostile member can use both to stop a space.
All five findings are still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Home signatures made for another space are accepted | `crates/frt-sync/src/envelope.rs:493` |
| F-002 | High | `OrderBatch::sign` signs batches that `OrderBatch::decode` refuses | `crates/frt-sync/src/envelope.rs:620` |
| F-003 | Medium | A home without the epoch key cannot compute the hash that it must sign | `crates/frt-sync/src/envelope.rs:567` |
| F-004 | Medium | Most signed and authenticated fields are never altered in a test | `crates/frt-sync/src/envelope.rs:971` |
| F-005 | Low | Opening a package leaves copies of the epoch key in memory | `crates/frt-sync/src/envelope.rs:372` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/crypto.rs` (1)<br>`crates/frt-sync/src/envelope.rs` (993)<br>`crates/frt-sync/src/lib.rs` (1) | R-01, R-02, R-03, R-04, R-05, R-06 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "6. B — Envelopes, epoch keys and home order signatures", as of d6b1819^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `space_tag(epoch_key, space) -> [u8; 32]` via `BLAKE3("frt v1 space tag", epoch_key \|\| space)` — changes completely on every epoch rotation so relays/servers cannot correlate a space across epochs. | `sub:frt-sync` | Met | — | crates/frt-sync/src/crypto.rs:477-483, used at crates/frt-sync/src/envelope.rs:112 and :153 |
| R-02 | (step 1) `Envelope`: - Plaintext body holds `count` canonical `LogPayload` items (batching up to `MESSAGE_LIMIT` changes under **one** Ed25519 signature, per [section 4]). - Header: `(space_tag, epoch, from: DeviceKey, number: u64, count: u32, nonce: [u8; 24])`. - Ciphertext: XChaCha20-Poly1305 under `epoch_key` with full header as AAD.  | `sub:frt-sync` | Met | — | crates/frt-sync/src/envelope.rs:38-162: the full header is authenticated, the nonce is fresh, and one signature covers up to 500 items |
| R-03 | (step 1) **`KeyWrap` (HPKE epoch key distribution):** - `EpochKeyPackage { space, epoch, owner: PersonKey, device: DeviceKey, enc_key: [u8; 32], ciphertext, sig_by_owner }`. - Owner seals `epoch_key` to each remaining active device's certified X25519 key via HPKE and signs the package with the owner's **person key**. - Recipients verify  | `sub:frt-sync` | Met | — | crates/frt-sync/src/envelope.rs:269-449. The comment at :348 leaves the check of `Role::Owner` to the caller, and `9f6b7db` adds that check |
| R-04 | (step 1) **`OrderBatch` and `HomeCheckpoint` (home signatures):** - `OrderBatch`: `{ space_tag, term, first_number, before_hash, entries: [OrderedItem], home_sig }` where `home_sig` covers `(space_tag, term, first_number, before_hash, after_hash, [envelope_hashes])`. The home signs encrypted envelopes without needing to decrypt them (rea | `sub:frt-sync` | Partial | F-001, F-002, F-003 | crates/frt-sync/src/envelope.rs:451-763: formats and signatures exist, but the space is not checked, the size is not limited when signing, and a blind home is not possible |
| R-05 | Exit check: Envelopes batching 1 to 500 changes round-trip, verify in one signature check, and reject any bit flip in `space_tag`, `epoch`, `from`, `number`, `count`, `nonce`, `body` or `signature`. Rotating an epoch changes `space_tag`, delivers the new key to all remaining devices via HPKE, and leaves a removed device unable to decrypt or recognize new envelopes. `OrderBatch` and `HomeCheckpoint` verify strictly against the space's home key. | `sub:frt-sync` | Partial | F-001, F-004 | crates/frt-sync/src/envelope.rs:796-992: the code rejects altered fields, but the tests leave many of them out, and a signature for another space of the same home is accepted |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d6b1819^:plans/sync_y2_plan.md`) | `sub:frt-sync` | Met | — | The commit changes no plan, specification or results document |

## 4. Canonical findings

### F-001 · High · Home signatures made for another space are accepted

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sync` / R-04, R-05
- **Location:** `crates/frt-sync/src/envelope.rs:493`

**Issue.** `HomeCheckpoint::verify` and `OrderBatch::verify_home` check only the key of the home. They do not take the expected `space_tag`, and no comment tells the caller to compare it. The comments promise that a hostile member who is not the home can never trigger `HistoriesDiffer`. This does not hold, because a device uses the same key as home of all its spaces.
1. Mallory is a member of the spaces 1 and 2, and both have the same home.
2. She takes a checkpoint that the home signed for space 1, with the same term and a number that space 2 has reached too.
3. She puts it into a signed `Have` for space 2, with the correct `space_tag` of space 2 in the message itself.
4. The receiver verifies the key of the home, finds another hash in its own log, and stops space 2 with `HistoriesDiffer`. This stop is saved.
A foreign `OrderBatch` in `Entries` has the same effect. A foreign checkpoint with a higher number also makes the home believe that it has lost entries, and then it gives no more numbers.

**Evidence.** crates/frt-sync/src/envelope.rs:492-496 and :661-679 verify only the key; promise at :9-10 and :453-454. In this commit nothing calls the functions. Since `9f6b7db`: crates/frt-sync/src/exchange.rs:460-471 there. Today: exchange.rs:691 compares only `have.space_tag`, :698 verifies the checkpoint without its tag, :705-711 returns `Stop::HistoriesDiffer`, :443-450 saves it. For batches: :1024 `verify_home`, :1031-1040 `differ`, before any envelope is opened. For lost entries: :734-737 and :563.

**Fix.** Pass the allowed tags of the space into both functions and refuse every other tag. The tags of earlier epochs must stay allowed for old batches.

**Test.** Create two spaces with the same home. Send the checkpoint and a batch of the first space inside `Have` and `Entries` of the second. Both must be ignored, and no stop may be saved.

**At HEAD.** Still present (crates/frt-sync/src/envelope.rs:554 and :787, crates/frt-sync/src/exchange.rs:698 and :1024).

### F-002 · High · `OrderBatch::sign` signs batches that `OrderBatch::decode` refuses

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/envelope.rs:620`

**Issue.** `sign` limits only the number of changes. `decode` also refuses everything over `MAX_ORDER_BATCH_BYTES`, which is 4,327,696 bytes. So the home can sign and store a batch that nobody can read again.
Since `9f6b7db`, a message may have 4,524,288 bytes. The home puts all envelopes of one message into one batch without looking at the size.
1. A hostile active member sends one `Changes` message with two envelopes of together about 4.4 MB.
2. The home orders them, signs one batch and stores it with the first log entry.
3. Whenever the home sends entries from there on, reading the stored batch fails with `corrupt stored OrderBatch: TooLarge`.
No device gets any later entry of this space from the home. Trying again does not help, because the stored batch stays. Honest devices do not cause it, since they send one envelope with at most 4,000,000 bytes.

**Evidence.** crates/frt-sync/src/envelope.rs:629-640 has no check of bytes, :755-758 refuses more than `MAX_ORDER_BATCH_BYTES` (:36). Today: crates/frt-sync/src/message.rs:36 and :692-729 limit the message and the number of items only; crates/frt-sync/src/ordered.rs:625-704 collects all envelopes and signs once; :1127-1134 stores the batch; :67-71 decodes it again; crates/frt-sync/src/exchange.rs:1332 and :1345 return the error.

**Fix.** Check the encoded length in `sign`. Let `order_envelopes` begin a new batch before the limit is reached.

**Test.** Let the home order two envelopes of 2.2 MB from one message, then ask for the entries from the start. All entries must arrive at another device.

**At HEAD.** Still present (crates/frt-sync/src/envelope.rs:734-784, crates/frt-sync/src/ordered.rs:696).

### F-003 · Medium · A home without the epoch key cannot compute the hash that it must sign

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:frt-sync` / R-04
- **Location:** `crates/frt-sync/src/envelope.rs:567`

**Issue.** The comment and the plan say that the home signs envelopes without decrypting them, so that a mailbox server can be the home later. The signature covers `after_hash`. The only definition of this hash, `after_log_entry`, covers the decrypted payload of every entry. A home without the epoch key has no payload, so it cannot compute a hash that the other devices accept. No such home exists yet, so nothing fails today. But the format does not keep its promise, and changing it later changes the hash of every log.

**Evidence.** crates/frt-sync/src/envelope.rs:567-569 (claim) and :620-649 (`after_hash` is an argument and is signed); crates/frt-sync/src/hash.rs:36-52 (`payload` goes into the hash). Receivers today compute the hash from the decrypted payloads: crates/frt-sync/src/exchange.rs:1043-1077.

**Fix.** Hash the envelope hash and the position of the entry instead of the payload. If a blind home is no longer a goal, remove the claim from the comment, the plan and the results.

**Test.** Order envelopes with a home that has no `EpochKey`. A member must accept the resulting batch.

**At HEAD.** Still present (crates/frt-sync/src/hash.rs, claim also in plans/sync_y2_results.md:40).

### F-004 · Medium · Most signed and authenticated fields are never altered in a test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/envelope.rs:971`

**Issue.** The comments claim more than the tests check. If one of these fields fell out of the signed or authenticated bytes, all tests would still pass:
- `OrderBatch`: `space_tag`, `first_number` and `before_hash`. The comment names `first_number`, but no test alters it.
- `HomeCheckpoint`: `space_tag`, `term` and `log_number`.
- `EpochKeyPackage`: every field except the signature itself.
- `Envelope`: `from`, `count` and `nonce` as part of the authenticated header. Without `from` there, a member could take the envelope of somebody else, sign it again and claim its changes.
The test for a removed device does not reach HPKE either. It fails because the address of the package is another device.
The code is correct today. I rate this Medium because these fields carry the security of the whole log.

**Evidence.** crates/frt-sync/src/envelope.rs:818-819 (comment), :870-897 (only `epoch`, `number` and `space_tag` are signed again), :926-928 with :367 (address check), :936-939, :971-991.

**Fix.** Alter each field in a loop, and sign again where the authenticated header must catch the change.

**Test.** Bob signs the envelope of Ana again with `from` set to his key. `open` must return `AeadFailed`. A package addressed again to a removed device and signed by the owner must return `HpkeFailed`.

**At HEAD.** Still present (crates/frt-sync/src/envelope.rs:1133-1161, with the same claim about `first_number`).

### F-005 · Low · Opening a package leaves copies of the epoch key in memory

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/envelope.rs:372`

**Issue.** `hpke_open` returns the epoch key in an ordinary `Vec<u8>`. `open` copies it into an ordinary array and then into `EpochKey`. Only `EpochKey` erases itself. The freed memory and the stack keep the other copies, so a core dump or swap can contain the key of the space.

**Evidence.** crates/frt-sync/src/envelope.rs:372-380; `hpke_open_raw` in crates/frt-sync/src/crypto.rs:584-597 returns `Vec<u8>`.

**Fix.** Return `Zeroizing<Vec<u8>>` and copy into a `Zeroizing<[u8; 32]>`.

**Test.** A check at compile time that `hpke_open` returns a type that erases itself.

**At HEAD.** Still present (crates/frt-sync/src/envelope.rs:373-381, and again at :482-484).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (Home signatures made for another space are accepted)
- `sub:frt-sync`: F-002 (`OrderBatch::sign` signs batches that `OrderBatch::decode` refuses)

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-003 (A home without the epoch key cannot compute the hash that it must sign)
- `dom:testing`: F-004 (Most signed and authenticated fields are never altered in a test)
- `dom:security`: F-005 (Opening a package leaves copies of the epoch key in memory)

## 6. High-leverage tests to add

- For every value of `total` from 1 to 500 and random envelope sizes: whatever `OrderBatch::sign` returns must survive `encode` and `decode`.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-001 and F-002 were reproduced with the code of `d656ee4`, in three temporary tests next to the exchange tests. Bob sent a checkpoint that the home had signed for another space: Ana and the home both stopped with `HistoriesDiffer`, and the stop was saved. A batch from the other space stopped Ana in the same way, in a message that named the tag of her own space.

For F-002, Bob sent one message with two envelopes. With 2.0 MB in total, all later entries reached Ana. With 4.4 MB, the home took the message and went on with its own changes, but every later contact with Ana failed with "corrupt stored OrderBatch: TooLarge". She stayed at entry 2, also after a restart of both.

**Not verified:**

- Nothing further.
