# Implementation plan: IPC and shared memory

- **Specification:** [IPC and shared memory](../specs/frt_ipc.md), all sections, and [runtime design](../specs/frt_design_v1.md), sections 5 and 6. Part of step 1 of the [order of work](../specs/frt_design_v1.md#13-order-of-work)
- **System:** Linux only. The checks in [section 2](#2-what-was-checked-beforehand) were made on this computer (Ubuntu 26.04, kernel `7.0.0-56`, Rust `1.100.1`, `arrow-*` `60.2.0` from `Cargo.lock`)
- **Results:** record them in `ipc_results.md` in this directory
- **Decided:** D1 to D6 ([section 4](#4-decisions)), accepted on 2026-12-25
- **Waiting on you:** nothing

## 1. Goal

Two libraries, `frt-ipc` and `frt-ipc-gen`, that let processes exchange typed, versioned messages over Unix sockets and large data over sealed shared memory, without a service ever blocking on an app or trusting bytes an app can still change.

**Done when**

- all four test areas of [section 9 of the spec](../specs/frt_ipc.md#9-testing) run automatically for every generated interface: random decoder input, old-with-new versions, hostile peers, and 100,000 connections without a leaked handle,
- an app-side client works inside the 54-call allowlist of the [sandbox](../specs/frt_sandbox.md#5-system-calls-for-apps) (no `sendmsg`, no `setsockopt`, no `getsockopt`, no `memfd_create`),
- an idle service and app with open channels use no processor time and do not wake up,
- round trips, shared-memory regions and 20 concurrent apps are measured across real processes, and every planted mistake of [phase F](#10-f--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| `SOCK_SEQPACKET` framing, `epoll` loops, handshake, versions | Spawning processes, sandboxes, `systemd` units | Broker B1 |
| Interface language, canonical hash, Rust code generator | Package manifests, signatures, grant storage | Broker B2 |
| Flow control: 32 calls, 1 MiB reply limit, credits, cancels, deadlines | Database sessions, live query views, `Take` logic | Store S2 |
| Read-only `memfd` regions, reuse, 64 MiB limit, Arrow zero-copy | `LiveTable` indexes and in-app DBSP | App library A1 |
| Sealed app-to-service / app-to-app buffers and staging-area copies | Unsealed pixel buffers for the UI service, GPU command ring | UI U2, U4 |
| Test interfaces mirroring `Database`, `LiveGroup`, `Broker`, `Connector` | Wiring `frt-store` and `frt-sync` to channels | Broker B1, Store S2, Sync Y3 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Wire encoding, 16-byte framing, `SOCK_SEQPACKET` transport | |
| **B** | Interface definition language, code generator, versioning | A |
| **C** | Handshake, call/stream state machine, flow control, `epoll` loops | A |
| **D** | Shared-memory regions (store to app) and Arrow zero-copy | A |
| **E** | Sealed buffers (app to service / app to app) and staging areas | A, C |
| **F** | Hostile peers, random runs, 100,000-connection leaks, planted mistakes | B to E |
| **G** | Measurements across two processes and decision | F |

B, C and D are independent of each other once A is done.

## 2. What was checked beforehand

I ran two small C probes against this kernel (`7.0.0-56`), checked `Cargo.lock`, and checked every system call against the [sandbox allowlist](../specs/frt_sandbox.md#5-system-calls-for-apps).

| Fact | Consequence |
| --- | --- |
| **`sendmsg`, `setsockopt` and `getsockopt` are not in the app sandbox allowlist** ([sandbox](../specs/frt_sandbox.md#5-system-calls-for-apps)); `sendto`, `recvmsg`, `fcntl`, `fstat`, `mmap`, `epoll_*` and `eventfd2` are | App-side sending must always use `sendto` (never `sendmsg`). Socket options (`SO_SNDBUF`, `SO_PASSRIGHTS`) must be set by the creator (broker or service) before handing the endpoint to the app. App-side validation of a `handle<channel>` checks `S_ISSOCK` via `fstat`, without `getsockopt` |
| **`SO_PASSRIGHTS = 0` on one end stops the other end from sending handles** (`sendmsg` with `SCM_RIGHTS` returns `EPERM`), while plain `sendto` and handles in the reverse direction still work | Setting `SO_PASSRIGHTS = 0` on the service's socket end — and on both ends of an app-to-app channel — blocks handle smuggling in the kernel even without a sandbox |
| **`setsockopt(SO_SNDBUF, 128 KiB)` gives a 256 KiB kernel buffer** (Linux doubles the requested value to 262,144 bytes), which holds exactly 4 messages of 64 KiB before `EAGAIN`. Default `SO_SNDBUF` is 212,992 bytes and already accepts a 64 KiB + 16 B packet | For app-to-app channels, request `128 KiB` so the effective limit matches the spec's 256 KiB |
| **On `MSG_CTRUNC`, Linux still installs the handles that did fit** into the receiver's `cmsg` buffer (sending 4 handles into a 1-handle buffer installed 2) | The receiver must always iterate `SCM_RIGHTS` and close every received handle on `MSG_CTRUNC`, `MSG_TRUNC` or any parse error, or handles leak |
| **A 0-byte `SOCK_SEQPACKET` send makes `recvmsg` return `0`, the same as EOF** | Senders never emit 0-byte frames. Receivers treat `0` as closed (a hostile 0-byte packet is malformed anyway, so closing the channel is the right response) |
| **When a peer sends a final message and closes at once, `epoll_wait` reports `EPOLLIN \| EPOLLHUP \| EPOLLRDHUP` together** | Event loops must drain `EPOLLIN` until `EAGAIN` or `0` before treating `EPOLLHUP`/`EPOLLRDHUP` as closed, or the peer's last reply is lost |
| **Linux caps `SCM_RIGHTS` at 253 handles per message** (`253` succeeded, `254` returned `EINVAL`) | Cap `MAX_HANDLES_PER_MESSAGE` at 16, well below 253 and the `u8` header field |
| **A `memfd` received directly over `SCM_RIGHTS` still has `O_RDWR` in `F_GETFL`**, because `memfd_create` creates `O_RDWR` and sandboxed stores lack `/proc/self/fd` to reopen `O_RDONLY`. With `F_SEAL_FUTURE_WRITE \| F_SEAL_SHRINK \| F_SEAL_GROW \| F_SEAL_SEAL`, app attempts at `pwrite`, `ftruncate`, `fallocate(PUNCH_HOLE)`, `mmap(PROT_WRITE)` and `mprotect(PROT_WRITE)` all failed (`EPERM`/`EACCES`), while the store's prior writable mapping kept working | Apps check the four seals rather than `O_RDONLY` ([D4](#4-decisions)) |
| **`F_SEAL_WRITE` fails with `EBUSY` if any process holds a `MAP_SHARED` mapping of the `O_RDWR` `memfd`, even `PROT_READ`** (because Linux sets `VM_MAYWRITE`). Holding the FD open or a `MAP_PRIVATE` mapping does not block it, and once sealed, `pwrite`, `fallocate(PUNCH_HOLE)` and `mmap(PROT_WRITE)` all fail (`EPERM`) | For app-to-service buffers, the service must **not** map the buffer before `F_SEAL_WRITE` succeeds, and the app must unmap every `MAP_SHARED` mapping before calling `Use` |
| **`MFD_NOEXEC_SEAL` is supported (adds `F_SEAL_EXEC`),** though `mmap(PROT_EXEC)` still succeeded without `PR_SET_MDWE` | Pass `MFD_NOEXEC_SEAL` as hygiene, and rely on `PR_SET_MDWE` in the sandbox to forbid executable mappings |
| **A writable staging area can be mutated concurrently by a hostile app.** Creating a Rust `&[u8]` over memory another process can still write is undefined behaviour | Copy staging areas out with relaxed atomic loads (`AtomicU8` / `AtomicU64`) into an owned `Vec<u8>` before parsing |
| **`libc`, `blake3` and `arrow-{array,buffer,data,schema}` `60.2.0` are already in `Cargo.lock`** | Zero new external crates are needed |

**Not checked:** `arrow_buffer::Buffer::from_custom_allocation` and `ArrayData::try_new` on every Arrow type that `fdb` produces (checked in phase D), and multi-process latency with 20 channels (measured in phase G).

## 3. Structure

```text
frt/crates/
  frt-ipc/                     runtime library (no dependency on fdb)
    src/lib.rs                 public interface and Error enum
    src/wire.rs                canonical Encoder / Decoder, depth limit, handle table
    src/frame.rs               16-byte header, flags, Hello, 64 KiB limit
    src/handle.rs              OwnedFd wrappers by kind, fstat and seal checks
    src/socket.rs              SOCK_SEQPACKET pair creation, sendto / sendmsg / recvmsg
    src/channel.rs             handshake, call table, stream credits, cancels, coalesced events
    src/loop.rs                single-thread epoll driver (service multi-channel, app client)
    src/region.rs              memfd RegionPool (store -> app) and MappedRegion (app)
    src/arrow.rs               BatchDesc / ColumnDesc / BufferRef zero-copy (feature = "arrow")
    src/buffer.rs              sealed memfd BufferPool (app -> service / app -> app)
    src/staging.rs             writable staging area + atomic snapshot copy
    tests/hostile.rs           real two-process hostile peer tests
    tests/sandbox_syscalls.rs  app client running under the 54-call seccomp allowlist
    tests/leaks.rs             100,000-connection FD-leak and memory check
    tests/idle.rs              0 wakeups and 0 CPU time while idle
  frt-ipc-gen/                 interface parser, canonical hasher, Rust code generator
    src/lib.rs                 parse, validate, hash, generate (usable from build.rs and broker)
    src/ast.rs                 interface, record, union, method, event, type AST
    src/parse.rs               recursive-descent parser for the text language
    src/check.rs               versioning rules, defaults, cycles, type checks
    src/hash.rs                BLAKE3 hash of the canonical interface definition
    src/emit.rs                Rust code emitter (types, codecs, client, server trait)
  frt-sim/
    src/ipc.rs                 random decoder fuzzing and protocol runs (`--test ipc-*`)
    examples/ipc_times.rs      two-process latency, region, buffer and 20-app benchmarks
```

**Frame layout** (16 bytes, little-endian, at most 65,536 bytes including payload):

```text
byte 0     version   u8     always 1 (wire framing version)
byte 1     kind      u8     0=Hello | 1=Call | 2=Reply | 3=Event | 4=Cancel | 5=Credit
byte 2..4  method    u16    method or event ID (0 for Hello / Cancel / Credit)
byte 4..8  call      u32    0 for Hello / Event; strictly increasing 1..=u32::MAX otherwise
byte 8     handles   u8     exact count of attached SCM_RIGHTS FDs (0..=16)
byte 9     flags     u8     bit 0=END, bit 1=ERROR, bit 2=CANCELLED (Reply only; rest 0)
byte 10..12 reserved u16    always 0
byte 12..16 credit   u32    initial stream credit on Call, delta (>0) on Credit, 0 otherwise
```

## 4. Decisions

D1 to D6 were accepted on 2026-12-25.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **64 KiB includes the 16-byte header** (`MAX_MESSAGE_BYTES = 65_536`), and `MAX_HANDLES_PER_MESSAGE = 16` | One fixed 64 KiB receive buffer with no extra slack, and well below Linux's 253 `SCM_MAX_FD` cap | Larger buffers or arbitrary FD counts per packet |
| **D2** | **`Hello` (kind 0) negotiates the interface version (`u16`); header `version` (`u8`) is framing version `1`** | Separates wire framing from interface evolution, allows >255 interface versions, and both sides send `Hello` immediately (no extra round trip) | Cram interface version into header `u8` and still need a handshake message to advertise it |
| **D3** | **Client `call` IDs increase strictly (`1..=u32::MAX`), and cancelled calls end with `FLAG_CANCELLED`** | Strictly increasing IDs tell benign in-flight `Cancel`/`Credit` (after a call just finished) apart from forged IDs in O(1) without a history table. `FLAG_CANCELLED` avoids overloading `Closed` or `Timeout` or adding an 11th wire error | Rejecting late `Cancel`/`Credit` would disconnect honest apps on normal races; keeping a history set adds unbounded state |
| **D4** | **Apps verify `handle<region>` by its four seals (`SHRINK \| GROW \| FUTURE_WRITE \| SEAL`), not `O_RDONLY`** | `memfd_create` returns `O_RDWR`, and sandboxed stores have no `/proc/self/fd` to reopen `O_RDONLY`. Kernel 7.0 enforces read-only completely via `F_SEAL_FUTURE_WRITE` ([section 2](#2-what-was-checked-beforehand)) | Would require mounting `/proc` inside every store sandbox just to reopen `memfd`s |
| **D5** | **Two crates (`frt-ipc`, `frt-ipc-gen`), with Arrow behind an optional `arrow` feature** | Keeps `frt-ipc` free of `fdb` and Arrow for the broker, UI service, sync service and connectors ([broker](../specs/frt_broker.md#2-what-it-does-and-does-not-do)), and lets the broker reuse `frt-ipc-gen` to parse and hash package interfaces | Pulling Arrow into the broker and sync service |
| **D6** | **Keep `frt-sync`'s existing `change.rs` and `message.rs` untouched in this step** | `frt-ipc` follows the exact same wire encoding rules, without churning the already-verified Y1 code | Rewriting tested sync code before it is needed |

## 5. A — Wire format, framing and `SOCK_SEQPACKET` transport

1. Create `crates/frt-ipc` and add it to the workspace. Dependencies: `libc`, `blake3`, and optional `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema` under `feature = "arrow"`.
2. Write `wire.rs` following [section 3.1 of the spec](../specs/frt_ipc.md#31-the-language) and the same canonical rules as `frt-sync/src/change.rs`:
   - Fixed-size little-endian primitives: `bool` (`0` or `1` only), `u8`, `u16`, `u32`, `u64`, `i32`, `i64`, `f32`, `f64`, fixed `bytes<N>` (such as `bytes32`).
   - Length-prefixed `text` (validated UTF-8), `bytes`, `[T]`, `T?` (1-byte tag `0`/`1`), `record` (`u32` byte length + fields, zero bytes left over), `A | B` union (`u16` case + `record`), and `handle<kind>` (`u8` handle index).
   - Never allocate from an untrusted length: every list checks `count <= remaining / min_encoded_size` before `Vec::with_capacity`.
   - Track nesting depth in `Decoder` (incremented on entering `record`, `[T]`, `T?` or union) and fail with `Malformed::TooDeep` above **8**.
   - Track handle consumption in `Decoder`: each received handle must be claimed **exactly once** and match its declared kind; unconsumed or duplicate handle indices fail decode.
3. Write `frame.rs`:
   - Exact 16-byte header encode/decode checking `version == 1`, valid `kind`, `reserved == 0`, valid `flags` for `kind` (`END`, `ERROR`, `CANCELLED` only on `Reply`; `ERROR` and `CANCELLED` require `END` and are mutually exclusive), `call == 0` for `Hello`/`Event` and `> 0` otherwise, `credit == 0` except on `Call` and `Credit` (where `credit > 0`), `handles <= 16` and `handles == 0` on `Hello`/`Cancel`/`Credit`/`ERROR`/`CANCELLED`.
   - Fixed 10-variant `Error` enum matching [section 2](../specs/frt_ipc.md#2-channels) and `frt-store/src/answer.rs`, plus local-only `CallError::NotSupported`.
4. Write `handle.rs`: typed wrappers (`RegionFd`, `BufferFd`, `StagingFd`, `ChannelFd`, `FileFd`) over `OwnedFd` with validation (`fstat` type & size, `F_GET_SEALS`). Never call `getsockopt` on the app side.
5. Write `socket.rs`:
   - `ChannelPair::service_to_app()`, `app_to_app()` and `service_to_service()`, creating `SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK` pairs and configuring `SO_PASSRIGHTS = 0` and `SO_SNDBUF = 128 KiB` (app-to-app) before handing endpoints out.
   - `send_frame`: uses `sendto(..., MSG_NOSIGNAL, NULL, 0)` whenever `handles.is_empty()` (mandatory for apps), and `sendmsg(..., MSG_NOSIGNAL)` with `SCM_RIGHTS` only when handles are attached (services only). Refuses empty (0-byte) or >64 KiB frames.
   - `recv_frame`: uses `recvmsg` with `MSG_CMSG_CLOEXEC` into a fixed 64 KiB buffer + `CMSG_SPACE(16 * sizeof(int))`. Always extracts every received FD into `Vec<OwnedFd>` *before* checking `MSG_TRUNC`, `MSG_CTRUNC`, `n == 0` or header validity, so error paths drop and close all FDs automatically.

**Exit check.** Every wire type round-trips cleanly. Random and single-byte-mutated inputs never panic, never allocate more than 6× the input length (checked with a counting allocator), and every accepted input re-encodes to the same bytes. Depth 8 succeeds and depth 9 fails. `SO_PASSRIGHTS = 0` blocks app-to-service FD passing (`EPERM`) while service-to-app FD passing succeeds. `MSG_CTRUNC`, `MSG_TRUNC`, 0-byte sends and bad headers leak zero FDs.

## 6. B — Interface definition language, code generator and versioning

1. Create `crates/frt-ipc-gen` (usable from `build.rs` and later directly by the broker). Keep parser, validator, hasher and emitter small and free of proc-macro complexity (~1,000–1,500 lines).
2. Define and parse the text language of [section 3.1](../specs/frt_ipc.md#31-the-language), covering every interface shape across the specs (`Database`, `LiveGroup`/`Viewer`, `Broker`/`Lifecycle`, `Connector`):
   - Top-level `record`, `union`, and `interface Name @version { ... }`.
   - Methods `Name(args) -> ReturnType [@since N]` and `Name(args) -> stream ItemType [@since N]`, plus inline sum return types `A(...) | B(...)`.
   - Server-to-client events `event Name(args) [@coalesce] [@since N]`.
   - Field defaults for evolved fields: `field: Type = default @since N` (and `T? @since N` defaults to `None`).
   - Comments (`// ...`).
3. Validate every rule of [section 3.3](../specs/frt_ipc.md#33-versions) before generating code:
   - Versions start at 1; `@since` is monotonic within every interface, record and union, and never exceeds the interface version.
   - Every field with `@since > 1` is either `T?` or has an explicit default of matching type.
   - Method, event, record, field and union case names are unique; handle types use only valid kinds; cycles are permitted only through optional, list or union indirection (bounded at runtime by depth 8).
4. Write `hash.rs`: BLAKE3 over a canonical serialization of the validated AST (ignoring comments and whitespace, preserving names, types, handle kinds, order, defaults and `@since`), for broker interface matching.
5. Write `emit.rs`: generates readable Rust modules (no warnings under `clippy`):
   - Data structs/enums with canonical `encode_for(ver, ...)` and `decode_for(ver, ...)` methods.
   - Client proxy struct: returns `Err(CallError::NotSupported)` before touching the socket if the caller invokes a method, sends a union case, or sets a non-default/present field whose `@since > negotiated_version`.
   - Server trait + dispatcher: decodes incoming `Call`s against `negotiated_version`, rejecting unknown methods, unknown cases, `@since > negotiated_version` fields and trailing bytes with `Malformed` (closing the channel).
6. Write test interface fixtures: mirrors of `Database`, `LiveGroup` and `Broker`, plus an evolving `SampleV1`, `SampleV2`, `SampleV3` suite (adding methods, events, optional fields, defaulted fields, union cases and handles).

**Exit check.** Generated code builds cleanly under `cargo clippy --all-targets`. `SampleV1` <-> `SampleV2` <-> `SampleV3` works in every pair and direction: negotiates the lower version, fills defaults for absent newer fields, refuses newer fields/cases/methods on the wire, and returns `NotSupported` locally without sending. The canonical hash ignores formatting/comments and changes on any structural edit. One million random and mutated inputs across all generated decoders pass canonicality and counting-allocator checks.

## 7. C — Protocol state machine, flow control and `epoll` loops

1. Write `channel.rs` (pure protocol state per connection, independent of `epoll` so unit tests can drive every race deterministically):
   - **Handshake:** both sides enqueue `Hello { interface_version }` immediately on open. Any non-`Hello` before peer `Hello`, any second `Hello`, or `interface_version == 0` closes the channel.
   - **Client calls:** strictly increasing `call` IDs (`1..=u32::MAX`); enforce `MAX_OPEN_CALLS = 32` locally too.
   - **Service calls:** track up to **32** active calls per channel; a 33rd valid `Call` gets an immediate `Reply(END | ERROR, Busy)` without inserting into the active map. Duplicate or non-increasing `call` ID closes the channel.
   - **Cancels and credits:** `Cancel` or `Credit` for `call == 0` or `call > highest_seen_call` closes the channel; for a finished call (`<= highest_seen_call` and not active), ignore cleanly. `Cancel` on an active call triggers its cancel flag; the service always sends a terminal `Reply` (`END | CANCELLED` unless a normal reply already won the race).
   - **Streams:** track `credit: i64` per active stream (starting from `Call.credit`); pause producing items while `credit <= 0`; one item may overshoot remaining credit and deducts from the next `Credit` frame.
   - **Coalesced events:** each `@coalesce` event has a single pending latch (`armed` / `sent`) so it is sent at most once until re-armed by the service (e.g. on `Take`), never queuing.
   - **Outbound queue (service -> app):** non-blocking sends; on `EAGAIN`, buffer frames + `OwnedFd`s up to **1 MiB** total bytes and **64** queued FDs. Exceeding either closes the channel at once and drops all queued FDs.
   - **App-to-app mode:** no user-space outbound queue; `EAGAIN` on the 256 KiB socket buffer returns `Error::Busy` directly to the caller.
   - **Deadlines:** each active server call carries an `Instant` deadline; expiration cancels it and replies `Reply(END | ERROR, Timeout)`.
2. Write `loop.rs`:
   - **Service thread:** one thread per service multiplexing all client channels via `epoll` (`EPOLLIN | EPOLLRDHUP`, adding `EPOLLOUT` only while outbound frames are queued) plus one `eventfd2` for local replies/events/shutdown. `epoll_wait` timeout is computed from the nearest call deadline, or `-1` when no call is active — zero wakeups while idle.
   - **Draining rule:** on every readable event, drain `recv_frame` until `EAGAIN` or `0` *before* acting on `EPOLLHUP`/`EPOLLRDHUP`, so final messages sent right before close are never dropped.
   - **App thread:** one thread per app handling its open channels with the same `epoll` + `eventfd2` pattern and calling a user-provided wake callback (for the UI thread).
   - **Broken channels:** on protocol error, peer close or reply-queue overflow, close the socket, cancel all active calls on that channel, wake waiters with `Error::Closed` and notify the service so it drops per-channel state.

**Exit check.** Tests cover every rule in [section 5 of the spec](../specs/frt_ipc.md#5-flow-control): 33rd call returns `Busy`, >1 MiB unread replies closes the channel without blocking the service, stream pauses at 0 credit and resumes on `Credit`, `Cancel` racing with normal completion leaves 0 open calls on both sides, expired deadline returns `Timeout`, coalesced event sends once until re-armed, app-to-app 256 KiB saturation returns `Busy`, and a message sent immediately before `close()` is still delivered. `tests/idle.rs` (same `/proc/self/task` check as `frt-store/tests/idle.rs`) measures **0 ns CPU and 0 wakeups** over 3 s (and 60 s under `--ignored`).

## 8. D — Shared-memory regions and Arrow zero-copy

1. Write `region.rs`:
   - **`RegionPool` (sender / store side):**
     - Creates `memfd` (`MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL`), `ftruncate`, maps `PROT_READ | PROT_WRITE, MAP_SHARED`, then seals `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_FUTURE_WRITE | F_SEAL_SEAL`.
     - Default region size **4 MiB**; a batch > 1 MiB gets a dedicated region rounded up to page size so releasing it returns all its memory immediately.
     - Bump-allocates slices aligned to **64 bytes** (zeroing inter-buffer padding), assigning monotonic `BatchId(u64)` values.
     - Keeps **one prepared region in reserve** and **reuses** a region from offset 0 once every `BatchId` in it has been released.
     - Enforces the **64 MiB** per-app cap across all active regions; returns `RegionFull` instead of waiting, so the store can emit `Reset`.
     - `retire_generation()` marks all existing regions non-reusable (for rights changes) so a new generation always starts in fresh memory; regions never cross apps.
   - **`RegionMap` (receiver / app side):**
     - On receiving `(region_id, RegionFd, size)`: validates `fstat` (`S_ISREG`, `st_size == size`, `0 < size <= 64 MiB`) and `F_GET_SEALS` (all four seals present), maps `PROT_READ, MAP_SHARED | MAP_POPULATE`, and stores `Arc<MappedRegion>`.
     - Hands out borrowed slices tied to `Arc<MappedRegion>` (so the mapping stays alive until dropped) and collects released `BatchId`s to report back.
2. Write `arrow.rs` behind `feature = "arrow"` (using `arrow-array`, `arrow-buffer`, `arrow-data`, `arrow-schema` `60.2.0`):
   - Define `BatchDesc`, `ColumnDesc`, `BufferRef` as in [section 5.2 of the runtime design](../specs/frt_design_v1.md#52-how-to-serialize-the-data).
   - **Packer:** writes an Arrow `RecordBatch` (and optional `&[i64]` Z-set weights) into a `RegionPool` with 64-byte alignment per buffer. Normalizes sliced arrays to offset 0 and compacts `Utf8View`/`BinaryView` variadic buffers to live non-null rows only, so neither filtered-out rows nor bytes behind `NULL` ever enter shared memory.
   - **Unpacker:** validates every `BufferRef` (`region_id` known, `offset % 64 == 0`, `offset + length <= region.len` without overflow), builds Arrow `Buffer`s with `Buffer::from_custom_allocation` backed by `Arc<MappedRegion>` (zero copy), and constructs arrays with `ArrayData::try_new` (checking lengths, offsets, UTF-8 and view bounds).

**Exit check.** Across two processes, Arrow batches covering every `fdb` type (bool, ints, uints, floats, timestamps, `Utf8`/`Utf8View`, `Binary`/`BinaryView`, lists, nulls, slices, empty batches, weights) reconstruct with zero copies (buffer pointers lie inside the mapped region). Hidden bytes in sliced arrays or behind `NULL`s never appear anywhere in the region. Hostile app attempts to `pwrite`, `ftruncate`, `fallocate(PUNCH_HOLE)`, `mmap(PROT_WRITE)` and `mprotect(PROT_WRITE)` on a region all fail. Releasing all batches reuses the same region without creating new FDs; holding batches past 64 MiB returns `RegionFull`; retiring a generation never reuses old regions.

## 9. E — Sealed buffers and staging areas

1. Write `buffer.rs` following [section 7 of the spec](../specs/frt_ipc.md#7-buffers-from-the-app-to-a-service-or-another-app):
   - **`BufferPool` (service / broker side):**
     - `allocate(size)` checks per-app count and byte limits, creates `memfd` (`MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL`), `ftruncate(size)`, seals `F_SEAL_SHRINK | F_SEAL_GROW` (not `F_SEAL_WRITE` yet), and **does not map it**. Returns `(BufferId, BufferFd)`.
     - `seal(id)` applies `F_SEAL_WRITE | F_SEAL_SEAL`. If `EBUSY` (app kept any `MAP_SHARED` mapping, even read-only), returns `Err(Error::Invalid)` and refuses to read it. Otherwise returns either a zero-copy read-only mapping (`PROT_READ, MAP_SHARED`) for the service, or the sealed `OwnedFd` for the broker to forward to another app.
     - On receiving a forwarded sealed buffer, an app validates `F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL` and `fstat` size before mapping `PROT_READ`.
     - Dropping a channel's `BufferPool` closes all pending buffers and reclaims its quota.
   - **App helper (`WritableBuffer`):** validates `F_SEAL_SHRINK | F_SEAL_GROW` and size, maps `PROT_READ | PROT_WRITE`, provides `&mut [u8]`, and unmaps explicitly (`finish()` / `Drop`) before sending `Use(BufferId)`.
2. Write `staging.rs`:
   - `StagingPool` (service side) creates a `memfd` sealed with `F_SEAL_SHRINK | F_SEAL_GROW` only, kept writable in the app across edits.
   - `snapshot_copy()` copies the requested slice into a fresh `Vec<u8>` using word-wise relaxed atomic loads (`AtomicU64` + trailing `AtomicU8`), never forming a `&[u8]` over memory the app can still mutate.

**Exit check.** Normal app fill -> unmap -> `Use` succeeds (even while the app keeps the FD open or holds a `MAP_PRIVATE` mapping) and exposes identical bytes zero-copy in the service. Keeping a `PROT_WRITE` or `PROT_READ` `MAP_SHARED` mapping makes `seal` fail with `Invalid`. After `seal`, hostile child attempts at `pwrite`, `fallocate(PUNCH_HOLE)` and `mmap(PROT_WRITE)` fail while the service's bytes stay unchanged. Broker-style forwarding to a third process passes all seal checks. Concurrent hostile writes to a staging area during `snapshot_copy()` never panic, never trigger undefined behaviour (checked with `miri` on the atomic copy helper), and always yield an immutable `Vec<u8>`.

## 10. F — Prove that it holds

1. **Random decoder fuzzing (`frt-sim --test ipc-decode`).** 1,000,000 random and single/multi-byte-mutated inputs across every generated test interface (including recursive `ColumnDesc` and `SampleV1`/`V2`/`V3`), with a counting allocator and strict canonicality check.
2. **Random protocol runs (`frt-sim --test ipc-runs`).** 10,000 seeded runs with honest and misbehaving clients against one service: concurrent calls, streams with random credit patterns, cancels racing with completions, coalesced events, region allocations/releases/resets/retirements, sealed buffers and sudden closes. Compare every step against a simple reference model; shorten any failure with `frt-sim`'s shrinker.
3. **Hostile peer processes (`tests/hostile.rs`).** Real child processes send bad headers, wrong versions, non-zero reserved/flag bits, 0-byte frames, >64 KiB frames, depth-9 payloads, `SCM_RIGHTS` FD floods, 100 calls without reading, 0-credit streams, unreleased regions past 64 MiB, mapped buffers during `Use`, concurrent staging mutations, and `SIGKILL` at random moments — while an honest child process on the same service keeps getting timely answers without errors.
4. **Sandbox allowlist test (`tests/sandbox_syscalls.rs`).** Spawns a child app client, installs a seccomp BPF allowlist containing only the 54 calls of [frt_sandbox.md#5](../specs/frt_sandbox.md#5-system-calls-for-apps) (forbidding `sendmsg`, `socket`, `setsockopt`, `getsockopt`, `memfd_create`), and exercises calls, streams, credits, cancels, region Arrow reads and sealed buffer writes over its inherited channel.
5. **100,000-connection leak test (`tests/leaks.rs`).** Opens, uses (including regions, buffers, malformed frames and `MSG_CTRUNC`), and closes 100,000 channels against one running service. Open handle count in `/proc/self/fd` must be identical before and after, and resident memory must not grow across the second half.
6. **Planted mistakes.** Build each into an isolated copy of the code with its own build directory (plus an unaltered control copy). Every one must fail the tests or random runs:

   | # | Mistake |
   | --- | --- |
   | 1 | Omit `SO_PASSRIGHTS = 0` on the service socket |
   | 2 | Return on `MSG_CTRUNC` without closing the handles that did arrive |
   | 3 | Ignore non-zero `reserved` or unknown `flags` bits in the header |
   | 4 | Call `Vec::with_capacity(claimed_count)` before checking remaining bytes |
   | 5 | Omit the nesting depth limit of 8 |
   | 6 | Accept a `@since 2` field or union case on a v1 negotiated channel |
   | 7 | Skip `end()` (allow trailing bytes inside a record) |
   | 8 | Allow an unreferenced or doubly-referenced handle index |
   | 9 | Allow a 33rd open call instead of returning `Busy` |
   | 10 | Let unread service replies exceed 1 MiB without closing the channel |
   | 11 | Act on `EPOLLHUP` before draining `EPOLLIN` (drop the peer's final message) |
   | 12 | Send a second coalesced `Changed` event before re-arming |
   | 13 | Reuse a shared-memory region while one batch in it is still unreleased |
   | 14 | Omit `F_SEAL_FUTURE_WRITE` on a region, or skip checking it in the app |
   | 15 | Map an app-to-service buffer `PROT_READ` before calling `F_SEAL_WRITE` |
   | 16 | Allow a staging copy to read without copying out (return a live slice mutated mid-check) |

**Exit check.** All 1,000,000 decoder runs, 10,000 protocol runs, hostile process tests, seccomp allowlist test, and 100,000-connection leak test pass. All 16 planted mistakes are found, and the unaltered control copy has zero findings.

## 11. G — Measure and decide

On an idle computer, across real processes (`cargo run --release -p frt-sim --example ipc_times`):

1. **Control round trip** (256 B message): back-to-back, after 2 ms idle, and after 16 ms idle (median and p99).
2. **Region write + zero-copy Arrow read** (`BatchDesc` with `Utf8View`, numbers, bools and weights): 64 KiB and 1 MiB, into a new region vs a reused region, and with vs without `MAP_POPULATE`.
3. **Sealed buffer round trip:** 64 KiB, 1 MiB and 4 MiB (allocate, fill, unmap, seal, read in place).
4. **20 concurrent apps** on one service `epoll` thread: 19 honest apps doing round trips while 1 hostile app floods calls, stalls reading and holds regions. Record median, p99 and longest latency of the 19 honest apps.
5. **Idle wakeups:** 60 s with 20 open idle channels — verify 0 wakeups and 0 processor time.
6. **Code size:** count lines of `frt-ipc` and `frt-ipc-gen`, and check against the spec's expectation (~1,500 lines for decoder and generator).
7. Write `ipc_results.md`, and correct [frt_ipc.md](../specs/frt_ipc.md) wherever the implementation differed.
8. **The design has to change before broker B1 or store S2** if:
   - an idle control round trip exceeds **0.5 ms p99** (or back-to-back exceeds 30 µs median),
   - packing and reading a 1 MiB batch in a reused region exceeds **0.5 ms**,
   - a hostile app can delay honest apps on the same service by more than **5 ms**,
   - idle channels cause any wakeups, or
   - any handle leaks over 100,000 connections.

## 12. Checks for every phase

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features
cargo test --locked --all-targets --all-features
cargo run --locked --release -p frt-sim -- --test ipc-decode --runs 100000  # from B
cargo run --locked --release -p frt-sim -- --test ipc-runs --runs 500       # from F
```

- Run `cargo test -p frt-ipc --no-default-features` as well, to make sure the broker/service build stays free of Arrow and `fdb`.
- Copies with planted mistakes get their own `CARGO_TARGET_DIR`.
- `tests/idle.rs` (60 s) and `tests/leaks.rs` (100,000 connections) run in phases C, F and G.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| App-side code accidentally calls `sendmsg`, `setsockopt` or `getsockopt` | F, `sandbox_syscalls.rs` | Keep all syscalls in `socket.rs` and `handle.rs`; test under the exact 54-call seccomp allowlist from phase F on |
| Handle leak on malformed packets, `MSG_CTRUNC` or channel close while replies are queued | F, `leaks.rs` (100,000 connections) | Wrap every FD in `OwnedFd` immediately after `recvmsg`, before any check |
| Hidden or behind-`NULL` bytes from `fdb` Arrow batches slip into shared-memory regions | D, region content scan | Compact `Utf8View`/`BinaryView` data buffers to live non-null rows, normalize slice offsets to 0, zero padding |
| Version negotiation or `@since` evolution silently ignores a restriction or breaks old-with-new | B and F, `SampleV1`/`V2`/`V3` matrix | Fail closed on any field/case/method above negotiated version; forbid trailing bytes; test every version pair in both directions |
| Service thread blocks on a slow or frozen app | C and G, hostile & 20-app tests | Strictly non-blocking sockets, bounded 1 MiB outbound queue, close channel on overflow; never wait for an app |
| Concurrent app writes to a staging area cause Rust UB during commit | E, hostile staging test | Never create `&[u8]` on unsealed memory; copy via relaxed atomics into an owned `Vec<u8>` first |
