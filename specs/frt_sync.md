# FRT: synchronization, V1

**Status:** draft for discussion, 2026-12-23. Steps Y1 to Y3 are built and verified, except for the [long random runs](../plans/sync_y3_results.md#h--prove-that-it-holds) of Y3 ([results](../plans/sync_y3_results.md)). Later steps are not yet implemented. What is marked with **(Y4)** is [decided](../plans/sync_y4_plan.md#4-decisions) since 2026-12-29, but not built.
**Belongs to:** the [runtime design](frt_design_v1.md), section 11.
**Based on:** measurements with fdb at commit `0f5f564` ([appendix A](#appendix-a-measurements-and-tests)). The facts that ordered changes rely on were checked again at `7017bb2` ([plan](../plans/sync_two_stores_plan.md#2-what-was-checked-beforehand)). Step Y1 is built and measured with fdb `8366dba` ([results](../plans/sync_two_stores_results.md)). Step Y2 is built and measured with fdb `c29dba3b` and verified at `40fd52cf` ([plan](../plans/sync_y2_plan.md), [results](../plans/sync_y2_results.md)).
**Waiting on you:** nothing. Your decisions are in [section 14](#14-decided).

## 1. Summary

Everything here works between the devices of a team alone. No step needs a server. [Servers](frt_server.md) are optional helpers that speak the same protocol.

- **Two devices compare what they have and send each other what is missing.** This single exchange covers new changes, lost connections, long absences and forwarding for others ([section 5](#5-the-exchange)).
- **Every change is signed by its author's device and encrypted for the space.** Any device can therefore carry messages of others without being trusted ([section 4](#4-keys)).
- **Ordered changes** are tested: undoing up to 1,000 own changes, applying new ones and repeating the own ones happens in one transaction, and the app sees **only what is really new** ([section 6](#6-ordered-changes)).
- **Merged data** is tested: devices that got 2,100 messages in four different orders had the same content ([section 7](#7-merging)).

## 2. Who does what

| | Store | Sync service |
| --- | --- | --- |
| Holds | Database, keys of its spaces | Network, its own connection key, addresses |
| Does | Decides, signs, encrypts, applies, remembers what is confirmed | Finds devices, connects, transports, repeats, saves energy |
| Sees | Contents | Sizes, times, addresses. **No contents** |
| If taken over | One database is lost | Messages can be delayed or dropped, but neither read nor forged |

The sync service has no list of what is missing. It asks the store. If it crashes, nothing is lost.

## 3. People and devices

- **A person** has a key pair. It signs only two things: which devices belong to the person, and decisions about members and devices.
- **A device** has a key pair, signed by its person. It signs changes.
- **The sync service** has a separate connection key, signed by the device. It faces the network, so it must not be able to sign changes.

| Event | What happens |
| --- | --- |
| **Add a device** | The new one shows a code, the old one reads it. Both show the same six digits, and the user agrees on the old one ([below](#31-a-second-device)). Then the new one has the person key as well |
| **Lose a device** | Any other device of the person removes it. All spaces get a new key ([section 4](#4-keys)) |
| **A device is stolen and can be used** | It has the key of the person, and that key cannot be changed. So an owner removes the **person** with all devices, and invites them again with a new key ([section 12](#12-what-a-hostile-member-can-do)) |
| **Lose all devices** | An owner removes the old ones and invites the person again. Private spaces come back only from an encrypted backup, on a server or a USB disk, with the recovery code that the person has written down. Without the code, they are lost. Nobody else has a key |
| **Restore a backup** | The device gets a **new identity**. Otherwise it could give a number to a second, different change. If this happens unnoticed, for example because a disk lost its last commits, the [exchange](#51-one-rule-for-everything) detects it |

**Invitation.** An owner creates a link or code with the space, their address, the [server](frt_server.md#41-how-devices-use-it) of the space if it has one, and a secret that works once. When Eva uses it, the owner's device adds her to `members`. She sees name, members and size of the space before she joins.

### 3.1 A second device

Built with [phase G of U2](../plans/ui_u2_results.md#g--status-invitations-names-pairing).

```text
old                                                 new
     Hello: its person, its number               ->
     <-  Reveal: its number, a key to encrypt for
         both show six digits, and the user compares them on the old device
     Gift: the key of the person, encrypted      ->
     <-  Taken
     Space: an invitation to each space, sealed  ->
     End                                         ->
```

- **The code of the new device is no secret.** It has the addresses, the connection key, and a promise: the hash of the number and the key that it reveals later. So neither side can choose its number after it has seen the other one.
- **The digits are made from both numbers, both connection keys, the person, and the key for encrypting.** Somebody in between who exchanges keys gets other digits, except once in a million. A code is good for one attempt and for 15 minutes, because each attempt would be another chance.
- **Only the user of the old device agrees.** Before that, nothing secret leaves it. The new device takes only the key of the person in its digits.
- **The sync services only carry the messages.** They can read nothing behind the digits.
- **The new device gets an invitation without a role to each space.** It works only for the same person, and then the device joins as usual. If an app is missing, its invitations wait for it. If one of the devices later has more spaces, pairing again brings them.
- **A computer with spaces of another person is refused,** because its devices are members there.
- **A new device does not ask its own user.** Whoever exchanges its code could make it one of theirs. It is still empty then, and the digits on the two devices of the user are never the same.

### 3.2 Names

**Names (Y4).** People choose their own name. It travels as a card that is signed with the key of the person, and the card with the highest number counts. A name is only a claim, so each user can give another person a different one, which only this user sees and which counts more. An owner names the space, with an entry in the log.

- **The broker signs the card,** because it has the key of the person. It gives the card to each store, and a store cannot make one. The number is the Unix time, or one more than the last number if that is higher.
- **The card travels like a contact:** any member passes it on, with up to 64 in a message. Somebody who joins sends it with the request, so the others know the name from the first moment.
- **At most 64 characters,** without control characters, line ends, invisible characters, and characters that change the direction of writing. A device refuses a message with any other name.
- **Two people can have the same name.** Then the UI service also shows a part of the key. If two spaces on a computer have the same name, it also shows a part of their number.

## 4. Keys

Contents are encrypted with a key that all devices of a space know. It has a number, the **epoch**. Whenever a member or device is removed, the device that decides creates a new key and gives it to the home. Each remaining device gets it encrypted for that device only (HPKE), from anybody who has it.

```text
Envelope {
  space: hidden name    epoch    from: device    number, count
  body:  encrypted changes          // XChaCha20-Poly1305
  signature of the device over everything above
}
```

- **One signature covers a whole envelope,** which can contain up to 500 changes. With pure-Rust `ed25519-dalek` strict verification (`verify_strict`), checking a signature takes 0.081 ms (and signing 0.055 ms); with 500 changes per envelope, catching up on 10,000 entries is still four times as fast (9,954 vs 2,212–2,541 entries/s) as with 1 change per envelope, and needs about a quarter of the bytes ([Y2 results](../plans/sync_y2_results.md#3-catch-up-after-10000-entries-batched-500envelope-vs-unbatched-1envelope)).
- **The number counts per device and space.** Otherwise Bob could not tell a lost message from one for a space that he does not know. **Merged changes have a count of their own (Y5),** also in `seen`. They go directly to everybody, and ordered ones go to the home. With one count, a merged change would look like a gap to everybody until the home is there again.
- **The hidden name** (`space_tag = BLAKE3_derive("frt v1 space tag", epoch_key || space)`) changes with the epoch. Servers cannot connect it with a project name. For a [mailbox](frt_server.md#41-how-devices-use-it), one more name is computed from it, the server and its first key. So a server that was removed and is entered again does not find the old names.

| | Shared key per epoch | Messaging Layer Security ([RFC 9420](https://www.rfc-editor.org/rfc/rfc9420.html), library OpenMLS) |
| --- | --- | --- |
| A removed member cannot read new data | Yes | Yes |
| A stolen key does not reveal old messages | No | Yes |
| Cost of a change of members | One small message per device | Less in large groups |
| Needs an order of changes of members | Yes, exists | Yes |
| Complexity | Small | Considerable, with state that must not get lost |

**Recommendation: the shared key.** The advantage of MLS is protecting old messages. Here, every device holds the old data anyway, in its database. It also works for hundreds of people: measured in Y3, giving a new epoch key to 1,000 devices (RFC 9180 HPKE, one signed message per device) takes **235 ms** and **262 KB** in total (262 bytes per device). **The protocol should be reviewed by a specialist** before anybody relies on it. That applies to every encryption one puts together oneself.

## 5. The exchange

### 5.1 One rule for everything

When two devices connect, each says what it has. Each then sends what the other lacks:

```text
Have  { space, epoch,
        said: time,                         // by the clock of the sender, only to compare its own messages
        log:  (term, number, hash),         // ordered changes: complete up to here
        rows: hash,                         // of all confirmed rows, see section 11
        checkpoint,                         // what the home has signed for this log
        seen: [device -> number],           // all other messages: complete up to here, per author
        contacts: [device -> number],       // where each device can be reached, as far as known
        cards: [person -> number] }         // what each person wants to be called, as far as known
Send  { envelopes, log entries }
Need  { space, object name, range }         // Y5. The name is keyed, see section 10
```

`Have` is sent at the start and after each batch that was **saved**. It is therefore also the receipt for the partner that gets it. All others learn it from [signed receipts](#52-who-connects-to-whom). If a connection breaks, the next `Have` shows exactly what is missing. Nothing is sent twice for long, and duplicates have no effect, because the numbers are stored in the same transaction as the change.

**Nothing is sent before it is safely on disk.** Otherwise a power failure could take back a change that others already have, and its number would be given out again.

**Old copies are detected — safely against hostile members.** `hash` is a running hash: each log entry includes that of the entry before it, so two devices with the same hash have the same history. Every `Have` carries the home's signed `HomeCheckpoint` for `log_number`, and `Entries` carries home-signed `OrderBatch`es. `HistoriesDiffer` and `NumberUsedTwice` trigger **only** from a valid home-signed `HomeCheckpoint` or `OrderBatch` that contradicts our own log or outbox; a hostile non-home device can never stop the space on honest devices or freeze the home with a spoofed `log_number`. Both are signed together with the ID of the space, which is not sent. So what a home has signed for one space proves nothing in another one that it orders with the same key. When a valid home-signed proof does contradict our history, synchronization of this space stops with an error and nothing is overwritten. If the home learns from a home-verified checkpoint that somebody has more entries of its term than itself, it first fetches these before it gives out new numbers.

- **The home stores who has shown more,** so it still waits after a restart. The newest message of a partner counts, by `said`. An older one that arrives later changes nothing. If a partner has returned to an older copy too, its next message takes back what it has shown. What the home finds in a [mailbox](frt_server.md#41-how-devices-use-it) counts in the same way, but nobody takes that back.
- **It waits for at most 7 days,** counted from the first message that showed it. Then it goes on without these entries. If somebody brings them later, the histories differ, and the space stops as described above.
- **A device that stops because the histories differ shows the home why,** with the entries that the home has signed there, once for each connection. Otherwise a home with the shorter log would only see that others have more, and wait for entries that do not fit.

In a model with 10,000 random runs in which the home went back to an older copy, 9,521 ended with different histories without these checks, and nobody noticed. With them, none did ([appendix A](#appendix-a-measurements-and-tests)).

**Any member's device can pass on messages of others.** If Eva meets Ana first and Bob later, she brings Ana's changes along. She cannot change them, because they are signed. Contacts are passed on in the same way, with up to 32 in a message.

**Changes of others are kept until they are in the log,** in `frt_carried`, so that they reach the home even if their author leaves right away.

- **Without a gap:** a device keeps only what continues the log and what it already has of this author. So one number per author in `Have.seen` says everything.
- **Only what the home can take:** the device checks the signature of the author and opens the envelope, which it keeps as it came. So nobody can use others to send garbage to the home.
- **Limits:** 64 MB per space and 16 MB per author. Beyond them, a change goes straight to the home if that is connected, and is not kept. New changes count for the rate limit of their author too, whoever brings them.
- **After a change of the epoch,** kept changes with the old key are deleted, and their author encrypts them again.
- **A removal waits for its author.** The home needs its key, which only the author gives to it. So others carry neither the removal nor what its author did after it.
- **While the home is connected,** a device tells only the home of new changes. Once the home is gone, it tells all others.

**A removal in the log names the tag of its new key.** A device takes a key only if it has this tag, so it does not matter who sends it. The one who decides keeps the key in the transaction of the removal, and gives it to the home together with the removal. The home orders the removal only when it has the key. From then on, whoever sees in a `Have` that a partner lacks the key of the next epoch sends it, also after weeks. If two people remove somebody at the same time, there are two epochs, one after the other.

**A device asks only if it has nothing to send.** Whatever it sends makes the other one speak again. Two devices that ask and answer at the same time could go on forever. For changes that others carry, it also asks while it sends, because both can lack something. But it does not repeat the same question to the same partner within a second.

### 5.2 Who connects to whom

| Data | Way |
| --- | --- |
| Ordered changes | Author to the home. From there to everybody |
| Merged changes | Author to every device that is reachable. The others get them later from anyone |
| Large objects | From whoever has them |
| Fleeting messages, such as "Ana is typing" | Directly, never stored, at most 20 per second |

**Large spaces.** A space can have hundreds of members. The design aims at 500 people with 1,000 devices. Nobody can then be connected to everybody, least of all the home, if it is a laptop:

- **Each device has six partners per space, and at most eight (Y4),** chosen at random among those online, plus one on the same network if there is one. The home takes up to 32. Spaces with up to 9 devices connect everybody. New messages go to all partners that lack them.
- **Why six:** in a simulation with 1,000 devices, of which a third was online, everybody was reached in at most five steps, in all of 300 spaces. If a third of the online devices disappeared at once, that still held for 266 of 300, but with four partners only for 79. Without the upper limit, single devices had three times the work of the others ([numbers](../plans/sync_y4_plan.md#2-what-was-checked-beforehand)).
- **Passing on needs no new kind of message,** and `Have` prevents sending anything twice for long.
- **`seen` contains only what has changed** since the last `Have`. The complete list for 1,000 devices would be about 12 KB.
- **Each receipt is signed by its device (Y4).** It says up to which entry of the log this device has saved everything. Others pass it on, but cannot invent one. Otherwise, a single stolen device could make others delete their log too early, or show "Bob has it". In spaces with up to 32 devices, receipts go out with each `Have`. In larger ones, new ones are sent once a minute, and every five minutes on battery. By calculation, that is 2.7 KB/s for 333 devices online, instead of 1.3 MB/s with every batch.
- **The home should be a device that is usually on.** Without it, everybody continues to work, but nothing is *Confirmed*. With a laptop as home, that affects hundreds of people. A desktop computer of a member is enough, a server is not required.
- **Load:** if 500 people make one change per minute each, that is about 8 per second. A device can catch up about 12,000 entries per second in my test, without checking signatures.

None of this is tested with real connections and more than a few copies. The simulation had no times and no losses.

**A server is not one of the partners.** If the space has [one for the mailbox](frt_server.md#41-how-devices-use-it), a device puts everything there first, and then tells its partners as usual. What comes from there is checked like something that is passed on for others.

### 5.3 Finding and connecting

| Option | For | Against |
| --- | --- | --- |
| **[iroh](https://docs.rs/iroh/latest/iroh/)** 1.7 (MIT or Apache-2.0) | Connects to a public key instead of an address. Encrypted (QUIC), changes from relay to direct by itself. Stable since June 2026. Its relay server can be run by oneself | Its usual setting uses servers of the company behind it |
| QUIC with our own discovery (`quinn`) | Full control | Getting through routers is hard |
| Only the local network | Simple, no foreign code | Not enough for a team in different places |

**Decided: iroh, without its public servers.** Its usual setting (`presets::N0`) contacts them for addresses and relays. The runtime would then depend on a server without the user knowing. So it starts from `presets::Minimal` with `RelayMode::Disabled`, and knows only these ways:

1. **Local network,** with announcements there: a small signed packet of our own in every local network. The package for iroh finds nobody [without a default route](../plans/sync_y3_results.md#e-step-1--announcements-in-the-local-network).
2. **Known addresses** of the members' devices, which are exchanged within the space.
3. **Relays that the team has chosen,** if any: a [server](frt_server.md#4-server-for-the-mailbox), or a member's device that is reachable from outside.

If two devices are both behind routers in different places, neither 1 nor 2 works. Changes then wait until they meet, or until a third device carries them. This is a limit of the internet, not of the protocol. A relay solves it. Teams work both in one network and in different places, so the relay follows [right after the direct connections](frt_server.md#10-order-of-work).

### 5.4 Energy

- Own changes are collected for about 50 ms and sent together. While an app of this database is visible, they are sent at once, but on average not more often than that: after 20 in a row, the others wait again.
- Without connections, attempts become rarer: after 1, 2, 4 seconds and so on, up to every 15 minutes. A change of network starts again at the beginning.
- One connection per device, for all spaces and databases.
- **On battery and without a visible app,** a connection ends after 30 seconds without use, and the devices connect again every 5 minutes. They also announce themselves in the local network only that often, instead of every 30 seconds, but still answer whoever asks. A change made in between waits until then. As soon as the user sees an app with a shared space, everything is connected again. A copy that is being joined, and somebody who waits for an answer, count as use. The connection to a [server](frt_server.md#41-how-devices-use-it) has times of its own.

## 6. Ordered changes

The idea is in the [runtime design](frt_design_v1.md#115-ordered-changes). Here are the details.

### 6.1 Tables

```sql
frt_space   (space, home, term, space_name, server, epoch, epoch_tag, schema_version, next_number, log_number, log_hash, checkpoint_sig, row_lthash, stopped, lost, arrived)
frt_outbox  (space, number, payload, effect, state)                 -- own unconfirmed data & governance changes
frt_log     (space, number, term, epoch, device, device_number, payload, applied, hash, order_sig)
frt_seen    (space, device, number)                                 -- newest message applied, per author
frt_members (space, person_key, role)                               -- active members & roles
frt_devices (space, device_key, person_key, x25519_key, cert, active) -- certified devices. The person and the device have both signed `cert`
frt_epochs  (space, epoch, key, space_tag)                          -- retained epoch keys (decryption of older entries)
frt_invites (space, secret_hash, role, expires, used_by)            -- one-time invitations, usually for 7 days
frt_new_keys (space, space_tag, key)                                -- keys of own removals that the home has not confirmed
frt_removals (space, device, notice)                                -- what a removed device is told
frt_removed_keys (space, device, connection)                        -- who comes for a notice, once the contact is deleted
frt_refused (space, number, reason)                                 -- own changes that finally did not apply
frt_contacts (space, device, contact)                               -- where each device can be reached
frt_receipt (space, device, log_number, round, sig)                 -- newest signed receipt of each device (Y4)
frt_carried (space, author, number, last, bytes, envelope)          -- changes of others that are not in the log yet
frt_terms   (space, term, home, after_number, record)               -- which home gave out which numbers (Y4)
frt_not_applied (space, device, number)                             -- did not apply, until the author has confirmed the entry (Y4)
frt_cards   (space, person, card)                                   -- names that people have chosen
frt_mail    (space, server, left_number, left_secs, waits_until, memory) -- the mailbox, and what the sync service has to remember about it
```

### 6.2 The home

```text
on envelope from device d:
    if the number does not follow the last one of d: ignore, ask with Have
    give the changes the next numbers, in one transaction with frt_seen
    sign { space, term, first number, hash of the envelopes }
    send to all
```

**A place in the log is not a copy.** The home gives its own changes their place at once, also when nobody else is there. So it remembers in `arrived` up to which number another device has said with its `Have` that it has them. The user sees all later ones as "only here", as on every other device before the home has confirmed them. While it does not know that, its `Have` asks for it, and whoever has everything answers, also if nothing is missing on either side. For a store that sleeps, its service answers with its last `Have`. If the store of the home crashes before it has saved that, it hears it again with the next contact or the next change. Until then it says too little, never too much.

The home does not check whether a change makes sense. It could not agree with devices that see it differently, and a [server](frt_server.md) as home cannot even read it.

### 6.3 Every device

```text
on new log entries E, in one transaction:
    for own changes in the outbox, newest first:  put the old rows back
    for each entry in E, in order:
        check signature, role of the author, space of all rows, schema version
        apply it, or note "no longer applies"          // the same result on every device
        if own change: take it out of the outbox, state = applied or conflict
        add to the hash of the space
    for the remaining own changes, oldest first:
        apply again, with `expect`
        if that fails: state = blocked. It stays in the outbox
    write the difference between the rows before and after, with one apply_zset_rows
```

**Tested with fdb.** 1,000 own changes to 1,000 rows were undone and repeated around one foreign change. The view reported **one** change with two rows, the old and new version of the foreign row. So nothing flickers.

| Own unconfirmed changes | New entries | Median | 95 % are faster than |
| --- | --- | --- | --- |
| 0 | 1 | 1.4 ms | 2.4 ms |
| 10 | 1 | 1.5 ms | 2.4 ms |
| 100 | 1 | 2.3 ms | 3.2 ms |
| 1,000 | 1 | 20 ms | 21 ms |
| 1,000, all on one row | 1 | 4.6 ms | 5.7 ms |
| 0 | 1,000 | 82 ms | |
| 100 | 1,000 | 90 ms | |
| 1,000 | 1,000 | 166 ms | |

These are the Y1 times of the [real code](../plans/sync_two_stores_results.md#g--measurements-and-decision), from the bytes of a message to the bytes of the answer, with a live view and with every commit safely on disk (about 1.3 ms per commit on that NVMe). With full Y2 cryptography (`verify_strict`, XChaCha20-Poly1305, `LtHash16`, and signed `WireMessage` / `OrderBatch`), measured on real local disk with a 3.35 ms `fsync` baseline, receiving 1 entry with 100 own changes takes **8.0 ms** median (8.3 ms on 10M tasks) and 10,000-entry catch-up in 500-change envelopes runs at **6,373 entries/s** ([Y2 results](../plans/sync_y2_results.md#g--measurements-on-real-local-disk)). **All steps happen in memory, and only the difference is written.** Writing every step to fdb took about ten times as long. It also means that only our code decides whether a change applies, and never fdb. The store applies entries without the rights of any app, since these differ between devices. A disk or database that is full, or a view that makes the commit fail, is a problem of this device and is never recorded as "no longer applies". Live queries of apps cannot cause this anymore: fdb gives up a [view in memory](frt_store.md#8-limits-per-app) that fails, and the commit goes on.

Three rules follow:

- **Catching up in portions.** After a long absence, each transaction takes as many entries as there are own changes, but at least 100. Undoing and repeating then takes little more than half of the time, and changes of the user are not blocked for long. A transaction also ends after 32 MB of rows, so that long rows do not fill the memory. Signatures are checked in portions too: if a portion consists of 100 batches or more, checking and saving are separate steps, and an app can write between them. If at least 2,000 rows are different in the end, live views get [more time](frt_store.md) for it.
- **Wait a moment when working offline for long.** With 1,000 own changes, a single foreign entry costs 20 ms. With more than 100 own changes, the store therefore waits up to a second for more entries before it asks for them. It does not wait if the entries confirm own changes, or if there are already as many as own ones.
- **Only the log decides.** A change that fails on its author's device is *blocked*, not lost: it keeps its number, is sent like any other, and gets its final result at its place in the order.

**Correction.** An earlier version took such changes out of the outbox. That leaves a gap in the numbers if the home has not received them yet, and the home then waits for the missing number forever. In a model with 10,000 random runs, 9,143 got stuck that way. With the rule above, none did. In 672 runs, a change that was already marked as a conflict even applied in the end, because somebody had restored the old value.

### 6.4 Which changes conflict

A change applies if all columns in `expect` have the expected value, the row exists, and no unique value is taken twice. So two people can change title and date of the same task at the same time. Commands note only [the columns they read](frt_app.md#51-how-it-runs).

**The size of a change is limited,** and all devices use the same limits: 10,000 steps, 4 MB for the change itself, and **32 MB for the rows it touches**, counted before and after each step. The last limit is necessary because a short change can touch many long rows. In a test, 28 KB changed 200 MB of rows, and the device needed about 1.5 GB of memory for that. With more rows, every device of the space would have run out of memory, again after each restart. A change above the limit does not apply. A single row can always be changed, however long it is.

A blocked change is shown at once, as "will probably not apply", because the home may be offline for days. The user can already react with a new change. The result is final when the log contains the first one.

**Withdrawing (Y4).** Otherwise both could apply in the end, if the old value returns before the home has decided. So the user can withdraw a blocked change that has not been sent to anybody yet. It keeps its number, but its content becomes empty, in one transaction with the replacement. A change that was sent cannot be withdrawn, because a second content with the same number would look like a [returned device](#51-one-rule-for-everything). The user then sees that both may apply.

The user sees a conflict with both values, in the app or, if it is closed, in the list of the UI service.

### 6.5 Changing the home

This comes with Y4. Until then, the home of a space stays where it is.

**Only an owner can name a new home,** with a signed record of its own and not with an entry in the log, because a home that is gone cannot order an entry any more:

```text
NewHome { space, term, home, after: (number, hash)?, owner }        // signed by the owner
```

Everybody passes it on and follows the highest term they have seen. Each entry is checked with the key of the home of its term. If two owners name different homes at the same time, the one with the higher key wins, by a fixed rule. The other owner sees that.

| | Planned | Without the old home |
| --- | --- | --- |
| When | The old home can still be asked | It is broken, lost or unreachable |
| How | It stops giving out numbers and signs its last one, which becomes `after`. The new home begins when it has this entry | `after` is empty. The new home collects for 60 s from everybody it can reach, and begins after the longest log that the old home has signed |
| Loses | Nothing | Changes that others have seen as *Confirmed* can be open again. The owner sees how many that may be, and has to agree first |

**Whoever has more entries of the old term than the new home does not undo them.** That would need the old rows of every confirmed change, forever, and make the log about twice as large. Instead, the device:

1. gives the envelopes of these entries to the new home. They still have the signatures of their authors, so they get a new place in the order,
2. compares its copy with that of the new home and replaces what is different, as after a [long absence](#9-joining-leaving-long-absence),
3. puts its own changes among them back into the outbox. Apps and the user are told that these are open again.

An old home that comes back does the same, and orders nothing any more.

**Never automatically.** If the home and the others only cannot reach each other, both parts would continue, and the space would be split. The user sees after 60 s that the home cannot be reached. After 7 days, the owner gets a suggestion: the device that was online most in the last 14 days, and preferably not on battery.

## 7. Merging

For data without conflicts. Rows are only added, or belong to one device, and a view calculates what is visible. I tested all three kinds below in fdb, as synchronous views. With all of them together, applying one message took about 0.1 ms.

### 7.1 Counters, sets, fields

```sql
-- counter: each device has one row and changes only that one
SELECT task, SUM(amount) AS n FROM votes GROUP BY task

-- set: a removal names the additions that it removes
SELECT DISTINCT a.task, a.label FROM label_add a
 WHERE NOT EXISTS (SELECT 1 FROM label_del d WHERE d.device = a.device AND d.num = a.num)

-- field: the latest value wins
SELECT task, value FROM (
  SELECT task, value,
         ROW_NUMBER() OVER (PARTITION BY task ORDER BY clock DESC, device DESC) AS n
  FROM title_set) x WHERE n = 1
```

**The order of a list** is a field too. Each row has a sort value, and moving an item writes one that lies between its new neighbours, so other rows do not change. If two people move different items, both moves count. If they move the same one, the later move wins. Equal values are ordered by the key. This is not tested yet.

The app does not see these tables. The schema says `labels sync merge set`, and the store creates tables and view. Apps read the view, and the store turns their changes into the right rows.

### 7.2 Time and cleaning up

- **The clock** is a hybrid of time and counter: at least the own time, and always higher than everything seen so far. If a device is a few minutes ahead, it wins for that long. A value more than five minutes in the future is kept, but counts only when its time has come. Then it counts with its clock like any other, on every device, so it can replace a value that was written meanwhile. The copies stay equal, which matters more here than the order that people remember. A device that sees from the messages of its partners that its clock is more than five minutes ahead tells its user.
- **Cleaning up:** when all devices have received a value and a newer one, the older row can go. For that, receipts also have to cover merged data, which comes with Y5.

### 7.3 Text

Several people in one text need a special data structure. The candidates in Rust are [Loro](https://docs.rs/loro/latest/loro/) 1.21, [Yrs](https://docs.rs/yrs/latest/yrs/) 0.28 and [Automerge](https://docs.rs/automerge/latest/automerge/) 0.13, all with the MIT licence. They differ in size, speed and functions such as rich text. I have compared none of them myself, and the published numbers contradict each other.

They fit into the design in the same way: each change is a row with `VARBYTES`, the app holds the open text in memory, and a combined snapshot replaces old rows. So the choice can wait until an app needs it.

### 7.4 Algorithms of an app

With `sync app`, the store delivers messages into a table that the app can read. The app applies each one with a change batch that also removes the message. Only one instance of the app does this at a time. The store has checked signature and membership.

## 8. Agreement

**Joint approval** is the only form in V1. It is a table with one row for each person asked, and the change applies when the last yes is in the log. The command names these people. Without names, all members are asked, which makes sense only in small spaces. A no, or a time limit chosen by the command, ends it.

- **Only the person in a row can write the yes or the no.** Every device compares the person of the author with the row, and refuses the entry otherwise, whatever role the author has. The same holds for the list of people: only the entry that begins the approval can set it.
- **An app cannot say yes for its user.** The answer needs a right of its own, and the UI service asks the question outside of the area of the app.
- **The log decides about the time limit, and no clock.** When the time has passed on any device of a member, it adds an entry `expired`. Whichever is first in the log counts: the last yes, a no, or `expired`. What comes after it has no effect.

**Later: changes across two spaces.** fdb has no `PREPARE`, and none is needed. The protocol is written into the logs of both spaces, so every member sees which rows are reserved and why:

1. The coordinator, part of the store that made the change, adds a `prepare` entry with the change to both logs. Applying it either reserves the rows or fails, with the same result on every device. That result is the vote.
2. If both succeeded, the coordinator adds `commit` to log 1, otherwise `abort`. The first such entry in that log is the decision.
3. Log 2 gets the same entry. Any device that is a member of both spaces can finish this step.

| State | In log 1 | In log 2 | Rows |
| --- | --- | --- | --- |
| Prepared | `prepare` applied | `prepare` applied | Reserved |
| Decided | First of `commit` or `abort` | Not yet | Reserved |
| Done | Decision | The same decision | Changed or free |

- **A reserved row** refuses other changes with the reason "reserved by Ana until 14:05". Reserving can block others, so it needs its own grant and limits.
- **The time limit** is one minute unless the command says otherwise. After it, any member of space 1 can add `abort`. The log decides whether it came in time.

Until then, a move between spaces is done in [two steps](frt_design_v1.md#117-agreement-2pc).

## 9. Joining, leaving, long absence

**Joining** follows the [runtime design](frt_design_v1.md#111-one-database-seen-in-parts). Measured in Y2 over AEAD-encrypted `fdb::Frame` snapshots with 5,000-row import portions (smallest tables first), `LtHash16` verification, `sync_on_commit = true`, and continuous concurrent writes on another space of the joiner ([Y2 results](../plans/sync_y2_results.md#4-joining-via-encrypted-fdb-snapshots-5000-row-portions)):

| Rows | Encrypted snapshot | Portioned import + `LtHash16` | Total | Concurrent writes on another space (median / longest pause) | Leftover donor CDC slots |
| --- | --- | --- | --- | --- | --- |
| 10,000 | 0.20 s (0.85 MB) | 0.18 s (3 portions) | 0.43 s | 5.6 ms / 35.5 ms | 0 |
| 100,000 | 0.83 s (8.52 MB) | 1.81 s (21 portions) | 2.72 s | 6.9 ms / 54.5 ms | 0 |
| 1,000,000 | 7.58 s (86.17 MB) | 17.81 s (201 portions) | 25.58 s | 6.8 ms / 159.9 ms | 0 |

Importing in **5,000-row portions** (small tables first) keeps concurrent writes on other spaces responsive (~7 ms median even during a 1,000,000-row join). After small tables finish, the space can be **read**, while writing stays locked until all portions and metadata (`frt_space`, `frt_members`, `frt_devices`, `frt_epochs`, `frt_seen`) are installed. An interrupted join recovers cleanly without touching other spaces ([10](frt_store.md#10-derived-databases)).

**The copy waits in a file on both sides.** The donor writes the encrypted copy to `frt_copy` and drops its slot at once, so a slow joiner never holds back its log. Then it sends parts of up to 1 MiB. The joiner asks for each one with its position, and the donor checks before each one that the joiner is still a member. The joiner saves the same bytes in `frt_join_<space>`, and fdb loads them from there while more arrive. After a broken connection or a restart, the joiner continues where its file ends. If the donor was restarted, its copy is a new one, and the joiner begins anew. A donor makes at most 5 copies per hour for the same device. It has one copy at a time, and deletes it at the end, after an hour without a request, and when it opens the database. Others that ask meanwhile wait, and get theirs in the order in which they came. If one of them waits and the joiner has asked for nothing for a minute, the donor deletes the copy earlier. The joiner then begins anew when it comes back.

**The home vouches for the copy, not the donor.** The donor can be any member, so everything in a copy is only a claim. Each `HomeCheckpoint` therefore also carries `state`, a hash over the epoch and its tag, the sum of the rows, the members with their roles, the devices with their certificates, and the newest number of each author. The home computes it from what the log has led to. The joiner computes the same from the copy and takes it over only if both are equal. Rows of another space are refused before they are written.

**Looking comes first.** The same request can only ask what the space is: how many members and rows it has. The names of the space and the app are in the invitation. Looking uses up nothing. If the app is missing, or has another schema, the device says so before it asks anybody.

**A stranger hears nothing else.** While an invitation is open, the service accepts connections of unknown devices, at most a few at a time, and only a request to join. It gets the same short "no" for an invitation that is unknown, changed, expired or used, without a message of the store, whose size or signature could tell the reason. All strangers together get ten answers per minute. A device that was accepted has ten of its own, because it often asks again, and others that join at the same time must not use them up. The broker keeps its own list of invitations with their roles, and signs for a new member only if the request fits one of them. So a store cannot invite anybody by itself. A device that was removed can be a stranger without knowing it. So whoever calls the device that has invited it sends only its request at first. Its other spaces speak once it has got an answer, or has heard something about a space.

**A new member is known only after it has said how to reach it.** Until then, it comes with its invitation again on each new connection. The other way round, the device that has invited it stays its host until its contact is here. If that device is removed before it has told anybody how to reach the new member, nobody recognizes the new member, and its changes stay on its own device. Nothing solves this yet.

**If the owner who invites is not the home,** the invitation counts only after the home has confirmed the new device. Until then the joiner is told to wait, and asks again: after 2, 4, 8 and 16 s, because the home often decides at once, and then every 30 s. The same device can ask as often as it wants, and always gets the current key.

**Several spaces of one host ask one after the other.** A host hears one question on a connection at a time. So the service tells the store which space has its turn, and only this one asks.

**A person can have 64 devices in a space, and a space 4,096 devices and as many members.** Removed devices count too, because every device keeps the number of their last change, and says it in each `Have`. Every device refuses an entry that would add more.

**Removing.** An owner removes a person or a device with a signed entry in the log, which begins a new epoch. **Members remove their own devices without an owner,** for example a stolen laptop. The home and its person cannot be removed before the home has moved. Each removed device is told with a signed `RemovedNotice`, but only after the home has confirmed the removal: the home can still refuse it. A device that was let in while the home is away can be removed before the home has confirmed it. The home then sees both decisions, one after the other, and the computer that has invited the device no longer accepts its invitation, so it gets no key in between. The others delete the contact of the removed device, and whoever has its notice keeps only its connection key, to recognize it when it comes. The removed device deletes the space's rows in 5,000-row portions (leaving other spaces intact) as soon as it learns about it, from the notice or from the log in the [mailbox](frt_server.md#41-how-devices-use-it), without asking its user, and also goes on with it after a restart. Its changes that nobody else has are lost. Its user sees that it was removed until they take the space off the list. It could refuse, so local deletion is tidiness while epoch rotation and membership checks enforce protection.

**Leaving** is a signed request, because a device that removed itself would make the very key that shuts it out. It deletes its rows at once, and keeps only what it needs to deliver the request, also after a restart. The next device of an owner that is online removes it, or another device of the same person. That begins the new epoch. Until then, it is still listed as a member. If the device that has invited it does not know it yet, it shows its invitation once more. A refusal of the invitation is no answer to that: then it asks without it. It also believes a notice of an owner that it does not know, if a device that could remove it passes it on, because it has nothing more to lose. The home and its person cannot leave before the home has moved, and neither can the last owner.

- **Own changes that nobody has yet are lost.** Whoever shows this to the user should say so.
- **It is final.** After leaving or a removal, the same database of a device cannot come back into the same space, because the key of a device counts only once in a space. Another device of the person can.

**In large spaces, *Received by everyone* is rarely reached,** because somebody is always on holiday. The user therefore sees "received by 312 of 340", and a command can name the people it waits for instead of everyone.

**Long absence (Y4).** Log entries stay until every device has confirmed them. A lost laptop would keep them forever, so a device counts as absent after 30 days without a receipt, or when it is 100 MB behind. *Received by everyone* no longer waits for it.

**Each device shortens its log on its own,** by this one rule and without an agreement. The last 1,000 entries always stay. If two devices decide differently, one can still help with entries, and the other with a copy.

**Coming back.** If no partner has the missing entries any more, the device gets a new copy, as when joining. It has to be the state that the home has signed, whoever gives it. The device compares it with its own in portions, and writes only what is different, so live queries see only real changes. Its own unconfirmed changes stay in the outbox and are sent afterwards, encrypted with the current key. For each change that it had already sent, the user can see what became of it.

## 10. Large objects

A row contains a hash, not the content ([store](frt_store.md#9-large-objects)). So all members see at once that there is a new model. The content follows **part by part**, and a device loads only those it needs:

| Setting per space | When the content is loaded |
| --- | --- |
| **When needed** (default) | When an app reads the part. Coarse levels of detail come first, if the app asks for them first |
| **Always** | In the background. For working offline |
| **Up to a size** | Small ones always, others when needed |

- **Without a server, a part can be loaded only while a device that has it is online.** The device that added a model keeps all its parts until another one is known to have them.
- **A request names the space, and a name for the object that only members can compute:** `BLAKE3_keyed(epoch key, hash)`. Whoever answers gives only objects that have come in through this space. So nobody gets a file of another space because they know its hash, and a server cannot test whether a team has a known file. For the same reason, a server never gets the [sum of the rows](#11-do-the-copies-agree).
- The content travels in encrypted pieces of 1 MiB with a hash each. An interrupted transfer continues, and several devices can deliver pieces.
- A device deletes a content only when another device or server is known to have it, or no row mentions it any more.
- Library: [`iroh-blobs`](https://docs.rs/crate/iroh-blobs/latest) does exactly this, but its current version calls itself not ready for production. The protocol above is small enough to write it ourselves on top of iroh.

## 11. Do the copies agree?

For each space, the store keeps a homomorphic multiset hash (`LtHash16`: 1,024 x `u16` lanes = 2 KiB state, expanded per row with BLAKE3 XOF, summarized into a 32-byte digest) of all confirmed rows and updates it incrementally with each change (2.35 µs per row; 23.5 ms for 10,000 inserts). Unlike plain XOR, `LtHash16` resists linearization and Wagner-style subset collisions. `Have` contains this 32-byte digest for a certain log number. If the authenticated home presents the same verified `HomeCheckpoint` and a different digest, something is wrong: a bug or a damaged disk.

The user then sees "Your copy of Project X differs from Bob's". Two devices find the rows in question by comparing sums of ever smaller ranges of keys. The copy can then be loaded again, in the same way as after a [long absence](#9-joining-leaving-long-absence). Finding the rows and loading again come with Y4.

For merged data, the comparison is only possible when both have seen the same messages.

## 12. What a hostile member can do

Apps are hostile, members are trusted within their role. But a device can be stolen or taken over:

| Attempt | Result |
| --- | --- |
| Change something without the role | Every device refuses it |
| Send a change in Ana's name | The signature does not match |
| Send different things to Ana and Bob | Ordered changes: only the home decides, and the hashes show a difference. Merged data: the next exchange finds two envelopes with the same number. The author is blocked, and the owner is informed |
| As home, delay or leave out changes | Possible. The author sees that a change stays unconfirmed. An owner can move the home (Y4) |
| Invent receipts of others (Y4) | The signature does not match. A device can lie only about itself |
| Flood the space | Limits per device, for what it sends and for what it gets from the log: 32 MB/s, after the first 128 MB. Whoever ignores a message because of them says what it has a second later, once, so that an honest partner loses nothing. The owner can remove it |
| Stop all devices with one short change to many long rows | The change [does not apply](#64-which-changes-conflict) |
| Read data that they may see, and pass it on | Cannot be prevented |
| With a stolen device that is unlocked: certify another device, or remove the honest ones | **Possible,** because each device of a person has the key of the person ([why](../plans/ui_u2_plan.md#4-decisions)). Removing only the stolen device does not help, since the thief can make a new one. An owner removes the person, and every device then refuses whatever this key has certified, also later. The person comes back with a new key. If it was the only owner, nobody can do that, and the others need a new space. So a space should have two owners |

## 13. Order of work

Step 2 of the [runtime design](frt_design_v1.md#13-order-of-work), then parts of steps 5 and 6.

| Step | Content | Done when |
| --- | --- | --- |
| **Y1**, done ([plan](../plans/sync_two_stores_plan.md), [results](../plans/sync_two_stores_results.md)) | Exchange and ordered changes between two stores in one test program, without network or encryption | After 10,000 random runs with crashes, lost and doubled messages, all copies are equal |
| **Y2**, done ([plan](../plans/sync_y2_plan.md), [results](../plans/sync_y2_results.md)) | Identity, signatures, encryption, joining, removing | Each line of [section 12](#12-what-a-hostile-member-can-do), except those for Y4, is a test (10/10 pass), 10,000 `fdb` + 200,000 memory Y2 runs pass, 16/16 planted mistakes caught |
| **Y3**, done ([plan](../plans/sync_y3_plan.md), [results](../plans/sync_y3_results.md)) | Sync service with iroh: local network, known addresses. Joining and leaving over the network | Two devices synchronize without any other computer, in an automated test on Kubernetes |
| **Y4** ([plan](../plans/sync_y4_plan.md)) | Passing on changes of others, names, receipts, absent devices, comparing copies, moving the home, large spaces | A device that was off for 60 days returns without losing its own changes. In a simulation with 1,000 devices, of which a third is online, a change reaches all of these within seconds, and no device sends more than its share |
| **Y5** | Merging, algorithms in an app, large objects | Counters, sets, fields and the order of lists are equal after every order of messages |
| **Y6** | Joint approval, moving between spaces, text | Killing a process at any step never leads to different results |

Y1 was the riskiest part. The design held, with one new rule: a [limit for the rows of a change](#64-which-changes-conflict).

## 14. Decided

- Teams work in one network and in different places.
- `iroh` is used, without its public servers.
- A space can have hundreds of members.
- The first app uses only ordered changes. Counters, labels, fields and the order of lists follow, text comes last.
- If all devices and the recovery code are lost, private data is lost too.
- A device leaves a space by asking, and an owner's device carries it out.
- An owner can move the home without the old one, after a warning. It never moves automatically.
- Receipts are signed by each device, and each device shortens its log on its own.
- People choose their own names, and each user can give others a private one.

The details are in the decisions of [Y3](../plans/sync_y3_plan.md#4-decisions) and [Y4](../plans/sync_y4_plan.md#4-decisions).

## Appendix A: measurements and tests

Made on 2026-12-23 on an i7-1165G7, clean copy of fdb `0f5f564`, release build with LTO off, fdb inside the test process. No network, no encryption, no signatures.

**Undoing and repeating.** 100,000 tasks, one filter view, no disk sync. Own changes add 1 to a counter, each in another row. Foreign changes set the title of other rows. Every step reads the row, checks the role and uses `apply_zset`. The view delivered exactly one change with two rows per foreign entry in each case. The times of this first test are replaced by those of the real code in [6.3](#63-every-device).

**Catching up** with one transaction per entry, no own changes and no disk sync: 12,900 entries per second. The real code gets 12,000 with everything on disk, in portions of 100.

**Rules without a database.** A small model in Python, 10,000 random runs per case, with lost, repeated and delayed messages:

| Case | Result |
| --- | --- |
| Three devices, a change that fails locally leaves the outbox | 9,143 runs got stuck, 672 had a "conflict" that applied in the end |
| The same, only the log decides | All copies equal, nothing lost |
| The home returns to an older copy, no checks | 9,521 runs ended with different histories, unnoticed |
| Another device does, no checks | 3,480 runs silently lost changes made afterwards |
| Both, with the checks of [5.1](#51-one-rule-for-everything) | Nothing lost or different unnoticed. Synchronization stopped with an error in 5,290 and 7,688 runs |

**Merging.** Three devices with 700 messages each: counters, labels with removal, titles. Applied in four different orders, in which only the messages of the same device kept theirs. All views were equal. Median 0.11 ms per message with SQL and four views. A device removed only labels that it had added itself.

**Joining.** Source with two spaces, subscription to three tables with `space = 1`, then `INSERT INTO ... SELECT` into a table with 5,000 other rows. Single run. Only rows of the right space arrived.

**Cryptography** with OpenSSL 4.1.1: Ed25519 signing 0.07 ms, checking 0.25 ms. ChaCha20-Poly1305 encrypts 2.5 GB/s in blocks of 1 KiB. Other libraries may be faster at signatures.

**Not tested:** network, iroh, everything with keys, changing the home, conflicts among repeated changes, absent devices and large objects.

## Appendix B: sources

- iroh: [presets](https://docs.rs/iroh/latest/iroh/endpoint/presets/index.html) and [`RelayMode`](https://docs.rs/iroh/latest/iroh/endpoint/enum.RelayMode.html) of version 1.7.0, [release of 1.0](https://iroh.computer/blog/v1), [local discovery](https://docs.iroh.computer/connecting/local-discovery), [own relays](https://docs.iroh.computer/iroh-services/relays/self-hosted)
- [RFC 9750](https://www.rfc-editor.org/rfc/rfc9750.html), section 5.2: groups with MLS need an agreed order for changes of members, or rules for choosing between two
- Versions and licences of the libraries: crates.io, 2026-12-23
- The method of ordered changes: see the [runtime design](frt_design_v1.md#appendix-b-sources)
