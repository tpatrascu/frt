# Implementation plan: synchronization in large spaces and after long absence

- **Specification:** [synchronization](../specs/frt_sync.md), sections [5.2](../specs/frt_sync.md#52-who-connects-to-whom), [6.5](../specs/frt_sync.md#65-changing-the-home), [9](../specs/frt_sync.md#9-joining-leaving-long-absence) and [11](../specs/frt_sync.md#11-do-the-copies-agree), and step Y4 of its [order of work](../specs/frt_sync.md#13-order-of-work)
- **Depends on:** [Y3](sync_y3_plan.md), all of it. Y3 is planned and not built, so everything here relies on its [contract](sync_y3_plan.md#31-what-other-plans-can-build-on)
- **Others wait for parts of this:** [O1](server_o1_plan.md) for phase A, [U2](ui_u2_plan.md) and [B4](broker_b4_plan.md) for phase B. So these two come first and are small
- **Database:** always the latest `main` of `fdb`
- **Results:** record them in `sync_y4_results.md` in this directory
- **Decisions:** [D1 to D9](#4-decisions) were accepted on 2026-12-29, and are in the [spec](../specs/frt_sync.md) since then
- **Waiting on you:** nothing

## 1. Goal

A space works with 1,000 devices of which most are off, with a device that comes back after months, and with a home that never comes back.

**Done when**

- a device that was off for 60 days returns, has what the others have, and none of its own changes is lost. For each of them, the user can see what became of it,
- in a simulation with 1,000 devices, of which a third is online, a change reaches all of these within seconds, and no device sends more than three times the median,
- a change reaches the home although its author is not connected to it,
- everybody sees who has received a change, and the log does not grow without end,
- the home can be moved, also if the old one is gone. Afterwards, all copies are equal, and no change has disappeared silently,
- two copies that differ are noticed, reported with the rows, and one of them is loaded again,
- every planted mistake of [phase H](#12-h--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Six partners per space, passing on for others | Relay and mailbox | O1 |
| Receipts and "received by 312 of 340" | `done_when = Received` in the app library | A3 |
| Names of people and spaces | Showing and entering them | [U2](ui_u2_plan.md) |
| Shortening the log, returning after long absence | Backup of a whole space | O2 |
| Moving the home to another device | A server as home | O2 |
| Finding and repairing differences | Comparing merged data | Y5 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Passing on the changes of others | |
| **B** | Names of people and spaces | |
| **C** | Six partners | A |
| **D** | Receipts | C |
| **E** | A shorter log, and coming back | D |
| **F** | Moving the home | E |
| **G** | Comparing copies | E |
| **H** | Large simulation, random runs, planted mistakes | A to G |
| **I** | Measurements and decision | H |

## 2. What was checked beforehand

I read `frt-sync` at `98aa6da` and wrote a small simulation of who connects to whom.

**What the code does today**

| Fact | Consequence |
| --- | --- |
| **The home takes changes only from their author.** `on_changes` ignores every envelope with `env.from != from`, and `on_have` offers own changes only to the home. The spec says that Eva brings Ana's changes along. No code does that, and Y3 does not add it | With six partners out of 1,000, most authors are never connected to the home, and **their changes would never be confirmed.** This is why phase A comes first |
| **`term` is always 1.** A `Have` with another term is ignored, and no record exists that would change it | Moving the home is new from the beginning |
| Entries are checked with the key of **the current home** (`verify_home(meta.home)`) | After a move, older entries need the key of the older home. A table of terms |
| The log has the content of each change, but not the rows from before it. Only the outbox has these | A confirmed entry cannot be undone. A device that has too many needs another way ([D5](#4-decisions)) |
| If somebody asks for entries that were deleted, `entries()` finds nothing and nothing is sent | A device that was away for long would wait forever, without any message |
| `join_from_donor` refuses a space that exists already | Returning needs a way that keeps the old copy and the outbox |
| A snapshot first goes into tables of its own (`join_<space>_…`), then in portions into the real ones | The step in between can become a comparison: write only what is different |
| The outbox is not encrypted, and old epochs are detected (`stale_epoch`) | Own changes can be sent after 60 days, with the key of today |
| Different sums stop a space only if the **home** says so | Stays. Any other device could be the damaged one |

**Who connects to whom.** 1,000 devices, each online with a chance of one third, 300 different spaces for each line. "Copies" counts how often a device sends one change if it sends it to each partner that may still lack it.

| Choice | Everybody reached | Steps (median, longest) | Most partners of one device | Copies per device (mean, most) |
| --- | --- | --- | --- | --- |
| 6 at random, no upper limit | 300 of 300 | 4, 5 | 19 | 5.4, 18 |
| 6 at random, at most 12 | 300 of 300 | 4, 5 | 12 | 5.3, 12 |
| **6 at random, at most 8** | **300 of 300** | **4, 5** | **8** | **5.1, 8** |
| 4 at random, at most 8 | 300 of 300 | 5, 6 | 8 | 3.4, 8 |
| 3 at random, at most 6 | 300 of 300 | 7, 8 | 6 | 2.4, 6 |
| 6 by a fixed order of keys, at most 8 | 300 of 300 | 5, 5 | 8 | 4.7, 8 |

| Fact | Consequence |
| --- | --- |
| **Without an upper limit, one device can have three times the work of the others** | At most 8 ([D1](#4-decisions)) |
| If a third of the online devices disappears at once, everybody was still reached in 266 of 300 cases with 6 partners, in 79 with 4 and in 2 with 3 | 6 and not fewer. New partners within seconds |
| A device needs about 13 attempts until it has its partners, because two thirds are off | Try several at once, first those that were seen last |

**What receipts cost,** calculated: a signed one needs about 82 bytes. If 333 devices each confirm every batch and everybody passes on everything to 6 partners, that is 164 KB per batch and device, and at 8 changes per second 1.3 MB/s. In rounds of 60 s, it is 2.7 KB/s.

**Not checked**

- All of this with real connections. The simulation has no times, no losses and no stores.
- How long 1,000 devices take in the test program, and with how much memory. Phase H begins with this.
- Replacing a copy by comparing it, with a million rows.

## 3. Structure

```text
frt/crates/
  frt-sync/src/
    carry.rs               new: envelopes of others, until they are in the log
    receipt.rs             new: Receipt, rounds, who is absent
    home.rs                new: NewHome, the table of terms, what happens to entries that are too many
    compare.rs             new: sums of ranges of keys, the report
    names.rs               new: PersonCard, name of the space
    exchange.rs            Changes from anybody, TooOld, Receipts, NewHome
    snapshot.rs            replace: compare the received tables with the real ones, write differences
    message.rs             + Receipts, NewHome, TooOld, Compare, Cards
  frt-net/src/links.rs     choice of partners instead of "all"
  frt-store/src/
    sync.rs                receipts, shortening, replacing, state for the user
    housekeeping.rs        deletes log entries in small steps
  frt-broker/              MoveHome, SetName. SpaceState and Members get more fields
  frt-sim/src/
    mesh.rs                --test mesh: 1,000 devices in memory
    world.rs               long absence, new homes, damaged rows
```

**New tables,** all with `space` in front:

```sql
frt_carried (space, author, number, last, bytes, envelope) -- changes of others that have no place in the log yet
frt_receipt (space, device, log_number, round, sig)  -- the newest of each device
frt_terms   (space, term, home, after_number, record) -- which home gave out which numbers
frt_not_applied (space, device, number)              -- did not apply, until its author has confirmed it
frt_cards   (space, person_key, name, number, sig)
```

**What others get from this step:**

```text
SpaceState += { name, received: [(log number, devices, people)], waiting_for: [person],
                absent: [device], home: device, home_last_seen, suggested_home: device?,
                rejoining: Progress?, unknown_results: [number] }
Members    += { name of the space, name of each person, chosen by }
MoveHome(space, device) -> Ok | Refused
SetName(space, name), SetMyName(name)
event ConfirmedAgain(space, from number)      // after a move of the home: these are open again
```

**One sentence of the contract of Y3 changes:** `confirmed_through` can become smaller when the home is moved without the old one ([phase F](#10-f--moving-the-home)). `ConfirmedAgain` says so. [A3](implementation_order.md#2-dependency-table) must not treat *Confirmed* as final in this one case.

## 4. Decisions

**All accepted on 2026-12-29.**

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Six partners at random, at most eight,** plus one in the same local network. The home takes up to 32 | In my simulation, everybody was always reached in 5 steps, and nobody had more than 8 times the traffic of one copy | Four, at most eight. A third less traffic, but far more often cut off when many leave at once |
| **D2** | **Everybody keeps the changes of others until they are in the log,** at most 64 MB per space and 16 MB per author | A change must also reach the home if its author leaves right away | Only pass on, never keep. Then two people who are never online together get nothing |
| **D3** | **Each receipt is signed by its device.** In spaces with up to 32 devices they go out with each `Have`, in larger ones in rounds of 60 s | Whoever invents receipts could make others delete their log, and show "Bob has it" | Collected numbers without signatures, as in the spec. A twentieth of the size, but a stolen device can lie about everybody |
| **D4** | **Each device shortens its log on its own,** by one rule: everybody who is not absent has confirmed it. Absent means no receipt for 30 days, or 100 MB behind | No agreement is needed. If two devices decide differently, one of them can still help with entries, the other with a copy | An entry in the log for each absence |
| **D5** | **Too many entries are not undone. The copy is replaced by comparing it with that of the new home** | Undoing would need the old rows of every confirmed change, forever, for something that hardly ever happens. The way is the same as after a long absence, so there is one instead of three | Keep the old rows in the log. About twice its size |
| **D6** | **A move is a record of its own, `NewHome`, not an entry in the log.** It names the last number of the old home, if it can still be asked | The old home cannot sign an entry when it is gone | |
| **D7** | **A planned move loses nothing, one without the old home says what it may lose** before the owner agrees | The second can take back what others have seen as confirmed | Allow only planned moves. Then a broken laptop ends the space |
| **D8** | **People choose their own names, and each user can give them another one,** which only this user sees. An owner names the space | A name is only a claim. The user's own one counts more | Names only in the invitation. Then two people see different ones |
| **D9** | **After 60 s without the home, the user sees it. After 7 days, the owner gets a suggestion for another one.** Never automatically | An automatic move would split the space if both parts still work | |

## 5. A — Passing on the changes of others

1. `Changes` may contain envelopes of **any active device of the space**, whoever sends the message. Each has the signature of its author, which is checked before anything else.
2. **A device that is not the home** stores them in `frt_carried` if they follow the last number that it knows of this author, from log or `frt_carried`. It does not decrypt them.
3. `Have.seen` contains, for each author, the last number that the sender has, in the log or carried. It lists only those above the log. So the existing rule "send what the other lacks" works without a new message.
4. The home takes them like today: only without a gap. It does not matter who brought them.
5. **An entry in the log** deletes the carried envelopes up to its number.
6. **Limits** ([D2](#4-decisions)): beyond them, new envelopes of this author are not kept, but still passed on to partners who are connected. The flood limits count for the sender of the message **and** for the author, otherwise one device could use up the share of another one.
7. **After a change of the epoch,** carried envelopes of an older one are worthless, because the home refuses them. They are deleted, and the author encrypts again.
8. The rule of Y3 that the author must belong to the connection now holds for the `WireMessage`, no longer for its content.

**Exit check.** Ana, Eva and Bob (home). Ana never meets Bob. Eva meets Ana, then Ana is off, then Eva meets Bob, then Ana. Ana's change is confirmed. The same in the 200,000 runs of Y3 in memory, with partners chosen at random. An envelope that was changed, repeated or invented on the way changes nothing.

## 6. B — Names of people and spaces

1. **`PersonCard { person, name, number }`,** signed with the key of the person. The highest number counts. It travels like the contacts of Y3, and with the request to join.
2. **The name of a space** is a new `GovOp::SetSpaceName`, so only an owner can change it, and everybody sees the same one.
3. **Own names for others** are in the state of the broker, not in the space.
4. **Rules:** at most 64 characters, no control characters, nothing that changes the direction of writing. Two people in a space may have the same name. `Members` then says so, and the UI service shows a part of the key too.
5. The broker signs cards, as it signs entries. A store cannot.

**Exit check.** Ana renames herself while Bob is off for a week. Later, all see the new name. An older card does not replace a newer one. A card signed by another person is dropped.

## 7. C — Six partners

`links.rs` gets a choice instead of "all":

1. **Whom to ask:** devices with a contact of the last 24 h first, in random order, then the others. Three attempts at a time. A device that already has 8 partners for this space answers `Full` with up to five others that it knows to be online.
2. **When there are six, nobody is asked any more.** With four or fewer, at once. Otherwise once a minute, so that small gaps close without a rush.
3. **One connection for all spaces.** A partner that shares three spaces is worth more than three partners. So each space prefers connections that exist, but at least three of the six are chosen without looking at that. Otherwise the same few would always be connected with each other.
4. **One in the same network** in addition, if there is one.
5. **The home** takes up to 32 partners per space, and everybody tries it as one of the first. If there is room, a change has two steps instead of ten.
6. **What is sent:** changes and entries up to 4 KB at once to every partner that lacks them according to its last `Have`. Larger ones only after its next `Have`, so that they do not come five times.
7. **Exchange of partners:** every 30 minutes, one is replaced at random. This mixes groups that have formed.
8. Spaces with up to 9 devices connect to all, as in Y3.

**Exit check.** 100,000 random runs of `links.rs` against a simple model. With 1,000 devices of which a third is online, everybody is reached in all of 1,000 runs, nobody has more than 8 partners except the home, and after a third disappears at once, everybody is reached again within 15 s of simulated time.

## 8. D — Receipts

1. **`Receipt { space_tag, device, log_number, round }`,** signed by the device. It means: "I have safely stored everything up to here."
2. **A `Have` counts as one** for the partner that gets it. Receipts are for all others.
3. **Rounds:** in spaces with more than 32 devices, each device sends its partners once a minute the receipts that are new to it, on battery every 5 minutes. Devices are named by their place in the sorted list of the epoch, so an entry has about 82 bytes.
4. **If a command waits for certain people,** their devices are asked to send a receipt at once, and it is passed on without waiting for the round. This is limited to 20 devices per command.
5. **For the user:** a change is *received* by a person if one of their devices has it. The broker reports numbers and the names of up to ten people who are missing.
6. A receipt with a lower number than a known one is ignored. A receipt above the log of the receiver is kept, but counts only when the log is there.

**Exit check.** In 10,000 random runs, a receipt never says more than what its device has on disk, also if that crashes right after sending. With 1,000 devices, everybody online knows all others after 6 rounds. A forged receipt has no effect.

## 9. E — A shorter log, and coming back

**Shortening**

1. **Housekeeping** deletes entries that everybody who is not absent has confirmed, in portions of 500, only while nobody writes, and never the last 1,000. A device that was only away for an hour never needs a copy.
2. **Absent** ([D4](#4-decisions)) is computed from the receipts with the clock of this computer. If it jumps by more than a day, nobody becomes absent for the next 24 h.
3. `frt_not_applied` keeps the numbers of changes that did not apply, until their author has confirmed the entry. It is part of a snapshot, and of the state that the home signs: its sum goes into `state` of the `HomeCheckpoint`, next to those of the rows, the members and `seen`.

**Coming back**

4. A partner that no longer has the entries answers **`TooOld { first }`**. The device asks its other partners for 30 s. Perhaps one of them still has the entries, and that is much cheaper.
5. Otherwise it asks for a snapshot, over the way of Y3, into the tables `join_<space>_…`.
6. **Replacing:** both copies are read in the order of their keys and compared in portions of 5,000 rows. Only differences are written. Live queries see only what really changed. Meanwhile, the space can be read, and new own changes go into the outbox.
7. **The state of the space changes with the last portion,** in one transaction: log number, hashes, `seen`, members, epochs. Until then, the space is marked as `rejoining`, and a crash starts at the last portion. **Before that, the copy must be the state that the home has signed.** Any member can answer with a snapshot, also a reader, or whoever holds a stolen device, and everything in it is only a claim. So the device computes the state from what it is about to have: the rows after the replacement, members with their roles, devices, `seen` and `frt_not_applied`. It must be `state` of the `HomeCheckpoint` for this log number. Otherwise nothing of the table below happens, the rows are replaced again from another partner, and the user sees from whom the wrong copy came. The checkpoint itself must not be older than the newest one that the device has seen.
8. **Own changes,** only after this check, because a false `seen` would drop changes that were never sent:

   | In the outbox | What happens |
   | --- | --- |
   | Number above `seen` of the snapshot | Stays. It is tried again on the new rows and sent, encrypted with the key of today |
   | Number in `seen`, not in `frt_not_applied` | Confirmed |
   | Number in `seen` and in `frt_not_applied` | Did not apply. The user learns it, with the content, as for every other refused change |
   | In `seen`, but the snapshot comes from somebody who joined later and does not know | `unknown_results`. The user sees "sent, result unknown". Then another partner is asked |

9. **If the device was removed in the meantime,** it gets the notice. Before the space is deleted, the user sees how many own changes were never sent, and can save them as a file.
10. **Too long for the key:** the owner's packed keys are kept for absent devices as long as they are members ([phase B of Y3](sync_y3_plan.md#6-b--rules-that-survive-a-restart-and-joining-in-two-halves)). A device needs only the newest one, because the snapshot has everything older.

**Exit check.** 60 days in simulated time: Bob makes 50 changes, is off, the key changes twice, the log is shortened by all. Bob returns: all copies are equal, and each of his 50 changes has a result. The same with crashes at every step, 10,000 runs. A reader gives a copy with one changed row, with one raised `seen`, with one changed role and without one entry of `frt_not_applied`: all four are refused, and nothing of them stays. A live query over an unchanged table sees no change.

## 10. F — Moving the home

1. **`NewHome { space, term, home, after: (number, hash)?, owner }`,** signed by an owner. It is stored in `frt_terms` and passed on by everybody with the first `Have` that shows an older term.
2. **Which one counts:** the higher term. At the same term, the higher key of the owner. The loser is told.
3. **Planned:** the owner's device asks the old home. It stops giving out numbers, signs its last one, and this becomes `after`. The new home begins only when it has this entry.
4. **Without the old home:** `after` is empty. The new home collects for 60 s from everybody it can reach, takes the longest log that the old home has signed, and begins there. The owner sees before: "Up to 12 changes that others have already seen as confirmed may be open again. Last contact with Bob's desktop: 3 days ago."
5. **From then on,** each entry is checked with the key of the home of its term, from `frt_terms`. The first entry of a term follows the hash of `after`.
6. **Whoever has more entries of the old term than the new home** ([D5](#4-decisions)):
   - gives the new home the envelopes of these entries, as carried ones. They still have the signatures of their authors, so they get a new place in the order at once, if the key is still the same,
   - replaces its copy as in phase E,
   - puts **its own** changes among them back into the outbox, with their old numbers. `ConfirmedAgain` tells apps and user.
7. **The old home comes back:** it sees the higher term, orders nothing any more and does the same. It never sends an entry with a number that it gave out after `after`.
8. **Suggestion** ([D9](#4-decisions)): the device that was online most in the last 14 days, by the receipts, and preferably not on battery.

**Exit check.** 10,000 random runs with planned and unplanned moves, old homes that return, and two owners who move at the same time. Afterwards, there is one home and one history, and every change of every author is confirmed, refused, or in the outbox of its author. None appears twice. The model of Y1 for old copies passes with two terms.

## 11. G — Comparing copies

1. The home sends its sum with each `Have`, as today. A difference stops the space on this device with `RowsDiffer`.
2. **The range:** the device asks for `Compare`. Both compute sums for portions of 1,000 rows in the order of keys, at the same log number. One pass is enough, because sums can be added. For a million rows, that is 1,000 sums of 32 bytes.
3. **The rows** of the first ten portions that differ go into a report on the disk of this device, only with keys and names of columns, without contents. It is for us: a difference is always a mistake or a damaged disk.
4. **The user** sees "Your copy of Project X differs from Bob's" and "Load again". This replaces the copy as in phase E, with the outbox kept.
5. **Once a week,** each device computes the sum of its rows from the table itself, in the background and in portions, and compares it with the stored one. Otherwise, a damaged disk would show only when the row is read.

**Exit check.** A test changes one row of a million behind the back of the store. The weekly check finds it, the report names the right row, and after loading again, the sums are equal. An honest device is never stopped by a wrong sum of somebody who is not the home.

## 12. H — Prove that it holds

1. **`--test mesh`:** 1,000 devices in memory with `links.rs` and an invented network, a third online and changing all the time, delays of 5 to 200 ms, 1% loss. 500 people make 8 changes per second for 10 minutes of simulated time. Counted: time until everybody online has a change, bytes per device, partners, steps. Also with 10, 32, 33 and 100 devices, where the rules change.
2. **Random runs:** `--test world` and `--test net` get long absence, shortened logs, moves of the home, renamed people and damaged rows. 10,000 with fdb, 200,000 in memory.
3. **Hostile members,** in addition to those of Y2 and Y3:

   | Attempt | Result |
   | --- | --- |
   | Signs receipts for others, or for entries that it does not have | The first has no effect. The second harms only itself: it needs a copy |
   | Passes on nothing | Its partners get everything from the others |
   | Invents carried changes, or keeps back single ones | The signature does not match. A gap is asked for elsewhere |
   | Fills the memory for carried changes | The limit for each author |
   | Answers every request for partners with 1,000 addresses | At most five, and only devices of the space |
   | A reader signs a `NewHome` | Refused, as without the role of owner |
   | The old home goes on giving out numbers | Nobody takes them after they know the new term |
   | Answers `TooOld` although it has the entries | The others are asked for 30 s. A copy at worst, and only one that the home has signed |

4. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Send only own changes, as today |
   | 2 | Store carried changes with a gap |
   | 3 | Delete carried changes when they are sent |
   | 4 | Count the traffic of carried changes only for the sender |
   | 5 | No upper limit for partners |
   | 6 | Choose all partners among existing connections |
   | 7 | Send a receipt before the commit |
   | 8 | Accept a receipt without a signature |
   | 9 | Delete the log although a device that is not absent lacks it |
   | 10 | Mark everybody as absent when the clock jumps |
   | 11 | Empty the outbox when a copy is replaced |
   | 12 | Report a refused change as confirmed after a return |
   | 13 | Change the log number before the last portion is written |
   | 14 | Check old entries with the key of the new home |
   | 15 | Accept the lower key at the same term |
   | 16 | Let the new home begin before it has the last entry of the old one |
   | 17 | Forget own confirmed changes that the new home lacks |
   | 18 | Compare sums at different log numbers |
   | 19 | Accept an older card |

**Exit check.** All runs and tests pass, all 19 mistakes are found, and the unchanged copy has none. `sync-hostile`, `net` and `net-hostile` still pass.

## 13. I — Measure and decide

In a release build, with every commit safely on disk where a real store is involved:

| | The design has to change before Y5 if |
| --- | --- |
| Change until everybody online has it, 1,000 devices, simulated delays of 5 to 200 ms | More than 5 s (p99) |
| Bytes sent by one device, against the median | More than three times, without the home |
| Traffic of a device while 8 changes of 1 KB per second are made | More than 100 KB/s |
| Traffic of receipts in the same time | More than 5 KB/s |
| Returning after 60 days, 100,000 rows, 1,000 of them different | More than 8 s. Joining takes 2.7 s without a network |
| Longest pause of a batch of an app meanwhile | More than 160 ms, as when joining in Y2 |
| Planned move of the home until the first new number | More than 1 s in the local network |
| Weekly check of a million rows | More than 1% of a processor over ten minutes |
| Own change to *Confirmed* with five steps in between, 20 ms each | More than 1 s |

Also without a limit: size of `frt_carried` and `frt_receipt` with 1,000 devices, and the wakeups of a device on battery in such a space. Real power use is not measured. Because of the 5 s sign of life of iroh, six partners cost more than one.

Then write `sync_y4_results.md` and correct the specs: [sync](../specs/frt_sync.md) (5.1, 5.2, 6.1, 6.5, 9, 11, order of work), and section 3.1 of the [plan for Y3](sync_y3_plan.md#31-what-other-plans-can-build-on).

## 14. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --store memory --runs 50000
cargo run --locked --release -p frt-sim -- --store fdb --runs 500
cargo run --locked --release -p frt-sim -- --test net --runs 500
cargo run --locked --release -p frt-sim -- --test net-hostile
cargo run --locked --release -p frt-sim -- --test mesh --devices 1000     # from C
```

- After building, run the test programs next to each other, each with its own folder. Measurements run alone.
- Tests never announce anything in the real network.
- Each phase leaves everything passing and is one commit.

## 15. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Six open connections cost too much energy on a laptop | I | On battery, two partners and longer pauses. Changes come later |
| Moving the home without the old one confuses people: "confirmed" and then not | F, and with real people | Rare, always with a warning. If it happens often, a second device could sign each number too |
| Replacing a copy is wrong in a rare case, and nobody notices | E, H | The sum of all rows must be the one of the snapshot. Otherwise nothing is taken over |
| The simulation is more friendly than real networks: everybody can reach everybody | Real use | Two devices behind routers cannot. In the simulation, a tenth of all pairs cannot connect |
| 1,000 devices need too much memory in the test | H | Small tables, and rows shared between copies until they differ |
| Work on `frt-sync` and `frt-store` at the same time as S5 or S3b | All phases | [One step at a time](implementation_order.md#4-shared-file-serialization-rules) |
