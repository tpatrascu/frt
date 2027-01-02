# Audit of `82c692c` · ui u2 phase G: status, invitations, names, pairing

Commit of 2027-01-01, range `82c692c^..82c692c`. Line numbers refer to this commit unless noted. HEAD is `dfeb65f`.

## 1. Executive summary and verdict

**Needs Remediation** · 3 High · 10 Medium · 10 Low

The commit builds phase G: the status of spaces in titles and on pages, invitations with a picture, names with a mark, a list of the user's computers, and the pairing of a second computer. Most of it works as the plan says. The exchange of the digits is sound: the new device is bound by its promise, the old one speaks first, and only the user of the old one can agree.

Three defects are serious. Removing a lost computer can report success although that computer stays in a space or gets into one later (F-001). One space whose home is switched off can keep all other spaces of a newly paired computer away (F-002). And whoever has created a space always reads "Everything of yours has arrived", although nobody else has the changes (F-003).

Of the Medium findings, three are about pairing when something goes wrong (F-004, F-005, F-006), and seven about the pages: the last contact is lost with each restart (F-007), a stopped space looks healthy after one press (F-008), a waiting join cannot be given up (F-009), and a double click counts as both presses for leaving a space (F-013). Everything is still open today.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | Removing a lost computer reports success although it can still be in a space | `crates/frt-broker/src/devices.rs:89` |
| F-002 | High | One space whose home is away blocks all other spaces of a new computer | `crates/frt-net/src/links.rs:753` |
| F-003 | High | The home says that everything has arrived although nobody else has it | `crates/frt-broker/src/status.rs:129` |
| F-004 | Medium | One store that does not open ends the hand over of all later spaces | `crates/frt-broker/src/pairing.rs:358` |
| F-005 | Medium | With more than a few spaces, pauses of 30 to 70 seconds come back | `crates/frt-net/src/links.rs:1204` |
| F-006 | Medium | A store that starts during pairing keeps the certificate of the old person | `crates/frt-broker/src/pairing.rs:418` |
| F-007 | Medium | The last contact is lost when a store restarts, and the page says "not seen yet" | `crates/frt-shell/src/sharing.rs:977` |
| F-008 | Medium | After one press, no page says anymore that a space has stopped | `crates/frt-broker/src/status.rs:135` |
| F-009 | Medium | A join that waits cannot be given up, and it blocks newer invitations | `crates/frt-shell/src/sharing.rs:747` |
| F-010 | Medium | The preview shows the inviter only as eight hexadecimal digits | `crates/frt-broker/src/status.rs:442` |
| F-011 | Medium | A member without a name can be confirmed under their key, which hides the real name | `crates/frt-shell/src/sharing.rs:956` |
| F-012 | Medium | Leaving a page before the answer comes leaves a look open or cuts pairing off | `crates/frt-shell/src/sharing.rs:247` |
| F-013 | Medium | A double click counts as both presses for things that cannot be undone | `crates/frt-shell/src/sharing.rs:482` |
| F-014 | Low | A waiting space is tried again only when another app is installed | `crates/frt-broker/src/pairing.rs:479` |
| F-015 | Low | Pairing again overwrites the names that the user has given to computers | `crates/frt-broker/src/pairing.rs:381` |
| F-016 | Low | After a crash, the old user name of the computer replaces the person's name | `crates/frt-broker/src/pairing.rs:401` |
| F-017 | Low | A space that was left, or a refused invitation, prevents pairing with a wrong reason | `crates/frt-broker/src/spaces.rs:267` |
| F-018 | Low | Eight silent strangers keep the real old device away from a code | `crates/frt-net/src/pairing.rs:121` |
| F-019 | Low | "I have read this" also covers what the user has not seen yet | `crates/frt-broker/src/status.rs:357` |
| F-020 | Low | Questions of pages pile up while the broker answers slowly | `crates/frt-shell/src/settings.rs:294` |
| F-021 | Low | A slow paste lands in the field of another page | `crates/frt-shell/src/typing.rs:554` |
| F-022 | Low | A screen reader gets only the visible part of a field | `crates/frt-shell/src/access.rs:283` |
| F-023 | Low | The local number of a space gets into its name for others | `crates/frt-broker/src/status.rs:419` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:deps` | `Cargo.lock` (2) | R-01 to R-11 |
| `sub:frt-broker` | `crates/frt-broker/Cargo.toml` (3), `crates/frt-broker/interfaces/broker.frt` (32), `crates/frt-broker/interfaces/shell.frt` (162), `crates/frt-broker/src/bin/frt-hostile-sync.rs` (4), `crates/frt-broker/src/devices.rs` (263), `crates/frt-broker/src/govern.rs` (13), `crates/frt-broker/src/install.rs` (58), `crates/frt-broker/src/lib.rs` (5), `crates/frt-broker/src/pairing.rs` (566), `crates/frt-broker/src/person.rs` (47), `crates/frt-broker/src/reconcile.rs` (21), `crates/frt-broker/src/serve.rs` (13), `crates/frt-broker/src/serve/sync.rs` (172), `crates/frt-broker/src/sharing.rs` (130), `crates/frt-broker/src/shell.rs` (243), `crates/frt-broker/src/spaces.rs` (153), `crates/frt-broker/src/state.rs` (14), `crates/frt-broker/src/status.rs` (644), `crates/frt-broker/src/store_host.rs` (14), `crates/frt-broker/tests/common/mod.rs` (1), `crates/frt-broker/tests/desk.rs` (327), `crates/frt-broker/tests/state_and_grants.rs` (10), `crates/frt-broker/tests/sync.rs` (240) | R-01 to R-11 |
| `sub:frt-net` | `crates/frt-net/interfaces/sync.frt` (20), `crates/frt-net/src/endpoint.rs` (2), `crates/frt-net/src/lib.rs` (4), `crates/frt-net/src/links.rs` (69), `crates/frt-net/src/links_tests.rs` (69), `crates/frt-net/src/node.rs` (128), `crates/frt-net/src/node_tests.rs` (102), `crates/frt-net/src/pairing.rs` (257), `crates/frt-net/src/service.rs` (57), `crates/frt-net/src/service_tests.rs` (11) | R-01 to R-11 |
| `sub:frt-shell` | `crates/frt-shell/Cargo.toml` (1), `crates/frt-shell/src/access.rs` (52), `crates/frt-shell/src/ask.rs` (61), `crates/frt-shell/src/carry.rs` (15), `crates/frt-shell/src/chrome.rs` (151), `crates/frt-shell/src/field.rs` (193), `crates/frt-shell/src/input.rs` (3), `crates/frt-shell/src/lib.rs` (4), `crates/frt-shell/src/main.rs` (7), `crates/frt-shell/src/prompt.rs` (4), `crates/frt-shell/src/qr.rs` (122), `crates/frt-shell/src/screen.rs` (2), `crates/frt-shell/src/service.rs` (43), `crates/frt-shell/src/settings.rs` (117), `crates/frt-shell/src/sharing.rs` (1092), `crates/frt-shell/src/typing.rs` (131), `crates/frt-shell/src/words.rs` (309), `crates/frt-shell/tests/prompts.rs` (4), `crates/frt-shell/tests/setup/mod.rs` (185), `crates/frt-shell/tests/sharing.rs` (542) | R-01 to R-11 |
| `sub:frt-sim` | `crates/frt-sim/examples/times.rs` (2), `crates/frt-sim/src/files.rs` (2), `crates/frt-sim/src/net.rs` (10), `crates/frt-sim/src/net_hostile.rs` (4), `crates/frt-sim/src/net_memory.rs` (11), `crates/frt-sim/src/net_store.rs` (12) | R-01 to R-11 |
| `sub:frt-store` | `crates/frt-store/src/outside.rs` (18), `crates/frt-store/src/store.rs` (8), `crates/frt-store/src/sync.rs` (10), `crates/frt-store/tests/joining.rs` (44), `crates/frt-store/tests/two_stores.rs` (2) | R-01 to R-11 |
| `sub:frt-sync` | `crates/frt-sync/src/crypto.rs` (32), `crates/frt-sync/src/decide.rs` (31), `crates/frt-sync/src/identity.rs` (93), `crates/frt-sync/src/join.rs` (14), `crates/frt-sync/src/lib.rs` (1), `crates/frt-sync/src/members_tests.rs` (67), `crates/frt-sync/src/pairing.rs` (685), `crates/frt-sync/src/pairing_tests.rs` (330), `crates/frt-sync/src/snapshot_tests.rs` (2), `crates/frt-sync/src/tx.rs` (4), `crates/frt-sync/src/tx_fdb.rs` (20), `crates/frt-sync/src/tx_tests.rs` (4) | R-01 to R-11 |
| `sub:frt-test` | `crates/frt-test/src/world.rs` (2) | R-01 to R-11 |
| `sub:frt` | `crates/frt/tests/desk.rs` (4) | R-01 to R-11 |
| `sub:docs` | `plans/broker_b4_plan.md` (1), `plans/implementation_order.md` (4), `plans/sync_y4_results.md` (2), `plans/ui_u2_results.md` (84), `specs/frt_sync.md` (31), `specs/frt_ui.md` (1) | R-01 to R-11 |

## 3. Requirement compliance matrix

Source: plans/ui_u2_plan.md, section "11. G — Status, invitations, names, pairing", as of 82c692c^.

| Req ID | Requirement | Status | Findings | Evidence |
| --- | --- | --- | --- | --- |
| R-01 | (G.1) Status of each space from `SpaceState` (members, changes only on this device, who was last seen when). The title of the pane only has a short form, all of it after a click. Refused changes and a stopped space are shown until the user has seen them | Partial | F-003, F-007, F-008, F-019 | `crates/frt-broker/src/status.rs:124` and `crates/frt-shell/src/words.rs:75` build the status, `crates/frt-shell/src/sharing.rs:313` opens the page after a click, and `status.rs:352` keeps what was seen. The number of changes that are only here is always 0 on the home, and the last contact does not survive a restart of the store |
| R-02 | (G.2) Inviting: choose a role, then a link and a QR code. The warning about new ways for data (B4) comes first. The code disappears after use | Met | — | `crates/frt-shell/src/sharing.rs:867` offers the roles, `crates/frt-broker/src/status.rs:409` asks first if there are new ways, `sharing.rs:709` shows picture and text, and `sharing.rs:406` removes them after use |
| R-03 | (G.3) Joining: paste or open a link. `Look` shows name, owner, members and size. Then a bar with the progress. "Waiting for ..." if the home is not reachable | Partial | F-009, F-010, F-012 | Pasting, the preview and the bar exist (`crates/frt-shell/src/sharing.rs:881`, `:749`). The owner has no name in the preview, and a space that waits does not say for whom. Links do not open FRT, which `plans/ui_u2_results.md:447` says openly |
| R-04 | (G.4) Names: a name that a person has chosen has a small mark until the user confirms it or gives another one. If two in a space look alike, a part of the key is shown too | Partial | F-011 | The mark and the part of the key are there (`crates/frt-shell/src/prompt.rs:119`, `:136`, `crates/frt-broker/src/names.rs:136`). A member without a name is treated as if they had chosen their key as a name |
| R-05 | (G.5a) Pairing, the exchange: the code has the address, the connection key and the hash of a random number. The old device sends its random number first, only then the new one reveals its own, and the old one checks the hash. Neither side can choose its number to fit the digits | Met | — | crates/frt-sync/src/pairing.rs:312 (promise over connection key, number and key), crates/frt-sync/src/pairing.rs:461 (the new device reveals only after `Hello`), crates/frt-sync/src/pairing.rs:603 (the old device checks the promise) |
| R-06 | (G.5b) Pairing, the agreement: both show six digits from both numbers and both keys. The user agrees on the old device only. The `pairing_code` of before is replaced | Met | F-013 | crates/frt-sync/src/pairing.rs:286 (digits from both numbers and all keys), crates/frt-broker/src/pairing.rs:243 (only the old device can agree). The old `pairing_code` is gone from crates/frt-sync/src/identity.rs. Both sides show the digits (`crates/frt-shell/src/sharing.rs:1042`), only the old one has the buttons (`:1044`), and the broker refuses the new one (`crates/frt-broker/src/pairing.rs:244`). A double click counts as both presses. |
| R-07 | (G.5c) Pairing, the hand over: the key of the person goes over encrypted for the new device (D9). The old one signs its certificate and enters it in each space (`AddDevice`). Then the spaces are copied as when joining | Partial | F-002, F-004, F-006, F-014, F-016 | The key goes over encrypted and is checked (crates/frt-sync/src/pairing.rs:502). The new device joins with invitations instead of an `AddDevice` by the old one alone, and the results say so. Several ways lose or block spaces |
| R-08 | (G.6) Devices: a list with the last contact, renaming, and removing a lost one from all spaces at once | Partial | F-001, F-007, F-015 | List and renaming work (crates/frt-broker/src/devices.rs:102, crates/frt-broker/src/devices.rs:149). Removing does not name all spaces that are left. List, renaming and removing from all spaces exist (`crates/frt-shell/src/sharing.rs:981`, `:1009`, `crates/frt-broker/src/status.rs:523`). The last contact is wrong after a restart of a store. |
| R-09 | Exit check: two complete installations (Ana installs, creates a space, invites Bob, both edit, the status is right on both, Ana adds a second device), and a man in the middle who exchanges keys causes different digits in 10,000 attempts | Partial | F-003 | `whoever_exchanges_the_keys_gets_other_digits` makes 10,000 attempts (crates/frt-sync/src/pairing_tests.rs:288). `another_device_of_a_person_gets_all_their_spaces` uses three brokers (crates/frt-broker/tests/sync.rs:1240). The test with the desktop is in other files. `crates/frt-broker/tests/desk.rs:224` covers the whole way with three installations, and `crates/frt-sync/src/pairing_tests.rs:288` makes the 10,000 attempts. The check of the status on the home can never fail. |
| R-10 | The message and `plans/ui_u2_results.md` describe the phase truthfully. Also: after a host gives several spaces, each comes over without a pause of 30 s | Partial | F-001, F-002, F-003, F-005, F-007, F-009, F-010 | Two spaces come over quickly. More spaces, or a home that is away, bring long pauses back. The line about removed computers in plans/ui_u2_results.md:403 is true only for one of the cases. `plans/ui_u2_results.md:389` says that the status is right on both, which is not true for the home. The list of open points from line 440 leaves out the last contact, although `plans/sync_y3_results.md:218` knew it. The turns of several spaces are in other files. |
| R-11 | Changes to plans and specs do not hide an unmet requirement | Partial | F-003, F-007, F-010 | The plan is unchanged, and plans/ui_u2_results.md names the other way of handing over the spaces as a decision. `plans/implementation_order.md:35` calls phase G built, and the specs describe the new pairing correctly. Neither they nor the results name the gaps in the status, the last contact and the join page. |

## 4. Canonical findings

### F-001 · High · Removing a lost computer reports success although it can still be in a space

- **Severity / Confidence / Category / Slice / Req:** High / high / `security` / `sub:frt-broker` / R-08, R-10
- **Location:** `crates/frt-broker/src/devices.rs:89`

**Issue.** `remove_own_device` tells the user in which spaces the lost computer still is. Several cases are missing from that answer. The page then says "It was removed from N spaces", the name of the computer is deleted, and nobody tries again.
- A store does not open, or does not answer in time. `own_spaces` writes a line to the error output and skips the space. It does not get into `kept`.
- The home of a space has not confirmed the lost computer yet. Example: Ana pairs a laptop, and the home of one space is Bob's computer, which is off. Ana's desktop has already signed `AddDevice`, and the laptop waits. The laptop is stolen, and Ana removes it. The list of members has only confirmed devices, so `lost_in` finds nothing and reports nothing. The used invitation is kept on purpose. When Bob's computer is back, it confirms the laptop. The laptop asks again, and Ana's desktop signs a key package for it. The thief gets a copy of the space.
- The store gives the broker only the last 500 devices of a space. If the lost one is not among them, it counts as gone.
- Spaces that this computer knows only from a waiting invitation (`offered`), or that it is still joining, are not looked at.

**Evidence.** crates/frt-broker/src/devices.rs:85 to 91 skips a space after an error. crates/frt-broker/src/devices.rs:197 deletes the name if `kept` is empty. The list of members comes from `tx.devices()` (crates/frt-store/src/sync.rs:1651), which has only confirmed devices, see the answer `WaitingForHome` in crates/frt-sync/src/decide.rs:422. `withdraw_own_invitations` keeps used invitations (crates/frt-broker/src/spaces.rs:236), and `Spaces::admit` lets the same device come again (crates/frt-broker/src/spaces.rs:213). The list is cut in crates/frt-broker/src/store_host.rs:443 to 449.

**Fix.** Return every space that could not be read as `Kept::Failed`. Also remember the connection key of the removed computer, or withdraw its used invitations and sign `RemoveDevice` for devices that wait for the home. List spaces that are only offered or on their way.

**Test.** Pair a second computer while the home of one space is off, remove the second computer, start the home again. The space must be in `kept`, or the second computer must never get it. A second test removes a computer while one store cannot open.

**At HEAD.** Still present (crates/frt-broker/src/devices.rs:85, file unchanged).

### F-002 · High · One space whose home is away blocks all other spaces of a new computer

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-net` / R-07, R-10
- **Location:** `crates/frt-net/src/links.rs:753`

**Issue.** After pairing, the new computer asks the old one for each space, one after the other. The old one does not know its connection yet, so it treats it as a stranger. A stranger is disconnected after every answer except `Accepted`. The new computer then connects again and begins with the same space, because its turns belong to the connection that has ended.
Example: Ana's desktop is the home of her own space 9. It is also in space 5, whose home is Bob's computer, which is off. She pairs a laptop.
1. The laptop asks for space 5 first, because the order goes by the number.
2. The desktop passes this on, answers `WaitingForHome`, and ends the connection.
3. The laptop connects again after a pause that grows up to 5 minutes, and asks for space 5 again.
Space 9 is never asked for successfully, although the desktop could give it at once. This goes on until Bob's computer is back, which may be never. Pairing says that it is done. The numbers of new spaces are random, so about half of such pairs are affected.
The rule for strangers is older than this commit. But pairing is the feature that gives a stranger several invitations of one host as its normal case, and the commit promises that all spaces come over.

**Evidence.** crates/frt-net/src/links.rs:749 to 755 closes a stranger that was not accepted. `end` removes the link with its `turns` (crates/frt-net/src/links.rs:1547), and a new one starts with none (crates/frt-net/src/links.rs:2140). `take_turns` picks the lowest entry of a `BTreeSet<(u64, Voice)>` (crates/frt-net/src/links.rs:1170), and without a last turn all have the time 0 (crates/frt-net/src/links.rs:1138). The broker test has the lucky order: Ana's own space is 7, and Bob's is 8 (crates/frt-broker/tests/sync.rs:36 and 1241).

**Fix.** Keep the turns of a host at the `Peer`, so that the next connection begins with another space. Or let a stranger with a valid invitation stay connected after `WaitingForHome`, within the limits for guests.

**Test.** In `links_tests.rs`, join two spaces of one host. Answer the first one with `WaitingForHome` and close the connection. After the next connection, the second space must have its turn.

**At HEAD.** Still present (crates/frt-net/src/links.rs:753, file unchanged).

### F-003 · High · The home says that everything has arrived although nobody else has it

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:frt-broker` / R-01, R-09, R-10
- **Location:** `crates/frt-broker/src/status.rs:129`

**Issue.** The page computes the changes that are only on this computer as `own_last - confirmed_through`. `confirmed_through` means that the home has given a change its final place. It does not mean that another computer has it. On the home itself, both numbers are always equal. So the home never shows a waiting change:
1. Ana creates a space and invites Bob. Her computer is the home, and no other computer can take that over yet.
2. She is offline and saves ten changes.
3. The title says "Garden, 2 members", and the page says "Everything of yours has arrived." Nobody but her has the changes.
4. If her disk is lost now, the changes are lost, although FRT has told her the opposite.
The same sentence appears in a new space with a single member. It affects everybody who has created a space.

**Evidence.** `crates/frt-store/src/sync.rs:1077-1080` sets `confirmed_through = change` at once if `known.is_home`. `crates/frt-broker/src/status.rs:129-133` then computes `waiting: 0`. `crates/frt-shell/src/words.rs:141-142` turns 0 into "Everything of yours has arrived." The value of `is_home` is known there (`words.rs:114`), but it changes nothing. In the exit check, `crates/frt-broker/tests/desk.rs:274-276` reads this sentence on Ana's home, where it is always true.

**Fix.** Count on the home what no partner has confirmed with its `Have`, and give this number to the page. Until that exists, the page of the home must not claim that anything has arrived.

**Test.** Ana's home has a space with Bob, and Bob's broker is shut down. Ana saves three rows. Her title has to say "3 only here", and her page must not contain "has arrived".

**At HEAD.** Still present (crates/frt-broker/src/status.rs:129, crates/frt-store/src/sync.rs:1079).

### F-004 · Medium · One store that does not open ends the hand over of all later spaces

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/src/pairing.rs:358`

**Issue.** The old device skips a space that it cannot open, with the comment that it must not hold up all others. The new device does not do the same. If the store of one database on the new computer does not start, or refuses the invitation, `take_space` returns an error. The whole pairing fails, and all spaces that come later are ignored. Pairing again sends the spaces in the same order and stops at the same place. So spaces of healthy apps never arrive. The old device may still show `Done` with the full number.

**Evidence.** `pair_heard` passes the error on (crates/frt-broker/src/pairing.rs:356 to 359). It comes from `need_store` or `command` in `begin` (crates/frt-broker/src/sharing.rs:546 to 554). `pair_news` then calls `fail_pairing`, which sets `Side::Over` (crates/frt-broker/src/pairing.rs:305 and 280). Later messages are dropped in crates/frt-broker/src/pairing.rs:297. The old side does it right in crates/frt-broker/src/pairing.rs:531.

**Fix.** Treat an error for one space as a space that waits: keep its invitation in `offered`, count it, and go on with the next one.

**Test.** Pair with two databases, of which the first one cannot be opened on the new computer. The space of the second one must arrive.

**At HEAD.** Still present (crates/frt-broker/src/pairing.rs:358, file unchanged).

### F-005 · Medium · With more than a few spaces, pauses of 30 to 70 seconds come back

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:frt-net` / R-10
- **Location:** `crates/frt-net/src/links.rs:1204`

**Issue.** The commit makes the first pauses short, so that the spaces of a host come over without a wait of 30 s. That holds only for a few spaces.
- `waits` counts the answers `WaitingForHome` of all spaces of a connection together, and nothing resets it. The pauses are 2, 4, 8 and 16 s. The fifth such answer already leads to 30 s, although its space has asked only once.
- The host accepts ten requests in a minute from one partner. It drops the next one without an answer. The space that has its turn then waits 40 s, and during this time no other space may ask. After that, it gets another pause of 30 s. The first request counts for the strangers, so this happens from the twelfth space on, also if the host is the home of all of them.

**Evidence.** crates/frt-net/src/links.rs:137 to 141 and 1203 to 1206 for the shared counter. crates/frt-net/src/links.rs:1735 to 1744 returns without an answer if there are too many requests. The turn lasts `answer_ms + silent_ms` (crates/frt-net/src/links.rs:1163), and the late one gets `ask_again_ms` (crates/frt-net/src/links.rs:1166). The tests use two spaces at most.

**Fix.** Count the waits for each space. Let the host say that it is busy, or let the joining side keep to the same limit and ask only when a request is free.

**Test.** In `links_tests.rs`, join six spaces that all get `WaitingForHome` once. None of them may have to wait for 30 s. A second test joins 15 spaces of one home.

**At HEAD.** Still present (crates/frt-net/src/links.rs:1204, file unchanged).

### F-006 · Medium · A store that starts during pairing keeps the certificate of the old person

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `concurrency` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/src/pairing.rs:418`

**Issue.** When the new computer gets the key, `take_gift` replaces the person and ends the stores that run. It asks `serving` for them, which only knows stores in the phase `Running`. A store that is just starting is missed. Its thread may have read the old person already.
Sequence: the user opens an app on the new computer. Its store starts and gets the certificate of the old person. At this moment the gift arrives. `serving` returns `None`, so nothing is ended. Then the store becomes ready. All invitations for this database are now used with the old certificate. The old device sees another person and refuses them for good. Pairing says `Done`, but these spaces are missing. A space that the user creates in this store before its next start belongs to a person whose key is gone.

**Evidence.** `open_store` reads the person on its own thread (crates/frt-broker/src/reconcile.rs:223). `Serving` filters for `Phase::Running` (crates/frt-broker/src/serve.rs:1892). `store_opened` checks only the rights (crates/frt-broker/src/reconcile.rs:387). `Spaces::admit` needs the same person (crates/frt-broker/src/spaces.rs:217).

**Fix.** Give each start the person that it was made for, and let `store_opened` end a store whose person is no longer the current one. Or cancel all entries of `starts` in `take_gift`.

**Test.** Hold a store of the new computer at the step "store starting" after it has read the person, pair the computers, and let it go on. The space must arrive.

**At HEAD.** Still present (crates/frt-broker/src/pairing.rs:418, crates/frt-broker/src/reconcile.rs:226).

### F-007 · Medium · The last contact is lost when a store restarts, and the page says "not seen yet"

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-shell` / R-01, R-08, R-10
- **Location:** `crates/frt-shell/src/sharing.rs:977`

**Issue.** The store keeps the time of the last contact only in memory. The new pages show it as if it were known for good. A store without use ends after two minutes, so this happens often:
1. Ana's laptop was connected yesterday. Her desktop restarts.
2. She opens "Your computers". This starts all stores, and each one answers without a last contact.
3. The page says "not seen yet" for the laptop. This is wrong, and it is the page on which she decides whether a computer is lost.
For members, the time disappears without a word. On the page of the space, the sentence "was seen last" is missing. The plan asks for "who was last seen when" and for a list with the last contact.

**Evidence.** `contact_ms` is a map in memory (`crates/frt-store/src/sync.rs:237`, `:636`, `:654`, `:740`). `crates/frt-broker/src/devices.rs:85` starts the stores and `:141` takes their value. `crates/frt-broker/src/status.rs:175` leaves out devices without a time. `crates/frt-shell/src/sharing.rs:977` writes "not seen yet". `plans/sync_y3_results.md:218` already says that the contact is known only until the store closes, but the results of this phase do not list it as open.

**Fix.** Save the last contact of each device, for example in the `spaces` file of the broker, and use the later one of both values. Until then, the page should say that it does not know.

**Test.** Bob connects and disconnects. Ana's broker restarts while Bob is away. Her page still says when Bob and his computer were seen last.

**At HEAD.** Still present (crates/frt-shell/src/sharing.rs:977, crates/frt-store/src/sync.rs:237).

### F-008 · Medium · After one press, no page says anymore that a space has stopped

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-broker` / R-01
- **Location:** `crates/frt-broker/src/status.rs:135`

**Issue.** A space that has stopped never goes on again on this computer. When the user presses "I have read this", the broker hides the reason everywhere, also on the page of the space and after a restart. From then on the space looks healthy: the title says "5 members", and the page can say "Everything of yours has arrived." Nothing from others comes anymore, and the user has no place to find out why. The plan lets the warning end when the user has seen it. But it also wants the whole status on the page after a click. The reason itself is a debug text of Rust, for example `HistoriesDiffer { number: 12 }`.

**Evidence.** `crates/frt-sync/src/ordered.rs:979` sets `meta.stopped`. Only a new copy of a space begins without it (`ordered.rs:220`, `crates/frt-sync/src/join.rs:828`). `crates/frt-broker/src/status.rs:135` drops the reason if `seen.stopped` is set. `crates/frt-shell/src/words.rs:125` and `:89` then have nothing to show. `crates/frt-broker/src/store_host.rs:461` makes the text with `format!("{stop:?}")`, and `words.rs:126-129` shows it.

**Fix.** Send the state and whether the user has read it as two values. The title stops warning after that, but the page keeps a sentence about it. Write a sentence for each kind of `Stop`.

**Test.** A space has stopped, and the user presses "I have read this". The title has no warning anymore, and the page still says that nothing from others arrives.

**At HEAD.** Still present (crates/frt-broker/src/status.rs:135, crates/frt-broker/src/store_host.rs:461).

### F-009 · Medium · A join that waits cannot be given up, and it blocks newer invitations

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-shell` / R-03
- **Location:** `crates/frt-shell/src/sharing.rs:747`

**Issue.** The line of a space that is not here yet does nothing when the user presses it. The button for leaving is only on the page of a space that is here. So there is no way back:
1. Bob joins with an invitation from Ana's laptop. The laptop breaks before he was connected.
2. His list says "waiting" from now on, also after each restart. The sync service keeps running for it.
3. Ana sends him a new invitation to the same space from her other computer.
4. His page answers "the space is already here", and he cannot remove the old attempt first.
A line that says "refused" cannot be removed either, until the broker restarts.

**Evidence.** `crates/frt-shell/src/sharing.rs:744-748` gives `Act::Nothing` to everything except `Here` and `Removed`. `Do::Leave` only counts on `View::Space` (`:507`). `crates/frt-broker/src/sharing.rs:508-510` answers `IsHere` for a join that waits. `crates/frt-broker/src/spaces.rs:428` and `:477` keep it over a restart. `Manager::leave` could already give it up (`sharing.rs:576-578`), and the call `Leave` exists in `shell.frt`.

**Fix.** Give such a space a page or a button that calls `Leave`, with words that fit to giving up. Let the user remove a refused one as well.

**Test.** The stand-in reports a space with `SpaceWay::Asking`. The user gives it up, and the broker hears `Call::Leave`. With a real broker, a second invitation to the same space then works.

**At HEAD.** Still present (crates/frt-shell/src/sharing.rs:747).

### F-010 · Medium · The preview shows the inviter only as eight hexadecimal digits

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-broker` / R-03, R-10
- **Location:** `crates/frt-broker/src/status.rs:442`

**Issue.** The plan wants the preview to show the owner, and a waiting space to say for whose computer it waits. Neither works for a normal first invitation. An invitation has no name of its owner, and the preview message has none either. The broker only looks at names that this user has given to others. So Eva reads: It is from “ab12cd34”. This also happens if Ana is already in another space of Eva and has told her name there. After joining, the list says "It waits for the other computer", because the broker never fills in the home of such a space.

**Evidence.** `crates/frt-broker/src/status.rs:440-447` only searches `state.people` and otherwise uses `person_name`, which is the beginning of the key (`crates/frt-broker/src/names.rs:59-66`). `Invitation` (`crates/frt-sync/src/identity.rs:215`) and `Preview` (`crates/frt-sync/src/message.rs:260`) have no name of a person. `status.rs:245` always sets `home: None`, so the first branch in `crates/frt-shell/src/words.rs:157-158` is never used. The test of the page hides this, because its stand-in answers with the name “Ana” (`crates/frt-shell/tests/sharing.rs:290`). The exit check only reads "It is from" (`crates/frt-broker/tests/desk.rs:258`).

**Fix.** Send the signed name card of the owner with the preview, and use cards from other spaces until it is there. Keep the owner of an invitation with the join, so that the list can name them.

**Test.** In the exit check, Bob reads "It is from “Ana”" before he joins. While Ana is away, his list names her computer.

**At HEAD.** Still present (crates/frt-broker/src/status.rs:442, :245).

### F-011 · Medium · A member without a name can be confirmed under their key, which hides the real name

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell` / R-04
- **Location:** `crates/frt-shell/src/sharing.rs:956`

**Issue.** Nobody has to choose a name. For such a member, the broker sends the beginning of the key as the text, and marks it as chosen by the person. The page then says: They call themselves “04040404”. It offers the button "This is really 04040404". If the user presses it, this text becomes the name that the user has given. It counts more than any other name. When the member calls himself Bob later, the user never sees that. They only see it after they press "Forget this name".

**Evidence.** `crates/frt-broker/src/names.rs:129-132` uses `person_name` if there is no name, and that sets `NamedBy::Itself` (`:63`). `crates/frt-shell/src/sharing.rs:956-963` offers `Do::Confirm(name)` for it. `crates/frt-broker/src/status.rs:491-493` saves the text, and `names.rs:125-127` prefers it from then on. The note at `sharing.rs:805-810` also says that such names were chosen by the people themselves.

**Fix.** Say in `PersonName` that there is no name yet. Then the page shows the key without a quotation and offers only to give a name.

**Test.** A member has no name. The page has no button "This is really". The member then chooses the name Bob, and the page shows “Bob”.

**At HEAD.** Still present (crates/frt-shell/src/sharing.rs:956, crates/frt-broker/src/names.rs:131).

### F-012 · Medium · Leaving a page before the answer comes leaves a look open or cuts pairing off

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `concurrency` / `sub:frt-shell` / R-03, R-07
- **Location:** `crates/frt-shell/src/sharing.rs:247`

**Issue.** `end_visit` decides with the last answer of the broker, and not with what the user has already asked for. Two cases go wrong:
- The user presses "Look at it" and then "Back" before the first answer. The store may have to start first, so this can take a while. `looked` is still empty, so nobody sends `StopLooking`, and the late answer is dropped. The question goes on without a page. Meanwhile the store cannot end, the sync service runs, and this computer contacts the inviter whenever they can be reached. If the answer is a refusal, it stays in the list. A new and valid invitation to the same space then shows "It was refused" at once, without asking anybody.
- The user agrees to the digits and closes the page before the next state arrives. The page still knows `Compare`, so it sends `StopPairing` right behind `AgreeToPair`. The key of the person is on its way, but the spaces do not follow. The comment says that pairing finishes without the page.

**Evidence.** `crates/frt-shell/src/sharing.rs:246-259` only looks at `visit.looked` and `shared.pairing`. "Back" works while the page is busy (`:656`). `:385` drops the answer for an old visit. `crates/frt-broker/src/spaces.rs:143` and `crates/frt-broker/src/serve.rs:1520-1527` keep the store alive, and `spaces.rs:331` only forgets looks that still go on. `crates/frt-broker/src/status.rs:471-475` compares only the database and the space, not the invitation. For pairing, both calls go through one queue (`crates/frt-shell/src/ask.rs:105`), and `crates/frt-broker/src/pairing.rs:236-241` ends the attempt in every state.

**Fix.** Remember in the visit that `Look` or `AgreeToPair` was sent, and decide with that. The broker should also compare the secret of the invitation in `looks_at`, and refuse `StopPairing` while it is `Giving`.

**Test.** The stand-in holds back the answer to `Look`. The user presses "Back", and the broker has to hear `StopLooking`. In the same way, closing the page right after the second press must not send `StopPairing`.

**At HEAD.** Still present (crates/frt-shell/src/sharing.rs:247 and :254, crates/frt-broker/src/status.rs:471).

### F-013 · Medium · A double click counts as both presses for things that cannot be undone

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-shell` / R-06
- **Location:** `crates/frt-shell/src/sharing.rs:482`

**Issue.** Leaving a space, removing a computer and agreeing to the digits need two presses, because they cannot be undone. The second press counts at once, and it is at the same place. Many people double click on buttons. So a double click on "Leave this space" deletes the rows here, with all changes that nobody else has, and this computer can never come back into the space. The user does not get to read "Really?". A double click on "The digits are the same" gives the key of the person away.

**Evidence.** `crates/frt-shell/src/input.rs:504` makes a normal press out of the second click too, and `is_double` does not matter for lines. `on_up` (`:512-522`) calls `click_line` for each of them. `crates/frt-shell/src/sharing.rs:482-486` only compares `visit.sure` with the action and looks at no time. Questions of apps have a pause of 500 ms for this reason (`crates/frt-shell/src/prompt.rs:23`). `crates/frt-broker/src/sharing.rs:200-202` describes what leaving deletes.

**Fix.** Save when the first press was, and ignore a second one within the same 500 ms or as part of a double click.

**Test.** Two clicks within 100 ms on "Leave this space" send nothing and show "Really? Leave this space". A third click after a second sends `Call::Leave`.

**At HEAD.** Still present (crates/frt-shell/src/sharing.rs:482).

### F-014 · Low · A waiting space is tried again only when another app is installed

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/src/pairing.rs:479`

**Issue.** Spaces whose app is missing wait in `offered`. Only the end of an installation sends `Work::JoinOffered`. If the broker ends between the installation and this work, nobody tries it after the restart. The same happens if the store does not open at the first attempt: the invitation stays in the list, but the next attempt comes only with the next installed app. The page says that the space needs its app, although the app is there. After 7 days the invitation ends and the space disappears from the list without a word.

**Evidence.** The only sender is crates/frt-broker/src/install.rs:976. `startup` does not call it (crates/frt-broker/src/install.rs:691). Errors put the text back (crates/frt-broker/src/pairing.rs:479 to 482), and old invitations are dropped in crates/frt-broker/src/pairing.rs:473.

**Fix.** Call `join_offered` at the start of the broker, and again when a store that had failed opens.

**Test.** End the broker directly after the installation has been saved, and start it again. The space must arrive.

**At HEAD.** Still present (crates/frt-broker/src/install.rs:1001 is the only sender).

### F-015 · Low · Pairing again overwrites the names that the user has given to computers

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker` / R-08
- **Location:** `crates/frt-broker/src/pairing.rs:381`

**Issue.** Pairing again is the documented way to bring later spaces to the other computer. Each time, both devices save the name that the other one says about itself. If the other one has no name of its own, this is its host name. So a user who has called the second computer "Laptop" finds "ubuntu" there after the next pairing.

**Evidence.** `HeardByOld::Taken` calls `name_device` without a look at the name that is there (crates/frt-broker/src/pairing.rs:381 to 383), and `take_gift` does the same (crates/frt-broker/src/pairing.rs:423). `own_device_name` falls back to the host name (crates/frt-broker/src/pairing.rs:563). The test `another_device_of_a_person_gets_all_their_spaces` gives the name "Laptop" and then pairs again, but does not look at the name afterwards (crates/frt-broker/tests/sync.rs:1300 to 1313).

**Fix.** Take the name of the other device only if the user has not given it one.

**Test.** In the test above, check after the second pairing that the name is still "Laptop".

**At HEAD.** Still present (crates/frt-broker/src/pairing.rs:381, file unchanged).

### F-016 · Low · After a crash, the old user name of the computer replaces the person's name

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/src/pairing.rs:401`

**Issue.** `take_gift` first replaces the key file and then saves the state without the old own name. If the broker crashes between the two, or saving the state fails, the computer has Ana's key and still the name "Nobody" that was set there before. Ana pairs again. Now the person is the same, so the name with the higher number wins. The numbers are times, and the name on the new computer is often the later one. Then the computer signs "Nobody" with Ana's key, and everybody in her spaces sees this name.

**Evidence.** crates/frt-broker/src/pairing.rs:401 replaces the key, and crates/frt-broker/src/pairing.rs:415 saves the state. `mine` counts if the person is the same (crates/frt-broker/src/pairing.rs:406), and `max_by_key` chooses the higher number (crates/frt-broker/src/pairing.rs:411 to 414). No test uses the step "person replaced".

**Fix.** Save the state without the own name before the key is replaced.

**Test.** End the broker at the step "person replaced", start it, and pair again. Its name must be "Ana".

**At HEAD.** Still present (crates/frt-broker/src/pairing.rs:401, file unchanged).

### F-017 · Low · A space that was left, or a refused invitation, prevents pairing with a wrong reason

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `bug` / `sub:frt-broker` / R-07
- **Location:** `crates/frt-broker/src/spaces.rs:267`

**Issue.** `has_any` should say whether this computer is in a space, or on its way into one or out of it. It counts every entry in `away` except those of a look. A space that this computer has left completely stays there forever, also in the file. So this computer can never become the second device of somebody else. An invitation that was refused stays until the broker ends, and has the same effect. In both cases the user reads that the new device has spaces of another person, which is not true.

**Evidence.** crates/frt-broker/src/spaces.rs:262 to 269. `set_stage` keeps a left space with `Stage::Gone` (crates/frt-broker/src/spaces.rs:303 to 307), and the file stores it as `AwayKind::Left` (crates/frt-broker/src/spaces.rs:430). `pair_heard` refuses with `HasSpaces` (crates/frt-broker/src/pairing.rs:330).

**Fix.** Count only entries for which `goes_on` is true. If a left space should count on purpose, say this in the reason and in the specification.

**Test.** Use an invitation that is not valid anymore on a new computer, and pair it afterwards. This must work.

**At HEAD.** Still present (crates/frt-broker/src/spaces.rs:267, file unchanged).

### F-018 · Low · Eight silent strangers keep the real old device away from a code

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-net` / R-07
- **Location:** `crates/frt-net/src/pairing.rs:121`

**Issue.** While a code is on the screen, at most eight connections can prove that they know it, and each has 5 s. Everybody who can reach the computer and knows its connection key can hold all eight places with connections that say nothing. Every member of a common space knows this key. The old device is then closed at once. It does not try again, because its attempts count only until a connection is there. Pairing fails with "the other device is not there, or not anymore", and the user needs to read the code again each time.

**Evidence.** `accepted` closes the connection if `trying` is full (crates/frt-net/src/pairing.rs:121 to 124). `attempts` ends with the first connection (crates/frt-net/src/pairing.rs:251), and `begin` gives up if the proof is not answered (crates/frt-net/src/pairing.rs:81 to 85). The test says that silent strangers hold up nobody, but it uses only three (crates/frt-net/src/node_tests.rs:872 to 877).

**Fix.** If all places are taken, end the oldest silent one instead of the new one, and allow one place for each connection key. Let the old device repeat the proof as well.

**Test.** The same test with eight silent connections.

**At HEAD.** Still present (crates/frt-net/src/pairing.rs:121, file unchanged).

### F-019 · Low · "I have read this" also covers what the user has not seen yet

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:frt-broker` / R-01
- **Location:** `crates/frt-broker/src/status.rs:357`

**Issue.** The call `Seen` only names the space. The broker then marks everything that is wrong at this moment as read. If a second change is refused, or the space stops, between drawing the page and the press, the user never hears of it. The plan says that both are shown until the user has seen them. The time for this is short, because the page follows within about 200 ms.

**Evidence.** `crates/frt-broker/interfaces/shell.frt:279` has no number. `crates/frt-broker/src/status.rs:353-361` reads the newest state and takes its highest refused number and its `stopped`.

**Fix.** Put the highest refused number and the reason into `SpaceStatus`, and send them back with `Seen`.

**Test.** The page shows one refused change. A second one is refused before `Seen` arrives with the number of the first. The title still says "1 refused".

**At HEAD.** Still present (crates/frt-broker/src/status.rs:357).

### F-020 · Low · Questions of pages pile up while the broker answers slowly

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `perf` / `sub:frt-shell` / R-01
- **Location:** `crates/frt-shell/src/settings.rs:294`

**Issue.** The broker now sends `StatusChanged` up to five times a second, for example while a large space is copied or an app saves often. For each event, the UI service asks for all apps again, and for the content of each open page. Only the question for all spaces waits until the last one is answered. If an answer takes longer than the pause between two events, the list of questions grows without a limit. The questions and answers of app prompts are in the same list, so they wait as well. An open page "Your computers" with a store that starts slowly or not at all is such a case, because each question tries to start it. Besides, the broker asks each running store again for each of its spaces at every event.

**Evidence.** `crates/frt-broker/src/shell.rs:219-231` sends the events. `crates/frt-shell/src/settings.rs:294-313` asks again, and only `crates/frt-shell/src/sharing.rs:306-310` has a guard. `crates/frt-shell/src/ask.rs:100-113` handles one question after the other from a list without a limit. `crates/frt-broker/src/devices.rs:80-91` starts the stores for `Computers`.

**Fix.** Use the guard of `read_spaces` for each kind of question, and ask once more after the answer if something has changed meanwhile.

**Test.** The stand-in answers `Computers` after one second and sends 50 events. The UI service asks at most a few times, and a prompt in between appears within two seconds.

**At HEAD.** Still present (crates/frt-shell/src/settings.rs:294).

### F-021 · Low · A slow paste lands in the field of another page

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell` / -
- **Location:** `crates/frt-shell/src/typing.rs:554`

**Issue.** Pasting from another program takes as long as that program needs. The answer only knows the pane, not the visit of the page. If the user pastes an invitation, goes back and opens "Your name" in the same pane, the invitation is written there. The file `sharing.rs` says that each page has a number for its visit, so that late answers do not appear on another one. This way was forgotten. A screen reader can do the same with `SetValue`, which does not check whether the page is still the one that it has read.

**Evidence.** `crates/frt-shell/src/typing.rs:554` sends `Why::Write(pane)`, and the arrival calls `write_in_page(pane, …)`. `crates/frt-shell/src/sharing.rs:608` writes into the field that the pane has now. `crates/frt-shell/src/access.rs:639-645` does not compare the label, unlike the click above it (`:630-635`).

**Fix.** Put the number of the visit into `Why::Write`, and compare the label of the field for `SetValue`.

**Test.** Another program delivers its text after one second. Meanwhile the user goes to "Your name". The field stays as it was.

**At HEAD.** Still present (crates/frt-shell/src/typing.rs:558).

### F-022 · Low · A screen reader gets only the visible part of a field

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-shell` / -
- **Location:** `crates/frt-shell/src/access.rs:283`

**Issue.** The value of a field for screen readers is the text that fits into its width. A long name or a pasted invitation is cut off at the beginning. Somebody who cannot see the page cannot check what is really written there, and has no sign that something is missing.

**Evidence.** `crates/frt-shell/src/sharing.rs:690-694` puts the result of `fit_field` into the note of the line, and `crates/frt-shell/src/field.rs:105` cuts it. `crates/frt-shell/src/access.rs:283` and `:288` use this note as the value. The exit check knows it: "Only the end of a long one is visible" (`crates/frt-broker/tests/desk.rs:153`).

**Fix.** Keep the whole text next to the visible part in `Look::Field`, and give the whole one to the screen reader.

**Test.** The user pastes an invitation with 300 letters. The reader gets all 300 letters as the text of the field.

**At HEAD.** Still present (crates/frt-shell/src/access.rs:283).

### F-023 · Low · The local number of a space gets into its name for others

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-broker` / R-04
- **Location:** `crates/frt-broker/src/status.rs:419`

**Issue.** If two spaces have the same name, the broker adds a number to the text, so that this user can tell them apart. An invitation takes this text as the name of the space. Eva then reads "Garden 00000003", although the space is called "Garden". The field for a new name also begins with this text, so a user who changes only a letter and saves gives the number to all members.

**Evidence.** `crates/frt-broker/src/names.rs:105-106` adds the number. `crates/frt-broker/src/status.rs:419-420` passes the text to `invite`. `crates/frt-shell/src/sharing.rs:195-197` fills the field with it, and `:527-530` saves it.

**Fix.** Keep the name and the number apart in `SpaceName`, like `same` in `PersonName`. Use only the name for invitations and for the field.

**Test.** Ana has two spaces called "Garden". The preview of an invitation to one of them shows "Garden", and the field for its name contains "Garden".

**At HEAD.** Still present (crates/frt-broker/src/status.rs:419).

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-broker`: F-001 (Removing a lost computer reports success although it can still be in a space); F-003 (The home says that everything has arrived although nobody else has it); F-007 (The last contact is lost when a store restarts, and the page says "not seen yet"); F-010 (The preview shows the inviter only as eight hexadecimal digits)
- `sub:frt-net`: F-002 (One space whose home is away blocks all other spaces of a new computer)
- `sub:frt-shell`: F-009 (A join that waits cannot be given up, and it blocks newer invitations)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-broker`: F-004 (One store that does not open ends the hand over of all later spaces); F-006 (A store that starts during pairing keeps the certificate of the old person); F-011 (A member without a name can be confirmed under their key, which hides the real name); F-014 (A waiting space is tried again only when another app is installed); F-015 (Pairing again overwrites the names that the user has given to computers); F-016 (After a crash, the old user name of the computer replaces the person's name); F-017 (A space that was left, or a refused invitation, prevents pairing with a wrong reason); F-019 ("I have read this" also covers what the user has not seen yet); F-023 (The local number of a space gets into its name for others)
- `sub:frt-net`: F-005 (With more than a few spaces, pauses of 30 to 70 seconds come back); F-018 (Eight silent strangers keep the real old device away from a code)
- `sub:frt-shell`: F-008 (After one press, no page says anymore that a space has stopped); F-012 (Leaving a page before the answer comes leaves a look open or cuts pairing off); F-013 (A double click counts as both presses for things that cannot be undone); F-020 (Questions of pages pile up while the broker answers slowly); F-021 (A slow paste lands in the field of another page); F-022 (A screen reader gets only the visible part of a field)

## 6. High-leverage tests to add

- Pair a computer with an old device that is in five spaces, of which the one with the lowest number has a home that is off. All others must arrive within a few seconds. This finds F-002 and F-005.
- End the new broker at each step of `take_gift` and `take_space`, start it again and pair again. Person, name and spaces must be right in the end.
- Let a random run of `frt-sim` use invitations without a role. Today all of its invitations have one (crates/frt-sim/src/net_store.rs:240).
- Let the stand-in in `crates/frt-shell/tests/setup/mod.rs` only answer what the real broker can send: no `home` for a space that is not here, and no name of an owner in `Look` that nobody has given. The tests then show F-010 at once.
- Repeat the status part of the exit check with the other computer switched off while the home writes, and once more after a restart of both brokers. This finds F-003 and F-007.
- Hold back single answers in the stand-in and close or leave the page meanwhile, for `Look`, `AgreeToPair`, `PairingCode` and `PairWith`.

## 7. Validation results and unverified areas

This commit was audited by reading: by two reviewers, each with a part of the files, at effort xhigh. The orchestrator compared every finding above Low with the code again. Low findings rest mostly on the trace of the reviewer. Nothing was built or run.

**Not verified:**

- I could not check the numbers in the results, for example the 23 planted mistakes, the about 5 s for the second space, and the runs of the whole workspace.
- Until the worker has handled the first wrong message, the loop passes each `PairHeard` on without a limit (crates/frt-broker/src/serve/sync.rs:435). A hostile device that knows the code could fill memory while the worker waits for a store. I did not follow how far the limits of the channel already prevent this.
- If a call of a page fails, `on_reply` reads the page again at once (`crates/frt-shell/src/sharing.rs:458`), and this can ask the same failing question again without a pause. I found no state of a running broker in which `Pairing`, `Network` or `IsUsed` keeps failing, so I could not show a real case.
- Every `StatusChanged` takes back the first press on "The digits are the same" (`crates/frt-shell/src/sharing.rs:375-380`), also if the digits are still the same. The test wants it like this. I could not find out how often this disturbs somebody whose other spaces are busy.
