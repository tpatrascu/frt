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
