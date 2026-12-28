# Implementation plan: large objects in the store

- **Specification:** [store](../specs/frt_store.md), section [9](../specs/frt_store.md#9-large-objects) and step S5 of its [order of work](../specs/frt_store.md#12-order-of-work)
- **Depends on:** [S2](store_s2_plan.md), complete, because of its channels (phase D). Rows of other devices: phase C of [Y3](sync_y3_plan.md). Importing a picked file: phase E of [B4](broker_b4_plan.md#9-e--picking-files), and until then a stand-in in the tests
- **Overlaps:** every other step in `frt-store`, so never at the same time as Y4, S3b, S4, Y5 or O3
- **Database:** the latest `main` of `fdb`. Nothing new is needed there
- **Results:** record them in `store_s5_results.md` in this directory
- **Decided:** nothing yet. D1 to D9 are proposals ([section 4](#4-decisions)). D3 changes what the spec says, and D4 closes a gap in it
- **Waiting on you:** D1 to D9

## 1. Goal

An app can keep a model of 20 GB next to its rows, and read any part of it without a copy and without loading the rest.

**Done when**

- a model of 20 GB opens on a computer with 16 GB of memory, and only the parts in use are read,
- an app cannot read a part without the right to a row that refers to it, and cannot find out that it exists,
- rows and the objects that they refer to appear together or not at all, also after a crash at any moment,
- a part that nobody refers to is gone after a day, and one that somebody refers to never is,
- commits of other apps stay below 8 ms p99 during an import of 20 GB,
- every planted mistake of [phase F](#10-f--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Raw objects and objects divided by the app | What a part means | The app |
| Rows of other devices that refer to objects, and parts that are missing | Loading them from other devices | [Y5](../specs/frt_sync.md#10-large-objects) |
| Picked files given by the broker | The dialog | [B4](broker_b4_plan.md#9-e--picking-files) |
| `row.model().open()` in the library for apps | Drawing them on the graphics card | U4 |
| Limit of 10 GiB per app, 10% of the disk free | Asking the user for more | B4 has the prompt for limits, the number is stored here |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Files and tables for objects, without apps | |
| **B** | The column type, references, rights | A |
| **C** | Adding, importing, limits | B |
| **D** | Reading, and the library for apps | B |
| **E** | Cleaning up | C |
| **F** | Random runs, crashes, hostile apps, planted mistakes | A to E |
| **G** | Measurements and decision | F |

## 2. What was checked beforehand

**A trial on the disk of this computer:** 4 GB in 512 parts of 8 MiB, in a group with a memory limit of 1 GB. That is a harder ratio than 20 GB with 16 GB of memory. One run each, and the file system is `ext4` in a virtual machine, so these are rough numbers.

| What | Result | Consequence |
| --- | --- | --- |
| Hash (BLAKE3) of 4 GB, one thread | 0.8 s | Not worth saving |
| **Writing, with `fsync` after each part** | **528 MB/s.** Of 7.8 s, 5.6 s are `fsync` | 20 GB in about 40 s, plus reading the source |
| Writing, with `fsync` after every 16 parts | 195 MB/s | No gain from collecting, at least with little memory. One `fsync` per part ([D5](#4-decisions)) |
| Opening and mapping all 512 parts | 50 ms | A model can be opened completely. 0.1 ms per part |
| Reading a part that is not in memory | 13 ms | Too long for a frame. The library reads ahead in a thread |
| The same, and checking its hash | 13.9 ms | Checking is almost free if the whole part is read anyway |
| **Reading all 4 GB once, mapped** | **722 MB/s. Own memory of the process: 0.2 MB** | The kernel throws the oldest pages away. The process did not reach its limit and was not ended |

**In the code and the rules**

| Fact | Consequence |
| --- | --- |
| The available memory that the broker watches counts pages of files as available | An app that has mapped 20 GB does not look like one that uses 20 GB |
| Own changes and those of other devices end in the same list of row changes (`RowChange`: before, after), before they are committed | References can be counted there, exactly, in the same transaction. No view is needed ([D3](#4-decisions)) |
| `ColumnType` knows only values, none of them refers to a file | A new type ([D1](#4-decisions)) |
| **Every member can write any 32 bytes into a row.** If the store looks up a hash wherever it lies, Bob could write the hash of a file from Ana's private space into a shared one. Ana's store would then hand it out | An object exists **per space** ([D4](#4-decisions)). The spec does not say this |
| If adding a part is faster when it exists already, an app learns that somebody has it | Skipping work, and counting less, only for what the app itself has added |
| The sandbox allows apps to map and read a received file. `fchmod` and `open` are not allowed, and there is no `/proc` | A read-only handle stays read-only. `frt-escape` checks it |
| `BufferPool` allows 32 buffers and 64 MiB per channel, and sealing works only after the app has unmapped its buffer | Four parts of 16 MiB on their way at the same time. That is enough |
| Deleting a file that somebody has mapped does no harm. Its space is free when the last one closes it | Cleaning up need not ask anybody |

**Not checked**

- Commits of fdb next to an import. Both use `fsync` on the same disk. Phase C begins with this trial, because it could change D5.
- 20 GB with 16 GB of memory itself. Phase G does it.
- `btrfs` and `xfs`, slow disks, a disk that is really full.
- 400,000 files, for example a game world with parts of 256 KiB.

## 3. Structure

```text
frt/crates/
  frt-store/src/
    objects/mod.rs     what the rest of the store uses
    objects/files.rs   writes, checks, opens and deletes files. Knows no tables
    objects/list.rs    the part list: read, write, check. Pure
    objects/refs.rs    counts references from row changes. Pure
    objects/add.rs     adding and importing, with limits
    objects/sweep.rs   cleaning up in short steps
  frt-store/interfaces/store.frt   new calls
  frt-app-schema/      the type OBJECT
  frt-app/src/object.rs            Object, Part, NewObject
  frt-sim/src/objects.rs           random runs, `--test objects`
  frt-sim/examples/object_times.rs measurements
```

```text
<database>/
  db/                  fdb, as before
  objects/
    3f/3f9a…           a part, or a long list. The name is its hash. Mode 0400
    new/1, 2, …        not finished. Deleted at the start
```

| Table (nobody but the store sees it) | Content |
| --- | --- |
| `frt_objects` | Space, hash of the list, size, number of parts, references, since when without one, whether complete here. Lists with up to 32 parts are in here too |
| `frt_parts` | Hash, size, how many objects use it, when it was last checked |
| `frt_object_use` | App, space, object, bytes that count for this app |

**A list** begins with the kind (raw or divided) and has 36 bytes per part: hash and size. Hashes of parts, lists and everything else are computed with different names (`BLAKE3_derive("frt v1 object part", …)`), so none can pass as another.

```mermaid
sequenceDiagram
    participant A as App
    participant S as Store
    participant F as objects/
    A->>S: NewBuffer, fill, AddPart(buffer)
    S->>S: seal, hash
    S->>F: new/7, fsync, rename to its hash
    A->>S: FinishObject -> number 3
    A->>S: Submit(row with object 3)
    S->>S: number 3 belongs to this app?
    S->>F: fsync of the folders that have changed
    S->>S: one transaction: rows, references, objects
    S-->>A: Saved
    A->>S: GetPart(table, key, column, 0)
    S->>S: read the row as this app
    S-->>A: handle, read-only
```

### 3.1 The calls

```text
interface Database @1 {                     // added to those of S2
  // Adding
  NewObject(kind: Raw|Divided)      -> New(number) | TooMany
  AddPart(object, buffer)           -> Ok(part) | TooLarge | DiskFull | LimitReached
  Import(given)                     -> New(number) | Gone     // from B4: GiveFile
  FinishObject(object)              -> Finished(size, parts) | Empty
  Discard(object)
  event Importing(object, done, total)            @coalesce
  event Imported(object, Finished|Failed(reason))

  // Reading. The app names a row, never a hash
  GetObject(table, key, column)              -> Object(kind, size, parts) | Missing(size) | NotFound
  GetPart(table, key, column, number)        -> Part(handle<file>, size)  | Missing(size) | NotFound | Damaged
  GetRange(table, key, column, from, length) -> Ranges([number, from, length]) | Missing | NotFound
  event Arrived(table, key, column)               @coalesce
}
```

**`NotFound` is the same answer** for a row that does not exist, one that the app may not read, and an empty column.

### 3.2 What other plans can build on

| For | What it gets |
| --- | --- |
| **Y5** | `missing(space)`, `put_part(space, hash, bytes)`, `part_for(space, hash)`. The last one refuses an object that has not come into the store through this space |
| **U4** | Handles from `GetPart`, which an app can pass on to its process for the graphics card |
| **S3b** | A package as a raw object, in a row that no app can change |
| **O2** | The same folder on a server, with encrypted parts |

## 4. Decisions

All proposed. Please accept or change them.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **A column type `OBJECT` in `schema.sql`.** fdb stores it as `VARBYTES(40)`: hash of the list and size of the object | The size is known before anything is loaded. The check is in the type, not in the discipline of the app | An option of the table, or a table of objects that rows refer to |
| **D2** | **An app cannot make up a reference.** A batch contains the number of an object that it has just added, or a value that it can read in some row | Otherwise, knowing a hash would be a right | Let the app name hashes, and check rights only when reading. Then a hash that has leaked is enough |
| **D3** | **The writer counts references** in the transaction that changes the rows | Exact at every moment, and works for changes of other devices too. A view per table and column would cost time in each commit | A view, as in the spec |
| **D4** | **An object exists per space.** The files are shared, but a row in one space only finds objects that have come in through this space: added there by an app here, or loaded from its members | Otherwise a member could read files from other spaces of whoever they share with | One pool for the whole database |
| **D5** | **Each part gets its own `fsync`,** then a rename. Folders are synchronized once, before the rows are committed | Was fastest in the trial, and an interrupted import can go on | Collect |
| **D6** | **Parts have at most 16 MiB,** raw ones 8 MiB. The last one is smaller | As in the spec. A part fits into a buffer, and 13 ms to read one is bearable | 1 MiB: eight times as many files. 64 MiB: longer waits |
| **D7** | **The hash of a part is checked when it is handed out for the first time** after the start of the store | Finds a damaged disk before the app draws nonsense. Costs less than 1 ms if the part is read anyway | Never, or each time |
| **D8** | **The whole size counts for the app that adds it,** even if the content is there already | Otherwise the limit would tell what others have | Count what it really needs. Fairer, but it talks |
| **D9** | **Values below 256 KiB go into the table,** and the library does it by itself only if the column is `VARBYTES`. There is no type that switches | Two ways that behave differently in queries would surprise people. `frt build` gives a hint | A column that is sometimes one and sometimes the other |

## 5. A — Files and tables

1. **`files.rs`:** `begin`, `write`, `finish` (hash, `fsync`, rename), `open` (read-only, `O_NOFOLLOW`, regular file, expected size), `delete`. All names are computed from hashes, never from a text of an app.
2. A file that exists already is written again and renamed over the old one, unless this app has added it itself. The time then says nothing ([section 2](#2-what-was-checked-beforehand)).
3. **`list.rs`:** at most 100,000 parts, sizes between 1 byte and 16 MiB, the sum fits the size in the row, raw parts all have 8 MiB except the last one. Everything from outside goes through this check, also a list from a member.
4. **The three tables** are created with the database. All are V1, and old databases are not converted.
5. At the start, `new/` is emptied. After a crash, `sweep.rs` also looks for files that no table knows, one of the 256 folders per step.
6. Before each part, `statvfs`: if less than 10% of the disk would be free, `DiskFull`.

**Exit check.** 10,000 random lists survive writing and reading. 1,000,000 damaged ones are refused without a crash or much memory. A process is killed at 1,000 random moments while writing: afterwards, every file with a hash as its name has the right content.

## 6. B — The column type, references, rights

1. `frt-app-schema` reads `model OBJECT` and `preview OBJECT NOT NULL`. Not allowed: in a key, in an index, `UNIQUE`, `DEFAULT`, comparing with `<`. Allowed: `IS NULL`, `=`, reading it in a query.
2. The store creates an index of its own on each such column. It is not counted as one of the three of the app.
3. **What an app gets** from a query is a value that it can keep and hand back, but not take apart. `frt-app` has the type `ObjectRef` for it.
4. **At each write,** for each value that was not in the old row: is it a number of this app from [`FinishObject`](#31-the-calls)? Or does a query **as this app** find a row with this value? Otherwise `Refused(UnknownObject)`. That also covers SQL statements, because the final rows are checked.
5. If it comes from another space, the object is entered for the new space too. That is copying, and the app may do it, because it can read one and write the other. [B4](broker_b4_plan.md#6-b--the-map-of-data-flows) already counts it as a flow.
6. **Rows of other devices** may name objects that this space does not have here. They are entered as missing, with the size from the row. Nothing is looked up in other spaces ([D4](#4-decisions)).
7. **`refs.rs`** turns row changes into plus and minus per space and object. At 0, the time is entered, and at 1 it is removed.
8. If a space is left or deleted, its entries go in the same transaction.

**Exit check.** Two spaces, one with a secret file: neither an app nor a member with a changed store gets it by naming its hash in the other space. In 10,000 random runs, the counted references equal those of a query over all tables.

## 7. C — Adding and importing

1. **Begin with the open trial:** commits of 1 KB, 50 per second, next to an import. If they are slower than 8 ms p99, the import gets a lower priority for the disk (`ioprio_set`) and pauses while a commit runs.
2. **Adding:** `AddPart` seals the buffer, hashes it in place, and writes it. A second thread does this, never the writer. At most 4 parts per app are on their way, then the answer waits.
3. **Importing** needs a number that the broker has given with the file (`StoreControl.GiveFile`). It is read in steps of 8 MiB, with two buffers: one is read while the other is hashed and written. If the file changes meanwhile, the object contains what was read, and its hash fits. If it becomes shorter, the import fails.
4. **An import goes on in the background** while the app is hidden, but ends with the app. After a restart, it can begin again: parts that this app has added already are only read and hashed.
5. **Objects without a row** belong to the channel of the app. It can have 1,000 of them. They are deleted a day after the app has ended.
6. **Limit:** 10 GiB per app, counted when a part is added. Beyond that, `LimitReached`, and the app can ask for more through [`Request`](broker_b4_plan.md#7-c--asking).
7. **For tests and tools,** `frt-store` has `import(path)`, which no channel offers.

**Exit check.** A file of 4 GB is imported with less than 40 MB of memory in the store. The app sees the progress. It is killed in the middle and starts again: no part is written twice, and nothing is left over after a (shortened) day.

## 8. D — Reading, and the library for apps

1. `GetPart` reads the row **as the app**, takes the hash from it, looks for the object in this space, opens the file and sends the handle. The store does not keep it.
2. `GetRange` says which parts contain a range. The app then asks for them. So no bytes go through the store.
3. **First time since the start:** check the hash ([D7](#4-decisions)). If it is wrong, `Damaged`, the file is renamed to `….damaged`, and the part counts as missing. Y5 can load it again.
4. In `frt-app`:

   ```rust
   let model = row.model().open()?;             // Object: size, parts. Reads nothing else
   match model.part(7) {                        // never blocks
       Part::Ready(bytes) => draw(&bytes),      // &[u8], mapped
       Part::Loading => {}                      // the view runs again when it is there
       Part::Missing(size) => {}                // no device with it is online
   }
   model.wants(8..12);                          // read ahead, in this order

   let mut new = cx.new_object();
   new.part(&bytes)?;
   cx.run(AddModel { name, model: new.finish()? })?;
   ```

5. **Reading ahead:** one thread touches the pages of a part before the view gets it, so that drawing does not wait for the disk. It keeps at most 256 parts mapped and forgets the one that was used longest ago.
6. **A disk error in mapped memory** ends the app with `SIGBUS`. The broker shows it as a crash. No other app notices.
7. `OBJECT` columns in `schema.sql` make `open()` appear in the generated row types, and `Object` in the types for commands.
8. The in-process store for tests can do all of this too, with real files.

**Exit check.** An app in the real sandbox opens an imported object of 4 GB with 512 MB of memory for its group, reads 100 random parts, and compares them. The kernel's counter shows that not more than these parts (and the usual reading ahead) came from the disk. `frt-escape` cannot write to a handle, map it writable, change its mode or time, or find a second way to the file.

## 9. E — Cleaning up

1. A day after the last reference is gone, the object goes, and parts that no other object uses. In steps of at most 5 ms on the writer, files outside of it.
2. **Order:** first the entry, then the file. After a crash in between, the search for unknown files finds it.
3. **If the part comes back** at this moment, because an app adds it again: files are deleted under the same lock that renames new ones, after a last look at the table.
4. The clock may jump. The time without a reference counts only while the store runs, or at most one day per start.
5. Once in 30 days, each part is checked in the background, only while the user is idle and the computer is not running on its battery.
6. The settings can show how much each app and each space needs.

**Exit check.** 100,000 random steps of adding, referring, removing, undoing, waiting and restarting: no part with a reference is ever missing, and two days after the last step, the folder contains exactly what a query finds.

## 10. F — Prove that it holds

1. **Random runs (`--test objects`):** 1 to 3 apps with different rights, 1 to 3 spaces, objects of 0 to 40 small parts, many of them equal. The runs add, import, refer, copy between spaces, remove, take rights away, receive rows of others, clean up, and crash. A simple model in memory knows what each app may read. 20,000 runs.
2. **Crashes:** stop at each point where a file or a table changes, as in the crash tests of S1. Afterwards: rows and objects agree, and nothing is half there.
3. **Hostile apps:**

   | Attempt | Result |
   | --- | --- |
   | Writes 40 bytes of its own into an `OBJECT` column, also with SQL | `Refused(UnknownObject)` |
   | Uses the number of another app | The same |
   | A member writes the hash of a file from another space | Missing. The file is not touched |
   | Measures whether adding a known content is faster, or counts less | No difference beyond noise |
   | Asks for the part of a row that it may not read | `NotFound`, as for one that does not exist |
   | Changes a buffer after `AddPart` | Sealing fails, or the change does |
   | A list with a million parts, sizes that overflow, a part that is a list | Refused by the check |
   | Adds until the disk is full | Its limit, then 10% that stay free |
   | Adds and discards all the time | Counts as added for a day |
   | Keeps handles of deleted parts | It can read what it already had. The space is free when it ends |
   | A picked file that never ends (`/dev/zero`), or a network drive that hangs | Refused by the broker, or only the import thread waits. After 30 s without progress it fails |

4. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Look for an object in all spaces |
   | 2 | Commit the row before the folder is synchronized |
   | 3 | Rename before `fsync` |
   | 4 | Do not count references for changes of other devices |
   | 5 | Count a row twice if it changes, but not its object |
   | 6 | Check new objects only in batches, not in SQL statements |
   | 7 | Read the row as the store instead of as the app |
   | 8 | Answer `Missing` for a row that the app may not read |
   | 9 | Open the file for reading and writing |
   | 10 | Hash the buffer before it is sealed |
   | 11 | Use the same hash for parts and lists |
   | 12 | Delete the file before the entry |
   | 13 | Forget to look again before deleting |
   | 14 | Skip writing for contents that others have added |
   | 15 | Trust the size in the row of another device |
   | 16 | Hold the writer while importing |

**Exit check.** All runs and tests pass, all 16 mistakes are found, and the unchanged copy has none. The random runs of S1, S2 and Y3 still pass.

## 11. G — Measure and decide

In a release build on this computer. The normal run uses 4 GB in a group with 1 GB of memory and takes about a minute. **Once, by hand, the real one:** 20 GB with the 15 GB of this computer. It needs 40 GB of disk, of 165 GB that are free now.

| | The design has to change before Y5 and U4 if |
| --- | --- |
| Importing 20 GB | Slower than 200 MB/s |
| Commits of another app meanwhile, p99 | More than 8 ms |
| `open()` of a model with 2,560 parts | More than 20 ms |
| `GetPart` until the handle is there, part already checked | More than 0.5 ms (p99) |
| The same for a part that is not in memory, all bytes read | More than 30 ms |
| Own memory of store and app while reading all 20 GB | More than 50 MB each |
| Frames missed by an app that moves through the model and reads ahead | More than 1 in 100 |
| Additional time of a commit without objects | More than 0.02 ms |
| A step of cleaning up on the writer | More than 5 ms |
| Start of the store with 400,000 parts | More than 50 ms longer |

Then write `store_s5_results.md` and correct the specs: [store](../specs/frt_store.md#9-large-objects) (type, spaces, counting, calls), [IPC](../specs/frt_ipc.md) (the example with `PutObject`), [sync](../specs/frt_sync.md#10-large-objects) (size in the row, objects per space) and [app library](../specs/frt_app.md).

## 12. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --test live --runs 2000
cargo run --locked --release -p frt-sim -- --test objects --runs 2000     # from B
```

- Tests use small parts (1 to 64 KiB) through a setting that only tests can reach. One test per phase uses real sizes.
- Tests with files run on a real disk, not in memory, where `fsync` does nothing. Each has its own folder and removes it.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Importing slows down all commits, because both wait for the same disk | C | Lower priority, pauses, at worst an upper limit of 100 MB/s while somebody is writing |
| The check "can this app read a row with this value" is slow, or its time tells something | B, F | The index of its own. If the time differs, always run both checks |
| Very many small parts | G | `frt build` warns, and the library offers to pack several into one part |
| Memory limits of groups count mapped pages, and an app with a small limit reads the same parts again and again | G | Fewer mapped parts. The broker sees the waiting time |
| fdb cannot compare or index `VARBYTES(40)` fast enough | B | A number per object in a table of our own, and the hash only there |
| Work on `frt-store` at the same time as Y4 or S3b | All | [One step at a time](implementation_order.md#4-shared-file-serialization-rules) |
