# Implementation plan: broker, step B4

- **Specification:** [broker](../specs/frt_broker.md), sections [4.2](../specs/frt_broker.md#42-asking), [4.4](../specs/frt_broker.md#44-where-data-can-flow) and [5](../specs/frt_broker.md#5-interface), and step B4 of its [order of work](../specs/frt_broker.md#8-order-of-work)
- **Depends on:** B3 ([results](broker_b3_results.md)) and Y3, of which it uses only `Members` and `MembersChanged` ([contract](sync_y3_plan.md#31-what-other-plans-can-build-on)). Names of people and spaces come from [phase B of Y4](sync_y4_plan.md#6-b--names-of-people-and-spaces). Until then, prompts show a short form of the key
- **Overlaps:** phase F of Y3 changes `serve.rs` and `broker.frt` too. Do not work on both at once
- **Next to:** [U2](ui_u2_plan.md), which draws what this plan asks for. Both build on [section 3.1](#31-the-contract-with-the-ui-service), so they can be built at the same time
- **Results:** [phases A and B](broker_b4_results.md)
- **Decisions:** [D1 to D9](#4-decisions) were accepted on 2026-12-29. D1, D5, D6 and D7 change what the specs say
- **Waiting on you:** nothing. On 2026-12-31, the user decided that a notice also appears when somebody is removed from a space (item 6 of [phase D](#8-d--when-the-audience-grows))

## 1. Goal

An app can ask for more than it has, and the user sees what a yes would make possible: which data could reach whom, and through which apps.

**Done when**

- for random sets of grants, the shown paths equal those of a simple, slow reference program,
- an app gets an optional right that the user left out at installation, after one prompt and without a restart,
- after the second no, the app cannot ask again until the user changes it in the settings, also after a restart of the broker,
- a picked file reaches the app or its store, and no other file does,
- inviting somebody shows beforehand what this person could get to see through apps,
- an open prompt holds up nobody: other apps still get their answers within 5 ms,
- without a UI service, every question ends with a clear answer and no app hangs,
- every planted mistake of [phase G](#11-g--prove-that-it-holds) is found.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| `Request` for optional items of the manifest | Drawing the prompt | U2 |
| The map of data flows through spaces and tables | Links through channels between apps, passing on, combining two grants | B5 |
| `PickFile` for reading and writing, for an app or its store | Cutting a picked file into parts | [S5](store_s5_plan.md) |
| `OpenPane` | Where the pane goes | U2 |
| What happens when the audience of a space grows | Connectors as drains | B6 |
| A list of all grants and paths for the settings | The settings page itself | U2 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | The contract with the UI service, and a stand-in for tests | |
| **B** | The map of data flows | |
| **C** | Asking: queue, answers, memory of refusals | A, B |
| **D** | When the audience of a space grows | B, C, Y3 |
| **E** | Picking files | A |
| **F** | More panes | A |
| **G** | Random runs, hostile apps, planted mistakes | A to F |
| **H** | Measurements and decision | G |

## 2. What was checked beforehand

I read the code at `98aa6da` and ran small programs on this computer (Ubuntu 26.04, GNOME 50.1, kernel `7.0.0-56-generic`, a virtual machine with 7 processors).

**What the broker does today**

| Fact | Consequence |
| --- | --- |
| **An app can ask only for `RequestDatabase(name)`.** Whatever the user left out at installation is lost until the next update | `Request` in [phase C](#7-c--asking) |
| `GrantSource` already has `Prompt` and `Picked`, and `GrantUntil` has `AppCloses` and `Once`. Nothing creates them | Used here for the first time. `Once` is not needed ([D6](#4-decisions)) |
| **Every call ends after 30 s.** `expire_deadlines` answers with `Timeout`, and people think longer than that. The time can be set per call (`set_call_deadline`), and the caller has no limit of its own | A question to the user gets 10 minutes |
| **Services cannot call their clients** ([B3](broker_b3_plan.md#4-decisions)). The UI service is a client of the broker | The broker sends an event, and the UI service fetches the prompt with a call ([3.1](#31-the-contract-with-the-ui-service)) |
| The broker knows spaces only as numbers. It knows neither their names nor who is in them | From `Members` of Y3 and the names of Y4 |
| `ChangeGrant` in `StoreControl` can already widen and narrow the rights of a running app | A yes needs no restart |
| **Apps cannot send file handles at all.** The filter lets `sendmsg` through for no app | "The app passes on the handle of a picked file" in the [spec of the store](../specs/frt_store.md#92-operations) is impossible. The broker gives the file to the store itself ([D7](#4-decisions)) |
| `FileFd` accepts every regular file, whether it can be written or not | The receiver also checks the access mode |
| An app may call `write` and `lseek`, but not `pwrite64` or `ftruncate` | Enough for writing a file from beginning to end |
| The broker uses no D-Bus. It starts `systemd-run` as a program | It stays that way ([D8](#4-decisions)) |

**The map of data flows.** I wrote the search in three ways and compared them with a slow reference that spreads marks until nothing changes, on 2,000 random sets of up to 7 apps, 8 spaces and 6 people.

| Links that the map knows | Pairs of source and drain | Against the reference |
| --- | --- | --- |
| Only within one app (what the spec describes, as long as there are no channels) | 9,255 | **2,740 missed, 23% of all** |
| Also through spaces: one app writes there, another one reads | 12,636 | 641 too many |
| **Through tables of a space** | 11,995 | **Equal in all 2,000 sets** |

| Fact | Consequence |
| --- | --- |
| **Two harmless apps are enough.** Reports reads **Private notes** and writes into a private space. Tasks reads that one and writes into **Project X**. No single grant looks bad, and the spec shows nothing | Tables that one app writes and another one reads are links ([D1](#4-decisions)) |
| A map of whole spaces warns of ways that do not exist, because the second app cannot read the table | Tables, not spaces |
| Searching from each table took **19 s** for 60 apps, 300 spaces and 20 tables | First which app reaches which app, then from each space. The same result in **21 ms** |
| 21 ms is still four times what the broker loop may take | The worker computes it, never the loop |
| One more grant added no new pair in more than half of the sets, and 19 in the worst | Show only what is new, and group it |

**Picking a file.** GNOME offers the usual dialog as `org.freedesktop.portal.FileChooser`, version 4, on this computer. A program needs D-Bus to use it. `zbus` brings 64 packages. The dialog can be attached to our window, because the desktop offers `zxdg_exporter_v2`.

**Not checked**

- The dialog itself: whether it is really attached to the window, and what it returns for files on network drives and in containers. I did not want to open windows on your screen. Phase E begins with this.
- Desktops without the portal.
- How people understand the text of a path. That needs people.

## 3. Structure

```text
frt/crates/
  frt-broker/
    interfaces/shell.frt   new: Shell, between broker and UI service
    interfaces/broker.frt  Broker + Request, PickFile, FinishFile, OpenPane. State + refusals
    src/flow.rs            new: the map. Pure: grants, rights and members in, paths out
    src/ask.rs             new: queue of prompts, who may ask, what a yes does. Pure, like life.rs
    src/pick.rs            new: starts frt-pick, checks the handle, finishes written files
    src/shell.rs           new: serves Shell
    src/serve.rs           hands calls to ask.rs, and long work to the worker
  frt-pick/                new program: one dialog, one handle, then it ends. The only one with zbus
  frt-sim/src/flow.rs      --test flow: random grants against the slow reference
```

**`ask.rs` has no clock, no socket and no process,** as with `life.rs`. Time and events go in, actions come out.

```mermaid
sequenceDiagram
    participant A as App
    participant B as Broker
    participant W as Worker
    participant U as UI service
    A->>B: Request(item, reason)
    B->>B: In the manifest? Refused twice?
    B->>W: New paths with this item
    W-->>B: Notes -> Reports -> Tasks -> Project X
    B-->>U: event PromptsChanged
    U->>B: Prompt()
    B-->>U: Prompt 17, with paths and names
    Note over U: active after 0.5 s
    U->>B: Answer(17, Allow)
    B->>W: State, then rights in the store
    W-->>A: Granted(channel)
```

### 3.1 The contract with the UI service

Fixed, so that U2 can be built at the same time. Names can still change, the content cannot without correcting [U2](ui_u2_plan.md). `Shell` is served by the broker, and only the UI service that it has started itself gets this channel.

```text
interface Shell @1 {
  // Prompts. At most one is open. Prompt() returns the same one until it is answered or gone.
  Prompt() -> Some(Prompt) | None
  Answer(number, Allow(spaces: [u64]) | Install(items) | Deny | Close) -> Ok | TooEarly | Gone
  event PromptsChanged() @coalesce

  // Panes. The app gets the other end of the channel.
  event PaneWanted(pane: u64, launch: u64, app: AppName, kind: text, channel: handle<channel>)
  event PaneGone(pane: u64)
  PaneClosed(pane: u64)
  SetVisible(launch: u64, visible: bool)
  SetFocus(launch: u64?)
  Dropped(launch: u64, files: [text])           // addresses of files that were dropped on an app. Like picked ones

  // For the settings and the bar at the bottom
  Apps() -> stream AppInfo                      // with its limits, its rights, and what was refused
  Grants(app: u64) -> stream GrantInfo
  Paths() -> stream Path
  Revoke(grant: u64)
  AllowAgain(app: u64, item: text)              // forgets refusals
  Start(app: u64), Stop(launch: u64)
  Layout() -> bytes, SetLayout(bytes)           // at most 64 KiB
  WindowHandle(text)                            // so that a dialog can be attached to a window
  event StatusChanged() @coalesce
}

record Prompt {
  number: u64, app: AppName, publisher: bytes, launch: u64?,   // nobody has started an app that is new
  kind:   Item(needs: text, spaces: [SpaceName])      // Request
        | Grows(space: SpaceName, who: PersonName, own: bool)    // somebody joins
        | Install(version, previous, is_new_publisher, items: [InstallItem], unavailable: [text]),
  reason: text?,                                      // of the app, at most 200 characters
  paths:  [Path], more: u32,                          // at most 5, and how many others
  may_miss_paths: bool,
}
record Path { from: SpaceName, to: SpaceName, through: [AppName], seen_by: [PersonName], more: u32 }
```

- **`Install`, the limits and the rights** were [added in phase F of U2](ui_u2_results.md#f--popups-prompts-and-settings), which draws them.
- **The calls of Y3** (`Invite`, `Look`, `Join`, `Leave`, `RemoveMember`, `Members`, `SpaceState`, `SetNetwork`, `SetPower`) and its two events are on the same channel.
- **Phase G of U2 has built them** as [calls for pages](ui_u2_results.md#g--status-invitations-names-pairing): `Spaces`, `Members`, `Invite`, `Look`, `Join`, `Leave`, the computers of the user, pairing, and the network. `Invite` first answers with the new paths, if there are any, and needs a second call that agrees.
- **`AppName`, `SpaceName` and `PersonName`** contain the text and where it comes from: chosen by this user, by the owner of the space, or by the person or app itself. The UI service shows the difference.
- **Everything survives an end of the UI service.** A new one calls `Prompt()` and gets the open question again. Prompts are not stored: if the broker ends, so do the apps that asked.
- **For tests,** `frt-broker` has a stand-in that answers prompts from a list. U2 has one that asks them.

## 4. Decisions

**All accepted on 2026-12-29.**

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **Tables that one app writes and another one reads count as links,** next to channels between apps | Without them, 23% of the paths were missing in my trial | As in the spec. Simpler, but the warning is wrong exactly where two apps work together |
| **D2** | **Rows and columns are not looked at.** If a right has a condition, the map treats it like the whole table | Whether two conditions exclude each other cannot be decided in general. A path too many is better than one too few | Compare simple conditions such as `kind = 'public'` later |
| **D3** | **Only new paths are shown,** at most five, grouped by drain. All of them are in the settings | A person reads one or two lines. What was already possible before is not the question | Always everything |
| **D4** | **`Close` is neither yes nor no.** The app gets `Denied` and may ask again after its next start. It does not count as a refusal | Closing often means "not now" | Count it as no. After two, the app is quiet for good |
| **D5** | **When somebody else lets a person into a space, nothing is stopped.** The user gets a notice with the new paths and can take the right away with one click | It has happened already, and the user cannot undo it. If apps stopped, every new member would break the work of all others | Writing into this space waits until the user has answered. Safer, and very annoying in a space with 300 people |
| **D6** | **A picked file is a source only in the settings, never a reason for a prompt.** The right ends with the app | The user has just chosen this file for this app. The broker cannot open it again without a path, and stores none | Keep the path, so that "recent files" work. Later, with a grant of its own |
| **D7** | **The app says where the picked file goes: to itself or to its store.** The broker sends the handle to the store and gives the app a number | An app cannot pass on a handle, and it should not have to: a 20 GB model does not need to pass through the app at all | Allow apps to send handles. This would open the whole class of attacks that the [IPC](../specs/frt_ipc.md) avoids |
| **D8** | **A small program shows the dialog of the desktop,** one process per dialog. The broker only gets a handle | The broker has all rights and stays without D-Bus and 64 packages. The dialog is the one that people know, with their folders and drives | A dialog of our own in the UI service. The broker would have to list folders |
| **D9** | **A file is written next to the old one and takes its place at the end,** with `FinishFile` | An app that ends in the middle does not destroy the old file | The app gets the file itself, open for writing |

## 5. A — The contract

1. Write `shell.frt` as in [3.1](#31-the-contract-with-the-ui-service). A `Prompt` with 5 paths and long names must fit into 64 KiB, so names have at most 64 characters, and longer ones are cut by the broker.
2. `shell.rs` serves it. The broker starts the UI service, like the sync service, and restarts it with growing pauses. While it is away, `SetVisible` keeps its last values for 5 s, then all apps count as hidden.
3. The calls of today's library (`start_app`, `set_visible`, `revoke`, `stop_apps`) stay for tests and for the command line. `Shell` uses the same functions.
4. Write the stand-in for the UI service, with a list of answers and delays.

**Exit check.** The stand-in opens an app, gets its pane, hides it, answers a prompt and ends in between. A second program that connects gets no `Shell`. 0 wakeups in 60 s if nothing happens.

## 6. B — The map of data flows

`flow.rs`:

1. **In:** for each app and database, the tables that it can read and write in each space, from manifest and choices. The members of each space. **Out:** pairs of source and drain, with the shortest way between them.
2. **Three steps:** which app writes a table that another one reads. Which app reaches which. Then for each space: who reads it, whom these reach, and where they write.
3. **A pair is shown if** the drain has members who are not members of the source. The same person with two devices counts once.
4. **The way:** the shortest one, and among equal ones that with the smallest numbers. So the same question always gives the same answer.
5. **An app without a space of its own** (`spaces` is empty in the choices, meaning all) reads and writes also those that come later. The map is computed with the spaces that exist.
6. **What is new:** paths with the change, minus paths without it. A path counts by its source, its drain and the people. If only the way is another one, it is not new.
7. **Never in the loop.** The worker computes it from a copy of the state. If the state has changed when the result is there, it computes again, at most three times. Then it answers with what it has, plus the note that it may be incomplete.
8. Writing a mark in a table counts as writing, also if only one column can be changed. An `UPDATE` or `DELETE` can carry one bit at a time. The slow reference does the same.

**Exit check.** `frt-sim --test flow`: 100,000 random sets of up to 8 apps, 10 spaces, 8 people and 5 tables. The pairs equal those of the slow reference. Each shown way exists, and none is shorter. 60 apps, 300 spaces and 20 tables take less than 100 ms.

## 7. C — Asking

1. **`Request(item, reason)`** names a line of the manifest, for example `database "tasks"`, table `history`. The broker compares it with the parsed manifest:

   | Situation | Answer |
   | --- | --- |
   | Already granted | `Granted`, without a prompt |
   | Not in the manifest | `Denied`, and a line in the list of attempts |
   | Refused twice | `Denied` |
   | Optional, asked for the first or second time | A prompt |
   | Nobody sees the app | Waits until the app is visible, at most as long as the call |
   | The same app is already waiting for an answer | `Busy` |
   | There is no UI service | `Unavailable` after 30 s |

2. **`RequestDatabase` stays as it is** for what the app already has. `Request` for a database that was left out returns the channel at once after a yes.
3. **One prompt at a time,** in the order of asking, first those of the app that has the focus. An app has at most one in the queue, so 50 hostile apps cannot hide the question of an honest one for long: each waits its turn, and after a no the app cannot come back twice.
4. **The user chooses the spaces** in the prompt, as at installation. If the choice makes other paths, `Answer` is not needed again: the prompt contains the paths for all spaces that can be chosen, each with its spaces, and the UI service shows those that fit.
5. **`TooEarly`:** the broker notes when it handed out the prompt and refuses an `Allow` within 500 ms. The UI service has the same rule for its buttons. Two places, because a click meant for something else is the most likely mistake.
6. **After a yes,** in this order: new state on disk, then rights in the store (`ChangeGrant`), then the answer. If the store does not confirm, the app gets `Unavailable`, and the right is there at the next start of the store.
7. **Refusals** are part of the state: `Refusal { app, item, times }`. They are deleted with the app, by `AllowAgain`, and when an update changes this item in the manifest.
8. **If the app ends, is hidden for more than 10 minutes, or is updated,** its prompt disappears. A yes that arrives afterwards gets `Gone` and changes nothing.
9. **The reason** is text from a hostile app. Control characters and line breaks are removed, also those that change the direction of writing. At most 200 characters.

**Exit check.** Each line of the table is a test. An app gets an optional table, reads it, loses it by `Revoke`, asks again. After the second no and a restart of the broker, no prompt appears. While a prompt is open for a minute, another app gets its database within 5 ms.

## 8. D — When the audience grows

1. **Inviting:** before `Invite` returns a text, the broker computes the map with one more person who sees nothing else. If there are new paths, `Invite` returns `Ask(prompt)` first. After a yes, it creates the invitation.
2. **Somebody else invites:** `MembersChanged` arrives. The worker compares the map before and after. If there are new paths, a notice appears ([D5](#4-decisions)). It is the same `Prompt` with `own: false`, but it waits behind all real questions, and answering is not urgent.
3. **`Deny` in such a notice** takes the space of the drain out of the choices of the last app on the way. If the app then has no space left, the grant ends.
4. **Several at once:** if ten people join within a minute, there is one notice.
5. **While the broker was not running,** others may have joined. It stores the hash of the members of each space for which it has shown a map, and compares after the first report.
6. **Somebody is removed or leaves:** this can make new paths too. While Bea is in spaces A and B, an app that copies from A to B shows her nothing new. Once she is removed from A, the same app still carries new rows of A to her. So the worker compares the maps as in item 2, and if there are new paths, the same notice appears, also if the user has removed the person. The removal never waits for it. Decided by the user on 2026-12-31.

**Exit check.** Two stores connected by the queue of Y3: Ana invites Eva and sees that Eva could get **Private notes** through Reports. Bob invites Max, and Ana gets a notice. After `Deny`, Reports can no longer write into the space, and its other rights are unchanged. 10 joins in one minute, one notice. Bea is in two spaces, and an app copies from the first to the second: after she is removed from the first, Ana gets a notice. Without such an app, she gets none.

## 9. E — Picking files

1. **First open the points of [section 2](#2-what-was-checked-beforehand).** A test window of our own, the dialog attached to it, files from a network drive.
2. **`PickFile(kinds, mode, to)`:**

   ```text
   PickFile(kinds: [text], Read | Write(suggested name), Me | Store(database))
       -> Read(handle<file>, name)          // for the app
        | Write(handle<file>, name, number) // then FinishFile(number) -> Ok | Failed
        | Given(number, name, size)         // the store has it, for the import of S5
        | Cancelled | Unavailable
   ```

3. **`frt-pick`** gets the kinds and the window over a socket from the broker, shows the dialog, opens the chosen file itself and sends the handle back. It ends after one dialog, or if the broker does. It has a scope of its own, no access to the folder of the runtime, and it never gets a channel to an app.
4. **The broker checks the handle:** a regular file, opened with the right mode and nothing more, `O_PATH` refused, not in the folder of the runtime. It passes on only the last part of the path.
5. **`Store(database)`** needs the right to write into this database. The file goes through `StoreControl.GiveFile(app, number, handle, name)`. The store keeps it for the app until it is used, or until the app closes its channel.
6. **Writing:** the file is created next to the target as `.<name>.frt-<random>`. `FinishFile` calls `fsync`, renames it and calls `fsync` on the folder. If the app ends before, the file is deleted. After a crash of the broker, the next `PickFile` in this folder does it.
7. **Only a visible app** can ask, only after a click or key in its pane within the last 5 s, and only one dialog at a time. The UI service reports input with `SetFocus`, not its contents.

**Exit check.** An app in the real sandbox reads a picked file and cannot open its neighbour. It writes one, is killed in the middle, and the old file is unchanged. A dialog that is closed gives `Cancelled`. A file of 20 GB reaches the store without the app reading a byte. `frt-escape` passes unchanged.

## 10. F — More panes

1. **`OpenPane(kind) -> Opened(channel) | NotAllowed`.** `kind` is a name from the manifest (`panes = ["details"]`), so that the layout can be restored without the app inventing kinds.
2. At most 8 panes per app, and one call per second. The app must be visible.
3. The broker creates the pair of channels and sends one end to the UI service with `PaneWanted`. The first pane of an app comes the same way, without a call.
4. **An app is visible as long as one of its panes is.** `SetVisible` counts per launch, as today. The UI service adds up its panes.
5. The UI service can refuse a pane. The app then notices that the channel closes.

**Exit check.** One app with three panes, two of them hidden and then the third: it is frozen only after the third. A pane that is closed does not end the others. The ninth gets `NotAllowed`.

## 11. G — Prove that it holds

1. **Random runs (`--test ask`)** of `ask.rs`: apps that ask, end, are hidden, updated and removed. Answers that are late, early, double or missing. UI services that end. 200,000 runs against a simple model. Afterwards, no call is open, no prompt is left over, and no right exists without a yes.
2. **Hostile apps,** each line is a test in the real sandbox:

   | Attempt | Result |
   | --- | --- |
   | Asks 1,000 times per second | `Busy`, and the limit of calls. Nobody else waits |
   | Asks for something that is not in the manifest | `Denied`. Nothing appears |
   | Gives a reason of 1 MB, or one that looks like the text of the runtime | Cut, cleaned, shown as a quotation |
   | Asks while hidden, so that the prompt surprises the user in another app | Waits until it is visible |
   | Opens a file dialog without a click | Refused |
   | Uses the number of another app's picked file | `Denied`, as for a number that does not exist |
   | Uses an app name that looks like another one | The publisher is shown too, and new ones are marked, as at installation |
   | Writes a file without end | It ends at 4 GB (`RLIMIT_FSIZE`, set by the launcher). The old file is unchanged |

3. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Ignore links through tables |
   | 2 | Treat a right to delete as harmless |
   | 3 | Compare the audiences the wrong way round |
   | 4 | Count two devices of a person as two people |
   | 5 | Show all paths instead of the new ones |
   | 6 | Compute the map in the loop |
   | 7 | Answer the app before the state is on disk |
   | 8 | Accept an `Allow` after 100 ms |
   | 9 | Forget refusals at a restart |
   | 10 | Count `Close` as a refusal |
   | 11 | Give a late yes to the next app in the queue |
   | 12 | Keep a prompt whose app has ended |
   | 13 | Accept a picked file that can also be written |
   | 14 | Pass on the whole path |
   | 15 | Rename the written file without `fsync` |
   | 16 | Take away the whole grant instead of one space |
   | 17 | Miss a member who joined while the broker was not running |
   | 18 | Give `Shell` to an app |

**Exit check.** All runs and tests pass, all 18 mistakes are found, and the unchanged copy has none. The tests of B1 to B3 still pass, also `frt-escape`.

## 12. H — Measure and decide

In a release build, alone on the computer:

| | The design has to change if |
| --- | --- |
| Answers to other apps while a prompt is open and a map is computed | More than 6.4 ms (p99), what B3 reached |
| From `Request` until the UI service has the prompt, 10 apps and 20 spaces | More than 50 ms |
| From `Allow` until the app has its channel, store running | More than 100 ms |
| The map with 60 apps, 300 spaces, 20 tables | More than 100 ms |
| Memory of the broker with this map | More than 32 MB more than before |
| Starting `frt-pick` until the dialog is asked for | More than 300 ms |

Also without a limit: how many paths a typical set of five apps and ten spaces shows. If it is more than three per prompt, D2 and D3 need another look.

Then write `broker_b4_results.md` and correct the specs: [broker](../specs/frt_broker.md) (4.2, 4.4 with tables as links, 5, order of work), [store](../specs/frt_store.md#92-operations) (how a picked file reaches the store) and [app library](../specs/frt_app.md#7-other-apps-and-files).

## 13. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --test flow --runs 100000      # from B
cargo run --locked --release -p frt-sim -- --test ask --runs 200000       # from C
```

- After building, run the test programs next to each other, each with its own folder. Measurements run alone.
- Tests open no window and no dialog on the desktop of whoever runs them. Phase E uses a headless desktop of its own, as [U2](ui_u2_plan.md#2-what-was-checked-beforehand) does.
- Each phase leaves everything passing and is one commit.

## 14. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| Too many paths, so that nobody reads them | H, and with real apps | Group more. Offer "this app may write only into private spaces" as a choice |
| People click yes without reading | With real people | The prompt names people and spaces, not rights. Nothing that is needed for work comes as a prompt, only at installation |
| The map says "possible" and people read "happens" | With real people | The text says "could". A list of what an app has really written is possible later, since the store sees every batch |
| B4 and U2 understand the contract differently | When both meet | One file, two stand-ins, and a test that runs both stand-ins against each other |
| The portal behaves differently on other desktops | E | `frt-pick` is small. It can get a dialog of its own |
