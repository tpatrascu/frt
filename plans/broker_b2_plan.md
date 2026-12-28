# Implementation plan: broker, step B2

- **Specification:** [broker](../specs/frt_broker.md), sections [2](../specs/frt_broker.md#2-what-it-does-and-does-not-do), [3](../specs/frt_broker.md#3-packages), [4.1](../specs/frt_broker.md#41-one-record), [4.3](../specs/frt_broker.md#43-passing-on-and-revoking) and step B2 of its [order of work](../specs/frt_broker.md#8-order-of-work). Part of step 1 of the [runtime design](../specs/frt_design_v1.md#13-order-of-work)
- **Depends on:** B1 ([results](sandbox_broker_b1_results.md)). No change in fdb or `frt-sandbox`. Small additions to `frt-ipc`, `frt-store` and `frt-app-schema` ([phase E](#9-e--the-store-side))
- **Overlaps:** phase D of the [fdb improvements plan](improvements_for_fdb1_plan.md#5-d--replace-the-store-process-with-b3) changes `serve.rs` and `store_host.rs` too. Land B2 first, or rebase D onto it
- **Results:** record them in `broker_b2_results.md` in this directory
- **Waiting on you:** decisions D1 to D11 ([section 4](#4-decisions))

## 1. Goal

Install signed packages, keep grants in one file, and revoke them so that nothing derived from them stays open.

**Done when**

- changing any one byte of a package, cutting it short or appending to it prevents its installation, and leaves nothing under `apps/` and no change in the state,
- after revoking a grant, every channel derived from it is closed, including those of grants passed on from it. The store holds no rights for it, and new requests get `Denied`. This also holds after a crash at any step of the revocation and a restart,
- grants, installed apps and the user's choices survive a restart, written as one file that is never half old and half new,
- hostile packages (paths, sizes, manifests, versions, keys) are refused before anything runs or any database changes,
- an update with the same key and a higher version is installed without asking if its needs did not grow, and waits for acceptance if they did,
- the B1 gates still hold: idle broker and processes wake up 0 times, an honest app's broker replies stay under 5 ms, 0 scopes are left over,
- every planted mistake of [phase G](#11-g--end-to-end-tests-and-planted-mistakes) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Package file format, BLAKE3 hashes, Ed25519 signature, safe unpacking | Compression, delta updates | Not in V1 |
| Strict manifest parser with all sections of [3.1](../specs/frt_broker.md#31-content) | Interfaces, connectors and 3D: parsed, but a package that *needs* them is refused | B5, B6, with the GPU process |
| Offer and accept as a library API, with all data the installation page shows | Drawing the page, reach of data | UI service, B4 |
| Updates: same key, higher version, needs compared | Schema switches and `migrations/` | Store S3 |
| Grant tree with revoking and expiry, capability table | `PassOn`, app-to-app channels, buffers | B5 |
| One state file, crash-safe, reconciled with every store at start | Window layout (field reserved) | UI service |
| Apps started from their package folder | Freezing, limits per app, restart after crashes, stores started on demand | B3 |
| A library to pack and sign packages, for tests | `frt build`, creating and backing up the publisher's key | App A2 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Package format, packing, signing and verifying (`frt-package`) | |
| **B** | Manifest parser and the grammar of needs | |
| **C** | Safe unpacking into `apps/<hash>/` | A |
| **D** | State file and grant table | |
| **E** | Store side: schema from the package, check without changes, several apps, revoke | |
| **F** | Broker: offer, accept, update, remove, revoke, reconcile, start apps | A to E |
| **G** | End-to-end tests, crash tests and planted mistakes | F |
| **H** | Measurements and decision | G |

## 2. What was checked beforehand

I read the code at `41d12c0`.

| Fact | Consequence |
| --- | --- |
| **`ed25519-dalek 3.0.0`, `blake3 1.8.9` and `getrandom 0.4.4` are already in `Cargo.lock`** (used by `frt-sync` and `frt-ipc-gen`). `toml`, `tar`, `zip`, `serde` parsers for these, `rand` and `proptest` are not | B2 needs **zero new crates** ([D1 to D3](#4-decisions)). Random tests use a seeded generator of our own, as in `frt-sim` |
| **Generated IDL records have `encode_for`, `decode_for`, `bytes32`, events and `handle<file>`, and `frt_ipc::Encoder::with_max_bytes` works without a channel.** `frt_ipc::decode` enforces the 64 KiB `MAX_PAYLOAD_BYTES` cap and `MAX_DEPTH = 8` | The package index and state file use our own wire format with `bytes32` for keys/hashes/IDs, decoding via `Decoder::new` + `HandleCursor` + `decode_for` + `finish()` so > 64 KiB payloads work ([D1](#4-decisions), [D5](#4-decisions)) |
| **A message has at most 64 KiB** | `schema.sql` and `queries.sql` go to the store and checker as read-only file handles (`O_RDONLY \| O_NOFOLLOW \| O_CLOEXEC`), not inside messages. The broker end of a channel refuses handles (`SO_PASSRIGHTS = 0`), the store/checker end accepts them |
| **`MountLayout::AppPackage` and `MountLayout::AppBinary` exist; `Profile::Store` requires `MountLayout::Store` with an existing `db_dir`** ([bwrap.rs](../crates/frt-sandbox/src/bwrap.rs)) | Apps start from `apps/<hash>/` and `frt-store-host --check` runs in `Profile::App` + `MountLayout::AppBinary` (stricter 54-call sandbox, no database dir), needing **zero changes to `frt-sandbox`** ([D7](#4-decisions)) |
| **`frt-store` has `install`, `open_app`, `change_grant`, `remove` and `grant_of`.** `install` removes the app again if a query, statement or index fails. `open_app` shares `Arc<Shared>` per `AppId`. `Store` already has a private `fn apps(&self)` helper; `frt_apps` is read only inside [own.rs](../crates/frt-store/src/own.rs) | Add `Store::installed_apps()`. Live updates can open a new `Arc<App>` for v2 while running v1 channels keep their own `Arc<App>` and still revoke together |
| **`frt-app-macros` depends on `frt-app-schema` specifically to stay free of `fdb` and `frt-sync`.** The test helper `store_schema` in [same_as_store.rs](../crates/frt-app-schema/tests/same_as_store.rs) panics on several `Value` defaults and clamps unbounded `VARCHAR` to `1_000` | Keep `store_schema()` behind an optional `store` feature in `frt-app-schema` (or in `frt-store`), make it fallible for every column type and default, and check narrowed grants in `frt-app-schema` ([phase E](#9-e--the-store-side)) |
| **`ServiceHandle::add_channel` in [loop.rs](../crates/frt-ipc/src/loop.rs) defers registration via `ServiceCmd::AddChannel`** until after the `recv_into` drain loop | Add synchronous `ServiceContext::add_channel` so `AddApp` followed by `Remove` in the same `epoll` tick cannot leave a revoked socket open |
| **The store host has a fixed schema and one fixed app,** and [serve.rs](../crates/frt-broker/src/serve.rs) grants from a `HashSet<String>` per app | Both are replaced. Grants have exactly one place where they are checked |
| **The store host answers database calls on its service thread** | A `Remove` waits for queued calls on that thread, bounded per query (2 s by default). [Section 14](#14-main-risks) |

**Not checked:** the time of `fsync` on this disk for state writes and large multi-file packages (measured in [H](#12-h--measure-and-decide)), and whether the static check of `frt-app-schema` refuses exactly what fdb refuses under a narrowed grant beyond the existing `FAIL_LATER` cases (compared in [E](#9-e--the-store-side)).

## 3. Structure

```text
frt/crates/
  frt-package/                 trusted, used by the broker (blake3, ed25519-dalek, getrandom, frt-ipc, libc)
    interfaces/package.frt     PackageIndex record (uses bytes32 for publisher and hashes)
    src/index.rs               encode, decode (via Decoder::new), limits
    src/path.rs                rules for names in a package
    src/manifest.rs            strict TOML subset, sections of the spec, grammar of needs
    src/verify.rs              one pass over the file: signature, then hash of every entry
    src/unpack.rs              staging folder, component-wise openat(O_NOFOLLOW), fchmod, rename, safe rm
    src/pack.rs                builder and signing, for tests now and `frt build` later
    tests/hostile.rs  tests/flip.rs  tests/manifest.rs
  frt-ipc/src/loop.rs          + ServiceContext::add_channel()
  frt-broker/
    interfaces/broker.frt      replaces b1.frt: Broker @2, StoreControl @1, Database @1, BrokerState
    src/state.rs               the state file + exclusive broker/lock
    src/grants.rs              grant tree, expiry, capability table
    src/install.rs             offer, accept, update, remove (serialized off the epoll thread)
    src/reconcile.rs           store rights = active grants, at every start
    src/serve.rs               epoll loop: asks only the grant table, never blocks on disk/systemd
    src/store_host.rs          schema from the package, several apps, per-channel Arc<App>, --check
    src/queries_file.rs        parser of queries.sql, used only inside the store/checker sandbox
    tests/b2.rs  tests/b2_crash.rs
  frt-store/src/store.rs       + Store::installed_apps()
  frt-app-schema/src/          + narrowed-grant static check (queries, DML, indexes, full-schema WHERE);
                                 optional-feature (or frt-store) fallible store_schema()
```

**The package file.** The spec's folder `tasks.frt/` travels as one file:

```text
0      magic "FRTPKG\0\1"                        8 bytes
8      length of the index, u32 little-endian    at most 4 MiB
12     index: PackageIndex in our wire format    format, publisher key (bytes32), entries (path, size, BLAKE3)
       signature: Ed25519, 64 bytes              over "frt-package-v1\0" + index bytes
       contents of every entry, in index order   no padding
       nothing may follow
```

Entry 0 is always `manifest.toml`. The other entries are sorted by their bytes, without duplicates. There are only regular files. Folders follow from the paths, and links, devices and modes cannot be expressed. The broker decides the modes itself: `0555` for `bin/app` and folders, `0444` for everything else.

**Home folder,** as in [section 2 of the spec](../specs/frt_broker.md#2-what-it-does-and-does-not-do):

```text
~/.local/share/frt/              0700
  broker/                        0700
    lock                         exclusive flock held while the broker runs
    state                        0600, one file, at most 1 MiB
    state.new                    0600, only while writing
  apps/                          0700
    <BLAKE3 of the index>/       0555, read-only package folder
    .staging-<random>/           0700, only during an offer, deleted at every start
  databases/<id>/                0700, id = BLAKE3 of (publisher key, app name, database name)
    schema.sql                   0444, copy of the defining schema (survives defining-app removal)
    ...                          fdb database files
```

**Installing a package that defines a new database:**

```mermaid
sequenceDiagram
    participant U as Caller
    participant B as Broker (worker)
    participant C as Checker (store host --check, Profile::App)
    participant S as Store
    U->>B: offer(file)
    B->>B: verify index, signature, manifest, stream-unpack to staging
    B->>C: Check(schema, queries, db_name, grant)
    C-->>B: Ok or Refused(reason)
    B-->>U: Offer (everything the page shows)
    U->>B: accept(offer, choices)
    B->>B: state write 1: app number, database (device_key, schema_hash), publisher
    B->>B: write databases/id/schema.sql (0444), rename staging to apps/hash
    B->>S: start store, Open(schema, device_key)
    B->>S: Install(app, grant, queries, db_name)
    S-->>B: Ok
    B->>B: state write 2: app installed, grant active
```

## 4. Decisions

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Our own archive format with the signed index at the front**, uncompressed, using `bytes32` for keys and hashes ([section 3](#3-structure)) | The broker checks the signature before it writes a single byte, and checks each file while writing it. The format cannot express links, special files or modes. It needs no parser for an outside format | `tar` or `zip` plus a separate signature: a new crate in the broker and a hostile-format parser that must refuse links |
| **D2** | **BLAKE3 for each file, Ed25519 (`verify_strict` + canonical non-weak public key check) over the index** | Both are in `Cargo.lock` and match `frt-sync`'s strict verification rules. The folder name is the BLAKE3 of the index, which covers every file | SHA-256 (`sha2` is also in `Cargo.lock`), slower and no gain |
| **D3** | **A strict TOML subset written by hand** in `frt-package`, about 400 lines: tables (including two-level `[database.<name>]`), arrays of tables (`[[provides]]`, `[[wants]]`, `[[outside]]`), strings, whole numbers, booleans, string arrays, comments. Dotted keys (`a.b = 1`) and unknown keys/sections are refused | The spec allows the broker only the manifest parser and its own messages. The `toml` crate brings `serde`, `toml_edit`, `winnow` and more into the most trusted process | Use the `toml` crate |
| **D4** | **Needs name tables and columns**, and the build tool writes them: `"read tasks(space, id, title, done) where not archived"`, `"update tasks(title, done)"`, `"delete tasks"`. The broker reads verb, table and columns. It hands the condition after `where` to the store without reading it, and the store checks it. On update, any change between two non-identical `where` conditions counts as grown | The store needs exactly these details for its grant. The broker never parses SQL, so it cannot prove a different `where` condition is narrower | Coarse needs like `"read tasks"` as in the spec, with the columns worked out by the store from the queries. Then the user would accept something that becomes concrete only later |
| **D5** | **The state file is a `BrokerState` record in our wire format** (`bytes32`, depth <= 8, decoded with `Decoder::new`), framed with magic, format number, length and BLAKE3 over header + payload. Written as `state.new` (`0600`), `fdatasync`, `rename`, `fsync` of the folder, guarded by `broker/lock` (`flock`) | Reuses the hardened IPC decoder without hitting `frt_ipc::decode`'s 64 KiB cap. A damaged file is refused, a crash leaves old or new, and two brokers cannot race on the same home folder | TOML or JSON: a second parser, or a new crate |
| **D6** | **The broker keeps the user's choices** (spaces, accepted optional items, expiry) **and a read-only `databases/<id>/schema.sql` per database,** computing the store grant from manifest + choices (or from the stored narrowed table grants for a `PassedOnBy` grant). The database keeps the grant fdb enforces. **At every start,** overdue grants are expired first, then each store is reconciled to match active grants (`Remove`, `Install`, `ChangeGrant`, `OpenApp`) | One rule repairs every crash during installation, update, removal and revocation; removing the defining app never loses `schema.sql`, and passed-on grants are not clobbered on restart | Store only `apps/<hash>/schema.sql` (lost when the defining app is removed) or omit narrowed grants on `PassedOnBy`. [4.1](../specs/frt_broker.md#41-one-record) gets one sentence about the choices |
| **D7** | **The check before acceptance is static,** with `frt-app-schema` in a short-lived sandboxed `frt-store-host --check` running under **`Profile::App` + `MountLayout::AppBinary`**. No database is touched and `frt-sandbox` is unchanged. Row `where` conditions are checked against the **full** schema; queries, DML and indexes are checked against separate `read`/`insert`/`update`/`delete` rights. `store_schema()` stays out of `frt-app-schema`'s default dependencies | [3.2](../specs/frt_broker.md#32-installing-and-updating) step 4: until acceptance no database changes. `Profile::App` is tighter than `Profile::Store` and needs no `/db`. Hidden filter columns (`where not archived`) exist in the full schema, and `frt-app-macros` stays free of `fdb`/`frt-sync` | Run `--check` in `Profile::Store` (requires changing `frt-sandbox` and grants unneeded syscalls) or install into the database and remove it again |
| **D8** | **At most one database grant per app and database in B2.** A grant passed on to an app that already has one there is refused until B5 decides how two grants combine | The store keeps one grant per app. Merging conditions with `OR` belongs to B5 | Merge in B2. The tree and its revoking are built and tested anyway, with passed-on grants written directly into the table (carrying their narrowed `TableGrant`s) |
| **D9** | **The B1 `FixedConfig` stays for the sandbox tests, but only fills an in-memory grant table.** `serve.rs` asks only that table | `frt-escape` needs a link in `/app` and extra mounts, which packages refuse on purpose. One check for grants, whatever filled the table | Move all B1 tests onto packages and add test-only exceptions to the package rules |
| **D10** | **Stores of installed databases start with the broker.** Each database gets its own random `DeviceKey` persisted in `BrokerState`, and `StoreControl` supports initial space/role setup. A store for a new database starts at its first installation. An update that changes `schema.sql` is refused | Starting on demand and stopping after idle time are B3. Schema switches are S3. `frt-store` requires a unique `DeviceKey` per database and a space role before any app can commit changes | Build on-demand start and schema switches now, or hardcode a shared `DeviceKey`/space as in B1 |
| **D11** | **App numbers are counted up, never reused,** and kept after removal, so a reinstalled app gets its old number. **Database folders are named after their identity,** so a reinstalled app finds its data | Changes record the app. Data belongs to the database and stays when an app is removed | Hash the app identity into the number: no table needed, but collisions must be argued away |

## 5. A — Package format, signing and verification

1. Create `crates/frt-package`. Define `PackageIndex { format: u16, publisher: bytes32, entries: [Entry { path: text, size: u64, hash: bytes32 }] }` in `interfaces/package.frt`. Decode using `Decoder::new` + `HandleCursor` + `PackageIndex::decode_for(1, &mut dec)` + `dec.finish()` (bypassing `frt_ipc::decode`'s 64 KiB cap while still enforcing zero trailing bytes and `MAX_DEPTH`). Require `format == 1`.
2. Write `path.rs`. A path is UTF-8, at most 240 bytes and 12 levels deep. Components are separated by `/` and are not empty, `.` or `..`. Refuse NUL, control characters and `\`. Allowed paths:
   - exact depth-1 files: `manifest.toml`, `schema.sql`, `queries.sql`,
   - under `bin/`: only the exact path `bin/app` (must be present),
   - under `migrations/`, `interfaces/`, `assets/`: depth >= 2.
   Entry 0 must be `manifest.toml`; entries `1..` must be strictly ascending by bytes (no duplicates, no second `manifest.toml`). No file may also be a folder of another path (`assets/a` and `assets/a/b`) — check every parent directory prefix against the full set of file paths (not only adjacent sorted entries, since ASCII `'-'` and `'.'` sort before `'/'`).
3. Write limits: at most 20,000 entries, 1 GiB in total (a setting, summed with `checked_add` so `u64` cannot wrap), 64 KiB for `manifest.toml`, 1 MiB each for `schema.sql` and `queries.sql` — all checked from the index before reading any entry body.
4. Write `verify.rs` as one pass over an open file:
   1. read magic, index length, index and signature, all with upper bounds,
   2. decode the index, check limits and paths,
   3. validate `publisher` as a canonical non-weak Ed25519 key (`!vk.is_weak()`, matching `frt-sync`) and check the signature with `verify_strict` over `"frt-package-v1\0" + index bytes`,
   4. read the `manifest.toml` entry (already bounded <= 64 KiB), compare its BLAKE3 hash, and hand its bytes to the caller,
   5. stream every other entry in fixed-size chunks (e.g. 64 KiB) from the same open file simultaneously into BLAKE3 and the sink — never allocating `entry.size` bytes and never re-reading the source file (preventing TOCTOU). On a wrong hash or short read, stop and report the path,
   6. require EOF exactly after the last entry.
   The caller can refuse after step 4 (wrong identity, lower version) before anything large is written.
5. Write `pack.rs`: from a folder and a signing key to a package file. It refuses links, special files and paths that `path.rs` refuses, so a valid source folder always gives a valid package.

**Exit check.** Packing and verifying round-trips. For a 4 KiB package, **every** single-byte change and every shorter length is refused, and so is one appended byte. A package with an index from one valid package and contents from another is refused, as is a valid package re-signed with another key while the manifest names the first, or a package with non-adjacent prefix collision (`assets/a`, `assets/a-file`, `assets/a/b`) or `schema.sql/evil`. Seeded random index bytes (100,000 cases) never panic and never pass.

## 6. B — Manifest

1. Write the TOML subset ([D3](#4-decisions)). Strings use `"` with the escapes `\" \\ \n \t \uXXXX`. Numbers are decimal and not negative. Arrays contain strings and may span lines and end with a comma. Allow standard `[section]`, two-level `[database.<name>]`, and `[[provides]]` / `[[wants]]` / `[[outside]]` table headers. Refuse inline tables, dotted keys (`a.b = 1`), floats, dates, literal and multi-line strings, duplicate keys and duplicate tables.
2. Map it onto the sections of [3.1](../specs/frt_broker.md#31-content):
   - `[app]`: `name` (1 to 64 printable characters; refuse `/`, control chars, Unicode bidi/format chars and leading/trailing spaces), `publisher` (`ed25519:` and 64 lowercase hex digits), `version` (whole number, at least 1), `runtime` (must be 1),
   - `[database.<name>]`: `<name>` is 1 to 64 ASCII `[a-z0-9_-]`; exactly one of `defines = "schema.sql"` (at most one defining database per package in B2, requiring `schema.sql` in the package) and `uses = "ed25519:<hex>/<app name>/<db name>"`, then `needs` and `optional`,
   - `[[provides]]`, `[[wants]]` with `interface` and `optional`, `[rights]` with `needs` and `optional` from `3d`, `notifications`, `jit`, `background`, and `[[outside]]` with `server` and `optional`.
3. Parse needs ([D4](#4-decisions)): lowercase `read`, `insert` and `update` with a non-empty list of unique column names, `delete` without one, `own queries` alone. Only `read` may have a non-empty `where <expr>`. Within `needs`, each table has at most one `read`, `insert`, `update` and `delete`; any `insert`/`update`/`delete` requires `read` on that table. Optional items on a table already in `needs` may add columns or `insert`/`update`/`delete` when accepted, never widen an existing `where` clause. Turn `needs` + accepted optional items into the store's `TableGrant` list.
4. Define update need comparison: needs **grew** if the new version adds a database, adds a table/column/`delete`/`own queries`, adds a needed right/interface/connector, removes a `where` condition, or changes a `where` condition from `Some(a)` to any `Some(b)` where `a != b`. Needs **narrowed** if nothing grew and at least one database, table, column, `delete` or right was dropped or a `where` condition was added (`None -> Some`).
5. Report what this runtime cannot give yet (interfaces, connectors, 3D, notifications, background, own queries). A needed one stops the installation with a reason. An optional one is shown as not available.

**Exit check.** Golden manifests pass, including the spec's example in the syntax of D4. Each refused form (including dotted keys, uppercase hex, `/` or bidi chars in `name`, empty column lists, duplicate verbs, empty `where`, and `where` widening on update) has a test with a readable error that names the line. Seeded random text and random changes of valid manifests (100,000 cases) never panic.

## 7. C — Unpacking

1. Create `apps/.staging-<random>` (random bytes from `getrandom`) with mode `0700` on the same file system as `apps/` (`0700`). Walk every directory component one by one with `mkdirat` + `openat(..., O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` and create files with `openat(O_CREAT | O_EXCL | O_NOFOLLOW | O_WRONLY | O_CLOEXEC)` relative to the immediate parent folder FD, so neither leaf nor intermediate symlinks can be followed.
2. Stream each entry from `verify.rs` step 5 straight into its file. A wrong hash, a full disk or any error removes the whole staging folder.
3. Set modes via `fchmod` (files first: `0555` for `bin/app`, `0444` for everything else; directories bottom-up to `0555`, staging root last). Batch-sync files (`fdatasync`) and directories (`fsync`).
4. On acceptance, rename the staging folder to `apps/<hash>`. If `rename` fails with `EEXIST` or `ENOTEMPTY`, `apps/<hash>` already exists with identical contents by construction, so delete the staging folder. `fsync` `apps/`.
5. Write a dedicated `remove_readonly_tree` helper that walks top-down `chmod 0700` on directories before unlinking (since Linux returns `EACCES` when unlinking inside `0555` directories). Use it on unpack failure, `decline`, and at every broker start to delete `.staging-*` and every `apps/<hash>` that no installed version refers to.

**Exit check.** A symlink planted at a leaf file OR at an intermediate directory (`bin -> /tmp/...`) in a staging folder is not followed. Every failure leaves no staging folder (even after partial `chmod`). The installed folder and its files cannot be written by the user's own processes without `chmod`, `remove_readonly_tree` deletes them cleanly, and the app sees them read-only at `/app`.

## 8. D — State file and grant table

1. Define `BrokerState` in `interfaces/broker.frt` (using `bytes32` for keys, hashes and database IDs; wire nesting depth <= 8): generation, next app number, next grant number, known publishers with the time first seen, apps (number, publisher, name, current hash and version when installed, removed flag — no `waiting` version since offers are not stored), databases (id, defining app, name, `device_key: bytes32`, `schema_hash: bytes32`), grants and an empty `layout`.
2. A grant is `{ id, holder, object, from, until, choices }`, as in [4.1](../specs/frt_broker.md#41-one-record). `object` has only `Database(id)` in B2. `from` is `Install`, `Prompt`, `Picked` or `PassedOnBy(id)`. `until` is `Revoked`, `Date(unix_secs)`, `AppCloses` or `Once`. `choices` holds spaces (all or a list), accepted optional items, and for `PassedOnBy` grants the explicit narrowed `TableGrant` list (so `reconcile` never overwrites a narrowed passed-on grant from the recipient's manifest).
3. Write `state.rs` ([D5](#4-decisions)). At `Broker::open`, acquire an exclusive non-blocking `flock(LOCK_EX | LOCK_NB)` on `broker/lock` (refusing startup if another broker holds it). Loading checks magic, format, length, BLAKE3 over header + payload, and exact EOF via `Decoder::new` + `decode_for` + `finish()`. Only `ENOENT` starts fresh; a 0-byte or damaged file refuses startup, says why, and is never overwritten. A leftover `state.new` is deleted. Writes write `state.new` (`0600`), `fdatasync`, `rename`, `fsync(broker/)` on the serialized management worker, never on the `epoll` thread, incrementing `generation` on every write.
4. Write `grants.rs`:
   - revoking a grant removes it and every grant passed on from it, directly or not. A child's number is always larger than its parent's, so there are no cycles,
   - at most one database grant per app and database ([D8](#4-decisions)),
   - a grant whose `Date` has passed counts as revoked at loading and when the timer fires; an `AppCloses` grant is revoked when the holder's broker channel closes and at every broker start; `Once` is not issued in B2 (if present, revoked on first `Granted` reply),
   - the capability table maps a grant to its open channels (store, number). Revoking returns them.
5. Add one `timerfd` to the broker's `epoll` set, armed only for the nearest future `Date` expiry (`CLOCK_REALTIME`, `TFD_TIMER_ABSTIME`, `TFD_TIMER_CANCEL_ON_SET`) and disarmed when there is none. Never pass `0` to `TFD_TIMER_ABSTIME` (already-due grants expire immediately instead of disarming). When `read(timerfd)` returns `ECANCELED` after a wall-clock jump, re-evaluate all `Date` expiries against `SystemTime::now()` and re-arm.

**Exit check.** Seeded random sequences of grant, pass on, revoke, expire (`Date` and `AppCloses`) and restart (10,000 runs) always agree with a simple reference model. A state write stopped after any number of bytes (test hook) leaves the old state loadable. One changed byte in `state` (header, payload or hash) or a truncated 0-byte `state` refuses the start and leaves the file unchanged. A second `Broker::open` on the same home folder is refused by `broker/lock`. An idle broker with a grant that expires in one hour wakes up 0 times.

## 9. E — The store side

1. **`queries.sql`.** Define the format that the build tool will write (A2) and parse it only inside the store/checker sandbox:
   ```sql
   -- frt queries 1
   -- database tasks
   -- query 0: uint64
   SELECT id, title, done FROM tasks WHERE space = $1 ORDER BY id;
   -- query 1:
   SELECT space, id, name FROM lists ORDER BY space, id;
   -- live 0: uint64
   SELECT id, title FROM tasks WHERE space = $1;
   -- statement 0: bool, uint64, uint64
   UPDATE tasks SET done = $1 WHERE space = $2 AND id = $3;
   -- index tasks(title)
   ```
   `-- database <name>` scopes the queries, statements and indexes that follow (optional when the package declares only one database; required when it declares more than one). `-- live N:` is a query that the app can follow ([added with S2](store_s2_results.md#d--regions-and-channels)). Numbers start at 0 per database and kind, and have no gaps. Parameter types cover all 9 `ColumnType`s (`bool`, `int32`, `int64`, `uint64`, `float32`, `float64`, `timestamp`, `text(N)`, `bytes(N)` with `N > 0`), with empty list after `:` for 0 parameters. Enforce caps (at most 1,000 queries, 1,000 statements, 64 parameters per query, 16 KiB per SQL item) and validate each body as one SQL statement so a `--` line inside a string literal cannot confuse parsing. Feed the parser seeded random input (100,000 cases).
2. **`frt-app-schema` and `store_schema`.**
   - Move `store_schema` out of the test into a fallible library function behind an optional `store` feature of `frt-app-schema` (or in `frt-store`), keeping `frt-app-schema`'s default dependencies (`fdb-query`, `sqlparser`) untouched so `frt-app-macros` never pulls in `fdb` or `frt-sync`. Handle all `ColumnType`s and `Value` defaults without panicking or clamping unbounded `VARCHAR` to `1_000`.
   - Add static checking against a grant in `frt-app-schema`:
     - validate the grant itself (tables/columns exist, primary key in `read`, `insert`/`update` subset of `read`, no key columns in `update`, non-defaulted columns present in `insert`), and type-check each table's `where` condition against the **full** table schema (so hidden filter columns like `archived` work),
     - check each query against the `read`-narrowed schema, accepting `FdbError::ViewNotIncremental` for one-off queries (`ORDER BY` without `LIMIT`) and enforcing exact `$1..$N` parameter use,
     - check each DML statement against separate `read`/`insert`/`update`/`delete` rights (catching `UPDATE` on read-only columns, `DELETE` when `delete = false`, and `INSERT` without column list when `insert != read`),
     - check each index against `read`, `indexable`, and `limits.indexes`.
   - Extend `same_as_store.rs` with narrowed grants: static check and fdb must agree on every case (accounting for the existing `FAIL_LATER` category where `LocalQuery::new` rejects runtime type errors statically).
3. **`frt-store-host --check`.** Runs in **`Profile::App`** with **`MountLayout::AppBinary`** (no database dir, no `frt-sandbox` changes, 54-call allowlist). Handles one synchronous call on FD 3 without spawning `ServiceLoop`: `Check(schema: handle<file>, queries: handle<file>?, db_name: text, grant: StoreGrant) -> Ok | Refused(reason)`. Reads each file handle with an explicit `<= 1 MiB` bound and exits when done.
4. **`frt-ipc` + `frt-store-host --serve`** (`StoreControl @1`, `Database @1`):
   - Add synchronous `ServiceContext::add_channel(&mut self, socket: Socket, mode: ChannelMode) -> ChannelId` in `frt-ipc/src/loop.rs` so `AddApp` registers app sockets immediately in `channels` (preventing a same-tick `AddApp` + `Remove` race from leaving a socket open). Set `allow_send_handles = false` on the store's control socket to match `SO_PASSRIGHTS = 0`.
   - `Open(schema: handle<file>, device_key: bytes32)` comes first, then `Store::open` with the converted schema and `Identity { device: device_key, person }`.
   - `CreateSpace(space: u64)` and `SetRole(space: u64, role: u8?)` set up local spaces/roles without hardcoded B1 setup.
   - `Apps() -> [AppGrant]` lists installed apps and their grants, from the new `Store::installed_apps()`.
   - `Install(app, grant, queries: handle<file>?, db_name)`, `ChangeGrant(app, grant)` and `OpenApp(app, queries: handle<file>?, db_name)`: `OpenApp` stores a new `Arc<App>` as the app's current handle while already-open channels keep their own `Arc<App>` (all sharing `Arc<Shared>` in `frt-store`, so `ChangeGrant` and `Remove` revoke both old and new immediately).
   - `AddApp(app, grant_id, number, channel) -> Ok | Denied` attaches `app`'s current `Arc<App>` synchronously via `ServiceContext::add_channel`, and emits `event ChannelClosed(number)` when a channel closes.
   - `Remove(app) -> Removed(channels: u32)`: stop dispatching calls on `app`'s channels, call `Store::remove`, drop `app`'s `Arc<App>` handles, close every channel of `app` synchronously, then reply.
   - Add `Revoked` to `Database::Query` and `Database::Submit` replies (mapped from `Answer::Revoked`) while keeping `Broker @2` backwards-compatible with B1's `Broker @1` (`event Revoked(grant: u64) @since 2`).
5. Profile the store host and `--check` with `strace -f -c` again. B2 needs no new system call in `Profile::Store` or `Profile::App`. Every test checks 0 refused calls of the store.

**Exit check.** A store opened from a `schema.sql` serves the B1 queries with the same results as the fixed B1 schema. `Check` accepts `where not archived` when `archived` is hidden, accepts one-off `ORDER BY` queries, and refuses a query on a column without a `read` right, an `UPDATE` on a read-only column, a condition that does not type-check and one index too many. `Remove` closes all channels of the app (including one added in the same batch) and leaves other apps working.

## 10. F — Broker: offer, accept, update, remove, revoke

All broker management operations (`accept`, silent `update`, `remove_app`, `revoke`, `start_app`) serialize through one management worker off the `epoll` thread, advancing `BrokerState.generation` monotonically. The `epoll` thread never runs `systemd-run`, `systemctl`, `fsync` or blocking store RPCs — it only multiplexes channels, `timerfd`, seccomp listeners and in-memory grant lookups.

1. **`Broker::open(home, paths)`:** acquire `broker/lock`, run B1 startup checks, load `BrokerState`, expire overdue `Date` grants and any `AppCloses` grants (persisting state if any expired), clean up `.staging-*` and unreferenced `apps/<hash>` using `remove_readonly_tree` ([C step 5](#7-c--unpacking)), start a store for each database, call `Open(databases/<id>/schema.sql, device_key)` (opening a fresh `O_RDONLY | O_NOFOLLOW | O_CLOEXEC` FD each time), then **reconcile** ([D6](#4-decisions)):
   - `Remove` every app in `Store::installed_apps()` without an active grant for that database,
   - for every active grant on that database: `Install` if absent from the store, `ChangeGrant` if its stored grant differs from the computed one, and `OpenApp` for every active grant (including those just repaired by `ChangeGrant`).
   Only then are app requests answered.
2. **`offer(file) -> Offer`,** on a worker thread so the `epoll` thread never waits. Verify and stream-unpack to staging. Check identity and version against the installed app. For each declared database, locate `schema.sql` (staging for `defines`, `databases/<id>/schema.sql` for `uses`; refuse if a `uses` database does not exist), compute the store grant from the manifest and default choices (or preserved choices on update), and run `--check`. The `Offer` contains everything for the page of [3.2](../specs/frt_broker.md#32-installing-and-updating): identity, version, whether the publisher is new on this device, databases with needs, optional items, items not available yet, for an update the old version and the needs that were added or dropped, and the result of the check. Offers are not stored. `decline` deletes the staging folder with `remove_readonly_tree`.
3. **`accept(offer, choices)`:** on the serialized management worker, in the order of the diagram in [section 3](#3-structure) (for a new defining database, generate a fresh random `DeviceKey` and write `databases/<id>/schema.sql` `0444`; for a grown-needs update, also `Remove` any dropped database, `ChangeGrant` + `OpenApp` on existing databases, and `Install` on newly added databases). If a step fails, undo what can be undone and report. If the broker crashes at any step, reconciling at the next start restores agreement between active grants and every store.
4. **Updates.** Same key and name and a higher version. For the defining app, `schema.sql` must be byte-identical to `databases/<id>/schema.sql` ([D10](#4-decisions)). Both silent and interactive updates run `--check` with the preserved user choices (spaces and still-valid accepted optional items) first. Equal or narrower needs (including unchanged `where` conditions) are applied without asking: rename staging to `apps/<hash>`, one state write, then `Remove` for any dropped database, `ChangeGrant` where narrower, and `OpenApp` with the new `queries.sql` so newly started processes use v2 queries immediately while any running v1 process keeps its mount and v1 `Arc<App>` (still seeing narrowed rights at once). Grown needs make an `Offer`, and the app keeps the old version until it is accepted. Another key with the same name is a different app.
5. **`remove_app(app)`:** serialized on the management worker: write state marking the app removed and dropping its grants (and any grants passed on from them), mark revoked in memory on the `epoll` thread, stop the app's scopes off the `epoll` thread, then send `Remove` to each affected store. `databases/<id>/` and `databases/<id>/schema.sql` stay.
6. **`revoke(grant)`:** mark the grant and its descendants as revoked in memory on the `epoll` thread at once, so every new request is denied immediately. On the management worker, write the state, send `Remove` for each affected app and database, and send `event Revoked(grant)` on the holder's broker channel (if negotiated version >= 2). Wait for `Remove` confirmations off the `epoll` thread; if a store has not confirmed after 5 s, stop its scope off the `epoll` thread, which closes every channel it holds, and report that.
7. **`RequestDatabase(name)`:** resolve `name` through the running process's launched manifest (or passed-on grant metadata), find the active grant, and send `AddApp` with a new channel number. When the store answers `Ok`, check the grant again. If it was revoked in the meantime, drop the app socket end and reply `Denied` (letting the store close its end). Otherwise reply `Granted`, record the channel in the capability table, and if `until == Once` revoke the grant. `ChannelClosed` removes the channel idempotently. When an app's broker channel closes, revoke any `AppCloses` grants it holds.
8. **`start_app(app)`:** spawn the app off the `epoll` thread with `MountLayout::AppPackage` on `apps/<current hash>`, `Profile::AppJit` only if the user accepted `jit`, default limits, then register its broker channel, launched package hash and seccomp listener on the `epoll` thread.
9. **`FixedConfig`** fills an in-memory grant table and is never written ([D9](#4-decisions)).

**Exit check.** The tests of [phase G](#11-g--end-to-end-tests-and-planted-mistakes) pass, and all B1 tests pass unchanged.

## 11. G — End-to-end tests and planted mistakes

1. **Installing** (`tests/b2.rs`): pack `frt-b1-app` with a manifest and `queries.sql` that give the B1 grant, including `where not archived`. Offer, accept, create space/role, start, request the database, query and submit. Hidden rows and columns stay hidden as in B1.
2. **Changed packages:** every byte of a small package, every shorter length, one appended byte. For a real package, 4,096 random positions plus every byte of header, index, signature and manifest. Contents from another validly signed package, another key, a weak/non-canonical key, a manifest naming another publisher. Each is refused, nothing is left under `apps/` except earlier installations, and `state` is byte for byte unchanged.
3. **Hostile packages:** `..`, absolute paths, empty components, NUL, `schema.sql/evil`, non-adjacent file-vs-folder prefix (`assets/a`, `assets/a-file`, `assets/a/b`), duplicate paths, a missing `bin/app`, too many entries, a total over the limit (including `u64` wrap), a size larger than the file, an unknown top-level name, a manifest with unknown or dotted keys, `/` or bidi chars in `name`, a needed connector or interface, `runtime = 2`, a query on a hidden column, an `UPDATE` on a read-only column.
4. **Updates:** same needs, installed silently (including updated `queries.sql`: running v1 keeps working while a newly started v2 calls its new query without a broker restart). Narrower needs: the running app gets `Revoked` for a dropped column; dropping a database removes rights and closes its channels. Grown needs (including widening or changing `where not archived` -> `where true`): the app stays on the old version until acceptance. Lower or equal version refused. Changed `schema.sql` refused. Same name with another key installs as a separate app.
5. **Revoking:** app A opens 3 database channels. A grant passed on from A's grant to app B (written into the table with narrowed rights, [D8](#4-decisions)) opens 2. App C has an unrelated grant. Revoking A's grant closes all 5 channels, and both apps see the channels end and their calls fail. The store holds no grant for A or B. New requests get `Denied`. A and B get `Revoked`. The capability table is empty for both grants. C keeps working. After a restart, all of this still holds.
6. **Races:** revoke while `AddApp` is on its way (a test hook delays the store's answer) — the app gets `Denied` and the store closes the channel. Send `AddApp` and `Remove` in the same batch on the store control channel — no socket stays open.
7. **Expiry:** a `Date` grant expiring in 1 s ends as if revoked. A `Date` or `AppCloses` grant that expired while the broker was down is revoked before the first request is answered. An `AppCloses` grant ends when the app closes its broker channel. `timerfd` `ECANCELED` and past-timestamp handling are unit tested.
8. **Crashes** (`tests/b2_crash.rs`): a test hook stops the broker at each step of offer, accept, update (including a grown-needs update adding a second database), reinstall of an existing `apps/<hash>`, remove and revoke, without cleanup, then everything is opened again. Each time, the store's rights equal the active grants, no staging folder or `state.new` remains, the state loads, and no process is left. Corrupt `state` (flipped byte or 0 bytes) refuses startup without modifying the file.
9. **Removing:** processes and rights end, the data stays. Restart the broker while the defining app is removed: a second app using that database still opens and queries it, and installing the defining app again gives the same app number and shows the old rows.

**Planted mistakes.** As in B1, each in its own copy with its own `CARGO_TARGET_DIR`, plus an unchanged control copy. Every one must fail the tests:

| # | Mistake |
| --- | --- |
| 1 | Accept any signature |
| 2 | Skip the hash of one entry (`bin/app`) |
| 3 | Accept bytes after the last entry |
| 4 | Accept a manifest whose publisher differs from the signing key |
| 5 | Accept an update with an equal or lower version |
| 6 | Treat the same name under another key as an update |
| 7 | Accept `..` in a path |
| 8 | Follow links while unpacking (drop `O_NOFOLLOW` on leaf or intermediate directory, or drop `O_EXCL`) |
| 9 | Leave the package folder writable |
| 10 | Write the state in place instead of `state.new` and `rename` |
| 11 | Revoke without the grants passed on from it |
| 12 | Remove the rights in the store but leave channels open (or defer `AddApp` behind `Remove`) |
| 13 | Close the channels but leave the rights in fdb |
| 14 | Keep granting from a cached grant after revoking |
| 15 | Forward an `AddApp` answer that arrives after revoking |
| 16 | Skip reconciling at start (or skip `OpenApp` after `ChangeGrant`) |
| 17 | Apply grown needs of an update without acceptance (including a widened `where` condition) |
| 18 | Honour a grant that expired while the broker was down |

**Exit check.** All tests pass, all 18 planted mistakes are caught, the control copy has 0 findings, and 0 scopes are left.

## 12. H — Measure and decide

On an idle computer, release build:

1. **Installing:** offer and accept for packages of 1, 10 and 100 MB (plus a multi-file package with 2,000 small assets to measure `fsync` scaling), median of 10, split into verifying and unpacking, `fsync`, checker and store installation.
2. **State write:** median and maximum of 100 writes.
3. **Revoking:** from `revoke` to the end of the last channel, median and maximum of 40.
4. **Honest app** broker latency during a 100 MB installation and during 100 revocations in a row.
5. **Start:** `Broker::open` with 50 installed apps and 5 databases, until the first request is answered.
6. **Idle:** 60 s with 5 installed apps, one running, and a grant expiring in one hour: 0 wakeups.
7. Write `broker_b2_results.md`. Update [frt_broker.md](../specs/frt_broker.md): the package file, `uses` syntax and the syntax of needs in 3.1, the choices and per-database schema copy in 4.1, the status line and appendix A.
8. **The design has to change before B3** if:
   - verifying and unpacking 100 MB takes more than **2 s**,
   - revoking takes more than **100 ms** median,
   - an honest app's broker reply is delayed by more than **5 ms**,
   - anything wakes up while idle,
   - any changed package installs.

## 13. Checks for every phase

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets -p frt-package
cargo test --locked -p frt-ipc -p frt-app-schema -p frt-store   # from E
cargo test --locked --all-targets -p frt-broker                # from E
```

- Run tests with `CARGO_TARGET_DIR=/var/tmp/frt/target`, as in B1.
- After every run, `systemctl --user list-units 'frt-*.scope'` shows no unit, and no temporary home folder is left.
- Each phase leaves everything passing and is one commit.

## 14. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| The static check and fdb disagree under a narrowed grant (beyond `FAIL_LATER`) | E, `same_as_store.rs` | Compare them case by case with separate `read`/`insert`/`update`/`delete` rights and full-schema `where` checks. If fdb refuses after acceptance, `Store::install` removes the app and `accept` fails with nothing left |
| Queued long calls on the store's `ServiceLoop` thread delay `Remove` (3+ slow 2 s queries can exceed the 5 s stop timeout on a shared store) | F, revoking | Bounded per query (2 s). The broker stops the store after 5 s; store S2 moves calls off the `ServiceLoop` thread |
| `fsync` makes revoking or many-file package unpacking slow | C, D, H | New requests are denied in memory on the `epoll` thread before the write. Batch writes before syncing and measure both in H |
| The build tool (A2) writes a manifest or `queries.sql` that the subset refuses | B, E | A2 writes only the subset, and golden tests share the examples |
| The package folder is read-only only for the sandbox. The user's own processes can `chmod` it | C | The spec gives the broker the user's rights, so this is outside the threat model. A later `frt verify` can hash it again |
| Large models make packages big without compression | A, H | Measured in H. Large objects of the store (S5) are the place for models |
| Phase D of the fdb improvements plan edits the same files | F | Land B2 first or rebase |
