# Implementation plan: synchronization between two stores

- **Specification:** [synchronization](../specs/frt_sync.md), sections 5.1, 6 and 11. This is step Y1 of its [order of work](../specs/frt_sync.md#13-order-of-work)
- **Database:** always the latest `main` of fdb ([section 3](#3-structure)). The checks in section 2 were made at `7017bb2`
- **Results:** record them in `sync_two_stores_results.md` in this directory

## 1. Goal

One program, `frt-sim`, runs two stores that share a space. Each store is a real fdb database, and the network is a list of messages in memory. The program makes random changes on both sides, loses, repeats and delays messages, lets stores crash, and checks after every step that everything is still right.

**Done when** 10,000 random runs with real databases end with equal copies, no change is lost, and every planted mistake of [phase F](#9-f--prove-that-the-tests-find-mistakes) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Changes by key, with `expect`, `set` and `add` | SQL statements in a change | Step S1 of the store |
| Outbox, log, order given by the home | Moving the home, shortening the log | Y4 |
| `Have`, and sending what is missing | Real network, energy | Y3 |
| Noticing old copies, comparing copies | Repairing them | Y4 |
| Two stores, then three to five in the same program | Large spaces | Y4 |
| | Keys, signatures, encryption, roles of people | Y2 |
| | Apps, rights, live queries, processes | Broker, IPC and store |

More than two stores are included because some mistakes need a third one, for example an entry that arrives through somebody other than the home. In the program, it is only a number.

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Changes, the rules in memory, a simple version to compare with | |
| **B** | The same rules on fdb | A |
| **C** | One store: outbox, log, undo and repeat | B |
| **D** | Two stores: the exchange | C |
| **E** | Random runs with crashes | D, but the program grows from A on |
| **F** | Planted mistakes | E |
| **G** | Measurements and decision | E |

## 2. What was checked beforehand

I tested the rules in a small model, and fdb with a separate test program. The computer was busy with other work, so the times are too high, but comparable with each other.

**Checked again at `7017bb2`.** Most of the ten commits since `3f05cbb` add the [rights of users](../../fdb/specs/users_permissions.md), and a user in fdb is an app. A new test program ran on both commits, and all facts about fdb in this section still hold. Three things are new for this plan: the order in which files are copied, four more errors, and that fdb now documents the problem with failing views.

**Checked again at `867cf71`** in phase B, after the [improvements for FRT](../../fdb/specs/frt_improvements.md). One fact has changed: a failing view in memory no longer stops the commit. The checks are now tests, in `crates/frt-sim/tests/fdb_facts.rs` and `crates/frt-sync/src/tx_tests.rs`, so every later update of fdb repeats them. The new times are in the [results](sync_two_stores_results.md#b--the-same-rules-on-fdb).

| Fact | Consequence |
| --- | --- |
| **The spec had a mistake.** A change that failed locally left the outbox. If the home had not received it yet, its number was missing forever. 9,143 of 10,000 runs of the model got stuck | Only the log decides. A failing change is *blocked* and stays in the outbox. The spec is corrected |
| **A home that returns to an older copy** gave out numbers twice. 9,521 of 10,000 runs ended with different histories, unnoticed | Running hash over the log, compared at every exchange (phase D) |
| **A change can succeed and the commit still fail,** if a synchronous materialized view divides by zero or overflows. Asynchronous views only stop themselves | One app's view could block synchronization on a device. This never counts as "does not apply" (phase B). With the latest fdb, this is only true for views saved on disk. A view in memory is given up instead, and apps get [only those](../specs/frt_store.md#2-structure) |
| **The longest index key depends on the page size:** 2,016 bytes at 8 KiB, 4,064 at 16 KiB, 8,160 at 32 KiB. Devices can have different additional indexes | A long text could be accepted here and refused there. Every text column gets a maximum length (phase A) |
| fdb accepts a value of 40 MB | We need a limit of our own (phase A) |
| After each of 8 kinds of refused changes, the transaction could continue. `NULL` in a `NOT NULL` column is refused even before the call | One bad change cannot end the transaction. We still check everything ourselves before that |
| `index_get` also returns rows that are no longer visible | Always read the row and compare the key (phase B) |
| 40,000 transactions on the same five rows did not get slower | No cleaning up needed during a run |
| A copy of the files of an open database contains what was committed, and not the rest. **The order matters,** because threads of fdb write during the copy. With an asynchronous view and a durable slot, 1 of 200 copies failed in any order, and none in the order of fdb's tests | Crashes can be simulated by copying, but only in that order (phase E) |

**Writing each step or only the difference?** Undoing own changes, applying new ones and repeating the own ones can be written to fdb step by step, or worked out in memory first. Median of 12 rounds, table with 20,000 rows and one live view:

| Own changes | New entries | Every step written | Only the difference written |
| --- | --- | --- | --- |
| 100, different rows | 1 | 9.4 ms | 1.3 ms |
| 100, all on one row | 1 | 9.5 ms | 0.4 ms |
| 1,000, different rows | 1 | 63 ms | 6.9 ms |
| 1,000, all on one row | 1 | 81 ms | 1.0 ms |
| 1,000, different rows | 1,000 | 152 ms | 105 ms |
| None | 1,000 | 121 ms | 126 ms |

In both cases, the view reported exactly the rows that had really changed. Reading the outbox is not included.

These times are from `3f05cbb`. The new test program ran four times on each commit, on an idle computer. The medians of both commits differ by at most 7 %, and writing only the difference was faster in every row, also in the last one: 0.5 instead of 2.9 ms in the first, 142 instead of 153 ms in the last.

**Decision: only the difference.** It is faster where it matters, and simpler: our code alone decides whether a change applies, and fdb only stores the result. So neither local indexes nor the errors of an fdb version can lead to different decisions.

## 3. Structure

```text
frt/
  Cargo.toml                 workspace, fdb from its main branch
  crates/
    frt-sync/                the library, later part of the store
      src/change.rs          change, its encoding, limits
      src/schema.rs          shared tables: columns, types, lengths, unique columns
      src/rows.rs            rows worked out in memory, on top of a database
      src/apply.rs           one change on these rows
      src/tx.rs              trait Tx: what the rules need from a database
      src/tx_mem.rs          Tx on sorted maps
      src/tx_fdb.rs          Tx on an fdb transaction
      src/errors.rs          what each error of fdb means
      src/ordered.rs         outbox, log, home, undo and repeat
      src/message.rs         Have, Changes, Entries, and their encoding
      src/exchange.rs        who sends what, and when
      src/hash.rs            running hash of the log, hash of the rows
    frt-sim/                 the test program
      src/reference.rs       the simple version to compare with
      src/store.rs           opens either of the two databases, lets them fail, copies files
      src/device.rs          random runs of one device
      src/files.rs           the files of one device, crashes while it uses them
      src/world.rs           random runs of several devices: messages, crashes, older files
      src/shorten.rs         shortens a failing script, prints it as a test
      src/crash_copy.rs      copies the files of an open database, taken from fdb's tests
      src/script.rs          random changes
      src/main.rs
      tests/fdb_facts.rs     what we rely on in fdb, and a measurement
```

**The rules do not know fdb.** They work on the trait `Tx`, which has two implementations. The one in memory is much faster, so it can try millions of scripts and finds mistakes in the *rules*. The one with fdb finds mistakes in the *use of the database*. Both run the same scripts.

```rust
trait Tx {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>>;
    /// The key of the visible row that has these values in a unique index.
    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>>;
    fn meta(&self) -> Result<Option<Meta>>;         // numbers, hashes
    fn outbox(&self) -> Result<Vec<OutboxEntry>>;
    fn log(&self, from: u64, limit: usize) -> Result<Vec<LogEntry>>;
    fn seen(&self) -> Result<BTreeMap<DeviceId, u64>>;
    /// Rows, outbox, log and numbers together. Everything or nothing.
    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()>;
}
```

**fdb is not pinned.** The workspace follows the `main` branch of the local repository:

```toml
fdb = { git = "file:///home/gigid/dev/fdb", branch = "main" }
```

Cargo writes the commit it found into `Cargo.lock` and stays there until told otherwise. So every round of checks begins with `cargo update fdb`, which takes the latest commit. `Cargo.lock` then also shows which fdb a result was made with. Changes in `../fdb` count only once they are committed to `main`. Cargo accepts no relative path here, so another computer needs its own path, or the address on GitHub and an SSH key.

## 4. A — Changes, and the rules in memory

No database yet.

1. Create the workspace and both crates.
2. Define a change:

   ```rust
   struct Change { steps: Vec<Step> }              // applied completely or not at all
   struct Step {
       table: TableNo, key: Key,
       op: Op,                                     // Insert | Update | Delete
       set: Vec<(ColumnNo, Value)>,
       add: Vec<(ColumnNo, i64)>,                  // whole numbers only
       expect: Vec<(ColumnNo, Value)>,
   }
   ```

3. Write the encoding by hand, following the [IPC document](../specs/frt_ipc.md#31-the-language): fixed sizes, little-endian, lengths first. **Each change has exactly one encoding,** because hashes are compared. The decoder refuses unknown tables, columns and types, columns twice or in the wrong order, and bytes left over.
4. Set limits, the same for all devices: 10,000 rows and 4 MB per change, 32 MB for the rows that it touches (added in [phase G](sync_two_stores_results.md#g--measurements-and-decision)), and a maximum length for every text column. Columns that can be in an index, including the indexes that apps add on a single device, together take at most 4,064 bytes as fdb encodes them, including 8 bytes for the row ID. That is the limit at a page size of 16 KiB. fdb also allows 8 KiB, where it is only 2,016 bytes, so the store does not open such a database.
5. Write `rows.rs`: rows that were read or changed, on top of a `Tx`. At the end, it gives the difference between start and end for each row. Rows that are the same again are not in it.
6. Write `apply_change`. It works on a layer of its own that is merged only if everything succeeds. A change does not apply if:
   - `expect` does not match. Compare as fdb does: `NULL` equals `NULL`, `-0.0` differs from `0.0`.
   - A row to change or delete is missing, or one to insert exists.
   - `add` overflows or meets `NULL`.
   - A value has the wrong type, is too long, or is `NULL` where that is not allowed.
   - A unique value belongs to another row. This is checked **after the last step**, so that two tasks can swap their titles in one change. Look in the changed rows first, then in the database.
7. Write `reference.rs`: tables as sorted maps, unique columns checked by looking at every row. It takes a log and returns the rows and the result of each entry. It shares only the types with `apply.rs`, and is slow and obvious on purpose.

**Exit check.** `apply_change` and the reference agree on every row and every result for one million random changes. Every change decodes to itself. Random bytes, and valid changes with altered bytes, never crash the decoder or make it reserve more than the limit. Two different byte strings never decode to the same change.

## 5. B — The same rules on fdb

1. Create the test schema: `lists`, `tasks` with a unique title, and `samples` with every column type except arrays, which shared tables do not allow for now. All keys and unique indexes begin with `space`. Then the tables of the store:

   ```sql
   frt_space  (space, home, next_number, log_number, log_hash, row_hash)
   frt_outbox (space, number, change, effect, state)
   frt_log    (space, number, device, device_number, change, applied, hash)
   frt_seen   (space, device, number)
   ```

   `next_number` is stored. It must never be derived from the outbox, which is empty once everything is confirmed. The columns `term`, `epoch` and `key` of the spec follow with the steps that need them.
2. Write `tx_fdb.rs`. `write` makes one `apply_zset` call with one delta per table, and writes its own tables in the same transaction. It uses `OwnedTransaction::apply_zset`, which has no user, so fdb checks no rights. They belong to the apps of one device and must not decide whether an entry applies.
3. Write `errors.rs`: one function without a wildcard, so that a new error in a later version of fdb stops the build until somebody decides.

   | Class | Examples | Consequence |
   | --- | --- | --- |
   | **Problem of this device** | Disk, memory, a view that fails, a conflict with another transaction. `IngestTargetInvalid` and `StatementInvalidated`, if an index or a view was created or dropped meanwhile. New since `7017bb2`: `DatabaseFull` | End the transaction, record nothing, try again later |
   | **Unknown whether it was written** | `CommitOutcomeUnknown`, if the disk fails while committing and while undoing | Open the database again and look, before anything else. A second attempt could write it twice |
   | **Mistake in our code** | `IngestConflict`, `IngestRejected`, `IndexKeyTooLarge`, since we have checked all of this before. `AccessDenied`, `RightsChanged` and `Withheld`, since the store works without a user | Stop the space and report it |

   `CommittedWithDegradedCdc` is no failure: the transaction was written. An error in evaluating a query, such as a division by zero, is a problem of this device only while committing, because then it comes from a view. In any other call, it is our mistake.

   **There is no class** "the change does not apply". If a full disk or a view of one app were recorded like that, this device would differ from all others from then on.

**Exit check.** The cases of phase A give the same rows and results in fdb, for as many as fit into ten minutes. A simulated problem at every call leaves nothing behind. With a view on disk that divides by zero, `write` reports a problem of this device. After the view is dropped, the same call succeeds. With such a view in memory, `write` succeeds at once, and the view is given up.

## 6. C — One store

Work on `ordered.rs`. Each function is one transaction.

1. **`local`**: apply the change. If it does not apply here, refuse it, and nothing remains of it. Otherwise put it into the outbox with its effect, which is the old and new rows, and raise `next_number`. On the home, it goes straight into the log instead, so the home never has unconfirmed changes.
2. **`order`**, only on the home: take changes of another device if they follow its last number exactly. Skip those it already has. Ignore the message if there is a gap. Apply each one, append it to the log **also if it does not apply**, and raise `frt_seen`.
3. **`receive`**, on all others:

   ```text
   skip entries that are known, refuse them if there is a gap
   check that each entry follows the last number of its device       // otherwise stop the space
   undo the own changes in the outbox, newest first       // each row must be as the change left it
   for each new entry: apply, note the result, update both hashes
       if it is an own change: compare its content with the outbox, then remove it there
   repeat the remaining own changes, oldest first
       applies: note the new effect
       does not apply: state = blocked, no effect. It stays in the outbox
   write the difference
   ```

4. Build the hashes. The running hash covers device, number and content of an entry, and the hash before it. The hash of the rows is a sum over all rows, so a change only subtracts the old row and adds the new one. It covers **confirmed rows only**. Own changes in the outbox must not count, or no two devices would ever agree.
5. Take large amounts in portions, as in [section 6.3](../specs/frt_sync.md#63-every-device) of the spec.
6. A change with a step outside its space never applies. It keeps its place in the log, because all devices see it the same way and its author would otherwise wait forever.

A plain sum is enough to find mistakes, but somebody who wants to deceive others could construct rows with the same sum. Y2 has to choose a method that prevents this.

**Exit check.** Random scripts of local changes and received entries for one device. After each step:

- the visible rows equal the reference, applied to the log and then the outbox,
- the hash of the rows equals one computed anew from all confirmed rows,
- a live view reports exactly the difference between before and after,
- the numbers have no gaps, and no change is in both outbox and log.

Crash before and after every write inside each function, and repeat the check with the files as they were.

## 7. D — Two stores

Work on `message.rs` and `exchange.rs`. There are three messages:

```text
Have    { space, log: (number, hash), row_hash, seen: [(device, number)] }
Changes { space, device, first_number, [change] }                      // only to the home
Entries { space, first_number, hash_before, [(device, device_number, change)] }
```

1. On `Have`, answer with what the partner lacks: entries after its number, and changes from the outbox after `seen` if it is the home. At most 500 entries or 4 MB per message. Whoever sends entries sends no `Have` with them: it could overtake them, and the partner would answer that it still lacks them, without end.
2. After each batch that was saved, send a new `Have`. There is no other acknowledgement.
3. Compare the running hashes at the number of the shorter log. If they differ, stop the space with `HistoriesDiffer`.
4. If both logs have the same number, compare the hashes of the rows too. If they differ, stop with `RowsDiffer`.
5. If a device gets an own entry back with other content, or with a number it never gave out, it stops with `NumberUsedTwice`.
6. If a partner has more entries than the home, and the hashes agree up to there, the home has lost its last entries. It takes them over first and gives out no numbers until then. Only what each partner said last counts: if it has lost the entries too, nobody can send them any more, and the home must not wait. Rule 5 does not apply here: its own entries among them raise `next_number`.
7. **After an error, a change of the user is not saved,** or the user would make it twice. So everything for the message is read before the commit.
8. **Send only what is safely on disk.** `SyncStore::open` refuses `sync_on_commit = false`, except with a setting for tests.

A stopped space keeps its data and can still be read. Repairing it is part of Y4.

**Exit check.** A test for each rule, and these cases: every message twice, in reverse order, cut into other portions, a lost answer, an entry through a third store, both sides sending at once. After the last change, the exchange comes to rest: no store sends anything more.

## 8. E — Random runs

1. **World.** Everything runs in one thread and depends only on the seed, without a clock and without the random order of hash maps. A step is one of: change something, meet, deliver any waiting message, lose it, deliver it twice, separate or reconnect a device, crash and reopen, or let a call of the database fail. The script is made up in memory. With fdb, it runs in both databases side by side, and every message must be the same.
2. **Changes that collide.** Few rows and few values: one to four steps per change, titles that move between tasks, deleting and inserting the same key, counters, outdated `expect` values.
3. **Crashes.** Copy the files at that moment and continue with the copy. Take `tests/support/crash_copy.rs` from fdb for this: it copies each `manifest.current` before the files next to it, `wal.log` last, and skips files that disappear meanwhile. Otherwise, a run could fail by chance, and the same seed would not fail again. There must be no checkpoint during the copy, and fdb never starts one by itself. This covers a killed process. What a power failure does to the disk is tested by fdb itself, and its worst result for us is an old copy.
4. **Old copies.** In separate runs, a device or the home continues with files from an earlier step. The run passes if it ends equal or stops with one of the errors of phase D, but never with `RowsDiffer`. In the end, everybody meets twice, because a message from before the return may arrive last. **It must never be different without an error.**
5. **At the end,** everybody is connected and nothing is lost any more. Then all logs and rows are equal and match the reference, every outbox is empty, every change that was reported as saved is in the log exactly once and in the order of its device, and all devices agree on each result.
6. **Count what happened.** 10,000 runs without old copies must contain at least 1,000 each of: conflicts, blocked changes that applied in the end, unique values that moved, lost and repeated messages, and crashes at every point. Otherwise the test fails, because it did not test what it claims. With old copies, once in 50 runs is enough, also for each way to stop. Only a missing number is rarer.
7. **Shorten failures.** A script is a list of steps that no longer needs the random numbers. After a failure, leave out parts as long as it still fails. Then print the seed and the short script as a finished test.

**Time.** With fdb, a run takes 40 ms on a quiet computer and 60 to 70 ms while others use it too, so 10,000 runs in four processes take two to three minutes. In memory, it is one to two milliseconds. Run several processes with different seeds at the same time.

**Exit check.** 10,000 runs with fdb and one million in memory, with two to five stores, without a failure. A hundred seeds run twice give exactly the same messages.

## 9. F — Prove that the tests find mistakes

Build each of these mistakes into a separate copy of the code. Give the copies a build folder of their own: Cargo does not tell them from the repository, and would use an altered library for it later. Also give all files of a copy a new time, or Cargo keeps the mistake before it. Try a copy without a mistake too. The random runs must find every one within 1,000 runs. If not, improve the tests first.

| # | Mistake |
| --- | --- |
| 1 | A blocked change leaves the outbox, as the spec once said |
| 2 | Own changes are not undone before new entries are applied |
| 3 | They are undone oldest first |
| 4 | After repeating, the old effect stays in the outbox |
| 5 | `next_number` is derived from the outbox |
| 6 | `frt_seen` is written in a second transaction |
| 7 | The home gives a repeated change a second number |
| 8 | Entries are accepted although there is a gap |
| 9 | The first steps of a change remain although its last one fails |
| 10 | A problem of the device is recorded as "does not apply" |
| 11 | Unconfirmed changes count in the hash of the rows |
| 12 | The running hashes are not compared |
| 13 | A message is sent before the commit |
| 14 | A row from the index is used without comparing its key. Harmless with today's fdb, so only a unit test can find it ([results](sync_two_stores_results.md#f--prove-that-the-tests-find-mistakes)) |
| 15 | A unique value is looked up only in the database, not in the changed rows |

## 10. G — Measure and decide

1. Repeat the [measurements of the spec](../specs/frt_sync.md#63-every-device) with the real code and with the disk sync switched on.
2. Add: 1,000 own changes to one row, 10,000 entries after a long absence, 100,000 changes to five rows, bytes per change in outbox and log, and a table with ten million rows.
3. Write the results file, and correct the spec wherever the code turned out differently.
4. Decide whether the design holds. **It has to change before Y2** if receiving an entry takes more than 16 ms with 100 own changes, if one change can still block a space for everybody, or if the exchange does not come to rest.

## 11. Checks for every phase

The repository is on a network drive, so build output and test databases go to a local disk:

```sh
export CARGO_TARGET_DIR=/var/tmp/frt/target TMPDIR=/var/tmp/frt/tmp
mkdir -p "$TMPDIR"
cargo update fdb                                                          # from B
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --store memory --runs 100000   # from A
cargo run --locked --release -p frt-sim -- --store fdb --runs 500         # from B
cargo run --locked --release -p frt-sim -- --test crashes --store fdb --runs 20   # from C
```

After `cargo update fdb`, `--locked` makes sure that all commands of a round use the same fdb. Without `--test`, the program runs the changes of phase A, the device of phase C, and the worlds of phase E without and with old copies (`changes`, `device`, `world`, `old-copies`). With `TMPDIR` in memory, such as `/dev/shm/frt`, the runs with fdb do not wait for the disk. Each phase leaves all of this passing and can be one commit. Every random test prints its seed. The full 10,000 runs belong to phases E and G. The times of phase G come from `cargo run --release -p frt-sim --example times`, on an idle computer and with `TMPDIR` on a disk. Delete `/var/tmp/frt` after the last phase.

## 12. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Two devices decide differently about the same entry | E, `RowsDiffer` | The decision depends only on the change and on confirmed rows of its space. Look for anything local in `apply.rs`. |
| Our check of unique values differs from fdb's | B, as a mistake in our code | Compare with fdb for all column types, `NULL`, `-0.0` and texts with zero bytes. |
| The view of an app blocks synchronization | B | fdb gives up a view in memory that fails, and apps can create no others ([improvements](../specs/frt_design_v1.md#123-improvements-for-frt)). A failing view on disk is recorded as a problem of the device. |
| The reference has the same mistake as the code | F | It shares no code with it, and the planted mistakes show whether it notices anything. |
| The random runs miss the hard cases | E, step 6 | Counters with a minimum for each case. |
| fdb changes while this is being built | Every phase | Every round of checks begins with the latest `main`, so that a problem shows early. A new error stops the build (phase B). `Cargo.lock` names the commit of fdb. |
