# Audit of `321f4fd` · sync y4 phase A: others bring changes to the home

Commit of 2027-01-01, range `321f4fd^..321f4fd`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High · 6 Medium · 3 Low

The core of phase A works: a change reaches the home through anybody who meets its author first and the home later, and changed, repeated or invented envelopes never change any data. I found no data loss, no crash and no way to stop a space. But the protection of the shares, which is point 6 of the plan, does not reach its goal. One author whose envelopes are refused holds up the carried changes of all others (F-001), and a member can use up the share of somebody else by repeating a real envelope (F-002). My tests show both. Carrying many small changes is also slow (F-004).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | One author whose envelopes are refused holds up the carried changes of all others | `crates/frt-sync/src/carry.rs:87` |
| F-002 | Medium | Repeating a real envelope uses up the share of its author | `crates/frt-sync/src/exchange.rs:970` |
| F-003 | Medium | A removal destroys the carried changes that come in the same message | `crates/frt-sync/src/exchange.rs:850-861` |
| F-004 | Medium | Many small changes take seconds, although their author would need one message | `crates/frt-sync/src/carry.rs:28` |
| F-005 | Medium | Others get unconfirmed changes although the home is connected | `crates/frt-sync/src/exchange.rs:1409` |
| F-006 | Medium | One person with five devices takes all the room of a carrier | `crates/frt-sync/src/carry.rs:63` |
| F-007 | Medium | Each message looks at all carried envelopes, and their number has no limit | `crates/frt-sync/src/exchange.rs:1441` |
| F-008 | Low | A partner that carries own changes switches off the wait for more entries | `crates/frt-store/src/sync.rs:1243-1251` |
| F-009 | Low | `Have.seen` lists all authors, and the results do not say so | `crates/frt-sync/src/exchange.rs:1441` |
| F-010 | Low | Three tests cannot notice what they are about | `crates/frt-sync/src/carry_tests.rs:143` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync-core` | `crates/frt-sync/src`: `carry.rs`, `carry_tests.rs` (new), `exchange.rs`, `exchange_tests.rs`, `limits.rs`, `message.rs`, `ordered.rs`, `decide.rs`, `tx.rs`, `tx_fdb.rs`, `tx_mem.rs`, `tx_tests.rs`, `members_tests.rs` and the smaller changes in this crate | R-01 to R-09, R-11, R-12 |
| `sub:store-net` | `crates/frt-store` and `crates/frt-net` | R-09, R-13 |
| `sub:sim` | `crates/frt-sim` | R-10 |
| `sub:docs` | `specs/frt_sync.md`, `plans/sync_y4_results.md` and the other plans | R-03, R-12 |

## 3. Requirement compliance matrix

Source: section 5 of `plans/sync_y4_plan.md` (phase A), section 5.1 of `specs/frt_sync.md`, and section A of `plans/sync_y4_results.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Point 1: envelopes of any active device are taken, and the signature of the author is checked | `sub:sync-core` | Met | — | `message.rs:694-733`, `exchange.rs:938-951` |
| R-02 | Point 2: a device keeps what follows the last number of the author | `sub:sync-core` | Met | — | `exchange.rs:1026-1048`. It opens the envelopes, unlike the plan. This is documented, and the reason holds |
| R-03 | Point 3: `Have.seen` also has the carried numbers, and only those above the log | `sub:sync-core` | Partial | F-009 | `exchange.rs:1441` sends all authors |
| R-04 | Point 4: the home takes envelopes from anybody, without a gap | `sub:sync-core` | Met | F-003 | `ordered.rs:594-607`, `exchange.rs:1069-1110` |
| R-05 | Point 5: an entry of the log deletes what was carried for it | `sub:sync-core` | Met | — | `ordered.rs:935-938`, `carry.rs:114-124` |
| R-06 | Point 6: 64 MB for each space and 16 MB for each author, and the quota counts for sender and author, so that nobody uses up the share of others | `sub:sync-core` | Broken | F-001, F-002, F-004, F-006, F-007 | the limits exist (`carry.rs:63-66`, `limits.rs:260`), but they do not protect others |
| R-07 | Point 7: after a change of the epoch, old envelopes are deleted and the author encrypts again | `sub:sync-core` | Met | F-003 | `ordered.rs:937`, `exchange.rs:954-962` |
| R-08 | Point 8: the rule about the author now holds for the `WireMessage` | `sub:sync-core` | Met | — | `exchange.rs:525-534` |
| R-09 | Exit check: Ana, Eva and Bob, one after the other | `sub:sync-core` | Met | — | `carry_tests.rs:86`, and with real stores `a_change_reaches_the_home_through_somebody_who_meets_both` |
| R-10 | Exit check: the same in 200,000 random runs | `sub:sim` | Partial | F-010 | open, and the results say so. Only the user starts these runs |
| R-11 | Exit check: changed, repeated or invented envelopes change nothing | `sub:sync-core` | Partial | F-002 | true for all data (`carry_tests.rs:153`), but repeating uses up the share of the author |
| R-12 | Spec 5.1: while the home is connected, only the home hears of new changes | `sub:sync-core` | Partial | F-005 | `exchange.rs:351-365` does this, `tell_all` does not (`exchange.rs:1409-1426`) |
| R-13 | Spec 6.3: a device with many open changes waits a moment before it takes entries | `sub:store-net` | Partial | F-008 | `crates/frt-store/src/sync.rs:1228-1262`. Not for a partner that carries own changes |

## 4. Canonical findings

### F-001 · High · One author whose envelopes are refused holds up the carried changes of all others

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:sync-core` / R-06
- **Location:** `crates/frt-sync/src/carry.rs:87`, `crates/frt-sync/src/exchange.rs:970-977`

**Issue.** `add_lacking` always begins with the author whose key comes first, and one author may fill the whole message (32 envelopes, 500 changes or 4 MB). If the receiver refuses them, the carrier never learns that and sends the same again each time. Eve can make new device keys until hers comes first.

**At the home:**
1. Eve gives the carrier Carl 40 envelopes with one change each. Ana gives him one.
2. Eve uses up her share at the home, with any envelopes.
3. Carl meets the home. His message has 32 envelopes of Eve and nothing of Ana.
4. `check_author` needs the share for all 32 at once, so the home drops them. It is the same after each new contact, as long as Eve goes on.

**Between two carriers:** Carl is full for Eve, and Dora has 500 tiny changes of her and one change of Ana. Each message from Dora to Carl has only those of Eve. Carl has no room, keeps nothing, and says nothing. So the change of Ana cannot go from Dora to Carl.

This needs no attacker if an author has more than about 12 MB of its own open changes. Its own next ones then fill each message to a full partner, and what it carries for others stays behind them.

No change is lost: the author keeps it until it is confirmed. But being brought by others is the whole purpose of this phase.

**Evidence.** My test at this commit: if the author whose key comes first has no share left at the home, the change of the other one has not arrived after 30 contacts, one second apart. Without the flood, it arrives with the second one. Between two carriers, it has not arrived after 30 contacts either, one minute apart, and with the first one if the carrier is not full. The code: one author fills the message (`carry.rs:87-108`), all or none of them count (`exchange.rs:970-977`), no room without an answer (`exchange.rs:1042-1045`), and nothing remembers what was sent without effect (`exchange.rs:848-867`).

**Fix.** Go round by author in `add_lacking`: one envelope of each, then the second. Begin after the author who was served last. In `on_changes`, take as many envelopes of an author as its share allows, instead of all or none. The own changes of a device must not take more than their turn either.

**Test.** Both cases above. My tests for them are short and can be taken over: 40 single envelopes of the device whose key comes first and one of another device, and a carrier that is full for one author.

**At HEAD.** Still present. `carry.rs` has not changed since.

### F-002 · Medium · Repeating a real envelope uses up the share of its author

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:sync-core` / R-06, R-11
- **Location:** `crates/frt-sync/src/exchange.rs:970`, `crates/frt-sync/src/limits.rs:260`

**Issue.** The share of the author is charged before it is clear whether the envelope can be used. If it follows a gap, it is charged and then dropped, and it is still new the next time.

1. Ana has two open changes in two envelopes. Eve says that she has the first one already, and gets the second one.
2. Eve sends the second one to the home, again and again. The home charges Ana each time, finds the gap, and keeps nothing.
3. Ana connects to the home herself. Her own `Changes` use the same share (`limits.rs:217-250`), so the home drops them.

Eve needs 32 envelopes a second, as much as her own share gives her. The comment of `check_author` says that it must be called only for new changes, "or others could use it up by repeating them". This is the case that it overlooks. The same happens with envelopes for which there is no room (`exchange.rs:1042`), that come behind a removal (`:1037`), or whose key the home does not have (`:1090`).

**Evidence.** My test: Eva sends a real envelope of Ana, which follows a gap, 64 times at once and then 64 times a second. Ana connects to the home each second, and after ten seconds her change is still not there. The code: `check_author` comes before the gap is known (`exchange.rs:970`), and both functions use the same buckets (`limits.rs:217-270`).

**Fix.** Charge the author only for what is then really kept, passed on or ordered. Until then, only the sender pays.

**Test.** Repeat an envelope 100 times with a gap, behind a removal, and without room. The next message of the author itself must still be taken.

**At HEAD.** Still present.

### F-003 · Medium · A removal destroys the carried changes that come in the same message

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:sync-core` / R-04, R-07
- **Location:** `crates/frt-sync/src/exchange.rs:850-861`

**Issue.**

1. Ana is an owner, but not the home. She carries a change of Bob, and Bob is gone.
2. Ana removes Dan. Then she meets the home.
3. Her message has her own changes first, with the removal, and then the one of Bob.
4. The home orders the removal. The epoch is 2 now, so it skips the envelope of Bob from epoch 1 without a word.
5. Ana gets the new entry and deletes what she carries from epoch 1.

Bob has to come back and encrypt his change again, although the home had it in its hands. If his device never comes back, the change is lost. Point 7 of the plan accepts this only for envelopes that arrive after the change of the epoch.

**Evidence.** My test does exactly this. Afterwards, the home does not have the row, Dan is removed, and Ana carries nothing anymore. The code: own envelopes first (`exchange.rs:850-861`), the other epoch ends the loop (`ordered.rs:630`), and everything carried is deleted (`ordered.rs:935-938`).

**Fix.** Let the home order all authors without a removal first. Sorting `authors` in `on_changes` is enough.

**Test.** An owner carries a change, removes somebody else, and meets the home once. The home must have the row.

**At HEAD.** Still present.

### F-004 · Medium · Many small changes take seconds, although their author would need one message

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:sync-core` / R-06
- **Location:** `crates/frt-sync/src/carry.rs:28`

**Issue.** An author who is online seals each change alone, and a carrier can never put envelopes together. A message has at most 32 of them, and the share is 32 a second for the sender and for the author. So 1,000 single changes that somebody has brought need about half a minute, while the author itself needs two messages.

The order by author makes it worse: whoever comes later waits until the first one is done. After a day offline with a busy app, the two must stay connected for minutes.

**Evidence.** My test: a carrier with 640 single changes of one author needs 20 seconds of simulated time until the home has them. The change of the other author has not arrived until then. The author itself delivers the same 640 changes at once.

**Fix.** Count changes and bytes instead of envelopes for what others bring, and allow more envelopes in one message. Checking a few hundred signatures is cheap next to one write to the database. Or let the author seal its open changes again in larger envelopes, and replace the small ones at the carrier.

**Test.** 640 single changes of one author and one of another. The home must have all of them after two seconds.

**At HEAD.** Still present.

### F-005 · Medium · Others get unconfirmed changes although the home is connected

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:sync-core` / R-12
- **Location:** `crates/frt-sync/src/exchange.rs:1409`

**Issue.** The specification and the results say that a device tells only the home of new changes while the home is connected. This is true only in the moment of the change. After each entry of the log, `tell_all` sends a `Have` to all partners, and it has the own open changes in it.

1. Ana, Eva and the home are connected. Change 1 of Ana is ordered while she already has saved change 2.
2. Ana gets the entry and tells everybody that she has change 2.
3. Eva asks for it, writes it to `frt_carried`, tells others, and deletes it again when it is in the log.

In a busy space this happens all the time, for each partner. It costs an additional write and several messages for each change, which is exactly what the rule should avoid.

**Evidence.** My test: with all three connected, Ana sends two messages with changes to Eva, and Eva keeps one of them in `frt_carried`. The code: `tell_who_cares` has the filter (`exchange.rs:351-365`), `tell_all` has none, and `have_with` puts the last own number into `seen`.

**Fix.** While the home is connected, `tell_all` gives all others only the numbers that are in the log. `connect` and `lost` still give everything.

**Test.** All three connected, and a second change while the entry of the first one is on its way. Eva must get no `Changes` from Ana.

**At HEAD.** Still present.

### F-006 · Medium · One person with five devices takes all the room of a carrier

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:sync-core` / R-06
- **Location:** `crates/frt-sync/src/carry.rs:63`

**Issue.** The limit of 16 MB counts for a device, not for a person. Each member, also a reader, can add devices of their own (`governance.rs:597-611`). With five of them, Eve fills the 64 MB of each carrier while the home is away. Until the carrier meets the home, it keeps nothing of anybody else. This takes seconds, because each device has a share of its own.

**Evidence.** My test: five devices of one person fill the carrier with 66 MB. Then a small change of somebody else is not kept.

**Fix.** Count the bytes for each person. Or always keep a small part free for authors of whom nothing is kept yet, for example 1 MB each.

**Test.** Five devices of one person fill a carrier. A small change of somebody else must still be kept.

**At HEAD.** Still present.

### F-007 · Medium · Each message looks at all carried envelopes, and their number has no limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:sync-core` / R-06
- **Location:** `crates/frt-sync/src/exchange.rs:1441`

**Issue.** Only bytes are limited. An envelope with one small change has about 310 bytes, so 16 MB of one author are about 40,000 rows, and 64 MB are about 200,000. All of them are read for each `Have` that comes or goes (`exchange.rs:847`, `:1441`), for each `Changes` (`:935`), and for each part of the log that is taken (`ordered.rs:935`), on the thread that writes. A change of the epoch deletes all of them in one transaction, and finds each one alone (`tx_fdb.rs:1184`). So removing an attacker causes the longest pause.

With the quotas, an author needs about 20 minutes for 40,000 envelopes. An honest one gets there as well, because its changes are carried one by one.

**Evidence.** Measured with fdb at this commit, in an optimized build on a busy computer: one look takes 2.6 ms with 1,000 envelopes, 26 ms with 10,000 and 167 ms with 40,000. Each message needs two or three looks.

**Fix.** Limit the number of envelopes for each author, for example to 1,000. Keep the last numbers and sums in memory or in one row. Delete outdated ones in parts.

**Test.** 20,000 envelopes of one author in `frt_carried`. One `Have` may take 5 ms, and the change of the epoch must not hold the writer for longer than 160 ms.

**At HEAD.** Still present.

### F-008 · Low · A partner that carries own changes switches off the wait for more entries

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:store-net` / R-13
- **Location:** `crates/frt-store/src/sync.rs:1243-1251`

**Issue.** A device with many own open changes waits up to one second before it takes entries, because it has to undo and repeat its own changes each time. It does not wait if the entries confirm own changes, and it sees this from `have.seen`. Since this commit, `seen` also has the changes that the partner only carries. So each single entry from such a partner makes the device repeat everything at once.

`many_own_changes_wait_for_more_entries` cannot notice it, because it now loses all `Changes` of that device.

**Evidence.** `hold` returns `false` if `seen[me]` is above `confirmed_through` (`sync.rs:1243-1251`), and `last_numbers` puts the carried numbers into `seen` (`carry.rs:32-44`).

**Fix.** Skip the wait only if the partner is the home, or if its log is longer and it carries nothing of this device.

**Test.** The same test without losing messages: a carrier has all own changes, and a single entry of somebody else arrives. It must still wait.

**At HEAD.** Still present.

### F-009 · Low · `Have.seen` lists all authors, and the results do not say so

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-03
- **Location:** `crates/frt-sync/src/exchange.rs:1441`

**Issue.** Point 3 of the plan says that it "lists only those above the log". The code lists everybody who has ever written, 40 bytes each. With 1,000 devices, each `Have` is 40 KB longer, and each batch of the home sends one to everybody. The table "Different from the plan" does not have this.

**Evidence.** `known` begins with `tx.seen()` and adds the carried numbers (`exchange.rs:1441`, `carry.rs:32-44`).

**Fix.** Leave out the numbers that the log already gives, as the plan says. Or add a line to the results and do it in phase C.

**At HEAD.** Still present, also in phase B, which adds one number for each person.

### F-010 · Low · Three tests cannot notice what they are about

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:sim` / R-10
- **Location:** `crates/frt-sync/src/carry_tests.rs:143`, `crates/frt-sync/src/carry_tests.rs:285`

**Issue.**

- `others_help_as_soon_as_the_home_is_gone` checks that all messages go to the home. This is also true if there is no message at all.
- The limit of 64 MB for a space has no test. `nobody_can_fill_the_disk_of_others` only compares two constants.
- In the `world` runs, the clock of the sessions stands still (`set_now_ms` is only called in `net_memory.rs:226`). So they never test a question that is asked again after a second, or a share that fills up again.

**Evidence.** `carry_tests.rs:143` and `:285`. No case in `hostile.rs` or `net_hostile.rs` has a hostile carrier or a hostile author of carried changes, either.

**Fix.** Also check that there is a message to the home, add the test of F-006, and let the time pass in `world`.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:sync-core`: F-001 (One author whose envelopes are refused holds up the carried changes of all others)

**Tier 2: optional and polish (Medium, Low)**

- `sub:sync-core`: F-002 (Repeating a real envelope uses up the share of its author), F-003 (A removal destroys the carried changes that come in the same message), F-005 (Others get unconfirmed changes although the home is connected)
- `dom:concurrency-perf`: F-004 (Many small changes take seconds, although their author would need one message), F-007 (Each message looks at all carried envelopes, and their number has no limit)
- `dom:security`: F-006 (One person with five devices takes all the room of a carrier)
- `sub:store-net`: F-008 (A partner that carries own changes switches off the wait for more entries)
- `sub:docs`: F-009 (`Have.seen` lists all authors, and the results do not say so)
- `dom:testing`: F-010 (Three tests cannot notice what they are about)

## 6. High-leverage tests to add

1. **A refused author first (F-001):** both cases, over 30 rounds of one second.
2. **Repeating without effect (F-002):** 100 times with a gap, behind a removal, and without room. Then the author itself connects.
3. **A removal and a carried change in one message (F-003),** in both orders of their keys.
4. **A hostile carrier in the random runs:** it drops, repeats and reorders what it carries, and lies about `seen`. In the end, everybody who has met somebody honest must have everything.
5. **Five devices of one person (F-006)** and **20,000 envelopes (F-007)**, with a limit for the time.

## 7. Validation results and unverified areas

The sync core was read by a reviewer of its own, and everything by the orchestrator. Each finding was then traced in the code again, and the ones with a test were run in a copy of this commit outside of the repository.

| Check | Result |
| --- | --- |
| `cargo test -p frt-sync --lib` at this commit | 190 pass |
| The fixes and tests of the store, the network and the broker | tested with the code of `9de6646`, see its report |
| `net-hostile` and short random runs | tested with the code of `9de6646`, see its report |
| My tests for F-001 to F-007 | each shows what the finding says |

These parts were checked as well, and no mistake was found:

- Envelopes that overlap, a count or number of 0, and numbers near `u64::MAX`.
- Messages with several authors are always well-formed, also if the epoch changes in the middle.
- Two carriers cannot ask each other forever. The same question comes once a second at most.
- `Session::lost` after an error, for a stopped space, and if it is tried again.
- Leaving a space also deletes what was carried in it.

**Not verified:**

- The 200,000 random runs in memory and the 10,000 with fdb. Only the user starts them.
- The size of F-005 in real spaces. My test shows that it happens, not how much it costs.
- How many devices carry the same change at the same time. The results leave this open for phase C.
