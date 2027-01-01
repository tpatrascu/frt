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

## E — Operation

**Built** on 2027-01-01 with fdb `c7646b8`. Phase E needs only B, so it came before C and D. Devices cannot use a server yet, so all checks used the test client of B and the new `frt-server check`.

- **Installing:** [`server.service`](../crates/frt-server/server.service) with `DynamicUser` and `/var/lib/frt-server`, [`Containerfile`](../crates/frt-server/Containerfile), or only the program. `crates/frt-server/bundle.sh` builds the download. [One page](../docs/server.md) explains all three, for an office and a rented computer.
- **Settings:** [`frt-server.conf`](../crates/frt-server/frt-server.conf) with the eight settings. A test compares it with the defaults of the program.
- **`frt-server check`:** takes a code and does what two devices do. So the page can end with a proof, and whoever installs a server sees at once whether the port is open.
- **Monitoring (`watch.rs`):** `http://127.0.0.1:<port>/metrics`, in the format of Prometheus. Refused connections and calls are counted by reason. An account is a number, which `account list` shows too.
- **Updating:** stop, replace, start. `reconnect_pause_ms` in `frt-box` is the random pause of up to 30 s that devices need in phase C.
- **For users:** [what a server sees and keeps](../docs/server_privacy.md).

### Decided while building (E)

| Decision | Reason |
| --- | --- |
| **A service shows no code at its first start** (`--no-setup-code`), and `account new` creates the first account | The code contains the secret of the account, and the output of a service stays in the log of the computer for months. The program itself still shows one when somebody starts it in a terminal |
| **`account new` asks the running server for its addresses** | Before, a server that listened everywhere put `0.0.0.0` into its codes. Without `name`, the code now contains the address of the computer in its network. In a container that is the wrong one, and the page says so |
| **`account` refuses a folder without a server,** and one of another user while the server is off | Before, a wrong folder got a new key, and the code belonged to a server that did not exist. And `root` would have created files that the user of the service cannot open |
| **`name` may be an address, and never has a port** | So the eight settings are enough for a rented computer without a name |
| **At most 100 accounts in the numbers,** those that store most | With open registration there can be thousands, and each is a series in Prometheus |
| **The check always uses the same space of an account** | The server remembers each removed space, so that an old list cannot bring it back. Otherwise each check would leave one behind |

### Exit check (E)

| Check | Result |
| --- | --- |
| The page, followed word for word on an empty Debian 13 with `systemd` (in a container), and checked from a second one | Pass. From the download to the first change through the server in 39 s, most of it for copying the download. Also monitoring, restart, update and removal. No code in the log of the service, and the numbers cannot be read from another computer |
| The same with the container file | Pass, 12 s with the image of Debian already there. The firewall of this computer drops packets from containers to its own address, so the check ran on the computer itself, through the published port |
| Update while 100 devices are writing (`tests/operation.rs`, debug build) | Pass. 7,848 confirmed pieces, and all were there. The server was away for 2.8 s, all devices were back after 30.1 s, and none was refused for coming too early |
| `frt-server` and `frt-box` tests, with the 200 `SIGKILL`s of B | Pass |
| Fair use of B | The test sometimes failed on a busy computer. Corrected afterwards, see below |
| Workspace tests, 3,000 `net` and 2,000 `world` runs with the new fdb | Pass before phase E, which changes nothing that they use. Tests with time limits failed next to eight other programs, and passed alone |
| `cargo fmt`, `cargo clippy -D warnings`, `cargo tree` for `frt-sync` and `frt-store` | Clean, and both still without `frt-box` |

**The exit check found one mistake:** `systemctl enable --now` returns before the server is ready, so the next line of the page failed. `account` now waits up to 5 s for a server that is just starting.

**Not checked:** a rented computer and a real router, which belong to phase G, `podman`, and anything from a real device, because that is phase C.

### Corrected after phase E

**Limits of connections.** With the first defaults, the server accepted 128 of 1,000 devices behind one router, although a space may have 1,000.

| Limit | Before | Now | Reason |
| --- | --- | --- | --- |
| Connections of one address | 128 | 2,000 | Two for each device of a full space. When a router restarts, its devices come back before the server notices that the old connections are gone |
| Connections of one account | 256 | 2,000 | The same |
| Connections of an account with open registration | 32 | 64 | The same, for its 32 devices per space |
| New connections per second of one address | 20, at once 40 | 50, at once 100 | 1,000 devices that come back within 30 s are 33 per second |
| Connections of one address from devices that are on no list | 128 | 128 | New as a limit of its own. Otherwise one address could take all 256 places for strangers, and nobody could register |

`tests/large_team.rs` has 1,000 devices behind one address, with the settings of the download. All connect within 30 s, one change reaches all of them in about 2 s, and then all connect a second time while the first connections are still open. Nobody is refused. The server needs 0.1 MB for each connection, and 257 MB for 2,000 (debug build).

**The test of fair use.** Few samples were not the reason. The test also measured how much of this computer the flood itself needs, and with four copies at once, B was up to 99% slower. The server was not the cause: a call that does not touch the database became slower in the same way. Now B is compared with itself while the same flood goes to a second server, in short rounds that take turns.

| Check | Result |
| --- | --- |
| 15 runs: alone, four at once, and with all processors busy | Pass, from -7.4% to +5.7%. The limit is still 10%, now without the extra 0.25 ms that the old test allowed |
| Planted mistake: reads wait for the writer, as in the first version of B | Found in 3 of 3 runs, +21% to +125% |

What a flood costs on a real server, with the clients on other computers, remains for phase G.

### For the next phases (E)

- **C: whoever removes a space does not always get the answer,** if their own device was on the list. The server ends its connection directly after the commit, and the answer can be lost with it. `check` uses a device that is not on the list. Devices should treat the end of the connection as an answer, and ask again.
- **C: use `reconnect_pause_ms`** after each end of a connection. Without it, all devices behind one router come back at once, and the server accepts 50 per second from one address.
- **[B2](server_o1_plan.md#61-b2--a-space-with-1000-devices), before C: a change in a space with 1,000 devices is more calls than an account may make at once** (250, then 500 per second). In `tests/large_team.rs`, 999 devices made 1,740 calls for one change, and all had it after 1.7 s. `Done` comes on top, and writes a list of up to 1,000 keys again each time. The plan now sends small pieces along with the news, and a device confirms all of them with one number.
- **D: TCP on the same port** for the relay. The service and the container then need it too, and the page has to name it for the firewall.
