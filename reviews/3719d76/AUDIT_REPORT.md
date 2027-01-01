# Audit of `3719d76` · init specs

Commit of 2026-12-23, range `3719d76^..3719d76`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Needs Remediation** · 4 High, 10 Medium, 1 Low

This commit adds the first specifications of the runtime. They describe one consistent system, but the rules for synchronization have real gaps. A change that fails on its own device blocks all later changes of this device (F-001), and a move of the home has no way back for devices that are ahead (F-002). A stolen device holds the key of its person, which nobody can replace (F-003). Expensive live queries of one app slow down every commit (F-004). Today F-001, F-004, F-005, F-009, F-010 and F-012 are fixed, F-002 only in the specification, and F-014 for the log. F-003, F-006, F-007, F-008, F-011, F-013 and F-015 are still open, but most of them concern parts that are not built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A change that fails locally blocks all later changes of its device | `specs/frt_sync.md:157` |
| F-002 | High | After a move of the home, copies can stay different | `specs/frt_sync.md:186` |
| F-003 | High | A stolen device keeps the key of its person | `specs/frt_sync.md:30` |
| F-004 | High | Expensive live queries of one app slow down every commit | `specs/frt_store.md:74` |
| F-005 | Medium | Nothing signs a receipt, so the sync service can invent it | `specs/frt_sync.md:83` |
| F-006 | Medium | A new device trusts the copy of any member | `specs/frt_design_v1.md:650` |
| F-007 | Medium | One counter for ordered and merged changes makes false gaps | `specs/frt_sync.md:56` |
| F-008 | Medium | Merged data differs after a member becomes a reader | `specs/frt_design_v1.md:745` |
| F-009 | Medium | A copy does not say which messages it already contains | `specs/frt_design_v1.md:651` |
| F-010 | Medium | The limits of one app add up to more memory than the store has | `specs/frt_store.md:187` |
| F-011 | Medium | Whoever knows a hash can read the object, also from another space | `specs/frt_store.md:206` |
| F-012 | Medium | The store prepares the queries of a package before the user agrees | `specs/frt_broker.md:86` |
| F-013 | Medium | A server for messages sees hashes of contents | `specs/frt_sync.md:80` |
| F-014 | Medium | Log entries are deleted before every device has them | `specs/frt_design_v1.md:724` |
| F-015 | Low | Two promises contradict each other | `specs/frt_sync.md:217` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `AGENTS.md` (9)<br>`specs/frt_app.md` (251)<br>`specs/frt_broker.md` (272)<br>`specs/frt_design_v1.md` (961)<br>`specs/frt_ipc.md` (237)<br>`specs/frt_sandbox.md` (178)<br>`specs/frt_server.md` (181)<br>`specs/frt_store.md` (274)<br>`specs/frt_sync.md` (343)<br>`specs/frt_ui.md` (523) | R-01, R-02, R-03, R-04, R-05 |
| not reviewed | 3 files in an ignored directory (`AGENTS.md`) | — |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | hostile apps contained | `sub:docs` | Partial | F-004, F-010, F-011, F-012 | Rights are checked by fdb in the session of the app (specs/frt_store.md:50-63), but limits for time and memory are missing (specs/frt_store.md:74, :184-187) |
| R-02 | same log gives same rows, nothing lost | `sub:docs` | Broken | F-001, F-002, F-007, F-008, F-009, F-014 | specs/frt_sync.md:157, :176, :186; specs/frt_design_v1.md:651, :745 |
| R-03 | stolen device or hostile member contained | `sub:docs` | Partial | F-003, F-005, F-006, F-011 | Section 12 covers roles and signatures (specs/frt_sync.md:283-294), but not the person key, receipts and copies |
| R-04 | servers learn only metadata | `sub:docs` | Partial | F-013 | Envelopes are encrypted (specs/frt_sync.md:47-53), but hashes of contents are not (specs/frt_sync.md:76-80, :277) |
| R-05 | documents agree | `sub:docs` | Partial | F-014, F-015 | specs/frt_design_v1.md:724 against specs/frt_sync.md:259; specs/frt_server.md:25 against :120 |

## 4. Canonical findings

### F-001 · High · A change that fails locally blocks all later changes of its device

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:157`

**Issue.** A change that fails on its own device becomes a conflict, leaves the outbox and is not repeated. If the home has not received it yet, its number is missing forever. The home ignores every later number of this device, so none of its later changes is ever confirmed.

**Evidence.** specs/frt_sync.md:157 (state = conflict, do not repeat) → specs/frt_sync.md:176 (conflicts leave the outbox) → specs/frt_sync.md:137 (the home ignores a number that does not follow). Example: Ana makes changes 5, 6 and 7 offline. A foreign entry makes 5 fail. Ana sends 6 and 7, and the home waits for 5. The same happens if the user withdraws a change (specs/frt_design_v1.md:814).

**Fix.** Keep a failed change in the outbox as blocked, and send it like any other. Only its place in the log decides.

**Test.** Make three changes offline, let the first one fail because of a foreign entry, then connect. All three must get a place in the log.

**At HEAD.** Fixed in `3c79a81` (a blocked change keeps its number and stays in the outbox).

### F-002 · High · After a move of the home, copies can stay different

- **Severity / Confidence / Category / Slice / Req:** High / high / `architecture` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:186`

**Issue.** Entries that the new home does not have shall become unconfirmed again. Other devices have already applied them and cannot undo them, because the log keeps no old rows. So their copies differ from that of the new home. An entry whose author never comes back is lost, although users have seen it as *Confirmed*.

**Evidence.** specs/frt_sync.md:186 and specs/frt_design_v1.md:728 → specs/frt_sync.md:128 (`frt_log` has no old rows) → specs/frt_sync.md:149 (a device undoes only its own changes in the outbox). specs/frt_design_v1.md:661 recommends *Confirmed* for what must not happen twice, and the state diagram (:805-815) has no way back from it.

**Fix.** A device that is ahead gives its surplus entries to the new home and compares its copy with that of the new home. Apps and users must hear that these changes are open again.

**Test.** Move the home without the old one, while a third device has two more entries than the new home. All copies must be equal at the end, and no change may disappear silently.

**At HEAD.** Fixed in the specification by `40873bb` (specs/frt_sync.md:252-258). It is not built yet, it belongs to Y4.

### F-003 · High · A stolen device keeps the key of its person

- **Severity / Confidence / Category / Slice / Req:** High / medium / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_sync.md:30`

**Issue.** The key of a person signs which devices belong to this person, and the decisions of an owner. Any other device can remove a lost one, so each device needs this key. A thief can therefore certify a new device, remove the honest ones, or sign decisions as an owner. Removing the stolen device only changes the key of the spaces. The specification describes no way to replace the key of the person, and section 12 does not name this limit.

**Evidence.** specs/frt_sync.md:30 (what the key signs) → :36 (the old device signs the new one) → :37 (any other device removes the lost one) → :45 (only the epoch changes). specs/frt_sync.md:285 says that a device can be stolen.

**Fix.** Give a second device fewer rights, or describe how a person gets a new key. At least add the case to the table in section 12.

**Test.** Remove a stolen device, then let it certify another device with the old person key. Every other device must refuse that one.

**At HEAD.** Still present (specs/frt_sync.md:30, :36-37). Pairing of a second device is not built, and plans/ui_u2_plan.md:193 decides to copy the key. plans/sync_y3_results.md:114 names the risk.

### F-004 · High · Expensive live queries of one app slow down every commit

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:74`

**Issue.** An expensive live query only gives a warning to the developer. This developer can be the attacker. Live views are updated within each commit, so all other apps and the synchronization wait for them. No limit for their time exists.

**Evidence.** specs/frt_store.md:74 (only a warning) → :96 (`REFRESH SYNC`) → :187 (100 live queries). One `ROW_NUMBER()` view over 20,000 rows costs 47 ms per commit (specs/frt_design_v1.md:577). With 100 of them, a commit takes more than 4 s. The limit of 2 s (specs/frt_store.md:183) counts only for queries.

**Fix.** Limit the time that all views of one app may take in a commit. A view above it is given up, and the commit goes on.

**Test.** One app opens 100 such views, and a second app writes ten times per second. No write may wait longer than the limit.

**At HEAD.** Fixed (specs/frt_store.md:376, 50 ms for all views of an app together).

### F-005 · Medium · Nothing signs a receipt, so the sync service can invent it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03, R-04
- **Location:** `specs/frt_sync.md:83`

**Issue.** `Have` is the receipt for what a device has saved, but it is not in a signed envelope. The sync service faces the network and sends it. If it is taken over, it can claim that its device has everything. Partners then shorten their logs, and *Received by everyone* is wrong. That contradicts the promise that a taken-over service cannot forge messages.

**Evidence.** specs/frt_sync.md:24 (neither read nor forged) against :76-83 (`Have` without signature) → :130 (`frt_receipt`) → :259 (log entries stay until every device has them) and specs/frt_design_v1.md:662 (used before deleting the only original).

**Fix.** Let the store sign each `Have` with the key of its device.

**Test.** A sync service sends a `Have` with too high numbers. The partner must refuse it, and its log and its receipts must stay as they are.

**At HEAD.** Fixed in `9f6b7db` (all messages of the exchange are signed by the device). Receipts that others pass on are signed too, in the plan for Y4 (specs/frt_sync.md:117).

### F-006 · Medium · A new device trusts the copy of any member

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-03
- **Location:** `specs/frt_design_v1.md:650`

**Issue.** A new device loads the rows and the table of members from the store of any member. Copied rows carry no signatures of their authors. So a hostile reader can hand out changed rows, or a list in which he is an owner. The rule that every device refuses such changes does not help, because the new device never sees them as changes.

**Evidence.** specs/frt_design_v1.md:650-653 → specs/frt_sync.md:248-255 (no check of the copy) against specs/frt_sync.md:289. Only the later comparison of row sums can show it (specs/frt_sync.md:277). It does not say who is right.

**Fix.** Let the home sign a hash of rows, members and devices for a log number, and check the copy against it.

**Test.** A reader gives a new device a copy with one changed row and one changed role. The new device must refuse it.

**At HEAD.** Still present (specs/frt_design_v1.md:703). `validate_donor_snapshot` checks only the hash of the log, and crates/frt-sync/src/join.rs:678 compares the rows with a sum from the same donor.

### F-007 · Medium · One counter for ordered and merged changes makes false gaps

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `architecture` / `sub:docs` / R-02
- **Location:** `specs/frt_sync.md:56`

**Issue.** A device counts all its messages per space with one number. Ordered changes go to the home, and merged changes go to everybody directly. A device that gets a merged change without the ordered one before it sees a gap. So merged data waits for the home, although it should need none.

**Evidence.** specs/frt_sync.md:56 (one number per device and space) and specs/frt_design_v1.md:707 (a gap always means a missing message) → specs/frt_sync.md:91-92 (two ways) → :78 (`seen` means complete up to here). Example: the home is offline. Ana's ordered change 1 waits for it, and her counter change 2 goes to Bob. Bob cannot report 2 as seen.

**Fix.** Count ordered and merged messages separately.

**Test.** Alternate both kinds of changes while the home is offline. The merged ones must reach the others and be confirmed by them.

**At HEAD.** Still present (specs/frt_sync.md:58). Merging is not built.

### F-008 · Medium · Merged data differs after a member becomes a reader

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_design_v1.md:745`

**Issue.** Merged messages have no common order with changes of roles. The specification solves this only for the removal of a member. If an owner turns a writer into a reader, a device that gets the last message before this entry accepts it. Another device gets it afterwards and refuses it. Their copies stay different.

**Evidence.** specs/frt_design_v1.md:648 and :688 (each device checks the role of the author when a message arrives) → :745 (last valid message numbers only in the entry that removes a member).

**Fix.** Every entry that takes away a right must contain the last message number that still counts for each device of this person.

**Test.** Bob sends a merged change and becomes a reader at the same time. Deliver both in opposite orders to two devices. Their rows must be equal.

**At HEAD.** Still present (specs/frt_design_v1.md:799). Merging is not built.

### F-009 · Medium · A copy does not say which messages it already contains

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:docs` / R-02
- **Location:** `specs/frt_design_v1.md:651`

**Issue.** A joining device copies the shared tables, the log and the outbox, but not `frt_seen`. It therefore does not know which messages are already part of the rows. Partners send merged messages again, and the device applies them a second time. A device that returns after a long absence has the same problem with its own changes: one that was confirmed meanwhile stays in the outbox and is applied again on top of the copy.

**Evidence.** specs/frt_design_v1.md:651 (what is copied) → specs/frt_sync.md:129 (`frt_seen` holds the newest message per author) → specs/frt_sync.md:83 (duplicates have no effect only because of these numbers) → :259 (a device that returns joins again and keeps its own changes).

**Fix.** Copy `frt_seen` together with the rows. Remove own changes from the outbox that it already covers.

**Test.** A device makes a counter change, the home confirms it, and the device gets a new copy before it hears of that. The counter must go up once, and the outbox must be empty.

**At HEAD.** Fixed in `64e2a74` for joining (specs/frt_sync.md:333). The return after a long absence is planned for Y4 (specs/frt_sync.md:358).

### F-010 · Medium · The limits of one app add up to more memory than the store has

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_store.md:187`

**Issue.** Each limit is reasonable alone, but together they exceed the process. 100 live queries with 4 MiB of waiting changes each need 400 MiB. Four queries with 64 MiB use the whole memory of fdb for all apps. The memory of live views has no limit at all. The kernel ends the store above 1 GiB, and every app that uses this database stops with it.

**Evidence.** specs/frt_store.md:114 and :187 (4 MiB for each of 100) → :184 and :186 (4 times 64 MiB) against :44 (256 MiB for all) → :96-98 (views keep a second copy of the rows in memory) → specs/frt_broker.md:214 and :221 (1 GiB, then the kernel ends the process).

**Fix.** Add one limit per app for everything that waits, and one for the memory of all its views.

**Test.** One app opens 100 live queries on long rows and takes no bundle, while another app writes. The store must stay below its limit, and the other app must not notice anything.

**At HEAD.** Fixed for waiting changes in `3a6be5a` (16 MiB together, specs/frt_store.md:373), and for views in `09390a5` (64 MiB per app, :375). Four queries can still use all 256 MiB, and others then get `Busy` (crates/frt-store/src/answer.rs:71).

**Checked.** The limits and their sum are in the text. Whether waiting changes and views count towards the 256 MiB of fdb is not stated there, so the kill by the kernel is a conclusion and not a certainty.

### F-011 · Medium · Whoever knows a hash can read the object, also from another space

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01, R-03
- **Location:** `specs/frt_store.md:206`

**Issue.** The rights of an object depend on the row that names it. But an app can write any hash into a row of its own, and then read the object through this row. Equal content is stored once for the whole database. So an app can test whether a file exists, and can read it if it knows the hash. A member of one space can do the same with files of another space, since a request names only the hash.

**Evidence.** specs/frt_store.md:204 (equal content is stored once) → :205-206 (`GetObject` checks only the row) → specs/frt_ipc.md:49 (`PutObject` returns the hash, a batch can contain it) and specs/frt_sync.md:80 (`Need { object hash, range }` names no space). The specification claims the opposite: nobody can test whether a certain file exists.

**Fix.** An object belongs to a space. An app can only refer to an object that it has just added or can read in a row.

**Test.** App A writes the hash of a private file of app B into its own row and calls `GetObject`. The answer must be the same as for an unknown hash.

**At HEAD.** Still present in the specification (specs/frt_store.md:447). plans/store_s5_plan.md:168 and :170 decide the right rule, and nothing is built yet.

### F-012 · Medium · The store prepares the queries of a package before the user agrees

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-01
- **Location:** `specs/frt_broker.md:86`

**Issue.** The store prepares the queries of a new package in a session with the rights of this app. Only afterwards does the user see the page with its needs. So the rights must exist before anybody has accepted them. Hostile SQL also reaches the parser of fdb in the process that holds the data, for every package that somebody only looks at.

**Evidence.** specs/frt_broker.md:86-87 (prepare first, then ask) → specs/frt_store.md:69-71 (in a session of that app, fdb checks the rights) against specs/frt_design_v1.md:264 (a hostile app cannot attack the parser of fdb).

**Fix.** Check the queries in a sandboxed process without a database. Set rights in the store only after the user has accepted.

**Test.** Open a package and decline it. The store must not have been called, and no right and no file may remain.

**At HEAD.** Fixed (specs/frt_broker.md:143-145).

### F-013 · Medium · A server for messages sees hashes of contents

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-04
- **Location:** `specs/frt_sync.md:80`

**Issue.** The server is an ordinary partner in the exchange. It therefore sees `Need` with the plain hash of an object, and the sum of all rows in `Have`. With the hash, it can test whether a team has a known file. The specifications promise that it sees only encrypted messages, sizes, times and addresses.

**Evidence.** specs/frt_server.md:47 (one more partner) → specs/frt_sync.md:76-80 (plain `Have` and `Need`) and :277 (the row sum is in `Have`) → specs/frt_store.md:199 (the hash is that of the content) against specs/frt_server.md:59 and specs/frt_design_v1.md:776.

**Fix.** Name objects outside of envelopes by a hash that is keyed with the key of the epoch. Do not send the row sum to a server.

**Test.** Record everything that a server gets while a team shares a known file. Neither the hash of the file nor the row sum may occur in it.

**At HEAD.** Still present (specs/frt_sync.md:83, :377). The transfer of objects over a server is not built.

### F-014 · Medium · Log entries are deleted before every device has them

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-02, R-05
- **Location:** `specs/frt_design_v1.md:724`

**Issue.** The design deletes log entries once every member has received them. A member counts as soon as one of their devices has the change. A second device that was off then misses these entries. The sync specification says that every device must have them.

**Evidence.** specs/frt_design_v1.md:662 (at least one device per member) → :724 (delete once every member has received them) and :741 (the same for merged rows) against specs/frt_sync.md:259 and :218.

**Fix.** Say "every device" in all four places.

**Test.** Bob has two devices, and one is off. Ana's change reaches the other one. The entry must stay until the second device has it.

**At HEAD.** Fixed for the log in `40873bb`. The sentence about merged rows is still present (specs/frt_design_v1.md:795).

### F-015 · Low · Two promises contradict each other

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-05
- **Location:** `specs/frt_sync.md:217`

**Issue.** First, a device with a clock one hour ahead wins for up to an hour, but the next sentence refuses values that are more than five minutes ahead until their time has come. Such a value would then replace newer ones an hour later. Second, an app shall not notice whether a space uses a server, but it gets `Offline` and is told where its query ran.

**Evidence.** specs/frt_sync.md:217. specs/frt_server.md:25 against specs/frt_server.md:120 and specs/frt_store.md:157.

**Fix.** Decide what happens with a value from the future when its time has come. Write that an app can notice a server, but cannot ask for one.

**Test.** A device with a clock one hour ahead changes a title. Another device changes it afterwards. After an hour, all devices must show the value that the specification names.

**At HEAD.** Still present (specs/frt_sync.md:289, specs/frt_server.md:25).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-003 (A stolen device keeps the key of its person)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-006 (A new device trusts the copy of any member); F-011 (Whoever knows a hash can read the object, also from another space); F-013 (A server for messages sees hashes of contents)
- `dom:architecture`: F-007 (One counter for ordered and merged changes makes false gaps); F-008 (Merged data differs after a member becomes a reader)
- `sub:docs`: F-015 (Two promises contradict each other)

Nothing to do at HEAD: F-001, F-002, F-004, F-005, F-009, F-010, F-012, F-014

## 6. High-leverage tests to add

- A reader gives a new device a copy with a changed role. The new device must refuse it (F-006).
- A model with random deliveries, a move of the home, changes of roles and both kinds of data must end with equal copies (F-001, F-002, F-007, F-008).
- One hostile app uses every limit at the same time, while the memory of the store and the delay of other writers are measured (F-004, F-010).

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by one reviewer at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. The commit itself was neither built nor tested.

**Not verified:**

- All measurements, and the statements about the kernel and other projects, were not repeated.
- specs/frt_sandbox.md forbids memory that is writable and executable. I could not confirm whether a buffer that the app fills through one mapping can later be mapped as executable through another one.
- specs/frt_sync.md:186 does not say against which state the role of the owner is checked when he names a new home. A removed owner might capture devices that have not heard of his removal.
- A device with a newer schema version may have more columns than others (specs/frt_store.md:167-171). It is not written whether the row sum then counts only common columns.
- Three files of the commit lie in an ignored directory and were not read.
