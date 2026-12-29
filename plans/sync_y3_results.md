# Results: synchronization over a real network

Belongs to the [plan](sync_y3_plan.md). Each phase adds a section.

## A — Real keys, contacts and invitations

**Built** on 2026-12-28 with fdb `ef91c6e`. Every database is now a device with a secret key, and its person has signed that. Nothing is sent yet, and own changes are still written without a signature. Phase C adds both.

| Exit check | Result |
| --- | --- |
| Round trips, changed bits and shortened input for every new encoding | Yes: contacts, invitations, their text, and key files. Each changed letter of an invitation is noticed |
| Each forbidden address is refused | Yes, also in a contact that was signed with one, and IPv4 addresses that are written as IPv6 |
| The person key cannot be obtained through any call of a store | Yes. `Open` carries only the certificate, the store sees no folder but its own, and `StoreControl` has no call from the store to the broker yet. Phase F adds the first one |
| All tests of S1, B2 and B3 pass with real keys | See [verification](#verification-a) |

### What there is now

- **`broker/person` and `sync/connection`:** 72 bytes each, with mode `0600` and a hash. A damaged file is refused and left as it is. A lost connection key is replaced. **A lost person key is not, if there are databases:** the broker does not start, because a new key would be another person.
- **`person.rs`** signs a `DeviceCert`, a `GovOp` or a key package, and has no function for bytes.
- **`Identity`** of a store consists of the seed of its device and the certificate. A certificate for another device is refused before a file is written.
- **`Contact`** in `frt-sync/src/contact.rs`. An `Address` that is not allowed cannot exist as a value, so later phases do not have to check it again.
- **`Invitation`** contains everything from the plan and can be sent as base32 text. Line breaks and capital letters make no difference. The owner's device alone decides whether it is too late, and all refusals are equal.
- **`Broker::create_space`** chooses the number at random and returns it.

### Decided while building

| Decision | Why |
| --- | --- |
| The broker signs the certificate each time it opens a store, and does not save it | The same key always gives the same signature, so there is nothing that could become outdated |
| `secret32`, a new type in the [IPC definitions](../specs/frt_ipc.md) | The seed is in the state of the broker and in `Open`, and both can be printed. Now they show `<redacted>` |
| Everything that begins with `0.`, and IPv4 written as IPv6, is refused too | Linux sends `0.0.0.0` to itself, and `::ffff:127.0.0.1` is loopback |
| With the same number, the contact that was there first stays | Otherwise two of them could replace each other forever |
| `create_space_numbered`, hidden from the documentation | Test apps have their space number built in |

**Old homes** cannot be opened, because they have databases but no person. They must be made again.

### Open for the next phases

- **B:** the table `frt_contacts`. Nothing stores a contact yet.
- **C:** `create_for_store` still makes spaces with a key of zeros and without the certificate, which the store has now.
- **C or F:** a notice of removal is signed by the person too. The plan names only decisions and key packages, so `person.rs` needs one more function.
- **F:** its check with two brokers over loopback needs addresses that a contact refuses. The test has to use another address of the computer, or give the service its partner directly.

### Verification (A)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| Tests of all crates in a debug build | Pass, except for the time limits below |
| `hostile` of `frt-store` | Passes three times in a row in a release build. In a debug build, 3 or 4 of its 6 tests exceed their time limits even on a quiet computer. It was not compared with a debug build from before this phase |
| `views_that_need_too_much_memory_end`, `a_receiver_that_never_reads_is_limited` | Failed once next to other tests, in a debug build. Alone, each passes three times in a row |
| Tests of `frt-sim` | 30 pass in a release build, in 60 s. In a debug build, `the_same_seed_gives_the_same_messages` was stopped after 400 s without a result |
| Random runs: 500 with fdb, `sync-hostile`, `apps`, `twins`, `statements`, `live` | Pass |
| 50,000 random runs in memory | Pass |

Not run again: the tests that are ignored by default, which are mostly measurements.

`b2_crash` checks that `broker/` contains only known files. It now knows `person`, and it checks `sync/` too.
