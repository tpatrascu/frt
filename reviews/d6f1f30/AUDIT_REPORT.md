# Audit of `d6f1f30` · sync y2 implement phase A: crypto primitives, identity certs, invitations and LtHash16

Commit of 2026-12-26, range `d6f1f30^..d6f1f30`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Medium, 5 Low

The commit adds the cryptographic base for the second step of the synchronization: keys, signatures, encryption, key wrapping, certificates, invitations, and the row hash `LtHash16`. It does this as the plan says. Every signature check is strict, each purpose has its own label, and the official test vectors are in the tests. The most important finding is F-001: the six digits for pairing do not cover the X25519 key that the certificate signs. No code uses these digits yet. The other findings are small. Still open today are F-001, F-002, F-004, F-005 and F-006. The Y1 code keeps its old hashes in this commit, and phase C (`a3cd554`) replaces them, as planned.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The pairing digits do not cover the encryption key of the new device | `crates/frt-sync/src/identity.rs:172` |
| F-002 | Low | The check for canonical public keys can never fail | `crates/frt-sync/src/crypto.rs:181` |
| F-003 | Low | No test notices if `verify_strict` is replaced by `verify` | `crates/frt-sync/src/crypto.rs:747` |
| F-004 | Low | The stored hash of an invitation is as good as its secret | `crates/frt-sync/src/identity.rs:198` |
| F-005 | Low | `hpke_seal` panics if the system has no random numbers | `crates/frt-sync/src/crypto.rs:553` |
| F-006 | Low | An opened epoch key stays in memory without being erased | `crates/frt-sync/src/crypto.rs:364` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-sync` | `crates/frt-sync/Cargo.toml` (6)<br>`crates/frt-sync/src/change.rs` (40)<br>`crates/frt-sync/src/crypto.rs` (910)<br>`crates/frt-sync/src/hash.rs` (247)<br>`crates/frt-sync/src/identity.rs` (499)<br>`crates/frt-sync/src/lib.rs` (2)<br>`crates/frt-sync/src/message.rs` (12) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15 |
| `sub:deps` (low risk) | `Cargo.lock` (310) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y2_plan.md, section "5. A — Cryptography, identity chain, invitations and `LtHash16`", as of d6f1f30^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Add `ed25519-dalek`, `x25519-dalek`, `chacha20poly1305`, `hpke` and `zeroize` to `crates/frt-sync/Cargo.toml`. Wrap every secret key in `ZeroizeOnDrop`. | `sub:frt-sync` | Partial | F-006 | `crates/frt-sync/Cargo.toml:10-16`. All five types of secrets derive `ZeroizeOnDrop` (`crates/frt-sync/src/crypto.rs:268`, `crates/frt-sync/src/crypto.rs:306`, `crates/frt-sync/src/crypto.rs:379`, `crates/frt-sync/src/crypto.rs:413`, `crates/frt-sync/src/crypto.rs:445`). An opened epoch key comes back as a plain `Vec<u8>` |
| R-02 | (step 2) Key types: `PersonSecret`/`PersonKey`, `DeviceSecret`/`DeviceKey` (Ed25519 + X25519 pair), `ConnectionSecret`/`ConnectionKey` (Ed25519 for sync service in Y3). | `sub:frt-sync` | Met | — | `crates/frt-sync/src/crypto.rs:94-108` and `crates/frt-sync/src/crypto.rs:267-410` |
| R-03 | (step 2) Always verify Ed25519 with `verify_strict` (rejects non-canonical `S` and small-order keys). | `sub:frt-sync` | Met | F-002, F-003 | `crates/frt-sync/src/crypto.rs:221-232` is the only way to check a signature, and it uses `verify_strict`. The additional check for canonical keys has no effect |
| R-04 | (step 2) XChaCha20-Poly1305 encrypt/decrypt with fresh 24-byte `getrandom` nonces and mandatory AAD. | `sub:frt-sync` | Met | — | `crates/frt-sync/src/crypto.rs:485-527`, with a fresh nonce from `getrandom` and the additional data as a required parameter |
| R-05 | (step 2) HPKE single-shot seal/open (`X25519HkdfSha256`, `HkdfSha256`, `ChaCha20Poly1305`) with domain-separated `info` binding `(space_id, epoch, recipient_device_key)`. | `sub:frt-sync` | Met | F-005 | `crates/frt-sync/src/crypto.rs:530-596`, `info` contains space, epoch and the key of the receiving device |
| R-06 | (step 3) `DeviceCert { person, device, x25519, sig_by_person }` — verified strictly against `person`. | `sub:frt-sync` | Met | — | `crates/frt-sync/src/identity.rs:22-63` |
| R-07 | (step 3) `ConnectionCert { device, connection, sig_by_device }` — verified against `device` (ready for Y3). | `sub:frt-sync` | Met | — | `crates/frt-sync/src/identity.rs:103-133` |
| R-08 | (step 3) `pairing_code(person_pub, new_device_pub, nonce) -> [u8; 6]` (6 decimal digits from BLAKE3, [section 3]). | `sub:frt-sync` | Met | F-001 | `crates/frt-sync/src/identity.rs:172-195` has exactly the signature of the plan. The weakness is in the plan itself |
| R-09 | (step 3) `Invitation { space, space_name, owner_person, owner_device, secret: [u8; 32] }` and `JoinRequest` carrying BLAKE3-MAC proof of `secret` over the joiner's `DeviceCert` (so the secret is bound to one joiner and cannot be hijacked in transit). | `sub:frt-sync` | Met | F-004 | `crates/frt-sync/src/identity.rs:204-323`, the MAC covers the space and the whole certificate |
| R-10 | (step 3) Canonical byte encodings (matching `change.rs` rules: fixed little-endian, exact lengths, zero trailing bytes, checked with round-trip and mutation tests). | `sub:frt-sync` | Met | — | `crates/frt-sync/src/identity.rs:67-98`, `crates/frt-sync/src/identity.rs:217-252`, `crates/frt-sync/src/identity.rs:327-361`, with a test for shortened, extended and changed bytes at `crates/frt-sync/src/identity.rs:369-396` |
| R-11 | (step 4) Expand `BLAKE3("frt v1 row lthash", encode_row(table, row))` via XOF into 2,048 bytes (1,024 little-endian `u16`s). | `sub:frt-sync` | Met | — | `crates/frt-sync/src/hash.rs:161-167` |
| R-12 | (step 4) `add` / `subtract` use wrapping 16-bit lane arithmetic; `digest(&self) -> Hash` returns `BLAKE3("frt v1 row digest", state_bytes)`. | `sub:frt-sync` | Met | — | `crates/frt-sync/src/hash.rs:113-125` and `crates/frt-sync/src/hash.rs:153-158` |
| R-13 | (step 4) Keep `after_entry` covering `(before, term, epoch, device, device_number, payload_bytes)`. | `sub:frt-sync` | Met | — | `crates/frt-sync/src/hash.rs:36-52`, under the name `after_log_entry`. The old `after_entry` stays for the Y1 code until `a3cd554` |
| R-14 | Exit check: Every crypto primitive passes official test vectors (RFC 8032 / RFC 9180 / XChaCha20-Poly1305) and rejects tampered ciphertext, tampered AAD, wrong keys, small-order keys and malleable signatures. `LtHash16` is order-independent, exact under add+subtract, and matches fresh recomputation across 100,000 random row deltas. Every certificate and invitation encoding is strictly canonical. | `sub:frt-sync` | Partial | F-003 | Official vectors at `crates/frt-sync/src/crypto.rs:617`, `crates/frt-sync/src/crypto.rs:760` and `crates/frt-sync/src/crypto.rs:825`, and 100,000 random changes at `crates/frt-sync/src/hash.rs:314-361`. No test shows that the check of signatures is strict |
| R-15 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show d6f1f30^:plans/sync_y2_plan.md`) | `sub:frt-sync` | Met | — | The commit changes no plan, no spec and no results document. The later `plans/sync_y2_results.md` from `431d5b9` names old versions in line 21 (`ed25519-dalek` 2.x, `hpke` 0.13), but this commit adds 3.0.0 and 0.15.3 |

## 4. Canonical findings

### F-001 · Medium · The pairing digits do not cover the encryption key of the new device

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:frt-sync` / R-08
- **Location:** `crates/frt-sync/src/identity.rs:172`

**Issue.** `pairing_code` covers the key of the person, the Ed25519 key of the new device and one number. The certificate that the person then signs also contains the X25519 key, and epoch keys are encrypted for that key.
1. Somebody between the two devices replaces only the X25519 key.
2. Both screens show the same six digits, and the user agrees.
3. The person signs a certificate with the key of the attacker. All epoch keys for this device then go to the attacker.
There is a second weakness. Only one side chooses a number, and it does not commit to it before. An attacker who knows this number can try about one million device keys until the digits match.
The plan prescribes this signature, and no code calls the function, neither at this commit nor today. So it does no harm yet.

**Evidence.** `crates/frt-sync/src/identity.rs:173-176` (the inputs) → `crates/frt-sync/src/identity.rs:31-41` (`DeviceCert::sign` takes and signs `x25519`) → `crates/frt-sync/src/crypto.rs:540-553` (`hpke_seal` uses this key). The test at `crates/frt-sync/src/identity.rs:436-448` says "sensitive to all inputs" but never changes the person.

**Fix.** Compute the digits from all keys that the certificate contains and from one random number of each side. Each side must commit to its number before it sees the other one.

**Test.** Two pairings that differ only in the X25519 key, and two that differ only in the person, must give different digits.

**At HEAD.** Still present (`crates/frt-sync/src/identity.rs:186`), still without a caller. `plans/ui_u2_plan.md:283` already says that the function will be replaced.

### F-002 · Low · The check for canonical public keys can never fail

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-03
- **Location:** `crates/frt-sync/src/crypto.rs:181`

**Issue.** `validate_ed25519_public` compares `vk.to_bytes()` with the input to refuse a key with a second spelling. In `ed25519-dalek` 3.0.0, `to_bytes()` returns exactly the bytes that were passed in. So the comparison is always equal. The comments of the module and of the function promise this refusal. For example, `f0 ff .. ff 7f` is a second spelling of the point with y = 3. The function accepts it, and so does `DeviceCert::verify`. The harm is small, because nobody is known to have the secret for such a point. The test has one key of this kind, but that one has a small order, so it is refused for another reason.

**Evidence.** `crates/frt-sync/src/crypto.rs:180-183`, the comments at `crates/frt-sync/src/crypto.rs:3-4` and `crates/frt-sync/src/crypto.rs:178`, the test at `crates/frt-sync/src/crypto.rs:731-745`. In `ed25519-dalek` 3.0.0: `src/verifying.rs`, `from_bytes` stores the input and `to_bytes` returns it. I calculated that the point with y = 3 is on the curve and has no small order.

**Fix.** Use `decompress_rfc8032` of `curve25519-dalek`, or compress the point again and compare the result.

**Test.** `validate_ed25519_public` must return `InvalidKey` for `f0 ff .. ff 7f`.

**At HEAD.** Still present (`crates/frt-sync/src/crypto.rs:187`). The same lines were copied to `crates/frt-box/src/account.rs:77` and `crates/frt-package/src/lib.rs:123`.

### F-003 · Low · No test notices if `verify_strict` is replaced by `verify`

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-sync` / R-03, R-14
- **Location:** `crates/frt-sync/src/crypto.rs:747`

**Issue.** The test for a small-order `R` uses the identity point with `S = 0`. The normal `verify` also refuses this signature, because the equation does not hold. Weak keys are refused earlier by `validate_ed25519_public`, and both functions refuse an `S` that is too large. So nothing in the tests depends on the strict check, although the plan makes this a planted mistake.

**Evidence.** `crates/frt-sync/src/crypto.rs:747-755`, `crates/frt-sync/src/crypto.rs:227-231`. In `ed25519-dalek` 3.0.0, `verify_strict` only adds the checks for a small-order `R` and a small-order key (`src/verifying.rs:379-382`). The RFC vectors at `crates/frt-sync/src/crypto.rs:656` call the library directly and not `verify_domain`.

**Fix.** Use a signature with the identity as `R` and a matching `S`, which the normal `verify` accepts.

**Test.** This signature must pass `verify` and fail in `PersonKey::verify`.

**At HEAD.** Fixed in `926696b` (`crates/frt-sync/src/crypto.rs:782-807`).

### F-004 · Low · The stored hash of an invitation is as good as its secret

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-sync` / R-09
- **Location:** `crates/frt-sync/src/identity.rs:198`

**Issue.** The owner stores only the hash of the secret, so that a reader of the database cannot use the invitation. But the same hash is the key of the MAC in `JoinRequest`. Whoever reads an unused entry can compute the MAC for an own certificate and sign the request with an own device. `verify` accepts it. The hash also has the plain type `Hash`, which is printed in full by `Debug`, while `InviteSecret` is hidden. The additional harm is small, because the database of an owner also contains other secrets.

**Evidence.** `crates/frt-sync/src/identity.rs:197-200`, `crates/frt-sync/src/identity.rs:269-274`, `crates/frt-sync/src/identity.rs:316-323`.

**Fix.** Derive a signing key from the secret, store only its public key, and let the new device sign the request with it. A smaller step is an own type for the hash that hides its content.

**Test.** A request that was built only from the stored value must be refused.

**At HEAD.** Still present (`crates/frt-sync/src/identity.rs:212`, `crates/frt-sync/src/tx.rs:40`). Invitations now expire.

### F-005 · Low · `hpke_seal` panics if the system has no random numbers

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-sync` / R-05
- **Location:** `crates/frt-sync/src/crypto.rs:553`

**Issue.** `hpke_seal` returns a `Result`, and `CryptoError` has the case `RngFailed`. But `single_shot_seal` of `hpke` 0.15.3 panics if the random source of the system fails, and its documentation says so. All other functions here return the error.

**Evidence.** `crates/frt-sync/src/crypto.rs:552-554`. In `hpke` 0.15.3: `src/single_shot.rs`, `single_shot_seal` uses `UnwrapErr(SysRng)`. For comparison: `random_bytes` at `crates/frt-sync/src/crypto.rs:79-83`.

**Fix.** Call `single_shot_seal_with_rng` with a source that is seeded from `random_bytes`.

**Test.** Use a random source that fails and expect `RngFailed`.

**At HEAD.** Still present (`crates/frt-sync/src/crypto.rs:578`).

### F-006 · Low · An opened epoch key stays in memory without being erased

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-sync` / R-01
- **Location:** `crates/frt-sync/src/crypto.rs:364`

**Issue.** The plan wants every secret key in a type that erases itself. `hpke_open` returns the decrypted epoch key as a plain `Vec<u8>`. When the caller drops it, the bytes stay in the freed memory. This matters only if somebody can read the memory of the store, for example from a crash dump.

**Evidence.** `crates/frt-sync/src/crypto.rs:357-375` and `crates/frt-sync/src/crypto.rs:583-596`. `EpochKey` itself erases its bytes (`crates/frt-sync/src/crypto.rs:413`).

**Fix.** Return `Zeroizing<Vec<u8>>`, or directly an `EpochKey`.

**Test.** A check at compile time that the returned type implements `ZeroizeOnDrop`.

**At HEAD.** Still present. `KeyWrap::open` copies the key out of the `Vec` and drops it (`crates/frt-sync/src/envelope.rs:373-381`).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-001 (The pairing digits do not cover the encryption key of the new device); F-004 (The stored hash of an invitation is as good as its secret)
- `sub:frt-sync`: F-002 (The check for canonical public keys can never fail); F-005 (`hpke_seal` panics if the system has no random numbers); F-006 (An opened epoch key stays in memory without being erased)

Nothing to do at HEAD: F-003

## 6. High-leverage tests to add

- Give `validate_ed25519_public` every second spelling of a key (y + p for y from 0 to 18, with both signs). All must be refused (F-002).
- Change each field of a `DeviceCert` one after the other. Each change must change the input of the pairing digits (F-001).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

F-002 was checked in the source of `ed25519-dalek` 3.0.0 and by calculation: `to_bytes` returns the stored bytes, and the key `f0 ff .. ff 7f` is a second spelling of y = 3. Its point is on the curve and has no small order.

**Not verified:**

- `ct_eq_32` is written by hand. I did not check whether the compiled code always takes the same time.
- I did not run the tests. I compared the test vectors only by their form and not with the original documents.
- `Invitation` has no expiry and `JoinRequest` has nothing that marks it as new. The plan does not ask for either in this phase, so this is not a finding.
