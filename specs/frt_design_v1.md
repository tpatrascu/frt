# FRT: application runtime design, V1

**Status:** draft for discussion, twelfth revision, 2026-12-24. Nothing is implemented.
**Details:** one document per component, listed in [1.4](#14-documents). This one explains the whole and the reasons. The others say how each part works.
**Based on:** your answers in [1.1](#11-what-is-decided), the specifications in `../fdb/specs`, and measurements made for this document at fdb commit `1be4416` ([appendix A](#appendix-a-measurements-and-tests)).
**Builds on:** fdb's [Z-set ingestion](../../fdb/specs/zset_ingestion.md), which is implemented since commit `0f5f564` ([12.1](#121-what-the-design-uses-from-z-set-ingestion)).
**Also builds on:** fdb's [users and permissions](../../fdb/specs/users_permissions.md), which are complete at commit `7017bb2` ([12.2](#122-what-the-design-needs-from-users-and-permissions)).
**New in this revision:** fdb has the [improvements for FRT](../../fdb/specs/frt_improvements.md) FI-1 to FI-12 at commit `867cf71`. The split of fdb (FI-13) is built and checked since 2026-12-25, so step 1 can begin with views in the app ([12.3](#123-improvements-for-frt)). Nothing was measured again for this document.
**Changed on 2026-12-29:** moving the home, and when log entries are deleted ([11.5](#115-ordered-changes)), after the [decisions for Y4](../plans/sync_y4_plan.md#4-decisions).
**Changed on 2026-12-26:** how the store follows live queries ([9.4](#94-where-dbsp-runs)), and who needs a key ([7.3](#73-the-data-structure-apps-use)), after the decisions D1 to D4 of the [plan for live queries](../plans/store_s2_plan.md#4-decisions-and-one-change-in-fdb).
**Waiting on you:** nothing. Your decisions are in [section 1.1](#11-what-is-decided).

## 1. Summary

FRT runs untrusted apps that share data between the members of a team. Each app is a sandboxed process that starts with nothing: no files, no network, no database, no other apps. Everything it can use is a **capability**, a channel to one specific object with fixed rights, handed out by a broker. Inside a database, fdb itself checks every read and write against the rights of the app.

Think of the data as **one large database that everybody shares**. No device holds all of it. Each user's device holds the part that this user may see, like a materialized view of the whole ([11.1](#111-one-database-seen-in-parts)). It is stored in normalized form, with all data of one kind, such as tasks, in one **database** per device. A **space** is a set of rows in it that is shared with the same people, such as a project. If Ana and Bob work on the same project, both devices have a copy of its rows, next to the private rows of their owner. Query results and changes reach the app through shared memory that it can only read. Edits are committed on the device first and synchronized afterwards, and the user always sees how far a change has come.

### 1.1 What is decided

| Topic | Decision (yours) | What it changed in this revision |
| --- | --- | --- |
| Apps | May be hostile | Apps never open the GPU themselves, cannot pass on file handles, and need an extra right for SQL that is not part of their package. The sandbox comes first in the work plan |
| Access | Database, OS resources and other apps only through capabilities | New [section 3](#3-capabilities) and [section 4](#4-access-to-data) |
| Consent | Every app has a **manifest** with all its permissions and the data of other apps it uses. The user accepts it before the installation. Private data and write access to a shared space are allowed together, and the page shows what could reach whom | [Broker](frt_broker.md#32-installing-and-updating) |
| Apps to apps | Can send each other messages | New [section 5.4](#54-messages-between-apps) |
| Network | None for apps, neither internet nor internal. One named outside service can be allowed through a **connector** | [Section 3.3](#33-no-network) |
| Purpose | Federated apps that share data with other users. 2PC is the exception: V1 has it only for joint approval | Every space can be shared. [Section 11](#11-federation) is rebuilt around this |
| Peers | A team, also with hundreds of people in one space | Teammates' devices are trusted to act for their owner only |
| "Synced" | Both meanings, for different purposes | Two separate states, "Confirmed" and "Received by everyone" ([11.2](#112-four-levels-of-done)) |
| IPC | Something like Mojo, Linux only, with our own message format | Own transport ([5.3](#53-the-transport)) and own format ([IPC](frt_ipc.md#32-our-own-format)) |
| Users and permissions | Implemented in fdb. A user there is an app, never a person | fdb checks what each app may do. What each person may do is checked by the store ([4.2](#42-apps-people-and-their-rights)) |
| Several apps, one database | Possible, each with access to a part of it | [Section 4.3](#43-several-apps-on-one-database) |
| Model | One database for everybody, of which each user has a partial view | [Section 11.1](#111-one-database-seen-in-parts) |
| Synchronization | Several algorithms, such as CRDTs, in the runtime or in the app | An own layer between mailbox and tables ([11.3](#113-three-layers)) |
| Storage | Normalized as far as possible. One database per group of related apps | One database for all projects instead of one each ([4.1](#41-one-database-many-spaces)) |
| Federation | Everything must always work between the devices alone, without any server | No app and no feature may depend on a server |
| Connections | The team works in one network and in different places. Devices connect directly through `iroh`, without its public servers, or through a relay the team runs | [Sync](frt_sync.md#53-finding-and-connecting) |
| Server | Completely optional, in two forms: a third party that only forwards messages, or a server that holds the whole database. You offer the first kind for many teams. The second kind is run by the team itself, and only for spaces whose owner chooses it | [11.8](#118-server-for-the-mailbox) and [11.9](#119-server-with-the-whole-database) |
| User interface | One or more windows with tabs and split views, like a terminal, with controls and 3D graphics mixed. Toolkit in retained mode, updated by live queries. 3D mainly for models and data, also for games. Each app has its own GPU process, and existing 3D programs do not have to run | Own document: [user interface](frt_ui.md) |
| Application state | Shared memory with query results is read-only for apps. Each app also has writable **staging areas**. Nothing in them is saved until the app commits, and then everything is saved as one transaction | [Section 7.1](#71-why-the-app-should-not-write-its-state-in-shared-memory), [section 10](#10-writes-from-the-ui) |
| Writes | Changes by key and normal SQL (`INSERT`, `UPDATE`, `DELETE`). Z-sets stay inside the store | [Section 10](#10-writes-from-the-ui) |
| Versions | All members of a space use the same version of its tables. Until they update, others can only read | [Store](frt_store.md#71-one-schema-version-per-space) |
| Systems | Linux with systemd. Ubuntu 26.04 first. Fedora, Debian and Arch are tested before the first public release | [Sandbox](frt_sandbox.md#6-how-it-is-built) |
| App authors | Your team and outside developers, in Rust | Stable interfaces from the first release on ([app library](frt_app.md#91-developers-outside-the-team)) |
| First app | Shared data with a 3D view next to it. A click in one selects in the other | [Section 13](#13-order-of-work), step 3 |
| Table size | Ten million rows and more | Large tables have their own rules ([store](frt_store.md#43-tables-with-ten-million-rows)). Other values I test with: 100 commits per second, 20 open apps, 10 open databases |
| Models | Many GB each and of any kind, including raw data | Objects made of parts. The runtime knows only bytes ([store](frt_store.md#9-large-objects)) |
| Style | General building blocks instead of special features | [Section 1.3](#13-building-blocks) |

### 1.2 Where I differ from your sketch

| Your idea | Proposal | Main reason |
| --- | --- | --- |
| App edits its state in shared memory and fdb picks up the changes. *Decided* | The app edits a staging area in shared memory and commits it explicitly. Query results are read-only | fdb cannot see where an edit ends, and must copy the bytes into its WAL and pages anyway ([7.1](#71-why-the-app-should-not-write-its-state-in-shared-memory)) |
| Write Z-sets into fdb. *Decided* | Yes, inside the store. Apps write SQL or changes by key, and the store turns them into Z-sets | A Z-set conflicts when any visible column changed, and does not carry what the user intended ([10](#10-writes-from-the-ui)) |
| 2PC between peers. *Decided* | 2PC only for joint approval. Changes across two spaces come later | Under 2PC nothing is saved until everyone agrees, so "saved but not synced" cannot exist |
| DBSP in the SQL client. *Decided* | As you wanted, from the start. It runs in both places: next to fdb for saved data, in the app for filters, search and staged changes | Views next to fdb work on the saved tables, with all rows that the app may read. Views in the app cost no message and no commit ([9.4](#94-where-dbsp-runs)) |

### 1.3 Building blocks

The runtime has nine concepts. Everything else is a combination of them.

| Block | What it is |
| --- | --- |
| **Process** | A sandbox that starts with nothing |
| **Capability** | The right to use one object. It can be narrowed and revoked, never widened |
| **Channel** | Typed messages between two processes |
| **Mailbox** | Messages to the other members of a space, stored until they are delivered |
| **Buffer** | Shared memory that is read-only once handed over |
| **Database** | All data of one kind on this device, in normalized tables, with the rights of each app. One fdb database |
| **Space** | A set of rows in a database that is shared with the same people. Has members, whose copies are kept in agreement by an algorithm |
| **Live query** | A result, followed by its changes |
| **Change batch** | Keyed changes with preconditions, applied completely or not at all |

| Feature | Combination |
| --- | --- |
| Plugin, report tool, importer | A process with fewer rights in a database that another app also uses |
| Drafts and settings | A space with one member |
| Sharing with the team | A space with more members |
| CRDT or another algorithm in an app | A live query on the inbox and change batches that also write to the outbox |
| "My tasks in all projects" | An ordinary query, since all projects are in one database |
| Free-form reports | The right to send own queries, or for heavy ones a second database filled from the first ([4.4](#44-derived-databases)) |
| List on the screen | A live query bound to widgets |
| Undo | The reversed change batch |
| Server that offers search | One more member of the space |

The runtime does not know what a plugin or a main app is. If a new feature cannot be built from these blocks, first check whether a block is too narrow before adding another one.

### 1.4 Documents

| Document | Content |
| --- | --- |
| [Broker](frt_broker.md) | Packages, grants, flow of data, starting and freezing processes |
| [Sandbox](frt_sandbox.md) | What each process is locked into, allowed system calls, the program that tries to break out |
| [IPC](frt_ipc.md) | Channels, message format, flow control, shared memory |
| [Store](frt_store.md) | Rights, registered queries, live groups, writing, schemas, large objects |
| [App library](frt_app.md) | Queries, `LiveTable`, commands, drafts, testing |
| [User interface](frt_ui.md) | Window, toolkit, staging of changes, layers, GPU |
| [Synchronization](frt_sync.md) | Keys, exchange between devices, ordered changes, merging, joining |
| [Optional servers](frt_server.md) | Mailbox server and server with the whole database |

## 2. Processes

```mermaid
flowchart LR
    subgraph untrusted["Untrusted, no network"]
        A1["App 1"]
        A2["App 2"]
    end
    B["Broker<br/>starts apps, grants capabilities"]
    S1["Store<br/>database Tasks"]
    S2["Store<br/>database Notes"]
    U["UI service<br/>windows, input, prompts"]
    N["Sync service<br/>network, for spaces"]
    K["Connector<br/>network, one outside service"]
    O["Outside service"]
    P["Teammates / mailbox server"]
    B -. "creates all channels" .-> A1
    B -.-> A2
    A1 <--> A2
    A1 <--> S1
    A2 <--> S1
    A2 <--> S2
    A1 <--> U
    A2 <--> U
    S1 <--> N
    S2 <--> N
    N <--> P
    A2 <--> K
    K <--> O
```

| Process | Task | Holds | Does not hold |
| --- | --- | --- | --- |
| **Broker** | Starts apps, creates channels, stores all grants except the rights inside databases | Full user rights. Kept small, parses no app data beyond short messages | Network |
| **Store** | One per open database. Runs fdb, which checks all rights, plus the algorithms and the outbox | The directory of its own database | Other databases, network, display |
| **UI service** | The window with its tabs and panes, input, clipboard, permission prompts, synchronization status | Display connection | Databases, network |
| **Sync service** | Moves signed, encrypted messages | Network | Databases, content of messages |
| **Connector** | One per app and outside service that the user has allowed. Sends the app's requests to that one server ([3.3](#33-no-network)) | Network, the login for that service | Databases, files, display |
| **GPU process** | One per app that may use 3D. Checks and runs its WebGPU commands ([UI document](frt_ui.md#6-secure-use-of-the-gpu)) | The GPU | Everything else |
| **App** | Everything else | Only the channels it was given | |

After setup the broker is out of the way: apps talk to stores and to each other directly.

One process per database has a price. With fdb's defaults I measured about 20 MiB each, and 27 ms to start, open, query and close a small database. Stores should therefore start on demand and stop when unused. In return, a crash or a hostile query affects one database only.

## 3. Capabilities

Details: [broker](frt_broker.md) for grants, [sandbox](frt_sandbox.md) for enforcement.

### 3.1 Rules

A capability is a channel endpoint to one object, with rights fixed when it was created. Holding it *is* the permission. Objects have no global names, so an app cannot even ask for something it was not given.

1. **Only the broker creates capabilities**, from three sources: a grant at installation, a user action such as picking a file, or an existing grant that is narrowed.
2. **Rights can only shrink** when a capability is derived from another.
3. **Apps cannot pass capabilities on by themselves.** An app asks the broker, and the grant must allow it. The kernel enforces this: apps can receive file handles but not send them. I tested this with a system-call filter, and the store can still take over an app's large buffers without a copy ([6.3](#63-how-many-copies-remain)).
4. **Revoking** a capability also ends everything derived from it. For a database, the store removes the rights in fdb and closes the app's sessions. Data that the app has already read cannot be taken back.
5. **Grants are stored and visible.** Rights to data are stored only in the database they belong to, everything else in the broker. The user can see for each app what it may reach, and for each database and space which apps reach it.

### 3.2 Resources

| Resource | What is granted | Enforced by |
| --- | --- | --- |
| Database | Reading given tables, columns and rows, changing given columns, adding own tables, in all spaces or in chosen ones. Never more than the person who uses the app may do | fdb for the app, the store for the person |
| Another app | Sending to one interface of one app | Broker, by creating the channel or not |
| File | One file that the user picked, for reading or writing | Broker passes the open handle |
| Window and input | Its own surface. Input only while focused | UI service |
| 3D graphics | WebGPU commands to a GPU process of its own. Off by default | GPU process and UI service |
| Clipboard | Reading only when the user pastes | UI service |
| Notifications, sound, camera, microphone, devices | Each on its own, off by default | A service per kind, added when needed |
| Creating code at run time (JIT) | Off by default | Sandbox launcher |
| Running in the background | Off by default. The broker freezes hidden apps | Broker, with cgroups |
| CPU, memory, processes, disk | Always limited | cgroups and store quotas |
| Outside service | Requests to one named server. Off by default | Connector |
| Network | Does not exist | [3.3](#33-no-network) |

Folders are left out of V1. They need `openat` in the app, and with it careful path checks.

### 3.3 No network

Three independent layers, because a single mistake would undo everything:

1. **No interfaces.** The app runs in its own network namespace. It contains at most a loopback interface that leads nowhere.
2. **No sockets.** The system-call filter refuses `socket`, `connect`, `sendmsg` and `io_uring`. In my test this blocked IPv4, IPv6, Unix, netlink and vsock sockets, while the inherited channels kept working.
3. **No service acts for the app**, except a connector that the user has allowed. No interface accepts a host, address or complete URL. The sync service connects only to devices of members and to the configured server, so an app cannot use it to reach the internal network.

**Connectors.** Some apps need one outside service, such as a calendar server. The user can allow exactly that one. The app still has no network. It sends requests to a connector, a separate process of the runtime that knows one server and refuses everything else ([details](frt_broker.md#45-connectors-to-outside-services)). This is a real way out for data: whatever the app may read, it can send to that server. The prompt says so, and the check of [data flow](frt_broker.md#44-where-data-can-flow) includes it.

Opening a link in a browser would also be a way out, since the address can carry data. V1 does not offer it. If it is added, the user must see and confirm the full address.

### 3.4 Sandbox

Namespaces, a system-call allowlist, Landlock, cgroups and `no_new_privs`, all together. An app cannot execute other programs and sees no `/proc` and no home directory. On this machine (kernel 7.0):

- **All of this works without administrator rights.** Ubuntu forbids normal users to create such namespaces directly, which made me assume that the broker needs a system service. But it ships a permission for `bubblewrap`. With it, an ordinary Rust program ran under an allowlist of 54 calls, and 26 attempts to break out failed ([tests](frt_sandbox.md#appendix-a-tests)).
- Landlock is at ABI 8, which cannot restrict named Unix sockets or UDP. The three layers above cover both.

### 3.5 What a hostile app can still do

- **Pass on what it may read.** If it can read space A and write to space B, the members of B can get data from A. The same holds for an app it is connected to. The broker must show this reach when a grant is made: "This app can read *Private notes* and write to *Project X*, which 5 people see."
- **Damage data it may write.** Every change records the user, the device and the app, so all changes of one app can be found and undone.
- **Lie in its own window.** Prompts and synchronization status are therefore drawn by the UI service, outside the app's area.
- **Signal to a cooperating app** through CPU load or timing. V1 does not prevent this.
- **Attack the kernel** through the calls that remain allowed. The next stronger step would be a small virtual machine per app.

## 4. Access to data

Details: [store](frt_store.md).

### 4.1 One database, many spaces

Each **group of related apps** has one database per device. A group is not a feature of its own: one app [defines the database](frt_broker.md#31-content) in its manifest, and others ask to use it. An app nobody shares data with, such as a game, has its own. Queries across groups need a [derived database](#44-derived-databases). Ana's database "Tasks" holds her private tasks and those of every project she takes part in. Each row has a `space` column that names the **one** space it belongs to.

This replaces my earlier choice of one database per space. There, people or labels used in several projects would have been stored again in each of them, and no query could have covered two projects.

**Rules for normalized data**

- **Every fact is in one row.** Other rows refer to it by its key and join it in the query.
- **Data that several projects use gets its own space.** People and labels belong in a space "Team" that all members have. The tasks in "Project X" only refer to them.
- **Sharing moves rows, it does not copy them.** When Ana shares a private list, its rows change to the new space.
- **The primary key and every unique index start with `space`.** Otherwise a row that only Ana can see could decide whether a shared change is accepted, and devices would end up with different data.
- **A reference may lead nowhere** if it points to a space in which the reader is not a member. Apps have to expect that.

**What still exists more than once**

| Copy | Why | Kept in agreement by |
| --- | --- | --- |
| One per device | Works offline, and reads need no network | The algorithm of the table ([11.3](#113-three-layers)) |
| Log and outbox | Needed until everybody has received a change, then deleted | The same transaction as the data |
| Views and indexes | Speed. Can be rebuilt at any time | fdb |
| Derived database | Only for heavy reports and secrets, can be deleted ([4.4](#44-derived-databases)) | fdb |

Nobody edits the last three directly, so they cannot contradict the data.

**Separation inside a database** is the task of fdb's users and permissions. Views alone are not enough for it. When I tested a view that filters rows, at a commit without permissions:

- Its rows did not leak in any of eleven attempts to provoke an error that depends on a hidden row. Later tests did find two ways, one for views that use a second table and one for queries with more than 16 conditions. Both are closed for apps ([12.2](#122-what-the-design-needs-from-users-and-permissions)).
- But `EXPLAIN ANALYZE` reported `rows_scanned=1` when a hidden row matched a guess and `0` when not. A duplicate key error reveals hidden rows too, and `SHOW TABLES` lists everything.
- One query kept 7.7 of 8 cores busy until I killed it.

Rights solve the second point, except that a key can still turn out to be taken. They do not stop the last one, so limits on time and memory are still needed. Data that must stay secret from an app belongs in **another database**, run by another process. Passwords and tasks should never share one.

### 4.2 Apps, people and their rights

Two questions are kept apart, because different parts of the system answer them:

| | What may this **app** do? | What may this **person** do? |
| --- | --- | --- |
| Example | "Reports" may read tasks and tick them off | Bob may only read "Project X" |
| Stored as | Rights in fdb, from the grant that was approved on this device | A role in the table `members`: reader, writer or owner, per space |
| Checked by | fdb, on every read and write | The store, on every change |
| On other devices | Can differ, never synchronized | The same everywhere |

**In fdb, a user is an app.** People are not users of the database, only rows in it. Everywhere else in this document, "user" means a person.

A change must pass both checks. If Ana is a reader in "Project X", the store refuses every change there, whatever the grant of the app says. Reading needs no check of the person, because Ana's device only holds rows that she may see.

**This does not replace capabilities.** The store opens the session and sets the app as its user. The app only gets the channel to it. There is no login, and an app can neither choose a name nor change it. So the capability decides *who* gets a session, and fdb decides *what* the session can do.

The user approves a grant in this form:

```text
grant "Reports" on database "Tasks", space "Project X":      // or: all spaces
    read    tasks(space, id, title, done, due) where not archived
            lists(space, id, name)
    change  tasks: update(done)
    own queries: no
    limits  2 s and 64 MiB per query, 3 indexes
    may pass on: no        expires: 2027-01-31
```

The store turns the `read` and `change` lines into rights in fdb:

```sql
CREATE USER reports;
GRANT SELECT (space, id, title, done, due), UPDATE (done) ON tasks TO reports
    WHERE space = 'Project X' AND NOT archived;
GRANT SELECT (space, id, name) ON lists TO reports
    WHERE space = 'Project X';
GRANT CREATE VIEW ON DATABASE TO reports;     -- every app with live queries needs this
```

The last line is there because the store follows a live query with a view, and a view shows what its creator may read. So the store creates it as the app ([store](frt_store.md#42-one-view-for-many-parameters)). The app itself never sends `CREATE VIEW`.

When the app is removed, `DROP USER` deletes its rights and views. Its tables stay. If another app has a view on one of its views, fdb refuses, so the store removes that one first.

**Queries are registered.** An app's package contains its queries. The store prepares each one at installation in a session of that app, and fdb refuses it if a table or column is not allowed. At run time the app sends only a query number and typed parameters. This is no longer needed to protect the data, but it still has two advantages: a hostile app cannot attack fdb's parser and optimizer, and the form of each query is known before it runs.

**Own queries** are a separate right, off by default. With it, an app can send any single `SELECT`. fdb checks it like every other query, and the limits of the session apply. `EXPLAIN`, `SHOW`, `SET` and DDL are never available to apps. **The store makes sure of that** by allowing only the kind `Query` in fdb ([store](frt_store.md#3-sessions-and-rights)). Without this setting, fdb accepts more from an app: also `SHOW TABLES`, `COMMIT`, `CREATE VIEW` and writes within its rights. Writes sent this way would avoid the role check and the outbox.

**Indexes come from the apps that need them.** Next to its queries, a package lists the indexes they need, such as `tasks(due)`. There are two kinds:

| | Unique index | Ordinary index |
| --- | --- | --- |
| Purpose | A rule: no two rows with the same value | Speed only |
| Belongs to | The schema of the database | The apps on this device that asked for it |
| On other devices | The same everywhere | Can differ, never synchronized |
| Removed | With a schema change | When the last app that needs it is gone |

Apps that need the same index share it. An app can only ask for columns it may read. Because every index makes each write to the table slower, also for other apps, the grant limits their number.

**Indexes are created as early as possible.** fdb lets others write while it builds an index, but on a large table this takes time, and the log cannot be shortened until it is done:

- **New database:** together with the empty tables. Nobody waits.
- **New space** in an existing database: the indexes are already there when its rows arrive.
- **Derived database:** right after the first load, before it is opened for use. Nobody waits here either. The subscription creates the tables itself, so the indexes cannot come first, but the total time is about the same.
- **Database already in use**, when an app is added later: while others go on writing. Before the improvements, this took about 0.4 s for 100,000 rows and 10 s for a million ([appendix A](#appendix-a-measurements-and-tests)). For large tables, the store should still wait until the user is idle, or the app gets a derived database.

**Writes** arrive only as change batches ([section 10](#10-writes-from-the-ui)). The store checks the role of the person in every space that the change touches, then applies it with `apply_zset` as the app. fdb refuses rows and columns that the app may not change, keeps the values of columns the app cannot see, and never reports them in a conflict. To change rows of a table, an app must be able to read its primary key.

**What rights do not cover**

- **Hints.** An app could still learn something from response times, or from inserting a key that a hidden row already has. It can only try keys that it may insert, and all keys begin with `space`. For real secrets, use a separate or [derived database](#44-derived-databases).
- **Writing can show more.** If an app may read a view and also change a column that the view filters by, it can bring rows into the view and read them there. Each right alone is respected. fdb advises not to grant this if the view is meant to hide those rows.
- **Mistakes in fdb.** Its checks now stand alone between an app and the rest of the database. Attempts to get around them belong in fdb's own tests.
- **Other devices.** The rights of an app apply on this device only. What a teammate may change is checked by every device itself ([11.1](#111-one-database-seen-in-parts)).

### 4.3 Several apps on one database

Any number of apps can use the same database, each with its own rights and its own limits. A plugin that makes reports is one case, an importer or a second user interface are others.

- **Data belongs to the database, not to an app.** Removing the app that created a table does not remove the data.
- **The user grants access**, for one app and one database at a time, for all spaces or chosen ones. An app can also pass on a narrower copy of its own capability, if its grant allows that ([5.4](#54-messages-between-apps)).
- **Schemas become a contract.** Other apps depend on the tables they read. A new schema version can break them, so the runtime checks this before a space [switches](frt_store.md#71-one-schema-version-per-space). An app can also publish a view under a name. Others need only the right to the view, not to the tables behind it, so these can change.
- **Own tables.** An app can add tables if it has that right. Otherwise it keeps its own data in a database of its own. Only its creator, the app that defined it, can change its schema. If that app is removed, the table belongs to the store.
- **Everybody sees changes.** A change by one app reaches the others through their live queries. No messages between the apps are needed.
- **Limits per app.** fdb can limit threads and memory per session, cancel every kind of statement, and limit the memory and time that the live queries of an app use together. The store sets these limits, and decides when a statement has run too long ([store](frt_store.md#8-limits-per-app)).

### 4.4 Derived databases

A derived database is filled by live queries on one or more other databases. With rights in fdb, few apps need one. Its content is read-only and follows the originals with a short delay. It is for three cases:

- **Heavy reports.** The right to send own queries is enough for small ones. A heavy report should run in another process, where it cannot use up the memory or processor share of the original.
- **Queries across databases**, such as tasks together with a calendar.
- **Real secrets.** Rows that were left out are not there, so response times cannot give them away.

It is filled with the rights of the app it was made for, so it cannot contain more than this app may read. It stays on the device, and no other app can use it. The cost is a second copy of the selected data and one more store process.

It uses one or more [subscriptions](../../fdb/specs/zset_ingestion.md) to the other databases. fdb brings the first load, following the source commit by commit, restart after a crash and write protection of the copied tables. The runtime adds a `ReplicationSource` that sends fdb's frames through a channel. The rules that follow from the specification:

- **Tables or views.** Copies with all columns use the scope `Tables`, with an optional row condition. Leaving out columns, or copying a join, needs a materialized view in the source and the scope `View`. If the app may read only some columns of a table, fdb refuses the scope `Tables`.
- **Consistency.** All tables of one subscription show the same source commit. Each view needs its own subscription, and so does each source database. They can be some commits apart. A report that needs an exact match should use the scope `Tables` or one joined view.
- **Own indexes and views.** The copy starts with primary keys only. The app adds the ordinary indexes and views that its reports need, also later and without slowing down the original. Unique indexes are not possible while the subscription runs.
- **Revoking.** Once the right to a copied table changes, also to a larger one, fdb ends the subscription with `RightsChanged`. The copy stays as it is. The store removes it with `drop_subscription` and `OnDrop::Drop`, and creates it again if the app may still have one.
- **Unused copies are deleted**, because the source has to keep its history for each subscriber up to a limit. A derived database can always be built again.
- **No disk sync per commit.** For the same reason it can run with `sync_on_commit = false`. fdb still syncs before it acknowledges, so nothing is lost for good.

## 5. IPC and serialization

Details for this section and the next: [IPC](frt_ipc.md).

### 5.1 Two separate paths

| | Control messages | Data |
| --- | --- | --- |
| Content | "run query 7", "version 812 is ready", handles | Column values, images |
| Size | Tens to hundreds of bytes | Kilobytes to megabytes |
| Encoding | Generated from an interface definition | None. The Arrow memory layout is the format |
| Copies | One, on purpose, so that the sender cannot change the message after it was checked | See [6.3](#63-how-many-copies-remain) |

Mojo works the same way: it copies each message before parsing it and passes handles to shared memory for large data. Zero copy therefore never depended on using Mojo.

### 5.2 How to "serialize" the data

You do not. Arrow columns are flat buffers without pointers. fdb's strings are 16-byte Arrow views that hold a buffer number and an offset, so they mean the same in every process. The store writes the buffers into shared memory and sends a small description of where they are:

```text
BatchDesc  { schema_id, rows, weights: BufferRef?, columns: [ColumnDesc] }
ColumnDesc { type, null_count, buffers: [BufferRef], children: [ColumnDesc] }
BufferRef  { region, offset, length }
```

The app maps the region once and builds Arrow arrays over it with `Buffer::from_custom_allocation`. Two existing formats do not fit as well: the Arrow C Data Interface contains raw pointers and works only inside one process, and the Arrow IPC writer first builds the whole message on the heap, which adds a copy.

### 5.3 The transport

An own transport over Unix sockets (`SOCK_SEQPACKET`) with `memfd` for data. It keeps what makes Mojo good: typed interfaces, an endpoint is the permission, and the other side learns when a process dies. One difference is deliberate: services can send endpoints inside messages, apps cannot.

Chromium's own Mojo is out, because its core no longer supports use outside Chromium. The crate `mojo-rs` exists, but all three releases are from one day in August 2026 and I have not reviewed it.

A round trip takes about 8 µs back to back, and 25 to 35 µs (p99 below 0.2 ms) when both processes were idle, as they are in a UI.

```text
interface Database {
  Query(query, params) -> stream of BatchDesc
  Select(sql, params) -> stream of BatchDesc      // only with the right to send own queries, not built
  Release([BatchId])
  Submit(session, number, steps) -> Committed(version) | Conflict(rows) | Rejected(reason)
  Preview(steps) -> Changes(rows) | Conflict(rows) | Rejected(reason)
}
interface LiveGroup {               // one per app and database. Its live queries move forward together
  Add(query, params) -> LiveId
  Change(LiveId, params); Remove(LiveId)
  Take(released: [BatchId]) -> Bundle   // everything since the last Take, merged
  event Changed()                   // sent once, then silence until the next Take
}
// Both also send the app the regions with their rows: Region(id, handle, size), RegionGone(id)
Bundle { version, parts: [LiveId, Snapshot | More | Delta | Ended(answer), BatchDesc], more }
                                    // Snapshot: drop your copy. Delta: signed rows
```

**The broker makes both channels** when the app asks for a database. At first, `Database` was to have a method that opens a `LiveGroup`. But then the store would have to make channels, which its [sandbox](frt_sandbox.md) forbids. The exact definition is in [`store.frt`](../crates/frt-store/interfaces/store.frt).

### 5.4 Messages between apps

An app declares in its package which interfaces it **provides** and which it **wants**.

1. **Connecting.** The app asks the broker for "something that provides `share.Receive`". Either a stored grant decides, or the user picks from a list drawn by the UI service. The app never learns which other apps exist.
2. **Talking.** The broker creates the channel and steps aside. Messages go directly from app to app.
3. **Identity.** The broker tells each side which app is at the other end. A name inside a message proves nothing.
4. **Large data without copying.** The sender fills a buffer that it got from the broker. On sending, the broker locks the buffer against changes and gives the receiver a read-only handle.
5. **Passing on access.** An app can ask the broker to give the other app a narrower copy of a capability, if its own grant allows that.
6. **Flooding.** Queues are limited, and a full queue is reported to the sender. Messages to a hidden, frozen app wait and do not wake it.

The receiver must treat every message as hostile. The generated code checks types and sizes, the app must check the meaning.

**Between users**, the same interfaces work through a space: an app can send a message to the same app on the devices of other members. There are two kinds. Fleeting messages are not stored and may be lost, which suits "Ana is typing" or shared cursors. Messages that must arrive go through the [mailbox](#114-mailbox). An app can only reach members of spaces it may write to, so this opens no new way out.

## 6. Shared memory for results

### 6.1 Rules

1. The store creates each region as a `memfd`, maps it writable, then seals it against resizing and new writable mappings (`F_SEAL_FUTURE_WRITE`). I tested this: another process cannot map it writable or write to it, and does see later writes by the store.
2. A published batch never changes. New data goes to unused space.
3. A region belongs to one app and one set of rights. If the rights change, the app gets a new region. Regions are never reused for another app.
4. The app reports each batch it no longer needs, and the space is reused. The store never waits for an app. If an app holds too much, it gets a new snapshot instead of changes. A wrong report harms only the app itself.
5. Wakeups come only from messages. Nobody polls shared memory.

### 6.2 Why not map fdb's buffer pool

It looks like the ultimate zero copy but cannot work. Pages contain deleted and uncommitted rows and columns the app may not see. fdb also changes pages in place when no scan holds them, and it could not see that another process is reading.

### 6.3 How many copies remain

| Step | V1 | Later |
| --- | --- | --- |
| Page to visible rows | 1, already done by fdb today | Same copy, written straight into the region |
| Result to region | 1 | 0 |
| Region to app code | 0, the app borrows `&str` and numbers | 0 |
| Drawn pixels to the compositor | 0, same memory | 0 |
| Large data from the app to a store or another app | 0 | 0 |

The copy in V1 is cheap: 64 KiB takes about 6 µs and 1 MiB about 0.1 ms. I would remove it only once a profile shows that it matters. It needs a new output stage in fdb, since Arrow kernels allocate on the normal heap.

**Large data from an app**, such as a pasted image, works like this. The service creates the buffer, the app fills it and unmaps it, and the service seals it against all writes. The kernel then guarantees that it cannot change, so it can be checked and used in place. I tested that the app's later writes fail.

## 7. Application state

Details for this section and the next: [app library](frt_app.md).

### 7.1 Why the app should not write its state in shared memory

- **No transaction boundary.** If a user action changes three fields, fdb cannot tell when the third is done. Finding changes would need polling, comparing or page-fault tracking, and all of them cost energy.
- **No copy saved.** The data must be copied before it is checked, because a hostile app could still change it. It then goes to the WAL and into a page.
- **Crashes leave damage.** Ordinary memory disappears with the process. Half-written shared state would survive.
- **No way back.** When a change is rejected later, the old value is needed. Editing in place destroyed it.
- **It fits Rust badly.** `String`, `Vec` and `HashMap` contain pointers and cannot live there. Ordinary writes also race with the reader in the other process, so every field would need atomics.

**What the app may write is a staging area.** It is a piece of shared memory that belongs to the app alone, for example for a form, a drawing or a drag. fdb does not look at it until the app commits. The store then copies the content once, checks the copy and applies it as one transaction. This avoids the problems above: the commit is the boundary, the saved data is untouched until then, and a rejected commit leaves both the old data and the staged changes.

One-way flow for query results keeps the benefit you were after: the app reads its state without copying it. The store can also keep the regions when an app dies, so that a restart shows data at once.

### 7.2 Four kinds of state

| Kind | Examples | Where | When it is committed |
| --- | --- | --- | --- |
| Shared | Documents, tasks, messages | A shared space | At each user action |
| Draft | Half-written text | The app's private space | After a short typing pause, on losing focus and on suspend |
| Session | Open tabs, scroll position, selection | The app's private space | Same as drafts |
| Frame | Hover, drag position, animation, IME composition | App memory | Never |

A crash or power failure may cost about the last second of a draft. Confirmed changes are never lost.

Rule of thumb: if losing it in a crash would annoy the user, it belongs in a table. If it changes every frame, it does not.

Drafts and session state are in the same database as the rest, so each write costs a disk sync. Since they are collected over a typing pause, that is rare enough. An app that writes more often can get a small database of its own, opened with fdb's `sync_on_commit = false`.

### 7.3 The data structure apps use

A raw Arrow batch is a poor interface for an app. Apps need "the row with this key", "the row at position 40" and "what changed". I propose one keyed collection type:

```rust
struct LiveTable<R: Row> {
    chunks:  Vec<Chunk>,                   // Arrow columns in read-only shared memory
    by_key:  HashMap<R::Key, RowRef>,      // key -> (chunk, row)
    order:   CountedBTree<SortKey, R::Key>,// position <-> key in O(log n)
    version: Version,
}
```

- **Values stay in shared memory.** Only the two indexes are in app memory.
- **Row access is generated from the schema.** `row.title()` returns a `&str` into shared memory. The code looks like using structs, although the storage is columns.
- **A change** adds a small chunk and redirects the keys. When most of a chunk is dead, the app copies the live rows out and releases it.
- **Rows of several spaces** can be in one `LiveTable`, since the space is part of the key.

**Should fdb write rows as structs instead?** Reading one record would touch fewer cache lines, but only about 50 rows are visible at a time, so the gain is some microseconds. Columns come out of fdb without conversion, and later client-side DBSP operators take the same format. I would stay with Arrow.

Two consequences for schemas:

- **Every subscription needs a key.** fdb's view changes contain no row ID. An update arrives as `-1 old row, +1 new row`, and only a key shows that they belong together. Without a key the UI would destroy and recreate the widget, losing focus and cursor. So `live_query!` demands a key when the app is compiled, and refuses one that is not unique, as far as `schema.sql` shows it ([rules](../plans/app_a1_plan.md#7-c--proc-macros-schema-queries-live_query-query-local_view)). The store needs no key: it merges changes by the whole row ([store](frt_store.md#51-what-waits)).
- **IDs must be unique across devices without coordination.** Use two `UINT64` columns: a random device number and a counter. A `BLOB` of 16 bytes is [almost as fast](../../fdb/specs/frt_improvements.md#5-checked-no-change-needed). fdb needs no new type for this.

## 8. How application code is organized

**Relational state, functional logic, objects only in the toolkit.**

| Part | Style | Why |
| --- | --- | --- |
| State | Tables, read through `LiveTable` | One source of truth that survives restarts and synchronizes |
| Derived values | SQL views, then pure functions from row to display value | DBSP keeps queries up to date. Pure functions can be repeated for one row only |
| Changes | Commands: a name and plain data | Can be checked, stored, sent, undone and repeated after a conflict |
| Widgets | Retained objects owned by the toolkit | They hold focus, layout and shaped text, which is expensive to rebuild |

```rust
live_query! {
    OpenTasks(list: ListId) -> TaskRow { key: (space, id), order: pos }
    = "SELECT space, id, title, done, pos FROM tasks
       WHERE space = $list.space AND list = $list.id AND NOT done"
}

#[command]                                    // done once saved, the default
fn complete_task(tx: &mut Tx, id: TaskId) -> Result<()> {
    tx.tasks().update(id, |t| t.done(true))
}

#[command(done_when = Confirmed)]             // must not happen twice
fn claim_task(tx: &mut Tx, id: TaskId, me: UserId) -> Result<()> {
    let task = tx.tasks().get(id)?;           // values read become preconditions
    ensure!(task.owner().is_none(), "already taken");
    tx.tasks().update(id, |t| t.owner(Some(me)))
}

fn task_list(cx: &Cx, list: ListId) -> impl View {
    List::new(cx.live(OpenTasks { list })).row(|row| (
        Checkbox::new(row.done()).on_toggle(CompleteTask(row.id())),
        Label::new(row.title()),
    ))
}
```

Nothing in this code is about sharing. Whether the list is private or shared with ten people makes no difference to the app, apart from choosing `done_when`.

What this means compared with classic object-oriented code:

- **No entity objects** such as a `Task` with fields and `save()`. A second mutable copy of the data is exactly what gets out of date when a teammate changes something.
- **References are keys, not pointers.** `order.customer.name` becomes a join in the query, which also avoids one query per row.
- **Rules move out of setters** into constraints and commands. fdb has no foreign keys and no table-level `CHECK`. Rules in commands protect against mistakes, not against a hostile app, because the command runs inside that app. Rules that must hold need preconditions, unique keys or rights, which the store and fdb check.
- **Beware of rules across rows**, such as "at least one admin". Two concurrent commands can each pass the check and break the rule together. Such commands must also update a common row.
- **Background work writes its result to a table.** The UI does not need a second notification mechanism.

Where this fits badly: text editors, canvases and games have large state that changes with every input. They should keep their own model in memory and save operations or snapshots to fdb.

## 9. Updating the UI

### 9.1 Path of one change

```mermaid
sequenceDiagram
    participant A as App with toolkit
    participant S as Store
    participant U as UI service
    U->>A: Input
    A->>S: Submit(change)
    S->>S: Check rights, commit, DBSP updates the views
    S->>A: Changed (once, then silence)
    A->>S: Take(released batches)
    A->>U: Request a frame
    S-->>A: One merged bundle for all live queries
    Note over S: More changes add up here for the next frame
    U->>A: Frame
    A->>A: Update each LiveTable, set changed properties, redraw them
    A->>U: Changed layers
    Note over A: Sleep until the next message
```

The commit with a disk sync until the view change can be read takes **1.5 ms median and about 5.5 ms p99** with one filter view. The messages for it, about three round trips, add less than 0.6 ms. A 60 Hz frame lasts 16.7 ms and a 120 Hz frame 8.3 ms. So a click can commit first and show the result in the next frame. **No optimistic copy of the data is needed in the UI**, which removes a whole class of bugs. Text input is the exception, since the text field keeps its own buffer.

### 9.2 What saves energy

1. **The UI pulls.** The store only reports that something changed. The app asks for the changes once per frame, and applies them when the frame begins ([UI document](frt_ui.md#42-one-frame)). In between, the store adds them together, and opposite changes cancel out. A burst of 500 commits becomes one update for each frame.
2. **Hidden apps are frozen** by the broker. This is enforced, so a hostile app cannot drain the battery in the background. Their changes wait in the store. If these grow larger than a snapshot, they are dropped and the app gets a snapshot when it returns.
3. **The delta is already the diff.** No virtual tree is compared. The toolkit looks up the key, finds the widget and sets the properties whose columns changed.
4. **Only visible rows have widgets.** Changes to other rows only update the two indexes.
5. **Nothing runs without a reason.** Draw only when the UI service asks for a frame, submit only the changed area, stop the cursor blinking after some seconds. A static window then submits nothing, and the display can use its own low-power mode.
6. **Unused views and stores are closed.** Each synchronous view adds work to every commit on its tables. fdb's new view TTL helps.
7. **Synchronization is batched.** The sync service sends collected changes together, because each radio or network wakeup costs energy.

**An idle fdb does not wake up.** Its hint sweeper used to do so ten times per second for each open database. Now it sleeps until the next commit, and fdb counted no wakeups in 60 s ([results](../../fdb/plans/frt_improvements_results.md#5-f1--benchmark-private-files-no-wakeups)). Stores can leave it on.

### 9.3 Drawing and widgets

The [UI document](frt_ui.md) describes this part in detail. In short:

- **Toolkit in retained mode.** Elements live on between frames. A changed column sets the properties that are bound to it, and nothing else.
- **Apps never open the GPU or the display.** They draw with the CPU into shared memory and hand over **layers**, which the desktop puts together with its GPU. Scrolling and moving then need no drawing.
- **3D and GPU drawing** go through a separate, locked GPU process per app that accepts only checked WebGPU commands. This is a capability of its own, off by default.
- **All live queries of an app on one database move together**, so a window never mixes two states of the data.

**The position in a list belongs in the UI, not in SQL.** This is the most important rule for query design. Cost of one changed row, by view type, without disk sync:

| View | 2,000 rows | 20,000 rows | 100,000 rows | Changed rows per commit |
| --- | --- | --- | --- | --- |
| Filter | 58 µs | 57 µs | 37 µs | 1 |
| `COUNT(*) ... GROUP BY` | 139 µs | 138 µs | 138 µs | 2 |
| `ORDER BY ... LIMIT 100`, before the improvement | 1.4 ms | 2.4 ms | 1.7 ms | about 0 |
| `ROW_NUMBER() OVER (ORDER BY ...)` | 2.9 ms | **47 ms** | not run | **39,035** at 20,000 rows |

With `ROW_NUMBER()`, inserting at the top changes the number of every later row. The `order` index in `LiveTable` does the same job in O(log n). For lists the user can reorder, store a sort value between the two neighbours. **`LIMIT` views have become cheap.** With 20,000 rows, fdb now measured 0.03 ms if the changed row is outside the limit. Inside, it is 0.1 ms for `LIMIT 10`, 0.3 ms for `LIMIT 100` and up to 1 ms for `LIMIT 1000` ([results](../../fdb/plans/frt_improvements_results.md#7-f3--limit-views-and-merging)).

**Large lists.** Up to some 10,000 rows, subscribe to everything. Above that, subscribe to a key range around the visible part. Scrolling must only change the range, never create a view. The store does this for every [list](frt_store.md#42-one-view-for-many-parameters).

### 9.4 Where DBSP runs

In both places, from the first version on:

| | In the store, next to fdb | In the app |
| --- | --- | --- |
| Input | Tables | Results of live queries, and the staged changes of the app |
| Good for | Joins, sums and filters over saved data | Search while typing, temporary filters, totals that include changes not committed yet |
| Saved | No, only its tables are. Built again when the query is opened | No. Built again when the app starts |
| Shared by several apps | No. Only equal queries of the same app share a view | No |
| Costs | A little time in every commit. Totals and joins also memory in the store, and time to open them | Memory in the app |

- **In the store:** fdb views accept no parameters (`$1`). For **lists** over one table, the store follows one source for all open lists of an app that differ only in their conditions, and compares each changed row with them. The source keeps no rows, because one view with the rows of all lists would not fit into memory for large tables. **Totals, joins and everything else** get a view for each set of values, with the values in its text. Parameters are therefore allowed almost everywhere, also in a join. Apps never share a view, so no app can end the live queries of another or notice that it exists ([store](frt_store.md#42-one-view-for-many-parameters)).
- **In the app:** a bundle from the store already is a Z-set, so it can go straight into the app's circuit ([app library](frt_app.md#45-views-in-the-app)). The app can compute only with rows it was given, so this needs no new rights. Typing in a search field no longer creates views in the database. Values that change often belong here, because in the store each new one can mean a new view.

**What it takes in fdb.** DBSP, SQL and execution must work without storage. fdb has a crate for this, `fdb-query` ([specification](../../fdb/specs/crates.md)), with a type `LocalView` that runs a view without a database ([how to use it](../../fdb/docs/RUST_API.md#views-without-a-database-localrs)). **It is built and checked** ([results](../../fdb/plans/crates_results.md#14-q10--release-checks)). The numbers here are from the trial before:

| 10,000 rows in the app | Create the view | Change one row, median | Memory, and the most while creating |
| --- | --- | --- | --- |
| Filter | 1.8 ms | 4 µs | 0.3, 0.7 MiB |
| Sums | 5.8 ms | 50 µs | 0.04, 1.6 MiB |
| Join | 21.6 ms | 62 µs | 2.8, 5.9 MiB |

## 10. Writes from the UI

fdb applies Z-sets as transactions with `apply_zset`: the change happens exactly as given, or not at all. The store uses this for every write. As the format that apps send, a Z-set has two gaps:

- `-1 old, +1 new` conflicts if *any* visible column changed, also an unrelated one.
- The intent is lost. Two people adding 1 to a counter are compatible, but `-5, +6` twice is a conflict.

So an app collects its changes in a **staging area** and commits them together. The area holds changes by key and SQL statements, in order. A commit is one change batch and one transaction:

```text
ChangeBatch { command: name + arguments, done_when, steps: [
  { sql: statement, parameters }  |  // INSERT, UPDATE or DELETE
  { table, key, op: insert | update | delete,  // or a published view
    set:    { column: new value },
    add:    { column: amount },        // for counters, never conflicts
    expect: { column: old value } } ] } // only the columns the command relied on

added by the store, never by the app:
  id: (device, number), person, app, signature
```

There is no `BEGIN` and `COMMIT` over the channel. While an app is staging, no transaction is open, so an app that never commits blocks nobody.

A batch changes one space. The thread that writes does this ([store](frt_store.md#61-one-batch)):

1. checks the role of the person in the space,
2. reads the current rows by key and checks `expect`,
3. computes the new rows from `set` and `add`,
4. passes `-current, +new` to `check_zset`, which writes nothing,
5. writes the rows and the change to the outbox in one transaction, together with the exact old and new rows, so that it can be reversed.

**SQL statements** take the place of steps 2 to 4. The store never runs the statement, but computes with a query which rows it would leave, and notes the difference as changes by key ([store](frt_store.md#62-sql-statements)). Other devices get these changes and never the SQL text: they hold only a part of the rows, so the same statement could change different ones there.

Steps 2 and 4 run as the app, so fdb checks its rights, and an app cannot use `expect` to ask about columns it may not read. Steps 1 and 5 are the store's own and unrestricted, because apps cannot read all of `members`, and the outbox needs the complete rows.

The whole user action takes one message. Apps cannot change the key of a row. A new key would mean delete and insert, and fdb would then reset the hidden columns to their defaults. Moving a row to another space changes its key, so the store does that itself, with all columns.

If a check fails, the app gets the conflicting rows and can run the command again. If the app is not running, the change waits as a conflict for the user.

## 11. Federation

Details: [synchronization](frt_sync.md) and [optional servers](frt_server.md).

### 11.1 One database, seen in parts

There is one logical database. The table `members` says which rows each person may see, and that person's devices hold exactly those rows:

```sql
-- Ana's part
SELECT * FROM tasks WHERE EXISTS (SELECT 1 FROM members m
                                  WHERE m.space = tasks.space AND m.person = 'ana')
```

Nobody runs this query, because nobody has the whole database. The devices of the members keep its result up to date for each other: a change to a row goes to all members of its space. When Ana joins a project, rows enter her view. When she leaves, her device deletes them.

This one table therefore answers three questions: who receives a change, whether a received change is allowed, and what a [server with the whole database](#119-server-with-the-whole-database) sends to whom.

A space is the smallest unit of access. A single task can have a space of its own. **Between people, access is by row, not by column,** because all members of a space need the same rows to apply changes and to compare their copies. If only some members may see the price of an order, the price belongs in a second table with its own space. That is also the normalized form.

A private space has a single member. Every space can be shared later by adding members.

- **Identity.** Each user has a key, and each device has a key signed by its user. A store only holds a signing key for the spaces in its database, certified by the device key. Every change is signed.
- **Roles.** A reader changes nothing, a writer changes the rows of a space, and only an owner changes its members. The store checks this, not fdb, whose users are apps. It takes one lookup per change and space. The table of members always uses [ordered changes](#115-ordered-changes), so that everybody applies them at the same point. The check may only depend on rows of the same space, never on the time or on local data. Otherwise two devices could decide differently.
- **Trust.** Bob controls his own device and could change the fdb that runs there. So rights cannot protect rows that he already has, and rows he may not see are never sent to him. In the other direction, each device checks the signature of every change and **the role of its author** before applying it. If Bob is only a reader, every device refuses his change. Apps are not trusted on any device.
- **Apps.** Sharing a space never installs code. Each member installs and approves the app themselves.
- **Joining.** The new device may already have a database with other spaces, so it loads the new rows next to it first:
  1. It subscribes to the shared tables, the log and the outbox in any member's store, with the condition `space = X`. That store checks first that the person asking is a member, and ends the subscription if they are removed. It can be a hostile one, so the copy only counts if it has the [state that the home has signed](frt_sync.md#9-joining-leaving-long-absence). All tables show the same commit. A name prefix keeps these tables apart from the existing ones.
  2. In one transaction, it inserts the rows into the real tables, which already have all their indexes, and reverses the changes that this member had not confirmed yet.
  3. It drops the subscription and its temporary tables with `OnDrop::Drop`, and continues with the messages that follow.
- **Removing** a member stops new changes, using a new encryption key. It cannot take back what they already have.

### 11.2 Four levels of "done"

| Level | Reached when | If others are offline | Use for |
| --- | --- | --- | --- |
| **Saved** | Committed on this device | Works | Everything, as the first step |
| **Confirmed** | The home has given it its place in the order, and it still applies at that place | Needs the home | What must not happen twice: claiming a task, taking a unique name. Exists only with ordered changes |
| **Received by everyone** | Every member has it stored on at least one device | Waits for each member | Important notices, handing work over, deleting the only original |
| **Agreed by everyone** | All said yes *before* it takes effect (2PC) | Waits, can be cancelled | Joint approval |

These are your two meanings of "synced", plus one level on each side. All algorithms report these same levels. The system tracks *Confirmed* and *Received* for every change without extra work for the app. Tracking receipts is cheap: each device reports, with its signature, the last log entry it has stored and, for merged data, the last message from each other device. A command declares with `done_when` which level it needs before the app may treat it as finished.

**One exception:** if the home is lost and an owner [names another one](frt_sync.md#65-changing-the-home) without it, a few *Confirmed* changes can be open again. The owner is warned before, and apps and users are told.

This is simpler than my first draft. Things that must not happen twice do not need 2PC, because one home per space already decides them.

### 11.3 Three layers

| Layer | Task | Does not know |
| --- | --- | --- |
| **Mailbox** | Delivers messages to the members of a space | What they mean |
| **Algorithm** | Decides what a change means together with the changes of others, and when it is final | How messages travel |
| **Tables** | `apply_zset` writes the result in one transaction | Which device it came from |

The algorithm can be exchanged. The schema names one for each table:

```text
table tasks         sync ordered     // 11.5: one order for everybody, conflicts are shown
table task_texts    sync merge       // 11.6: CRDT, always merges
table game_moves    sync app         // the app does it
table window_state  sync none        // stays on this device
```

Agreement with [2PC](#117-agreement-2pc) is chosen per command, not per table. A server is deliberately not in this list: whether there is one is the choice of the team, and an app cannot require it.

**Algorithms in the runtime** are part of the store. They work while the app is closed, and the store checks the signature and role of the author of every change. They all have the same small interface:

```rust
trait Algorithm {
    fn local(&mut self, tx: &mut Tx, change: &ChangeBatch) -> Result<()>;  // made on this device
    fn receive(&mut self, tx: &mut Tx, message: &Message) -> Result<()>;   // from another device
}
// Within `tx`, both can read and write rows, send messages and set the status of a
// change. `local` writes as the app that made it, `receive` as the store itself.
```

**Algorithms in the app** need no additional interface. The app has a live query on its inbox. For each message it submits one change batch that writes the rows, sends replies and removes the message. This is atomic, so a crash neither loses a message nor applies it twice. Two limits: messages wait while the app is closed, and the store can check who sent a message, but not whether the app draws the right conclusion.

**fdb's own logs are not used between users**, except with a server that holds everything ([11.9](#119-server-with-the-whole-database)). The WAL and the CDC log record what has already happened, and a reader sees it some time later. An algorithm has to decide *before* the commit and in the same transaction as the data. That is why both functions receive the open transaction. Only the way between two devices remains asynchronous, since the other one may be switched off.

Changes under one algorithm in one space arrive at the other devices together. A command that mixes algorithms or spaces is atomic on its own device only.

### 11.4 Mailbox

The outbox and inbox are tables, so they survive crashes and commit together with the data. Delivery is at least once and in order per sender. The receiver stores `(device, number)` in the same transaction as the change, so duplicates have no effect. The number counts per device and space, and separately for ordered and merged changes, so that a gap always means a missing message.

fdb's subscriptions do not replace the mailbox. They work in one direction only, make the copy read-only, and carry the changed rows but not the intent. Between teammates, both sides write. If a team chooses a [server with the whole database](#119-server-with-the-whole-database), only the server writes, and there they fit.

### 11.5 Ordered changes

This is the default for tables. One device or the server is the **home** of a space and decides the order of changes. The result is an ordered list of changes, called the **log** in this document. It is a table of its own and has nothing to do with fdb's WAL. The method is the primary-commit scheme from the Bayou system (1995).

1. The command commits locally. The same transaction stores the change in the **outbox**, with one entry per space. It is now *Saved*.
2. The sync service sends it to the home at once, directly or through the [server](#118-server-for-the-mailbox), and repeats until it is acknowledged. With a server, Ana does not have to wait until Bob opens his laptop.
3. The home gives it the next number and sends it to all members. It does not need to read the change for this, so a server can do it with encrypted data.
4. Every device applies the log in order, with the same checks: signature, role of the author, `expect`, unique keys. The store also makes sure that an entry only changes rows of its own space. The rights of the *app* were checked on the author's device and play no role elsewhere, because other devices do not know that grant. The same input in the same order gives the same result everywhere.
5. A device does this in **one** local transaction: undo its own unconfirmed changes, apply the new log entries, apply its own again. I [tested](frt_sync.md#63-every-device) this with fdb: with 100 own changes it takes about 2 ms, including the disk. Undoing means putting the old rows back, newest change first. It fails if a row is not exactly as the change left it, so a mistake shows up at once. All of this happens in memory, and only the difference is written with `apply_zset`. Undoing does not check roles, since the author may have lost theirs in the meantime. fdb merges changes within a transaction, so if nothing conflicts, the UI sees only the new data and does not flicker.
6. If an own change no longer applies, it is **blocked** and shown to its author. It is still sent, because only its place in the common order [decides](frt_sync.md#63-every-device) whether it becomes a conflict. It is never dropped silently.

If the home is offline, everybody can continue to work. Changes stay *Saved*. Synchronization is done by the stores and the sync service, so it does not need the app to run.

Each device deletes log entries once every device that is not [absent for long](frt_sync.md#9-joining-leaving-long-absence) has confirmed them, because the rows contain their result.

**Checking that devices agree.** For each space, the store keeps a sum of the hashes of its rows and updates it with each delta. Devices compare it at the same log number. A difference reveals a bug or damage early.

**Moving the home.** An owner signs a [record](frt_sync.md#65-changing-the-home) that names the new home and a higher term number. It is not an entry in the log, because a home that is gone cannot order one. If the old home helps, nothing is lost. Otherwise, changes that it numbered and that the new home does not have count as unconfirmed again.

### 11.6 Merging (CRDT)

Some data can be merged without an order, a home or conflicts. This works if changes only add rows, or if each row is written by one device only. The order between devices then does not matter. The visible value is a materialized view, which DBSP keeps up to date:

| Data | Rows | Visible value |
| --- | --- | --- |
| Counter | One per device, with its own sum | `SUM` over the devices |
| Set, such as labels on a task | One per addition. Removing marks the additions one has seen | Additions that are not marked |
| Single field | One per change, with a logical clock | The latest one |
| Text | One per insertion or deletion | Needs a special library, not SQL |

This stays normalized and needs no special storage in fdb. Old rows can be combined once every member has received them.

**What merging cannot do** is keep a rule such as "only one person can take this task" or "this name is unique". Such data needs ordered changes.

**Taking away a right** needs care, since devices may see the entry and that member's last changes in a different order. Every entry that removes a member or a device, or turns a writer into a reader, therefore states the last message number of each of their devices that still counts. For a merged message of this device, the store checks this number instead of the role, whether it arrives before or after the entry. So a device that has already accepted a later one takes it back when it applies the entry. If the member gets the right again, that entry names the number from which their messages count.

### 11.7 Agreement (2PC)

With 2PC, a change takes effect only after everybody involved has said yes. V1 uses this for **joint approval** inside one space, such as a budget: the yes of each person asked is a log entry, and the change takes effect with the last one. The app chooses it for a single command with `done_when = Agreed`.

**Moving something between two spaces**, such as a task from "Project X" to "Project Y", needs no 2PC in V1. The two have different members and homes, so the store does it in two steps:

1. Insert the row into Y and wait until the home of Y has confirmed it.
2. Only then delete it in X.

Until both are done, members of both see the task twice, marked as "moving". If Y refuses, nothing has happened. If X refuses the deletion, for example because Bob has just changed the task, it exists twice and the author decides. It is never lost.

**Later:** changes across spaces that apply completely or not at all. The protocol for this is prepared in the [sync document](frt_sync.md#8-agreement). It needs rows that are reserved, time limits and a coordinator that survives crashes.

### 11.8 Server for the mailbox

This server is optional. A third party can run it, and it only forwards mailbox messages. Ana's change leaves her device at once, even if Bob's laptop is closed, and Bob receives it when he opens it. Without a server, changes travel only while both devices are online and can reach each other: in the same network, over a VPN, or because one of them has a public address. Any member's device that is always on can also forward messages for the others. Everything else works the same.

| Task | Effect |
| --- | --- |
| **Forward** messages, and keep them until they are delivered | Nobody waits for another device to be online |
| Act as the **home** of a space | Changes are *Confirmed* within moments, without Bob |
| Keep a **backup**: encrypted snapshot frames and the log since then | A lost device can be replaced |
| **Connect** devices behind NAT | Direct connections where possible |

It sees only encrypted messages, plus who sends to whom, when and how much. Features that need the content, such as search across a large archive, need a server that is a visible **member** of the space with a role, like a person. The next section is the full version of that.

**What it cannot do** is answer for somebody. *Received by everyone* and 2PC still wait for Bob's device, because only that device can say yes. This is why normal changes use ordered changes or merging.

### 11.9 Server with the whole database

This server is optional too. A team can choose it **per space**, and can go back. For the spaces that use it, the server holds all data and is the only place where it is changed. Each device keeps the part its user may see, so that they can still read it without a connection.

**Apps do not notice the difference.** Their tables still name a federated algorithm, which applies wherever no server is used. The store shows an app the rows from the server and those from federated spaces as one table. An app only has to expect that a change can be refused while offline.

**Reading.** The server runs fdb. Ana's device proves with its key that it is hers. The server's store looks up her spaces in `members` and gives the device one subscription for all tables, with a fixed condition such as `space IN (1, 3)`. fdb brings the first copy and the restart after a break. Apps read from the local copy as always.

This replaces my earlier proposal, a view that contains each row once per member. The server now stores each row once, and all tables of a copy always show the same commit. The price: when Ana joins or leaves a project, her device loads a new copy. I [tested](frt_server.md#5-reading) this with fdb. 40,000 rows took 0.25 s without a network.

**Writing.** The local store lets fdb check whether the app may make this change, then sends the change batch to the server. The server checks Ana's role and applies the change, and the result comes back through the subscription. Without a connection, `Submit` fails at once and says why. Drafts are not affected, since they are in local tables.

| | Federated (11.5 to 11.7), always available | Server with the whole database, optional |
| --- | --- | --- |
| Without a connection | Read and edit | Read the last copy |
| Conflicts | Possible afterwards | Refused immediately |
| Change across several spaces | One after the other ([11.7](#117-agreement-2pc)). All or nothing only later, with 2PC | One ordinary transaction, if the server has all of them |
| Time until a change is visible | About 1.5 ms plus messages | One round trip to the server |
| The server can read the data | No | Yes, so the team has to trust it |
| If the server is down | Work continues | Nobody can change anything until it is back or the space is switched |

**Going back.** If the server is lost or no longer wanted, the owner names a device as the new home. Its copy of the rows moves into the ordinary tables, as when [joining](#111-one-database-seen-in-parts), and the space continues federated. Changes that had not reached any device are lost with the server.

### 11.10 What the user sees

```mermaid
stateDiagram-v2
    [*] --> Saved: commit on this device
    Saved --> Confirmed: ordered by the home
    Confirmed --> Received: stored by every member
    Saved --> Received: merged data, no order needed
    Saved --> Blocked: does not apply here at the moment
    Blocked --> Saved: applies again
    Saved --> Conflict: does not apply at its place in the order
    Blocked --> Conflict: does not apply at its place in the order
    Blocked --> Confirmed: applies there after all
    Blocked --> [*]: user withdraws, before it was sent
    Confirmed --> Saved: home was replaced without the old one
    Conflict --> Saved: user edits or retries
    Conflict --> [*]: user discards
```

The state is data: a view over the outbox, the log and the receipts, keyed by `(table, key)`. Apps can use it like any other column. A hostile app could hide or fake it, so the **UI service draws the important part itself**, outside the app's area: the space, its members, and how far changes have come.

- **In the title of the pane:** "Project X, 5 members. 3 changes only on this device. Bob last seen 14:02."
- **With a server for the whole database, but no connection:** "Offline. Showing data from 14:02. Changes are not possible." fdb reports when the last change was applied.
- **Per item, by the app:** show a mark only if a change stays unconfirmed for about two seconds. Otherwise every edit flickers.
- **While a command waits:** "Waiting for Bob and Eva", with Cancel as long as that is possible.
- **Conflicts:** show both values and let the user choose.
- **Words:** "Saved on this device", "Shared", "Received by everyone". A plain "Saved" is ambiguous.

## 12. fdb

### 12.1 What the design uses from Z-set ingestion

All of this is implemented, and the tests for the component documents used it.

| Part of the [specification](../../fdb/specs/zset_ingestion.md) | Used for |
| --- | --- |
| `apply_zset` on tables | Writes of apps, applying the log, reversing unconfirmed changes |
| `apply_zset` on views | Writes through views that an app has published |
| Subscriptions | First copy of a space, derived databases, local copies if a server holds the whole database |
| Serialized frames | Carrying subscriptions between processes and devices, backup |

**Ingest streams are not needed.** A `push` is a transaction of its own, while the store has to read, undo and apply in one transaction, together with the outbox and the log number. That number already prevents applying anything twice. Streams suit programs that use fdb without this runtime.

### 12.2 What the design needs from users and permissions

A user in fdb is an app ([4.2](#42-apps-people-and-their-rights)). All of these points are implemented. The appendix of the [specification](../../fdb/specs/users_permissions.md) says where each one is described. The last column is the step in the [order of work](#13-order-of-work) that needs it first.

| # | Requirement | Why | Step |
| --- | --- | --- | --- |
| P1 | **A user stands for an app.** The program that opened the database sets it on the session, without passwords, and a session cannot change it | An app must never exceed its grant | 1 |
| P2 | **Rights for tables and columns:** read, insert, update, delete, create tables. Whether an app may send its own queries is decided by the store | Grants | 1 |
| P3 | **Row conditions** over the columns of the row, separate for reading and writing. A changed row must meet them before and after | Grants for some spaces or rows | 1 |
| P4 | **Every way in is checked:** SQL, `apply_zset`, live queries and subscriptions. For a Z-set, only columns whose value changes need the right to update. Hidden columns keep their values, as [ZI-10](../../fdb/specs/zset_ingestion.md) already specifies for views | One gap is enough for a hostile app | 1 |
| P5 | **Hidden data does not show.** Row conditions and the filters of views are evaluated before anything else in the query that could fail. Errors, conflicts and plans mention only what the app may read | Otherwise an app can test guesses, as in [4.1](#41-one-database-many-spaces) | 1 |
| P6 | **Losing a right takes effect at once.** Open live queries and subscriptions that depend on it end with an error | Revoking | 1 |
| P7 | **The user belongs to the call, not to the transaction** | One transaction contains the change of an app and the outbox entry of the store | 2 |
| P8 | **A view contains what its creator may read.** Others only need the right to the view | Live queries and published views | 1 |
| P9 | **Tables have a creator who can change their schema** | Several apps on one database | 4 |
| P10 | **Subscriptions with the rights of an app** | Derived databases | 4 |
| P11 | **Checking a change without making it** | With a [server that holds everything](#119-server-with-the-whole-database), local copies are read-only, but the app's rights are only known on the device | 6 |

fdb needs **nothing for people**: no memberships, no roles and no conditions that look into `members`.

**State of the work:** all eight phases are in fdb at commit `7017bb2`. The main test there compares two databases that differ only in what an app must not see. A million random statements gave the same result or the same error in both. That includes the two old ways to learn about hidden rows, described in the [bug report](../../fdb/review/b01b069/FILTER_ORDER_BUG.md). I tried the grant of [4.2](#42-apps-people-and-their-rights) and what depends on it ([store](frt_store.md#appendix-a-measurements-and-tests)).

**What the store has to do itself,** because fdb leaves it to the program that opened the database:

| Task | Why |
| --- | --- |
| Tell fdb which kinds of statements it allows, with `set_allowed` | An app could otherwise end the transaction of the store with `COMMIT` |
| Create and follow the views of an app in a session of this app | Only then does fdb build its rights into them, and end them when it loses these rights ([store](frt_store.md#42-one-view-for-many-parameters)) |
| Switch on the limits for live queries and for the size of the database | All of them are off by default ([settings](frt_store.md#2-structure)) |
| Prepare all queries again after a change of rights | It ends the prepared statements of **all** apps |
| Create its own tables first | All tables and views share one namespace |
| Keep the original error to itself | It can name hidden things. fdb gives it separately, for the log |

### 12.3 Improvements for FRT

fdb has these since commit `867cf71` ([specification](../../fdb/specs/frt_improvements.md), [results](../../fdb/plans/frt_improvements_results.md)):

| # | What fdb does now | What it means here |
| --- | --- | --- |
| FI-1, FI-2 | A view in memory that fails or takes too long is given up, and the commit goes on | A live query of one app no longer blocks writes or synchronization. Views saved on disk still can, so apps may not create them |
| FI-3 | Every kind of statement can be cancelled | The time limit also covers writes and creating views |
| FI-4 | Changes of a view can be read with the rights of an app | The store follows live queries with the rights of the app, not with its own |
| FI-5 | The host chooses the kinds of statements | An app cannot end the transaction of the store |
| FI-6 | The live queries of an app share one pool of memory | An app that uses too much loses only its own views |
| FI-7 | Limit for the size of a database | An app cannot fill the disk. The limit is for all apps together, so the [store](frt_store.md#8-limits-per-app) still counts what each one adds |
| FI-8 | Only the owner can read the files of a database | Protects them from other users of the computer |
| FI-9, FI-10 | `LIMIT` views are cheap, and a small change no longer rewrites whole views | The slowest commit with 10 views of 100,000 rows takes 2 instead of 80 ms |
| FI-11 | `VACUUM`, checkpoints and creating an index let others write | They can run while apps are in use. On a slow disk, a commit can still wait longer than the target of 10 ms |
| FI-12 | No wakeups while idle | Energy ([9.2](#92-what-saves-energy)) |

**Still open**

| Change | For | When |
| --- | --- | --- |
| FI-13: a [crate](../../fdb/specs/crates.md) for SQL, execution and DBSP without storage. Built and checked since 2026-12-25 | DBSP in the app ([9.4](#94-where-dbsp-runs)) | Done, step 1 can use it |
| [FI-19](../../fdb/specs/frt_improvements_4.md#fi-19-a-view-without-contents): follow a query without storing its result. Built, and used by the store | Lists in large tables ([9.4](#94-where-dbsp-runs)) | Before phase C of [step S2](../plans/store_s2_plan.md#7-c--lists-without-a-view) of the store |
| Write results directly into a region | Removes the last copy | Later, if a profile shows the need |

No longer needed: `PREPARE`, a durability option per transaction and CPU limits per session. The design solves these outside fdb.

New code in the store, not in fdb ([details](frt_store.md)): the algorithms, checking the roles of people, turning grants into rights in fdb, creating and removing the indexes that apps need, time limits, comparing changed rows with the open lists, merging the changes until the app takes them, the outbox, the log, and a `ReplicationSource` over a channel.

## 13. Order of work

The component documents split these steps further. Each step answers the riskiest open question that is left. A test app that tries to break out runs from step 1 on and grows with each step.

1. **Sandboxed data path, no UI.** First fdb is [split](../../fdb/specs/crates.md), so that DBSP runs without storage. Then broker, one app that has only its channels, one store, registered queries, shared memory, `LiveTable`, views in the app. *Done when* a view in the app always equals the same query in fdb, a change comes back as a delta in under 8 ms p99, an idle system does not wake up, and the test app cannot reach files, the network, another database, or a table, column or row without the right to it.
2. **Two devices share a space, no UI.** Mailbox, the interface for algorithms with ordered changes as the first one, receipts, joining, hash comparison. *Done when* both sides are equal after random disconnections and crashes, and every device refuses a change whose author does not have the role for it.
3. **One real shared app: a table with 10,000 rows and a 3D view of the same objects.** UI service, toolkit, synchronization status, prompts, GPU process, large objects, relay and mailbox server (steps U1 to U4 of the [UI document](frt_ui.md#8-order-of-work), S5 of the [store](frt_store.md#12-order-of-work) and O1 of the [servers](frt_server.md#10-order-of-work)). The table comes first and is usable alone. *Done when* a click in the table selects the object in the 3D view and the other way round, and 500 commits in a burst cause at most one update per frame.
4. **Several apps together.** A second app with fewer rights in the same database, published views, own queries, messages between apps, passing on access, connectors, then derived databases. *Done when* a connector reaches no other server than the allowed one, the test app cannot read anything outside its rights, even with own queries, nor find an app it was not connected to.
5. **More algorithms:** merging, one algorithm inside an app, then joint approval. *Done when* killing any process at any step never leaves different results.
6. **More for the optional servers.** The mailbox server as home and backup, then the server with the whole database. *Done when* a space can switch to a server and back, and everything from steps 1 to 5 still works with all servers switched off.

## 14. Questions for you

None about the whole. Your decisions are in [section 1.1](#11-what-is-decided), those about single components at the end of each document.

## Appendix A: measurements and tests

Made on 2026-12-22 on an i7-1165G7 with a local ext4 disk and kernel 7.0.

**Commit until the view change is available.** Clean copy of fdb `1be4416`, release build, fdb inside the test process. 20,000 rows, 1,000 commits, one `BOOL` changed per commit, views `IN MEMORY REFRESH SYNC`. Ranges cover two runs:

| Disk sync | Views | p50 | p99 |
| --- | --- | --- | --- |
| Yes | None | 1.3 to 1.4 ms | 5.0 to 5.8 ms |
| Yes | 1 filter | 1.5 ms | 5.0 to 5.5 ms |
| Yes | Filter, group and `LIMIT 100` | 3.3 ms | 6.3 to 7.3 ms |
| No | None | 8 to 9 µs | 21 to 22 µs |
| No | 1 filter | 38 to 55 µs | 145 to 185 µs |
| No | Filter, group and `LIMIT 100` | 1.9 ms | 2.8 to 3.1 ms |

The table in [9.3](#93-drawing-and-widgets) shows the p50 of a single run with 400 commits per case, or 40 for `ROW_NUMBER()`, with the hint sweeper disabled.

**Message round trip** between two processes over `SOCK_SEQPACKET`, 256 bytes, single run:

| Case | p50 | p99 |
| --- | --- | --- |
| Back to back | 8 µs | 15 µs |
| After 2 ms idle | 35 µs | 146 µs |
| After 16 ms idle | 27 µs | 169 µs |
| After 16 ms idle, with a 64 KiB result in shared memory | 25 µs | 54 µs |

**Idle wakeups.** Voluntary context switches of all threads over 10 seconds, one open database with one view and one subscriber: 10.1 per second with the hint sweeper, 0.1 without. This was before the sweeper could sleep ([9.2](#92-what-saves-energy)).

**One process per database.** Ten `fdb-sql` processes with 10,000 rows each and default settings: median 20 MiB proportional memory (32 MiB resident) and 9 threads. Start, open, query and close: 27 ms median.

**Index on one `BIGINT` column with scattered values.** Release `fdb-sql`, default settings, table with a primary key and four columns. Median of five runs, or three for a million rows, including about 15 ms to open and close the database:

| Rows | Load without the index | Create it afterwards | Load with the index in place |
| --- | --- | --- | --- |
| 10,000 | 66 ms | 46 ms | 84 ms |
| 100,000 | 0.54 s | 0.40 s | 0.90 s |
| 1,000,000 | 6.2 s | 10.5 s | 15.3 s |

**Sandbox.** A process under a system-call filter could not create IPv4, IPv6, Unix, netlink or vsock sockets, set up `io_uring` or send a file handle. It could still use its inherited channel and receive handles. Setting `SO_PASSRIGHTS` to 0 on the receiving socket also stopped a handle from being passed. This was a filter that blocks chosen calls. The real one must allow only chosen calls.

**Filtering view.** Used the release `fdb-sql` from your working tree. Eleven queries would have failed on a value in the hidden row if fdb had evaluated it, and none failed. `EXPLAIN ANALYZE` showed whether a hidden row matched. The runaway query was a cross join of three tables with 20,000 rows, stopped after 8 seconds.

The component documents have further measurements, made with fdb `0f5f564`, except for the tests of rights in the store document (`7017bb2`): [writing](frt_store.md#appendix-a-measurements-and-tests), [undoing and repeating](frt_sync.md#appendix-a-measurements-and-tests), [copies from a server](frt_server.md#appendix-a-tests), [shared memory](frt_ipc.md#appendix-a-measurements-and-tests), [indexes in the app](frt_app.md#appendix-a-measurements) and the [complete sandbox](frt_sandbox.md#appendix-a-tests).

**Not measured:** power use, frame times, network synchronization, many apps at once, and what checking rights in fdb costs. All times above are without it.

## Appendix B: sources

- fdb: [architecture](../../fdb/docs/ARCHITECTURE.md), [DBSP and views](../../fdb/docs/DBSP_ZSETS.md), [CDC](../../fdb/docs/CDC.md), [transactions](../../fdb/docs/TRANSACTIONS.md), [configuration](../../fdb/docs/CONFIGURATION.md), [in-memory view measurements](../../fdb/plans/inmemory_results.md), [Z-set ingestion](../../fdb/specs/zset_ingestion.md), [users and permissions](../../fdb/specs/users_permissions.md), [improvements for FRT](../../fdb/specs/frt_improvements.md), [crate without storage](../../fdb/specs/crates.md), [updatable views](../../fdb/specs/update_views.md)
- Mojo: [ipcz README](https://chromium.googlesource.com/chromium/src/+/main/third_party/ipcz/README.md) (no standalone use), [security guide](https://chromium.googlesource.com/chromium/src/+/main/docs/security/mojo.md) (copy shared data before parsing), [`mojo-rs`](https://docs.rs/crate/mojo-rs/latest)
- Linux: [memfd seals](https://man7.org/linux/man-pages/man2/F_GET_SEALS.2const.html), [Landlock](https://docs.kernel.org/userspace-api/landlock.html)
- UI and synchronization: sources of the [UI document](frt_ui.md#appendix-b-sources), [TanStack DB](https://tanstack.com/db/latest/docs/overview), which combines incremental queries with optimistic changes in the browser and is the closest existing design
- Terry et al., *Managing Update Conflicts in Bayou, a Weakly Connected Replicated Storage System*, SOSP 1995. Cited from memory
