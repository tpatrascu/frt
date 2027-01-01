# FRT: IPC and shared memory, V1

**Status:** implemented and verified, 2026-12-26 (crates `frt-ipc` and `frt-ipc-gen`; measurements and test results in [ipc_results.md](../plans/ipc_results.md)).
**Belongs to:** the [runtime design](frt_design_v1.md), sections 5 and 6.
**Based on:** tests on this machine ([appendix A](#appendix-a-measurements-and-tests)).
**Waiting on you:** nothing. Your decision is in [section 10](#10-decided).

## 1. Summary

Processes exchange two things in two different ways:

- **Messages** are short, typed and copied. They go through a **channel**, a Unix socket that the broker creates ([section 2](#2-channels)). The code for them is generated from a definition ([section 3](#3-interface-definitions)).
- **Data** is large and not copied. It is in **shared memory** that the receiver can only read ([section 6](#6-regions-from-the-store-to-the-app)). Messages say where.

Two rules shape everything else: a service never waits for an app, and a service never trusts a byte that an app can still change.

While writing this, I found a gap in the runtime design: an app reported only the *oldest version* it still uses, so one old block would have kept everything newer in memory. Apps now report each block they no longer need ([6.2](#62-giving-memory-back)). I have corrected the design.

## 2. Channels

A channel is a pair of connected sockets of the type `SOCK_SEQPACKET`. It keeps message boundaries and order, and both sides notice when the other one disappears.

- **One channel is one object with one interface.** Holding the endpoint is the permission. There are no object numbers inside a channel that an app could guess.
- **The broker creates all channels** and gives each side its end. Services can create further ones for their apps.
- **Services can send handles, apps cannot.** The [sandbox](frt_sandbox.md#5-system-calls-for-apps) refuses the call that would do it, and the kernel enforces it independently via `SO_PASSRIGHTS = 0` on the service end of `service_to_app` channels and both ends of `app_to_app` channels.

```text
Header (16 bytes)
  version  u8        kind    u8     Hello | Call | Reply | Event | Cancel | Credit
  method   u16       call    u32    connects a reply with its call
  handles  u8        flags   u8     END (0x01) | ERROR (0x02) | CANCELLED (0x04)   reserved u16
  credit   u32                      see section 5
```

`version` is the fixed wire-format version (`1`). Both sides open every channel by sending `Hello` (kind `0`) carrying their highest supported `interface_version: u16` before any other frame; `interface_version == 0`, any non-`Hello` before the peer's `Hello`, any second `Hello`, non-zero `reserved` bits, or unknown `flags` bits close the channel immediately.

A message has at most **64 KiB** (65,536 bytes inclusive of the 16-byte header, i.e. 65,520 payload bytes) and at most **16 OS handles**. Larger contents belong in shared memory.

**Errors** are a fixed list: `Denied`, `NotFound`, `Invalid`, `Busy`, `Conflict`, `TooLarge`, `Timeout`, `Revoked`, `Closed`, `Internal`. They contain no free text about other apps or hidden data. A detailed reason goes to the log of the service.

**A call does not have to wait.** `start_unary` sends it and returns a pending call. Its owner can wait for the reply later, for a limited time or not at all. A channel that closes wakes its owner in the same way as a new event, so an app notices the end of a service without asking.

## 3. Interface definitions

### 3.1 The language

Interfaces are written in a small text format, which the examples in all documents already use:

```text
interface Database @3 {                              // 3 = newest version
  Query(query_id: u32, params: [Value]) -> stream Batch
  Submit(change: ChangeBatch) -> Committed(version: u64) | Conflict([Row]) | Rejected(Reason)
  Preview(change: ChangeBatch) -> [Row] | Rejected(Reason)      // runs it, then rolls back
  PutObject(buffer: BufferId) -> hash: bytes32       @since 2
}
```

| Type | On the wire |
| --- | --- |
| `bool`, `u8` to `u64`, `i32`, `i64`, `f32`, `f64`, `bytes32` | Fixed size, little-endian |
| `secret32` | As `bytes32`, but it is never printed, for example in an error |
| `text`, `bytes` | Length as `u32`, then content. Text is checked for UTF-8 |
| `[T]` | Number as `u32`, then the elements |
| `T?` | One byte, then the value |
| Record | Length as `u32`, then the fields in order |
| `A \| B` | Number of the case as `u16`, then a record |
| `handle<kind>` | `u8` position (`0..k-1`, strictly ascending and single-use) in the list of handles that came with the message; `kind` is `region`, `buffer`, `staging`, `channel`, or `file` |

A generator writes the Rust code for both sides. The broker compares interfaces between two apps by the hash of their definition.

### 3.2 Our own format

| Option | Verdict |
| --- | --- |
| Protocol Buffers | Would work inside our own frame, which carries handles and streams. It has proven rules for versions and mature decoders. Against it: unknown fields are usually ignored and missing ones become 0, so services would need extra checks |
| FlatBuffers, Cap'n Proto | Their advantage, reading without copying, does not apply to messages we copy on purpose. Cap'n Proto's references to objects would be a second permission system |
| Rust types with `serde` and `postcard` | Little work. But the format gives no rules for old and new versions together, and other languages could not follow |
| Mojo | Only inside Chromium ([5.3](frt_design_v1.md#53-the-transport)) |
| **Own format** | **Decided.** One set of rules for contents, handles and streams. The wire encoder/decoder (`wire.rs`, ~588 lines) and generator (`frt-ipc-gen`, ~4,622 lines including parser, strict `@since`/cycle/default checker, canonical BLAKE3 hasher, and Rust emitter) are self-contained and tested exhaustively |

### 3.3 Versions

Apps and runtime are updated at different times, so both sides must cope with older partners:

1. Methods, fields and cases are only added, at the end. Numbers are never reused.
2. At the start, both sides exchange the highest version they know. The lower one applies to the whole channel, and both send only what it contains.
3. **An unknown field, method or case is an error,** since rule 2 rules it out. It is never skipped silently. Otherwise a newer app could send a restriction, and an older service would ignore it.
4. **A missing field is an error too,** unless the definition marks it as optional or it is newer than the version of the channel. For the second case, every new field states what its absence means.
5. If an app wants to use something that the channel's version lacks, the library returns `NotSupported` and sends nothing. The app then decides what to do instead.

## 4. Checking messages

The receiver treats every message as hostile. The generated code does the following before any other code sees it:

1. Copy the message out of the socket. From here on, nobody else can change it.
2. Check version, kind, method and total length. Refuse everything that the version of the channel does not contain.
3. Check every length against the bytes that are left. Never reserve memory for a number that the message only claims.
4. Check text, cases and nesting. The depth is limited to 8.
5. Compare the number and kind of handles with the definition, and close all others.

The code of the service then checks the *meaning*: whether the query exists, or whether a row may be changed.

**Handles from services** are also checked by apps using only `fstat` and `fcntl(F_GET_SEALS)` (never `getsockopt`, which is outside the app sandbox allowlist): file type, bounded size, and required seals (`F_SEAL_FUTURE_WRITE` enforces read-only mapping in the kernel without checking `O_RDONLY`).

If a message is malformed, the channel is closed at once. A correct app never sends one, because it uses the same generated code.

## 5. Flow control

**A service never waits for an app.** The app could be frozen, slow or hostile.

| Direction | Rule |
| --- | --- |
| App calls a service | At most 32 open calls per channel. The next one gets `Busy` |
| Service replies | The number of open calls limits what can pile up. Above 1 MiB of unread replies or 64 queued handles, the channel is closed and all queued handles are dropped |
| Service sends events | Only events that need no queue. `Changed` is sent once and repeated only after the app has reacted |
| Streams | The receiver grants **credit** in bytes. Without credit, the sender pauses the query. The receiver counts too, and closes the channel if more comes than it has allowed |
| App to app | The socket buffer of 256 KiB is the limit for new calls and events. If it is full, the sender gets `Busy`. Whatever belongs to an open call, such as `Cancel`, credit and replies, waits for its turn with the limits of a service. An app that leaves 1 MiB of events or 64 handles unread closes the channel, because the other app could be hostile |

- **Every call has a time limit,** set by the service. `Cancel` ends a call early. The service still sends a last reply, so that both sides agree on which calls are open.
- **A broken channel is final.** The app asks the broker for a new one. Calls without an answer have an unknown result, so changes carry a number and can be [repeated safely](frt_store.md#6-writing).

**Threads.** A service has one thread that waits for all its channels with `epoll` and passes checked messages on. An app has one thread for its channels, which wakes the UI thread. With nothing to do, all of them sleep.

## 6. Regions: from the store to the app

### 6.1 Layout

A **region** is a piece of memory (`memfd`) that the store can write and the app can only read, normally 4 MiB. The store fills it with **batches** from front to back:

```text
Region 1                                              Region 2
[ batch 40 | batch 41 | batch 42 | free ......... ]   [ batch 43 (large snapshot) ]
```

- **Sealed before it is handed over:** the size is fixed, and nobody can create a new writable mapping (`F_SEAL_FUTURE_WRITE`). The app can therefore never write, and never crash because the memory became smaller.
- **One region belongs to one app and one set of rights.** After a change of rights, new regions are used, unless the app [was given too much already](#64-limits). Memory never moves from one app to another.
- **A finished batch never changes.**
- **It contains only the values of its rows.** Memory that fdb returns to the store can also hold rows that a filter has removed, or a value behind a `NULL`. An app would see it in the region. What fdb returns to a session with an app is already a copy without them, also the changes of a view if the store follows it [as that app](frt_store.md#3-sessions-and-rights). Everything that the store reads without a user must be copied with `ExecBatch::detached` first, unless it builds the batch row by row.
- **A snapshot larger than 1 MiB gets regions of its own,** so its memory can be returned completely. It is written there while it is read. Smaller ones and changes share regions.
- **Each buffer in a batch starts at a multiple of 64 bytes,** as Arrow recommends.

### 6.2 Giving memory back

Each batch has a number. With every `Take`, the app sends the numbers of the batches it no longer uses:

```text
Take(released: [BatchId]) -> Bundle
```

One-off queries have regions of their own, and `Release` gives them back.

When all batches of a region are released, the store writes to it again from the front.

**Why not just the oldest version?** A list of 10,000 rows may live for hours in the first snapshot, while thousands of small changes follow. If the app could only say "I still need version 100", all later changes would stay in memory too.

**Small changes are copied by the app.** Copying 64 KiB takes about 6 µs. So the [app library](frt_app.md#4-livetable) copies batches below that size at once and releases them. Only large ones are read in place. This keeps long-lived rows from blocking nearly empty regions.

A wrong report harms only the app itself: it would see its own data being overwritten. It does not get more memory that way either, see [limits](#64-limits). Numbers that it does not have are ignored. So each batch has a number of its own, also if two equal queries share the rows.

**The app learns of a region before the first batch in it** (`Region`), and when the store no longer uses it (`RegionGone`). Both come on the same channel as the bundles, so they are never too late.

### 6.3 Cost of first use

The kernel provides the pages of new memory only on first access. That is more expensive than copying:

| 4 MiB | Time |
| --- | --- |
| Store writes, first time | 1.45 ms |
| Store writes again into the same memory | 0.19 ms |
| App reads, first time | 0.27 ms |
| App reads again | 0.10 ms |
| App maps all pages in advance (`MAP_POPULATE`) | 0.10 ms |

So regions are **reused, not recreated**. `ensure_reserve` prepares one off the critical path. The store does not use it yet, because it would cost 4 MiB for each app. [Phase F](../plans/store_s2_plan.md#10-f--measure-and-decide) decides that. Mapping with `MAP_POPULATE` is fast when the store has already prefaulted the region; on an un-prefaulted 4 MiB region whose first batch is small (64 KiB), `MAP_POPULATE` faults all 4 MiB up front (2.5–3.8 ms vs 0.16–0.25 ms lazy), so lazy mapping is preferred unless the region is already prefaulted.

### 6.4 Limits

An app may keep 64 MiB of regions per database for its live queries. This is a starting value. Changes can use 48 MiB of them. The rest stays free for a snapshot, which has at most 16 MiB.

If there is no room for a change, the query of which the app holds most gets a new snapshot instead. It replaces all changes before, so it needs less, and the app can return the old batches with the next `Take`. If a snapshot does not fit either, that query ends with `TooLarge`. **The store never waits for memory that an app does not return.**

**A released region can still be in the app.** The kernel keeps its memory as long as the app has a handle or a mapping, and the store cannot see whether it does. So the store counts the regions that it gives up, for each run of an app. Above 128 MiB it gives up no more, and writes the next batches into regions that the app already knows, also after a change of rights. That reveals nothing: only this app knows the region, and it was allowed to see everything in it. If closed channels exceed the limit as well, this run gets no new regions. A new run starts from zero, because the memory is free once all processes of the old one have ended.

One-off queries have 16 MiB of their own for each channel, and an app can have 4 channels to a database. There, [the query waits](frt_store.md#53-channels-and-one-off-queries), because nobody else does.

## 7. Buffers: from the app to a service or another app

Here the writer is the one who is not trusted, so the direction is reversed:

```mermaid
sequenceDiagram
    participant A as App
    participant S as Service
    A->>S: NewBuffer(size)
    S-->>A: BufferId and handle, writable
    A->>A: Fill, then unmap
    A->>S: Use(BufferId)
    S->>S: Seal against all writes. Fails while anybody has it mapped for writing
    S->>S: Check and use in place
```

After sealing, the kernel guarantees that nobody can change the content. This is the only situation in which a service reads data of an app without copying it first. The service must not map the buffer even `PROT_READ, MAP_SHARED` before `F_SEAL_WRITE`, because the kernel sets `VM_MAYWRITE` on `O_RDWR` `memfd` mappings and returns `EBUSY` (the same rule rejects a hostile app that keeps any `MAP_SHARED` mapping — writable or read-only — during `Use`).

- **Between two apps,** the broker is the service. It seals the buffer and gives the receiver a read-only handle.
- **Pictures** for the UI service are the exception. Only their size is sealed, since the desktop refuses anything else and the app draws into them again. The UI service does not look at their content, so nothing can go wrong there ([5.1](frt_ui.md#51-what-an-app-hands-over)).
- **Commands for the GPU** are copied before they are checked ([6.3](frt_ui.md#63-the-gpu-process)).

- **Staging areas** ([runtime design](frt_design_v1.md#10-writes-from-the-ui)) stay writable, because the app keeps editing them. At a commit, the store copies the requested slice into an owned buffer via word-wise relaxed atomic loads (`AtomicU64` + leading/trailing `AtomicU8`), never forming a `&[u8]` slice over memory the app can still mutate, and checks only the copy. Small areas are sent inside the message instead.

Buffers count toward the memory limit of the app.

## 8. What it costs

| | Time here |
| --- | --- |
| Round trip, processes in use | 8 µs |
| Round trip after a pause, as in a UI | 25 to 35 µs, p99 below 0.2 ms |
| Copying a result of 64 KiB into a region | 6 µs |
| Copying a result of 1 MiB | About 0.1 ms, or 0.35 ms into new memory |

A frame at 120 Hz lasts 8.3 ms. Messages are therefore not the bottleneck, and I would not make them faster at the cost of safety. In particular, no waiting in a loop on shared memory, which would save some microseconds and cost energy all the time.

## 9. Testing

- **Random input** for the decoder of every interface, continuously. It must never crash, reserve too much memory or accept something that the encoder would not write.
- **Old with new:** each released version is tested against the current one, in both directions. A field from a newer version must always be refused.
- **A hostile partner** for every service: sends nonsense, sends too much, never reads, never returns memory, changes a buffer during the check, closes the channel at every possible point.
- **Leaks:** after 100,000 connections, a service has as many open handles as before.

**Done when** the four points above run automatically for all interfaces. This is part of step 1 of the [runtime design](frt_design_v1.md#13-order-of-work).

## 10. Decided

- Messages use our own format, not Protocol Buffers or another existing one.

## Appendix A: measurements and tests

Made on 2026-12-23 on an i7-1165G7, kernel 7.0. The computer is a virtual machine.

**Shared memory.** Median of 41 rounds, each with a new region sealed like in section 6.1. Reading touches every 64th byte:

| Size | First write | Second write | First read by a second mapping | Second read | Mapping with all pages |
| --- | --- | --- | --- | --- | --- |
| 1 MiB | 0.35 ms | 0.04 ms | 0.05 ms | 0.01 ms | 0.02 ms |
| 4 MiB | 1.45 ms | 0.19 ms | 0.27 ms | 0.10 ms | 0.10 ms |
| 16 MiB | 6.95 ms | 0.98 ms | 1.59 ms | 1.01 ms | 0.36 ms |

Both mappings were in one process. A compiler ran in the background, so the values are rather too high.

**Seals.** `F_SEAL_WRITE` on a buffer that is still mapped for writing: refused with "Device or resource busy". After unmapping: accepted.

**Round trips** and the tests with handles: from the [runtime design](frt_design_v1.md#appendix-a-measurements-and-tests).

**Not tested:** the format itself, regions with many batches, and flow control.
