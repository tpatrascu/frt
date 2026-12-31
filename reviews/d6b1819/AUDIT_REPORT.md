# Audit of `d6b1819` · sync y2 implement phase B: encrypted envelopes, HPKE epoch key wraps and home signatures

Commit of 2026-12-26, range `d6b1819^..d6b1819`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Low

Envelopes, wrapped epoch keys, checkpoints and batches are encoded with fixed limits and signed in full. Reading the encoders and decoders side by side showed no field that is left out.

Only two small points remain: copies of a key that are not erased, and a comment that promises more than the test does.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | An unwrapped epoch key leaves copies in memory | `crates/frt-sync/src/envelope.rs:372` |
| F-002 | Low | The tamper test flips one bit for each field, not every bit | `crates/frt-sync/src/envelope.rs:823` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/src/crypto.rs` (1)<br>`crates/frt-sync/src/envelope.rs` (993)<br>`crates/frt-sync/src/lib.rs` (1) | R-01, R-02, R-03, R-04, R-05, R-06 |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "6. B — Envelopes, epoch keys and home order signatures", as of d6b1819^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | (step 1) `space_tag(epoch_key, space) -> [u8; 32]` via `BLAKE3("frt v1 space tag", epoch_key \|\| space)` — changes completely on every epoch rotation so relays/servers cannot correlate a space across epochs. | `sub:frt-sync` | Met | — | crypto.rs `space_tag` (derive_key over key and space) |
| R-02 | (step 1) `Envelope`: - Plaintext body holds `count` canonical `LogPayload` items (batching up to `MESSAGE_LIMIT` changes under **one** Ed25519 signature, per [section 4]). - Header: `(space_tag, epoch, from: DeviceKey, number: u64, count: u32, nonce: [u8; 24])`. - Ciphertext: XChaCha20-Poly1305 under `epoch_key` with full header as AAD.  | `sub:frt-sync` | Met | — | envelope.rs:94-162; full 108-byte header is AAD, fresh nonce, one signature |
| R-03 | (step 1) **`KeyWrap` (HPKE epoch key distribution):** - `EpochKeyPackage { space, epoch, owner: PersonKey, device: DeviceKey, enc_key: [u8; 32], ciphertext, sig_by_owner }`. - Owner seals `epoch_key` to each remaining active device's certified X25519 key via HPKE and signs the package with the owner's **person key**. - Recipients verify  | `sub:frt-sync` | Met | — | envelope.rs:271-449; the `Role::Owner` check is left to the caller and documented (:348) |
| R-04 | (step 1) **`OrderBatch` and `HomeCheckpoint` (home signatures):** - `OrderBatch`: `{ space_tag, term, first_number, before_hash, entries: [OrderedItem], home_sig }` where `home_sig` covers `(space_tag, term, first_number, before_hash, after_hash, [envelope_hashes])`. The home signs encrypted envelopes without needing to decrypt them (rea | `sub:frt-sync` | Met | — | envelope.rs:456-764 (blind home: see UNVERIFIED) |
| R-05 | Exit check: Envelopes batching 1 to 500 changes round-trip, verify in one signature check, and reject any bit flip in `space_tag`, `epoch`, `from`, `number`, `count`, `nonce`, `body` or `signature`. Rotating an epoch changes `space_tag`, delivers the new key to all remaining devices via HPKE, and leaves a removed device unable to decrypt or recognize new envelopes. `OrderBatch` and `HomeCheckpoint` verify strictly against the space's home key. | `sub:frt-sync` | Partial | F-002 | behaviour holds in the code; tests do not isolate all of it F-002 |
| R-06 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d6b1819^:plans/sync_y2_plan.md`) | `sub:frt-sync` | Met | — | commit touches no plan, spec or results document |

## 4. Canonical findings

### F-001 · Low · An unwrapped epoch key leaves copies in memory

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-sync` / R-01
- **Location:** `crates/frt-sync/src/envelope.rs:372`

**Issue.** The unwrapped epoch key arrives as a plain `Vec<u8>`. `raw.try_into()` copies it to a plain array and frees the heap buffer without clearing it, and `EpochKey::from_bytes` copies again. Every key unwrap leaves the shared key in freed heap and on the stack, readable in a core dump or swap despite `ZeroizeOnDrop` on `EpochKey`.

**Evidence.** `EpochKeyPackage::open` → `DeviceSecret::hpke_open` → `hpke_open_raw` returns `Vec<u8>` (crypto.rs:584-597).

All places: crates/frt-sync/src/envelope.rs:372-380

**Fix.** Return `Zeroizing<Vec<u8>>` and copy into a `Zeroizing<[u8; 32]>`.

**Test.** A type-level assertion that `hpke_open` returns a zeroizing type.

**At HEAD.** Still present (envelope.rs:373-381, and again in the newer key wrap at :482-484).

### F-002 · Low · The tamper test flips one bit for each field, not every bit

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/envelope.rs:823`

**Issue.** The comment says "flipping ANY bit", but one bit (or one replacement value) per field is tried, and all of those already fail at the signature. Only `space_tag`, `epoch` and `number` are re-signed to test the AAD. If `from` were dropped from the AAD, all tests would still pass, and member Bob could take Ana's envelope, set `from` to himself, re-sign and claim her changes. The code is correct today; only the test is missing.
Also, `packages[i].open(&removed)` fails at the address comparison (:367), so that test never reaches HPKE.

**Evidence.** All places: crates/frt-sync/src/envelope.rs:823-897, 926-928

**Fix.** Bob re-signs Ana's body with `from = Bob` → `AeadFailed`; re-address a package to the removed device with a valid owner signature → `HpkeFailed`.

**At HEAD.** Still present for `from` (envelope.rs:1008-1034).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (An unwrapped epoch key leaves copies in memory)
- `dom:testing`: F-002 (The tamper test flips one bit for each field, not every bit)

## 6. High-leverage tests to add

1. Authorship theft: another member re-signs a captured envelope.
2. Exhaustive single-bit flips over the encoded envelope, package, batch and checkpoint: each must fail decode or verification.
3. Re-addressed `EpochKeyPackage` with a valid owner signature: `open` by the wrong device must fail in HPKE.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - envelope.rs:567-569 says a home can sign without decrypting. `after_hash` is a caller argument, but the log hash covers the payload (hash.rs:36-52), and the receiver at HEAD recomputes it from decrypted payloads (exchange.rs:1054 onward). A home without the epoch key seems unable to produce a valid `after_hash`. No such home exists yet, and the plan makes both statements, so this is a question about the design.
- `OrderBatch::sign` does not enforce `MAX_ORDER_BATCH_BYTES`, though `decode` does. I found no HEAD caller that exceeds it, but did not prove this for the commits in between.
