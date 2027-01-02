# FRT: optional servers, V1

**Status:** draft for discussion, 2026-12-23. The mailbox is built and the devices use it ([results of O1](../plans/server_o1_results.md)), but not the relay. Of the rest, only copying from a server's database was tested with fdb.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 11.8 and 11.9.
**Based on:** fdb at commit `0f5f564` ([appendix A](#appendix-a-tests)).
**Waiting on you:** nothing. Your decisions are in [section 11](#11-decided).

## 1. Summary

**No server is ever required.** Every function works between the devices of a team ([synchronization](frt_sync.md)). A team can add a server, per space, and remove it again. There are two kinds:

| | **Mailbox server** | **Server with the whole database** |
| --- | --- | --- |
| Purpose | Nobody has to wait until another device is switched on | One place decides, and nothing conflicts afterwards |
| Sees contents | No | Yes, so the team has to trust it |
| If it fails | Slower, everything continues | Spaces on it can only be read |
| Editing without a connection | Yes | No |

Both are the same program, `frt-server`, with different settings. It consists of parts that exist on every device anyway: the sync service, and for the second kind also the [store](frt_store.md).

**One thing is simpler than in the earlier design:** each device now subscribes with a list of its spaces instead of reading a view that contains each row once per person ([section 5](#5-reading)). I tested this and have changed the runtime design accordingly.

## 2. Rules for both

1. **Chosen by an owner,** per space, through an entry that all members see. An app cannot ask for a server. With a mailbox server, it cannot notice it either. With a server for the whole database it can, because changes return [`Offline`](#6-writing) without a connection, but no app may depend on it.
2. **No account.** A device proves with its key who it is.
3. **Leaving is always possible,** also if the server is gone ([section 8](#8-changing-and-leaving)).
4. **Run by anybody.** One program, one folder, one port. A small computer at the office is enough. If a company offers it as a service, the protocol is the same.
5. **A test switches all servers off** and repeats all other tests. This is how "optional" stays true.

## 3. What a server is made of

```mermaid
flowchart LR
    D["Devices of the team"] <--> N["Sync service<br/>+ relay"]
    subgraph srv["frt-server"]
        N --> M["Mailbox<br/>encrypted messages"]
        N -.-> S["Store<br/>only for whole databases"]
        S --> F["fdb"]
    end
```

It has no UI service, no apps and no GPU. The profiles of the [sandbox](frt_sandbox.md#4-profiles) are the same.

## 4. Server for the mailbox

To the devices, it is one more partner in the [exchange](frt_sync.md#51-one-rule-for-everything): it says what it has and receives and sends what is missing. It just cannot read any of it.

| Task | How |
| --- | --- |
| **Keep messages** | Until all devices on the list have confirmed them, at most 30 days |
| **Pass on news** | Connected devices get each small message at once, without asking for it. They are told about larger ones and fetch them |
| **Relay** | Runs iroh's relay server, so devices behind routers find each other. It sees only encrypted packets |
| **Home of a space** | Gives numbers to envelopes and signs the order. It cannot check the role of the author. The devices do that |
| **Backup** | Keeps encrypted snapshots, made by a device whenever the log has grown by 50 MB or once a week |
| **Large objects** | Keeps encrypted pieces, so that a model can be loaded while its author is offline |

**Who may do what.** An owner gives the server a signed list of connection keys for each space. It serves only these. The space has a hidden name that changes when a member leaves.

**1,000 devices in one space.** If each device fetched and confirmed each message on its own, one change would cause 2,000 calls. So the server sends messages of up to 16 KB along with the news. It numbers everything that arrives for a space, and a device confirms with a single number, at most every 30 seconds: I have everything up to here. With 10 changes per second, that is about 45 calls per second instead of 20,000. If a confirmation is lost, the server only keeps the messages a little longer. If a team sends more than its share of the traffic, its news come later, but still with the messages.

### 4.1 How devices use it

An owner enters the code that the server shows. That makes an entry in the log with the key and the addresses of the server, so all members see it, and each device connects by itself. An invitation names the server too. A device contacts no server that is not in the log of one of its spaces.

- **Mailbox first, then directly.** A device brings its own changes at once, whoever is connected. The home brings the log.
- **Everybody else helps only if it is necessary.** If something is missing on the server, a device waits for a random time between 5 and 60 seconds, and brings it only if nobody else has. Who brings the same thing makes the same bytes, so the server keeps them once.
- **The server learns only numbers.** Each piece is encrypted once more as a whole. Otherwise it could read who has signed a change, and the contacts and names of members. The names of the streams are computed from a key that only members have. From the hidden name of the space, which the server knows, it could try which stream belongs to somebody whose key it has. A piece can only be decrypted together with the name of its stream and its number, so the server cannot pass off one as another.
- **The server is nobody.** What it brings goes through the same checks as something that a member passes on for others. If a piece is wrong, that counts against no member. If its answers do not fit together, a device asks more and more rarely, up to every 15 minutes.
- **A position is confirmed only when everything up to it is saved,** or can never be used. A contact or name of somebody who is not in the log yet waits until the entry is there.
- **If the server has lost everything,** the devices notice it, because it says since when it knows the space. They bring what they have.

**Who may use it** is a signed list. Every owner can sign it, on each of their computers. If a device joins, one of them registers a new list, and brings again what was confirmed before the new device was on it.

**All owners sign with the same key.** It is in the entry of the server, once for each owner, and only they can open it. Whoever enters the server makes it for all who are owners then, and the account at the server signs it. Nobody needs the secret key of the account after that, and nobody keeps it.

- **A new owner gets the key by itself.** One of the computers that have it adds a copy to the log.
- **If somebody is no longer an owner, the key is replaced by itself.** A computer of another owner makes a new one, signs it with the one before, and gives it to those who are owners now. The first one that can does it at once, and the others only if nothing has happened after one to two minutes.
- **The server refuses a key that was replaced,** for as long as it has the account. Each list shows the whole chain of keys, starting with the one that the account has signed. The list with the newest key counts, whatever its number is.
- **An owner who has just joined leaves the first list to others.** If the server does not know their device yet, they cannot know under which name it has the space, or what it still lacks. So the device waits until somebody else puts it on the list, for at most a day after it has joined. If the server does not know the space at all, for example because it has lost everything, a device that joined after a removal waits for 20 minutes, because others may know an older name of the space.
- **Whoever knows more of the log wins.** The number of a list begins with the last number of the log that its signer has. So an owner who was off and has not heard of a new device yet cannot take it off the list again: the server says that their number is too low, and they wait until they have the rest of the log, for at most 20 minutes. No clock has to be right.
- **Whoever lacks a connection takes nobody off.** An owner may know that somebody belongs to the space, but not yet the connection of their device. Then the list says so, and the server only adds the devices that are in it. This works only for the same name. Before such an owner signs for the next name of the space, they wait for the missing connections, for at most 20 minutes. A list from somebody who knows all connections takes off what does not belong there.

**What a former owner can still do:** until the new key is at the server, and again after the server has lost everything, until somebody has told it about the new key, they can sign lists, for example one without the others. They can read nothing that is newer than their removal. If they have spoiled something in this time, an owner removes the server and enters it again. That starts with another key and other names.

**The entry has room for 32 owners and 64 keys.** Further owners cannot sign. After 64 keys, the server has to be removed and entered again. The same is true if the only person who has the key is removed before anybody else has got it. Entering the same server again without removing it only changes its addresses.

**After a removal,** things happen in this order, so that somebody who was off does not have to meet anybody:

1. The entry of the removal and the new key for each device that stays go under the old name of the space.
2. A computer of an owner registers the new name with the new list. From then on, nobody can add anything under the old one, and the removed device cannot read it. The server refuses this if the new list has a device that is not on the old one, because that device could not fetch its key.
3. Everything after that goes under the new name. A device that was off reads the old name first and then the new one.

If the server does not know the space at all, because it is new or has lost everything, this begins with the oldest name that is still known, at most seven before the current one. So a device that has missed several keys gets all of them.

**On battery,** the connection ends after 5 minutes without news. Then there is a short one every 15 minutes, and one at once if the device has something to say. There is one connection for all spaces on the same server.

### 4.2 What it can see and do

**What it can see:** which devices exchange data, when, how much, and from which addresses. What it can do wrong: delay or lose messages. Devices notice missing ones, since they are numbered. As home, it decides the order, and could for example favour one side when two people claim the same task.

**Limits:** storage per space, messages per device and hour, number of devices. When storage is used up, it refuses new messages. The devices keep them and exchange them directly.

**One server for many teams.** You offer this kind of server to everybody, and teams can also run their own. The program is the same. For many teams it needs:

| Need | How |
| --- | --- |
| **Who may use it** | An account is a public key plus a contact address. Whoever enters the server registers it with a signature, and lets a key sign that all owners of the space get. Members need no account |
| **Separation** | Every request names a space and is signed by a device on its list. The server has no function that lists spaces, and answers "unknown" for foreign ones |
| **Fair use** | Limits per account for storage, traffic and connections, so that one team cannot slow down the others. Large objects count separately |
| **Relaying** | Only between devices of a registered space, so that the server is no open relay for strangers. A device with an invitation gets in with a pass until it has joined |
| **Operation** | Updates without losing messages, monitoring without contents, a rule for how long connection data is kept |

It is never entered in advance: a team chooses it by its address, and the runtime contacts no server that nobody has chosen. If it disappears, the devices continue without it or move to another one ([section 8](#8-changing-and-leaving)). Payment is not part of V1.

The server with the whole database is not offered this way. A team runs it itself, because it can read everything.

## 5. Reading

This and the next two sections are about the server with the whole database.

The server's store has all rows of all spaces that use it. Each device holds a copy of the rows its person may see, and apps read only from this copy.

**Each device has one subscription,** whose condition lists the spaces of the person:

```text
scope:  tasks   where space IN (1, 3)
        labels  where space IN (1, 3)
```

The store computes the list from `members`. The device cannot influence it.

| | One view with a row for each person (before) | **List of spaces** (now) |
| --- | --- | --- |
| Storage on the server | Each row once per member | Each row once |
| Different tables agree | No, each view needs its own subscription | **Yes, always the same commit** |
| Work per commit | Grows with the number of members | One condition per device |
| Joining or leaving a space | Rows are added or removed automatically | The copy is created again |
| Hiding a column | Possible | Needs a second table, as everywhere else |

**When the list changes,** the device creates a second copy with the new list next to the old one, and then switches. In my test, a first copy of 40,000 rows took 0.25 s without a network. People rarely join or leave a space, so this is acceptable. When somebody **leaves**, the server ends the subscription at once, before the new copy exists.

**How fast is it?** Within one process, a commit on the server could be read in the copy after 1.2 ms (p99 2.1 ms). Over a network, the time for the way is added.

**One table for apps.** Rows from the server are in tables that only the subscription may change. Rows of other spaces are in the ordinary ones. The store combines both with `UNION ALL` in the views it builds for [registered queries](frt_store.md#4-registered-queries). fdb can keep such a view up to date.

## 6. Writing

```mermaid
sequenceDiagram
    participant A as App
    participant L as Store on the device
    participant S as Store on the server
    A->>L: Submit(change)
    L->>L: check_zset: may this app do that?
    L->>S: Change, signed, with number
    S->>S: Role of the person, expect, commit
    S-->>L: Committed(version) or Conflict
    S-->>L: The new rows, through the subscription
    L-->>A: Committed, together with the rows
```

- **Two checks in two places.** Only the device knows the rights of the app, and only the server decides about the role of the person. fdb's `check_zset` is made for the first one: it changes nothing, and it accepts tables that only the subscription may change.
- **The answer waits for the rows.** The app gets `Committed` only when its copy contains the change. So it never sees "saved" next to an old value.
- **A lost connection** leaves open whether a change was saved. The device sends it again with the same number. The server remembers the numbers and answers as the first time.
- **Offline,** `Submit` returns `Offline` at once. Drafts continue to work.
- **Several spaces in one change** are one transaction, if all are on this server.

There are no unconfirmed changes, no undoing and no merging. That makes this the simplest form of sharing, at the price of depending on a connection.

## 7. Search and reports

A server with all data can do what a single device cannot, such as searching the archive or reports over all projects.

An app sends a registered query with the mark `on server`. The server's store runs it with a condition for the spaces of the person and returns the result as a stream. The limits are those of the [store](frt_store.md#8-limits-per-app). If a space does not use such a server, the query runs over the local rows, and the app learns that.

For an encrypted space, a team can instead make a server an ordinary **member** with the role of reader. It then has the key, and all members can see it in the list.

## 8. Changing and leaving

| From | To | How |
| --- | --- | --- |
| No server | Mailbox | An owner enters it. Devices send it what is missing |
| Mailbox | No server | An owner removes it. The entry reaches the others directly or through the server. When all have confirmed it, a computer of an owner has everything deleted. If that never happens, the server deletes it by itself after 30 days, and the devices give up then too. If it was the home, a device takes over with a higher term |
| Mailbox | Another mailbox | Remove the first one, and enter the other one when that is done. Changing in one step comes with O4 |
| Federated | Whole database | The home sends a snapshot. An entry in the log ends the old order. Unconfirmed changes are sent as new ones |
| Whole database | Federated | An owner names a device as home. Its copy moves into the ordinary tables, as when [joining](frt_sync.md#9-joining-leaving-long-absence) |

**If the server has disappeared,** the last row still works, because every device has a copy. The owner's device compares the last known commit of all reachable devices and starts from the newest copy. Changes that no device had received are lost.

**The store checks this regularly:** each week, a device compares a random part of its copy with the server.

## 9. Operation

| | |
| --- | --- |
| **Installation** | One program, a `systemd` service or a container, with a folder, a port for QUIC, and optionally a name with a certificate for the relay. [One page](../docs/server.md) explains it |
| **First start** | Shows a code. An owner scans it, and it is entered in the space. A service shows none, because its output is kept in a log: `frt-server account new` creates one. `frt-server check` tests a server from another computer |
| **Backup** | Mailbox: not needed, devices have everything. Whole database: a second `frt-server` that follows with a subscription and can take over |
| **Updates** | Servers first, then devices. Both understand the previous version of the protocol ([versions](frt_ipc.md#33-versions)) |
| **Monitoring** | Number of devices, storage, oldest message that was not collected, refused calls, lag of each copy. Only on the computer itself. No contents, no names: an account is only a number |
| **For users** | [What a server sees and keeps](../docs/server_privacy.md) |

**A long query must not run on a server that others follow.** fdb's documentation says that a long query on a copy delays replication. Reports therefore belong on a derived database.

## 10. Order of work

O1 is part of step 3 of the [runtime design](frt_design_v1.md#13-order-of-work), because teammates also work in different places. The others are its step 6.

| Step | Content | Done when |
| --- | --- | --- |
| **O1** | Mailbox and relay | Ana sends a change and switches off. Bob switches on and gets it. A copy of the server's disk contains no readable text. A device of one team can neither reach nor find a space of another. With 1,000 devices in a space and 10 changes per second, each change is everywhere within one second |
| **O2** | Server as home, backup, large objects | A lost laptop is restored completely with the recovery code |
| **O3** | Whole database: reading, writing, going offline | 1,000 devices follow, and a change is visible everywhere within one second. No change is made twice when connections break |
| **O4** | Changing and leaving, second server | A space goes through every line of [section 8](#8-changing-and-leaving) while people edit it. Nothing that was confirmed is lost |

O3 depends on neither O1 nor O2. If you want a shared app soon and accept a server for it, O3 could come before the federated synchronization.

## 11. Decided

- You offer the mailbox server for many teams. Teams can also run it themselves.
- The server with the whole database is run only by the team itself.
- One server supports 1,000 devices per space. In the mailbox, news contain small messages, and a device confirms all of them together (2027-01-01).

## Appendix A: tests

Made on 2026-12-23 on an i7-1165G7, clean copy of fdb `0f5f564`, both databases in one process, disk sync on. Single runs.

- **Copy with a list of spaces.** Source with 5 spaces of 20,000 tasks each and a second table. Subscription with `space IN (1, 3)` for both tables: 40,000 tasks and 2 labels arrived in 0.25 s.
- **Following.** 300 single inserts, from commit at the source until they could be read in the copy: median 1.2 ms, p99 2.1 ms, longest 5.3 ms. According to its documentation, fdb syncs such copied commits to disk about once per second.
- **Separation.** An insert into space 2 did not arrive in the copy.
- **Protection.** A `DELETE` on the copy failed: only the subscription may change it.
- **`UNION ALL`** of a local and a copied table works as a synchronous view. This used two ordinary tables.

**Not tested:** more than one device per server, networks, writing through a server, changing between the kinds, and the mailbox.
