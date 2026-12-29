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

## C — The store signs, sends and receives

**Built** on 2026-12-29 with fdb `ef91c6e`. A store now signs its own changes, takes those of others, and says what to send to whom. There is still no network: whoever opens the store carries the messages. In the tests, that is a queue.

| Exit check | Result |
| --- | --- |
| Two real stores, connected by a queue, pass the scenarios of Y1 and Y2 | Yes: 19 scenarios in `two_stores`, among them any order, loss, repetition, a third device, removal and joining |
| The 100,000 twin runs of S1 | Pass, without a difference |
| While 10,000 foreign entries arrive, a batch of an app waits at most 150 ms (p99) | Yes: 55 to 58 ms, see [below](#how-long-an-app-waits) |

### What there is now

- **`sync.rs` in `frt-store`** has one `Session` for each space, and works only on the thread that writes. The host calls `deliver`, `reached` and `lost`, and gets a `SyncEvent` for each message, for changed members, states and contacts, and for errors.
- **`decide.rs` in `frt-sync`:** the device drafts a decision, the person signs it, the device saves it. Nothing is locked in between. If an own change took the number meanwhile, all of it begins again.
- **`Govern` and `Decide`** between broker and store replace `SetRole`. The broker decides what a person can sign, and `person.rs` can now sign a notice of removal too.
- **Table `frt_refused`:** own changes that finally did not apply. So the state of a space is the same after a restart.
- **`copies.rs`:** copies for devices that join are made on a thread of their own, which exists only while somebody joins.
- **`tests/stores`:** several real stores in one process. The test decides about order, loss, repetition, breaks and the clock.

### Decided while building

| Decision | Why |
| --- | --- |
| **Checking signatures is a step of its own** if a portion has 100 batches or more | First, all signatures of a message were checked at once. An app then waited up to 262 ms, see [below](#how-long-an-app-waits) |
| Only the first new batch is checked before the flood limit | It is enough to know that the message brings something. Before, one message with 500 batches cost up to 1,000 checks in advance |
| Batches that are in the log already are recognized by their hash | Their signatures do not have to be checked again |
| While an app is visible, others hear of changes at once, but only 20 times in a row, and then every 50 ms | An app that saves all the time would send so many messages that the others take the device for a hostile one and ignore it |
| With many own changes, the store waits before it **asks** for entries, not with entries that have arrived | Otherwise it would have to keep up to 16 MB for a second |
| A home that has lost entries answers `Busy` to apps until it has them again | It would give the same numbers twice |
| After an error of this device, a pause of 1 s, and twice as long each time, up to 60 s. Then it begins again with everybody who is connected | Messages may be missing, and beginning again replaces them |
| At most 256 messages or 16 MB wait. Then `deliver` says `Busy` | The sync service can stop reading until there is room |

### Found by the tests

| What happened | Now |
| --- | --- |
| If an app stopped being visible while others were about to hear of a change, the store repeated an empty job without a pause, for up to a second | The announcement gets its later time. The test for it did not end without the correction |
| `nothing_wakes_an_app_without_changes` of `frt-app` failed with `NeedsSnapshot`, in 15 of 120 runs under load | A mistake in the test: it threw away a bundle that it had received while it waited. Now it applies it, and 240 of 240 runs pass under the same load. The program was right |

### How long an app waits

An app saves a change every 5 ms while 10,000 entries arrive, each with its own signatures, as after weeks of work. Every commit is safely on disk. Release build, nothing else running:

| Own unconfirmed changes | Before: p99 / longest | Now: p99 / longest | 10,000 entries in |
| --- | --- | --- | --- |
| 0 | 148.5 ms / 149.8 ms | **56.3 to 57.9 ms** / 62.8 ms | 6.2 to 6.8 s |
| 1,000 | 256.2 ms / 261.9 ms | **55.2 to 56.4 ms** / 72.5 ms | 6.6 to 6.7 s |

"Now" is two runs, with the longest wait of both. "Before" is one of several runs. With 0 own changes, p99 was between 141 and 153 ms in them, so the limit was sometimes missed there too.

### Open for the next phases

- **F:** the calls of the broker from [3.1](sync_y3_plan.md#31-what-other-plans-can-build-on), such as `Members` and `SpaceState`. The store has all of it already, but does not pass it on to the broker yet.
- **F: a refused removal** is now in `refused`, but nobody tells the user yet that the device stays.
- **G: joining through a running store.** The store can admit somebody and give the copy. The receiving half is still only in `frt-sync`.
- **G: whoever has the invitation must compare** the person in it with `EpochKeyPackage::owner`, as noted in B.
- **F: what the service needs from a store** that ends, see [phase D](#open-for-the-next-phases-3).
- **The last contact** with a device is known only until the store closes. That this device was removed is known again only after the next contact.

### Verification (C)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| Tests of all crates in a debug build, except `frt-sim` | Pass, except for those below |
| Tests of `frt-sync`, `frt-store` and `frt-sim` in a release build | 162, 270 and 53 pass. `hostile` passes three times in a row on a quiet computer |
| Random runs with fdb: 500 `world`, 500 `device`, 500 `changes`, 40 `crashes` | Pass |
| 50,000 random runs in memory of each kind: `changes`, `device`, `world`, `old-copies` | Pass |
| `sync-hostile`, 500 `apps`, 1,000 `statements`, 500 `live` | Pass |

**Tests that did not pass everywhere:**

| Test | What happened |
| --- | --- |
| `hostile` of `frt-store` | As in A and B, its time limits are too short for a debug build. All 6 tests failed there, next to a compiler and simulations |
| `a_receiver_that_never_reads_is_limited` of `frt-store` | Took 1.01 s in a debug build, next to the same. Passes in a release build. Known since A |
| `a_start_that_repairs_everything_can_crash_anywhere` of the broker | Passed at first, then a store did not start in time once, next to simulations on the same processors. Passes five times out of five alone |
| `the_broker_starts_a_new_app_with_exactly_its_needs` of `frt-cli` | **Always fails if the build folder is inside the repository,** which is the default: the test puts an app below `target/`, and `cargo` takes it for a part of this workspace. Passes with `CARGO_TARGET_DIR` somewhere else. This phase did not cause it, and it is not corrected |

Tests of `frt-app` need the feature `in-process-store`. With `-p frt-app` alone, `remote` is built without a single test and still reports success.

Not run: the tests that are ignored by default, which are mostly measurements. How much memory and how many processors everything needs is in [What the tests need](test_resources.md).

## D — Rules of the sync service

**Built** on 2026-12-29, on the branch `sync-y3-phase-d`. The new crate `frt-net` decides whom to connect, when, what to pass on, and when to start a store. It has no network, no clock and no files: events and times go in, actions come out. It was built next to phase C, which it does not need.

| Exit check: 100,000 random runs against a slow, simple model | Result |
| --- | --- |
| No pause too short, no timer without a reason, no connection to a device that is not listed | Pass: 100,800 runs |
| After the last failure, every pair that can reach each other is connected within the longest pause | Pass, **if both have a free place.** 73,140 pairs had to wait for one, because 30% of the runs allow only 1 to 3 connections. The time is not checked for these |

The runs contain up to six computers with one or two databases each, and lost connections, walls, crashes of stores and of the service, new addresses, removals, strangers and hostile messages. At the end, connected devices that have each other's contact must have the same contents, whoever was removed must know it, every store must sleep, and an hour later nothing may have started again.

### What there is now

- **`links.rs`** with the eight rules. `Rules` contains all numbers, `Links` the state, and `Action` everything that the service has to do.
- **`news.rs`** compares a message with the last `Have` of a store that sleeps.
- **`frt-sim --test net`** with the random runs. It is part of `--test all` too.
- **A limit for copies,** left over from B: a donor makes at most 5 per hour for the same device. A broken connection needs no new one.

### Decided while building

| Decision | Why |
| --- | --- |
| One partner may use as much memory as the largest message, instead of 4 MB | Otherwise the largest message that `frt-sync` allows could never arrive |
| The longest pause of 15 minutes includes the random part | Then the plan's limit is really the longest |
| A failure is forgotten after a connection of 60 s. News about a partner end its pause at most once a minute | Somebody who connects and fails at once, or announces all the time, would cause attempts without an end |
| A message for a store that may not start yet waits, if that takes at most 10 s. Only during the longer pauses after crashes, it is dropped | See below. A store that opens says what it has, so nothing is lost |
| After a crash, messages are not tried again | One of them may be the reason |
| The service itself sends the notice of a removal | It then needs no store for that |
| Whoever was accepted may speak before its contact is known, until the connection ends | It could not get its copy otherwise |

### Found by the random runs

| What happened | Now |
| --- | --- |
| Two stores that end soon started each other every 10 s, and never became equal: the message that started one of them was dropped, because it came a moment too early | It waits, and the store gets it |
| A device was removed from one space, but shares another one. If its store was closed when it connected, it never heard of the removal | It is told when it uses a tag of the space that it was removed from |
| Two devices with different epochs could stay connected and silent, because each dropped the unknown tag of the other | The store then says again what it has, at most once every 10 s |
| The service stopped with an error if a store accepted a device for a space that was gone in the meantime | The device is refused |

Most other failures were mistakes in the model or in the simulated network, not in the rules.

### Open for the next phases

- **F, in the store:** phase C was built at the same time and does not do this yet. The store must hand over its last `Have` of each space when it ends in order, name the removed devices together with their notices, and keep `invited_until` until the contact of the joiner is known.
- **E:** ending a connection must not lose what was sent before, or a removed device does not get its notice. The number of streams needs a limit.
- **F:** the service must hear once from every store after it has started, since it saves nothing.
- **G:** the side of the joiner is missing: connecting to the address in an invitation, looking before joining, and energy.
- **A device whose contact the other side does not have is refused,** until a third one has passed the contact on. That is why the store has to keep `invited_until` for so long.
- **One device can still occupy the only copy of a donor** by asking for its parts slowly. The others wait.

### Verification (D)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| Random runs of `links.rs` | 100,800 pass with `frt-sim --test net`, in nine parts with different seeds |
| 16 planted mistakes, each in a copy of its own | All found, 15 of them by a unit test and 12 by random runs. The unchanged copy has none. They are 3, 4, 5, 10, 11, 12 and 14 of [phase H](sync_y3_plan.md#12-h--prove-that-it-holds), and nine for other rules of this phase |
| Tests of `frt-net` (28), `frt-sync` (161), `frt-sim` (38) and `frt-store` (250) in a release build | Pass |
| Tests of the other crates in a debug build | Pass, except for the one below |
| Other random runs | 50,400 in memory, 500 with fdb and `sync-hostile` pass |

**The first try found only 14 of the 16 mistakes.** Two tests were missing, and one that existed never reached one of its two cases, because all keys in it were larger than the own one. A removal that is told too late is rare in the random runs: it first failed at seed 10,576.

`a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` of the broker failed once next to other tests: 46 ms instead of at most 40 ms. Alone, it passes six times out of six. This phase changes nothing in the broker.

`frt-store` and `frt-sync` were also tried in a debug build, next to other tests. There, tests with time limits failed as in A and B, and the rest was stopped after 560 s.

Not run: the tests that are ignored by default, which are mostly measurements, and the examples in the documentation of the code.

## E, step 1 — Announcements in the local network

**Built** on 2026-12-29 on the branch `sync-y3-e1`, before phases C and D, which it does not need. The rest of phase E is open.

**Decided: we announce with a packet of our own,** as the plan foresaw for this result. The package for iroh keeps to the settings of [D7](sync_y3_plan.md#4-decisions), but does not find anybody in three of the cases tested.

### What was measured

Two programs, each in a network namespace of its own, connected by a virtual switch. "Never" means within 45 s:

| Case | `iroh-mdns-address-lookup` 0.6.1 | Our packet |
| --- | --- | --- |
| Default route through the shared network | 1.1 s | Both within 1.1 s |
| **No default route,** such as two computers and one cable | **Never** | Both within 1.1 s |
| **The default route leads into another network,** such as a VPN | **Never** | Both within 1.1 s |
| **Only link-local IPv6** | **Never** | 2.0 s, of which the kernel needs more than 1 s to check its address |
| The other device already asks only every 30 s | 1.0 s | 7 to 23 ms |
| Both ask only every 30 s from the start | 31 s | Does not happen, every start asks often |
| Moving to another network | Not measured | 1.0 s at most |
| 30% of all packets are lost | Not measured | 2.0 s at most |

In the three cases, the package sent no packet at all. It uses the interface of the default route, and has no setting for another one. The library below it (`swarm-discovery`) has one, but only for IPv4. Using that library directly was not measured.

**The long interval is not a problem** for either of them, because a new device asks and the others answer.

### What there is now

- **`frt-net`,** the new crate, with `announce.rs`. Its iroh is only used by the test program so far.
- **The packet** has 107 bytes: connection key, port, whether the sender asks for answers, and a signature. The address is the one that it came from, and it counts only if it belongs to the same network. So nobody can use a packet to direct others at a computer elsewhere.
- **One socket for each network,** found again after each change. It uses the multicast addresses of mDNS with port 47271, because switches always pass on `224.0.0.x`.
- **Pauses** as in step 4 of the plan: every 1 s for 30 s after a start or a change of network, then every 30 s. Measured with two devices: 117 and 118 packets in the first 30 s, then 4 in 30 s.
- **Only known devices** are reported and get an answer. At most one packet per second and network, whatever others ask, and at most 100 signatures are checked per second.
- **`tests/net/announce.sh`** tests eight cases next to each other, in 70 s. It needs root and removes everything at the end.

### What the next steps have to know

- **Step 2: iroh 1.7.0 cannot answer a link-local address.** It forgets the interface, and the kernel refuses the packet (`EINVAL`). With a socket that is bound to the link-local address, connecting works and takes 3 ms. Without one, two devices that have only such addresses find each other but do not connect. With IPv4 or other IPv6 addresses, everything works.
- **Step 4 is mostly done.** `Announcer::restart` is for waking up: `netwatch` recognizes sleep by a clock that stands still during sleep on Linux. I read this in its code and did not test it. A change of network is noticed without it.
- **Step 5** can use `is_virtual`, the list of interfaces that are left out.
- **Phase D:** `Event::Found` comes with every announcement, not only with the first. `links.rs` has to ignore those that change nothing.
- **Phase F:** the sandbox has to allow the settings for multicast (`setsockopt`), and `getrandom`.
- **Joining:** the owner does not know the new device yet, so it does not answer. The new device hears the owner after 30 s at most, if the addresses in the invitation do not work.

**Not checked:** real Wi-Fi, firewalls, and switches that filter multicast.

### Verification (E, step 1)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| `tests/net/announce.sh` | Passes. In the first run, only connecting with link-local IPv6 failed, as described above. The script now requires only finding for this case |
| Tests of `frt-net` | 9 pass in a debug build. They use only loopback |
| Tests of `frt-sync` | 160 pass in a release build |

Not run: the tests of the other crates and the random runs. The only change outside of `frt-net` is a new constant in `crypto.rs`.
