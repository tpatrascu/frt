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

## B — What a real network needs from `frt-sync`

**Built** on 2026-12-29 with fdb `ef91c6e`. Keys, notices of removal, contacts and half a copy of a space now survive a restart, and an owner can invite and remove while the home is away. Members can remove their own devices. There is still no network: tests hand the messages over.

| Exit check | Result |
| --- | --- |
| 10,000 random runs in memory and 500 with fdb, without the workaround | Pass: 50,200 in memory and 500 with fdb |
| Without the new tables, the runs fail | Yes. With only the workaround removed, 5,000 runs failed from each of four different first seeds |
| A join that is interrupted at every part continues, and leaves nothing | Yes: after a crash of the joiner, after it was closed, after a lost and a repeated answer. After a restart of the donor, it begins anew. No slot, no file, no temporary table is left |
| Removing the joiner in the middle ends it | Yes, before each part. The joiner recognizes the notice |
| The same with an owner that is not the home, and a home that is away | Yes for inviting and removing: two removals and an invitation wait for the home, also through a restart of the owner. Such an owner can also give the copy |

### What there is now

- **`Session` owns its schema and keys,** so a store can keep one for each space.
- **A removal names the tag of its new key.** Nobody takes another key, so keys need no signature, and whoever has the right one passes it on.
- **Three tables:** `frt_new_keys` for the keys of own removals that the home has not confirmed, `frt_removals` and `frt_contacts`. The first two are written in the transaction of the removal.
- **`Contacts`,** a message with up to 32 contacts. `Have` lists the numbers that a device knows, and anybody passes on what the other one lacks.
- **`snapshot.rs`** with `SnapshotDonor` and `SnapshotReceiver`. `join_from_donor` consists of these two, so the tests of Y2 test them.
- **`JoinStatus`:** refused, waiting for the home, or accepted. The same device can ask again, and always gets the current key.

### Decided while building

| Decision | Why |
| --- | --- |
| Parts are named by their position in bytes, not by a number | The file of the joiner then says itself where to continue, and the size of a part can change |
| The queue between the halves is the file of the joiner. fdb reads it in a thread while it grows | It has to be saved for a restart anyway |
| A donor that was restarted makes a new copy | Its log has moved on, and its file is deleted when the database opens. The joiner sees another `CopyId` and begins anew |
| **Members can remove their own devices,** decided by the user on 2026-12-29 | Whoever loses a laptop should not have to find an owner first |
| A removal contains the tag of its key, and no number of an epoch | If any member can begin an epoch, any member could also give out false keys. With the tag, only the right one is taken. Without the number, two removals at the same time both count, one after the other |
| The home seals the key for each device itself | Otherwise a member could shut out others with useless packages, and a device that joins at the same moment would get none |
| The home orders a removal only when it has the new key | Otherwise it could not order anything until the author comes back |
| The home cannot be removed, nor its person, before it has moved | Nobody would order changes anymore. The random test of removals found that this was possible |
| A device cannot remove itself | It has made the new key, so it would not be shut out |
| There is a notice for each removed device, without the tag of an epoch | A device that was away for several epochs did not recognize the tag |
| The number of a contact is the time, or one more than the last | A device with older files must not use a number twice |
| The numbers 0 and 2⁶⁴ − 1 of a contact are refused | One hostile device could otherwise make every `Have` of the others unreadable |

### Found by the random runs

The runs now also have a second owner that invites and removes, and contacts that change. In all of these cases, devices stayed without a change or a key until the next contact:

| What happened | Now |
| --- | --- |
| If the latest message arrives first, two devices asked each other for contacts without an end, until the flood limit stopped them | A device asks only if it has nothing to send |
| The home asked for a removal again and again, because its key had not arrived yet | It waits for the key without a word |
| After a removal by another owner, the home told everybody about the new epoch before they had its key | A device uses the tag that its partner knows |
| The home sent a key and asked for changes at the same time. If the question was faster, it was answered with another question, without an end | It asks only devices that have the key |
| A device got its key from somebody else than the home, and told only that one | It tells everybody |
| Whoever had invited a device lost the role of an owner before it joined. The device then refused the copy | It does not need an owner anymore, because the log says that it was admitted |

### Open for the next phases

- **C:** a removal can still be refused, for example because its author is not an owner anymore when the home hears of it. The store has to tell the user, since the device then stays.
- **U2: what a thief can do.** Pairing copies the key of the person to each of their devices. So whoever can use a stolen laptop could remove the other devices of this person first. An owner can put that right. If this is not enough, the second device needs fewer rights.
- **C or F: whoever has the invitation must compare** the person in it with the signer of the key package (`EpochKeyPackage::owner`). `frt-sync` does not see the invitation when a device joins, and has never checked this.
- **Leaving a space** with the only device is not possible yet, an owner has to do it.
- **C:** the store calls `SnapshotDonor::open` and `unfinished_joins` when it opens, and `expire` now and then. The first `answer` takes as long as reading the space, so it does not belong into the thread that writes.
- **C or F:** `person.rs` still needs a function that signs a notice of removal.
- **D:** limits for copies. A member can ask for a new copy again and again.

### Joining, measured again

On the local disk of the test computer, with another space that is written all the time:

| Rows | Copy written, encrypted and handed over | Loading, import and check | Total | Writes to the other space (median / longest pause) |
| --- | --- | --- | --- | --- |
| 10,000 | 0.02 to 0.07 s (0.85 MB) | 0.22 to 0.25 s | 0.23 to 0.32 s | 2.1 ms / 14 ms |
| 100,000 | 0.04 to 0.05 s (8.52 MB) | 1.86 to 2.74 s | 1.90 to 2.78 s | 2.2 ms / 32 ms |
| 1,000,000 | 0.33 to 0.44 s (86.17 MB) | 19.45 to 25.25 s | 19.78 to 25.69 s | 2.2 ms / 188 ms |

These are the fastest and slowest of four runs, and the worst values for the writes. **The fourth run is left out for the two smaller sizes:** it took 1.17 s and 18.38 s, while the writes to the other space also became up to 25 times slower (median 52 ms, longest pause 1.26 s). Probably the disk was busy with something else, but that is not proven.

[Y2](sync_y2_results.md#4-joining-via-encrypted-fdb-snapshots-5000-row-portions) needed 25.58 s for 1,000,000 rows, so joining is about as fast as before, or a little faster. With a network, the transfer will take longer.

Giving a new key to 1,000 devices takes 235 ms and 262 KB.

### Verification (B)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| Tests of `frt-sync` | 160 pass in a release build. In a debug build too, except for the bulk tests below |
| Tests of `frt-sim` in a release build | 37 pass |
| Tests of the other crates in a debug build | Pass, except for those below |
| Four planted mistakes: a key taken without comparing its tag, a removal ordered with a wrong key, a notice from anybody, the home removed | Each one makes at least one test fail |
| Random runs in memory: 50,200, and 10,200 with older files | Pass. In 40,000 of them, two removed somebody at the same time about 4,000 times. These 40,000 ran before the last correction, the one about the lost role of an owner. All others ran after it |
| Random runs with fdb: 500, and 500 with older files | Pass |
| `sync-hostile`, 5,000 `twins`, 500 `apps`, 500 `device`, 500 `changes`, 1,000 `crashes`, `statements`, `live` | Pass |

**Tests with time limits that do not always pass in a debug build:**

| Test | What happened |
| --- | --- |
| `hostile` of `frt-store` | As in A: passes three times in a row in a release build, 4 of 6 exceed their time limits in a debug build |
| `portions_of_a_new_space_give_views_more_time` and `views_that_need_too_much_are_given_up_in_large_changes_too` in `bulk_tests` | Sometimes exceed the limit of 100 ms. The state of phase A does so too: 2 of 8 runs failed there and 4 of 8 here with the three tests next to each other, 2 of 8 there and none of 8 here one after the other. This phase does not change the code that they measure |
| `every_end_is_noticed_at_once_with_its_reason` of the broker | Failed in 2 of 12 complete runs of `b3`, because an exit without memory was reported as `Crashed`. The [plan of B3](broker_b3_plan.md) knows that this reason can get lost. This phase changes nothing in the broker |
| `a_receiver_that_never_reads_is_limited` of `frt-store`, `a_store_that_must_be_opened_again_accepts_no_app` of the broker | Failed next to other tests. Pass three times out of three alone |

Not run: the tests that are ignored by default, which are mostly measurements.
