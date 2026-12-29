# Results: mailbox server with relay, step O1

Belongs to the [plan](server_o1_plan.md). Each phase adds a section.

## A — Mailbox without a network

**Built** on 2026-12-29 with fdb `ef91c6e` (new crate `frt-box`, no dependency on `frt-sync`, `frt-store`, or `fdb`).

- **Protocol & wire checks (`message.rs`):** canonical little-endian encoder and strict decoder for `CreateAccount`, `Register`, `Hello`, `List`, `Put`, `Get`, `Done` and `News` over `ALPN frt/box/1`. Outer wire caps (`MAX_WIRE_REQUEST_BYTES`, `MAX_WIRE_RESPONSE_BYTES`), per-piece `MAX_MESSAGE_BYTES` (`4_524_288`), and `count <= remaining / min_elem_len` are checked before any allocation; zero recursion; every accepted message re-encodes identically.
- **Accounts & signed lists (`account.rs`):** strict Ed25519 verification (`verify_strict`, rejecting weak and non-canonical keys and malleable signatures) with `"frt v1 "` domain separation, per-server account key derivation (`AccountSecret::derive(owner_seed, server_key)`, per D5), `AccountLimits` (1 GB per space, 1,000 keys per space, per-device hourly piece and byte limits, plus tight open-registration defaults), and `RegistrationPolicy` (invite-only by default, configurable open registration with global cap and per-IP `/32` / `/64` hourly signup rate limit).
- **Pure shelf state machine (`shelf.rs`):** no clock, no disk I/O, no network. Input is a call and `now_ms`; output is the response, `Vec<DiskOp>` deltas for the three mailbox tables (`accounts`, `spaces`, `pieces`), `disconnected_keys` for relay eviction, and coalesced `News` recipients.
  - **Eviction & retention (D8):** pieces are deleted once all required recipients confirm `Done` or after 30 days. At the space or account byte quota, oldest `Numbered` pieces are evicted first (deterministic `(stored_at_ms, insert_seq)` order) while protecting `Latest` metadata and `ForDevice` key wraps. `Full` is returned atomically without evicting anything if protected streams alone would exceed the quota.
  - **Epoch replacement (`replaces`):** moves nothing, restricts predecessor tags to the intersection of old and new keys (across chained rotations `tag1 -> tag2 -> tag3`), cuts removed devices off immediately with `Unknown` on all tags, cleans up pieces that only waited on removed devices, and retires superseded tags once all survivors contact a successor tag or after 30 days.
  - **One authorization gate:** `Hello`, `List`, `Put`, `Get` and `Done` all share `Shelf::authorize`, returning `Unknown` identically for missing, foreign, retired, or unauthorized tags.

### Decided while building (A)

| Decision | Reason |
| --- | --- |
| **Pair `StreamId` with `StreamKind` in `StreamRef`** (`Numbered`, `Latest`, `ForDevice(ConnectionKey)`) | Prevents a hostile member from pre-creating an honest member's `StreamId` under a different keeping kind (e.g. `Latest` instead of `Numbered`), while still keeping author keys and roles out of `StreamId` (`StreamId::derive` uses BLAKE3) |
| **Per-sender latest in `Latest` streams** (up to 3 distinct senders, 1 piece each) | Prevents a hostile member from sending `number = u64::MAX - 1` to wipe out or permanently block an honest member's contacts, receipts, or name cards |
| **Per-variant `done_by` and identical-bytes deduplication** | Keeps up to 3 competing variants per `(stream, number)` (at most 1 per uploader) so a hostile member cannot occupy all slots or delete another device's variant; identical re-uploads from carriers deduplicate without doubling bytes |
| **Superseded tags are read-only** (`Put` returns `Refused` for survivors, `Unknown` for removed devices) | New edits belong on the new tag (section 7.5); superseded tags can only shrink until empty or expired |
| **Atomic quota check and `DiskOp` recovery (`Shelf::from_records`)** | Failed `Put`s never partially evict; replaying every emitted `DiskOp` into three tables reconstructs an identical shelf across restarts |

### Exit check (A)

| Check | Result |
| --- | --- |
| 100,000 random runs with up to 20 devices (`crates/frt-box/tests/random_shelf.rs`, release build) | Pass (15.3 s). Every step checked against a three-table `DiskOp` mirror and reconstructed with `Shelf::from_records`: no premature deletion, oldest-first `Numbered` eviction only, zero protected-stream evictions, exact byte counts, full isolation (`Unknown` for outsiders/removed devices, `ForDevice` invisible and non-deletable to other members) |
| 1,000,000 damaged, mutated, length-bombed and random messages (`crates/frt-box/tests/damaged_messages.rs`, release build, counting allocator) | Pass (0.12 s). Zero crashes, peak allocation always `<= 6 * input.len()`, oversized wire frames rejected with 0 bytes allocated, every accepted frame re-encodes identically |
| 1,000-device space list and 1 GB space quota eviction | Pass (`thousand_device_space_limit_and_full_done_lifecycle`, `one_gigabyte_space_quota_evicts_oldest_numbered_and_keeps_protected`) |
| `frt-sync` and `frt-store` do not depend on `frt-box` (`cargo tree`) | Confirmed: `frt-box` absent from both trees |
| `cargo update fdb`, `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings` | Clean (0 warnings; `fdb` unchanged at `ef91c6e`) |
| Workspace tests without a server | Pass: `frt-box`, `frt-app`, `frt-app-macros`, `frt-app-schema`, `frt-broker`, `frt-escape`, `frt-ipc`, `frt-ipc-gen`, `frt-launch`, `frt-package`, `frt-sandbox` in debug; `frt-sync` (121), `frt-store` (248), `frt-ui` (18 + sandbox), `frt-sim` (46) in release |
| `cargo run --locked --release -p frt-sim -- --test world --runs 2000` | Pass (79,407 steps in 85.9 s, without a server) |

## B — The server program

**Built** on 2026-12-29 with fdb `ef91c6e` and `iroh = "=1.7.0"` (`default-features = false, features = ["tls-ring"]`, `presets::Minimal` + `RelayMode::Disabled`, zero public iroh servers). New crate `frt-server`, plus `Profile::Server` in `frt-sandbox` and `frt-escape --server`. `frt-sync` and `frt-store` still have zero dependency on `frt-box`, `frt-server`, or `iroh`.

- **Mailbox storage & group commit (`disk.rs`, `engine.rs`):** three `fdb` tables (`box_accounts`, `box_spaces`, `box_pieces`) inside `<data_dir>/mailbox/` with `sync_on_commit = true` and `udf.enabled = false`. A dedicated single-writer thread drains concurrent queued requests with per-account round-robin interleaving, commits all `DiskOp`s in ONE durable `fdb` transaction, and sends `Ok`, coalesced `News`, and key-eviction disconnects ONLY AFTER `txn.commit()` succeeds. On commit error, reloads `Shelf` from `fdb` so memory never diverges from disk.
- **Separate connection/IP log & daily counters (`connlog.rs`):** stored in `<data_dir>/connlog/` completely isolated from `<data_dir>/mailbox/`. Writes timestamped daily segments (`conn-*.log`) and 30-day per-account daily counters (`daily-*.log`), pruning expired segments and boundary entries automatically on startup, on a background maintenance interval, and on shutdown (30 days default, configurable, D9).
- **First start & setup code (`setup.rs`, `config.rs`, `main.rs`):** generates `<data_dir>/server.key` atomically (`0600`), creates the first admin account (storing only its public `AccountKey` on disk, never the seed), and prints a BLAKE3-checksummed `frt-server-1:<base32>` setup code plus a scannable Unicode half-block QR code in the terminal. Supports an 8-entry `key = value` config file plus CLI overrides.
- **Accounts & registration (`admin.rs`, `main.rs`):** `frt-server account new|list|limit|remove` works live against a running sandboxed server via `<data_dir>/admin.sock` (`0600`, bound before sandboxing) and falls back cleanly to offline `fdb` when stopped. `account remove` displays account spaces and stored bytes (numbered + protected) and requires explicit confirmation unless `--yes` is passed. Over the wire, invite-only is default (`CreateAccount -> Refused`); `open_registration = true` enforces tight defaults, per-IP hourly signup limits, and the global cap (D5).
- **Transport, authorization & fair use (`node.rs`, `wire.rs`, `fair.rs`):** `iroh 1.7.0` over `ALPN frt/box/1` with length-prefixed framing checked against `MAX_WIRE_REQUEST_BYTES` / `MAX_WIRE_RESPONSE_BYTES` before allocation, coalesced per-connection `News` over server uni-streams, immediate connection teardown on `disconnected_keys`, and per-account token buckets for requests, traffic (inbound + outbound bytes), and open connections plus per-IP connection rate/concurrency caps.
- **Self-locking sandbox (`Profile::Server` in `frt-sandbox`, `frt-escape --server`):** `frt-server` calls `frt_sandbox::apply_server_sandbox(&data_dir)` while single-threaded before opening `fdb` or starting `tokio`/`iroh` so every thread inherits `RLIMIT_CORE = 1`, `PR_SET_NO_NEW_PRIVS`, Landlock ABI 8 (read-write ONLY on `data_dir` + `/dev/null`, zero `FS_EXECUTE`, UDP/TCP permitted, abstract Unix sockets and external signals scoped), `PR_SET_MDWE`, and standalone seccomp-BPF (no `execve`/`execveat`/`fork`/`vfork`/`seccomp`/`memfd_create`/`socketpair`/`ptrace`/`io_uring`, `socket` restricted to `AF_INET`/`AF_INET6`/`AF_NETLINK`, `prctl` restricted to `PR_SET_NAME`, `ioctl` restricted to `FIONBIO`/`SIOCGIFINDEX`/`SIOCGIFMTU`, non-x86_64 and x32 killed with `SIGSYS`).

### Decided while building (B)

| Decision | Reason |
| --- | --- |
| **Lock-free MVCC read fast-path (`MailboxReader` + `AuthBindings`) for `Hello`, `List`, and `Get`** | Initial `fair_use` measurement showed Account A's `Put` `fdatasync`s slowing Account B's `Get` median latency by +45% (1.80 ms -> 2.61 ms) when reads queued behind the writer thread. Serving committed reads directly from `AuthBindings` + `fdb`'s MVCC Arrow CoW buffer pool (falling back to the writer whenever expiry or superseded ancestor transitions apply) dropped slowdown to **0%** without duplicating payload bytes in RAM |
| **Gentle pacing (`<= 25 ms`) before replying `PutOutcome::RateLimited`** | Prevents a flooding client spinning 2,000+ rejected QUIC streams/sec from saturating server TLS/QUIC CPU cores while keeping zero delay for in-quota accounts |
| **Pre-bind `<data_dir>/admin.sock` (`0600`) before `apply_server_sandbox`** | Enables live `frt-server account new|list|limit|remove` (including immediate disconnection of removed accounts' clients) while keeping `socket(AF_UNIX)` completely blocked by seccomp inside `Profile::Server`; detects stale sockets cleanly after `SIGKILL` |
| **Restrict `ioctl` in `Profile::Server` strictly to `FIONBIO`, `SIOCGIFINDEX`, `SIOCGIFMTU`** | Verified via `strace -f` on live sandboxed `frt-server`: `iroh`/`noq-udp`/`netdev` require `FIONBIO` for non-blocking sockets and `SIOCGIFINDEX`/`SIOCGIFMTU` for interface MTU queries; all other `ioctl`s (including `FIONREAD`, `TIOCSTI`, device drivers) remain blocked with `EPERM` |
| **Async-signal-safe `libc::sigaction` flag for `SIGINT`/`SIGTERM`** | Avoids `tokio::signal`'s internal `socketpair(AF_UNIX)` self-pipe so `socketpair` and `AF_UNIX` remain completely excluded from `Profile::Server` |

### Exit check (B)

| Check | Result |
| --- | --- |
| Three OS processes (`frt-server` in `Profile::Server` + Ana + Bob `frt-box-client`), **200 `SIGKILL`s** while pieces arrive (`crates/frt-server/tests/crash_200_kills.rs`) | Pass (37.3 s). Ana and Bob confirmed 174 pieces across 200 crashes; 100% verified byte-exact after final restart; recursive byte/text scan over `<data_dir>/mailbox/` found 0 occurrences of names, titles, raw/hex person keys, or `127.0.0.1`; `<data_dir>/connlog/` recorded IP metadata and auto-pruned all expired entries to 0 lines after retention elapsed |
| Fair-use isolation (`crates/frt-server/tests/fair_use.rs`) | Pass. Open-connection cap isolated Account A from Account B; with Account A flooding 100% of its share (72 `Ok`, 252 `RateLimited`), Account B p50 stayed `1.68 ms` vs `1.80 ms` baseline (<= 10% target easily met) |
| Protocol, group commit, open/invite registration, live/offline CLI (`crates/frt-server/tests/server_protocol.rs`) | Pass (6/6). Verified 24 concurrent `Put`s batching into `< 24` durable `fdb` commits, coalesced `News`, immediate disconnect on `replaces`, MVCC `ForDevice`/competing-variants/ancestor-retirement parity, live `account new|list|limit|remove` confirmation prompt, and zero references to `presets::N0` / `RelayMode::Default` |
| `frt-escape --server`, `--server-x32`, `--server-int80` (`crates/frt-escape/tests/escape.rs`) | Pass. 428 breakout attempts blocked, 0 breakouts (positive checks confirmed `data_dir` R/W, UDP/TCP loopback, and threads work); x32 and `int 0x80` killed with `SIGSYS` |
| `frt-sync` and `frt-store` dependency isolation (`cargo tree`) | Confirmed: `frt-box`, `frt-server`, and `iroh` absent from both trees |
| `cargo update fdb`, `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings` | Clean (0 warnings; `fdb` unchanged at `ef91c6e`) |
| Full workspace tests without a server | Pass: all 12 debug crates (`frt-box`, `frt-server`, `frt-sandbox` 19, `frt-launch`, `frt-escape` 15, `frt-ipc`, `frt-ipc-gen`, `frt-package`, `frt-app-schema`, `frt-app-macros`, `frt-app`, `frt-broker`) and 4 release crates (`frt-sync` 121, `frt-store`, `frt-ui` 18 + sandbox, `frt-sim` 46) |
| `cargo run --locked --release -p frt-sim -- --test world --runs 2000` | Pass (79,407 steps in 89.0 s, 0 failures, without a server) |
