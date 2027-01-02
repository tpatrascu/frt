# FRT: broker, V1

**Status:** steps B1 to B3 implemented and verified (results of [B1](../plans/sandbox_broker_b1_results.md), [B2](../plans/broker_b2_results.md) and [B3](../plans/broker_b3_results.md)), 2026-12-27. The key of the person, and the start and life of the sync service, came with step [Y3](../plans/sync_y3_results.md). One limit of B3 is [slightly exceeded](../plans/broker_b3_results.md#decision). Steps B4 to B6 (prompts, app-to-app, connectors) are not yet implemented.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 2, 3 and 5.4.
**Based on:** the implementation of B1 to B3 and measurements ([appendix A](#appendix-a-tests)).
**Waiting on you:** whether the small [excess of one limit](../plans/broker_b3_results.md#decision) is acceptable. Your decisions are in [section 9](#9-decided).

## 1. Summary

The broker starts every other process and decides what each app may reach.

- **Packages.** An app is one signed file with a program and a list of what it needs. Most of that list is computed from its queries ([section 3](#3-packages)).
- **Grants.** Every permission is one record: who, which object, which rights, since when, until when. Grants form a tree, so revoking one also ends everything derived from it ([section 4](#4-grants)).
- **Reach.** Before a grant is made, the broker computes which data could flow to which people because of it, also through other apps ([4.4](#44-where-data-can-flow)).
- **Processes.** Apps and stores start on demand, freeze when hidden, and stores end when unused ([section 6](#6-life-of-a-process)).
- **It runs as an ordinary user service.** The complete sandbox, limits and freezing worked here without administrator rights ([appendix A](#appendix-a-tests)).

## 2. What it does and does not do

| Does | Does not |
| --- | --- |
| Installs, checks and removes packages | Download anything. It has no network |
| Stores grants, installed apps and the window layout | Store rights inside databases. The [store](frt_store.md) does |
| Creates every process and every channel | Pass on messages. After setup, processes talk directly |
| Decides whether an app gets what it asks for | Draw prompts. The [UI service](frt_ui.md) does, on its request |
| Watches limits, freezes and stops processes | Read app data. It sees only short, checked messages |

The broker has the full rights of the user, so a mistake in it is worse than anywhere else. It therefore stays small: no database engine, no renderer, no parser except those for the package manifest and its own messages.

**Its state is one file** with grants, installed apps, databases, layout, the name of the user and the names that they have given others, at most 1 MiB. Each change writes a new file, syncs it and renames it over the old one. The file contains its own hash. If it is damaged, the broker does not start and leaves the file as it is.

```text
~/.local/share/frt/
  broker/state         grants, installed apps, databases, layout
  broker/lock          locked while the broker runs, so that there is only one
  broker/person        secret key of the person. No other process gets it
  broker/spaces        members of each space, as its store has said last, open invitations,
                       and spaces that this device joins or leaves. Can be lost, but then nobody
                       can come with the open invitations anymore
  apps/<hash>/         one folder per installed package, read-only
  databases/<id>/      one fdb database each, opened only by its store, with a copy of its schema.sql
  sync/                connection key and last port, only for the sync service
```

## 3. Packages

### 3.1 Content

A package is one file, for example `tasks.frt`, with these contents:

```text
manifest.toml        name, publisher, version, needs
bin/app              the program
schema.sql           tables of the database it defines
migrations/          how rows get from one schema version to the next
queries.sql          registered queries, live queries and indexes, written by the build tool
interfaces/          definitions of the interfaces it provides or wants
assets/              icons, fonts, models
```

Other names at the top are refused. **The file starts with a signed index,** so the broker checks the signature before it writes anything:

```text
"FRTPKG\0\1"          8 bytes
length of the index   4 bytes, at most 4 MiB
index                 format, key of the publisher, then path, size and BLAKE3 hash of every file
signature             Ed25519 over "frt-package-v1\0" and the index, 64 bytes
contents              of all files, in the order of the index. Nothing may follow
```

- `manifest.toml` comes first, the others are sorted by path. Nothing is compressed.
- `queries.sql` begins with `-- frt queries 1`. Each query comes after a line with its number and the types of its parameters, such as `-- live 0: uint64, text(100)`, `-- query 0:` or `-- statement 0:`. With several databases, a line `-- database tasks` says to which one the following belong. `-- index tasks(space, title)` asks for an index.
- The format has no links, special files or file modes. The broker sets the modes itself.
- **Limits:** 20,000 files, 1 GiB in total, 64 KiB for the manifest, 1 MiB each for `schema.sql` and `queries.sql`.

```toml
[app]
name      = "Tasks"
publisher = "ed25519:9f3c..."        # the key in 64 lowercase hex digits
version   = 14                       # whole numbers, only upward
runtime   = 1

[database.tasks]
defines  = "schema.sql"
needs    = [
    "read tasks(space, id, title, done) where not archived",
    "insert tasks(space, id, title, done)",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]
optional = ["own queries"]

[[provides]]
interface = "share.Receive"

[[wants]]
interface = "select.Object"
optional  = true

[rights]
optional = ["3d", "notifications"]   # also possible: "jit", "background"

[reasons]                            # what the publisher says about a need
"delete tasks" = "Removes finished tasks when you press Clean up"
```

An app that uses the database of another app names publisher, app and database:

```toml
[database.work]                      # the name that this app uses for it
uses  = "ed25519:9f3c.../Tasks/tasks"
needs = ["read tasks(space, id, title) where not archived"]
```

**The syntax of needs:**

| Need | Meaning |
| --- | --- |
| `read <table>(<columns>)` | Read these columns |
| `read <table>(<columns>) where <condition>` | Only in rows that meet the condition. It may use columns that the app cannot read |
| `insert <table>(<columns>)`, `update <table>(<columns>)` | Set these columns in new or existing rows |
| `delete <table>` | Delete rows |
| `own queries` | Queries that are not in `queries.sql` |

- Whoever changes a table also needs to read it. Each table has at most one need of each kind.
- An optional item can add columns or kinds of changes, but never widen a condition.
- **The broker does not understand conditions.** It passes them to the store, which checks them against the schema.
- The manifest is a small part of TOML: tables, whole numbers, booleans, strings and lists of strings. Anything unknown is refused.
- A reason is one line of at most 200 characters, about a need or a right of this manifest. It is only a quotation, so the prompt must not show it as a fact.
- **Not available yet:** interfaces, connectors, own queries and all rights except `jit` and `background`. If an app needs one of them, the installation stops with the reason. Optional ones are shown as unavailable.
- A package can define one database and use several others.

- **The identity of an app is publisher and name.** Two apps called "Tasks" from different publishers are different apps. The prompt shows this.
- **Needs come from the queries and commands.** The build tool lists the tables and columns they use. A need that no query explains is marked in the prompt.
- **Every package is signed,** also while it is being developed. The build tool creates the publisher's key on first use and reminds the developer to back it up. Without the key, there can be no more updates under the same identity.
- **No scripts run at installation.** The broker only copies files.

### 3.2 Installing and updating

1. The user picks a package file, or opens one that a teammate sent. Sharing a space never installs anything. When a space [switches](frt_store.md#71-one-schema-version-per-space) to a new version, the package is offered to the members, and each one decides.
2. The broker checks signature and hashes while it unpacks into a temporary folder, and makes that read-only. File names with `..` are refused.
3. A sandboxed process without any database checks whether the needs and [queries](frt_store.md#4-registered-queries) fit the schema. If one does not, the installation stops.
4. The user sees **one page with everything in the manifest** and accepts or declines. Until then, the app has not run and no database has changed.
5. After that, the broker renames the folder to the hash of its index, and the store sets the rights and prepares the queries. If the user declines, the folder is deleted.

The page for an app that reports on tasks could look like this:

```text
Install "Reports", version 3, by Eva (key 9f3c...)?

  Data of other apps
    Tasks       read: tasks, lists           in: [all projects v]
    Notes       read: titles                 in: [Private notes v]
  Own data
    Reports     read and change              in: [Project X v]
  Optional
    [ ] 3D graphics
    [ ] calendar.example.com                 sends data out of this computer

  What this makes possible
    Data from Private notes (only you) could reach Project X (5 people).

                                             [Decline]  [Install]
```

The user can choose the projects and leave out optional items, but not the needs. The last part comes from the runtime, not from the app.

**Packages are passed on as files.** There is no store and no catalog in V1. The signature proves that an update comes from the same publisher as the installed version. It does not say whether that publisher can be trusted, and the page says so when a publisher is new on this device. The broker has no network, so the user or a teammate has to bring the new file.

**Updates** must be signed with the same key and have a higher version. If the needs are unchanged, nobody is asked. If they grow, the app continues with the old version until the user agrees. A running app changes to the new version at its next start, but loses dropped rights at once.

- Every change of a condition counts as growth, except adding one where there was none. The broker cannot tell whether another condition allows less.
- An update never brings back a grant that the user has revoked.
- Until the store can [switch](frt_store.md#71-one-schema-version-per-space) versions, an update with another `schema.sql` is refused.

**Removing** an app ends its processes, its grants and its rights in databases. Data stays, because it belongs to the database. The user can delete it separately. If the app is installed again, it finds its data and gets its old number. The package folder is deleted at the next start of the broker.

## 4. Grants

### 4.1 One record

```rust
struct Grant {
    id:     GrantId,
    holder: AppId,
    object: Object,           // database, app interface, file, outside service, 3D, ...
    rights: Rights,           // depends on the kind of object
    from:   Source,           // Install | Prompt | Picked | PassedOnBy(GrantId)
    until:  Until,            // Revoked | Date | AppCloses | Once
    choices: Choices,         // spaces and accepted optional items
}
```

A **capability** is a channel that was opened because of a grant. One grant can have several open channels, for example one per running pane. The broker keeps a table of them, so it knows what to close.

**For a database, the grant keeps the choices of the user,** not the rights themselves. The rights follow from the manifest and these choices. A grant that was passed on contains its narrower rights, because no manifest has them.

- fdb enforces the copy of the rights in the database. At every start, the broker compares it with the grants and corrects the database. This also repairs a crash in the middle of an installation or a revocation.
- Grants that ran out while the broker was not running are removed first.
- An app has at most one grant per database. How two of them combine is decided in B5.
- **Each database has its own copy of `schema.sql`,** and the state contains its hash. So other apps can use the database after the app that defined it was removed.

### 4.2 Asking

| Situation | What happens |
| --- | --- |
| Needed, and in the manifest | Accepted before the installation |
| Optional in the manifest | Listed on the same page. If the user left it out, the app may ask once more when it first needs it, with a reason |
| Not in the manifest | Refused without a prompt |
| A single file | No prompt. Picking the file is the consent |
| Denied | The app gets `Denied`. After the second time it cannot ask again until the user changes it in the settings |

Prompts are drawn by the UI service outside the area of the app, one at a time. The buttons become active after half a second, so that a click meant for something else does not hit them. This time begins again if the question changes, if the window has just got the keyboard, or if a key was down. `Enter` never means yes. A page that is longer than the window has to be scrolled to its end before a yes. The text that an app adds is shown as a quotation of that app.

### 4.3 Passing on and revoking

An app can ask the broker to give another app a narrower copy of its own grant. This needs `may pass on` in the grant and an existing channel between the two. The new grant has the old one as its source.

**Revoking** a grant ends it and all grants that came from it:

| Object | What ends | What cannot be undone |
| --- | --- | --- |
| Database | The store removes the rights in fdb, ends the sessions and stops using their shared memory | Data the app has already read |
| Another app | The channel is closed. Both sides notice | Messages already received |
| File | Nothing more is handed out | An open handle stays valid until the app closes. The broker therefore restarts the app |
| 3D | The GPU process ends | |

For a database, this happens in a fixed order:

1. The broker refuses new requests at once, also those that a store is still answering. The next steps can wait for a package that the user has just accepted, but not for one that is being unpacked or checked ([measured](#appendix-a-tests)).
2. It writes the new state. From here on, the grant is gone even after a crash.
3. If the store is running, it removes the rights and closes the channels. If it does not confirm this within 5 seconds, the broker ends it, and it starts again when somebody needs it. **Revoking does not start a stopped store.** Until its next start, the database still contains the old rights, but nobody can use them. The store corrects them from the state before any app gets a channel.
4. The app gets `Revoked`.

### 4.4 Where data can flow

A permission is hard to judge alone. "May read notes" is harmless until the same app may write to a shared project. The broker therefore treats grants as a map and looks for paths:

- **Sources** are spaces and files that an app may read. Each has an **audience**, the people who can see it.
- **Drains** are spaces that an app may write to, also with an audience.
- **Links** are tables that one app writes and another one reads in the same space, and later channels between apps. Changing one column or deleting a row counts as writing, because it can carry something. Conditions of a right are ignored.
- **A connector is a drain too.** Its audience is "everybody who can see the data at calendar.example.com", which the runtime cannot know. So every source that reaches it is shown.

If a path leads from a source to a drain whose audience contains people who cannot see the source, the broker shows it:

> With this permission, data from **Private notes** (only you) could reach **Project X** (5 people), through **Reports** and **Tasks**.

The shortest way is shown, and among equal ones that with the smallest numbers. A person with several devices counts once. The user is asked only about new ways. A way is new if somebody could see the data afterwards who could not before.

The same check runs when a member joins a space, because then its audience grows. It also runs when a member is removed or leaves, because an app can still carry new rows of this space to another one that the person can see. The result says what is possible, not what an app does. An app could still pass data on by means that the runtime does not see ([3.5](frt_design_v1.md#35-what-a-hostile-app-can-still-do)).

### 4.5 Connectors to outside services

An app can name one or more servers in its manifest. The user allows each one separately, or enters the address if it differs per user:

```toml
[[outside]]
server   = "https://calendar.example.com"     # or "ask", for an address the user enters
optional = true
```

For each allowed server, the broker starts a **connector**, a process of the runtime with its own sandbox:

```text
interface Connector {
  Fetch(method, path, headers, body) -> stream Answer | Refused(reason) | Offline
}
```

| Rule | Why |
| --- | --- |
| The app gives only a path. Scheme, server and port come from the grant | It cannot choose another target |
| HTTPS only, certificates are always checked | Nobody in between can read or change data |
| Redirects to another server are refused | The allowed server must not lead elsewhere |
| The connector looks up the name itself. Internal addresses are refused, unless the user entered that server as an internal one | A name on the internet could point to a machine in your network |
| The user enters the login in a prompt of the runtime. The connector adds it, and removes it from answers | The app never sees the password |
| Only listed headers pass, with limits on size and requests per minute | Less room for abuse |
| Every request is recorded with time, path and size | You can see what an app sends |

**What this does not prevent:** the app can send everything it may read to this server, also hidden in a path. The prompt therefore names the sources: "This app can read **Project X** and send it to **calendar.example.com**."

**If a connector is taken over,** it can reach the network like any program of the user, since systemd's address filters have no effect without administrator rights ([tested](#appendix-a-tests)). It has no database, no files and only one login.

A hidden app is frozen and fetches nothing, unless it may run in the background. Connectors are a matter of one device: sharing between teammates never depends on them.

## 5. Interface

Every app has one channel to the broker from the start. Everything else comes through it.

```text
interface Broker {
  Request(Want, reason) -> Granted(handle) | Denied | Unavailable     // may show a prompt
  PassOn(grant, rights, peer) -> Ok | NotAllowed
  PickFile(kinds, read | write) -> handle | Cancelled
  NewBuffer(size) -> BufferId, handle                   // to send large data to another app
  SendBuffer(BufferId, channel) -> Ok
  OpenPane(kind) -> Ok | NotAllowed
  Ready(number)                                         // saved, after Suspend or Stop

  event Suspend(number, deadline)                       // save drafts now
  event Resume()
  event Stop(number, deadline)
  event Revoked(grant)
}
```

- **`Unavailable`** means that the app has the right, but the store did not start within 30 s or cannot open the database. The app may ask again. `Denied` means that it has no right.
- **The number** of `Suspend` and `Stop` belongs in the answer `Ready`. A late answer to an older request does not count.
- So far, `Request` exists only for databases, as `RequestDatabase(name)`. The app gets two channels to the store with it, one of them for [live queries](frt_store.md#53-channels-and-one-off-queries). `Ready` and the four events exist. The other calls come with B4 and B5.

Stores, the UI service and the sync service have a second, larger interface: opening a database, reporting that a pane is hidden, or asking for a store to be started because a message has arrived. Apps cannot reach it.

## 6. Life of a process

```mermaid
stateDiagram-v2
    [*] --> Starting: first use
    Starting --> Running: channel is ready
    Running --> Suspending: hidden
    Suspending --> Frozen: ready, or after 100 ms
    Frozen --> Running: visible again
    Frozen --> Stopped: memory needed
    Running --> Stopped: closed, crashed or over a limit
    Stopped --> Starting: opened again, or restarted after a crash
```

This is the life of an app. **Frozen apps have no time limit yet:** without saved drafts, ending one would lose what is on its screen. That can change with [step A3 of the app library](frt_app.md#10-order-of-work).

### 6.1 Starting

| Step | Time here (release, 40 runs) |
| --- | --- |
| Build the sandbox (`bwrap` + `frt-launch`, no scope) | 8.4 ms median (24.7 ms max) |
| Full app launch (`systemd-run --user --scope` + `bwrap` + `frt-launch` + listener handoff) | 48.8 ms median (74.7 ms max) |
| `frt-escape --quick` startup self-check | 49.3 ms median (70.9 ms max) |
| Sandboxed store + app start, open `/db`, direct channel grant, and first query | 72.0 ms median (96.0 ms max) |
| App: load, first live queries, first picture | Not measured |

This is fast enough to start stores and apps on demand. Prepared processes in reserve are worth it only for the [GPU process](frt_ui.md#64-one-gpu-process-for-all-apps).

**Stores** start when an app with a grant opens the database, or when the sync service has a message for it. They end after 2 minutes without an app, a request or a message. The channel of the sync service counts only at its beginning, until the store has said which spaces it has. A store that looks at an invitation, imports the last part of a copy or deletes the rows of a space it has left does not end before that is done.

**The sync service** runs while a space has a second device, or while somebody can still come with an invitation, or while this device joins or leaves a space. If it crashes, it starts again with the same pauses as a store. Whenever it starts, the broker opens each store with such a space once, at most four at a time, because the service saves nothing.

- **The first request** waits for the store. It took 59 ms median and 80 ms at most (40 runs, 1,000 rows): 15 ms for the sandbox, 40 ms for opening and 2.4 ms for the rights.
- **If a store crashes or cannot open,** it starts again at once, then after 1, 2, 4 … 60 s, but only while somebody waits for it. One healthy minute starts the count again. A store that cannot write any more asks for this itself, by ending with code 75.
- **Its apps keep running.** They see the end of their channel, ask for a new one and send the open batch again. It is saved exactly once. This took 90 ms median after the store was killed.
- **A damaged database** is never changed or created again. The reason goes to the log and into the status.

### 6.2 Hiding and freezing

1. The UI service reports that all panes of an app are hidden.
2. The app gets `Suspend` and has 100 ms to save drafts. A hostile app can use this time and no more.
3. When the app answers, or after the 100 ms, the broker freezes its process group. An app that is hidden while it starts gets `Suspend` once it has connected, and is frozen without it after 10 s. An app that answers at once was frozen 0.4 ms after it was hidden, and one that never answers after 107 ms at most. A shown app had its first answer from the store after 0.4 ms. The two short times are medians of 100.

**The loop of the broker never freezes or kills by itself.** Such a write can wait up to 8 ms for the kernel, and no app would get an answer meanwhile. A thread of its own does it, in the same order.

An app with the right to run in the background is not frozen, but gets a small share of the processor.

**Services must never wait for an app,** since it could be frozen at any moment. This is a rule for the [IPC](frt_ipc.md#5-flow-control) and the [store](frt_store.md#5-live-groups).

### 6.3 Limits and ending

| | App | Store | Sync service |
| --- | --- | --- | --- |
| Memory | 1 GiB | 1 GiB | 256 MiB |
| Processes and threads | 64 | 64 | 32 |
| Share of the processor (weight) | 100 visible, 10 in the background | 200 | 50 |

These are starting values. The user can change those of an app: 64 MiB to 16 GiB, 8 to 1,024 threads, and a weight of 1 to 100. The user can also choose how long the live queries of an app [keep their views unread](frt_store.md#55-apps-that-take-nothing), from 1 s to a day. The weight and this time count at once, the others from the next start. An app with a weight below 10 keeps it in the background.

- **Too little memory in the system:** frozen apps end first, one at a time, the one that was hidden longest at the front. This happens when less than 10% is available and processes wait for memory, or when less than 5% is available while something starts or is frozen. If memory runs out within a few seconds, the kernel can be faster. Their state is in tables, so they come back as they were.
- **Over its own limit:** the kernel ends the process. Its memory never goes to the swap (`MemorySwapMax=0`), because the limit does not cover that, and an app could fill it for all programs. The pane shows "Reports has stopped" with a button to start it again.
- **Crashes:** the broker starts the app again at once, with its installed version. A hidden app without the right to run in the background waits until it is shown. After the third crash within a minute, the app stays closed until the user opens it.
- **The UI service** can ask for the state of every app and the reason why it ended, and gets each change as an event.
- **Speed of the disk cannot be limited** by a normal user on this system. Apps write no files, so this concerns only stores. They have limits of their own ([limits per app](frt_store.md#8-limits-per-app)).

### 6.4 If the broker itself fails

In V1, everything ends and starts again. Nothing that was saved is lost, and drafts lose at most their last second. Later, the broker can park its channels in systemd's [file descriptor store](https://systemd.io/FILE_DESCRIPTOR_STORE/) and pick them up after a restart, so apps would not notice.

## 7. Place in the system

The broker is a systemd **user service**. It starts the other processes as transient units in one group, `frt.slice`, so limits, freezing and cleaning up come from systemd and the kernel. Each user of the computer has a broker of their own.

| Option | For | Against | Verdict |
| --- | --- | --- | --- |
| **User service** | No administrator rights. An attacker who takes it over has only the rights of the user | Depends on systemd. No limits for disk speed | Chosen |
| System service | Could use separate user IDs for apps | An error endangers the whole computer | No |
| Flatpak as a base | Mature, has portals for files and devices | Its permissions know apps and folders, not tables, rows and channels. Two permission systems would be shown side by side | No |

## 8. Order of work

Part of steps 1, 3 and 4 of the [runtime design](frt_design_v1.md#13-order-of-work).

| Step | Content | Done when |
| --- | --- | --- |
| **B1** | Start one app and one store in their sandboxes from a fixed configuration | An app without grants reaches nothing but the broker |
| **B2** | Packages, signatures, grants in a file, revoking | Changing one byte of a package prevents its installation. After revoking, every channel derived from the grant is closed |
| **B3** (done, [one limit slightly exceeded](../plans/broker_b3_results.md#decision)) | Freezing, limits, restart after crashes | 20 hidden apps use no processor time. Killing any process leaves the others working |
| **B4** | Prompts and the flow of data | For random sets of grants, the shown paths equal those of a simple, slow reference program |
| **B5** | Channels between apps, passing on, buffers | An app can neither see nor guess which other apps are installed |
| **B6** | Connectors | Redirects, foreign names, internal addresses and wrong certificates are refused in tests with a hostile server |

## 9. Decided

- Every app has a manifest with everything it uses, and the user accepts it before the installation.
- Packages are passed on as files and are always signed.
- An app can reach single outside services through connectors.
- The runtime depends on systemd.

## Appendix A: tests

**Step B3,** measured on 2026-12-27 in the same virtual machine as B2 ([full results](../plans/broker_b3_results.md#h--measurements)):

- **Hidden:** 20 frozen apps on 5 databases, half of them busy loops that ignored `Suspend`, used 0 ns and woke up 0 times in 60 s. The same holds for a broker without a store, and for a damaged database that nobody asks for. In one of 7 runs, a broker woke up once, for an unknown reason.
- **Start** with 50 apps and 5 databases: 32 ms instead of 277 ms in B2, because no store starts. Until the first request is answered: 103 ms.
- **Revoking** while a package of 100 MB is being unpacked: 13 to 15 ms median until the last channel ended, once 11 s when the disk stalled.
- **Killing** any process in each of its states left the others working, and all 20 planted mistakes were found.
- **Honest app:** at most 3.6 ms for an answer while apps are switched, a store is killed or packages are unpacked. With all three at once, 5 of 146,668 answers took more than the limit of 5 ms, at most 6.4 ms, because the app or the broker [waited for a processor](../plans/broker_b3_results.md#why-an-answer-can-take-longer).

**Step B2,** measured on 2026-12-27 in a virtual machine with 6 processors of an i7-1165G7 ([full results](../plans/broker_b2_results.md)). Medians on a quiet disk:

| | Time |
| --- | --- |
| Verify and unpack 100 MB | 125 to 132 ms |
| Verify and unpack 2,000 files of 4 KiB | 148 to 151 ms |
| Check needs and queries in the sandbox | 36 to 41 ms |
| Accept, with a new database | 65 to 86 ms |
| Write the state (50 apps, 5 databases) | 2.3 ms |
| Revoke, until the app sees the end of its last channel | 12 to 24 ms |
| Start with 50 apps and 5 databases, until the first request is answered | 293 ms |

- **Changed packages:** no changed, shortened or extended package was installed, and none left a trace.
- **Crashes:** the broker was killed at every step of installing, updating, removing and revoking. Each operation had happened completely or not at all.
- **Honest app:** at most 3.8 ms for an answer of the broker during installations of 100 MB.
- **Idle:** 0 wakeups in 60 s with 5 installed apps and a grant that expires in one hour.

**Step B1.** Initial probe made on 2026-12-23; step B1 implemented and measured on 2026-12-26 ([full results](../plans/sandbox_broker_b1_results.md)) as a normal user on kernel `7.0.0-56-generic`, systemd `259.9`, bubblewrap `0.11.1`.

- **B1 end-to-end:** `frt-broker` runs `StartupChecks` (including `frt-escape --quick`), launches a sandboxed `frt-store` and sandboxed apps inside `frt.slice` scopes, serves `Broker::RequestDatabase` over `frt-ipc` in one `epoll` thread alongside all `SECCOMP_RET_USER_NOTIF` listener FDs, and cleans up every scope on drop (0 leftover scopes).
- **Startup (release, 40 runs):** `bwrap` + `frt-launch` (no scope) median 8.36 ms; full `systemd-run --user --scope` + `bwrap` + `frt-launch` + listener handoff median 48.84 ms (max 74.74 ms); `frt-escape --quick` median 49.29 ms (max 70.91 ms); sandboxed `frt-store` + app start, open, direct grant, and first query median 72.04 ms (max 96.04 ms).
- **Idle wakeups (60 s):** broker + 1 idle app + 1 idle store (15 total threads) recorded **0 wakeups and 0 ns CPU**.
- **Refused-syscall flooder:** flooder stopped automatically at 1,001 refused calls while honest app kept 34 µs median / 58 µs p95 / 3.75 ms max broker reply latency.
- **Limits & freezing:** `MemoryMax`, `TasksMax`, `CPUWeight`, and writable `cgroup.freeze` verified without root; `io` controller is unavailable to normal users.
- **Limiting addresses:** `IPAddressDeny=any` on a user unit had no effect. A request to a server on the same computer still succeeded.

**Not tested yet:** power failures, prompts, data-flow graph, app-to-app channels, connectors, and the systemd file descriptor store.
