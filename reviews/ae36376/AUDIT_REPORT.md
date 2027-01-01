# Audit of `ae36376` · sync y3 phase A: real keys, contacts and complete invitations

Commit of 2026-12-29, range `ae36376^..ae36376`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 1 Low

The broker creates the key of the person and of each database, keeps them in files that only the user can read, and signs only certain things. Contacts and invitations are checked strictly. The only finding is a test that fails now and then although nothing is wrong (F-001).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Low | Test for leaked person key fails at random | `crates/frt-broker/src/reconcile.rs:508` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-broker+frt-sync+glue-bundle` | `crates/frt-broker/interfaces/broker.frt` (7)<br>`crates/frt-broker/src/install.rs` (40)<br>`crates/frt-broker/src/lib.rs` (1)<br>`crates/frt-broker/src/person.rs` (293)<br>`crates/frt-broker/src/reconcile.rs` (55)<br>`crates/frt-broker/src/store_host.rs` (92)<br>`crates/frt-broker/tests/b2.rs` (72)<br>`crates/frt-broker/tests/b2_crash.rs` (5)<br>`crates/frt-broker/tests/b3.rs` (6)<br>`crates/frt-broker/tests/b3/scenarios.rs` (2)<br>`crates/frt-broker/tests/bench_b3.rs` (2)<br>`crates/frt-broker/tests/state_and_grants.rs` (8)<br>`crates/frt-broker/tests/store_host.rs` (20)<br>`crates/frt-sync/src/change.rs` (4)<br>`crates/frt-sync/src/contact.rs` (329)<br>`crates/frt-sync/src/crypto.rs` (4)<br>`crates/frt-sync/src/identity.rs` (363)<br>`crates/frt-sync/src/join.rs` (279)<br>`crates/frt-sync/src/lib.rs` (1)<br>`crates/frt-sync/src/message.rs` (12)<br>`crates/frt-sync/src/tx.rs` (8)<br>`crates/frt-sync/src/tx_fdb.rs` (19)<br>`crates/frt-sync/src/tx_tests.rs` (2)<br>`crates/frt-app/tests/stores/mod.rs` (24)<br>`crates/frt-cli/tests/build.rs` (2)<br>`crates/frt-ipc-gen/src/ast.rs` (5)<br>`crates/frt-ipc-gen/src/emit.rs` (7)<br>`crates/frt-ipc-gen/src/hash.rs` (1)<br>`crates/frt-ipc-gen/src/lib.rs` (2)<br>`crates/frt-ipc/src/lib.rs` (3)<br>`crates/frt-ipc/src/wire.rs` (11)<br>`crates/frt-sim/examples/app_times.rs` (15)<br>`crates/frt-sim/examples/live_group_times.rs` (14)<br>`crates/frt-sim/examples/store_times.rs` (22)<br>`crates/frt-sim/examples/times.rs` (26)<br>`crates/frt-sim/src/apps.rs` (28)<br>`crates/frt-sim/src/files.rs` (38)<br>`crates/frt-sim/src/hostile.rs` (13)<br>`crates/frt-sim/src/live_link.rs` (4)<br>`crates/frt-sim/src/statements.rs` (2)<br>`crates/frt-sim/src/twins.rs` (16)<br>`crates/frt-store/examples/live_times.rs` (11)<br>`crates/frt-store/src/live_limit_tests.rs` (2)<br>`crates/frt-store/src/own.rs` (72)<br>`crates/frt-store/src/reopen_tests.rs` (8)<br>`crates/frt-store/src/rights_tests.rs` (72)<br>`crates/frt-store/src/serve_tests.rs` (8)<br>`crates/frt-store/src/statement_tests.rs` (2)<br>`crates/frt-store/src/store.rs` (8)<br>`crates/frt-store/src/test_store.rs` (12)<br>`crates/frt-store/src/write_tests.rs` (33)<br>`crates/frt-store/tests/closing.rs` (12)<br>`crates/frt-store/tests/failed_sync.rs` (13)<br>`crates/frt-store/tests/hostile.rs` (19)<br>`crates/frt-store/tests/idle.rs` (16)<br>`crates/frt-store/tests/memory.rs` (17)<br>`crates/frt-store/tests/same_as_store.rs` (25)<br>`crates/frt-test/src/lib.rs` (25) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09 |
| `sub:docs` (low risk) | `plans/implementation_order.md` (24)<br>`plans/sync_y3_plan.md` (2)<br>`plans/sync_y3_results.md` (58)<br>`specs/frt_broker.md` (1)<br>`specs/frt_ipc.md` (1)<br>`specs/frt_sync.md` (2) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/sync_y3_plan.md, section "5. A — Real keys, contacts and invitations", as of ae36376^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | **Person key:** created at the first start of the broker, in a file of its own with mode `0600`. `person.rs` signs a `DeviceCert` for a new database, and a `GovOp` or key package on a typed request. It has no function that signs bytes. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | crates/frt-broker/src/person.rs:45-76 (one function per thing it signs, none for bytes), :86-141 (mode 0600, hash, never replaced), crates/frt-broker/src/install.rs:201 |
| R-02 | **Device key:** `DatabaseRecord.device_key` becomes `device_seed`. The store gets it with `Open` and makes a `DeviceSecret` from it. It never appears in a message, a log or `Debug`. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | crates/frt-broker/interfaces/broker.frt:46,152; crates/frt-ipc/src/wire.rs:80-89 (redacted Debug); crates/frt-store/src/own.rs:60-72 |
| R-03 | **Connection key:** created by the broker, stored in `sync/`, given only to the service. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | crates/frt-broker/src/person.rs:81-84; crates/frt-broker/src/install.rs:202-204. No service exists yet, so nothing receives the key |
| R-04 | `Person(u64)` in `frt-store` becomes `PersonKey`. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | crates/frt-store/src/own.rs:876, :905; crates/frt-store/src/store.rs:363 |
| R-05 | **`Contact`:** `ConnectionCert`, up to 8 addresses, a number, signature of the device. The highest number wins. Refused: loopback, multicast, broadcast, unspecified addresses and port 0. A hostile member could otherwise direct packets at them. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | crates/frt-sync/src/contact.rs:35-45, :92-98, :149-151 |
| R-06 | **`Invitation`:** plus connection key and addresses of the owner, publisher, app and name of the database, schema hash, and an end date (7 days unless chosen otherwise). As text in base32 with a checksum. `frt_invites` keeps the end date too. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | crates/frt-sync/src/identity.rs:233-337; crates/frt-sync/src/tx.rs:36-48. The 7 days are only the constant `INVITATION_SECS`; callers must add it themselves |
| R-07 | Space numbers are random, chosen by the broker. Joining a space whose number already exists locally is refused. | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | Random number: crates/frt-broker/src/install.rs:315-321. Refusal on join: crates/frt-sync/src/join.rs:570-572, :690-692. Refusal on create: crates/frt-sync/src/ordered.rs:221 |
| R-08 | Exit check: Round trips, bit flips and shortened input for every new encoding. Each forbidden address is refused. The person key cannot be obtained through any call of a store. All tests of S1, B2 and B3 pass with real keys. | `sub:frt-broker+frt-sync+glue-bundle` | Partial | F-001 | Encodings, forbidden addresses and "no person key for a store" are tested (contact.rs:213-328, identity.rs:607-726, crates/frt-broker/src/reconcile.rs:483-518). One of these tests fails at random |
| R-09 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show ae36376^:plans/sync_y3_plan.md`) | `sub:frt-broker+frt-sync+glue-bundle` | Met | — | The phase A section of plans/sync_y3_results.md names what is open (key of zeros, no stored contact) and the tests that exceed their time limits |

## 4. Canonical findings

### F-001 · Low · Test for leaked person key fails at random

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:frt-broker+frt-sync+glue-bundle` / R-08
- **Location:** `crates/frt-broker/src/reconcile.rs:508`

**Issue.** The test makes a random person key. It then asserts that a 7-character piece of the seed's printed form (`"{:?}"[1..8]`, for example `123, 45`) does not occur in the printed `Call::Open`. That text contains the certificate as a decimal byte list (164 bytes, 96 of them random per run). Seven characters cover only about two numbers, so the piece often occurs by chance. The check for `"199, 199"` can also match by chance.
I simulated this with 200,000 samples of 164 uniformly random bytes. The seed piece matched in 1.6% of samples and `199, 199` in 0.2%. So roughly 1 run in 55 fails although nothing leaked, and the message looks like a leaked secret key.

**Evidence.** `Person::open(create)` draws the seed (person.rs:120-122) → `open_call` puts `cert.encode()` into `Call::Open { cert: Vec<u8> }` (reconcile.rs:105-112) → the generated type derives Debug → `text.contains(&format!("{:?}", &seed[..4])[1..8])`.

**Fix.** Compare at least 8 whole numbers of the seed (the binary check at :510-517 already uses 8 bytes), or write a fixed seed file before `Person::open`.

**Test.** Run the assertion for 1,000 fresh persons; none may fail.

**At HEAD.** Still present (crates/frt-broker/src/reconcile.rs:718)

**Checked.** The text that is searched for has seven characters (reconcile.rs:508). How often it occurs by chance was simulated by the reviewer, not measured with the test.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (Test for leaked person key fails at random)

## 6. High-leverage tests to add

1. Broker with a lost `broker/person`, a state without databases, and leftover folders in `databases/`: decide and test whether a new person may silently appear.
2. Property test for `Address::new` over random IPv4 and IPv6 values: every accepted address round-trips, and none is loopback, multicast, unspecified, broadcast or IPv4 in IPv6.
3. Crash at each step of `new_key_file` (after create, write, sync, rename): the next start finds no key or a complete one, and never a second person.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice. The orchestrator then compared every Critical, High and Medium finding with the code or text at its location. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:**

- That all tests of S1, B2 and B3 pass, and the numbers in the results document. No tests were run (read-only).
- Whether the installed apps and the UI handle space numbers above 2^63. Only the store test crates/frt-store/src/rights_tests.rs:783 was read.
- The changes to the three other examples of frt-sim and frt-store (`app_times`, `live_group_times`, `live_times`) were not read line by line.
