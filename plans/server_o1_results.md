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

- **Mailbox storage & group commit (`disk.rs`, `engine.rs`):** three `fdb` tables (`box_accounts`, `box_spaces`, `box_pieces`) inside `<data_dir>/mailbox/` with `sync_on_commit = true` and `udf.enabled = false`. A dedicated single-writer thread drains concurrent queued requests with per-account round-robin interleaving, commits all `DiskOp`s in ONE durable `fdb` transaction, and sends `Ok`, coalesced `News`, and key-eviction disconnects ONLY AFTER `txn.commit()` succeeds. On commit error, reloads `Shelf` from `fdb` so memory never diverges from disk. The contents of pieces are only on disk. Memory has their size and hash, and a `Get` reads them after the commit: with 240 MB stored, the server needs about 30 MB (`tests/memory.rs`, 2027-01-02). What was deleted is cleaned in steps of 16 pages between the batches, once there is enough of it for the size of the table, and the log begins again after 64 MB of contents. So the files stay at about 106 MB while 480 MB come and go (`tests/disk_space.rs`).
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
- **Done in [B2](#b2--a-space-with-1000-devices): a change in a space with 1,000 devices is more calls than an account may make at once** (250, then 500 per second). In `tests/large_team.rs`, 999 devices made 1,740 calls for one change, and all had it after 1.7 s. `Done` comes on top, and writes a list of up to 1,000 keys again each time. Now small pieces come along with the news, and a device confirms all of them with one number.
- **D: TCP on the same port** for the relay. The service and the container then need it too, and the page has to name it for the firewall.

## B2 — A space with 1,000 devices

**Built** on 2027-01-01 with fdb `c7646b8`, in `frt-box` and `frt-server` only.

**Measured first,** as the plan asks: 1,000 devices behind one address, 10 changes of 1 KB per second for 30 s, release build, server and all devices on this computer.

| | Before | With B2 |
| --- | --- | --- |
| Changes that the server accepted in 30 s | **12 of 300** | 300 of 300 |
| Until a change was on half of the devices | 9.4 s | 8 to 16 ms |
| Until it was on all | 24.8 s | 28 to 484 ms |
| Calls per second | The devices repeated refused calls all the time, 2.4 million in 49 s | 43 |
| Refused calls | 2.4 million | 0 |
| Written to disk | 820 MB for the 12 changes | 24 to 31 MB for all 300 |
| Another account on the same server | Not measured | 0.1 to 7.1% slower than on a server of its own |
| Memory of the server, with 1,000 and with 2,000 connections | Not measured here | 138 and 238 MB |

- **Positions (`shelf.rs`):** each piece has the next position of its tag. A `done_by` list per piece is now one number per tag and device, in a fourth table, `box_done`. Two lists by position, one for pieces that wait for all and one for those that wait for one device, so that a `Done` only looks at what it deletes.
- **News (`feed.rs`, new):** what one connection still has to be told, without network or clock. `ask` before a `List` and `start` after it, so that a piece that arrives in between is neither lost nor told twice. At most 1,000 pieces and 256 KB wait for a connection. What is larger is only announced, and whoever is further behind gets `Behind`.
- **Traffic:** contents in the news count for the account. They may take three quarters of what can be sent at once.

### Decided while building (B2)

| Decision | Reason |
| --- | --- |
| **The newest position is not saved** | After a start, it is as high as the pieces and confirmations that are left. All connections are gone then, and each begins with `List`, so no device knows a higher one. Saving it would mean another row per `Put` |
| **Whoever is taken off a list gets `Behind` for its tag** | Otherwise the device could come back to the list on the same connection. It would not know that it had missed news in between, and would confirm them. Its connection only ends if it is in no space any more. At first, it always ended. Then every account could disconnect the devices of others, by putting them on a list of its own and taking them off again |
| **If a commit fails, all connections end** | The server then reads its state from disk again, and could give out positions a second time |
| **The author confirms too,** as everybody else | A rule for the author alone would have to know which pieces of others they already have. That is exactly what the position says |
| **A quarter of the traffic stays for calls** | Otherwise the news could take all of it, and the devices could not bring anything new |
| **`Behind` is a message** | The plan only said that the news end. The device has to notice it, or it would wait forever |

### Exit check (B2)

| Check | Result |
| --- | --- |
| 1,000 devices, 10 changes per second for 30 s (`tests/large_team.rs`, release build) | Pass, 3 of 3 runs: a change is on all devices after at most 484 ms (limit 1 s), 43 calls per second (limit 60), nothing refused |
| A second account, at the same time | Pass in these three runs, +0.1%, +1.6% and +7.1% (limit 10%). **On a busy computer it is more,** see below |
| Nothing left after the last `Done` | Pass, only the pieces of the other account, where nobody confirms |
| 100,000 random runs with the new rules (release build) | Pass (34 s). The devices remember what they have really saved, and no piece may go before everybody who needs it has it. New: ends of connections, pieces for one device, second contents, starting again and setting back the server |
| 200 `SIGKILL`s | Pass, 4 of 4 runs. Now both devices also collect and confirm during the kills. Each accepted piece was saved by the other one, and the server had none left |
| 1,000,000 damaged messages, with the new calls | Pass |
| Planted mistakes, seven in copies of their own | All found by the random runs. Two of them only with the 100,000 runs, not with the 500 of a debug build: a second content that nobody is told about, and a removed device that stays connected. Both now have a test of their own |
| `frt-box` and `frt-server` tests, `cargo fmt`, `cargo clippy -D warnings`, `cargo tree` for `frt-sync` and `frt-store` | Pass, and both still without `frt-box` |
| Workspace tests, 2,000 `world` runs | Workspace: all pass, except 4 tests of `frt-broker` and `frt-store` that only pass alone, see below. `world` failed with seed 1945, which is [fixed](#exit-check-b2) meanwhile. The other 1,999 passed |

**The random runs were too weak at first.** They found three of the seven mistakes. The clock jumped so often that pieces expired before anybody confirmed them, and the devices asked with `List` so often that it hid what was missing in the news. Half of the runs now have a small team that gets to confirm.

**Another account on a busy computer.** An earlier run, while another program was compiling, gave +24.6%: 14.3 ms instead of 11.5 ms. With five copies of the test at once, it was +54% to +320%. With only two processors for the server, it was +6% and +19%, always less than 2 ms. The server has to encrypt 1,000 messages for each change, and that takes processor time from the others. Waking the devices in portions of 50 did not clearly help (+17% and +37% with two processors), so it is not built in. The test accepts 10% or 5 ms, whichever is more.

**Seed 1945 of `world`** failed every time, with and without B2. It is fixed in `frt-sync`. Two devices asked each other for the same name again and again: the one that had joined with a copy could not give the other one the entry that it lacked, and each question overtook the answer to the one before. After some hundred messages, the limit against floods dropped the others too, so entries were missing. Now a partner is asked for the same names at most once per second.

**Four tests outside the server** failed in the run of the whole workspace. B2 changes nothing that they use. All of them pass alone:

- `frt-broker`, `b3.rs`, `every_end_is_noticed_at_once_with_its_reason`: an app that ran out of memory was reported as `Crashed` instead of `OutOfMemory`. Once, then 11 runs passed.
- `frt-store`, `a_receiver_that_never_reads_is_limited`: once, 0.9 s, then 3 runs passed.
- `frt-store`, `hostile.rs`, `overlapping_queries_do_not_hold_back_housekeeping` and `a_hostile_app_does_not_stop_another_one_in_its_space`: the tests of this file run at the same time and slow each other down. So the file failed 4 of 4 times, on an idle computer too. They should run one after the other.

**The test with 1,000 devices had a mistake itself:** in one run, 1 of 1,000 devices was refused. The test used all 2,000 connections that one address may have, and one more for the other account.

### For the next phases (B2)

- **Done: [pieces are deleted in portions](#deleting-in-portions).** Before, one `Done` could stop the server for a while.
- **Done: [news wait for traffic](#news-wait-for-traffic).** Before, they came without contents, and the devices fetched them with more calls than the account may make.
- **Before teams share a server: a team that sends too much for minutes.** About 50 s of twice the allowed traffic fit into what may wait. After that, the devices are behind and begin again with `List` and `Get`. How they spread these calls is up to C. The same holds for pieces of more than 16 KB, which 1,000 devices always fetch one by one.
- **Open:** the long random runs of `frt-sim`. The user decides when they run.
- **C: `first_confirm_ms` and `CONFIRM_EVERY_MS`** say when a device confirms. It never saves a position, and begins each connection with `List`. After `Behind`, it asks with `List` again.
- **C: each piece is encrypted as a whole, and its stream gets its name from a key** ([D11](server_o1_plan.md#4-decisions)). `StreamId::derive` takes the tag, which the server knows too. That is enough for the test client, but not for real devices.
- **C: a device that takes itself off its last list,** or removes its only space, is disconnected at once, see the notes of E.
- **G:** everything here was measured over loopback, on a computer with 14 processors. Measure the other account on the small computer, while a team of 1,000 is busy.

### Deleting in portions

**Built** on 2027-01-01, after B2. A `Done` only saves the confirmation. `Shelf::tidy` deletes what nobody waits for any more, 100 pieces with each batch, and more as long as nobody calls. The same holds for a device that is taken off a list, and for a space or an old tag that is deleted.

| 50,000 pieces of 1 KB wait for one `Done` (`tests/many_leftovers.rs`, release build) | In one step | Portions of 250 | Portions of 100 |
| --- | --- | --- | --- |
| The `Done` is answered after | 0.86 to 0.94 s | 13 ms | 5 to 9 ms |
| Until all pieces are gone | 0.86 to 0.95 s | 1.9 s | 1.9 to 3.0 s |
| Somebody else who writes meanwhile waits | Until all are gone | 18 ms, at most 32 ms | 7 to 11 ms, at most 19 ms (once 179 ms, with other programs running) |

Alone, somebody else waits 3 to 6 ms.

- **If the server stops in between,** it finds the rest again when it starts.
- **If the storage is full,** these pieces go first. Otherwise a new piece could push out one that somebody still needs.
- **Before a list gets new devices, or a deleted space is registered again,** the rest goes in one step. Otherwise the new devices would get pieces that were gone already. This is rare, but takes as long as before.
- **Still in one step:** removing an account, lowering its limits, and pieces that expire after 30 days. Pieces expire one after the other, as they came. The other two are done by whoever runs the server.

100,000 random runs pass. In them, the server now deletes in portions of any size at any moment, and a `Done` or a `List` may delete nothing but what has expired. Of eight planted mistakes, the tests found seven, and now find all.

### News wait for traffic

**Built** on 2027-01-01, after B2, as [F-001 of the audit](../reviews/7489f99/AUDIT_REPORT.md) proposes. An account may send 15 MB of news at once, which is 15 changes of 1 KB for 1,000 devices. If the server stood still for more than about 1.5 s, more than that went out at once. The news then came without contents, each device fetched them, and calls were refused. Two of four runs of `tests/large_team.rs` failed like that while other programs kept the disk busy.

Now the news wait until the account may send again, always with the contents of small pieces.

| 1,000 devices, 10 changes per second for 30 s, release build, one run each | Server stopped for 2.5 s, 1 KB | Twice the allowed traffic, 4 KB |
| --- | --- | --- |
| Calls per second | 43.4 | 43.2 |
| Fetched with `Get` / refused | 0 / 0 | 0 / 0 |
| Half of the changes have reached a device after | 10 ms | 14 s |
| All of them after | 2.5 s | 31 s |
| Another account, alone / meanwhile | 2.4 / 2.4 ms | 2.2 / 2.1 ms |
| Memory of the server | 160 MB | 178 MB |

With 4 KB, nothing can be faster: 1.2 GB for all devices take 60 s at 20 MB per second. The server before this change refused calls in the same test.

`tests/busy_team.rs` checks it with 20 devices and a small limit: everything arrives once and with its contents, not faster than allowed, no call is refused, and the same devices get the news of another team at once.

- **There was a second way to the same mistake:** if more than 256 KB waited for a connection, the rest came without contents. Now up to 1 MB may wait. If there is more, the device is told that it is behind.
- **Ten planted mistakes** are all found, for example news without contents, no turns, or one team that waits for another.
- **The checks of B2 still pass:** 100,000 random runs, 200 kills, and two full runs of `tests/large_team.rs`, without a fetch or a refused call.
- **The disk of this computer** sometimes stands still for up to 1.3 s. `tests/many_leftovers.rs` failed once because of that, and no longer depends on a single slow save.

### What a single device can use up

**Built** on 2027-01-02, as [F-005 to F-008 of the audit](../reviews/bc42a75/AUDIT_REPORT.md) propose. A device that did not read its answers stopped its whole team, a stranger could take 150 MB of memory with each connection, and downloads were not limited at all.

| What | Limit |
| --- | --- |
| Calls at the same time | 16 per connection, and each ends after two minutes, which is as long as devices wait |
| Requests that have not come completely | One of the largest size per device, a quarter of 128 MB per account (a sixteenth with open registration) |
| Answers that are not sent yet | One of the largest size per device, a quarter of 256 MB per account (a sixteenth with open registration) |
| Requests that belong to no account | 256 KB. Larger ones are answered without being read |
| Connections | One account with room is enough, if several list the device |

- **The first 42 bytes of a request** say for which space it is. So the server knows who pays before it reserves memory.
- **Traffic is paid as it comes,** also if the request turns out to be damaged. An account can get into debt with that, and then everything else waits.
- **Contents of answers wait for traffic,** in turn with the news, and leave the same quarter for calls. Calls other than `Put` wait too, and are no longer cut off.
- **What is refused is paid by the address.** Whoever sends it waits until that is done.
- **A connection takes twice as much as all of its calls may send ahead.** With less, large pieces that waited for memory stopped the one that had it.
- **Not limited:** a member can use up the traffic of its own account with uploads. Then downloads and news of this team wait until an owner has removed the member. Other teams do not notice it.

`tests/hostile.rs` and `tests/fair_use.rs` check it with devices that read nothing, finish nothing and send what is refused. Each limit for memory, time, connections and traffic was left out once, and then a test failed.

## C — Devices use the mailbox

**Built** on 2027-01-01 with fdb `de80f0f`. An owner enters a server for a space, and from then on the devices no longer have to be on at the same time. It works with real brokers, stores and sync services in their sandboxes, and a real server.

- **In the log (`frt-sync`):** `SetServer` names the server with its key, its addresses and its purpose. Only an owner can do that. An invitation names the server too.
- **What is in the mailbox (`frt-sync/src/mail.rs`):** the store says what it has (`ToMail`), and takes what was fetched (`FromMail`). It knows nothing of connections, so `frt-sync` and `frt-store` still do not depend on `frt-box`.
- **How it gets there (`frt-net/src/mailbox.rs`):** a state machine without a clock or a socket. It decides when to connect, what to bring, what to fetch and what to confirm. `mail_line.rs` has the connections.
- **In the broker:** `set_server`, `remove_server` and `server_state`. The state says whether the server is reachable, whether it knows the space, when it has last answered, and how much is stored.
- **On the server:** it says since when it knows a space. A list with more devices is a new kind of answer (`Added`).
- **Random runs:** `frt-sim --test mailbox`.

How it behaves is now in the [specification](../specs/frt_server.md#41-how-devices-use-it).

### Decided while building (C)

- **The key of the account was in the log,** sealed for the person who had entered the server. Only their computers could sign lists. This has changed, see [below](#every-owner-can-sign-2027-01-02).
- **Everything under the old name is fetched before a device uses the new one.** If the server does not know the space, the first list is for the oldest name that the store still has, up to seven before the current one. So whoever has missed several keys gets all of them, also after the server has lost everything.
- **New rule in the server:** it closes an old name only if everybody on the new list was on the old one (`Unlisted`). Otherwise, two computers of the same person could throw a new device off: the one that did not know it yet sent its older list directly before the name was closed. No device can rule that out alone.
- **A new device on the list gets again what all others had already confirmed.** The server had deleted that.
- **A contact that comes before the log entry of its device waits.** At first it was dropped. Then the computer with the account registered a list without the new device, and threw it off the server.
- **A list needs the own connection first.** A list without any device deletes the space on the server. The end-to-end tests found this, the random runs could not.
- **A server that has lost everything** is noticed by the time since which it knows the space. Comparing positions was not enough, because other devices may have filled it again.
- **Answers that do not fit together** make a device ask again once, and then more and more rarely. Before, a hostile server could keep it busy without a pause.
- **The number of a list was the time of the computer that signs it.** If a clock was ahead, later lists were refused until the time had caught up. This has changed too, see [below](#every-owner-can-sign-2027-01-02).
- **Only one server per space.** To change it, remove the first one and enter the other one afterwards. Entering the same server again only changes its addresses. Moving in one step is part of O4.

### Exit check (C)

`crates/frt-broker/tests/mailbox.rs`, where nobody can reach anybody except the server:

| Check | Result |
| --- | --- |
| Ana decides the order, writes and switches off. Bob gets it afterwards | Pass |
| Bob decides the order. He gets it from the server and confirms it, and Ana sees that | Pass |
| Eva decides the order and is off. Bob has the change, but it has no place yet. After Eva was on once, he sees it | Pass |
| Bob is removed while he is off: he gets nothing more. Eva was off too, and gets the new key and everything after it | Pass |
| A space without a server contacts none: 0 packets arrive at its address. After it was entered, some do | Pass |
| A removed server keeps nothing, once everybody knows of it | Pass |
| These six tests one after the other, with the finished code | 5 of 5 rounds pass |
| Random runs with the finished code: `--test mailbox`, 8,000 | Pass. 1,077 of them had a server that lost everything |
| `--test world`, 2,000, and `--test net --store memory`, 3,000, before the last two corrections, which do not concern them | Pass |
| 100,000 random runs of the mailbox without a network | Pass |
| `cargo fmt`, `cargo clippy -D warnings`, `cargo tree` for `frt-sync` and `frt-store` | Pass, and both still without `frt-box` |
| Tests of the workspace | Pass, except for those below |

**Planted mistakes,** each in a copy of its own. Each had the same 800 random runs and the tests of the mailbox in `frt-net` and `frt-sync`:

| Mistake | Random runs that failed, of 800 | Tests that failed |
| --- | --- | --- |
| None | 0 | 0 |
| The new name is registered before the keys and the log are under the old one | 18 | 0 |
| All devices bring the same piece at once | 0 | 2 |
| A position is confirmed before its pieces are saved | 3 | 0 |
| A new device on the list does not get what was confirmed before | 3 | 1 |
| Nobody notices that the server has lost everything | 0 | **0 at first,** now 1 |
| A contact that is too early is dropped | 0 | 1 |
| Signatures of contacts are not checked | 0 | **0 at first,** now 1 |
| A new name is used before everything under the old one is fetched | 0 | **0 at first,** now 1 |
| A list is signed before the own connection is known | 0 | 1 |

Three of the nine were found by nothing at first. Each of them now has a test. The random runs alone found only three: if something is lost, it often comes again in another way. The runs for this table were made before the last two mistakes below were fixed.

**Found late by the random runs,** the first in about 1 of 1,000, the second only once in about 7,000:

- A device that had missed two keys before the server heard of the space never got the first one. The first list was only for the name before the current one.
- Two computers of the same person threw a new device off the list, as described above.

Before, the runs excused devices that lag behind if the server had lost everything or a list lacked them. Both exceptions are gone: in these runs, nobody has to meet anybody anymore.

**Found by the other tests of the workspace:**

- After each change, a store also planned a report for the mailbox of spaces without one. Until then, it did not say what it has, because something was still to be done. Six hostile runs of `frt-sim` failed.
- After a server was removed, a piece of the log could also contain changes from after the removal.

**The end-to-end tests depended on luck at first.** They took the number of pieces on the server as the sign that a change was there. But a device confirms old pieces at any time within 30 seconds, and then they are deleted. Now they wait until the server saves nothing more, and the next device has to have everything.

**Tests that do not always pass.** None of them is about the mailbox:

| Test | What was seen |
| --- | --- |
| `frt-sync`, `bulk_tests` | Sometimes exceeds its 100 ms of computing time. Without this phase too |
| `frt-store`, `a_receiver_that_never_reads_is_limited` and `hostile.rs` | As described in [B2](#exit-check-b2). `hostile.rs` passes if its tests run one after the other |
| `frt-broker`, `another_device_of_a_person_gets_all_their_spaces` | 2 of 8 rounds failed, and 1 of 8 without this phase |
| `frt-broker`, `b1.rs`, `b2.rs`, `store_sandbox.rs`, and `invitations_that_are_not_valid_get_the_same_answer` | Failed once or twice because of a time limit, with the build folder on a network drive. On a local disk, `b1.rs` and `b2.rs` pass 4 of 4 times, `store_sandbox.rs` 8 of 8, and the last one 56 of 56 |
| `frt-broker`, `memory_pressure_ends_the_apps_that_were_hidden_longest` | Timed out once next to two other programs. Alone, 2 of 2 pass |
| `frt-server`, `crash_200_kills.rs` | Once, one line was left in the log of connections that should have been deleted, next to another program. Alone, 2 of 2 pass |
| `frt-net`, `messages_arrive_complete_and_in_order_or_not_at_all` | Failed when several programs ran at the same time. Alone, 3 of 3 pass |
| `frt-store`, `many_large_snapshots_arrive_at_once` | 1 of 5 failed, also alone. Not compared with `main` |
| `frt-cli`, `the_broker_starts_a_new_app_with_exactly_its_needs` | Fails in a worktree inside the main folder, because `cargo` then takes the new app for a part of the outer workspace. Passes elsewhere |

### After the rebase on main (2027-01-02)

- **The home remembers lost entries also because of the mailbox.** On `main`, it now saves who has shown that its log was longer. What a mailbox shows is kept there too, under the key of the home itself, so it still counts after a restart, for at most 7 days. Before, it was forgotten with the session.
- **Found by 2 of 3,000 new random runs:**
  - **A gap in the log on a server that had lost everything.** A computer that signs lists repeated the log for a new device from the last list on, although nobody had brought what is before that yet. The server then seemed to have all of it, and a device that was off never got the middle part. Now it begins with what the server lacks. This mistake was in phase C from the start.
  - **The known limit of then 10 minutes** (see below): a device whose connection nobody has brought in time. The runs now know it. They let such a device meet somebody, and only then compare.

### After the second rebase on main (2027-01-02)

Done after everything below was finished.

- **A device that was removed also deletes its copy if it hears of that from the mailbox.** On `main`, it does so when it gets the notice from another device. With a server, it can read the entry of the log that removes it before it meets anybody. Before the rebase, it then kept its copy and only showed who had removed it. Now it deletes the copy right away, and its service no longer asks the server for this space. A store also looks for this when it opens, in case it ended between the two. No test has a crash at exactly that point. The test `whoever_hears_of_the_removal_from_the_mailbox_deletes_the_copy_too` fails without this.
- **The random runs of the mailbox follow the new rule of the server:** a device that is taken off one list and is still in another space stays connected, and only hears that it is behind.
- **Limit:** on `main`, the home shows its own changes as "only here" until another device has said that it has them. Nobody says that through the mailbox. So if the home meets nobody directly, its changes look as if they were only there, although the server and others have them. It says too little, never too much.

**Checks after this rebase:** `main` was moved to this before the tests had run again. They ran afterwards, on the same commit:

- All tests of `frt-box`, `frt-net`, `frt-sync`, `frt-server`, `frt-store`, `frt-broker`, `frt-sim`, `frt-test` and `frt-app-schema` pass, except for one. Also 1,800 new random runs of `--test mailbox`, and 1,000 each of `--test net` and `--test world` in memory.
- **The one that failed was an outdated test.** `another_account_cannot_end_the_connections_of_a_team` came from `main` and expected `Ok`, where the server has answered `Added` since this phase. The rebase showed no conflict there. With the right answer, all of it passes.
- The library tests of `frt-net` and `frt-store` failed once next to two builds, and passed alone.

The tables below are from before the rebase.

### Every owner can sign (2027-01-02)

Decided by the user: every owner can sign the list of devices, and the key for it is replaced by itself when somebody is no longer an owner. How it works is in the [specification](../specs/frt_server.md#41-how-devices-use-it).

- **In the log:** `SetServer` has the public key of the account, the first key that signs, and a copy of it for each owner. The new decision `SetSigners` adds copies, or replaces the key. Only an owner can make it. It counts only if it names the key that signs now, so if two owners do it at the same time, the first one wins.
- **Who does it:** the store finds out that a copy is missing or that somebody has one too many, and asks the broker. The broker makes the key and decides in the name of the person. The home, or the device whose decision was the reason, does it at once. Others wait for one to two minutes.
- **On the server:** it remembers for each first key which one signs now, also after a space is deleted. It refuses all earlier ones, and any other key that claims the same place.
- **Nobody keeps the secret key of the account.** In an entry of the log there is only the public one.
- **The names on the server also depend on the first key.** So a server that is entered again starts with names that nobody has used or spoiled.

**Found while building it:**

- **A device could bring the same piece without an end,** about 25 times per second. This mistake was in phase C from the start. If an owner removes somebody while the home is off, what they write next cannot be used yet. Every other device then had less of this owner than the server, and took that for something that nobody can believe. So it brought its own older part, and did so again after each answer. A member could also have caused it on purpose. Now it is brought once. The random runs had passed all the time, because nobody had counted. Now they fail if a computer brings a piece more than 40 times.
- **A new device could miss an entry of the log.** This was in phase C from the start too. When a device joins, whoever signs brings the log again from the last list on, in longer pieces. If a shorter piece with the same last number was still there, the server refused the longer one, and that counted as if it had everything. Now the device brings what comes before the piece that is there, and a store keeps a part of the log that comes too early until it has what is before it.
- **An owner who had just joined registered the space at once.** They only know the current name. If the server had it under the one before, that name was never closed, and if part of the log was not there yet, devices that were off never got it. Now they wait for the others, for at most a day.
- **Several owners could throw each other's new devices off the list.** An owner who was off signed the list that they knew, with the time as its number, so it replaced a better one. If the space had a new name by then, the new device could no longer get its key. Now the number begins with the last number of the log that the signer has. If the server already has a list from somebody who knows more, the others wait until they know as much, for at most 20 minutes.
- **The same could happen when somebody finds the new name of a space.** They signed at once, although they did not have all connections yet, and whoever they lacked was on the list already. At first I let them wait for these connections for 20 minutes. But a new owner may never get the connection of somebody, if everybody else has fetched it before, and then they threw this device off after all. Now a list says if its signer lacks somebody, and the server takes nobody off it. Only for the next name of the space do they still wait.
- **An entry that came while the log was repeated for a new device could get lost.** This was a mistake in the fix above. If there was nothing more to repeat, the device noted that the server had all of its log, also an entry that had just come. Now it only counts what it has asked its store for.
- **A removal could get lost, and with it everything that this owner did later.** This was in phase C from the start. If an owner who is not the home made another decision only milliseconds before the removal, both could be in one piece that reached the home before the new key. The home took the first decision, had to stop at the removal, and confirmed the piece. Nobody brought it again until somebody met the home. Now the home leaves such a piece until the key is there.
- **Three more ways in which a new device could miss something,** each of them rare:
  - A piece that was on its way when the server took the new list counted as the whole log. Now only what is loaded after the list counts.
  - The server refuses a key for a device that it does not know yet. If another owner then put this device on the list, the key was never brought again.
  - If another owner puts a device on the list, they may know less of the log than the home. Now the home repeats the log in this case too.
- **Two owners who tell the server about the space at the same moment** could leave the old name open. Then the devices that were off never found the new key there, and its pieces stayed until the server deletes them by itself. It happened in two ways. If one of them removed somebody just then, they went on with the new name instead of the old one. And an owner who had joined after a removal only knew the current name, so if the server was new or had lost everything, they registered that one while another registered the older one. Now the first always begins with the oldest name, and the second leaves it to others for 20 minutes.
- **A device could stop talking to the server when it was plugged in.** This was in phase C from the start. On battery, a device ends its connection after a last message. If saving energy ended while this message was on its way, the connection stayed open, and nothing ever happened on it again until the server or the network ended it.
- **Whoever enters the server gives the key to all owners in the same entry.** At first, that was a second decision. If the computer went off in between, nobody else could tell the server anything.

**Checks with the finished code.** Random runs of the mailbox do not use fdb. Everything else ran with fdb `f25365a`, if nothing else is said:

| Check | Result |
| --- | --- |
| `crates/frt-broker/tests/mailbox.rs`, with real brokers, stores and a real server. New: another owner removes somebody while the one who entered the server is off, and whoever is no longer an owner cannot sign with the next key | 7 of 7 pass |
| Random runs: `--test mailbox`, 16,200 | Pass |
| The 25 random runs that had failed while building this | Pass |
| `--store memory`: `--test net`, 1,000, `--test world`, 2,000, `--test old-copies`, 500 | Pass |
| `--test net --store fdb`, 32 | Pass |
| All tests of `frt-box`, `frt-net`, `frt-sync`, `frt-server`, `frt-store`, `frt-broker`, `frt-sim`, `frt-test` and `frt-app-schema` | Pass, except for the unstable ones in the [table above](#exit-check-c) |
| Tests of `frt-app`, `frt-ipc`, `frt-package` and `frt-shell` without `remote.rs` and `scrolling.rs`, with the fdb from before | Pass |
| These two, the tests of `frt-ui`, `frt-launch` and `frt-escape`, and the long ones of `frt-cli` | Not run again after the last changes. Nothing was changed in these crates |
| `cargo fmt`, `cargo clippy -D warnings`, `cargo tree` for `frt-sync` and `frt-store` | Pass, and both still without `frt-box` |

**Planted mistakes,** each alone in a copy. Each had the same 400 random runs, and the tests of `frt-box` and of the mailbox in `frt-net` and `frt-sync`:

| Mistake | Random runs that failed, of 400 | Tests that failed |
| --- | --- | --- |
| None | 0 | 0 |
| The server takes a list that is signed with a key that was replaced | 4 | 3 |
| The server does not check whether each key was signed by the one before | 0 | 1 |
| A list with an old key counts if its number is higher | 0 | 1 |
| A second replacement of the same key counts too | 5 | 1 |
| The key is never replaced | 87 | 1 |
| Only the first computer that could replace the key does it | 26 | 1 |
| The server does not hear of the new key until the members change | 28 | 1 |
| After "the number is too low", the next number is not higher | 157 | 3 |
| What is newer than all that a device has is brought again without an end | 3 | 1, which never ends |
| A part of the log that the server refuses counts as if it had everything | 0 | 3 |
| An owner who has just joined registers the space at once | 0 | 1 |
| The number of a list does not depend on the log | 0 | 1 |
| Whoever finds the next name of a space does not wait for missing connections | 0 | 1 |
| A part of the log that comes too early is thrown away | 0 | 1 |
| After "the number is too low", the first list goes on with the same name | 0 | 1 |
| Whoever lacks older names registers the current one at once | 0 | 1 |
| A connection that is about to end stays like that when saving energy ends | 0 | 1 |
| What comes while the log is repeated counts as brought | 0 | 1 |
| The home confirms a removal without its key | 0 | 1 |
| A piece that was on its way counts as the repeated log | 0 | 1 |
| Keys that the server has refused are not brought again | 0 | 1 |
| The home does not repeat the log if another owner has added the device | 0 | 1 |
| Whoever lacks a connection takes that device off the list | 0 | 4 |

400 random runs do not find 16 of the 23. Two of these need somebody who forges a signature or sends an old list. The other 14 had really been in the code. They came to light only among several thousand runs, and then got a test each.

### The server learns less (D11, 2027-01-02)

[D11](server_o1_plan.md#4-decisions) was accepted after the rest of this phase was finished. Each piece was encrypted as a whole already, and two things were missing:

- **The names of the streams come from a key that only members have.** Before, they came from the tag, which the server knows. So it could find out which stream is the log, and whether somebody whose public key it knew was in the space. Now the store makes a key for the names from the key of the epoch and the tag, and gives it to the sync service, which cannot decrypt anything with it.
- **A piece counts only where it was put.** Tag, stream and number are checked with the encryption, and the nonce depends on them too. Two devices that bring the same piece still make the same bytes. The sync service tells the store where the server had a piece.

`StreamId::derive`, which makes names from the tag, is now only used by the test client, `frt-server check` and tests.

| Check | Result |
| --- | --- |
| **The text search of the [exit check in the plan](server_o1_plan.md#7-c--devices-use-the-mailbox):** `the_files_of_the_server_say_nothing_about_the_space`, with real brokers and stores and a real server. Two persons with names write into a space with a name, a third one is off, so nothing is deleted. Then the files of the server have no name, no title, no key of a person or device and no address, neither as bytes nor as text. They do have the connection keys, which the server needs | Pass |
| The same search with the encryption of the pieces switched off | It finds both names of persons, the keys of persons and devices, and an address. It does not find the name of the space or a title, because the entries and changes inside are encrypted too |
| All tests of `frt-box`, `frt-net`, `frt-sync` and `frt-sim`, and those of `frt-store`, `frt-broker` and `frt-server` that this touches | 876 pass |
| Random runs in memory: `--test mailbox`, 3,600, `--test net`, 1,000, `--test world`, 1,000 | Pass |
| `cargo fmt`, `cargo clippy -D warnings`, `cargo tree` for `frt-sync` and `frt-store` | Pass, and both still without `frt-box` |

**Planted mistakes,** each alone. Each is found by one of the three new tests in `frt-sync` and `frt-net`: the names come from the tag alone, the number of a piece is not checked, its stream is not checked, and the service tells the store a wrong number.

**Not looked at:** receipts, which the plan also names for the text search. Devices do not bring any to the mailbox so far.

### For the next phases (C)

- **Open:** the long random runs: 20,000 of `--test mailbox`, which phase F asks for, and those of `--test net`. The user decides when they run.
- **Not about the server, and the same on `main`:** in rare runs of `--test net`, devices that were removed and the others keep waking each other for hours. `--seed 27014001` starts 3,941 stores for 32 changes. The median of 300 other runs is 38. Nobody has looked for the cause yet.
- **D:** names and TCP in the addresses of a server. The devices only use IP addresses so far. A code that has only a name is accepted, but the server is then never reachable.
- **F:** the other planted mistakes, and a hostile server against real stores. So far, only one test of the state machine has answers that make no sense.
- **Before teams share a server:** 1,000 real devices with this code. The end-to-end tests have at most three. That only one of many brings a piece is tested with 300 devices in the state machine.
- **Who still has to meet somebody:**
  - A device that was off for more than seven changes of the key, if the server was new or has lost its data meanwhile.
  - A device whose connection nobody has brought within 20 minutes, if somebody was removed meanwhile. The list for the next name of the space is then signed without it.
  - A new device that lacks part of the log, because the owner who invited it was behind.
  - A new device does not get names and connections again that changed before it was on the list.
- **For U2:** the used storage is only as new as the last connection, and the last contact is forgotten when the broker starts again.
- **A computer of an owner that was removed from the space** asks with refused lists every 15 minutes, until the server is removed.
- **Limits of the key that all owners have:**
  - A former owner can sign until the new key is at the server, and again after the server has lost everything, until somebody has told it. If they are faster, they can close the name of the space or take everybody off the list. Then an owner removes the server and enters it again.
  - Only 32 owners get the key, and it can be replaced 63 times. After that, the server has to be removed and entered again.
  - If the only person who has the key is removed before anybody else has got it, nobody can tell the server anything. The same way helps. What is under the old names is deleted after 30 days.
  - Whoever has the code of the server from its operator has the secret key of the account too. They can use up what the account may store, but cannot sign for a space that the server knows.
  - If only owners who have just joined are on, the server helps a new space name or a new device only after up to a day. Until then, devices exchange everything directly.
  - Each time a server is entered again, it has to remember one more first key, at most 1,024 for an account.
