# Audit of `0aede16` · plans: add U2, B4, A2, Y4, O1 and S5

Commit of 2026-12-28, range `0aede16^..0aede16`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Needs Remediation** · 3 High, 13 Medium, 5 Low

The commit adds six plans: interface (U2), broker (B4), app tools (A2), sync (Y4), server (O1) and objects (S5). They are complete, name what was tried, and all 199 links in them are valid. Three promises would not be kept if the plans were built as written: a returning device believes any copy (F-001), the mailbox server could read names and addresses (F-002), and an invited device is not let into the relay that it needs for joining (F-003). All three are still in the plans of today, and none of these parts is built yet. Two findings were corrected later (F-004, F-016), and two others in part (F-010, F-014).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | A returning device believes the copy of any partner | `plans/sync_y4_plan.md:211` |
| F-002 | High | The mailbox server could read names, person keys and addresses | `plans/server_o1_plan.md:19` |
| F-003 | High | An invited device cannot use the relay it needs to join | `plans/server_o1_plan.md:207` |
| F-004 | Medium | Removing a member was said never to open new paths | `plans/broker_b4_plan.md:243` |
| F-005 | Medium | The pairing code is not limited to one attempt | `plans/ui_u2_plan.md:277` |
| F-006 | Medium | Receipts do not say which history they belong to | `plans/sync_y4_plan.md:116` |
| F-007 | Medium | Moving the home leaves three cases undefined | `plans/sync_y4_plan.md:231` |
| F-008 | Medium | Only one owner's account can keep the mailbox list current | `plans/server_o1_plan.md:125` |
| F-009 | Medium | Entries under the old tag are lost after collecting the key | `plans/server_o1_plan.md:181` |
| F-010 | Medium | One absent device blocks the mailbox, and its limit cannot be met | `plans/server_o1_plan.md:174` |
| F-011 | Medium | A 20 GB model exceeds the 10 GiB limit, and nothing raises it | `plans/store_s5_plan.md:13` |
| F-012 | Medium | Cleaning up can delete parts of an unfinished import | `plans/store_s5_plan.md:116` |
| F-013 | Medium | B4 keeps D-Bus out of the broker, U2 puts it in | `plans/broker_b4_plan.md:63` |
| F-014 | Medium | The "fixed" contract lacks calls that both plans need | `plans/broker_b4_plan.md:128` |
| F-015 | Medium | Joining a space yourself shows no new paths | `plans/broker_b4_plan.md:204` |
| F-016 | Medium | Queries that nobody calls would add rights | `plans/app_a2_plan.md:19` |
| F-017 | Low | Three devices of one member can block a number | `plans/server_o1_plan.md:159` |
| F-018 | Low | A rule of the random runs cannot hold | `plans/server_o1_plan.md:236` |
| F-019 | Low | Apps cannot pass part handles to their GPU process | `plans/store_s5_plan.md:157` |
| F-020 | Low | Nobody sets the 4 GB limit for written files | `plans/broker_b4_plan.md:292` |
| F-021 | Low | Small contradictions in headers, limits and the order | `plans/server_o1_plan.md:8` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:docs` | `plans/app_a2_plan.md` (345)<br>`plans/broker_b4_plan.md` (359)<br>`plans/implementation_order.md` (29)<br>`plans/server_o1_plan.md` (318)<br>`plans/store_s5_plan.md` (338)<br>`plans/sync_y4_plan.md` (345)<br>`plans/ui_u2_plan.md` (386) | R-01, R-02, R-03, R-04, R-05 |

## 3. Requirement compliance matrix

Source: derived from the purpose of the commit, as no plan covers it.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Each plan has phases, exit checks, planted mistakes and limits, and says what was tried and what is unchecked | `sub:docs` | Met | — | e.g. plans/sync_y4_plan.md:34-87, 272-314. The counts of planted mistakes match their exit checks in all six |
| R-02 | All decisions are marked as proposals, with those that change the spec | `sub:docs` | Partial | F-021 | The headers of O1 and B4 leave out some (O1 D1, B4 D7) |
| R-03 | The implementation order has the dependencies that were found | `sub:docs` | Partial | F-021 | plans/implementation_order.md:32, 34, 35, 39 |
| R-04 | The plans agree with each other, the specs and the code | `sub:docs` | Partial | F-011, F-013, F-014, F-019, F-021 | — |
| R-05 | Built as written, each design reaches its goals and keeps its security promises | `sub:docs` | Broken | F-001, F-002, F-003, F-004, F-005, F-006, F-007, F-008, F-009, F-010, F-011, F-012, F-015, F-016, F-017, F-018, F-020 | — |

## 4. Canonical findings

### F-001 · High · A returning device believes the copy of any partner

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-05
- **Location:** `plans/sync_y4_plan.md:211`

**Issue.** A device that was away asks any partner for a snapshot. The only check is that the sum of the rows equals "the one in the snapshot", which the donor writes itself. A reader's or stolen device answers `TooOld`, then sends invented rows, roles and `seen` numbers with a matching sum. The device takes them over. A forged `seen` also marks its own unsent changes as "Confirmed", so they are lost. Until now the donor was the owner's device that invited. The table of hostile members calls this "A copy at worst".

**Evidence.** Line 212 → 214 → crates/frt-sync/src/join.rs:907-912 compares only with the donor's metadata → join.rs:955-966 checks `HomeCheckpoint` → crates/frt-sync/src/envelope.rs:456-462: it signs the log number and log hash, not rows, members or `seen`. `RowsDiffer` (plan line 247) notices only once the home itself speaks at the same log number.

All places: plans/sync_y4_plan.md:211-214, 219-222, 261-270

**Fix.** The home signs a digest of rows, members, `seen` and the not-applied list with its checkpoint.

**Test.** A reader acts as donor with one changed row, one raised `seen` and one changed role. All three are refused.

**At HEAD.** Still present (plans/sync_y4_plan.md:212-214; crates/frt-sync/src/envelope.rs:517-523). Not built.

**Checked.** The plan checks only "the sum of the rows must be the one in the snapshot" (line 214), and the signed checkpoint of the home contains the number and hash of the log, but neither rows nor members (envelope.rs:517-523). The report of 40873bb has the same gap in the specification as Medium, where it is only about rows. Here, roles and the own changes of the device depend on it as well.

### F-002 · High · The mailbox server could read names, person keys and addresses

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:19`

**Issue.** The server keeps "contacts, receipts, name cards". Name cards are signed but not encrypted and travel "like the contacts" (plans/sync_y4_plan.md:167), and contacts are plain too. No step encrypts them before `Put`. So the disk would hold people's names, person keys and device addresses, against the goal in line 19. Line 156, "The server cannot tell which it is", fails too: the headers of `Envelope` and `OrderBatch` are readable.

**Evidence.** Lines 157 and 204 → `Put(bytes)` → plain record. The text search of line 198 runs in phase B with a test client only, so it cannot notice.

All places: plans/server_o1_plan.md:19, 156-157, 198

**Fix.** Encrypt every piece with a key made from the epoch key, before `Put`.

**Test.** Repeat the text search in phase C with real devices, cards and contacts.

**At HEAD.** Still present (lines 19, 159-160). crates/frt-sync/src/contact.rs:102-110 is plain. crates/frt-server/src/bin/frt-box-client.rs:205 encrypts its own test data, so the built check passes regardless. Phase C is not built.

**Checked.** The plan calls envelopes encrypted (line 88) and names contacts, receipts and name cards as pieces of the server (line 157). No step encrypts those, and a contact is only signed (contact.rs:100-110).

### F-003 · High · An invited device cannot use the relay it needs to join

- **Severity / Confidence / Category / Slice / Req:** High / high / `missing-req` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:207`

**Issue.** "The new device can reach the inviting one through the relay", but the relay lets in only "connection keys on any registered list", and "a device that is on no list: nothing". Eva has an invitation and is behind another router. Her key is on no list before she joins, and the owner does not know it. She is refused, so joining between two places never works.

**Evidence.** 207 → 215 → 62 (the trial: a device not on the list reached nobody).

**Fix.** Put a one-time relay pass into the invitation that reaches only the inviting device.

**Test.** Join with both devices behind different routers.

**At HEAD.** Still present (lines 210, 218, 224). Not built.

**Checked.** Lines 207, 215 and 221 contradict each other. The trial in line 62 shows that a device outside of the list reaches nobody.

### F-004 · Medium · Removing a member was said never to open new paths

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-05
- **Location:** `plans/broker_b4_plan.md:243`

**Issue.** Bea is in spaces A and B, and an app copies A to B. Once she is removed from A, the app still carries new rows of A to her, and no notice appears.

**Evidence.** Rule 3 of section 6 compares audiences. Removal shrinks the audience of the source, so the pair becomes new.

**Fix.** Compare the maps after removals too.

**Test.** Exactly this case.

**At HEAD.** Fixed (plans/broker_b4_plan.md:247, commit 8a10d2d).

**Checked.** The line in question said "Removing a member only makes paths disappear. No notice." The plan of today says the opposite, with the same example.

### F-005 · Medium · The pairing code is not limited to one attempt

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-05
- **Location:** `plans/ui_u2_plan.md:277`

**Issue.** "Neither can choose its number to fit the digits" holds only for the first connection. An attacker who replaced the code finishes with the old device, so its digits are fixed. They connect to the new device once and learn its number, then connect again and search about a million numbers offline until the digits match. The user agrees, and the attacker gets the person key.

**Evidence.** 278: the new device reveals its number after any incoming number. No rule ends the code after that.

All places: plans/ui_u2_plan.md:277-280

**Fix.** The number and the code die with the first connection.

**Test.** A second connection with the same code is refused.

**At HEAD.** Still present (lines 279-282). Phase G is not built.

**Checked.** The order of the numbers is as described (line 278), and no rule in the plan ends a code after the first connection. The attack was followed on paper and not tried.

### F-006 · Medium · Receipts do not say which history they belong to

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-05
- **Location:** `plans/sync_y4_plan.md:116`

**Issue.** Bob has confirmed 100. The home moves without the old one and begins after 90. The new entries 91 to 100 are different, but Bob's old receipt covers them. His honest new receipt for 95 is ignored as "lower". The user sees "Bob has it", and `Received` commands finish wrongly.

**Evidence.** 192 (no term) → 234 → 197.

All places: plans/sync_y4_plan.md:116, 192, 197, 234-239

**Fix.** Add the term, and compare by term and number.

**Test.** An unplanned move while a receiver is ahead.

**At HEAD.** Still present (same lines; also in the table of specs/frt_sync.md). Not built.

### F-007 · Medium · Moving the home leaves three cases undefined

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:docs` / R-05
- **Location:** `plans/sync_y4_plan.md:231`

**Issue.** (1) Two owners name homes for the same term, and both homes give out numbers. Rule 6 covers only entries "of the old term", and `frt_terms` has one home per term. (2) The old home stops before the record is signed. If the owner's device disappears then, nobody orders anything, and no rule lets the old home go on. (3) `NewHome` is not in the log, so "signed by an owner" has no fixed moment. A removed owner is accepted by devices that have not seen the removal, and these then ignore the old term that contains it.

**Evidence.** 231-236, and 233 for (2).

All places: plans/sync_y4_plan.md:231-240, 268

**Fix.** Identify a term by number and home, give the stop an end time, and name the log position at which the role is checked.

**Test.** One random run for each case.

**At HEAD.** Still present (lines 231-240). Not built.

### F-008 · Medium · Only one owner's account can keep the mailbox list current

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:125`

**Issue.** The account key comes from one owner's key, but a space can have several. Owner 2 removes Bob or invites Eva and cannot register the new list. The new tag is unknown to the server, so the mailbox stops for everybody until owner 1 is online. The plan also never says that a join registers a new list.

**Evidence.** 171 → 206.

All places: plans/server_o1_plan.md:125, 145-146, 171, 206

**Fix.** Let several keys register for a space.

**Test.** The second owner removes somebody while the first is off.

**At HEAD.** Still present. crates/frt-box/src/account.rs:159 uses one owner seed, and crates/frt-box/src/shelf.rs:1519 and 1673 refuse other accounts.

**Checked.** The server refuses a list of another account (shelf.rs:1519, :1673), and the key of the account comes from the key of one owner (account.rs:159).

### F-009 · Medium · Entries under the old tag are lost after collecting the key

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:181`

**Issue.** A new list "moves nothing", and the old tag is readable only until a device has "collected" its new key. Eva was off, and entries 10 to 18 lie under the old tag. She fetches the key first, and the rest is gone for her. The exit check asks only for "the new key and everything after it".

**Evidence.** 181 → 206 → 210.

All places: plans/server_o1_plan.md:181, 210

**Fix.** The old tag stays until all its pieces are done.

**Test.** Eva misses entries before and after the change of the key.

**At HEAD.** The wording is the same (line 184). The server as built ends access only when the device calls the new tag (crates/frt-box/src/shelf.rs:1807). Phase C still needs the rule "old tag first".

### F-010 · Medium · One absent device blocks the mailbox, and its limit cannot be met

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:174`

**Issue.** Pieces stay until everybody has them, for up to 30 days, and `Full` refuses new ones. At 10 changes per second, 30 days are 25.9 million changes, so 1 GB allows about 40 bytes each. One signature has 64. Any absent device fills the space within days, and then no new change gets in.

**Evidence.** 174 → 183 → 289.

All places: plans/server_o1_plan.md:174, 183, 289

**Fix.** Delete the oldest first, and measure how many days fit.

**Test.** One device absent for 30 days under load.

**At HEAD.** Refusing is fixed (D8, lines 177 and 186, commit 213d039). The row in line 294 is unchanged and can no longer fail, because deletion begins at 1 GB.

**Checked.** 10 changes per second for 30 days are 25.9 million. In 1 GB, that leaves about 39 bytes for each.

### F-011 · Medium · A 20 GB model exceeds the 10 GiB limit, and nothing raises it

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:docs` / R-04
- **Location:** `plans/store_s5_plan.md:13`

**Issue.** Importing 20 GB ends with `LimitReached`. S5 relies on "B4 has the prompt for limits" through `Request`. But `Request` names only a line of the manifest, and the prompt knows only `Item` and `Grows`.

**Evidence.** S5 208 → B4 213 ("Not in the manifest": `Denied`).

All places: plans/store_s5_plan.md:13, 30, 208, 301; plans/broker_b4_plan.md:156-160, 213

**Fix.** Add a prompt for storage to B4.

**Test.** An import above the limit asks, and continues after a yes.

**At HEAD.** Still present (same lines in S5; `PromptKind` and `AppLimits` in crates/frt-broker/interfaces/shell.frt have no disk space).

**Checked.** `Request` names a line of the manifest (broker_b4_plan.md:213), and the interface of today has no prompt for disk space.

### F-012 · Medium · Cleaning up can delete parts of an unfinished import

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:docs` / R-05
- **Location:** `plans/store_s5_plan.md:116`

**Issue.** A part gets its final name at `AddPart`, but the tables are described as written only with the row. After a crash, the sweep deletes "files that no table knows" while an app already imports again. The new part is deleted, the row is saved, and the object has a hole. Continuing an import (206) also needs a record that no table has.

**Evidence.** 117 → 183 → 122.

All places: plans/store_s5_plan.md:116-122, 183, 206, 245

**Fix.** Enter each part, with its app, before the rename.

**Test.** Sweep all folders between `AddPart` and `Submit`.

**At HEAD.** Still present (plan unchanged). Not built.

### F-013 · Medium · B4 keeps D-Bus out of the broker, U2 puts it in

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:docs` / R-04
- **Location:** `plans/broker_b4_plan.md:63`

**Issue.** B4 D8 justifies `frt-pick` with a broker "without D-Bus and 64 packages". U2 D6 has the broker open bus connections and watch `org.a11y.Status`. Both cannot be accepted, and both were.

**Evidence.** U2 288 → B4 63.

All places: plans/broker_b4_plan.md:63, 184; plans/ui_u2_plan.md:189, 288

**Fix.** Move the watching into a small helper, or correct B4.

**Test.** `cargo tree` on the broker for `zbus`.

**At HEAD.** Still present. The broker uses `zbus` (crates/frt-broker/Cargo.toml:21, crates/frt-broker/src/reader.rs:12), and B4 lines 63 and 188 still say the opposite.

**Checked.** Both sentences are in the plans, and the broker of today depends on `zbus`.

### F-014 · Medium · The "fixed" contract lacks calls that both plans need

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `integration` / `sub:docs` / R-04
- **Location:** `plans/broker_b4_plan.md:128`

**Issue.** Missing are installing, dropped files, the publisher, the bus connection and a number in `SpaceName`, although `Answer` needs numbers. Line 227 wants each path "with its spaces", but `Path` has no such field, and with at most five paths the one that fits a choice can be missing. Line 264 wants input of the last 5 s through `SetFocus`, which reports only focus.

**Evidence.** Each U2 line → no call in B4 132-154.

All places: plans/broker_b4_plan.md:128-163, 167, 227, 264; plans/ui_u2_plan.md:253, 262, 265, 266, 288

**Fix.** Add them.

**Test.** Both stand-ins against each other, as line 358 wants.

**At HEAD.** Mostly fixed (crates/frt-broker/interfaces/shell.frt). Still open: paths per choice (plan line 231) and the report of input (line 268; shell.frt:139).

### F-015 · Medium · Joining a space yourself shows no new paths

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `security` / `sub:docs` / R-05
- **Location:** `plans/broker_b4_plan.md:204`

**Issue.** An app allowed in "all" spaces also gets those that come later. The user joins a team's space, and the app can at once copy private notes there. Phase D covers only inviting and joins of others, and `Look` shows no paths.

**Evidence.** 204 → 238-239 → U2 274.

All places: plans/broker_b4_plan.md:204, 236-245; plans/ui_u2_plan.md:274

**Fix.** Compute the map between `Look` and `Join`, and ask.

**Test.** Join while an app has all spaces.

**At HEAD.** Still present (plans/broker_b4_plan.md:208, 242-247). Phase D is not built.

### F-016 · Medium · Queries that nobody calls would add rights

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:docs` / R-05
- **Location:** `plans/app_a2_plan.md:19`

**Issue.** `#[used]` keeps entries "also in code that is never called". An unused query in a library becomes a need in the prompt, against the goal of "exactly the needs".

**Evidence.** 198 → 207.

All places: plans/app_a2_plan.md:19, 48, 198, 207

**Fix.** Count only reachable queries.

**Test.** A library with an unused query.

**At HEAD.** Fixed (plans/app_a2_plan.md:180, 201, commit 0328d38) and built.

### F-017 · Low · Three devices of one member can block a number

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:159`

**Issue.** At most three contents are kept per number. Three devices of one hostile member fill the next numbers of Ana's stream, and her real pieces are refused. "A hostile member cannot block a number" is wrong.

**Evidence.** 159.

**Fix.** Count per person, or keep a place for the author.

**Test.** Three hostile devices write first.

**At HEAD.** Still present (plan line 162; crates/frt-box/src/shelf.rs:1175-1178; the test at 2827 uses one hostile device).

### F-018 · Low · A rule of the random runs cannot hold

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:docs` / R-05
- **Location:** `plans/server_o1_plan.md:236`

**Issue.** "Everybody who then switches on has the change, without meeting anybody" must hold while the same runs remove, fill or empty the server.

**Evidence.** Both are in the same item.

**Fix.** Limit the rule to runs without these events.

**Test.** Count how often the rule was really checked.

**At HEAD.** Still present (line 239).

### F-019 · Low · Apps cannot pass part handles to their GPU process

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-04
- **Location:** `plans/store_s5_plan.md:157`

**Issue.** S5 promises U4 handles that "an app can pass on". Apps cannot send handles at all.

**Evidence.** B4 60: `sendmsg` is refused for every app.

All places: plans/store_s5_plan.md:157 against plans/broker_b4_plan.md:60 and plans/ui_u2_plan.md:175

**Fix.** The store gives the handle to the GPU process.

**Test.** `frt-escape` keeps refusing `sendmsg`.

**At HEAD.** Still present (S5 unchanged).

### F-020 · Low · Nobody sets the 4 GB limit for written files

- **Severity / Confidence / Category / Slice / Req:** Low / high / `missing-req` / `sub:docs` / R-05
- **Location:** `plans/broker_b4_plan.md:292`

**Issue.** The table relies on `RLIMIT_FSIZE`, "set by the launcher". The launcher sets only `RLIMIT_CORE` (crates/frt-launch/src/main.rs:197), and no phase adds the other. An app can fill the disk.

**Evidence.** 292 → no step in phase E.

**Fix.** Add the step to phase E.

**Test.** Write 5 GB to a picked file.

**At HEAD.** Still present (line 296). Phase E is not built.

**Checked.** The launcher of today sets only `RLIMIT_CORE`.

### F-021 · Low · Small contradictions in headers, limits and the order

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-02, R-03, R-04
- **Location:** `plans/server_o1_plan.md:8`

**Issue.** Location and issue:
- plans/app_a2_plan.md:5 puts the new entry of `queries.sql` into phase B, line 218 into phase C. Fixed at HEAD.
- plans/server_o1_plan.md:8 omits D1, and the header of B4 omits D7, as changes of the spec. Fixed at HEAD.
- plans/broker_b4_plan.md:22 and 234 promise 5 ms, line 325 accepts 6.4 ms. Not checked at HEAD.
- plans/implementation_order.md:7 lacks `Profile::Server`. Still so at HEAD (line 8).
- plans/implementation_order.md:32 does not name U2 (phase G) or B4 as conflicts of Y4, although lines 34 and 221-222 do. Still so at HEAD for the row of Y4 (line 33).

**Evidence.** Compare the lines named.

**Fix.** Correct the lines.

**Test.** None needed.

**Seams between subsystems.** The plans were compared with each other. The gaps are where one plan relies on another: storage limits (F-011), D-Bus (F-013), the contract between broker and interface (F-014) and file handles (F-019).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `dom:security`: F-001 (A returning device believes the copy of any partner); F-002 (The mailbox server could read names, person keys and addresses)
- `sub:docs`: F-003 (An invited device cannot use the relay it needs to join); F-008 (Only one owner's account can keep the mailbox list current); F-020 (Nobody sets the 4 GB limit for written files)

**Tier 2: optional and polish (Medium, Low)**

- `dom:security`: F-004 (Removing a member was said never to open new paths); F-005 (The pairing code is not limited to one attempt); F-015 (Joining a space yourself shows no new paths); F-017 (Three devices of one member can block a number)
- `sub:docs`: F-006 (Receipts do not say which history they belong to); F-007 (Moving the home leaves three cases undefined); F-009 (Entries under the old tag are lost after collecting the key); F-010 (One absent device blocks the mailbox, and its limit cannot be met); F-011 (A 20 GB model exceeds the 10 GiB limit, and nothing raises it); F-014 (The "fixed" contract lacks calls that both plans need); F-016 (Queries that nobody calls would add rights); F-019 (Apps cannot pass part handles to their GPU process); F-021 (Small contradictions in headers, limits and the order)
- `dom:concurrency-perf`: F-012 (Cleaning up can delete parts of an unfinished import)
- `dom:architecture`: F-013 (B4 keeps D-Bus out of the broker, U2 puts it in)
- `dom:testing`: F-018 (A rule of the random runs cannot hold)

## 6. High-leverage tests to add

1. Y4: a hostile donor changes one row, one role or one `seen` number. The returning device must refuse the copy.
2. O1: a text search over the server's disk with real devices, name cards and contacts, plus a join with both devices behind different routers.
3. U2: a man in the middle who uses the same pairing code twice.

## 7. Validation results and unverified areas

The links and anchors of all changed documents were checked with a script: 199, none broken.

**Not verified:**

- All trials in the sections "What was checked beforehand" (relay, GNOME, linker, disk, simulation of partners, map of data flows): their programs are not in the repository. Where I recalculated from the printed numbers (costs of receipts, 23% missed paths, part counts, write speed), they fit.
- Whether `Deny` in a B4 notice works for an app with "all" spaces. An explicit list would also exclude later spaces, and the plan does not say so.
- Whether the written file of B4 D9 can be renamed: `frt-pick` returns one file handle, and the plan does not say who holds the folder.
