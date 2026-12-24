# Results: synchronization between two stores

Belongs to the [plan](sync_two_stores_plan.md). Each phase adds a section.

## A — Changes, and the rules in memory

**Done** on 2026-12-23, without fdb. The dependency on fdb comes with phase B.

| Exit check | Result |
| --- | --- |
| `apply_change` and the reference agree on every row and result | 300,000 runs with 4.0 million changes, no difference. 100,000 runs took 14 s |
| Every change decodes to itself | Checked for each of these changes |
| Altered and random bytes never crash the decoder | Three byte strings per change, 12 million in total |
| The decoder never reserves more than the limit | Checked with a counting allocator for all these bytes: no single reservation above 4 MB, and at most six times the length of the input in total |
| Two byte strings never decode to the same change | Whatever the decoder accepts must encode to the same bytes again |

The changes of a run collide often. In the first 1.35 million, 55 % applied. Each of the nine reasons why a change does not apply came up at least 10,000 times. The program fails if one of them becomes rare.

**Planted mistakes.** This belongs to phase F, but I tried 14 in advance, each in a copy of the code. The random runs found 13 within 1,000 runs, among them numbers 9 and 15 of the plan. They cannot find a decoder that accepts a column twice, because such a change still has one encoding. A unit test finds it.

### Decided while building

| Decision | Reason |
| --- | --- |
| **The encoding follows the IPC document literally,** with a length in front of each record | One set of rules. The price is 6 bytes per value and 4 per record. Setting one 64-bit number in a row whose key is two such numbers takes 84 bytes. Phase G measures whether that matters |
| **A change has at most 10,000 steps,** not 10,000 different rows | Each step changes one row, so the limit for rows holds too, and memory for steps is limited |
| **4 MB means 4,000,000 bytes** of the encoded change | |
| **The limit of 4,064 bytes is checked once for the tables,** not for each row: the longest possible values of all indexable columns must fit together | No row can break it, so there is no further reason for refusing a change. A zero byte takes two bytes in an index, so all texts of a table that can be in an index may have about 2,000 bytes together. Other texts are marked as not indexable |
| **The form of a change is checked when it is made or decoded,** its values when it is applied | A value of the wrong type is a result that all devices note. An unknown column is a malformed message |
| Not allowed in a change: `expect` or `add` in an insert, `set` or `add` in a delete, a column in both `set` and `add`, key columns outside `key` | None of them has a clear meaning |
| Columns that an insert leaves out become `NULL` | Shared tables have no default values so far |
| Results contain the first reason, in a fixed order | The comparison with the reference is stricter that way |

### Open for the next phases

- **B:** `Tx` has only `get`, `unique_owner` and `write` for rows. Outbox, log and numbers are added with their tables. *Done in phase B.*
- **B:** Arrays are missing. fdb has them, and `samples` should contain every column type. Either they are added, or shared tables do not allow them. *Decided in phase B: not allowed for now.*
- **C:** Nothing checks yet that all steps of a change belong to the space of its log. [Synchronization](../specs/frt_sync.md#63-every-device) requires it, but the list in phase A does not contain it.

## B — The same rules on fdb

**Done** on 2026-12-24 with fdb `867cf71`. The final checks ran with `5025b4a`, which only changes documents.

| Exit check | Result |
| --- | --- |
| The cases of phase A give the same rows and results in fdb | 100,000 runs with 1,349,281 changes, no difference. These are all seeds of the 100,000 runs in memory, and every outcome occurred exactly as often. Five processes took 12 minutes at the same time, instead of the ten that were planned |
| A simulated problem at every call leaves nothing behind | A test lets each call of fdb fail in turn, from the first read to the commit. Rows and records are unchanged every time, and the next attempt succeeds |
| A view on disk that divides by zero | `write` reports a problem of this device, also the second time. After the view is dropped, the same call succeeds |
| The same view in memory | `write` succeeds at once, and the view is given up |

Each run also writes random records to the outbox, the log and the numbers, compares them, and compares everything again after closing and opening the database.

Further tests cover the risks of the plan:

- **Equal values.** For all column types, our check and fdb agree on every pair of values, among them `NULL`, `-0.0`, several kinds of `NaN`, and texts with zero bytes.
- **Longest keys.** The longest key that a schema allows, made of zero bytes, fits at 16, 32 and 64 KiB pages. A database with 8 KiB is refused.
- **A full database** is a problem of this device, and removing rows still works. So is another transaction on the same row.

**Facts about fdb.** Those that this plan relies on hold, and they are tests now. The program for the times is one of them, see `times` in `fdb_facts.rs`. Medians of 12 rounds on an idle computer, 20,000 short rows and one live view in memory:

| Own changes | New entries | Every step written | Only the difference written |
| --- | --- | --- | --- |
| 100, different rows | 1 | 2.2 ms | 0.23 ms |
| 100, all on one row | 1 | 2.3 ms | 0.07 ms |
| 1,000, different rows | 1 | 20 ms | 1.8 ms |
| 1,000, all on one row | 1 | 22 ms | 0.10 ms |
| 1,000, different rows | 1,000 | 32 ms | 12 ms |
| None | 1,000 | 11 ms | 10 ms |

The rows are shorter than in the plan's table, so only the ratio can be compared with it. Reading the outbox and checking the rules are not included. 40,000 transactions on the same five rows again did not get slower.

**Planted mistakes.** I tried 14 in copies of the code. The tests found 13 at first. Nobody noticed when the row behind an index entry was not compared with the value searched for: `apply_zset` gives a row a new identity when a unique value changes, so our own writes never cause that case. An `UPDATE` in place does. The test now contains one and finds the mistake. A hundred random runs alone find only 6 of the 14, because the others need a failure, a second space or another schema.

### Decided while building

| Decision | Reason |
| --- | --- |
| **A third class of error: unknown whether it was written** | After `CommitOutcomeUnknown`, trying again could write a change twice. The database has to be opened again first |
| **`CommittedWithDegradedCdc` counts as success** | The transaction was written. Only the log for readers of changes is damaged until the database is opened again. The store has to look at `cdc_degradation()` |
| **An error in evaluating a query is a problem of this device only while committing** | Only a view can cause it there. In any other call, we have passed something wrong to fdb |
| **Shared tables do not allow arrays for now** | They would need rules for their length, for `expect` and in the encoding, and nothing needs them yet. They can be added later without changing existing changes |
| **Other unique indexes on a shared table are refused** when the store opens it. Ordinary ones are allowed | A unique index on one device could refuse what all others accept |
| Reading begins a transaction, and `write` ends it | Everything read since the last write belongs to the same moment |
| The effect of an own change is stored as encoded rows, which never leave the device | |
| `term`, `epoch`, `key` and `schema_version` are not in the tables yet | They follow with the steps that need them |

### Open for the next phases

- **C:** Nothing prevents another unique index from being created **while** a store is open. The next `write` that violates it would be reported as our mistake. The store has to refuse such an index for shared tables. *Done in phase C.*
- **C:** From phase A: nothing checks yet that all steps of a change belong to the space of its log. *Done in phase C.*
- **D:** `FdbStore::open` accepts `sync_on_commit = false`. Rule 7 of phase D has to refuse it, except in tests. *Done in phase D.*
- **E:** A run with fdb takes 11 ms alone, but took 37 ms with five processes at once, while other tests were running too. The processes used only a quarter of a core each, so they probably waited for the disk. A directory in memory could help, since the runs do not simulate a power failure. I have not tried it.

## C — One store

**Done** on 2026-12-24 with fdb `8366dba`, whose code is the same as at `867cf71`.

A random run is one device with 8 to 25 steps: own changes, and messages from three others with known, missing and wrong parts. In a quarter of the runs, the device is the home. After each step, everything in the store is compared with a simple version, which works out the visible rows anew from the log and the outbox.

| Exit check | Result |
| --- | --- |
| Visible rows equal the log and then the outbox | 200,000 runs in memory with 3.3 million steps, and 5,000 runs with fdb with 81,000 steps. No difference |
| The hash of the rows equals one computed anew from all confirmed rows | Compared after each of these steps |
| A live view reports exactly the difference between before and after | One view per table in every run with fdb. Each commit gives one report with the rows that really changed, or none |
| No gaps in the numbers, and no change in both outbox and log | Compared after each step |
| Crash before and after every write | 150 runs left a copy of the files at every write and commit, 12,050 copies. Each had the state before or after the transaction, never something in between, and the same step then gave the right result. The 5,000 runs left another 5,795 copies at random moments |

In 7 % of the steps, a call of the database failed. Then nothing had changed, and the next attempt succeeded.

These runs contain 4,414 blocked changes that applied in the end. At first, there were almost none, and the program stopped because of its minimum for each case. Now the others often make the same change as we do, which blocks ours, and take it back later.

**Planted mistakes.** I tried 21 in copies of the code: numbers 1 to 8, 10 and 11 of the plan, and eleven others. The random runs found 20, each within 40 runs. They cannot find a running hash that leaves out the hash before it, because the simple version uses the same function. A unit test finds it. Numbers 9 and 15 belong to phase A, number 14 to phase B, and 12 and 13 to phase D.

### Decided while building

| Decision | Reason |
| --- | --- |
| **An own change that does not apply at once is refused.** It gets no number | The user sees it immediately and can decide. Only a change that applied here can become blocked later |
| **A change with a step outside its space never applies,** but has its place in the log | All devices see it the same way. If the home left it out, its author would wait for it forever |
| **A new kind of error, `Stop`:** two histories contradict each other | `NumberUsedTwice` already belongs here, not only to phase D: every entry must follow the last number of its device. `NumberMissing` is new, for a home that leaves out a change |
| **`receive` takes only one portion** and says how far it got | The caller goes on, and changes of the user can come in between |
| **BLAKE3** for both hashes | Fast, and the planned network library iroh uses it too |
| The running hash does not contain whether a change applied | That follows from the log. If two devices disagree, their rows differ |
| **`space` must be a `UInt64`** in every shared table | Otherwise no change could belong to a space |
| **Another unique index on a shared table stops writing** as a problem of this device, also if it is created while the store is open | After it is dropped, everything goes on |

### Open for the next phases

- **D:** `receive` refuses to run on the home. Rule 6, by which a home takes back entries that it has lost, needs it. *Done in phase D.*
- **D:** `HistoriesDiffer` and `RowsDiffer` become further cases of `Stop`. *Done in phase D.*
- **G:** `receive` reads the whole outbox every time. With many own changes, this counts in the measurements.
- **S1:** A unique index that fdb is still building is not tested. The store should not let apps create one on a shared table at all.

## D — Two stores

**Done** on 2026-12-24 with fdb `8366dba`.

The tests use three devices, which make seven changes apart from each other, two of them in conflict. Then they meet. In the end, all logs, rows and hashes must be equal and all outboxes empty. Every message is encoded and decoded on its way.

| Exit check | Result |
| --- | --- |
| A test for each rule | 27 new tests, 78 in `frt-sync` altogether |
| Both sides send at once | Passes in memory and with three fdb databases |
| Every message twice, and the latest one first | Passes |
| Cut into other portions that overlap, mixed with loss, repetition and any order | 300 random runs |
| A lost answer | Each message is lost once. The next contact makes up for it |
| An entry through a third store | Passes, also for changes that come before the home is there |
| The exchange comes to rest | Yes. If nobody lacks anything, a new contact costs one message in each direction |

Two more cases: every call of the database fails once during the exchange, on each device. And the home returns to an old copy, fetches what it has lost, and only then gives out numbers.

The runs of phases A and C were repeated because shared code has changed: 100,000 runs of changes and 50,000 of one device in memory, 500 of each with fdb, and 20 with a copy at every write. No difference.

**A mistake in the first version:** the home answered a device that was behind with entries and also with its own `Have`. If the `Have` always came first, the device answered that it still lacked the entries, without end. The test with the latest message first found it. Now whoever sends entries sends nothing else.

**Planted mistakes.** I tried 27 in copies of the code, among them number 12 of the plan. The first tests missed five: a missing answer after a gap, a gap in the own changes that is not noticed, devices in the wrong order in a message, and two that only cost more messages. With three more tests and one that was extended, all 27 are found. Number 13, a message before the commit, is left for phase E: a session returns messages only after saving, so only the program around it could make this mistake.

### Decided while building

| Decision | Reason |
| --- | --- |
| **`Entries` contains the hash of the log before its first entry** | So a device notices a different history from the entries alone, even if a `Have` was lost |
| **`Have` contains the hash of the rows** | Rule 4 needs it |
| **The reason for a stop is saved** | Otherwise the space would go on after a restart |
| **While the home fetches lost entries, it refuses changes of its user** as a problem of this device, and ignores those of others | Their numbers may be used already. The others send theirs again afterwards |
| **A device that finds its own number too low stops at once,** even without a new change | It is an old copy, and its next change would use a number twice |
| **A session remembers only its partners** and how far the home is behind | After a restart, it simply says again what it has |
| **`FdbStore::open_unsynced`** for tests | `open` refuses a database that does not sync its commits |

### Open for the next phases

- **E:** The exchange with fdb is only tested with a short sequence so far. Crashes between saving and sending are missing. *Done in phase E.*
- **G:** `changes` reads the whole outbox for each message.
- **Y4:** A device that stops does not tell the others. If it is the only one with the lost entries of the home, the home waits for them and takes no changes until it is restarted.
- **Y4:** If the home returns to an old copy and its user makes a change before it meets anybody, the histories differ and the space stops. This is noticed, but not repaired.
- **Y2:** Nothing is signed yet, so a device with a mistake can stop the space on others.

## E — Random runs

**Done** on 2026-12-24 with fdb `8366dba`.

Two to five devices do 20 to 59 random things: change something, meet, separate, lose or repeat messages, crash, and let a call of the database fail. In the end, everybody is connected. Then all logs, rows and hashes must be equal and match the reference, all outboxes must be empty, and every saved change must be in the log exactly once.

| Exit check | Result |
| --- | --- |
| 10,000 runs with fdb | 393,622 events, no failure. Four processes took three minutes |
| One million runs in memory | 39.5 million events, no failure |
| Old copies: a device or the home continues with older files | 200,000 runs in memory and 2,500 with fdb. Always equal or stopped with an error, never different unnoticed |
| A hundred seeds twice, in separate processes | Exactly the same messages, with fdb, also with old copies |

Every run with fdb also runs in memory, side by side. All messages were the same, and so was the content after every crash and in the end.

| In the 10,000 runs with fdb | Times |
| --- | --- |
| Conflicts | 28,912 |
| Blocked changes that applied in the end | 1,516 |
| Unique values that moved | 3,325 |
| Messages lost, repeated | 8,931 and 9,063 |
| Crashes while writing | 2,098 |
| Crashes just before the commit, just after it | 2,367 and 1,543 |
| Crashes at the end of a call, before its messages were sent | 11,040, also in calls that wrote nothing |

### Two mistakes that the runs found

1. **A saved change was reported as not saved.** After saving a change of the user, the exchange read the numbers again for its message. If that failed, the user got an error that means "nothing was written". Making the change again would have saved it twice. Now everything is read before saving, and nothing can fail afterwards.
2. **The home waited for entries that nobody had.** A home with older files refuses changes until it has fetched what it lost. If the device that had reported these entries returned to older files too, the home waited until it was restarted. Now only what each device said last counts.

Both were made in phase D. The program shortened them to 2 and 12 events and printed them as tests, which are in `world.rs` now. `frt-sync` has a unit test for each as well.

**Planted mistakes.** This belongs to phase F, but I tried eight in advance, with 1,000 runs each in memory. A copy without a mistake was the control. Seven were found, among them numbers 1, 3, 12 and 13 of the plan and the two mistakes above. Two results are important for phase F:

- **Not found: a home that gives out numbers while it still lacks entries.** The histories then differ, and the space stops. With old copies, that is an allowed end. A test of phase D finds this mistake.
- A device that ignores that its own number is too low is only noticed because the program counts how often devices stop.

### Decided while building

| Decision | Reason |
| --- | --- |
| **The script is made up in memory and then repeated with fdb** | Good changes need the current rows. And both databases can be compared after every event |
| **A failing call of the database** is one of the random events | It was not in the plan, and found the first mistake |
| **Messages still arrive after a crash,** also those from before it. After a separation, they are lost | The first is harder than reality. Without the second, devices would hardly ever be apart |
| **With old copies, everybody meets twice in the end** | A message from before the return may arrive last and be wrong by then. The next contact corrects it |
| **`RowsDiffer` is never allowed,** not even with old copies | Older files are still correct, so only a mistake can cause it |

### Open for the next phases

- **F:** Before copying the code for a planted mistake, give all files a new time. Cargo compares only times, and otherwise kept the mistake before it. *Done in phase F.*
- **F:** The home that gives out numbers too early, see above. *Done in phase F.*
- **G:** The runs have short logs and outboxes, and never reach the limits of a message. Only tests of phase D do.
- **Y4:** As before, a home waits until it is restarted if the only device with its lost entries has stopped.

## F — Prove that the tests find mistakes

**Done** on 2026-12-25 with fdb `8366dba`.

**All 15 mistakes are found: 14 by the random runs within 1,000 runs, one only by a unit test,** because it does no harm with today's fdb. Copies without a mistake were the control, and nothing was found in them.

The numbers say which run was the first to fail, beginning with seed 1. *Device* is the test of one device, the last two are the runs of phase E without and with old copies.

| # | Mistake | Device | Several devices | Old copies |
| --- | --- | --- | --- | --- |
| 1 | A blocked change leaves the outbox | 4 | 2 | 1 |
| 2 | Own changes are not undone before new entries | 1 | 1 | 1 |
| 3 | They are undone oldest first | 16 | 1 | 2 |
| 4 | The old state stays in the outbox | 1 | 2 | 1 |
| 4 | Only the old effect stays | 1 | 3 | 3 |
| 5 | `next_number` is derived from the outbox | 1 | 7 | 14 |
| 6 | `frt_seen` is written in a second transaction | 4, with fdb | 19, with fdb | Not tried |
| 7 | The home gives a repeated change a second number | 2 | 1 | 1 |
| 8 | Entries are accepted although there is a gap | 1 | – | 597 |
| 9 | The first steps of a change remain | 1 | 7 | 2 |
| 10 | A problem of the device is recorded as "does not apply" | 1 | 64 | 106 |
| 11 | Unconfirmed changes count in the hash of the rows | 1 | 1 | 1 |
| 12 | The running hashes are not compared | – | – | 33 |
| 13 | A message is sent before the commit | – | 20 | 39 |
| 14 | A row from the index is used without comparing its key | – | – | Not tried |
| 15 | A unique value is looked up only in the database | 57 | 2 | 17 |

A dash means that 1,000 runs did not find it. For 12 and 13, that is expected of the device test: it knows neither hashes of others nor messages. The runs of single changes from phase A found 9 and 15 too, in runs 1 and 146.

The four further mistakes from phase E were found as well, all of them with old copies: a saved change that is reported as not saved in run 19, a home that waits forever in run 33, one that gives out numbers too early in run 278, and a device that ignores its own number being too low in run 413.

**Number 14 does no harm at the moment.** The index of fdb may return rows that have other values by now. But `apply_zset` changes a row in place only if all its unique values stay the same. Otherwise it deletes the row and inserts a new one, and a deleted row is not visible. So the comparison never decides anything for a shared table. It stays, because fdb promises only candidates, and an `UPDATE` in SQL does change rows in place. The test `old_versions_of_a_row_are_not_found` from phase B fails without the comparison.

### What had to be improved

| Improvement | Reason |
| --- | --- |
| **The home must not give out a number while it knows that it lacks entries.** The world remembers what each device said last and checks this after each call | In phase E, the runs did not find this mistake. It only led to a stop, which is allowed with old copies |
| **A device whose own number is too low must stop at once** | This mistake only showed because the program counts how often devices stop |
| **A simulated failure of the database happens once.** Before, every call after it failed too | Number 10 could hide: the write that would have recorded the wrong result failed as well |

With these improvements, the runs without planted mistakes were repeated, with new seeds and no failure:

| | In memory | With fdb |
| --- | --- | --- |
| Several devices | 20,000 | 500 |
| The same with old copies | 30,000 | 300 |
| One device | 20,000 | 500, and 10 with a copy at every write |

The library did not change in this phase, so the 10,000 runs with fdb and the million in memory from phase E were not repeated.

Nothing new is open. The points for G and Y4 from phase E remain.

## G — Measurements and decision

**Done** on 2026-12-25 with fdb `8366dba`.

**The design holds, with one new rule.** Of the three reasons to change it before Y2, one applied:

| Question | Answer |
| --- | --- |
| Does receiving an entry take more than 16 ms with 100 own changes? | **No.** 2.3 ms, and less than 3.2 ms in 95 % of all cases |
| Can one change still block a space for everybody? | **It could,** by using up the memory of every device. A new limit prevents that, see below |
| Does the exchange come to rest? | **Yes,** in all random runs. 10,000 entries need 44 messages in total |

### The new rule

A change was limited to 10,000 steps and 4 MB, but not in what it touches. A short change can add 1 to a counter in many rows with long texts, and every device has to load these rows, about eight times:

| Change | Rows | Before | With the limit |
| --- | --- | --- | --- |
| 28 KB, 400 steps | 200 MB | 1.5 GB of additional memory, 16 s on a busy computer | Does not apply. No additional memory, 0.1 s |

With 10,000 such rows, it would have been about 40 GB. Every device would have failed, again after each restart, because the change has its place in the log.

- **The rows of a change may have 32 MB together,** counted before and after each step: 8 bytes for each value, plus the length of texts and bytes. This depends only on the change and the confirmed rows, so all devices decide the same. The reason is `RowsTooLarge`.
- **The first step always counts as fitting.** Otherwise nobody could change or delete a very long row.
- **A transaction takes no further entry after 32 MB of rows.** Many allowed changes could fill the memory too. Devices may differ here, because it changes no result.
- **Random runs reach the limit,** because their tables have one of 1,000 bytes. The simple version contains the rule too, written separately. One in 200 changes is refused because of it.

**Checked again,** because the rules have changed: with fdb, 10,000 runs with several devices, 1,000 with old copies, 300 with one device and 10 with a crash at every write, and 32,000 in memory. No failure. Seven planted mistakes in the new code were all found by unit tests, two of them also by the random runs.

### Times

`crates/frt-sim/examples/times.rs` measures with the real code, from the bytes of a message to the bytes of the answer. Every commit is on disk before the answer. 100,000 tasks, one live view of all of them in memory, a cache of 16 MiB (fdb's default), an i7-1165G7. Syncing the disk alone takes 1.1 ms. Other programs used less than a fifth of the processor, unless noted otherwise. Disturbed runs were repeated.

| Own changes | New entries | Median | 95 % are faster than | Median with 128 MiB cache |
| --- | --- | --- | --- | --- |
| 0 | 1 | 1.4 ms | 2.4 ms | 1.4 ms |
| 10 | 1 | 1.5 ms | 2.4 ms | 1.5 ms |
| **100** | **1** | **2.3 ms** | **3.2 ms** | 2.9 ms |
| 100, all on one row | 1 | 1.8 ms | 2.5 ms | 1.9 ms |
| 1,000 | 1 | 20 ms | 21 ms | 13 ms |
| 1,000, all on one row | 1 | 4.6 ms | 5.7 ms | 4.9 ms |
| 0 | 1,000 | 82 ms | | 58 ms |
| 100 | 1,000 | 90 ms | | 68 ms |
| 1,000 | 1,000 | 166 ms | | 70 ms |

An own change of the user takes 1.3 ms, no matter how many are waiting.

**Ten million tasks,** 3.2 GB, of which 100,000 are in the live view, with the same cache of 16 MiB. The changed rows are spread over the whole table:

| Own changes | New entries | Median | 95 % are faster than |
| --- | --- | --- | --- |
| 0 | 1 | 2.3 ms | 3.4 ms |
| 100 | 1 | 3.3 ms | 5.1 ms |
| 1,000 | 1 | 32 ms | 33 ms |
| 0 | 1,000 | 0.60 s | |
| 1,000 | 1,000 | 0.52 s | |

An own change takes 1.8 ms. So a single entry hardly depends on the size of the table, but many entries for scattered rows take six times as long as in the small one. Almost every row is on a page of its own then, and fdb read and wrote about 200 KB per entry.

In earlier attempts, one in twenty transactions took 17 to 18 ms, and one round of 1,000 entries 13 s. Before those, the program had just copied the 3.2 GB, and the system was still writing them. Now it waits for that first, and the slow ones are gone. **On a real device, the same can happen when another program writes a lot.**

**Long absence.** Both sides in one process, until nobody has anything more to say:

| Entries missed | Own changes | Total | Longest message |
| --- | --- | --- | --- |
| 10,000 | 0 | 0.8 s | 44 ms |
| 10,000 | 100 | 1.0 s | 51 ms |
| 10,000 | 1,000 | 1.8 s | 84 ms |
| 0 | 1,000 | 0.1 s | 24 ms |
| 0 | 10,000 | 3.9 s, while other programs used a third of the processor | 0.25 s |

During the longest message, changes of the user wait. `changes` and `receive` read the whole outbox each time. That takes 2 ms for 1,000 own changes and 25 ms for 10,000, so it stays as it is. Somebody who works offline long enough for more than that would notice it.

**100,000 changes to the same five rows do not get slower:** 0.18 to 0.19 ms each from beginning to end, without waiting for the disk. Changes to 100,000 different rows took 0.24 to 0.26 ms. The files grew by 30 MB in both cases, evenly.

**The largest allowed changes:**

| Change | Receive | Own change | An entry while it is unconfirmed |
| --- | --- | --- | --- |
| 10,000 steps, 0.7 MB | 0.33 s | 0.33 s | 0.10 s |
| 1,900 long texts, 3.9 MB | 0.33 s | 0.08 s | 0.06 s |

### Bytes per change

| | Change itself | Old and new rows in the outbox | Files, with its entry in the log | Files, while it is in the outbox |
| --- | --- | --- | --- | --- |
| Add to a counter | 78 | 249 | 307 | 569 |
| New title | 169 | 249 | 589 | 851 |
| New task | 171 | 135 | 746 | 858 |

The files include the row itself, its older versions and the indexes. **The encoding stays as it is.** Phase A left open whether its 6 bytes per value and 4 per record matter. For the smallest change, they are more than half of the 78 bytes, but the files need four times as much anyway.

### Open for the next steps

- **Y2:** Signatures and encryption are not in any of these times. Checking one signature took 0.25 ms in an earlier test, so it will cost more than applying the entry.
- **Y3:** Reading the outbox only from a certain number would save time for somebody with many thousands of own changes.
- **S1:** The store must tell the user when a change is refused because its rows are too large. An app can then divide it.
- **Y4** and **S1:** The points from earlier phases remain.
