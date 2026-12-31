# Audit of `d6f1f30` · sync y2 implement phase A: crypto primitives, identity certs, invitations and LtHash16

Commit of 2026-12-26, range `d6f1f30^..d6f1f30`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 4 Low

Signatures, key wrapping, certificates and invitations use the libraries correctly. All signatures are verified strictly, and each kind of message has its own domain.

The six digits for pairing do not cover the X25519 key (F-001). An attacker in the middle could replace that key without changing the digits. No pairing flow uses the function at this commit.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The pairing digits do not cover the encryption key of the new device | `crates/frt-sync/src/identity.rs:172` |
| F-002 | Low | A check for canonical keys can never fail | `crates/frt-sync/src/crypto.rs:181` |
| F-003 | Low | The test for a small-order `R` also passes without the strict check | `crates/frt-sync/src/crypto.rs:747` |
| F-004 | Low | Whoever can read an unused invitation row can use the invitation | `crates/frt-sync/src/identity.rs:198` |
| F-005 | Low | A failing random source of the system causes a panic | `crates/frt-sync/src/crypto.rs:552` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/Cargo.toml` (6)<br>`crates/frt-sync/src/change.rs` (40)<br>`crates/frt-sync/src/crypto.rs` (910)<br>`crates/frt-sync/src/hash.rs` (247)<br>`crates/frt-sync/src/identity.rs` (499)<br>`crates/frt-sync/src/lib.rs` (2)<br>`crates/frt-sync/src/message.rs` (12) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15 |
| `sub:deps` (low risk) | `Cargo.lock` (310) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "5. A — Cryptography, identity chain, invitations and `LtHash16`", as of d6f1f30^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Add `ed25519-dalek`, `x25519-dalek`, `chacha20poly1305`, `hpke` and `zeroize` to `crates/frt-sync/Cargo.toml`. Wrap every secret key in `ZeroizeOnDrop`. | `sub:frt-sync` | Met | F-001 | Cargo.toml:16-22; all five secret types derive `ZeroizeOnDrop` with redacted `Debug` (crypto.rs:268, 306, 379, 413, 445). Plain copies: see `d6b1819` F-001 |
| R-02 | (step 2) Key types: `PersonSecret`/`PersonKey`, `DeviceSecret`/`DeviceKey` (Ed25519 + X25519 pair), `ConnectionSecret`/`ConnectionKey` (Ed25519 for sync service in Y3). | `sub:frt-sync` | Met | — | crypto.rs:96-108, 269-410 |
| R-03 | (step 2) Always verify Ed25519 with `verify_strict` (rejects non-canonical `S` and small-order keys). | `sub:frt-sync` | Met | F-002, F-003 | crypto.rs:221-232 (canonical-key check is dead: F-002; test does not isolate strictness: F-003) |
| R-04 | (step 2) XChaCha20-Poly1305 encrypt/decrypt with fresh 24-byte `getrandom` nonces and mandatory AAD. | `sub:frt-sync` | Met | — | crypto.rs:485-527 |
| R-05 | (step 2) HPKE single-shot seal/open (`X25519HkdfSha256`, `HkdfSha256`, `ChaCha20Poly1305`) with domain-separated `info` binding `(space_id, epoch, recipient_device_key)`. | `sub:frt-sync` | Met | — | crypto.rs:530-596 |
| R-06 | (step 3) `DeviceCert { person, device, x25519, sig_by_person }` — verified strictly against `person`. | `sub:frt-sync` | Met | — | identity.rs:57-63 |
| R-07 | (step 3) `ConnectionCert { device, connection, sig_by_device }` — verified against `device` (ready for Y3). | `sub:frt-sync` | Met | — | identity.rs:128-133 |
| R-08 | (step 3) `pairing_code(person_pub, new_device_pub, nonce) -> [u8; 6]` (6 decimal digits from BLAKE3, [section 3]). | `sub:frt-sync` | Met | F-001 | identity.rs:172-195 (weakness in the planned signature: F-001) |
| R-09 | (step 3) `Invitation { space, space_name, owner_person, owner_device, secret: [u8; 32] }` and `JoinRequest` carrying BLAKE3-MAC proof of `secret` over the joiner's `DeviceCert` (so the secret is bound to one joiner and cannot be hijacked in transit). | `sub:frt-sync` | Met | F-004 | identity.rs:204-323 (see F-004) |
| R-10 | (step 3) Canonical byte encodings (matching `change.rs` rules: fixed little-endian, exact lengths, zero trailing bytes, checked with round-trip and mutation tests). | `sub:frt-sync` | Met | — | identity.rs:67-98, 217-252, 327-361 |
| R-11 | (step 4) Expand `BLAKE3("frt v1 row lthash", encode_row(table, row))` via XOF into 2,048 bytes (1,024 little-endian `u16`s). | `sub:frt-sync` | Met | — | hash.rs:161-167 |
| R-12 | (step 4) `add` / `subtract` use wrapping 16-bit lane arithmetic; `digest(&self) -> Hash` returns `BLAKE3("frt v1 row digest", state_bytes)`. | `sub:frt-sync` | Met | — | hash.rs:113-125, 153-158 |
| R-13 | (step 4) Keep `after_entry` covering `(before, term, epoch, device, device_number, payload_bytes)`. | `sub:frt-sync` | Met | — | as `after_log_entry`, hash.rs:36-52; the Y1 `after_entry` still serves Y1 code |
| R-14 | Exit check: Every crypto primitive passes official test vectors (RFC 8032 / RFC 9180 / XChaCha20-Poly1305) and rejects tampered ciphertext, tampered AAD, wrong keys, small-order keys and malleable signatures. `LtHash16` is order-independent, exact under add+subtract, and matches fresh recomputation across 100,000 random row deltas. Every certificate and invitation encoding is strictly canonical. | `sub:frt-sync` | Partial | F-003 | vectors, tampering, 100,000 deltas and canonical encodings are tested; strict verification is not isolated F-003 |
| R-15 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d6f1f30^:plans/sync_y2_plan.md`) | `sub:frt-sync` | Met | — | commit touches no plan, spec or results document |

## 4. Canonical findings

### F-001 · Medium · The pairing digits do not cover the encryption key of the new device

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-sync` / R-08
- **Location:** `crates/frt-sync/src/identity.rs:172`

**Issue.** The six digits cover only person key, device Ed25519 key and one nonce, not the X25519 key that `DeviceCert` certifies. There is also no commitment and no number from the other side.
Scenario 1: an attacker on the pairing channel replaces only `x25519`. Both screens show the same digits, the person signs a cert with the attacker's X25519 key, and later epoch keys are sealed to the attacker.
Scenario 2: knowing person key and nonce, the attacker grinds about 10^6 device keys offline until the digits match.
Limit: the plan prescribes this signature, and no production code calls it, here or at HEAD.

**Evidence.** `pairing_code` hashes person, new_device, nonce (:174-176) → `DeviceCert::sign` signs x25519 (:31-41) → `hpke_seal` uses that key (crypto.rs:548-553).

All places: crates/frt-sync/src/identity.rs:172-176

**Fix.** Cover both device keys plus a committed random number from each side.

**Test.** Two certs differing only in `x25519` must give different digits.

**At HEAD.** Still present (identity.rs:186), no caller. plans/ui_u2_plan.md:283 already says it will be replaced.

### F-002 · Low · A check for canonical keys can never fail

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/crypto.rs:181`

**Issue.** `vk.to_bytes() != *bytes` can never be true, because ed25519-dalek 3.0.0 stores and returns the input bytes (verifying.rs:130, 175-182). Module and function docs claim non-canonical keys are rejected. Input `f0 ff..ff 7f` (y = p+3, on the curve, not small order) passes `validate_ed25519_public`, so `DeviceCert::verify` accepts it as a device key.
Impact is small: nobody is known to have the secret for such a point. The test's non-canonical vector (y = p+1, :731-736) is rejected only as a weak key, which hides the dead check.

**Fix.** Compare with the re-compressed point (curve25519-dalek 5.1 has `decompress_rfc8032`).

**Test.** `f0ff..ff7f` must give `InvalidKey`.

**At HEAD.** Still present (crypto.rs:187); same code in crates/frt-box/src/account.rs:77.

### F-003 · Low · The test for a small-order `R` also passes without the strict check

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sync` / R-14
- **Location:** `crates/frt-sync/src/crypto.rs:747`

**Issue.** The "small-order R" case (R = identity, S = 0) also fails plain `verify`, since [S]B-[k]A = -[k]A is not the identity. Weak keys are stopped earlier (:227), S+L is rejected by both variants, and the RFC test calls `verify_strict` directly. Replacing `verify_strict` with `verify` at :230 therefore fails no test.

**Evidence.** All places: crates/frt-sync/src/crypto.rs:747-755

**Fix.** Use R = identity with S = k*a, asserting that plain `verify` accepts it and the wrapper refuses it.

**At HEAD.** Fixed (crypto.rs:783-807).

### F-004 · Low · Whoever can read an unused invitation row can use the invitation

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-sync` / R-09
- **Location:** `crates/frt-sync/src/identity.rs:198`

**Issue.** The stored `secret_hash` is itself the MAC key. Whoever reads an unused `frt_invites` row can compute `compute_mac(hash, space, own_cert)`, sign with their own device and pass `verify`, without the secret. It has the plain type `Hash` (Copy, `Debug` prints all bytes, not zeroized), while `InviteSecret` is redacted.
Cause: the plan combines "store BLAKE3(secret)" with "MAC proof". A reader of the owner's store has other secrets too, so the added harm is small.

**Evidence.** All places: crates/frt-sync/src/identity.rs:198-200, 269-274, 316-322

**Fix.** A redacted, zeroizing type, or store only a public key derived from the secret and let the joiner sign with it.

**Test.** A request built from the hash alone must be refused.

**At HEAD.** Still present (identity.rs:212, tx.rs:39-40); invitations now expire.

### F-005 · Low · A failing random source of the system causes a panic

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/crypto.rs:552`

**Issue.** `single_shot_seal` uses `UnwrapErr(SysRng)` and panics if the OS random source fails (hpke 0.15.3 single_shot.rs:102-125). `random_bytes` returns `RngFailed` for the same failure.

**Evidence.** All places: crates/frt-sync/src/crypto.rs:552-554

**Fix.** Use `single_shot_seal_with_rng` with a seed from `random_bytes`.

**Test.** Inject a failing source and expect an error.

**At HEAD.** Still present (crypto.rs:578).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (The pairing digits do not cover the encryption key of the new device); F-004 (Whoever can read an unused invitation row can use the invitation)
- `sub:frt-sync`: F-002 (A check for canonical keys can never fail); F-005 (A failing random source of the system causes a panic)
- `dom:testing`: F-003 (The test for a small-order `R` also passes without the strict check)

## 6. High-leverage tests to add

1. Every non-canonical Ed25519 encoding (y = p+k, k < 19, both sign bits) is refused by `validate_ed25519_public`.
2. Property: any change to any certified key changes the pairing input.
3. Differential: `verify_domain` against plain `verify` on crafted torsion and small-order R vectors.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - `Invitation` has no expiry and `JoinRequest` no freshness value. The plan asks for neither; single use is enforced only in later phases. Expiry came with ae36376.
- `ct_eq_32` is hand-written; I did not check the compiled code for constant time.
