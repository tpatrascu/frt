# FRT: broker, V1

**Status:** draft for discussion, 2026-12-23. Nothing is implemented.
**Belongs to:** the [runtime design](frt_design_v1.md), sections 2, 3 and 5.4.
**Based on:** tests on this machine ([appendix A](#appendix-a-tests)).
**Waiting on you:** [section 9](#9-questions-for-you).

## 1. Summary

The broker starts every other process and decides what each app may reach.

- **Packages.** An app is a signed folder with a program and a list of what it needs. Most of that list is computed from its queries ([section 3](#3-packages)).
- **Grants.** Every permission is one record: who, which object, which rights, since when, until when. Grants form a tree, so revoking one also ends everything derived from it ([section 4](#4-grants)).
- **Reach.** Before a grant is made, the broker computes which data could flow to which people because of it, also through other apps ([4.4](#44-where-data-can-flow)).
- **Processes.** Apps and stores start on demand, freeze when hidden and end when unused ([section 6](#6-life-of-a-process)).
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

**Its state is one file** with grants, installed apps and layout, well below 1 MB. Each change writes a new file, syncs it and renames it over the old one.

```text
~/.local/share/frt/
  broker/state         grants, installed apps, layout
  apps/<hash>/         one folder per installed package, read-only
  databases/<id>/      one fdb database each, opened only by its store
  sync/                connection key and addresses, only for the sync service
```

## 3. Packages

### 3.1 Content

```text
tasks.frt/
  manifest.toml        name, publisher, version, needs
  signature            over the hashes of all files
  bin/app              the program
  schema.sql           tables of the databases it defines
  queries.sql          registered queries and their indexes, written by the build tool
  interfaces/          definitions of the interfaces it provides or wants
  assets/              icons, fonts, models
```

```toml
[app]
name      = "Tasks"
publisher = "ed25519:9f3c..."
version   = 14                       # whole numbers, only upward
runtime   = 1

[database.tasks]
defines  = "schema.sql"              # another app writes: uses = "<publisher>/Tasks"
needs    = ["read tasks", "change tasks", "read lists"]
optional = ["own queries"]

[[provides]]
interface = "share.Receive"

[[wants]]
interface = "select.Object"
optional  = true

[rights]
optional = ["3d", "notifications"]
```

- **The identity of an app is publisher and name.** Two apps called "Tasks" from different publishers are different apps. The prompt shows this.
- **Needs come from the queries and commands.** The build tool lists the tables and columns they use. A need that no query explains is marked in the prompt.
- **No scripts run at installation.** The broker only copies files.

### 3.2 Installing and updating

1. The user picks a package file, or opens one that a teammate sent. Sharing a space never installs anything.
2. The broker checks signature and hashes, unpacks into a new folder named after the hash, and makes it read-only. File names with `..`, links and special files are refused.
3. The [store](frt_store.md#4-registered-queries) prepares the queries. If one does not fit the schema, the installation stops.
4. The user sees one page with the needs and the [flow of data](#44-where-data-can-flow), and accepts or declines.

**Updates** must be signed with the same key and have a higher version. If the needs are unchanged, nobody is asked. If they grow, the app continues with the old version until the user agrees. A running app changes to the new version at its next start.

**Removing** an app ends its processes, its grants and its rights in databases. Data stays, because it belongs to the database. The user can delete it separately.

## 4. Grants

### 4.1 One record

```rust
struct Grant {
    id:     GrantId,
    holder: AppId,
    object: Object,           // database, app interface, file, 3D, camera, ...
    rights: Rights,           // depends on the kind of object
    from:   Source,           // Install | Prompt | Picked | PassedOnBy(GrantId)
    until:  Until,            // Revoked | Date | AppCloses | Once
}
```

A **capability** is a channel that was opened because of a grant. One grant can have several open channels, for example one per running pane. The broker keeps a table of them, so it knows what to close.

For a database, `rights` only says that a grant exists. The details are stored in that database, so that they cannot disagree with what fdb enforces.

### 4.2 Asking

| Situation | What happens |
| --- | --- |
| Needed, and in the manifest | Asked once, at installation |
| Optional in the manifest | Asked when the app first uses it, with a reason the app can add |
| Not in the manifest | Refused without a prompt |
| A single file | No prompt. Picking the file is the consent |
| Denied | The app gets `Denied`. After the second time it cannot ask again until the user changes it in the settings |

Prompts are drawn by the UI service outside the area of the app, one at a time. The buttons become active after half a second, so that a click meant for something else does not hit them. The text that an app adds is shown as a quotation of that app.

### 4.3 Passing on and revoking

An app can ask the broker to give another app a narrower copy of its own grant. This needs `may pass on` in the grant and an existing channel between the two. The new grant has the old one as its source.

**Revoking** a grant ends it and all grants that came from it:

| Object | What ends | What cannot be undone |
| --- | --- | --- |
| Database | The store removes the rights in fdb, ends the sessions and stops using their shared memory | Data the app has already read |
| Another app | The channel is closed. Both sides notice | Messages already received |
| File | Nothing more is handed out | An open handle stays valid until the app closes. The broker therefore restarts the app |
| 3D | The GPU process ends | |

### 4.4 Where data can flow

A permission is hard to judge alone. "May read notes" is harmless until the same app may write to a shared project. The broker therefore treats grants as a map and looks for paths:

- **Sources** are spaces and files that an app may read. Each has an **audience**, the people who can see it.
- **Drains** are spaces that an app may write to, also with an audience.
- **Links** are channels between apps.

If a path leads from a source to a drain whose audience contains people who cannot see the source, the broker shows it:

> With this permission, data from **Private notes** (only you) could reach **Project X** (5 people), through **Reports** and **Tasks**.

The same check runs when a member joins a space, because then its audience grows. The result says what is possible, not what an app does. An app could still pass data on by means that the runtime does not see ([3.5](frt_design_v1.md#35-what-a-hostile-app-can-still-do)).

## 5. Interface

Every app has one channel to the broker from the start. Everything else comes through it.

```text
interface Broker {
  Request(Want, reason) -> Granted(handle) | Denied     // may show a prompt
  PassOn(grant, rights, peer) -> Ok | NotAllowed
  PickFile(kinds, read | write) -> handle | Cancelled
  NewBuffer(size) -> BufferId, handle                   // to send large data to another app
  SendBuffer(BufferId, channel) -> Ok
  OpenPane(kind) -> Ok | NotAllowed
}
interface Lifecycle {                                   // implemented by the app
  Suspend(deadline) -> Ready                            // save drafts now
  Resume()
  Stop(deadline) -> Ready
  Revoked(grant)
}
```

Stores, the UI service and the sync service have a second, larger interface: opening a database, reporting that a pane is hidden, or asking for a store to be started because a message has arrived. Apps cannot reach it.

## 6. Life of a process

```mermaid
stateDiagram-v2
    [*] --> Starting: first use
    Starting --> Running: channel is ready
    Running --> Suspending: hidden
    Suspending --> Frozen: ready, or after 100 ms
    Frozen --> Running: visible again
    Frozen --> Stopped: memory needed, or unused for long
    Running --> Stopped: closed, crashed or over a limit
    Stopped --> Starting: opened again
```

### 6.1 Starting

| Step | Time here |
| --- | --- |
| Build the sandbox (namespaces, mounts, Landlock, filter) | 5 ms |
| Store: start, open and query a small database | 27 ms |
| App: load, first live queries, first picture | Not measured |

This is fast enough to start stores and apps on demand. Prepared processes in reserve are worth it only for the [GPU process](frt_ui.md#64-one-gpu-process-for-all-apps).

**Stores** start when an app opens the database or the sync service has a message for it, and end after some minutes without either.

### 6.2 Hiding and freezing

1. The UI service reports that all panes of an app are hidden.
2. The app gets `Suspend` and has 100 ms to save drafts. A hostile app can use this time and no more.
3. The broker freezes its process group. In my test, freezing took 0.2 ms and continuing 0.1 ms, in rare cases up to 27 ms and 4 ms.

An app with the right to run in the background is not frozen, but gets a small share of the processor.

**Services must never wait for an app,** since it could be frozen at any moment. This is a rule for the [IPC](frt_ipc.md#5-flow-control) and the [store](frt_store.md#5-live-groups).

### 6.3 Limits and ending

| | App | Store | Sync service |
| --- | --- | --- | --- |
| Memory | 1 GiB | 1 GiB | 256 MiB |
| Processes and threads | 64 | 64 | 32 |
| Share of the processor (weight) | 100 visible, 10 in the background | 200 | 50 |

These are starting values. The user can change them per app.

- **Too little memory in the system:** frozen apps end first, the one that was hidden longest at the front. Their state is in tables, so they come back as they were.
- **Over its own limit:** the kernel ends the process. The pane shows "Reports has stopped" with a button to start it again.
- **Crashes:** three within a minute, and the app stays closed until the user opens it.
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
| **B3** | Freezing, limits, restart after crashes | 20 hidden apps use no processor time. Killing any process leaves the others working |
| **B4** | Prompts and the flow of data | For random sets of grants, the shown paths equal those of a simple, slow reference program |
| **B5** | Channels between apps, passing on, buffers | An app can neither see nor guess which other apps are installed |

## 9. Questions for you

If you do not answer one, I continue with the assumption in the last column.

| # | Question | What depends on it | Assumption |
| --- | --- | --- | --- |
| 1 | **How do packages reach other people?** As a file, from a folder in a shared space, or from a store of apps? | Section 3.2 | As a file. A folder in a space can follow, since installing stays a separate decision |
| 2 | Must every package be **signed**, also while developing? | Build tool | Yes. The tool creates a key for the developer |
| 3 | May the runtime depend on **systemd**? | Section 7. Without it, starting, limits and freezing are our own code | Yes |

## Appendix A: tests

Made on 2026-12-23 as a normal user, kernel 7.0, systemd 259, bubblewrap 0.11.1.

- **Everything together:** a systemd user unit with limits, in it `bubblewrap`, the launcher with Landlock and filter, and the test program. All 26 attempts to break out failed there too ([sandbox](frt_sandbox.md#appendix-a-tests)).
- **Start** of `bubblewrap`, the launcher and a small program, without the unit: median 5.0 ms, at most 8.1 ms, 40 runs.
- **Limits** through `systemd-run --user`: a program in the sandbox with an endless loop and a quota of 50% used 500 ms per second. A program that wanted 200 MiB with a limit of 64 MiB was ended.
- **Freezing** by writing to `cgroup.freeze` of the unit, 20 times: frozen after 0.21 ms (median) and 27 ms (longest), no processor time while frozen, running again after 0.12 ms and 3.9 ms. Stopping the unit ended all processes in it.
- **Available to a normal user** are the controllers `cpu`, `memory` and `pids`. `io` is missing.
- Start of a store: from the [runtime design](frt_design_v1.md#appendix-a-measurements-and-tests).

**Not tested:** everything about packages, grants and prompts, and the file descriptor store.
