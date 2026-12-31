# Implementation plan: synchronization over a real network

- **Specification:** [synchronization](../specs/frt_sync.md), sections 2, 3, 5.2 to 5.4 and 9. This is step Y3 of its [order of work](../specs/frt_sync.md#13-order-of-work), building on [Y2](sync_y2_results.md)
- **Includes:** the part of store step [S3](../specs/frt_store.md#12-order-of-work) without which there is nothing to synchronize: signed own changes, and applying foreign ones. Switching schemas is not included
- **Database:** always the latest `main` of `fdb` (checked at `2c54a2b`). No change in fdb is needed
- **Overlaps:** the [plan for live queries](store_s2_plan.md) changes `writer.rs`, `store_host.rs` and `serve.rs` too. Do not work on both at once. S2 first is better, because then live queries see foreign changes from the first day
- **Results:** [sync_y3_results.md](sync_y3_results.md). All phases are done, except for the [long random runs](sync_y3_results.md#h--prove-that-it-holds) of H. The [decision](sync_y3_results.md#decision): Y4 can begin. Members can remove their own devices since phase B, and leave by themselves since phase G
- **Decisions:** [D1 to D10](#4-decisions) were accepted on 2026-12-28, and D11 and D12 on 2026-12-29
- **For other plans:** [section 3.1](#31-what-other-plans-can-build-on) says what they can rely on before this step is built
- **Waiting on you:** nothing. `sudo` for the test network ([phase H](#12-h--prove-that-it-holds)) is allowed since 2026-12-29

## 1. Goal

Two computers that share a space find each other, connect directly and stay equal, with real processes: app, store, broker and a new sync service in its own sandbox.

**Done when**

- two devices in one network synchronize without any other computer, also after sleep, a change of network and a restart of any process,
- the same works through a known address, without announcements in the local network,
- a device joins with an invitation over the network. An interrupted join continues, and neither side keeps anything of a join that was given up,
- the sync service cannot read a change, sign one, or reach files, TCP, other processes or a database. Killing it at any moment loses nothing,
- a stranger who knows the address learns no space, member or count, and cannot start a store,
- 10,000 random runs with lost connections, crashes and hostile partners end with equal copies, and every planted mistake of [phase H](#12-h--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Sync service with iroh: local network, known addresses | Relay, mailbox, devices that are both behind routers | Server O1 |
| Everybody connects to everybody, up to 32 devices | Six partners per space, collected receipts, 1,000 devices | Y4 |
| Real keys in store and broker, signed own changes, foreign changes in the store | Switching schemas | Rest of S3 |
| Invitation as a text that somebody sends | Drawing it, scanning it, prompts | UI service U2 |
| Joining as another person | A second device of the same person ([D10](#4-decisions)) | With U2 |
| State of a space as a library call: unconfirmed, blocked, stopped, last contact | Showing conflicts to the user | App library A3, UI service |
| Removing a member, over the network | Moving the home, shortening the log, absent devices | Y4 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Real keys, contacts, a complete invitation | |
| **B** | Rules that survive a restart, and joining in two halves (`frt-sync`) | A |
| **C** | The store signs, sends and receives | A, B |
| **D** | Rules of the sync service, without a network | A |
| **E** | iroh | D |
| **F** | Sandbox, broker, starting stores for messages | C, E |
| **G** | Joining over the network, and energy | F |
| **H** | Random runs, hostile partners, test network, planted mistakes | A to G |
| **I** | Two devices on Kubernetes, measurements, decision | H |

C and D/E do not depend on each other.

## 2. What was checked beforehand

I read the code at `26d0dba` and wrote a small program with iroh 1.7.0, on this computer (kernel `7.0.0-56-generic`, Rust `1.100.1`).

**What the code does today**

| Fact | Consequence |
| --- | --- |
| **Nothing uses `Session` outside of tests.** The store computes own changes with `Member::compute` and writes them without a signature. Spaces are made by `create_for_store`, with an epoch key of 32 zero bytes and no certificate | A log written by today's store cannot be sent: `Session::entries` fails with `Error::Bug` for an entry without a signed batch. Phases A and C replace both. Old databases are made again |
| **`device_key` of a database is 32 random bytes, used as if it were a public key.** Nobody has a secret key for it. A person is `Person(1)` everywhere | Real keys, in phase A |
| **Each database is a device of its own,** with its own `DeviceKey`. The computer has one connection key | One `ConnectionCert` per database, all for the same connection key. The type exists since Y2 and is unused |
| **`Invitation` contains no address and no connection key,** and it does not say which app or schema the space belongs to | The new device could not find the owner, or would join with the wrong tables. Extended in phase A |
| **Nobody tells members the addresses of the others** | A new signed record, [D3](#4-decisions) |
| **`join_from_donor` needs both databases in one process.** It reads the donor's database directly while it writes the other | Split into two halves, in phase B |
| fdb's `ReplicationSource` is an ordinary trait, and `snapshot` hands everything to a function | The receiving half can be a source that reads frames from a connection |
| **Packed epoch keys and notices of removal are only in the memory of a `Session`.** After a restart they are gone. The random runs hide this, because the test program itself packs them again ([world.rs](../crates/frt-sim/src/world.rs)) | Stores end after 2 minutes, so this would happen all the time: a device that was offline during a removal would never get the new key. Phase B |
| `Session` has no clock. Somebody has to call `set_now_ms`, otherwise the limits never refill and a device is cut off after its first 128 messages | The store sets it before every message. A planted mistake |
| One message can have 4.5 MB, a packet of `frt-ipc` 64 KiB | Messages cross the channel in parts ([section 3](#3-structure)) |
| **`bwrap` always gets `--unshare-all`** | The new profile keeps the network of the computer, and nothing else |
| Stores end after 2 minutes without a channel | The channel to the sync service must not count, or they would never end |

**What iroh does**

| Fact | Consequence |
| --- | --- |
| **`presets::Minimal` with `RelayMode::Disabled` sent nothing to anybody** in 25 s, with sockets on all addresses. It once "connects" a UDP socket to `10.254.254.254`, which only asks the kernel for the own address and sends no packet | The decision in the spec holds |
| Its usual features include `portmapper`, which talks to the router, and `metrics` | `default-features = false` with `tls-ring` only. A test checks the list of features |
| **Connecting to a wrong key fails** after 2.8 ms with "invalid peer certificate" | The connection key of the contact is enough to know who is there |
| Within one computer: connecting 2.4 ms, a round trip 0.08 ms, 4.5 MB in 7 to 12 ms | The network layer is not what will be slow |
| **An open connection is never quiet.** iroh sends a sign of life every 5 s. A path ends after 15 s without one, and longer values are cut to 15 s. I counted 30 wakeups in 24 s with one idle connection, and 6 without any | A connection costs energy even if nothing happens. It is closed when nobody needs it ([D8](#4-decisions)) |
| **Announcements ask every 0.7 s by default** (`iroh-mdns-address-lookup` 0.6.1). The interval can be set only when the service is created | Often after a change of network, then rarely. That means creating it again |
| It announces the connection key under the name `irohv1` | A name of our own. The key is the same in every network ([D7](#4-decisions)) |
| It works in a folder tree without `/etc`, `/proc` and `/sys` | The sandbox needs no exceptions for files |
| **Without `AF_NETLINK`, it starts but finds no address of its own** | The profile allows this one kind of `netlink` socket ([D6](#4-decisions)) |
| Calls that the app profile does not have: `socket`, `bind`, `connect`, `setsockopt`, `getsockname`, `sendmsg`, `recvmmsg`, `ioctl(FIONBIO)`, `statx` and a few more | The exact list comes from `strace` of the real service in phase F |
| A process with one connection uses 20 MB | Far below the 256 MiB of the [spec](../specs/frt_broker.md#63-limits-and-ending) |
| It brings about 150 new packages, for Linux alone | All of them stay outside of broker, store and app ([D1](#4-decisions)) |

**Not checked**

- ~~Announcements in the local network~~: checked in [step 1 of phase E](sync_y3_results.md#e-step-1--announcements-in-the-local-network).
- **A test network on one computer.** A normal user cannot create one here: AppArmor refuses virtual network cables, also inside `bwrap`. With `sudo` it works.
- Changes of network, sleep, IPv6 between computers, firewalls, and whether joining works while the owner's device is not the home.

## 3. Structure

```text
frt/crates/
  frt-sync/src/
    contact.rs             new: Contact { ConnectionCert, addresses, number, signature }
    identity.rs            Invitation + connection key, addresses, database, schema hash, expiry
    exchange.rs            Session without borrowed data, new keys and notices from the database
    snapshot.rs            new, out of join.rs: donor half (spool) and receiving half (source)
    message.rs             + Message::Contacts, SnapshotRequest, SnapshotPart
  frt-store/src/
    sync.rs                new: one Session per space, on the writer thread
    writer.rs, own.rs      signed own changes, real spaces, governance instead of set_role
  frt-net/                 new crate, the only one with iroh and tokio
    src/announce.rs        finds devices in the local network (done)
    src/links.rs           rules: whom to connect, when, what to pass on. Pure: event and time in, actions out
    src/wire.rs            streams, parts, limits before a store sees anything
    src/node.rs            iroh does what links.rs says
    src/main.rs            the service: channels to broker and stores
  frt-broker/
    interfaces/broker.frt  + SyncControl, SpaceSync, Signer
    src/person.rs          new: the person key, signs only two kinds of things
    src/serve.rs, life.rs  start the service, start stores for messages
  frt-sandbox/src/         Profile::Sync
  frt-escape/src/          --sync
  frt-sim/src/net.rs       random runs with links.rs and an invented network
```

**`links.rs` decides, `node.rs` acts,** as with `life.rs` in the broker. The rules have no clock, no socket and no process, so random runs can test pauses of 15 minutes without waiting.

**The way of a change**

```mermaid
sequenceDiagram
    participant A as Store of Ana
    participant SA as Sync service of Ana
    participant SB as Sync service of Bob
    participant B as Store of Bob (home)
    A->>A: Commit: rows, outbox
    A->>SA: Have, signed
    SA->>SB: over QUIC
    SB->>B: Have. If the store sleeps, the broker starts it first
    B-->>A: Have: "I have less than you"
    A-->>B: Changes, encrypted
    B->>B: Commit: number, log, rows
    B-->>A: Entries, signed by the home
    A->>A: Commit: confirmed
```

**Between store and service** there is one channel per open database. The broker creates it and is not involved afterwards.

```text
interface SpaceSync @1 {
  Follow() -> stream Out          // Partners, Part(message), Quiet
  Reached(device)                 // a connection exists, also again after a break
  Lost(device)
  Deliver(from, message, part, last, bytes) -> Ok | Busy | Refused
}
```

- **Parts of at most 60 KiB,** in both directions. The service never hands shared memory to a store, because it faces the network.
- **Nothing is collected without limit.** A store that answers `Busy` makes the service stop reading from that connection. QUIC then slows down the sender.
- **`Partners`** lists for each space its current `space_tag`s and the contacts of its devices. The service connects only to these.

### 3.1 What other plans can build on

Enough to write the plans that depend on Y3 before it is built. **Fixed** means that Y3 delivers it in this form. Names of types can still change, the content cannot without correcting the plans in the table below.

**Calls of the broker** ([phase F](#10-f--sandbox-and-broker)). Only services of the runtime can use them, never an app:

```text
Invite(space, role)            -> Invitation(text)              // valid for 7 days, works once
Look(text)                     -> Preview { space name, members, rows, app } | Refused | NotReached | Cannot(needs app or version, ...)
Join(text)                     -> Joining(space) | Cannot(...)      // the rest comes from Away
Leave(space)                   -> Ok | IsHome | NobodyCan | NobodyKnown
RemoveMember(space, person)
Away                           -> { space: how far joining or leaving is }
Members(space)                 -> [Member { person key, role, devices }]
SpaceState(space)              -> SpaceState
SetNetwork(announce, own address), SetPower(battery, visible)
event MembersChanged(space), SpaceStateChanged(space), StageChanged(space)   @coalesce
```

- **`Members` works without a running store.** The store reports the list when it opens and after each change, and the broker keeps the last one.
- **`Look` and `Join` are two steps,** so a prompt fits in between. For every invitation that cannot be used, `Refused` is the same.

**State of a space:**

```text
SpaceState {
  own_last, confirmed_through        // numbers of own changes. Everything up to there is final
  blocked: [number]                  // will probably not apply
  refused: [number]                  // final: did not apply
  stopped: reason?
  devices: [(device key, connected now?, last contact)]
}
```

- **The answer to `Submit` also contains the number of the own change.** One batch changes one space, so an app finds its command in `confirmed_through`, `blocked` and `refused` by this number alone.
- *Received* is not part of it. Y4 adds it per device.

**Between devices:**

- One iroh connection per pair of devices, `ALPN` `frt/sync/1`. Who is there is proven by the connection key and its `ConnectionCert`.
- One stream per space and direction, snapshots on a stream of their own. Each message is a length and a `WireMessage`, at most `MAX_MESSAGE_BYTES`.
- The messages of Y2, plus `Contacts`, `SnapshotRequest` and `SnapshotPart`. They name a space only by its `space_tag`, except when joining and in the notice of a removal. Any member's device may pass on what others have signed.
- The service sees no contents, and `links.rs` alone decides whom to connect.

**For tests:** two or more real stores in one process, connected by a queue, without broker, sandbox or network ([phase C](#7-c--the-store-signs-sends-and-receives)). The test decides about order, delay, loss, breaks and the clock.

| Plan | Builds on | Has to decide itself |
| --- | --- | --- |
| **U2** | All calls and both events | How a person gets a name: members are only keys so far. Pairing a second device of the same person ([D10](#4-decisions)) |
| **B4** | `Members` and `MembersChanged` as the audience of a space | What happens to existing grants when the audience grows |
| **A2** | The stores with a queue, `refused` for `t.conflicts` | The interface of `t`, and how `t.shuffle()` chooses |
| **A3** | `SpaceState` and the number from `Submit` | How the values of a refused change are kept and shown |
| **Y4** | `links.rs`, `Have`, `Contacts`, the snapshot in parts | Choice of six partners, receipts, everything about absent devices |
| **O1** | The connection, streams and messages. One function creates the endpoint, and a relay is entered there | How a server that is not a member proves who it is, and which envelopes it keeps. It should not depend on the contents of `Have`, which Y4 changes |

**Not fixed,** so do not build on it: `SpaceSync`, `SyncControl` and `Signer`, all pauses and limits of `links.rs`, the table layouts, and the spool file.

## 4. Decisions

**D1 to D10 were accepted on 2026-12-28, D11 and D12 on 2026-12-29.**

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **iroh and tokio only in `frt-net`,** a program of its own. iroh is fixed to an exact version | 150 packages that face the network stay away from keys and data | One mistake in them reaches the broker |
| **D2** | **The person key stays in the broker.** A store asks for a signature by naming the decision, not by sending bytes. The broker checks that the space belongs to this store's database | [Spec](../specs/frt_sync.md#2-who-does-what): a store that was taken over costs one database. With the person key, it would cost all of them | Give the key to every store. Simpler: `redeem_invitation` and `remove_member` stay as they are |
| **D3** | **Addresses travel as signed `Contact`s,** one per device with a rising number, in a table `frt_contacts` | Not in the log, which would grow with every change of network, and in which readers may not write | A log entry per change |
| **D4** | **One stream per space and direction, snapshots on a stream of their own** | Messages of a space keep their order, and a large copy does not hold up small changes | One stream for everything |
| **D5** | **The donor writes the encrypted snapshot into a file first,** then sends it | The slot in fdb exists for seconds and not for as long as a slow network takes. An interrupted copy continues at the last part. Costs 86 MB for a million rows, for a while | Send while reading. No file, but every break starts again, and a joiner that disappears leaves a slot open |
| **D6** | **The sandbox allows UDP, and `netlink` for reading routes. No TCP, no names, no Unix sockets** | iroh needs its own addresses and notices changes of network this way | The broker looks for addresses and passes them on. More code with full rights |
| **D7** | **Announce in every local network, with a switch to turn it off** | Works without settings. But anyone in a café can recognize the laptop, because the key is always the same | Ask for each network. Needs a prompt, so not before U2 |
| **D8** | **Close connections that nobody needs:** on battery without a visible app after 30 s, then connect every 5 minutes. Otherwise keep them | An idle connection woke up the program more than once per second | Always connected. Faster, but breaks the rule that an idle system sleeps |
| **D9** | **The service keeps the last signed `Have` of each space.** On a new connection it sends this one, and starts the store only if the other side has something different | Otherwise each contact starts all stores, just to learn that nothing is new | Start them. Simpler |
| **D10** | **A second device of the same person comes later.** For tests, the second device joins as another person | It needs the person key on both devices and six digits that both sides compare. The digits are safe only if both sides commit before they see them, which `pairing_code` alone does not do. That belongs next to its prompt | Build the pairing without a UI now |
| **D11** | **Leaving is a signed request.** The device deletes its rows, and the next device of an owner that is online removes it and begins the new epoch. Until then, it is still listed as a member | A device that removes itself would make the key that shuts it out | Any remaining member carries it out. Sooner, but then not only owners remove other people |
| **D12** | **The test with two devices runs in `kind` on one computer:** two privileged pods with systemd, and a bridge network in which announcements work | Cheap and repeatable. Both share one kernel, so sleep is only imitated by freezing a pod | Virtual machines with KubeVirt. Closer to reality, but slower and with more memory |

## 5. A — Real keys, contacts and invitations

1. **Person key:** created at the first start of the broker, in a file of its own with mode `0600`. `person.rs` signs a `DeviceCert` for a new database, and a `GovOp` or key package on a typed request. It has no function that signs bytes.
2. **Device key:** `DatabaseRecord.device_key` becomes `device_seed`. The store gets it with `Open` and makes a `DeviceSecret` from it. It never appears in a message, a log or `Debug`.
3. **Connection key:** created by the broker, stored in `sync/`, given only to the service.
4. `Person(u64)` in `frt-store` becomes `PersonKey`.
5. **`Contact`:** `ConnectionCert`, up to 8 addresses, a number, signature of the device. The highest number wins. Refused: loopback, multicast, broadcast, unspecified addresses and port 0. A hostile member could otherwise direct packets at them.
6. **`Invitation`:** plus connection key and addresses of the owner, publisher, app and name of the database, schema hash, and an end date (7 days unless chosen otherwise). As text in base32 with a checksum. `frt_invites` keeps the end date too.
7. Space numbers are random, chosen by the broker. Joining a space whose number already exists locally is refused.

**Exit check.** Round trips, bit flips and shortened input for every new encoding. Each forbidden address is refused. The person key cannot be obtained through any call of a store. All tests of S1, B2 and B3 pass with real keys.

## 6. B — Rules that survive a restart, and joining in two halves

1. **`Session` owns what it needs,** instead of borrowing the schema, so that a store can keep one per space.
2. **Key packages and notices of removal** are written in the transaction of the removal and deleted when the recipient's `Have` shows the new epoch. The home and the author of the removal both keep them. Remove the workaround from `world.rs` **first**, and see the random runs fail.
3. **`Contacts` message:** after `Have`, each side sends the contacts whose number the other does not have. Any member passes them on. Up to 32 per message.
4. **Donor half:** takes the snapshot, encrypts each frame as today, writes it to a spool file and drops its slot at once. Then sends parts by number. It checks before each part that the joiner is still a member. One spool per database at a time, deleted at the end, after an hour without contact, and when the store opens.
5. **Receiving half:** a `ReplicationSource` that takes frames from a queue. The import with 5,000 rows per transaction, its [time for live views](improvements_for_fdb2_results.md#f--time-for-views-during-bulk-sync), the check of `LtHash16` and the cleaning up stay as they are.
6. `join_from_donor` becomes these two halves with a queue in between, so the tests of Y2 test the new code.
7. **The owner is not the home:** the invitation counts only after the home has confirmed the entry. Until then the joiner gets "waiting for the home", and asks again.

**Exit check.** 10,000 random runs in memory and 500 with fdb, without the workaround. A join interrupted at every part continues, and leaves no slot, no spool and no temporary table. Removing the joiner in the middle ends it. The same with an owner that is not the home, and with a home that is offline.

## 7. C — The store signs, sends and receives

1. **Creating a space** uses `Member::create` with a real certificate and a random epoch key. `create_for_store` is deleted.
2. **Own changes** keep their path through the writer: computing, limits, answers and usage in one transaction. On the home, the signature is added before the write, so `ordered.rs` gets one function for it that both `Session` and the store use.
3. **Foreign messages** are jobs of the writer with `Source::Sync`, which already has its own turns. One message is at most one portion, so an app waits no longer than for a long batch of another app.
4. **Collecting:** with more than 100 own unconfirmed changes, the store waits up to 1 s for more foreign entries ([spec](../specs/frt_sync.md#63-every-device)).
5. **After each commit** the new `Have` goes out, for own changes at most every 50 ms, at once if an app of this database is visible.
6. **Roles** come only from the log. `StoreControl.SetRole` becomes `Govern(space, op)`: the store names the next number, the broker signs, the store commits. If an own change took the number in between, it is repeated.
7. **Errors:** a full disk or a database that must be reopened is a matter of this device and stops nobody else. `Stop` concerns one space. The others go on.
8. **State of a space** as in [3.1](#31-what-other-plans-can-build-on), with an event when it changes. The answer to a batch contains the number of the own change. The store reports the members when it opens and when they change.

**Exit check.** Two real stores in one test program, connected by a queue, pass the scenarios of Y1 and Y2. The 100,000 twin runs of S1 pass. While 10,000 foreign entries arrive, a batch of an app waits no longer than 150 ms (p99).

## 8. D — Rules of the sync service

`links.rs`, without a network:

1. **Whom:** all devices in `Partners`, at most 32 connections. If there are more, those with the latest contact.
2. **When:** at once after a start, a change of network, a new contact or an announcement. After a failure again after 1, 2, 4 … s, at most 15 minutes, with a random part so that not everybody comes at the same time.
3. **Two connections at the same time,** because both sides began: the one that the smaller key began stays. If the partner comes a second time, it has lost the first one, and the new one stays.
4. **Who may speak:** the connection key must belong to a known contact. The author of a message must be the device that this certificate names. Everything else is dropped before a store hears of it.
5. **Strangers** may send exactly one `JoinRequest` of at most 4 KiB, and only while an invitation is open. At most 10 per minute from all strangers together. The answer to a wrong one is the same for "no such space", "expired" and "already used". Otherwise the connection is closed without a reason.
6. **Memory:** at most 4 MB received per connection and 128 MB in total. More is not read.
7. **Starting a store** needs a message from a member, a valid `space_tag`, and a difference to the last `Have` ([D9](#4-decisions)). At most one start per database and 10 s because of the same device.
8. **The last `Have`** counts only if the store ended in order. If it crashed, the next contact starts it.

**Exit check.** 100,000 random runs of `links.rs` against a slow, simple model: no pause too short, no timer without a reason, no connection to a device that is not listed, and after the last failure every pair that can reach each other is connected within the longest pause.

## 9. E — iroh

1. **First: announcements.** Two programs in two network namespaces, with the settings of [D7](#4-decisions). If they do not find each other, or not with a longer interval, we write this small part ourselves: one signed UDP packet to a multicast address. Decide that before anything else is built on it. **Done: [we write it ourselves](sync_y3_results.md#e-step-1--announcements-in-the-local-network),** because iroh's package finds nobody without a default route.
2. `node.rs`: `presets::Minimal`, `RelayMode::Disabled`, own `ALPN` (`frt/sync/1`), one more socket for each link-local IPv6 address, no `portmapper`, no report about the network, no proxy from the environment. **Done.** What iroh still does by itself, and which link-local addresses cannot be reached, is in the [results](sync_y3_results.md#e-steps-2-to-6--connections-with-iroh).
3. **Only one function creates the endpoint.** A test checks its settings, and that `presets::N0` and the name `iroh.link` do not occur in our code. Another checks the enabled features with `cargo tree`. **Done.** The mailbox (`frt-server`) has its own endpoint, with the same preset.
4. Announcements: every 1 s for the first 30 s after a start or a change of network, then every 30 s. **Done,** also after sleep. On battery and without a visible app, every 5 minutes since phase I.
5. Addresses of the own contact: those of the interfaces, without Docker and other virtual ones, plus one that the user has entered. A new `Contact` only after they were stable for 5 s. **Done:** the node reports them, and phase F gives them to the stores.
6. Streams as in [D4](#4-decisions): length, then the message. A length above `MAX_MESSAGE_BYTES` ends the connection before memory is reserved. **Done.**

**Exit check.** Two endpoints exchange 10,000 messages of 100 bytes to 4.5 MB while connections break at random. Each arrives complete and in order, or not at all. After killing one side, the other notices within 15 s. A partner that reads nothing costs at most its 4 MB.

## 10. F — Sandbox and broker

1. **`Profile::Sync`:** `--share-net` after `--unshare-all`, no folder except its own `sync/`. `socket` only for `AF_INET` and `AF_INET6` with `SOCK_DGRAM`, and `AF_NETLINK` with `NETLINK_ROUTE`. No TCP through filter and Landlock. `ioctl` only with `FIONBIO`. The rest from `strace` of the running service, each with a reason.
2. **`frt-escape --sync`:** TCP to a local service, Unix sockets including abstract ones, raw sockets, changing routes, files, processes. Written before the service runs in the profile.
3. **Limits** from the spec: 256 MiB, 32 threads, weight 50.
4. **Life:** the service runs while at least one space has a second device. `life.rs` gets it as a third kind of process, with the pauses after crashes that stores have.
5. **`SyncControl`:** the service asks `Need(database)`, the broker starts the store and gives both a channel. A channel of the service does not count as use. The store ends after 2 minutes without an app **and** without a message.
6. **The calls and events of [3.1](#31-what-other-plans-can-build-on),** as a library for now. The broker keeps the last list of members of each space.
7. The self-check at the start of the broker includes `--sync`, and still ends within 100 ms.

**Exit check.** `frt-escape --sync` achieves nothing. App, store, broker and service synchronize two brokers on one computer, over loopback. Each process is killed 20 times during writes, and both copies are equal afterwards. A stopped store starts for a message, saves it and ends again. Revoking a grant and removing an app work as before.

## 11. G — Joining over the network, and energy

1. **Joining:** the new device connects with the address in the invitation, sends `JoinRequest`, gets `JoinResponse`, then the parts of the snapshot. Name, members and size are shown before the user agrees, so the request has two steps: look, then join.
2. **A different schema hash** stops before anything is copied, with "needs version … of the app".
3. **Continuing** after a break, a restart of either side, or a change of network: from the last part that was saved.
4. **Power** as in [D8](#4-decisions). `set_power` is a library call, and the UI service will provide the values.
5. **After sleep** (the clock jumps, or the network changed): start at the beginning of the pauses.
6. **Leaving** as in [D11](#4-decisions). The request waits until a device of an owner has it, also after a restart. The home and its person cannot leave before the home has moved, which is part of Y4.

**Exit check.** Join with 100,000 rows while the donor writes, with a connection that breaks 20 times. Wrong, expired, used and changed invitations get the same answer. With one idle partner on battery, the service wakes up less than once in 2 s on average over 10 minutes. A device that leaves while no owner is online is removed once one is.

## 12. H — Prove that it holds

1. **Random runs (`--test net`).** 2 to 6 devices with real stores, `links.rs` and an invented network: lost, delayed and broken connections, changing addresses, stores that end and start, crashes of store and service, joins, removals. 10,000 runs with fdb, 200,000 in memory.
2. **Hostile partners (`--test net-hostile`):** one test for each line.

   | Attempt | Result |
   | --- | --- |
   | Stranger connects, sends nothing, or anything else than a request to join | Closed. No store starts, nothing is revealed |
   | Stranger tries invitations | Limited. All answers are equal |
   | Member sends messages of another device over its own connection | Dropped by the service |
   | Member names foreign addresses in its contact | Only UDP, only allowed addresses, with the usual pauses |
   | Member sends an old contact of somebody else | The higher number stays |
   | Removed member connects | Gets only the notice of removal |
   | Partner reads nothing, sends lengths of 4 GB, opens thousands of streams | Its limits, nobody else notices |
   | Service that was taken over drops, repeats, reorders and invents messages | Copies stay correct. Changes are late at worst |
   | Service that was taken over asks for stores all the time | Limited by the broker |

3. **Test network.** `tests/net/setup.sh` creates three network namespaces with a switch and a router. It needs `sudo`, which the agent may use, and it removes everything at the end. Inside: finding each other, unplugging, a new address, 100 ms delay with 2% loss, and two devices behind different routers, which must report "not reachable".
4. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Use `presets::N0` instead of `Minimal` |
   | 2 | Send `Have` before the commit |
   | 3 | Do not check that the author of a message belongs to the connection |
   | 4 | Accept messages of strangers while no invitation is open |
   | 5 | Answer an expired invitation differently from an unknown one |
   | 6 | Keep packed epoch keys only in memory |
   | 7 | Never set the clock of the limits |
   | 8 | Accept a contact with a lower number |
   | 9 | Accept a contact without checking its certificate |
   | 10 | Keep both connections when both sides began |
   | 11 | Start the pauses again after each failure |
   | 12 | Reserve memory for a length before checking it |
   | 13 | Count the channel of the service as use of a store |
   | 14 | Trust the last `Have` after a store has crashed |
   | 15 | Leave the slot or the spool after an interrupted join |
   | 16 | Do not check membership before each part of a snapshot |
   | 17 | Allow TCP in the sandbox of the service |
   | 18 | Let one space that has stopped hold up the others |

**Exit check.** All runs and tests pass, all 18 mistakes are found, and the unchanged copy has none. `sync-hostile` of Y2 and the tests of S1 and B1 to B3 still pass.

## 13. I — Two devices, measurements and decision

**An automated test on Kubernetes, in `kind`** ([D12](#4-decisions)). **Done:** `tests/kind/run.py`, see the [results](sync_y3_results.md#i--two-devices-measurements-and-decision). systemd, bubblewrap, Landlock and announcements all work in pods.

It has to cover, on two devices in one network, without internet access and then with it: install, invite, join, edit on both, sleep and wake up, change the network, kill each process. The same once through a known address with announcements turned off.

**There is no test with two real computers,** decided by the user on 2026-12-31. The test in `kind` is the only one with two devices, so real Wi-Fi and real sleep stay untested.

**Measured,** in a release build with every commit safely on disk:

| | The design has to change before Y4 if |
| --- | --- |
| Own change until it is saved on the other device, app visible | More than 100 ms (p95) in the local network |
| Own change until it is *Confirmed* | More than 200 ms (p95) |
| Catching up 10,000 entries | Less than 3,000 per second (6,373 without a network in Y2) |
| Joining with 100,000 rows | More than 6 s (2.7 s without a network) |
| Batch of an app while the store catches up | More than 150 ms (p99) |
| Finding each other after waking up | More than 5 s |
| Memory of the service with 32 partners | More than 128 MB |
| Wakeups with nothing to do, on battery | More than one in 2 s |

Also without a limit: a change that has to start a store first, 100 ms delay with 2% loss, and the size of an invitation.

Then write `sync_y3_results.md` and correct the specs: [sync](../specs/frt_sync.md) (contacts, invitation, energy, order of work), [sandbox](../specs/frt_sandbox.md) (new profile, `netlink` in the table), [broker](../specs/frt_broker.md) (person key, new interfaces) and [store](../specs/frt_store.md) (S3 in two parts).

## 14. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --store memory --runs 50000
cargo run --locked --release -p frt-sim -- --store fdb --runs 500
cargo run --locked --release -p frt-sim -- --test sync-hostile
cargo run --locked --release -p frt-sim -- --test net --runs 500          # from D
cargo run --locked --release -p frt-sim -- --test net-hostile             # from F
```

- After building, run the test programs next to each other, each with its own folder. Measurements run alone.
- Tests never announce anything in the real network. They use loopback, or the test network.
- iroh changes its version only on purpose.
- Each phase leaves everything passing and is one commit.

## 15. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Finding each other does not work in real networks: some Wi-Fi blocks messages between devices | Only in real use, because [phase I](#13-i--two-devices-measurements-and-decision) has no test with real computers | Known addresses always work as well. A relay comes with O1 |
| iroh uses its public servers after an update | E | Exact version, one place that creates the endpoint, a test of its settings |
| Foreign changes slow down apps, since all share one writer | C | Portions and turns by time, measured in I |
| Two-step signing by the broker is slow or gets stuck between processes | A, C | The writer never waits for the broker. If it is still too complicated, D2 has a simpler way, at the cost of a weaker store |
| Sleeping stores and the last `Have` hide a change | D, H | The random runs end stores all the time. D9 can be turned off, then stores start more often |
| Energy goals and quick updates contradict each other | G, I | A visible app always wins |
| A mistake in how we combine the cryptography, now reachable from outside | After Y3 | The [review by a specialist](../specs/frt_sync.md#4-keys) before anybody uses it for real data |
