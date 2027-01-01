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

## E, steps 2 to 6 — Connections with iroh

**Built** on 2026-12-29 on the branch `worktree-sync-y3-phase-e`, after phases C and D.

| Exit check | Result |
| --- | --- |
| 10,000 messages of 100 bytes to 4.5 MB while connections break at random | Each arrives complete and in order, or not at all: with 24 breaks, 70 messages were lost |
| After killing one side, the other notices within 15 s | 9.1 s after `kill -9` in a test network. 13.0 s if its process hangs. The settings allow 14 s |
| A partner that reads nothing costs at most its 4 MB | **More in one direction.** What it sends costs at most 4.5 MB, plus 2 MB in QUIC. What it does not read costs at most 9 MB, plus 2 MB in QUIC, and then the connection ends. Other partners do not notice |

**Why 9 MB:** the largest message has 4.5 MB. With room for only one, the next small change would already end the connection while a large one is on its way. For all partners together, at most 64 MB wait.

### What there is now

- **`endpoint.rs`** is the only place that creates an endpoint for the sync service, with the settings of the plan. It also gets a resolver that knows no names, because iroh would otherwise read the servers for names of the computer. Tests check the settings, the source code of all crates and the features of iroh. The [mailbox](../crates/frt-server/src/node.rs) has an endpoint of its own, because it is another program on a server. It must not contain `presets::N0` either.
- **`node.rs`** does what `links.rs` decides. One task has all state, and everything that waits for the network has a task of its own.
- **`wire.rs`** has the streams of [D4](sync_y3_plan.md#4-decisions): one for each space and direction, up to six, and one for copies. Memory for a message is reserved only when the rules have agreed to its length.
- **`addresses.rs`** has the own addresses. `Event::Addresses` comes when they were stable for 5 s. Temporary IPv6 addresses are only used if there is no other one.
- **`wake.rs`** notices sleep, see below.
- **`tests/net/node.sh`** tests nine cases with two whole nodes in network namespaces, in 50 s. It needs root and removes everything at the end.

### Decided while building

- **A farewell before closing.** QUIC throws away what the other side has not read yet when a connection is closed. So a notice of removal could get lost. The side that closes first says that nothing follows, and waits up to 5 s until the other one has read it.
- **Silence of 9 s, and a sign of life every 5 s.** The first one without an answer starts the time again, so 14 s pass at most. With 14 s of silence, it took 18 s.
- **Sleep is noticed with a timer of the kernel,** because `netwatch` compares with a clock that stands still during sleep on Linux. After 9 s of sleep or more, all connections begin again at once.
- **At most 64 strangers prove their key at the same time.** From 16 on, they first have to show that they are at the address they claim.

### Found by the tests

- **iroh forgets the interface of every address, also when it begins a connection.** Phase E, step 1 knew this only for answers. Without a remedy, the first packet left from the port for all other addresses, the next one from the port for link-local ones, and the connection opened without a single message arriving. Trying only to connect did not show this.
- **The remedy has a gap:** with several interfaces, iroh begins all link-local connections at the first one. Answers work at all of them. Interfaces that have nothing but link-local addresses come first, because the devices at others are reachable with IPv4. **Two devices do not find a way only if** both have several networks with nothing but link-local addresses, and the one they share is the first for neither.
- **Connections begin again within 1.3 to 3.5 s** after moving to another network. A cable that is unplugged for 5 s ends none.
- **A new link-local address ends all connections for about a second,** because iroh cannot add a socket later. This happens when a network cable or Wi-Fi is connected, and up to 2 s after the start of the computer.

### What iroh does that we do not want

**It looks for more ways between two computers, and this cannot be switched off** in 1.7.0: the setting `max_remote_nat_traversal_addresses` ignores values below 8. I read the following in its code and did not measure it:

- Whoever connects learns all addresses of this computer, including those of Docker. Strangers do too, before the rules send them away.
- A partner can name addresses to which this computer then sends a few small packets, also some that `Address` forbids.

In the test network, packets only went to the other device. A relay (O1) needs this function. Without one, iroh would have to allow 0.

### Open for the next phases

- **F:** the sandbox has to allow `timerfd_create`, `timerfd_settime`, `getrandom` and the settings for multicast.
- **F:** save the port in `sync/` and pass it as `Settings::port`, so that contacts stay valid. After it was opened again, `Event::Addresses` has the port of now, and `Node::port` that of the start.
- **F:** pass `Event::Addresses` to `Store::set_reachable`, and `SyncEvent::Partners` and `Message` to `Node`.
- **G:** `Event::Refused` is the answer to a request to join that was not accepted.
- **Not checked:** real sleep, real Wi-Fi, and firewalls. Sleep is tested by calling `Node::slept`, and its detection with invented times.

### Verification (E, steps 2 to 6)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| Tests of `frt-net` | 61 pass in a debug build, in about a minute. They use only loopback |
| `tests/net/node.sh`, `tests/net/announce.sh` | Pass |
| 13 planted mistakes, each in a copy | All found, and the unchanged copy has none |
| 60,000 random runs of `links.rs` (`--test net`) | Pass |
| 50,000 random runs in memory of each kind: `changes`, `device`, `world`, `old-copies` | Pass |
| 500 random runs with fdb of each kind, and `sync-hostile` | Pass |
| Tests of `frt-store` (270) and `frt-sim` (54) in a release build | Pass |
| Tests of all other crates in a debug build | Pass, except for the one below |

**The first try found only 12 of the 13 mistakes.** Nothing checked that a message is forgotten if its database is removed before the store has taken it. The code was right, and now a test checks it.

`the_broker_starts_a_new_app_with_exactly_its_needs` of `frt-cli` fails if the build folder is inside the repository, as in [phase C](#verification-c). It passes with the build folder outside.

Not run: the tests that are ignored by default, and `frt-store` in a debug build, where its time limits are known to be too short.

## F — Sandbox and broker

**Built** on 2026-12-29 on the branch `sync-y3-phase-f`. Two computers that share a space now stay equal with real processes: app, store, broker and sync service, each in its sandbox. They still cannot get into a space over the network. Tests write the second member into the files, and tell each service the loopback address of the other one, because a contact must not contain such an address.

| Exit check | Result |
| --- | --- |
| `frt-escape --sync` achieves nothing | Yes: 520 attempts blocked, none succeeded. The check at the start of the broker includes it and takes 15 ms on a quiet computer, 66 ms next to other tests |
| App, store, broker and service synchronize two brokers on one computer, over loopback | Yes, in both directions, and the service has no refused call |
| Each process is killed 20 times during writes, and both copies are equal afterwards | Yes. Service, store and app: 20 times on each side. Broker: 20 times on one side. Equal means the same log, the same rows and the same numbers seen |
| A stopped store starts for a message, saves it and ends again | Yes |
| Revoking a grant and removing an app work as before | Yes, also while the other side sends |

**Not done: `Leave`.** The plan has it in [3.1](sync_y3_plan.md#31-what-other-plans-can-build-on), but a device cannot remove itself since phase B, because it would make the key that shuts it out. It needs a request that somebody else carries out. Until then, an owner removes the person.

### What there is now

- **`Profile::Sync`** with a [list of calls](../specs/frt_sandbox.md#5-system-calls-for-apps) of its own, `frt-escape --sync`, and a short version of it at each start of the broker.
- **`frt-net`** is also a program. `service.rs` connects the rules, the node and the channels, and `interfaces/sync.frt` is what it says. It has the connection key and the last port, and no other file.
- **`serve/sync.rs`** in the broker starts and ends the service, and gives it and a store a channel to each other. After that, both talk without the broker.
- **`space_sync.rs`** is the part in the process of the store. What waits for the service is limited to 64 MiB. If it does not read, its channel ends.
- **`broker/spaces`** has the last list of members of each space, so `members` needs no store. If the file is lost or damaged, the stores say it again.
- **`sharing.rs`** has the calls: `invite`, `remove_member`, `members`, `was_removed`, `spaces`, `space_state`, `space_events` and `set_network`.

### Decided while building

| Decision | Why |
| --- | --- |
| The service also runs while somebody can still come with an invitation | Otherwise nobody answers the first one who joins |
| After each start of the service, every store with a shared space opens once, at most four at a time | The service saves nothing, so it knows no partner before that |
| `was_removed`, a new call. The broker keeps it in `broker/spaces` | The store forgets a removal when it closes. The service would then run forever for a space in which nobody answers |
| A store names the members of its spaces before it says that it is open | See below |
| `Invite` waits a short time for the own addresses | Without them, an invitation works only in the same local network |

### Found by the tests

- **A broker that was killed at the wrong moment never synchronized again.** It had noted a new store as open, but had not heard of its members yet. After the next start, it believed that there was nobody to talk to. Now it hears of them first. One of three runs of the test with 20 kills found this, and none of the nine runs after the change.
- **The first list of system calls lacked `uname` and `statx`,** and the second one `prctl`. Nothing failed without them, but iroh sent each packet with a call of its own. The tests now demand that no call is refused.

### Open for the next phases

- **Leaving a space,** see above. A device could ask, and an owner or another device of the person would carry it out.
- **G:** `Look` and `Join`, admitting somebody through the service, and `SetPower`. The broker already knows which databases are visible, and tells their stores.
- **G: joining a space again** after a removal. The broker keeps `was_removed` for good, so `Join` has to reset it.
- **G or U2: a refused removal** is in `space_state`, but nobody tells the user.
- **H:** `--test net-hostile` does not exist yet. The [list of checks](sync_y3_plan.md#14-checks-for-every-phase) names it from this phase on, but [phase H](sync_y3_plan.md#12-h--prove-that-it-holds) describes and builds it, and half of its attempts need joining.
- **Not checked:** two computers. With announcements, two sides were connected once by hand in a network namespace, and there is no automatic test of it with a broker.

### Verification (F)

| Check | Result |
| --- | --- |
| `cargo update fdb` | Not needed, `ef91c6e` is still the latest `main` |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| `tests/sync.rs` of the broker: 8 tests with two brokers | Pass. Five times in a row before the last small changes, three times after that |
| Tests of all other crates in a debug build | Pass, except for the one below |
| Tests of `frt-store` (271) and `frt-sim` (54) in a release build | Pass |
| 50,000 random runs in memory and 500 with fdb of each kind: `changes`, `device`, `world`, `old-copies` | Pass, in 14 parts with different first seeds |
| `sync-hostile`, 500 runs of `--test net` | Pass |
| `tests/net/node.sh` | Passes |
| `tests/net/announce.sh` | Passes four times out of five. Once, a connection with 30% loss was not opened in time |
| Memory of the service in the tests, debug build | 29 MB with 2 threads. The limits are 256 MiB and 32 |

- **`hostile_apps_cannot_keep_running_or_disrupt_other_clients` failed once** next to the random runs, and passed in all other runs. The broker reported `Crashed` for an app that had used up its memory. If systemd has already removed the group of the app, the broker compares a number that all brokers of a process share, and another test can end at the same moment. This phase has not changed that code.
- **A test of phase F depended on the order of two threads** and failed once under load. It now waits, and passed 30 times in a row.

Not run: the tests that are ignored by default, which are mostly measurements, and `frt-store` and `frt-sim` in a debug build. How long a change takes that has to start a store first was not measured, that is part of phase I.

## G — Joining over the network, and energy

**Built** on 2026-12-30 on the branch `sync-y3-phase-g`. A person can now look at an invitation, join the space over the network, and leave it again, with real processes on both sides. On battery, connections rest.

| Exit check | Result |
| --- | --- |
| Join with 100,000 rows while the donor writes, with a connection that breaks 20 times | Yes. Services and stores of both sides were killed in turn, 20 times while the copy was on its way. The test uses 300,000 rows, because with 100,000 the copy is sometimes done before the last break. Three runs were complete after 67 to 72 s, and both sides were equal. It began anew five times in each, always because the donor's store was the one that was killed. All other breaks went on where the file ended |
| Wrong, expired, used and changed invitations get the same answer | Yes, also for looking. The service says only "no", without a message of the store |
| With one idle partner on battery, the service wakes up less than once in 2 s on average over 10 minutes | Yes, but narrowly: 0.49 and 0.47 times per second on the two sides, against 1.6 while connected. The first 30 s, still connected, are included |
| A device that leaves while no owner is online is removed once one is | Yes, also if it leaves directly after joining, and after a restart in between |

### What there is now

- **`look`, `join`, `away`, `leave` and `set_power`** in `sharing.rs`. Joining returns at once, and `away` and the events say how far it is. It goes on by itself after a restart of the broker.
- **`outside.rs`** in `frt-store` does everything for spaces that are not here: looking, joining, leaving and deleting. It has its own thread, and `frt_outside` remembers in the database what was begun.
- **The broker admits.** It has its own list of open invitations with their roles, and signs for a new member only what the user has offered. The store cannot invite anybody.
- **The service** tells a store who the host of a space is, asks one host after the other, and answers strangers only while an invitation is open.
- **Resting:** the side that ends an unused connection says so. The other side does not try to connect until the 5 minutes are over, unless somebody looks at an app.

### Decided while building

| Decision | Why |
| --- | --- |
| Whoever has left or was removed cannot come back with the same database. `join` says `WasRemoved` before it asks anybody | The key of a device counts only once in a space. This replaces the open point of phase F to reset `was_removed` |
| `join` compares the app and the schema before it connects | The invitation has the hash of the schema. The user hears "needs version 1 of Tasks" at once |
| A new member shows its invitation again on each connection until the host knows how to reach it | Until then, the host cannot recognize it. The same holds for leaving directly after joining |
| The first own addresses count after 1 s instead of 5 s | See below |
| A used invitation keeps the service running only as long as its device is a member that has not yet said how to reach it | Otherwise the service of a space with one member would go on for days after somebody has left |

### Found by the tests

- **The first invitation after a start had no address.** Phase F waits 5 s until an address is stable, but an invitation waited only 3 s for it. It would have worked only in the same local network.
- **A restarted service could stay without a store.** If a store was about to end when it got the new channel, the service never heard of its spaces, and the broker believed that it had. Nobody connected until an app was opened. The mistake is from phase F. Now the new channel counts as use, and a store that ends first says which spaces it has.
- **Giving up a join could take a new one with it.** `leave` answered before everything was done. A join that began right after it lost its record, and one that was given up came back after a restart. Now `leave` waits.
- **An answer that came too late was lost.** If the joiner's store fell asleep while it waited, the service dropped the answer, and asked again only after 5 minutes. Now the answer starts the store.
- **The broker could hear old news after a reply.** A reply of the store overtook what its other threads had said during the call. So a join that was given up could show up again for a moment. Replies and messages now go out in one line.
- **Nobody could join while an app of the owner was writing.** Each own change takes a number, and so the signature of the broker always came too late. It gave up after 20 attempts without a word, and the device asked again after 30 s: in 5 of 6 runs, a join began only after 30 to 90 s. Removing somebody had the same problem. Now apps wait for the signature for at most 100 ms, and a join begins after about 0.1 s.
- **A partner that crashed soon after connecting was shut out for up to 15 s.** Its new connection looked like one of two that had begun at the same time, and was closed again and again. The mistake is from phase D. Now this happens only once, because a partner has only one attempt at a time.
- **Whoever was left alone by a resting partner stayed alone** for up to 6 minutes, even when the user opened an app.
- **After an attempt had failed, saving energy skipped its pauses.** The random runs found this.

### Open for the next phases

- **Own changes that nobody has yet are lost by leaving.** The interface has to warn (U2).
- **A join that is given up after the host has accepted it** leaves the device in the list of members. An owner can remove it.
- **A notice of removal can get lost.** If the connection breaks at that moment and nobody else is in the space, the service of the owner ends, and the device that has left goes on asking. Its rows are gone already. I concluded this from the code, no test shows it.
- **Two stores that fall asleep faster than the other one starts** can miss each other again and again. This happened in tests with 0.6 s against more than one second, on an overloaded computer. The real values are 2 minutes and about 60 ms.
- **If the donor's store crashes,** the copy begins anew, as decided in Y2.
- **When the service of the host crashes,** a joining device notices it only after about 10 s, once the connection is silent. The host cannot connect by itself, because it does not know the address yet.
- **Energy has almost no reserve.** Without any connection, iroh still wakes up about once in 4 s. H or I should find out what for.
- **H:** `--test net-hostile`, and joins and removals in the random runs with real stores.
- **I:** the test with two real computers and measuring real power use were cancelled by the user on 2026-12-31. Nothing outside the tests calls `set_power` before U2.

### Verification (G)

| Check | Result |
| --- | --- |
| `cargo update fdb` | Not needed, `ef91c6e` is still the latest `main` |
| `cargo fmt --check`, `cargo clippy --all-targets` | No findings |
| `cargo test`, all crates | Pass: 1,066 tests in 21 crates. `frt-store` and `frt-sim` in release |
| The sync tests of the broker, two copies next to each other | 8 of 8 runs passed before the last two corrections, and all complete runs after them |
| Killing a broker 20 times, four copies next to each other | 145 of 145. Before the correction, 4 of about 70 failed |
| `frt-sim`, 50,000 runs in memory and 500 with fdb of each of `changes`, `device`, `world` and `old-copies` | Pass. Not repeated after the last corrections, which did not change `frt-sync` |
| `frt-sim --test net`, 500 runs | Pass |
| `frt-sim`: `apps` 300 runs, `twins` 2,000, `crashes` 100 with fdb, `sync-hostile` | Pass |
| `tests/net/node.sh` | 27 of 27. It now expects the first addresses after 1 s |
| `tests/net/announce.sh` | 30 of 30, twice. In one earlier run, a connection timed out with 30% packet loss, as in phase F |
| Two real computers | Not tested, and cancelled on 2026-12-31 |

## H — Prove that it holds

**Done, except for the long random runs,** which only the user starts (see [AGENTS.md](../AGENTS.md)). The last complete one in memory still found two mistakes. Both are corrected, but it was not repeated in full. Some tests also [fail now and then](#tests-that-fail-now-and-then). One of these failures was seen only with this phase, and should be explained before phase I.

**Built** on 2026-12-30 and 31 on the branch `worktree-sync-y3-phase-h`. Random runs with real stores, hostile partners, a test network with a router, and planted mistakes. They found nineteen mistakes in the code of the earlier phases, and all of them are corrected. One more, in the queries of apps, was known from an earlier phase, and is explained and corrected too.

| Exit check | Result |
| --- | --- |
| Random runs: 200,000 in memory, 10,000 with fdb | **Open.** With fdb, all 10,000 passed. In memory, 4 of 400 parts with 500 runs each failed, because of the two mistakes that were corrected last. Since then, all seeds that ever failed pass, and so do 63,500 new runs in memory and 3,200 with fdb. After the rebase onto `main` with its newer fdb, 3,000 and 200 more pass |
| Hostile partners, one test for each line of the plan | All pass: 8 in `--test net-hostile`, and the ninth in the tests of the broker |
| Test network with a switch and a router | `tests/net/setup.sh`: 32 of 32 |
| All 18 planted mistakes are found, and the unchanged copy has none | Yes. Some have several variants, so there are 23 cases for the 18. Another 19 cases undo corrections of this phase, and are found too. All 693 tests that were used for it pass in the unchanged copy |
| `sync-hostile` of Y2 and the tests of S1 and B1 to B3 | All suites together on the rebased code: 1,345 tests passed and 6 failed, while programs ran next to each other. One of the 6 passes when it runs alone as `cargo test` does it, and the other 5 are [listed below](#tests-that-fail-now-and-then) |

### What there is now

- **`--test net`** plays 2 to 6 computers with real stores, the real rules of the service, and simple versions of the broker and the users. Joins, removals, leaving, crashes in the middle of a transaction, and new addresses happen at random. `--store memory` uses a simple store that is much faster, and `--store fdb` the real one.
- **`--test links`** is the test of phase D with stores that only count. It has more of the rules, and checks them against a model.
- **`--test net-hostile`** has eight of the nine lines of the plan, mostly with real connections within this computer. The ninth, a service that asks for stores all the time, is a test of the broker with a hostile service of its own (`frt-hostile-sync`).
- **`tests/net/setup.sh`** has three namespaces for each case: two devices, and the network between them. Two more hold the routers of the last cases.
- **`tests/planted/mistakes.py`** plants the mistakes, each in a copy that only it can see, and shows which tests notice it. `--check` only looks whether the changes still fit the code, in less than a second.
- **A store begins with the complete list of its spaces** (`Out::Spaces`). The service forgets all others.

### Decided while building

| Decision | Why |
| --- | --- |
| The connection key of a removed device is kept in `frt_removed_keys`, next to its notice. Its contact is deleted as before | Without the key, nobody recognized the device when it came back, so it never heard of its removal |
| A device is told of its removal only after the home has confirmed it | The home can still refuse it. The device would have deleted its rows for nothing |
| The host of a new member stays its host until its own contact is here | Otherwise the new member knows nobody, and refuses everybody |
| Whoever leaves believes a notice of an owner it does not know, if a device that could remove it passes it on. A member that wants to stay does not | A new owner can have removed it at the same moment. Whoever leaves has nothing more to lose. A member would lose its rows, and then the word of a store must not be enough |
| No notice goes to a device that was called as the host of another space | It may not know this device, and accepts nothing but a request then |
| When a host is called, only the store that asks may speak, until the host has answered, has said something about a space, or 40 s are over | The same reason. The other spaces lose about one round trip if the host knows this device |

### Found by the tests

All of these were in the code before this phase.

- **Both sides could keep different rows** although they were connected, until somebody wrote again. Each device may send only 64 messages per second and 128 at once, and what is more is ignored. Two apps that write at the same time reach that, and nobody repeated what was ignored. If it was the last message, the end was missing: the last changes in the home, or the last entries in the other device. This had been there since Y2. Now whoever has ignored something says what it has a second later, only to that device. In `apps_that_are_killed_leave_both_sides_equal` with ten cold starts at once, 7 of 150 pairs differed before and 0 of 150 after it. A recording of all messages with `bpftrace` showed it: in the pair that differed, the very last message was over the limit.
- **The last message before the end of a connection could get lost.** The end came through another queue, and the service took one of the two at random. So a removed device did not hear of its removal, although the other side believed that it had. An unchanged copy of `main` lost it in 14 of 250 runs of an existing test, and the corrected one in none of 500.
- **A service that was taken over could fill the memory of the broker** by asking for the same store again and again. The broker went through the whole list each time, and answered nobody anymore.
- **A removed device was not recognized** after its contact was deleted.
- **A device was told of its removal too early,** before the home had confirmed it.
- **A new member could be left without anybody that it knows,** if the contact of its host got lost.
- **Leaving directly after joining was done too early.** A refusal of the invitation counted as the answer, and all others kept the device as a member.
- **A device that had joined could not speak to a host** that knew it already, and so refused its invitation.
- **A store that was started again on an open connection never heard a refusal.**
- **A store that crashed directly after a space was gone** had told nobody, and the service went on calling for it.
- **An owner without the newest key reported a fault** when somebody wanted to join. Now the new member waits and asks again.
- **A host that had left another space could not be joined** for more than an hour. It was told of the old removal first, and closed the connection because it did not know the other side.
- **A device that did not know of its removal could not join or leave another space at the same host.** It took the host for a partner, and said what it had in the old space together with its request. For the host it was a stranger, who may say only one thing, and so the host closed the connection before it had answered. This happened in one of 200,000 runs.
- **Who left one of two shared spaces got nothing in the other one either.** The rules of the service know spaces, but a store hears only which device was lost, and stopped sending to it everywhere. That lasted until the store or the connection began anew. Now the store hears directly after it that the device can still be reached.
- **Two stores could sleep with different rows,** although they were connected. One had never got the last message, because it had crashed or did not know the tag, and ended before it had said what it has. Now the service says it for this store.
- **A join could stop halfway for as long as the connection lasted.** If a host was busy with somebody else, or its store crashed with the request, the new member asked again every 10 s, but only until its store went to sleep after 2 minutes. The service woke it up again only if the host had not said yes yet. Now it does so every 5 minutes until everything is there. The random runs saw this because half of them let a store sleep after 5 s.
- **A removed device could miss its notice on a connection that stayed open.** Its store crashed with the first notice, opened again, and said once what it has. The service had answered less than 10 s before, so it said nothing, and had no reason to do so later. Now the second notice only waits until the 10 s are over.
- **Whoever left while a new owner removed it** went on asking forever.
- **After a change of the network, the service often came back with another port,** because iroh needs up to 3 s to let go of the old one. A router that forwards the port would not find it anymore.
- **A query of an app could fail with `Internal`** if housekeeping dropped its index at that moment. This is what `nobody_fails_during_housekeeping` showed once in an earlier phase. fdb looks whether a prepared statement can still be used, and takes its indexes only after that. In between, a missing index was a fault of the store, and now the statement is prepared again. The test failed in 5 of 400 runs before, and in none of 400 after it. The new test `a_query_does_not_notice_that_its_index_is_dropped_just_now` fails every time without the correction. **The newer fdb notices this itself,** so the correction is gone again. Without it, `nobody_fails_during_housekeeping` passed 400 of 400 times, and the new test 160 of 160. Live queries now have a test of their own, `a_live_query_does_not_notice_that_its_index_is_dropped_just_now`: 30 of 30.

The 200,000 runs also found a gap in one of these corrections: a store that slept while the host refused its request asked again later, but never heard the next refusal, and so could not leave. This happened in one of the 200,000 runs.

**In the tests themselves:**

- **Three gaps:** nothing noticed a clock of the limits that stands still (mistake 7), or a contact with a wrong signature that a member passes on (mistake 9). Memory that is reserved before a length is checked (mistake 12) was not found every time, because Linux counts it only once it is written to. All have a test now.
- **`services_that_are_killed_lose_nothing` failed on a quiet computer,** also on `main`. There, more than about 4,100 rows are written in the same time. The test app printed them all into a pipe that nobody reads before the app ends, and waited forever. It now prints only the number.
- **`messages_arrive_complete_and_in_order_or_not_at_all` failed now and then,** also on `main` (1 of 25 runs). It wants 10 broken connections, but how many there are is random. Now it goes on until there were 10.
- **The random runs opened all stores before they compared them.** That repaired the difference between two sleeping stores, so nobody saw it. Now they do it in every other run only. That is how the last three mistakes were found: the two sleeping stores, the join that stopped, and the missed notice.
- **The random runs with fdb took one right answer for a fault:** a user who removes somebody from a space directly after leaving it gets an error. This happened in 2 of 10,000 runs.
- **Tests of the service failed now and then because of their ports.** Another socket could get the same one. They now use ports that the system does not give to others.

### Open for the next phases

- **A member can be left alone.** If the owner that has invited it is removed before it has told anybody how to reach the new member, nobody recognizes the new one. Its changes stay on its own device. It is very rare in the random runs: 11 changes in 200,000 runs. They count it, and do not see it as a mistake.
- **A member that was removed by an owner it does not know** does not believe it, unless it is leaving anyway. It keeps its rows, but gets nothing new.
- **A member that was removed before its contact was known** is never told.
- **Members that are not owners cannot tell a removed device.** It tries again about every 13 minutes.
- **A joining device whose invitation has expired** is told nothing, and asks every 5 minutes.
- **Energy:** why iroh wakes up about once in 4 s without a connection is still not known. The energy test counts only how often the service wakes up, in a virtual machine and without a real battery, and its result is just below the limit. Measuring real power use was cancelled by the user on 2026-12-31, so wakeups stay the only measure.
- **Some tests have tight time limits.** `portions_of_a_new_space_give_views_more_time` allows 100 ms, and exceeded it in one of 20 runs on a quiet computer.
- **I:** two devices in `kind`, and measurements. The test with two real computers was cancelled by the user on 2026-12-31, so real Wi-Fi and real sleep stay untested.

### Tests that fail now and then

All of them are explained and corrected. One was a mistake in frt, the first one in the list [above](#found-by-the-tests).

These were mistakes in tests and scripts, and are corrected:

| What failed | Why | Now |
| --- | --- | --- |
| Two sides never connected (20 of 780 runs) | The test began before the two devices had told each other how to reach them. The debugger showed that each service knew only itself. The service and the network did nothing wrong, and phase H did not cause it | `two_sides` waits for both contacts. 0 of 420 runs |
| `node.sh` reported an announcement | It searched for the port in the whole line, also in the time | It looks only at the port |
| `node.sh` failed in 4 of 9 repeats | One side called before the other had opened its port, or both called at once and one connection replaced the other | It waits for the port, and counts a loss only once both have found each other. 15 of 15 |
| A question of the UI was not answered in time | The test clicked where the button would be before the window had drawn the longer page | It waits for the page. 48 of 48 with eight at once, and before that 26 of 32 |
| The old port was taken | Another program got it in between | The test takes ports that the system gives to nobody. 100 of 100 with four at once |
| `small_queries_survive_unrelated_grants_and_index_changes` | It wanted a number of changes in a fixed time | It goes on until it has them. 40 of 40 with 14 at once |
| `apps_that_are_killed_leave_both_sides_equal` found nothing written (9 of 450) | With an empty page cache, all apps were killed before they had written anything | The first app of each side is killed only once something is saved. 100 of 100 with 20 at once |
| `whoever_leaves_is_removed_once_an_owner_is_there` | It looked for the rows before the store had deleted them | It waits for that. 60 of 60 with 20 at once |

### Verification (H)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | Pass |
| Tests of all crates on the rebased code, in release with less optimization for our own crates | 1,345 passed, 6 failed, see above. The programs of `frt-cli` and `frt-app-macros` were repeated with `cargo test`: 34 of 34 |
| After the known issues were corrected: `frt-sync`, `frt-net`, `frt-store`, `frt-broker` | 172, 94, 292 and 187 passed, none failed |
| Before the rebase: changed crates one program after the other, all other crates, and `frt-sync` in a normal release build | 813 of 813, 472 of 472, and 172 of 172 |
| `frt-sim --test net`, `links`, `net-hostile`, `sync-hostile` | Pass, with 2,000 runs of `links`, and 3,000 of `net` in memory and 200 with fdb |
| `frt-sim --store memory --runs 50000`, and 500 with fdb, before the rebase | Pass |
| `tests/net/setup.sh`, `node.sh`, `announce.sh` | 32 of 32 and 30 of 30 for `setup.sh` and `announce.sh`. `node.sh`: 27 of 27, in 15 of 15 runs after the script was corrected |
| Planted mistakes | 42 of 42 cases are found, each by a test that is meant for it. After the last correction, only the 6 in the changed files and the unchanged copy were repeated: 693 of 693 tests pass there. To repeat it: `tests/planted/mistakes.py` |
| The new test for the dropped index | With the older fdb: fails in 48 of 48 runs without the correction, and passes in 16 of 16 with it |
| Energy test, alone on a second virtual machine | Passes: 0.47 wakeups per second on battery, 1.68 while connected |
| Two real computers | Not tested, and cancelled on 2026-12-31 |

## I — Two devices, measurements and decision

**Built** on 2026-12-31 on the branch `worktree-sync-y3-phase-i`. Two devices with the real programs run in two pods of a cluster made with `kind`, each with its own systemd, user session, broker and network address.

```sh
cargo build --locked --release -p frt-launch -p frt-escape -p frt-net -p frt-broker --bins
cargo test --locked --release -p frt-broker --test device --no-run
tests/kind/run.py up        # needs sudo, docker, podman and kind
tests/kind/run.py test
tests/kind/run.py measure
tests/kind/run.py rest      # ten minutes
tests/kind/run.py down
```

### What was checked first

| Question | Answer |
| --- | --- |
| systemd in a pod | Works in a privileged one, with a session for a normal user, scopes, limits and freezing |
| bubblewrap and Landlock | Work, version 8 of Landlock. The tests of `frt-launch` and 17 of the 18 of `frt-escape` pass in a pod. The other one needs fonts, which the image does not have |
| Announcements over the bridge | Work, but `kind` brings no bridge. Its own network connects pods only through a router. `run.py` adds the official plugin |

**The pods share the kernel of the computer, and so do its settings.** The node of `kind`, its kubelet and systemd in the pods changed five of them, among them what happens after a crash and `vm.overcommit_memory`. `run.py up` puts back whatever has changed, and systemd in the pods no longer sets any.

### The test

Three pairs at the same time, in 73 s: without a way out of their network, with one, and through a known address without announcements. Each pair invites, looks, joins, writes on both sides at once, sleeps, and leaves again. The first two also move to another address, one after the other. Then the service, the store, an app and the broker of each side are killed while both write. After every step, both must have the same rows, and every own change must be confirmed.

### Measured

Release build, each measurement in new pods, every commit safely on disk. The disk is that of a virtual machine.

| | Result | The design has to change if |
| --- | --- | --- |
| Own change until the other device shows it | Median 7.7 ms, p95 14.0 ms, longest 64 ms | p95 over 100 ms |
| Own change until it is *Confirmed* | Median 13.6 ms, p95 58.6 ms | p95 over 200 ms |
| Catching up 10,000 changes | 3,063 to 3,262 per second in three runs | Less than 3,000 |
| Joining with 100,000 rows | 1.95 s | Over 6 s |
| Batch of an app that writes every 10 ms while the store catches up | p99 29.5 ms, and 41 ms in an earlier run | p99 over 150 ms |
| Has the changes after 4, 12, 18 and 30 s of imitated sleep, longest of 6 each | 134, 138, 137 and 1,302 ms | Over 5 s |
| Memory of the service with 32 partners, most | 20.3 MB | Over 128 MB |
| Wakeups with nothing to do, on battery, over 10 minutes | 29.7 and 28.6 per minute, after a [correction](#found-by-the-test). Before it, 40.4 and 38.7 | Over 30 per minute |

Without a limit:

| | Result |
| --- | --- |
| Confirmed by a home whose store has to start first | 46 to 69 ms in five tries |
| With 100 ms of delay and 2% loss | Shown: median 121 ms, p95 290 ms. *Confirmed*: p95 413 ms |
| Joining with 50 rows | 72 ms |
| Size of an invitation | 421 characters |
| Until a change arrives after a device has moved to another address | 12 to 16 s, and up to 35 s in the test |
| Eight devices join at the same time | All have the rows after 30 s |

**Four of these need care:**

- **Catching up is close to its limit.** Each change was saved by itself, so each is an envelope of its own. That is the slowest case: without a network, Y2 measured [2,212 to 2,541 per second](sync_y2_results.md#3-catch-up-after-10000-entries-batched-500envelope-vs-unbatched-1envelope) for it, and four times as many with 500 changes per envelope. While an app writes every 10 ms, it was only 1,462 and 1,752 per second. The limit is meant for catching up alone, because an app that writes has a limit of its own.
- **Battery is even closer to its limit,** with one partner that saves energy as well. More devices in the network that announce themselves would exceed it, see the [known issues](known_issues.md).
- **Sleep is only imitated.** The service recognizes sleep by a clock of the kernel that differs only after real sleep. In a frozen pod it only sees that others are silent. So what it does after real sleep ran in no test with two devices.
- **The pods have no internet.** "With a way out" means only that they have a default route.

### Found by the test

**Devices that joined at the same time got stuck (corrected).** Of eight, only two to five had the rows after more than four minutes. The others were members, but waited for an answer that never came. The limit of ten requests to join per minute is meant for strangers. It also counted those that had been accepted already, and they ask again whenever a connection is replaced. Now strangers share the ten, and each partner has ten of its own. `whoever_was_accepted_can_ask_again_however_many_others_have_asked` fails without the correction.

**On battery, the service woke up too often (corrected).** It announced itself every 30 s there too, and looked at all network interfaces before that. This cost about 13 wakeups per minute. The energy test of phase G did not show it, because it runs without announcements. Its result was right, but not for the normal case. On battery and without a visible app, a device now announces itself every 5 minutes, as often as it renews its connections. It still answers whoever asks, and asks as often as before after a change of network.

Not corrected, and in the [known issues](known_issues.md):

- devices that join together wait in steps of 10 s ([corrected later](#corrected-after-phase-i)),
- changes take long to arrive after a change of address ([corrected later](#corrected-after-phase-i)),
- once, a store did not start in time during an installation ([corrected later](#corrected-after-phase-i)),
- the energy has almost no reserve ([corrected later](#corrected-after-phase-i)),
- a device that stops joining can block the others for an hour. This was only read in the code, and never happened ([corrected later](#corrected-after-phase-i)).

### Problems with the test itself

None of these is a mistake in frt, but whoever changes `tests/kind` meets them again:

| Problem | Why | Now |
| --- | --- | --- |
| The containers changed five kernel settings of the computer | Pods share its kernel, see [above](#what-was-checked-first) | `run.py up` puts them back |
| Images could not be downloaded | The service of Docker does not know the proxy of the user | `podman` downloads and builds them, and hands them to Docker |
| `kind` has no announcements | Its own network connects pods through a router | The official plugin `bridge`, with a fixed checksum |
| A device did not end | After two minutes without traffic, `kubectl exec` did not pass on that its input had ended | The test sends the command `end` |
| Changes after waking up took longer and longer | A connection that ends within a minute counts as one more failure, so the pause doubles. The measurement let the same pair sleep several times | Each pair sleeps once, after 65 s of connection |
| `run.py down` leaves something behind | It deletes only the images that it has named itself | By hand: the images `kindest/node` and `ubuntu` in `podman`, and the network `kind` in Docker |

### Decision

**The design does not have to change before Y4.** All limits of the plan hold, two of them only just: catching up, and wakeups on battery. For the second one, the announcements had to change. Y4 makes both harder, because devices then pass on changes of others and have more partners. So Y4 should measure both again early.

### Open for the next phases

- **The [known issues](known_issues.md),** see above.
- **Real Wi-Fi, real sleep and real power use** stay untested, decided by the user on 2026-12-31.
- **The long random runs,** which only the user starts.

### Verification (I)

| Check | Result |
| --- | --- |
| `cargo fmt --check`, `cargo clippy --all-targets` | Pass |
| Tests of `frt-net` and `frt-broker`, the two changed crates | 96 of 96, and 186 of 187. `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` measures milliseconds, and was too slow once next to the other tests, as in earlier phases. In the run before, it had passed, and alone it passes 20 of 20 times |
| `tests/kind/run.py test` | Passes with the final code, in 69 s, with three pairs |
| `frt-sim --test net --store memory --runs 3000` | Pass. That was before the announcements changed, which this simulation does not contain |
| `tests/net/setup.sh`, `announce.sh`, `node.sh` | 32 of 32, 30 of 30, 27 of 27 |
| Planted mistakes in the changed files `links.rs` and `announce.rs`, among them the two new cases 39 and 40 | 20 of 20 are found, each by a test that is meant for it. The other 25 were not repeated |

### Corrected after phase I

These were in the [known issues](known_issues.md).

**Devices that joined together waited in steps of 10 s.** A host writes one copy at a time. It gave the others no answer, and they asked again only after 10 s. Now it remembers up to 64 of them, and answers the next one as soon as it has deleted a copy (`crates/frt-store/src/copies.rs`). They keep the order in which they came. Whoever has not asked again for 30 s is taken for gone. `many_join_at_once_without_waiting_for_nothing` lets five devices join, and fails without the correction (planted mistake 41).

**A test of the broker was too slow next to others.** `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` is now in a test program of its own, `crates/frt-broker/tests/freezing.rs`. `cargo test` runs one program after the other, so nothing else of this repository runs next to it. Its limits are the same as before.

**A device that stopped joining could block the others for an hour.** This was found by reading the code, and has never happened. If somebody else wants a copy now, the host gives up one that nobody has asked for in the last minute. A slow device keeps its copy, because it asks again every 10 s. If the first device comes back, it gets a new copy. If nobody else waits, a copy still stays for an hour, so that a join can go on after a break. `a_device_that_is_gone_holds_up_others_for_a_minute` and `whoever_disappears_while_joining_holds_up_others_for_a_minute` fail without the correction (planted mistake 42).

**Two stores could end before they heard of a connection.** Then neither side greeted the other. This was found by reading the code, and has never been seen. The service now remembers which devices a store has really heard of: the store confirms each one. When it ends, the service greets for it only where that is missing. A store that has heard of a partner and says nothing still stays silent, as `messages_go_from_store_to_store_and_wake_up_one_that_sleeps` demands. `a_store_that_ends_before_it_hears_of_a_connection_is_spoken_for` fails without the correction (planted mistake 43).

**After a change of address, changes took 12 to 35 s to arrive.** A connection whose address was gone stayed open until it had been silent for too long. When it ended at last, that also counted as a failure, so the next attempt had to wait even longer. This explains why the second of two devices took longest. Now the service ends such a connection as soon as it notices the change (`a_connection_ends_at_once_with_its_address`, planted mistake 44).

That was not enough. If a connection has a second path, for example with IPv6, iroh drops only the one whose address is gone, and keeps the connection. But then it can happen that nothing arrives: once for 18.5 s. So now all connections to others end if an address of this computer is gone. Only `measure_moving` in `tests/kind/run.py` shows this, and no automatic test. `tests/net/node.sh` has a new case `renumbered`, but with its constant traffic the connection never stayed silent.

Measured with 64 moves in `kind`, on a busy computer: 0.1 to 3.8 s. The measurement now begins when the address changes. Before, it also counted the time to start the command, often more than a second. Both devices move in turns every few seconds, so each often knows only the last address of the other one.

**Once, a store did not start in time during an installation.** Most likely, the disk was busy. That is not proven for this one failure, but a busy disk causes the same error. A new store saves its first files safely, and each time the kernel first has to write what others have left. Before the failure, `run.py up` had copied images of several gigabytes. Repeated on purpose next to other writes of a few gigabytes, the first start took 18 to more than 30 s instead of 2.5 s, and the same error came. The limit of 5 s stays, because revoking a right waits for a running installation. An installation that fails like this leaves nothing behind, so it can simply be repeated. The error now says so, and `up` waits until the images are on the disk.

**On battery, the service woke up too often, above all next to strangers.** Each announcement in the network woke up everybody, only to be ignored if it came from a stranger. Two strangers that were not on battery cost about 11 wakeups per minute. Now a filter in the kernel lets only announcements of partners through (`the_kernel_drops_announcements_of_strangers`, planted mistake 45). The service also no longer uses the network monitor of `netwatch`, which looks at the clock every 15 s.

After that, 20 to 22 wakeups per minute were left in complete silence, from two timers of iroh: its own monitor of `netwatch`, every 15 s, and one that collects the own addresses again, every 20 to 26 s. tokio wakes up as many as three times for each. The look at the clock is meant to notice sleep, which it cannot do on Linux. So the repository now has a copy of `netwatch` in which one number is different: it looks every hour, as on phones, see [its README](../third_party/netwatch/README.md). `iroh_uses_the_netwatch_that_was_changed` notices if an update of iroh brings the original back. The second timer stays, because it would need a copy of all of iroh.

| Wakeups per minute on battery, 10 minutes | Before | Without our monitors | With the filter too | With our `netwatch` too |
| --- | --- | --- | --- | --- |
| Alone | 28.6 and 29.7 | 26.4 and 25.4 | 25.0 and 23.5 | 16.1 and 14.0 |
| Next to two strangers | not measured | 38.3 and 36.2 | 30.4 and 29.1 | 20.6 and 18.9 |
| In silence, between the connections | about 20 | | 20.4 to 22.0 | 8.9 |

Sampled every 10 s, strangers made no difference anymore between connections: 20.4 and 21.1 next to them, 22.0 and 21.0 alone. The values of 10 minutes differ because there is a connection every 5 minutes, which costs about 70 wakeups, and a window can contain two or three. `tests/kind/run.py rest` now also measures next to strangers. The energy test `an_idle_partner_on_battery_costs_few_wakeups` now runs with announcements, but only within this computer. It passes with 0.27 and 0.25 wakeups per second. The limit is 0.5.
