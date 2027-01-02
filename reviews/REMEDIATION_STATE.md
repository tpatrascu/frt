# Remediation state of all audits

Kept by the remediation itself, and not part of its commits. Order: severity, then the age of the audited commit. Worktree: `.claude/worktrees/audit-fix-all`. Build cache: `~/.cache/audit-target/frt`. Work files: `/var/tmp/frt-fix`.

`VERIFIED` means: committed, the whole suite of the batch has passed, and it is on `main`.

| Severity | PENDING | IN_PROGRESS | IMPLEMENTED | TARGET_VERIFIED | VERIFIED | ALREADY_RESOLVED | INVALID | BLOCKED | DEFERRED |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Critical | 0 | 0 | 0 | 0 | 0 | 7 | 0 | 0 | 0 |
| High | 0 | 0 | 0 | 20 | 47 | 43 | 0 | 0 | 0 |
| Medium | 330 | 0 | 0 | 11 | 14 | 95 | 0 | 0 | 0 |
| Low | 362 | 0 | 0 | 2 | 4 | 62 | 0 | 0 | 0 |

## Batches

| Batch | Content | Suite | On `main` |
| --- | --- | --- | --- |
| 1 | 12 fixes of the specification, and the home that has lost entries. Begun oldest first, before the order changed to severity | passed | yes |
| 2, 3, 4 | High findings of IPC, broker, sync, UI, shell and simulator | passed | yes |
| 5 | 8 High findings: ded3cbc F-003, fea2391 F-001, 883bbad F-002, 1b85cdf F-001 and F-002 (F-002 is open again), 67ab1ae F-001, c55e9b7 F-001, 321f4fd F-001 | passed | yes |
| 6 | 11 High rows for 10 problems: 64e2a74 F-011, 82c692c F-001 to F-003, 1b85cdf F-002 with 0a2328e F-001, 4a9e226 F-001, 479229b F-001, 98fda43 F-001, 0aede16 F-002 and F-003 (only the plan). With them 5ac76a0 F-001 (Medium), and `b553f19`: a space that has its yes does not ask out of turn | only targeted tests | yes, `27e53f3` |
| 7 | The rest of the server, 9 High rows for 8 problems: bc42a75 F-001 and F-003 to F-008, d54b1a4 F-001 and F-002. 16f2a78 F-002 was the fdb part of bc42a75 F-001 and is done with `5f1e536`. Before them `70375cf` (the test tool accepts that a removed device deletes its copy) and `5d23857` (an outdated test of the server) | only targeted tests | yes, `b59a7ac` |
| 8 | The first 10 corrections of Medium findings, for 11 rows, about what a program that was taken over can do to the sandbox and the broker: a3d1c2d F-001, d891b06 F-001 to F-003, 52dd43e F-001 (with it bc42a75 F-020, Low), 883bbad F-003 to F-006, 39964a1 F-001. Already corrected before: f9bf045 F-001, a511f2e F-008 | only targeted tests | yes |

**Batches 6, 7 and 8** have no complete run of the suite. On 2027-01-02 the user decided: no full tests, only targeted ones. So their rows stay `TARGET_VERIFIED`: each fix has tests of its own, and most of them were shown to fail without it.

What is known beyond that: a run on `b59a7ac`, with both batches, was stopped after 103 of the 112 programs of its first part, and 99 had passed.

- `frt-server` `hostile`: one test was too slow next to others. It is corrected in `194d2c3`, and passes alone and with six copies at once.
- `frt-cli` `random` and `broken` failed next to each other. They share a folder, and have failed like that before and then passed alone. Neither batch changes `frt-cli`. They did not run again.
- `frt-app-macros` only runs through cargo, and passes there.

Not run on this state: `frt-store` (library, `hostile`, `memory`), the libraries of `frt-net` (only its mailbox tests) and `frt-sync`, `frt-sim`, `frt-ui`, `frt-test` `two_devices`, `mistakes` and `shuffling`, `frt-broker` `sync`, clippy for the whole workspace, and the short random runs.

**Batches 1 to 5:** the suite ran on `343a8d3`, which is `main` since 2027-01-02: 115 test programs, clippy, fmt, and 3,000 random runs of `--test net` in memory (seed 8150203). Three programs failed while several ran at once and passed alone: `frt-store` `hostile` (measures time), `frt-cli` `broken` and `random` (they share a folder). `frt-app-macros` ran through cargo.

Not run: the long random runs (only the user starts them), `frt-shell tests/desk.rs` (needs a real desktop), and the tests that are marked as ignored.

Scope, from the user on 2027-01-01: finish all Critical and High findings. **Since 2027-01-02**, also Medium and Low about performance, correctness, integrity and security, in batches of 10 with targeted tests only. Findings that are only about tests, documents or the work itself are not in scope, and stay `PENDING`.

**Going on** since 2027-01-02 on the wish of the user ("audit-fix-all in new workspace"), branch `worktree-audit-fix-all` from `ce5845b`. Scope as before. Batch 6: the findings of UI, store, IPC, devices and status, 98fda43 F-001 and the plan of the server. Batch 7: the rest of the server.

On 2027-01-02, 66 commits from `82c692c` to `dfeb65f` were audited (`8e0a83c`), among them all corrections of batches 1 to 5. This list has their 86 findings, and the old rows are corrected after them. A row that is `VERIFIED` and says **Left** is corrected, but not completely. The named finding describes the rest.

No Critical or High finding is open any more.

**Waits for the user:** D12 of `plans/server_o1_plan.md` is a proposal and has to be accepted before phase D. D11 was accepted on 2027-01-02 and is built (`b5ddf28`), and with it 0aede16 F-002. 0aede16 F-003 is corrected only in the plan until phase D is built.

### Found during batch 6, in no audit yet

These have no ID, and are not in the numbers above.

| Problem | Known so far |
| --- | --- |
| `frt-net` `node::tests::messages_arrive_complete_and_in_order_or_not_at_all` fails with "not in order" under load | 28 of 42 runs with 14 at once, and 24 of 42 on `ce5845b`, so it is older than batch 6. Nobody has looked yet whether the test is wrong (a connection that was replaced without `Lost`), or the node delivers twice or out of order |
| A removed device can stay at "Asking" and never hear of its removal | If it was removed before the others knew its connection key, and it asks for another invitation of the same host. The host closes the connection of a stranger without a word (`crates/frt-net/src/links.rs`, `on_request` and `is_invited`). It does not get in. Older behavior, Low or Medium |
| Removing a lost computer does not name databases whose spaces are unknown | If `<home>/broker/spaces` is damaged (`is_unknown`), `remove_own_device` says nothing about them. Left open on purpose while correcting 82c692c F-001 |
| `frt-store` `serve_tests::many_large_snapshots_arrive_at_once` fails under load with `TooLarge` | 4 of 84 runs, also on `ce5845b`. Each open snapshot reserves 4 MiB, so the last of 55 does not fit |

## Findings

| ID | Sev | Status | Title | Files | Evidence |
| --- | --- | --- | --- | --- | --- |
| 9f6b7db:F-001 | Critical | ALREADY_RESOLVED | A genuine checkpoint of another space stops honest devices |  | `7d30eae`, after the audit: the space is signed too (crates/frt-sync/src/envelope.rs:581). Has a test |
| 9f6b7db:F-002 | Critical | ALREADY_RESOLVED | A removal whose key is missing freezes the home |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-003 | Critical | ALREADY_RESOLVED | The home accepts changes that it can never decode again |  | `802c72a`, after the audit: a batch ends before its limit. Has a test |
| 64e2a74:F-001 | Critical | ALREADY_RESOLVED | A removal on another device than the home stops the space for everybody |  | The audit says so under "At HEAD", not checked again |
| 275c362:F-001 | Critical | ALREADY_RESOLVED | Closing the store can hang for ever on the follower thread |  | The audit says so under "At HEAD", not checked again |
| c09db6d:F-001 | Critical | ALREADY_RESOLVED | One app can end the desktop connection for all apps |  | The audit says so under "At HEAD", not checked again |
| 3f85235:F-001 | Critical | ALREADY_RESOLVED | One app can end the UI service with a huge row height |  | `5967ef5`, after the audit: a row is as high as the largest window at most (crates/frt-shell/src/screen.rs:973). Has a test |
| 3719d76:F-001 | High | ALREADY_RESOLVED | A change that fails locally blocks all later changes of its device |  | See "At HEAD" in the audit |
| 3719d76:F-002 | High | ALREADY_RESOLVED | After a move of the home, copies can stay different |  | See "At HEAD" in the audit |
| 3719d76:F-003 | High | VERIFIED | A stolen device keeps the key of its person | specs/frt_sync.md | Sections 3 and 12 name the case, its limit and the way out. `233bd30`, all links checked. **Left:** 233bd30:F-001 |
| 3719d76:F-004 | High | ALREADY_RESOLVED | Expensive live queries of one app slow down every commit |  | See "At HEAD" in the audit |
| 2254ec2:F-001 | High | VERIFIED | Only the build tool checks what a migration reads | specs/frt_store.md | The store checks each migration itself. `1c766b2`, all links checked. **Left:** 1c766b2:F-001 |
| 3c79a81:F-001 | High | ALREADY_RESOLVED | One wrong hash from any partner stops the space |  | See "At HEAD" in the audit |
| b5540b7:F-001 | High | ALREADY_RESOLVED | A saved change is reported to the user as not saved |  | See "At HEAD" in the audit |
| 6cc6b18:F-001 | High | ALREADY_RESOLVED | The time limit of a batch ends before its rows are written |  | The audit says so under "At HEAD", not checked again |
| 6cc6b18:F-002 | High | ALREADY_RESOLVED | One open query makes all batches in a space fail after about 190 changes |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-001 | High | ALREADY_RESOLVED | Any member can stop a space with a false hash of the rows |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-002 | High | ALREADY_RESOLVED | A removal by a person who is not an owner leaves no usable key |  | The audit says so under "At HEAD", not checked again |
| a511f2e:F-001 | High | VERIFIED | A handle that outlives its loop writes into a foreign file descriptor | crates/frt-ipc/src/loop.rs | `a5e9604`: test handles_that_outlive_their_loop_reach_nobody |
| a511f2e:F-002 | High | VERIFIED | One flooding peer keeps the thread of the service for itself | crates/frt-ipc/src/lib.rs, crates/frt-ipc/src/loop.rs | `c4a6710`: test a_flooding_channel_does_not_keep_the_thread_for_itself, which fails without the limit |
| a511f2e:F-003 | High | ALREADY_RESOLVED | Calls hang for ever once the `AppLoop` has ended |  | The audit says so under "At HEAD", not checked again |
| a511f2e:F-004 | High | VERIFIED | Messages that a peer sends right before it closes are lost | crates/frt-ipc/src/channel.rs, crates/frt-ipc/src/loop.rs, crates/frt-ipc/src/socket.rs | `39964a1`: 3 tests for what is sent right before a close, each fails without its part of the fix |
| a511f2e:F-005 | High | ALREADY_RESOLVED | Stream items sent from another thread vanish when the credit is used up |  | The audit says so under "At HEAD", not checked again |
| a511f2e:F-006 | High | VERIFIED | A full socket between two apps closes the channel instead of returning `Busy` | crates/frt-ipc/src/channel.rs, crates/frt-ipc/src/loop.rs, crates/frt-ipc/src/wire.rs, specs/frt_ipc.md | `bf54922`: tests a_full_socket_between_two_apps_does_not_end_open_calls, another_app_cannot_fill_the_memory, a_stream_cannot_send_more_than_it_was_allowed |
| a511f2e:F-007 | High | VERIFIED | A hostile peer app can fill the memory of the other app | crates/frt-ipc/src/channel.rs, crates/frt-ipc/src/loop.rs, crates/frt-ipc/src/wire.rs, specs/frt_ipc.md | `bf54922`: tests a_full_socket_between_two_apps_does_not_end_open_calls, another_app_cannot_fill_the_memory, a_stream_cannot_send_more_than_it_was_allowed. **Left:** bf54922:F-001 |
| 7a92874:F-001 | High | VERIFIED | A hostile app holds more than 64 MiB by reporting a release too early | crates/frt-broker/interfaces/broker.frt, crates/frt-broker/src/serve.rs, crates/frt-broker/src/store_host.rs, crates/frt-broker/tests/store_host.rs, crates/frt-ipc/src/lib.rs, crates/frt-ipc/src/region.rs, crates/frt-store/src/client.rs, crates/frt-store/src/regions.rs, crates/frt-store/src/serve.rs, crates/frt-store/src/serve_tests.rs, specs/frt_ipc.md, specs/frt_store.md | `4a9e226`: frt-ipc region tests 7, frt-store serve_tests 14, frt-broker store_host 2. **Left:** 4a9e226:F-001 (High), 4a9e226:F-002 |
| c3fcc81:F-001 | High | VERIFIED | The hostile app of the benchmark never floods, so the 5 ms limit is untested | crates/frt-sim/examples/ipc_times.rs | `d631606`: ipc_times --quick --hostile: 90,827 and 234,901 frames/s for the whole run |
| fb0ad1e:F-001 | High | VERIFIED | One app that floods its channel holds the only broker thread | crates/frt-broker/src/serve.rs, crates/frt-broker/src/serve/sync.rs, crates/frt-broker/tests/state_and_grants.rs | `3288941`: test an_app_that_floods_its_channel_holds_up_nobody |
| fb0ad1e:F-002 | High | ALREADY_RESOLVED | A store cannot start a second time on its database |  | The audit says so under "At HEAD", not checked again |
| d6b1819:F-001 | High | ALREADY_RESOLVED | Home signatures made for another space are accepted |  | `7d30eae`, after the audit: the space is signed too (crates/frt-sync/src/envelope.rs:581). Has a test |
| d6b1819:F-002 | High | ALREADY_RESOLVED | `OrderBatch::sign` signs batches that `OrderBatch::decode` refuses |  | `802c72a`, after the audit: a batch ends before its limit, and a larger one is not signed. Has a test |
| a3cd554:F-001 | High | ALREADY_RESOLVED | A second pending change of the members is lost without a sign |  | The audit says so under "At HEAD", not checked again |
| a3cd554:F-002 | High | ALREADY_RESOLVED | A Reader can claim the device key of another person for good |  | `6c492ae`, after the audit: the device signs its certificate too. Has a test |
| a3cd554:F-003 | High | ALREADY_RESOLVED | The home can be removed from its own space |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-004 | High | ALREADY_RESOLVED | Genuine messages can be replayed by another member | crates/frt-net/src/links.rs | on_message gives a message only to voices whose device is its author, and a connection has only the voices that it proved |
| 9f6b7db:F-005 | High | VERIFIED | Tiny changes in large envelopes make the home read gigabytes at once | crates/frt-sync/src/exchange.rs, crates/frt-sync/src/exchange_tests.rs, crates/frt-sync/src/tx.rs, crates/frt-sync/src/tx_fdb.rs, crates/frt-sync/src/tx_mem.rs, crates/frt-sync/src/tx_tests.rs | `03ef269`: tests large_proofs_of_small_changes_are_read_in_parts, and the limit of log in tx_tests |
| 9f6b7db:F-006 | High | ALREADY_RESOLVED | A wrapped key exists only in the memory of one session |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-007 | High | VERIFIED | The limit for bytes in flight and the fair queue have no caller | crates/frt-sim/examples/times.rs, crates/frt-sim/src/hostile.rs, crates/frt-sync/src/exchange.rs, crates/frt-sync/src/exchange_tests.rs, crates/frt-sync/src/limits.rs, specs/frt_sync.md | `d9abd77`: tests answers_have_a_limit_of_their_own, whoever_asks_again_and_again_gets_no_more_than_its_share. **Left:** d9abd77:F-001 |
| 9f6b7db:F-008 | High | VERIFIED | With more than 4,096 devices, nobody can send its state anymore | crates/frt-sync/src/governance.rs, crates/frt-sync/src/message.rs, specs/frt_sync.md | `4598f37`: test a_space_has_a_limit_for_devices_and_members. **Left:** 4598f37:F-001 |
| 64e2a74:F-002 | High | ALREADY_RESOLVED | Two removals at nearly the same time: one is lost, or its author is locked out |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-003 | High | ALREADY_RESOLVED | A Writer who removes an own device locks out everybody else or stops the space |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-004 | High | ALREADY_RESOLVED | New keys and removal notices are lost if the app restarts |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-005 | High | ALREADY_RESOLVED | A removal that failed still tells the device to delete the space |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-006 | High | ALREADY_RESOLVED | A crash during a copy leaves a slot, tables or unchecked rows behind |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-007 | High | ALREADY_RESOLVED | A finished join can end with an error and leave its temporary tables |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-008 | High | ALREADY_RESOLVED | A device that has just joined cannot help one that is further behind |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-009 | High | ALREADY_RESOLVED | A lost answer to an invitation locks the device out for good |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-010 | High | ALREADY_RESOLVED | A joining device trusts the rows and the member list of the donor |  | `3a85af3`, after the audit: a copy must be the state that the home has signed. Has a test |
| 64e2a74:F-011 | High | TARGET_VERIFIED | A removed device never deletes its copy | crates/frt-broker/src/sharing.rs, crates/frt-broker/src/spaces.rs, crates/frt-broker/src/status.rs, crates/frt-broker/tests/sync.rs, crates/frt-shell/src/sharing.rs, crates/frt-shell/src/words.rs, crates/frt-shell/tests/sharing.rs, crates/frt-sim/src/net.rs, crates/frt-sim/src/net_memory.rs, crates/frt-store/src/sync.rs, crates/frt-store/tests/joining.rs, crates/frt-store/tests/two_stores.rs, specs/frt_sync.md | `0bd4541`: frt-store joining and two_stores, frt-broker sync and lib, frt-shell lib and sharing, frt-sim net tests, 1,500 random runs in memory and 40 with real stores, clippy |
| 926696b:F-001 | High | VERIFIED | The random runs leave out removed devices, other owners and writes during a join | crates/frt-sim/src/files.rs, crates/frt-sim/src/shorten.rs, crates/frt-sim/src/world.rs | `0c70dce`: world::tests (2,000 random runs in memory, 10 with fdb, all fixed seeds). **Left:** 0c70dce:F-001 |
| 926696b:F-002 | High | ALREADY_RESOLVED | The simulator hides that new keys are lost when the home restarts |  | The audit says so under "At HEAD", not checked again |
| 431d5b9:F-001 | High | VERIFIED | The benchmark for single batches measures 20 batches, not 10,000 | crates/frt-sim/examples/times.rs, plans/sync_y2_results.md, plans/sync_y3_results.md, specs/frt_sync.md | `7f00ec2`: times absent-single: 2,212 to 2,541 entries/s in three runs; asserts one batch per entry |
| 904f422:F-001 | High | ALREADY_RESOLVED | The comparison with the store does not compile and breaks all workspace checks |  | The audit says so under "At HEAD", not checked again |
| 5c73eee:F-001 | High | VERIFIED | A snapshot prepared after another update is lost, and the table stays wrong | crates/frt-app/src/background.rs, crates/frt-app/src/table.rs, crates/frt-app/src/table_tests.rs, crates/frt-sim/src/app_table.rs | `6775145`: frt-app table tests; app-table 2,000 random runs, seed 70101 |
| 0b60cd0:F-001 | High | VERIFIED | Fonts for other scripts are loaded but never used for text | crates/frt-ui/src/host.rs, crates/frt-ui/src/paint.rs, crates/frt-ui/tests/toolkit.rs | `522842d`: test letters_that_the_first_font_lacks_come_from_the_others |
| ab0fac0:F-001 | High | VERIFIED | Widgets that move because of a layout change are not drawn again | crates/frt-ui/src/frame.rs, crates/frt-ui/src/lib.rs, crates/frt-ui/tests/toolkit.rs | `6475d56`: tests elements_that_a_value_pushes_away…, the_old_focus_and_the_old_hover…, the_old_focus_in_a_row… |
| ab0fac0:F-002 | High | VERIFIED | A bound text input overwrites typed text and cannot be cleared | crates/frt-ui/src/binding.rs, crates/frt-ui/src/frame.rs, crates/frt-ui/src/host.rs, crates/frt-ui/src/list.rs, crates/frt-ui/tests/toolkit.rs, specs/frt_ui.md | `cef2673`: tests a_field_keeps_what_the_user_writes…, text_that_was_not_saved…. **Left:** cef2673:F-001, cef2673:F-002 |
| 75db1bc:F-001 | High | VERIFIED | Text typed in one row appears in another row and is saved there | crates/frt-ui/src/binding.rs, crates/frt-ui/src/frame.rs, crates/frt-ui/src/host.rs, crates/frt-ui/src/list.rs, crates/frt-ui/tests/toolkit.rs, specs/frt_ui.md | `cef2673`: tests a_field_keeps_what_the_user_writes…, text_that_was_not_saved… |
| 75db1bc:F-002 | High | VERIFIED | A focused row outside the view misses updates and shows old data later | crates/frt-ui/src/list.rs, crates/frt-ui/tests/toolkit.rs | `9942f6a`: test a_row_with_the_focus_hears_of_changes… |
| b1a8e58:F-001 | High | VERIFIED | Click on a partly hidden row hits the next row or another element | crates/frt-ui/src/frame.rs, crates/frt-ui/tests/toolkit.rs | `83db3c8`: test a_click_on_the_hidden_part_of_a_row_hits_nothing_else |
| b1a8e58:F-002 | High | VERIFIED | Old focus ring, caret and hover stay on the screen after input | crates/frt-ui/src/frame.rs, crates/frt-ui/src/lib.rs, crates/frt-ui/tests/toolkit.rs | `6475d56`: tests elements_that_a_value_pushes_away…, the_old_focus_and_the_old_hover…, the_old_focus_in_a_row… |
| cb4209b:F-001 | High | VERIFIED | Elements between lists and 3D views are in no layer | crates/frt-ui/src/frame.rs, crates/frt-ui/src/layer.rs, crates/frt-ui/tests/toolkit.rs | `479229b`: tests everything_is_in_a_layer, a_hidden_3d_view…, a_change_at_an_unknown_place…. **Left:** 479229b:F-003 |
| cb4209b:F-002 | High | ALREADY_RESOLVED | Two of the three screens of a list layer are never drawn |  | The audit says so under "At HEAD", not checked again |
| cb4209b:F-003 | High | VERIFIED | Hover, lost focus and blinking caret are never drawn | crates/frt-ui/src/frame.rs, crates/frt-ui/src/layer.rs, crates/frt-ui/tests/toolkit.rs | `479229b`: tests everything_is_in_a_layer, a_hidden_3d_view…, a_change_at_an_unknown_place…. **Left:** 479229b:F-002, 479229b:F-004 |
| cb4209b:F-004 | High | VERIFIED | Hidden 3D view or list stays in front of the pane | crates/frt-ui/src/frame.rs, crates/frt-ui/src/layer.rs, crates/frt-ui/tests/toolkit.rs | `479229b`: tests everything_is_in_a_layer, a_hidden_3d_view…, a_change_at_an_unknown_place…. **Left:** 479229b:F-001 (High) |
| 36ccfdc:F-001 | High | VERIFIED | Random runs never check what the rows show on the screen | crates/frt-sim/src/ui.rs | `3d5835f`: 2,000 UI runs, and 400 with new seeds; a planted mistake in reused rows fails in the first run |
| d570f82:F-001 | High | VERIFIED | Each frame with a new glyph processes the whole 64 MiB atlas page | Cargo.lock, Cargo.toml, crates/frt-sim/examples/ui_times.rs, crates/frt-ui/tests/ime.rs, plans/ui_u1_results.md, specs/frt_ui.md, third_party/vello_cpu/Cargo.toml, third_party/vello_cpu/LICENSE-APACHE, third_party/vello_cpu/LICENSE-MIT, third_party/vello_cpu/README.md, third_party/vello_cpu/src/coarse/bucketer.rs, third_party/vello_cpu/src/coarse/cmd.rs, third_party/vello_cpu/src/coarse/depth.rs, third_party/vello_cpu/src/coarse/mod.rs, third_party/vello_cpu/src/dispatch/mod.rs, third_party/vello_cpu/src/dispatch/multi_threaded.rs, third_party/vello_cpu/src/dispatch/multi_threaded/cost.rs, third_party/vello_cpu/src/dispatch/multi_threaded/worker.rs, third_party/vello_cpu/src/dispatch/single_threaded.rs, third_party/vello_cpu/src/filter/context.rs, third_party/vello_cpu/src/filter/drop_shadow.rs, third_party/vello_cpu/src/filter/flood.rs, third_party/vello_cpu/src/filter/gaussian_blur.rs, third_party/vello_cpu/src/filter/mod.rs, third_party/vello_cpu/src/filter/offset.rs, third_party/vello_cpu/src/filter/shift.rs, third_party/vello_cpu/src/fine/common/gradient/linear.rs, third_party/vello_cpu/src/fine/common/gradient/mod.rs, third_party/vello_cpu/src/fine/common/gradient/radial.rs, third_party/vello_cpu/src/fine/common/gradient/sweep.rs, third_party/vello_cpu/src/fine/common/image.rs, third_party/vello_cpu/src/fine/common/mod.rs, third_party/vello_cpu/src/fine/common/rounded_blurred_rect.rs, third_party/vello_cpu/src/fine/highp/blend.rs, third_party/vello_cpu/src/fine/highp/compose.rs, third_party/vello_cpu/src/fine/highp/mod.rs, third_party/vello_cpu/src/fine/lowp/blend.rs, third_party/vello_cpu/src/fine/lowp/compose.rs, third_party/vello_cpu/src/fine/lowp/gradient.rs, third_party/vello_cpu/src/fine/lowp/image.rs, third_party/vello_cpu/src/fine/lowp/mod.rs, third_party/vello_cpu/src/fine/mod.rs, third_party/vello_cpu/src/lib.rs, third_party/vello_cpu/src/record.rs, third_party/vello_cpu/src/region.rs, third_party/vello_cpu/src/render.rs, third_party/vello_cpu/src/span.rs, third_party/vello_cpu/src/text.rs, third_party/vello_cpu/src/text_debug.rs, third_party/vello_cpu/src/util.rs | `16f6547`: many_letters_look_the_same_as_in_a_new_atlas; ui_times three times: p99 of new letters 11.0-13.6 ms before, 0.76-1.32 ms after; 300 UI runs |
| b971f57:F-001 | High | ALREADY_RESOLVED | After a failed sync, going on loses commits that were reported as saved |  | The audit says so under "At HEAD", not checked again |
| 9549a7e:F-001 | High | VERIFIED | After an update, a running v1 gets the queries and statements of v2 on every new channel | crates/frt-broker/interfaces/broker.frt, crates/frt-broker/src/reconcile.rs, crates/frt-broker/src/serve.rs, crates/frt-broker/src/store_host.rs, crates/frt-broker/tests/b2.rs, crates/frt-broker/tests/store_host.rs, crates/frt-store/src/store.rs | `6322822`: b2 late/versions, store_host pass |
| 9549a7e:F-002 | High | ALREADY_RESOLVED | An offer holds up every revocation without a limit |  | The audit says so under "At HEAD", not checked again |
| 9549a7e:F-003 | High | VERIFIED | Revoking again after a failed write reports success, and the grant returns at the next start | crates/frt-broker/src/grants.rs, crates/frt-broker/src/install.rs, crates/frt-broker/tests/b2.rs | `233e96c`: b2 a_revocation_that_was_not_saved_is_saved_later, b2_crash revoking pass. **Left:** 233e96c:F-001 |
| 9549a7e:F-004 | High | VERIFIED | A lost expiry now leaves the app its access until the next start | crates/frt-broker/src/grants.rs, crates/frt-broker/src/install.rs, crates/frt-broker/src/serve.rs, crates/frt-broker/tests/state_and_grants.rs | `047d1cb`: state_and_grants, b2 pass |
| 80a0a79:F-001 | High | VERIFIED | A flooding app can hold the loop and avoid being frozen | crates/frt-broker/src/serve.rs, crates/frt-broker/src/serve/sync.rs, crates/frt-broker/tests/state_and_grants.rs | `3288941`: test an_app_that_floods_its_channel_holds_up_nobody |
| 275c362:F-002 | High | ALREADY_RESOLVED | Unfinished live jobs keep the database locked after closing |  | The audit says so under "At HEAD", not checked again |
| 0aede16:F-001 | High | ALREADY_RESOLVED | A returning device believes the copy of any partner |  | `0322483`, after the audit: the plan asks for the signed state |
| 0aede16:F-002 | High | TARGET_VERIFIED | The mailbox server could read names, person keys and addresses | plans/server_o1_plan.md, plans/server_o1_results.md, specs/frt_server.md | `27e53f3`: the plan, read against iroh-relay 1.7.0 (AccessControl, auth_token) and frt-sync, all links checked. Built with phase C since D11 was accepted: `b5ddf28`, whose test in crates/frt-broker/tests/mailbox.rs searches the files of a real server for names, titles, keys and addresses |
| 0aede16:F-003 | High | TARGET_VERIFIED | An invited device cannot use the relay it needs to join | plans/server_o1_plan.md, plans/server_o1_results.md, specs/frt_server.md | `27e53f3`: plan only: read against iroh-relay 1.7.0 (AccessControl, auth_token) and frt-sync, all links checked. Phase D is not built, and D12 waits for the user |
| 5a9e716:F-001 | High | VERIFIED | Every extra database channel gives an app another 16 MiB | crates/frt-broker/interfaces/broker.frt, crates/frt-broker/src/serve.rs, crates/frt-broker/src/store_host.rs, crates/frt-broker/tests/store_host.rs, crates/frt-ipc/src/lib.rs, crates/frt-ipc/src/region.rs, crates/frt-store/src/client.rs, crates/frt-store/src/regions.rs, crates/frt-store/src/serve.rs, crates/frt-store/src/serve_tests.rs, specs/frt_ipc.md, specs/frt_store.md | `4a9e226`: frt-ipc region tests 7, frt-store serve_tests 14, frt-broker store_host 2. **Left:** 4a9e226:F-001 (High), 4a9e226:F-002 |
| 1b85cdf:F-001 | High | VERIFIED | `NewX::new` stores the wrong value for a column named `value` | crates/frt-app-macros/src/schema.rs, crates/frt-app/tests/names.sql, crates/frt-app/tests/queries.rs | `4ac12f7`: frt-app queries 11 pass, frt-app-macros 14 pass |
| 1b85cdf:F-002 | High | TARGET_VERIFIED | Read, SQL, then delete needs an update right nobody lists | crates/frt-store/src/batch.rs, crates/frt-store/src/statement_tests.rs, crates/frt-store/src/writer.rs | `bebdb9d`: statement_tests a_check_before_a_statement_needs_no_right_to_update, which fails without the fix, 78 tests of writing, statements and regions pass |
| 67ab1ae:F-001 | High | VERIFIED | A resent batch answered with Busy can be saved twice | crates/frt-app/src/remote.rs, crates/frt-app/tests/remote.rs | `6b983c7`: frt-app remote 13, in_process 17 pass |
| d54b1a4:F-001 | High | TARGET_VERIFIED | One member can wedge a space with protected pieces or streams | crates/frt-box/src/shelf.rs, crates/frt-box/src/message.rs, plans/server_o1_plan.md | `0b2aae6`: shelf tests one_member_cannot_take_the_room_of_the_others and the_last_streams_are_for_keys (both fail without the limits), random_shelf with spaces of 80 to 400 bytes, the mailbox tests of frt-net |
| d54b1a4:F-002 | High | TARGET_VERIFIED | Shelf holds every stored payload in memory | crates/frt-box/src/shelf.rs, crates/frt-server/src/disk.rs, crates/frt-server/src/engine.rs, crates/frt-server/tests/memory.rs | `364dd52`: the same as bc42a75 F-003 |
| bc42a75:F-001 | High | TARGET_VERIFIED | Deleted pieces never free disk space | crates/frt-server/src/disk.rs, crates/frt-server/src/engine.rs, crates/frt-server/tests/disk_space.rs | `deba86d`: disk_space deleted_pieces_make_room_for_new_ones (at most 106 MB with 480 MB stored and deleted, 460 MB without the fix), disk::tests::cleaning_comes_to_an_end |
| bc42a75:F-002 | High | ALREADY_RESOLVED | Each Done rewrites the whole piece on disk |  | `98fda43`: a `Done` writes one record into `box_done`, and only `Put` writes a piece. `b9ff542` deletes in portions |
| bc42a75:F-003 | High | TARGET_VERIFIED | The server keeps every stored payload in memory | crates/frt-box/src/shelf.rs, crates/frt-server/src/disk.rs, crates/frt-server/src/engine.rs, crates/frt-server/tests/memory.rs | `364dd52`: memory stored_pieces_take_no_memory (29 to 33 MB with 240 MB stored, 269 MB without the fix), all tests of frt-box and frt-server but large_team, random_shelf, the mailbox tests of frt-net and frt-sim |
| bc42a75:F-004 | High | TARGET_VERIFIED | A failed commit is silent and can later become Ok | crates/frt-server/src/engine.rs, crates/frt-server/src/disk.rs, crates/frt-server/src/main.rs, crates/frt-server/server.service, crates/frt-server/tests/operation.rs | `20cab24`: operation a_server_that_cannot_write_any_more_ends_and_comes_back (the real program, every write fails) and engine::tests a_server_that_cannot_read_or_write_any_more_ends both fail without the fix, a_piece_that_was_not_saved_gets_no_ok, crash_200_kills |
| bc42a75:F-005 | High | TARGET_VERIFIED | Unread responses hold in-flight permits forever and block an account | crates/frt-server/src/node.rs, crates/frt-server/src/fair.rs, crates/frt-server/src/engine.rs, crates/frt-server/src/disk.rs, crates/frt-server/tests/hostile.rs | `4fe235a`: hostile answers_that_nobody_reads_block_nobody and answers_that_nobody_reads_take_little_memory, fair_use a_call_ends_after_its_time; each fails without its part of the fix (the server took 1.6 GB more without the limit of memory) |
| bc42a75:F-006 | High | TARGET_VERIFIED | Unfinished requests exhaust server memory without any authorization | crates/frt-server/src/wire.rs, crates/frt-server/src/node.rs, crates/frt-server/src/fair.rs, crates/frt-box/src/message.rs, crates/frt-net/src/mail_line.rs, crates/frt-server/tests/hostile.rs | `9340a25`: hostile unfinished_requests_take_little_memory (24 MB for 180 requests of 4.5 MB) fails without each of the three limits, a_device_that_was_removed_hears_it_for_large_pieces_too, mail_line an_answer_counts_before_everything_is_sent; stalled requests end as in fair_use a_call_ends_after_its_time. `7f8c161` corrects a hang that this brought: hostile large_pieces_of_one_device_do_not_stop_each_other |
| bc42a75:F-007 | High | TARGET_VERIFIED | One account at its connection cap locks out other accounts' devices | crates/frt-server/src/fair.rs, crates/frt-server/tests/fair_use.rs | `fcff1c9`: fair_use a_full_account_does_not_lock_out_a_device_of_another_team and fair::tests a_full_account_does_not_lock_out_the_devices_of_others, both fail without the fix |
| bc42a75:F-008 | High | TARGET_VERIFIED | Traffic bucket does not limit downloads or rejected uploads | crates/frt-server/src/fair.rs, crates/frt-server/src/node.rs, crates/frt-server/src/wire.rs, crates/frt-box/src/message.rs, crates/frt-server/tests/hostile.rs | `b59a7ac`: hostile downloads_keep_to_the_traffic_of_the_account (7 MB, 54 MB without the fix) and refused_uploads_keep_to_the_traffic (21 MB, 73 MB without the fix), fair::tests what_was_not_there_is_paid_later. This also corrects F-017 (Medium) |
| f92446a:F-001 | High | ALREADY_RESOLVED | A member who gives a copy can make itself owner in it |  | `3a85af3`, after the audit: the same |
| f92446a:F-002 | High | ALREADY_RESOLVED | A copy can write rows into other spaces of the joiner |  | `8f078cd`, after the audit: each row is checked before it is written. Has a test |
| cf395c1:F-001 | High | ALREADY_RESOLVED | An app that keeps writing prevents every membership decision |  | The audit says so under "At HEAD", not checked again |
| 3e7d07e:F-001 | High | VERIFIED | "Leave fullscreen" ignores real mouse clicks | crates/frt-shell/src/input.rs, crates/frt-shell/src/screen.rs, crates/frt-shell/tests/protocol.rs | `a1bb838`: protocol.rs, a real click with pauses; fails with the old code |
| 3e7d07e:F-002 | High | VERIFIED | A pane title can show another app's name | crates/frt-shell/src/screen.rs, crates/frt-shell/src/typing.rs, crates/frt-shell/tests/protocol.rs | `8c85adc`: a_title_never_gets_the_name_of_another_app; fails with the old code in 7 of 12 runs, and has 4 rounds now |
| 3e7d07e:F-003 | High | VERIFIED | A pane hidden mid-frame stays frozen on its small picture | crates/frt-shell/src/screen.rs, crates/frt-shell/src/service.rs, crates/frt-shell/tests/protocol.rs | `5dce8a8`: what_is_drawn_while_nobody_looks_is_given_back; fails with the old code |
| 3e7d07e:F-004 | High | VERIFIED | One app can exhaust the UI service's memory | crates/frt-shell/src/service.rs | `ce9181e`: unit test of the limit |
| 3f85235:F-002 | High | VERIFIED | A one-pixel scroll can stop all later Scrolled events | crates/frt-shell/tests/input.rs, crates/frt-ui/src/remote.rs | `70441fa`: a_list_goes_on_after_less_than_a_point; fails with the old code |
| 3f85235:F-003 | High | VERIFIED | Rounding tolerance lets a source rectangle leave its buffer | crates/frt-shell/src/place.rs | `fbe6050`: a_picture_never_leaves_its_buffer; fails without the limit |
| 9209d91:F-001 | High | VERIFIED | A finished drop ends whichever drag is current now | crates/frt-shell/src/desk.rs, crates/frt-shell/src/typing.rs, crates/frt-shell/tests/compositor/user.rs, crates/frt-shell/tests/input.rs | `4202a47`: a_drop_ends_only_itself; fails with the old code |
| 4e9ea25:F-001 | High | ALREADY_RESOLVED | The second invitation from the same home always fails |  | The audit says so under "At HEAD", not checked again |
| 883bbad:F-001 | High | ALREADY_RESOLVED | A lost store-service channel is never replaced, so sync stops silently |  | `99a6222`, after the audit: a running store gets a new channel. Has a test |
| 883bbad:F-002 | High | VERIFIED | Broker refuses to start on computers without IPv6 support | crates/frt-escape/src/sync.rs | `f708a92`: frt-escape 19 pass; not tried on a computer with ipv6.disable=1 |
| ded3cbc:F-001 | High | ALREADY_RESOLVED | Looking at a second invitation silences the spaces already shared |  | The audit says so under "At HEAD", not checked again |
| ded3cbc:F-002 | High | ALREADY_RESOLVED | A "no" to the old invitation counts as being removed |  | The audit says so under "At HEAD", not checked again |
| ded3cbc:F-003 | High | VERIFIED | Closing the store during deletion leaves rows behind forever | crates/frt-store/src/outside.rs, crates/frt-store/tests/joining.rs | `16882b0`: frt-store joining 20 pass, lib tests pass |
| c55e9b7:F-001 | High | VERIFIED | Installing fails after yes if a window layout was saved meanwhile | crates/frt-broker/src/bin/frt-b4-shell.rs, crates/frt-broker/src/install.rs, crates/frt-broker/src/offer.rs, crates/frt-broker/src/page.rs, crates/frt-broker/tests/shell.rs | `b58a8c3`: frt-broker shell 10 pass, b3 offer/update 4 pass; the test fails with 'stale offer' under the old rule |
| 321f4fd:F-001 | High | VERIFIED | One author whose envelopes are refused holds up the carried changes of all others | crates/frt-sync/src/carry.rs, crates/frt-sync/src/carry_tests.rs, crates/frt-sync/src/exchange.rs, crates/frt-sync/src/limits.rs | `124afc0`: frt-sync carry, exchange, flood, limits, members tests pass; 4 tests fail with the old order |
| 82c692c:F-001 | High | TARGET_VERIFIED | Removing a lost computer reports success although it can still be in a space | crates/frt-broker/interfaces/broker.frt, crates/frt-broker/interfaces/shell.frt, crates/frt-broker/src/devices.rs, crates/frt-broker/src/pairing.rs, crates/frt-broker/src/sharing.rs, crates/frt-broker/src/spaces.rs, crates/frt-broker/src/status.rs, crates/frt-broker/src/store_host.rs, crates/frt-broker/tests/sync.rs, crates/frt-shell/src/words.rs, crates/frt-shell/tests/sharing.rs, crates/frt-store/src/sync.rs, specs/frt_sync.md | `0ff5a82`: frt-broker devices, spaces, status, all of sync (new: a_lost_computer_does_not_get_in_when_the_home_returns), frt-store two_stores and joining, frt-shell lib and sharing, clippy |
| 82c692c:F-002 | High | TARGET_VERIFIED | One space whose home is away blocks all other spaces of a new computer | crates/frt-net/src/links.rs, crates/frt-net/src/links_tests.rs | `d232d8a`: links_tests a_space_that_waits_for_its_home_does_not_keep_the_others_away, all 106 tests of frt-net pass |
| 82c692c:F-003 | High | TARGET_VERIFIED | The home says that everything has arrived although nobody else has it | crates/frt-broker/interfaces/broker.frt, crates/frt-broker/interfaces/shell.frt, crates/frt-broker/src/devices.rs, crates/frt-broker/src/status.rs, crates/frt-broker/src/store_host.rs, crates/frt-broker/tests/sync.rs, crates/frt-net/src/links.rs, crates/frt-net/src/links_tests.rs, crates/frt-net/src/news.rs, crates/frt-net/src/service_tests.rs, crates/frt-shell/src/words.rs, crates/frt-shell/tests/sharing.rs, crates/frt-sim/examples/times.rs, crates/frt-sim/src/device.rs, crates/frt-sim/src/hostile.rs, crates/frt-sim/src/links.rs, crates/frt-sim/src/net.rs, crates/frt-sim/src/net_hostile.rs, crates/frt-sim/src/net_memory.rs, crates/frt-sim/src/net_store.rs, crates/frt-sim/src/run.rs, crates/frt-sim/src/world.rs, crates/frt-store/src/sync.rs, crates/frt-store/tests/stores/mod.rs, crates/frt-store/tests/two_stores.rs, crates/frt-sync/src/exchange.rs, crates/frt-sync/src/exchange_tests.rs, crates/frt-sync/src/join.rs, crates/frt-sync/src/message.rs, crates/frt-sync/src/ordered.rs, crates/frt-sync/src/tx.rs, crates/frt-sync/src/tx_fdb.rs, crates/frt-sync/src/tx_tests.rs, specs/frt_sync.md | `a531a25`: frt-sync lib, frt-store two_stores, joining, same_as_store, idle, frt-broker status, devices, sync, frt-shell lib and sharing, frt-test two_devices, all frt-sim tests, 3,000 random runs in memory (seeds 901100 to 904099), 40 with real stores. `94174b3`: the home asks who has its changes, because nobody answered a message without news (random run with seed 920838) |
| fea2391:F-001 | High | VERIFIED | The third way of installing does not work: the server cannot start with a relative folder | crates/frt-server/src/main.rs, crates/frt-server/tests/operation.rs | `60df082`: frt-server operation: the_program_alone_works_in_the_current_folder, a_new_server pass |
| 98fda43:F-001 | High | TARGET_VERIFIED | Any account can end the connections of devices of another account | crates/frt-box/src/feed.rs, crates/frt-box/src/lib.rs, crates/frt-box/src/shelf.rs, crates/frt-box/tests/random_shelf.rs, crates/frt-server/src/engine.rs, crates/frt-server/src/node.rs, crates/frt-server/tests/server_protocol.rs, plans/server_o1_results.md | `fd2b7c6`: frt-box and frt-server, all tests (new: another_account_cannot_end_the_connections_of_a_team, which fails without the fix), clippy |
| 479229b:F-001 | High | TARGET_VERIFIED | A hidden list redirects clicks to another element or drops them | crates/frt-ui/src/layer.rs, crates/frt-ui/src/list.rs, crates/frt-ui/tests/toolkit.rs | `8707ee2`: toolkit clicks_do_not_reach_the_rows_of_a_hidden_list, 11 tests of clicks, lists and hidden elements pass |
| 4a9e226:F-001 | High | TARGET_VERIFIED | Reused regions grow the pool far past 64 MiB without a check | crates/frt-ipc/src/region.rs | `73cea0c`: region tests 8 pass, with kept_regions_cannot_grow_beyond_the_limit, which fails without the fix |
| 0a2328e:F-001 | High | TARGET_VERIFIED | Read, SQL, then delete is still always denied in an installed app | crates/frt-store/src/batch.rs, crates/frt-store/src/statement_tests.rs, crates/frt-store/src/writer.rs | `bebdb9d`: statement_tests a_check_before_a_statement_needs_no_right_to_update, which fails without the fix, 78 tests of writing, statements and regions pass |
| 3719d76:F-005 | Medium | ALREADY_RESOLVED | Nothing signs a receipt, so the sync service can invent it |  | See "At HEAD" in the audit |
| 3719d76:F-006 | Medium | VERIFIED | A new device trusts the copy of any member | specs/frt_design_v1.md | The code already compares the copy with the signed state (crates/frt-sync/src/join.rs:761). The design now says so. `19ab496` |
| 3719d76:F-007 | Medium | VERIFIED | One counter for ordered and merged changes makes false gaps | specs/frt_sync.md, specs/frt_design_v1.md | Separate counts for ordered and merged changes (Y5). `c4d801c`, all links checked |
| 3719d76:F-008 | Medium | VERIFIED | Merged data differs after a member becomes a reader | specs/frt_design_v1.md | Each entry that takes away a right names the last numbers. `c9f0007`, all links checked |
| 3719d76:F-009 | Medium | ALREADY_RESOLVED | A copy does not say which messages it already contains |  | See "At HEAD" in the audit |
| 3719d76:F-010 | Medium | ALREADY_RESOLVED | The limits of one app add up to more memory than the store has |  | See "At HEAD" in the audit |
| 3719d76:F-011 | Medium | VERIFIED | Whoever knows a hash can read the object, also from another space | specs/frt_store.md, specs/frt_sync.md | An object belongs to a space, and a reference cannot be made up. `5975a11`, all links checked |
| 3719d76:F-012 | Medium | ALREADY_RESOLVED | The store prepares the queries of a package before the user agrees |  | See "At HEAD" in the audit |
| 3719d76:F-013 | Medium | VERIFIED | A server for messages sees hashes of contents | specs/frt_sync.md | Keyed names for objects, and no row sum for a server. `5975a11`, all links checked |
| 3719d76:F-014 | Medium | ALREADY_RESOLVED | Log entries are deleted before every device has them |  | See "At HEAD" in the audit |
| 2254ec2:F-002 | Medium | VERIFIED | Any writer can give the approval of somebody else | specs/frt_sync.md | Only the person in the row can answer. `ef4c4f2`, all links checked |
| 2254ec2:F-003 | Medium | ALREADY_RESOLVED | One device can invent receipts of all others |  | See "At HEAD" in the audit |
| 2254ec2:F-004 | Medium | ALREADY_RESOLVED | SQL statements of one app hold up everybody who writes |  | See "At HEAD" in the audit |
| 2254ec2:F-005 | Medium | VERIFIED | Two devices can disagree whether an approval came in time | specs/frt_sync.md | An entry ends the time limit. `ef4c4f2`, all links checked |
| 2254ec2:F-006 | Medium | VERIFIED | Parts of a raw object count as unused and are deleted | specs/frt_store.md | Lists count their parts. `db1b160`, all links checked |
| 3c79a81:F-002 | Medium | ALREADY_RESOLVED | A planned move of the home looks like a split history |  | See "At HEAD" in the audit |
| 3c79a81:F-003 | Medium | VERIFIED | The home can wait for lost entries without an end | crates/frt-sync/src/exchange.rs, crates/frt-sync/src/tx.rs | The wait is stored and ends after 7 days. `727e35a`: tests in frt-sync, two_stores and frt-sim |
| 3c79a81:F-004 | Medium | ALREADY_RESOLVED | The only record of a conflict disappears with its log entry |  | See "At HEAD" in the audit |
| 3c79a81:F-005 | Medium | VERIFIED | A blocked change can apply together with its replacement | specs/frt_sync.md, specs/frt_design_v1.md | Withdrawing (Y4). `727207f`, all links checked |
| 48e6c11:F-001 | Medium | ALREADY_RESOLVED | One app can use up the memory for all live views |  | See "At HEAD" in the audit |
| 48e6c11:F-002 | Medium | VERIFIED | Taking away a right has no effect while the original is quiet | specs/frt_store.md | Rights are checked without an event too. `502e1fc`, all links checked |
| 316bbda:F-001 | Medium | ALREADY_RESOLVED | A change has no limit for the size of the rows it touches |  | The audit says so under "At HEAD", not checked again |
| 316bbda:F-002 | Medium | PENDING | The decoder reserves memory for a claimed number of columns, beyond the promised limit |  |  |
| 316bbda:F-003 | Medium | PENDING | The tests do not notice if the decoder stops checking the form of a step |  |  |
| 09390a5:F-001 | Medium | PENDING | An ordinary index on a long column stops the space at a valid change |  |  |
| f152da7:F-001 | Medium | ALREADY_RESOLVED | Portions ignore the size of rows, so long rows stop a device for good |  | The audit says so under "At HEAD", not checked again |
| b5540b7:F-002 | Medium | ALREADY_RESOLVED | The home waits forever for lost entries that nobody has any more |  | See "At HEAD" in the audit |
| b5540b7:F-003 | Medium | VERIFIED | A forked home with the shorter log blocks the space without a stop | crates/frt-sync/src/exchange.rs, crates/frt-store/src/sync.rs | The stopped device shows the home why. `727e35a`: tests in frt-sync, two_stores and frt-sim. **Left:** 727e35a:F-001 |
| b5540b7:F-004 | Medium | VERIFIED | After a restart, the home forgets that it lacks entries | crates/frt-sync/src/tx.rs, crates/frt-sync/src/tx_fdb.rs | Stored in frt_space. `727e35a`: tests in frt-sync, two_stores and frt-sim. **Left:** 727e35a:F-002 |
| b5540b7:F-005 | Medium | PENDING | A burst of changes makes the partner send everything again for each of them |  |  |
| b535dbe:F-001 | Medium | VERIFIED | A late `Have` lets the home give out numbers that are already used | crates/frt-sync/src/exchange.rs, crates/frt-sync/src/message.rs | The newest message counts. `727e35a`: tests in frt-sync, two_stores and frt-sim |
| b535dbe:F-002 | Medium | PENDING | After one return, the runs accept every stop of every device |  |  |
| 734e0f5:F-001 | Medium | PENDING | Own waiting changes are loaded completely, outside of the new memory limit |  |  |
| 734e0f5:F-002 | Medium | ALREADY_RESOLVED | With long rows, one message blocks the user for minutes |  | The audit says so under "At HEAD", not checked again |
| a9aac48:F-001 | Medium | ALREADY_RESOLVED | The limit of 0.5 s leaves out writing and undoing |  | The audit says so under "At HEAD", not checked again |
| a9aac48:F-002 | Medium | ALREADY_RESOLVED | A batch that is repeated late is saved a second time |  | The audit says so under "At HEAD", not checked again |
| a9aac48:F-003 | Medium | ALREADY_RESOLVED | An app can fill the database with new sessions |  | The audit says so under "At HEAD", not checked again |
| a9aac48:F-004 | Medium | PENDING | An app that only updates rows becomes full at some time |  |  |
| a9aac48:F-005 | Medium | PENDING | Queries that overlap all the time let the log grow |  |  |
| 4394efc:F-001 | Medium | ALREADY_RESOLVED | An old `App` handle gets the rights of the next app with its number |  | The audit says so under "At HEAD", not checked again |
| 4394efc:F-002 | Medium | PENDING | A full database blocks the removal of apps and can block opening |  |  |
| 4394efc:F-003 | Medium | PENDING | The limits in memory stay old when a failed change is finished later |  |  |
| 4394efc:F-004 | Medium | PENDING | Grants with less than 64 KiB of memory are accepted, but no call works |  |  |
| 4394efc:F-005 | Medium | ALREADY_RESOLVED | Rights to tables outside of the current schema are never revoked |  | The audit says so under "At HEAD", not checked again |
| 09dc1a4:F-001 | Medium | ALREADY_RESOLVED | Closing the store after dropping a query can keep the database open for ever |  | The audit says so under "At HEAD", not checked again |
| 09dc1a4:F-002 | Medium | ALREADY_RESOLVED | An app can get `Revoked` although it has lost nothing |  | The audit says so under "At HEAD", not checked again |
| 09dc1a4:F-003 | Medium | PENDING | Queued rows still reach an app after it has lost its rights |  |  |
| 09dc1a4:F-004 | Medium | PENDING | A panic in the log of the host ends a query thread for good |  |  |
| 6cc6b18:F-003 | Medium | ALREADY_RESOLVED | The used bytes tell an app how long a hidden value is |  | The audit says so under "At HEAD", not checked again |
| 6cc6b18:F-004 | Medium | ALREADY_RESOLVED | A small batch gets `TooLarge` when other apps use the memory |  | The audit says so under "At HEAD", not checked again |
| 6cc6b18:F-005 | Medium | ALREADY_RESOLVED | The store goes on writing after an unknown commit outside of a batch |  | The audit says so under "At HEAD", not checked again |
| 6cc6b18:F-006 | Medium | ALREADY_RESOLVED | A full database can give `Internal` instead of `Full` |  | The audit says so under "At HEAD", not checked again |
| 6cc6b18:F-007 | Medium | PENDING | The search for the reason of a conflict ignores the time limit |  |  |
| e24cad6:F-001 | Medium | PENDING | `INSERT ... SELECT *` can fill the wrong columns after a change of rights |  |  |
| e24cad6:F-002 | Medium | PENDING | An assignment without an effect here is lost, and no device notices |  |  |
| e24cad6:F-003 | Medium | PENDING | A repeated batch that found nothing can run after later batches |  |  |
| e24cad6:F-004 | Medium | PENDING | Previews and refused batches can write large amounts to the log |  |  |
| e24cad6:F-005 | Medium | PENDING | No test covers `expect` for subqueries or the rows after a merge |  |  |
| 897ce92:F-001 | Medium | PENDING | A long index build blocks every checkpoint and the cleaning of a full database |  |  |
| a47e5a6:F-001 | Medium | PENDING | The twin test accepts several differences that an app could use |  |  |
| a47e5a6:F-002 | Medium | PENDING | The hostile test shows that limits are reached, not that they are kept |  |  |
| 142762f:F-001 | Medium | PENDING | A batch can change 3,999 rows although the limit is 2,000 |  |  |
| 6e31c9d:F-001 | Medium | PENDING | Rows with a new unique value are written in one piece, whatever the time |  |  |
| 6e31c9d:F-002 | Medium | PENDING | An app can still measure the exact length of a hidden value |  |  |
| 17f4d46:F-001 | Medium | PENDING | Hostile apps can hide long batches behind short ones, so their waits add up |  |  |
| 17f4d46:F-002 | Medium | PENDING | One slow write makes a harmless app wait again and again |  |  |
| 63bdd97:F-003 | Medium | ALREADY_RESOLVED | Of two removals at the same time, the second has no effect |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-004 | Medium | ALREADY_RESOLVED | A device that joins after a removal cannot read entries with an older key |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-005 | Medium | ALREADY_RESOLVED | An owner can remove the home, and then nobody orders changes anymore |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-006 | Medium | PENDING | An attacker can find a key with the same six digits for pairing |  |  |
| 63bdd97:F-007 | Medium | PENDING | A home that cannot decrypt cannot compute the hash that it has to sign |  |  |
| 63bdd97:F-008 | Medium | PENDING | Values of rows that are only read are no longer checked, although the spec promises it |  |  |
| a6f6822:F-001 | Medium | PENDING | The measurement that the decision rests on cannot be repeated |  |  |
| f9bf045:F-001 | Medium | ALREADY_RESOLVED | The last frames of a peer are lost if it closes with unread data |  | `39964a1`: recv_into_with_max_handles reads on after the first ECONNRESET |
| f9bf045:F-002 | Medium | PENDING | One message can reserve far more than six times its size |  |  |
| 73f6279:F-001 | Medium | PENDING | The random test leaves out many decoders, also those for messages from apps |  |  |
| 73f6279:F-002 | Medium | PENDING | Valid inputs count as accepted random ones, so a check can never fail |  |  |
| 73f6279:F-003 | Medium | PENDING | The memory check never sees the inputs that break its limit |  |  |
| 73f6279:F-004 | Medium | PENDING | No test sends newer data from a newer server to an older client |  |  |
| 73f6279:F-005 | Medium | PENDING | `@since` after a new case of an inline sum moves the whole method |  |  |
| 73f6279:F-006 | Medium | PENDING | A record as the first case of an inline sum loses its content |  |  |
| 73f6279:F-007 | Medium | PENDING | The service cannot see the client's version, and newer replies fail as `Internal` |  |  |
| 73f6279:F-008 | Medium | PENDING | Recursive types with handles generate code that does not compile |  |  |
| 73f6279:F-009 | Medium | PENDING | An interface with only events generates code that does not compile |  |  |
| 73f6279:F-010 | Medium | PENDING | A generated stream method cannot wait for credit, so long streams break off |  |  |
| 73f6279:F-011 | Medium | PENDING | After a malformed reply, the client reports `Closed` but the channel stays open |  |  |
| 73f6279:F-012 | Medium | PENDING | The broker fixture is not a mirror, and the connector's stream cannot be written |  |  |
| 73f6279:F-013 | Medium | PENDING | A `Bundle` can never carry a column with children, and the checker is silent |  |  |
| 73f6279:F-014 | Medium | PENDING | A small hostile definition exhausts the memory or the stack of its reader |  |  |
| a511f2e:F-008 | Medium | ALREADY_RESOLVED | `AppLoop` accepts calls of its peer and never answers them |  | `bf54922`: AppLoop closes the channel of a peer that calls |
| a511f2e:F-009 | Medium | PENDING | A reply that is too large removes the call, and the client waits for ever |  |  |
| a511f2e:F-010 | Medium | PENDING | An honest burst of large calls closes the own channel of the app |  |  |
| a511f2e:F-011 | Medium | ALREADY_RESOLVED | The UI thread is not woken when its channel closes |  | The audit says so under "At HEAD", not checked again |
| a511f2e:F-012 | Medium | PENDING | A dropped stream keeps its call open until the deadline |  |  |
| 7a92874:F-002 | Medium | ALREADY_RESOLVED | Regions that make room for others disappear without a message to the app |  | The audit says so under "At HEAD", not checked again |
| 7a92874:F-003 | Medium | PENDING | Nested lists can be packed, but their description does not fit the wire format |  |  |
| 7a92874:F-004 | Medium | PENDING | Values below a `NULL` struct are copied into shared memory |  |  |
| 7a92874:F-005 | Medium | ALREADY_RESOLVED | The reserve region is built while a batch waits for it |  | The audit says so under "At HEAD", not checked again |
| 7a92874:F-006 | Medium | ALREADY_RESOLVED | Every value is copied twice on its way into the region |  | The audit says so under "At HEAD", not checked again |
| 106b6e4:F-001 | Medium | PENDING | A sealed buffer no longer counts toward the limit of the app |  |  |
| 106b6e4:F-002 | Medium | PENDING | Nothing checks that the staging copy is free of data races |  |  |
| a36bbf8:F-001 | Medium | PENDING | The random runs have no common service, although the plan asks for one |  |  |
| a36bbf8:F-002 | Medium | PENDING | The model ignores contents and copies its numbers from the code under test |  |  |
| a36bbf8:F-003 | Medium | PENDING | A refused system call whose error is ignored passes the sandbox test |  |  |
| a36bbf8:F-004 | Medium | PENDING | Several hostile peers pass even if their attack has no effect |  |  |
| c3fcc81:F-002 | Medium | PENDING | The results demand no design change although several values exceed the limits |  |  |
| c3fcc81:F-003 | Medium | PENDING | A failed direct send discards replies that have already arrived |  |  |
| c3fcc81:F-004 | Medium | PENDING | Nothing prepares the reserve region that the spec and comments promise |  |  |
| c3fcc81:F-005 | Medium | PENDING | The new packing code that hides `NULL` values has almost no tests |  |  |
| 577f13b:F-001 | Medium | ALREADY_RESOLVED | Snapshots that an app never takes can need 1.6 GB in the store |  | The audit says so under "At HEAD", not checked again |
| 577f13b:F-002 | Medium | ALREADY_RESOLVED | The memory for views is not enough for the promised 16 apps |  | The audit says so under "At HEAD", not checked again |
| 577f13b:F-003 | Medium | ALREADY_RESOLVED | Many slow queries cannot all have a new snapshot within one query time |  | The audit says so under "At HEAD", not checked again |
| 216bbf7:F-001 | Medium | PENDING | The tests compare the lists with themselves and miss a wrong entry |  |  |
| a3d1c2d:F-001 | Medium | TARGET_VERIFIED | An app can grow the memory of the broker with invented call numbers | crates/frt-sandbox/src/listener.rs | `622befd`: listener test invented_numbers_take_no_memory |
| a3d1c2d:F-002 | Medium | PENDING | The test for the bypass flags also passes if the launcher accepts them |  |  |
| d891b06:F-001 | Medium | TARGET_VERIFIED | The memory limit does not cover swap, so an app can fill it | crates/frt-launch/tests/scope_and_bwrap.rs, crates/frt-sandbox/src/systemd.rs, specs/frt_broker.md | `6d4b8ff`: scope_and_bwrap (frt-launch) reads memory.swap.max of a started app. Without the limit it says max |
| d891b06:F-002 | Medium | TARGET_VERIFIED | `systemd-run` replaces `$` in paths and arguments before `bwrap` sees them | crates/frt-launch/tests/scope_and_bwrap.rs, crates/frt-sandbox/src/systemd.rs | `5509ff0`: systemd test a_program_gets_its_arguments_unchanged, which fails without the option |
| d891b06:F-003 | Medium | TARGET_VERIFIED | `stop_scope` reports success when `systemctl` itself fails | crates/frt-sandbox/src/systemd.rs | `32d0d24`: systemd test without_the_bus_of_the_user_nothing_counts_as_stopped (fails without the fix), scope_and_bwrap of frt-launch |
| b22a105:F-001 | Medium | PENDING | The test of the memory limit passes without a limit |  |  |
| b22a105:F-002 | Medium | PENDING | The startup check skips x32 and most targets without a word |  |  |
| b22a105:F-003 | Medium | PENDING | Two announced checks verify nothing |  |  |
| b22a105:F-004 | Medium | PENDING | The write test on package files fails for another reason |  |  |
| b22a105:F-005 | Medium | PENDING | The ordinary workload ignores a package asset that it cannot read |  |  |
| fa3fb66:F-001 | Medium | PENDING | A database file with another mode stops every checkpoint |  |  |
| fa3fb66:F-002 | Medium | PENDING | The test never tries to read the other database |  |  |
| fb0ad1e:F-003 | Medium | ALREADY_RESOLVED | Calls never expire, so the app waits forever and the broker spins |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-004 | Medium | ALREADY_RESOLVED | Queries and commits of one app block the whole store service |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-005 | Medium | PENDING | A granted app can use up all file descriptors of the store |  |  |
| fb0ad1e:F-006 | Medium | ALREADY_RESOLVED | A query result above 64 KiB gets no answer at all |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-007 | Medium | ALREADY_RESOLVED | Every store gets the demo schema and serves only app 1 |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-008 | Medium | ALREADY_RESOLVED | A granted app can get `Denied` by chance during the start |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-009 | Medium | ALREADY_RESOLVED | Reading the output of a running app can block the whole broker |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-010 | Medium | ALREADY_RESOLVED | All sandboxes die when the thread that called `Broker::start` ends |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-011 | Medium | ALREADY_RESOLVED | After every start, the store lets all apps wait five seconds |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-012 | Medium | PENDING | The `SO_PASSRIGHTS` test never looks at a socket of the broker |  |  |
| 68bcc03:F-001 | Medium | PENDING | The idle check passes if the app or the store has ended |  |  |
| 68bcc03:F-002 | Medium | PENDING | The 5 ms limit during a flood is printed but not checked |  |  |
| 68bcc03:F-003 | Medium | ALREADY_RESOLVED | A store that is killed during its first start never opens again |  | The audit says so under "At HEAD", not checked again |
| d6f1f30:F-001 | Medium | PENDING | The pairing digits do not cover the encryption key of the new device |  |  |
| d6b1819:F-003 | Medium | PENDING | A home without the epoch key cannot compute the hash that it must sign |  |  |
| d6b1819:F-004 | Medium | PENDING | Most signed and authenticated fields are never altered in a test |  |  |
| a3cd554:F-004 | Medium | PENDING | The key of a new epoch is stored before the epoch exists, or not at all |  |  |
| a3cd554:F-005 | Medium | PENDING | The last owner is protected as a person, not as somebody who can act |  |  |
| a3cd554:F-006 | Medium | ALREADY_RESOLVED | No random run or test covers changes of members away from the home |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-009 | Medium | ALREADY_RESOLVED | A dropped message is never asked for again |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-010 | Medium | ALREADY_RESOLVED | Signatures are checked before the limit for floods |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-011 | Medium | ALREADY_RESOLVED | Two owners that rotate at the same time can keep a wrong key |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-012 | Medium | PENDING | An entry can be stored with the proof of another batch |  |  |
| 9f6b7db:F-013 | Medium | ALREADY_RESOLVED | Removed devices still receive the state of the space |  | The audit says so under "At HEAD", not checked again |
| 9f6b7db:F-014 | Medium | PENDING | Only one side notices that the histories differ |  |  |
| 9f6b7db:F-015 | Medium | PENDING | A home without the keys cannot order anything, although the comment says so |  |  |
| 9f6b7db:F-016 | Medium | PENDING | The flood test and the random runs leave out the cases that fail |  |  |
| 64e2a74:F-012 | Medium | ALREADY_RESOLVED | A copy is encrypted with an old key that a removed member still has |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-013 | Medium | ALREADY_RESOLVED | The joining device cannot preview a space, and nothing carries the messages |  | The audit says so under "At HEAD", not checked again |
| 64e2a74:F-014 | Medium | PENDING | A portion of a copy has no limit in bytes |  |  |
| 64e2a74:F-015 | Medium | PENDING | Deleting a space reads the deleted rows again and again |  |  |
| 64e2a74:F-016 | Medium | PENDING | The crash test does not crash |  |  |
| 926696b:F-003 | Medium | ALREADY_RESOLVED | The runs skip a joining device that can never get in |  | The audit says so under "At HEAD", not checked again |
| 926696b:F-004 | Medium | PENDING | Some hostile tests would also pass without the protection |  |  |
| 926696b:F-005 | Medium | PENDING | Entries that the home no longer has are silently left out |  |  |
| 431d5b9:F-002 | Medium | PENDING | A long query makes a finished join return an error |  |  |
| 431d5b9:F-003 | Medium | PENDING | Own changes and the size of a log entry are measured without cryptography |  |  |
| 431d5b9:F-004 | Medium | PENDING | The results list a fix that is only in the simulator |  |  |
| 904f422:F-002 | Medium | ALREADY_RESOLVED | Statements on tables with `sync = 'none'` pass, but the store refuses them |  | The audit says so under "At HEAD", not checked again |
| 904f422:F-003 | Medium | PENDING | The checks know parameter types that the store does not know |  |  |
| 904f422:F-004 | Medium | PENDING | The length of `TEXT(100)` and `VARBYTES(32)` is ignored without a message |  |  |
| a6fd515:F-001 | Medium | ALREADY_RESOLVED | Conditions are taken out although the rest of the query can fail |  | The audit says so under "At HEAD", not checked again |
| 5c73eee:F-002 | Medium | PENDING | A change that arrives during a preparation is lost without a sign |  |  |
| 5c73eee:F-003 | Medium | PENDING | One scroll or jump can request nearly the whole table |  |  |
| d502054:F-001 | Medium | PENDING | Errors of `query!` show the wrong line and mark the wrong place |  |  |
| d502054:F-002 | Medium | PENDING | Keys of `DISTINCT` queries with numbers, aliases or `row_number()` are judged wrongly |  |  |
| d502054:F-003 | Medium | PENDING | The newest row of each group is refused with a misleading hint |  |  |
| 0b60cd0:F-002 | Medium | PENDING | A cancelled composition over a selection deletes text without telling the app |  |  |
| 0b60cd0:F-003 | Medium | PENDING | Lines of slanted text vanish when only their left part is drawn again |  |  |
| 0b60cd0:F-004 | Medium | PENDING | A new scale with the same pixel size keeps the old layout |  |  |
| 0b60cd0:F-005 | Medium | PENDING | Pasting during a composition loses a part of the pasted text |  |  |
| 0b60cd0:F-006 | Medium | PENDING | The pixel tests compare the copied renderer only with itself |  |  |
| 0b60cd0:F-007 | Medium | PENDING | Paint calls are not counted, and two counters miss most of the work |  |  |
| ab0fac0:F-003 | Medium | PENDING | Every changed binding runs its own pass over the layout |  |  |
| ab0fac0:F-004 | Medium | PENDING | Widgets keep showing a deleted row, and their handlers still send commands |  |  |
| ab0fac0:F-005 | Medium | PENDING | The `List` element builder is missing |  |  |
| ab0fac0:F-006 | Medium | PENDING | The tests check counters, but never the picture or text inputs |  |  |
| 75db1bc:F-003 | Medium | PENDING | Rows that move past the window make the next scroll jump |  |  |
| 75db1bc:F-004 | Medium | PENDING | The Tab key follows the order of the slots, not of the rows |  |  |
| 75db1bc:F-005 | Medium | PENDING | If the top visible row moves, the whole view follows it |  |  |
| 75db1bc:F-006 | Medium | PENDING | A `Reset` before a snapshot loses scroll position and focus |  |  |
| 75db1bc:F-007 | Medium | PENDING | A jump in the list runs the layout for each row and value |  |  |
| 75db1bc:F-008 | Medium | PENDING | No test moves a row, types in a recycled row or compares pixels |  |  |
| 75db1bc:F-009 | Medium | PENDING | Rows allow only six fixed widgets and never see frame state |  |  |
| b1a8e58:F-003 | Medium | PENDING | Error in one part leaves the tables of a group at different versions |  |  |
| b1a8e58:F-004 | Medium | PENDING | `Reset` empties the list and loses scroll position and focus |  |  |
| b1a8e58:F-005 | Medium | ALREADY_RESOLVED | Driver throws away copied text, cursor, input method and popups |  | The audit says so under "At HEAD", not checked again |
| b1a8e58:F-006 | Medium | ALREADY_RESOLVED | Click is lost if the row moves between press and release |  | The audit says so under "At HEAD", not checked again |
| b1a8e58:F-007 | Medium | ALREADY_RESOLVED | Larger pane shows an empty area until new data comes |  | The audit says so under "At HEAD", not checked again |
| b1a8e58:F-008 | Medium | ALREADY_RESOLVED | Change in an invisible reserve row redraws the whole pane |  | The audit says so under "At HEAD", not checked again |
| b1a8e58:F-009 | Medium | PENDING | Queue of signals grows without a limit while there is no input |  |  |
| b1a8e58:F-010 | Medium | ALREADY_RESOLVED | Click on an overlay moves away with the row behind it |  | The audit says so under "At HEAD", not checked again |
| cb4209b:F-005 | Medium | PENDING | Open overlay is drawn and sent again with every commit |  |  |
| cb4209b:F-006 | Medium | PENDING | Resize is lost for a list if other data comes in the same frame |  |  |
| cb4209b:F-007 | Medium | PENDING | Test for screen readers counts nodes but never reads them |  |  |
| 36ccfdc:F-002 | Medium | PENDING | Repair for pointer events misses lists, old places and wide elements |  |  |
| 36ccfdc:F-003 | Medium | PENDING | Random runs never delete rows, scroll by pixels or see an error |  |  |
| d570f82:F-002 | Medium | PENDING | No test compares pixels with the new clip skipping and tighter glyph margins |  |  |
| d570f82:F-003 | Medium | PENDING | Each pane allocates its own glyph atlas of 64 MiB |  |  |
| b971f57:F-002 | Medium | ALREADY_RESOLVED | Failed writes while trying a statement never arrive as `Io` |  | The audit says so under "At HEAD", not checked again |
| 5f7bdd7:F-001 | Medium | PENDING | A staged change that is never saved ends a view for good |  |  |
| 5f7bdd7:F-002 | Medium | PENDING | One staged row that cannot be computed makes a committed change count twice |  |  |
| f40f15c:F-001 | Medium | PENDING | A row that only `tx.sql` changes loses the conditions of what was read |  |  |
| f40f15c:F-002 | Medium | ALREADY_RESOLVED | Statements with the same text and other value types share one number |  | The audit says so under "At HEAD", not checked again |
| 47fd902:F-001 | Medium | PENDING | The way out for slow searches is unmeasured and does not cover opening one |  |  |
| 41d12c0:F-001 | Medium | PENDING | A panic while creating a space or in maintenance never requests reopening |  |  |
| d9603ef:F-001 | Medium | ALREADY_RESOLVED | An old offer can still be accepted and bring back an old version |  | The audit says so under "At HEAD", not checked again |
| d9603ef:F-002 | Medium | ALREADY_RESOLVED | A crash during an installation leaves a database without its schema |  | The audit says so under "At HEAD", not checked again |
| d9603ef:F-003 | Medium | ALREADY_RESOLVED | Revoking a busy app can take the database from all other apps |  | The audit says so under "At HEAD", not checked again |
| d9603ef:F-004 | Medium | ALREADY_RESOLVED | Open channels stay usable while the broker unpacks a package |  | The audit says so under "At HEAD", not checked again |
| d9603ef:F-005 | Medium | ALREADY_RESOLVED | A passed-on grant keeps rights that its source has lost |  | The audit says so under "At HEAD", not checked again |
| 2ec3f3b:F-001 | Medium | PENDING | Optional choices that are carried over can make a valid update impossible to offer |  |  |
| 2ec3f3b:F-002 | Medium | PENDING | No test notices an update that gains `insert` or `delete` without a question |  |  |
| d2ec508:F-001 | Medium | PENDING | Half-removed package folder is later accepted as a complete installation |  |  |
| a10b5fc:F-001 | Medium | PENDING | After a clock jump, the result of an expiry is lost |  |  |
| a10b5fc:F-002 | Medium | PENDING | If the sync of the folder fails after the rename, disk and memory disagree, and the test hook hides it |  |  |
| a10b5fc:F-003 | Medium | ALREADY_RESOLVED | Grants that expire while another one is revoked get no notice |  | The audit says so under "At HEAD", not checked again |
| a10b5fc:F-004 | Medium | ALREADY_RESOLVED | Closed channels never leave the capability table |  | The audit says so under "At HEAD", not checked again |
| a10b5fc:F-005 | Medium | PENDING | The 10,000 random runs never meet a grant that is expired but not yet swept |  |  |
| e2d56e2:F-001 | Medium | PENDING | Checker accepts parameter queries that the store then refuses |  |  |
| e2d56e2:F-002 | Medium | PENDING | A busy app can delay its own revocation without limit |  |  |
| e2d56e2:F-003 | Medium | ALREADY_RESOLVED | Installations that each succeed can make `Apps` impossible to answer |  | The audit says so under "At HEAD", not checked again |
| 9549a7e:F-005 | Medium | PENDING | If undoing an installation is interrupted, this app can never be installed again |  |  |
| 9549a7e:F-006 | Medium | PENDING | A failed sync after the rename can leave a state with which the broker does not start |  |  |
| 9549a7e:F-007 | Medium | PENDING | An update that makes a needed `read` optional cannot be offered |  |  |
| 9549a7e:F-008 | Medium | ALREADY_RESOLVED | The worker waits for the checker without a limit, and ended launches are never removed |  | The audit says so under "At HEAD", not checked again |
| 9549a7e:F-009 | Medium | PENDING | One bad or slow database keeps the whole broker from starting |  |  |
| 9549a7e:F-010 | Medium | PENDING | The paths on which something fails have no test |  |  |
| 09dfa6d:F-001 | Medium | PENDING | The version test avoids the case that fails |  |  |
| 09dfa6d:F-002 | Medium | PENDING | No crash or failure is tested while a failed installation is undone |  |  |
| 09dfa6d:F-003 | Medium | PENDING | The crash tests contain no row, so they would not notice lost data |  |  |
| 09dfa6d:F-004 | Medium | PENDING | That the third app goes on after a revocation is not checked |  |  |
| 09dfa6d:F-005 | Medium | PENDING | If a package kills the worker, the test counts it as refused |  |  |
| a9df139:F-001 | Medium | PENDING | The 5 ms check never measures a granted request |  |  |
| 69d719b:F-001 | Medium | ALREADY_RESOLVED | One app over its own memory limit can end all hidden apps |  | The audit says so under "At HEAD", not checked again |
| 69d719b:F-002 | Medium | ALREADY_RESOLVED | A hidden app that never connects is never frozen |  | The audit says so under "At HEAD", not checked again |
| 52dd43e:F-001 | Medium | TARGET_VERIFIED | A hostile app can switch its core dumps back on | crates/frt-escape/src/attacks.rs, crates/frt-sandbox/src/bpf.rs, crates/frt-sandbox/src/doc_check.rs, crates/frt-sandbox/src/profiles.rs, specs/frt_sandbox.md | `eae2020`: frt-sandbox library (the filter with and without a new limit), frt-escape (two new attacks: setrlimit and prlimit of a host process), store_sandbox and b1 of frt-broker, operation of frt-server, sandbox_syscalls of frt-ipc |
| 80a0a79:F-002 | Medium | PENDING | An app that never connects runs 10 s after every hide |  |  |
| 11839b5:F-001 | Medium | PENDING | Hiding several apps with little memory ends all of them |  |  |
| a152c14:F-001 | Medium | PENDING | Check for connections to third parties silently removed |  |  |
| a152c14:F-002 | Medium | ALREADY_RESOLVED | Leaving a space has no design and cannot work directly |  | The audit says so under "At HEAD", not checked again |
| a152c14:F-003 | Medium | ALREADY_RESOLVED | Largest message exceeds the connection's memory limit |  | The audit says so under "At HEAD", not checked again |
| 05b3a67:F-001 | Medium | ALREADY_RESOLVED | File is committed with unresolved merge conflict markers |  | The audit says so under "At HEAD", not checked again |
| 275c362:F-003 | Medium | PENDING | Random runs cannot detect mixed or wrongly versioned bundles |  |  |
| 275c362:F-004 | Medium | PENDING | The harness silently drops live queries that the store wrongly refuses |  |  |
| 275c362:F-005 | Medium | PENDING | A failed source is forgotten when another one ends the turn |  |  |
| 64a2ab9:F-001 | Medium | PENDING | Four apps can use up the live views of all others |  |  |
| 490c2b6:F-001 | Medium | PENDING | Catch-up just below 2,000 rows still ends healthy grouped live queries |  |  |
| 0aede16:F-004 | Medium | ALREADY_RESOLVED | Removing a member was said never to open new paths |  | The audit says so under "At HEAD", not checked again |
| 0aede16:F-005 | Medium | PENDING | The pairing code is not limited to one attempt |  |  |
| 0aede16:F-006 | Medium | PENDING | Receipts do not say which history they belong to |  |  |
| 0aede16:F-007 | Medium | PENDING | Moving the home leaves three cases undefined |  |  |
| 0aede16:F-008 | Medium | PENDING | Only one owner's account can keep the mailbox list current |  |  |
| 0aede16:F-009 | Medium | PENDING | Entries under the old tag are lost after collecting the key |  |  |
| 0aede16:F-010 | Medium | PENDING | One absent device blocks the mailbox, and its limit cannot be met |  |  |
| 0aede16:F-011 | Medium | PENDING | A 20 GB model exceeds the 10 GiB limit, and nothing raises it |  |  |
| 0aede16:F-012 | Medium | PENDING | Cleaning up can delete parts of an unfinished import |  |  |
| 0aede16:F-013 | Medium | PENDING | B4 keeps D-Bus out of the broker, U2 puts it in |  |  |
| 0aede16:F-014 | Medium | PENDING | The "fixed" contract lacks calls that both plans need |  |  |
| 0aede16:F-015 | Medium | PENDING | Joining a space yourself shows no new paths |  |  |
| 0aede16:F-016 | Medium | ALREADY_RESOLVED | Queries that nobody calls would add rights |  | The audit says so under "At HEAD", not checked again |
| 3a6be5a:F-001 | Medium | ALREADY_RESOLVED | Rights change during a reload ends a still-allowed query as revoked |  | The audit says so under "At HEAD", not checked again |
| 3a6be5a:F-002 | Medium | PENDING | Two parameter sets that fail in turn bypass the view pause |  |  |
| 3a6be5a:F-003 | Medium | PENDING | Failed view creation never starts the ten second pause |  |  |
| 3a6be5a:F-004 | Medium | PENDING | The rights test checks neither hidden columns nor wrong endings |  |  |
| 5a9e716:F-002 | Medium | PENDING | One small change can end an unrelated large live query |  |  |
| 5a9e716:F-003 | Medium | PENDING | A refused second Take hides the loss of the first |  |  |
| e358e29:F-001 | Medium | PENDING | Returning from a rest ends large queries with TooLarge |  |  |
| e358e29:F-002 | Medium | PENDING | Returning during the 10 s pause ends every healthy query |  |  |
| 213d039:F-001 | Medium | PENDING | Protected pieces of one member can block the mailbox |  |  |
| baefa46:F-001 | Medium | ALREADY_RESOLVED | The generated main ends on the first event, not on close |  | The audit says so under "At HEAD", not checked again |
| baefa46:F-002 | Medium | PENDING | A reason can contain Unicode line breaks and fill several lines |  |  |
| 1b85cdf:F-003 | Medium | PENDING | Replacing a row by delete and insert fails once installed |  |  |
| 1b85cdf:F-004 | Medium | PENDING | `NotGiven` misses new rows that SQL creates or changes |  |  |
| 1538ad0:F-001 | Medium | PENDING | Build report hides a removed or changed row condition |  |  |
| 1538ad0:F-002 | Medium | PENDING | Build signs packages that the installer always refuses |  |  |
| 1538ad0:F-003 | Medium | PENDING | User's Cargo profile settings change the package |  |  |
| 1538ad0:F-004 | Medium | PENDING | Store schema limits fail late, without a line |  |  |
| 67ab1ae:F-002 | Medium | PENDING | A refused live query does not wake the app |  |  |
| d54b1a4:F-003 | Medium | PENDING | Fourth sender's newest Latest piece is refused |  |  |
| d54b1a4:F-004 | Medium | PENDING | Limits ignore bookkeeping for tiny pieces and retired tags |  |  |
| d54b1a4:F-005 | Medium | PENDING | 65th rotation in 30 days is refused |  |  |
| d54b1a4:F-006 | Medium | PENDING | Retrying an accepted Register returns Refused |  |  |
| d54b1a4:F-007 | Medium | PENDING | List hides streams that lost all their pieces |  |  |
| d54b1a4:F-008 | Medium | PENDING | Every Done rescans all stored pieces of the stream |  |  |
| d54b1a4:F-009 | Medium | PENDING | Random runs never check what Register deletes or whom it removes |  |  |
| d54b1a4:F-010 | Medium | PENDING | Random runs accept any Put answer, even if nothing was stored |  |  |
| bc42a75:F-009 | Medium | PENDING | Server sandbox allows every IP and netlink protocol, not only UDP/TCP |  |  |
| bc42a75:F-010 | Medium | PENDING | Refused connections can fill the disk |  |  |
| bc42a75:F-011 | Medium | PENDING | Every list change rebuilds a server-wide index under lock |  |  |
| bc42a75:F-012 | Medium | PENDING | Get takes quadratic time on network threads |  |  |
| bc42a75:F-013 | Medium | PENDING | Log maintenance stalls all writes every minute |  |  |
| bc42a75:F-014 | Medium | PENDING | Newly registered devices keep the global unregistered connection slot |  |  |
| bc42a75:F-015 | Medium | PENDING | Default setup code advertises 0.0.0.0 as the server address |  |  |
| bc42a75:F-016 | Medium | PENDING | A failed first start never shows the setup code again |  |  |
| bc42a75:F-017 | Medium | PENDING | Forged Register requests drain another account's request bucket |  |  |
| bc42a75:F-018 | Medium | PENDING | Exit-check tests prove less than the results document claims |  |  |
| bc42a75:F-019 | Medium | PENDING | Server runs unsandboxed without warning on non-x86_64 |  |  |
| f92446a:F-003 | Medium | PENDING | Random runs never crash during a removal, invitation or contact |  |  |
| f92446a:F-004 | Medium | PENDING | Donor says "Done" to a joiner that lost part of its file |  |  |
| f92446a:F-005 | Medium | PENDING | Receiver keeps downloading after loading has already failed |  |  |
| f92446a:F-006 | Medium | PENDING | Removed device ignores a notice from an owner it does not know |  |  |
| 310e328:F-001 | Medium | PENDING | Recreated interface keeps a dead IPv4 socket forever |  |  |
| 310e328:F-002 | Medium | PENDING | Unrelated interface changes restart 30 seconds of asking |  |  |
| 310e328:F-003 | Medium | PENDING | One shared signature budget lets others hide real devices |  |  |
| b05f24d:F-001 | Medium | PENDING | Rotating the connection key in a contact bypasses all dial pauses |  |  |
| b05f24d:F-002 | Medium | PENDING | Old Have survives a store crash during start |  |  |
| b05f24d:F-003 | Medium | PENDING | Copy limit is forgotten whenever the store restarts |  |  |
| cf395c1:F-002 | Medium | ALREADY_RESOLVED | Messages over the flood limit are dropped and never made up for |  | The audit says so under "At HEAD", not checked again |
| cf395c1:F-003 | Medium | PENDING | A contact that could not be saved is never retried |  |  |
| cf395c1:F-004 | Medium | PENDING | Members and state stay outdated after a partly saved message |  |  |
| cf395c1:F-005 | Medium | PENDING | A taken-over store can collect signed decisions for later use |  |  |
| cf395c1:F-006 | Medium | PENDING | Prechecked batches are applied after the log changed, hiding a fork |  |  |
| c09db6d:F-002 | Medium | ALREADY_RESOLVED | A changed child of an unchanged layer is never shown |  | The audit says so under "At HEAD", not checked again |
| c09db6d:F-003 | Medium | ALREADY_RESOLVED | Clipped parents move their children, and do not clip them |  | The audit says so under "At HEAD", not checked again |
| c09db6d:F-004 | Medium | PENDING | RequestFrame and NewBuffer have no rate limit |  |  |
| c09db6d:F-005 | Medium | PENDING | The test compositor accepts what the protocol does not |  |  |
| c09db6d:F-006 | Medium | ALREADY_RESOLVED | Apps hidden while the UI service is away stay frozen forever |  | The audit says so under "At HEAD", not checked again |
| c09db6d:F-007 | Medium | PENDING | Resizing a very large pane exhausts the buffer limit and freezes it |  |  |
| c09db6d:F-008 | Medium | PENDING | Removed layers stay visible after a commit is refused as TooOften |  |  |
| c09db6d:F-009 | Medium | PENDING | Tests of U1 never run with RemotePane |  |  |
| 3e7d07e:F-005 | Medium | PENDING | Apps that start in a hidden tab are never suspended |  |  |
| 3e7d07e:F-006 | Medium | PENDING | Choosing an "is open" app may show nothing and drop focus |  |  |
| 3e7d07e:F-007 | Medium | PENDING | Shrinking a hidden pane blocks every window |  |  |
| 3e7d07e:F-008 | Medium | PENDING | Opening FRT is lost if the UI service fails at start |  |  |
| 4fcbf0d:F-001 | Medium | PENDING | An app next to an animated pane can have two frames underway |  |  |
| 3f85235:F-004 | Medium | PENDING | A refused commit that drops a page ends the pane |  |  |
| 3f85235:F-005 | Medium | PENDING | About eight scrolled lists exceed the limit of 64 layers |  |  |
| 9209d91:F-002 | Medium | PENDING | Refused drags or copies stay "our current content" forever |  |  |
| 9209d91:F-003 | Medium | PENDING | A hidden pane never hears Up or Leave |  |  |
| 9209d91:F-004 | Medium | PENDING | With Dvorak and US layouts, Ctrl+comma closes the tab |  |  |
| 9209d91:F-005 | Medium | PENDING | Changing the field within a pane does not reset the input method |  |  |
| 9209d91:F-006 | Medium | PENDING | Copy answers Ok before large contents are copied |  |  |
| 9209d91:F-007 | Medium | PENDING | F11 and F12 switch on Masonry's developer tools in every app |  |  |
| 9209d91:F-008 | Medium | PENDING | Ctrl+C, Ctrl+X and Ctrl+A do nothing with a non-Latin layout |  |  |
| 9209d91:F-009 | Medium | PENDING | The toolkit's text field cannot be marked as a password |  |  |
| 257d2ab:F-001 | Medium | ALREADY_RESOLVED | The last message before a farewell can be thrown away |  | The audit says so under "At HEAD", not checked again |
| 257d2ab:F-002 | Medium | ALREADY_RESOLVED | Opening the endpoint again can lose its port |  | The audit says so under "At HEAD", not checked again |
| 4e9ea25:F-002 | Medium | PENDING | Columns without a read right silently become NULL |  |  |
| 4e9ea25:F-003 | Medium | PENDING | Comparing rows is wrong for NaN and negative zero |  |  |
| 6de8f16:F-001 | Medium | PENDING | `frt test` cannot reach the promised minute for 1,000 runs |  |  |
| 883bbad:F-003 | Medium | TARGET_VERIFIED | One number from a store crashes the broker, also after restarts | crates/frt-broker/src/serve/sync.rs | `f44e64a`: serve::sync test no_end_of_an_invitation_stops_the_clock |
| 883bbad:F-004 | Medium | TARGET_VERIFIED | An accepted network address can disable the sync service for good | crates/frt-broker/src/sharing.rs, crates/frt-broker/src/state.rs | `d87efab`: state test only_an_address_that_others_can_reach_is_saved |
| 883bbad:F-005 | Medium | TARGET_VERIFIED | Service crash during greeting blocks later greetings | crates/frt-broker/src/serve/sync.rs | `7ecf9f7`: sync test services_that_are_killed_lose_nothing. No test of its own: the service has to die at exactly one call |
| 883bbad:F-006 | Medium | TARGET_VERIFIED | A taken-over service or store can fill broker memory | crates/frt-broker/src/serve.rs, crates/frt-broker/src/serve/lists.rs, crates/frt-broker/src/serve/sync.rs, crates/frt-broker/src/spaces.rs | `859a797`: serve::lists tests, spaces test a_store_cannot_fill_the_memory_with_invented_spaces |
| 40873bb:F-001 | Medium | PENDING | A returning device lets any member replace its rows |  |  |
| ded3cbc:F-004 | Medium | PENDING | A restarting host permanently refuses valid joins |  |  |
| ded3cbc:F-005 | Medium | PENDING | The end of a join can erase the new leave record |  |  |
| ded3cbc:F-006 | Medium | PENDING | One unanswered request blocks further joins on that connection |  |  |
| ded3cbc:F-007 | Medium | PENDING | Opening an app on mains power does not wake resting partners |  |  |
| ded3cbc:F-008 | Medium | PENDING | Resting cuts large messages on slow links, repeatedly |  |  |
| ded3cbc:F-009 | Medium | PENDING | The broker never corrects outdated joining and leaving entries |  |  |
| c55e9b7:F-002 | Medium | PENDING | `install` waits up to a day without a desktop, and blocks shutdown |  |  |
| c55e9b7:F-003 | Medium | PENDING | The page can hide a way that appears while the user reads |  |  |
| c55e9b7:F-004 | Medium | PENDING | A layer moved from a popup to its pane disappears |  |  |
| c55e9b7:F-005 | Medium | PENDING | Install page hides that access is unlimited when no space exists |  |  |
| c55e9b7:F-006 | Medium | PENDING | Opening or closing a popup swallows the release of held keys |  |  |
| c55e9b7:F-007 | Medium | PENDING | Names chosen by a space's owner look like the user's own |  |  |
| c55e9b7:F-008 | Medium | PENDING | Half of the settings moved out of the phase |  |  |
| 0c38abc:F-001 | Medium | PENDING | A menu with many options makes the pane fail |  |  |
| 47f7c99:F-001 | Medium | PENDING | A press on one question can answer the next one |  |  |
| 47f7c99:F-002 | Medium | PENDING | Focus in a far row silences the whole pane |  |  |
| 47f7c99:F-003 | Medium | PENDING | One refused update silences a pane for good |  |  |
| 47f7c99:F-004 | Medium | PENDING | Limits for app trees bound neither time nor memory |  |  |
| 47f7c99:F-005 | Medium | PENDING | The bus of screen readers does reach other programs |  |  |
| 47f7c99:F-006 | Medium | PENDING | Both scripts that plant mistakes cannot build their copies anymore |  |  |
| 5f38a7e:F-001 | Medium | PENDING | A host's refusal is lost or cancels another valid invitation |  |  |
| 5f38a7e:F-002 | Medium | PENDING | Random runs cannot notice wrong refusals or mixed-up host turns |  |  |
| 5f38a7e:F-003 | Medium | PENDING | Joins stuck in `Asking` are never reported at the end |  |  |
| 5f38a7e:F-004 | Medium | PENDING | Rows left after leaving or removal are never noticed |  |  |
| 5f38a7e:F-005 | Medium | PENDING | Contents sent by the service itself are not checked for membership |  |  |
| 5f38a7e:F-006 | Medium | PENDING | "No store starts" is tested with a store that already runs |  |  |
| 5f38a7e:F-007 | Medium | PENDING | Join record never ends once the inviting host was removed |  |  |
| 5f38a7e:F-008 | Medium | PENDING | Random runs count internal store errors as ordinary refusals |  |  |
| 5f38a7e:F-009 | Medium | PENDING | Memory store believes removal notices that the real store ignores |  |  |
| 5f38a7e:F-010 | Medium | PENDING | Hostile sync service can still keep the broker loop busy |  |  |
| aecf225:F-001 | Medium | PENDING | Announcing every 5 minutes makes resting partners reconnect each time |  |  |
| c25910c:F-001 | Medium | PENDING | If writing a copy takes a minute, two devices take it from each other until nobody can join |  |  |
| e0bf7de:F-001 | Medium | ALREADY_RESOLVED | A connection with a second path is kept and can stay silent |  | The audit says so under "At HEAD", not checked again |
| 12063b3:F-001 | Medium | PENDING | No automatic test notices if the new rule is missing |  |  |
| 3a85af3:F-001 | Medium | PENDING | The check against rows of other spaces is no longer tested |  |  |
| 0322483:F-001 | Medium | PENDING | Honest copies differ from the signed state, because receipts arrive at different times |  |  |
| 0322483:F-002 | Medium | PENDING | The rows of a wrong copy are visible before it is refused |  |  |
| 5ac76a0:F-001 | Medium | TARGET_VERIFIED | "A removed device never deletes its copy" is called fixed, but only half of it is | crates/frt-store/src/sync.rs, crates/frt-store/tests/joining.rs, crates/frt-store/tests/two_stores.rs, specs/frt_sync.md | `0bd4541`, the same fix as 64e2a74:F-011: the store deletes its copy when it takes the notice. frt-store joining a_device_that_was_removed_deletes_its_copy and deleting_goes_on_after_the_store_was_closed, two_stores a_removed_device_learns_nothing_more |
| 321f4fd:F-002 | Medium | PENDING | Repeating a real envelope uses up the share of its author |  |  |
| 321f4fd:F-003 | Medium | PENDING | A removal destroys the carried changes that come in the same message |  |  |
| 321f4fd:F-004 | Medium | PENDING | Many small changes take seconds, although their author would need one message |  |  |
| 321f4fd:F-005 | Medium | PENDING | Others get unconfirmed changes although the home is connected |  |  |
| 321f4fd:F-006 | Medium | PENDING | One person with five devices takes all the room of a carrier |  |  |
| 321f4fd:F-007 | Medium | PENDING | Each message looks at all carried envelopes, and their number has no limit |  |  |
| 9de6646:F-001 | Medium | ALREADY_RESOLVED | Two honest devices ask each other for the same name without end |  | `46ec78b`: the same question waits for a second, so it is no longer without end. What is left: 46ec78b:F-001 (Low) |
| 9de6646:F-002 | Medium | PENDING | Two people can look exactly the same, and no prompt says so |  |  |
| 9de6646:F-003 | Medium | PENDING | Two names with the same number: members see different ones forever |  |  |
| 9de6646:F-004 | Medium | PENDING | The random runs cannot notice most mistakes with names |  |  |
| 9de6646:F-005 | Medium | PENDING | Names of others can pass as words of FRT |  |  |
| 9de6646:F-006 | Medium | PENDING | Somebody can still make a space that looks like one of the user |  |  |
| 9de6646:F-007 | Medium | PENDING | The way of data no longer says which data it is |  |  |
| 9de6646:F-008 | Medium | PENDING | The map of data flows is much slower with names |  |  |
| 82c692c:F-004 | Medium | PENDING | One store that does not open ends the hand over of all later spaces |  |  |
| 82c692c:F-005 | Medium | PENDING | With more than a few spaces, pauses of 30 to 70 seconds come back |  |  |
| 82c692c:F-006 | Medium | PENDING | A store that starts during pairing keeps the certificate of the old person |  |  |
| 82c692c:F-007 | Medium | PENDING | The last contact is lost when a store restarts, and the page says "not seen yet" |  |  |
| 82c692c:F-008 | Medium | PENDING | After one press, no page says anymore that a space has stopped |  |  |
| 82c692c:F-009 | Medium | PENDING | A join that waits cannot be given up, and it blocks newer invitations |  |  |
| 82c692c:F-010 | Medium | PENDING | The preview shows the inviter only as eight hexadecimal digits |  |  |
| 82c692c:F-011 | Medium | PENDING | A member without a name can be confirmed under their key, which hides the real name |  |  |
| 82c692c:F-012 | Medium | PENDING | Leaving a page before the answer comes leaves a look open or cuts pairing off |  |  |
| 82c692c:F-013 | Medium | PENDING | A double click counts as both presses for things that cannot be undone |  |  |
| fea2391:F-002 | Medium | PENDING | The setting `contact` has no effect |  |  |
| fea2391:F-003 | Medium | PENDING | With an IPv6 address as `name`, nobody can connect |  |  |
| fea2391:F-004 | Medium | PENDING | A code can still contain 0.0.0.0 or an old address |  |  |
| fea2391:F-005 | Medium | PENDING | The page for users leaves out things that the server keeps |  |  |
| fea2391:F-006 | Medium | PENDING | If the disk is full, neither the log nor the numbers say so |  |  |
| fea2391:F-007 | Medium | PENDING | Several promises could break without a failing test |  |  |
| f79b112:F-001 | Medium | PENDING | 128 foreign connections lock out the whole team behind the same router |  |  |
| 7489f99:F-001 | Medium | ALREADY_RESOLVED | When the traffic is used up, the flood of calls comes back |  | `e251a81`: the news wait for traffic and keep their contents. What is left: e251a81:F-001 to F-004 |
| 7489f99:F-002 | Medium | ALREADY_RESOLVED | Nothing says that the counter of the positions survives |  | `98fda43`: the counter begins at the highest position of the pieces and confirmations that are left (`from_records` in crates/frt-box/src/shelf.rs). plans/server_o1_results.md:165 says so |
| 98fda43:F-002 | Medium | PENDING | `List` hides a second content, but its position confirms it |  |  |
| 98fda43:F-003 | Medium | ALREADY_RESOLVED | Under load, news without contents bring the flood of calls back |  | `e251a81`: the news wait for traffic and keep their contents. What is left: e251a81:F-001 to F-004 |
| 98fda43:F-004 | Medium | ALREADY_RESOLVED | One `Done` can delete very many pieces at once and stop the server |  | `b9ff542`: the server deletes in portions. What is left: b9ff542:F-002 |
| 98fda43:F-005 | Medium | PENDING | The check for the second account accepts three times the waiting time |  |  |
| b9ff542:F-001 | Medium | PENDING | If the disk refuses writes, the server disconnects everybody in an endless loop |  |  |
| b9ff542:F-002 | Medium | PENDING | Adding a device still deletes everything in one step and stops the server |  |  |
| e251a81:F-001 | Medium | PENDING | Devices that fetch a lot stop the news of their whole account |  |  |
| e251a81:F-002 | Medium | PENDING | A busy space still holds up other spaces of the same account |  |  |
| 233bd30:F-001 | Medium | PENDING | The way out after a theft does not work for the person with the home |  |  |
| bf6e01b:F-001 | Medium | PENDING | One value far in the future stops honest new values from counting |  |  |
| 1c766b2:F-001 | Medium | PENDING | A migration with the rights of the app gives different rows on each device |  |  |
| 727e35a:F-001 | Medium | PENDING | The home never learns that the histories differ if a new epoch began there |  |  |
| 727e35a:F-002 | Medium | PENDING | For up to 7 days, every change fails as busy, and nobody says why |  |  |
| 39964a1:F-001 | Medium | TARGET_VERIFIED | After a revocation, waiting replies still go to the app | crates/frt-broker/src/store_host.rs, crates/frt-ipc/src/loop.rs | `cdab3a3`: frt-ipc loop test replies_right_before_a_close_reach_a_slow_app (with cut_channel, fails with close_channel), store_host and b3 of frt-broker |
| bf54922:F-001 | Medium | PENDING | An honest app that sends fast is closed instead of getting `Busy` |  |  |
| d9abd77:F-001 | Medium | PENDING | A question whose answer is not sent still makes the home read 8 MB for free |  |  |
| 4598f37:F-001 | Medium | PENDING | One member still gets 64 times the limits against flooding |  |  |
| 0c70dce:F-001 | Medium | PENDING | No run adds a second device to a member, or crashes during a decision |  |  |
| cef2673:F-001 | Medium | PENDING | The app cannot restore a text that the user has passed through |  |  |
| cef2673:F-002 | Medium | PENDING | An edit that the app refuses stays in the field of a row |  |  |
| 479229b:F-002 | Medium | PENDING | Scrolling by less than a row draws the whole base layer |  |  |
| 479229b:F-003 | Medium | PENDING | A thin line between two lists is never visible |  |  |
| 4a9e226:F-002 | Medium | PENDING | Two processes of one app reset the count by taking turns |  |  |
| 4a9e226:F-003 | Medium | PENDING | After much honest use, larger rows can never be read again |  |  |
| 4a9e226:F-004 | Medium | PENDING | The fifth window of an app is told that it has no right |  |  |
| 233e96c:F-001 | Medium | PENDING | The settings show access as revoked although it was not saved |  |  |
| dfeb65f:F-001 | Medium | ALREADY_RESOLVED | Two High findings are called done, but the problem is still there |  | Both rows are `PENDING` since the update of 2027-01-02 |
| dfeb65f:F-002 | Medium | ALREADY_RESOLVED | 16 corrected findings still have an open part that the list does not name |  | The 16 rows name what is left since the update of 2027-01-02 |
| 3719d76:F-015 | Low | VERIFIED | Two promises contradict each other | specs/frt_sync.md, specs/frt_server.md | Both contradictions are decided. `bf6e01b`, all links checked. **Left:** bf6e01b:F-001 |
| 2254ec2:F-007 | Low | VERIFIED | Adding to a counter also expects its old value | specs/frt_store.md | Additions do not become expect. `ac2d500`, all links checked |
| 3c79a81:F-006 | Low | ALREADY_RESOLVED | The random runs never plan an error of the database |  | See "At HEAD" in the audit |
| 3c79a81:F-007 | Low | ALREADY_RESOLVED | The smallest page size of fdb is 8 KiB and not 16 KiB |  | See "At HEAD" in the audit |
| 316bbda:F-004 | Low | ALREADY_RESOLVED | The missing check for databases with small pages is not listed as open |  | The audit says so under "At HEAD", not checked again |
| 316bbda:F-005 | Low | ALREADY_RESOLVED | The type of the column `space` is not checked |  | The audit says so under "At HEAD", not checked again |
| 09390a5:F-002 | Low | PENDING | The design says that nothing is implemented, although two phases are |  |  |
| f152da7:F-002 | Low | PENDING | A foreign unique index in its last building step is reported as our mistake |  |  |
| f152da7:F-003 | Low | PENDING | No random run ever takes only a part of the entries it gets |  |  |
| b5540b7:F-006 | Low | ALREADY_RESOLVED | A device with reused numbers sends later changes before it notices the contradiction |  | See "At HEAD" in the audit |
| b535dbe:F-003 | Low | PENDING | The counter for crashes before sending also counts calls that saved nothing |  |  |
| 3f13753:F-001 | Low | VERIFIED | The check of the home uses the same rule as the library | crates/frt-sim/src/world.rs | The check reads the logs that the devices really have. `727e35a`: the 53 tests of frt-sim |
| 734e0f5:F-003 | Low | VERIFIED | The specification was not corrected in three places | specs/frt_sync.md | `727e35a`: Have in section 5.1 shows the hash of the rows |
| a9aac48:F-006 | Low | ALREADY_RESOLVED | Three repeats do not fit an exit check without errors |  | The audit says so under "At HEAD", not checked again |
| a9aac48:F-007 | Low | PENDING | A preview can wait forever |  |  |
| 4394efc:F-006 | Low | ALREADY_RESOLVED | In an unoptimized build, a short condition with many operators ends the process |  | The audit says so under "At HEAD", not checked again |
| 4394efc:F-007 | Low | PENDING | A refused repetition records the old grant while fdb keeps the new rights |  |  |
| 4394efc:F-008 | Low | ALREADY_RESOLVED | `check` answers `NotFound` instead of `Revoked` after the app lost a table |  | The code is gone since `6cc6b18`, checked at `dfeb65f` |
| 4394efc:F-009 | Low | ALREADY_RESOLVED | The log can contain an earlier error instead of the current one |  | The audit says so under "At HEAD", not checked again |
| 09dc1a4:F-005 | Low | ALREADY_RESOLVED | The log can name an older error of the session |  | The audit says so under "At HEAD", not checked again |
| 09dc1a4:F-006 | Low | PENDING | After a failed removal, old handles can work with the rights of a new app |  |  |
| 6cc6b18:F-008 | Low | PENDING | The first size check leaves out names and empty texts |  |  |
| 6cc6b18:F-009 | Low | PENDING | The estimate of the needed room leaves out the rows in the outbox |  |  |
| e24cad6:F-006 | Low | ALREADY_RESOLVED | A preview does not use the turn of its app |  | The audit says so under "At HEAD", not checked again |
| e24cad6:F-007 | Low | PENDING | Large earlier steps exceed the memory that is meant for the query |  |  |
| e24cad6:F-008 | Low | ALREADY_RESOLVED | A full database gives an internal error if a statement follows a step |  | The audit says so under "At HEAD", not checked again |
| e24cad6:F-009 | Low | PENDING | The list of differences to fdb leaves out a known one |  |  |
| 897ce92:F-002 | Low | PENDING | After a smaller grant, the same package can no longer open the app |  |  |
| 897ce92:F-003 | Low | PENDING | Previews and refused batches postpone the cleaning although they write nothing |  |  |
| 897ce92:F-004 | Low | PENDING | Housekeeping drops a unique index of the schema that has a reserved name |  |  |
| 897ce92:F-005 | Low | PENDING | Opening an app fails on a full database, and nobody cleans it up |  |  |
| 897ce92:F-006 | Low | ALREADY_RESOLVED | An idle store makes checkpoints every 10 s while the change log is damaged |  | The audit says so under "At HEAD", not checked again |
| 897ce92:F-007 | Low | ALREADY_RESOLVED | Old stores clean all tables after every opening, even if nothing is left |  | The audit says so under "At HEAD", not checked again |
| 897ce92:F-008 | Low | PENDING | The random runs never crash during housekeeping and never remove an app |  |  |
| a47e5a6:F-003 | Low | PENDING | After a reduced grant, deleting rows no longer frees the bytes they used |  |  |
| 142762f:F-002 | Low | PENDING | Two speeds for moving a table are compared over different rows |  |  |
| 142762f:F-003 | Low | PENDING | A public method hands out the database without any protection |  |  |
| 6e31c9d:F-003 | Low | PENDING | SQL steps ignore the new setting for the bytes of a batch |  |  |
| 17f4d46:F-003 | Low | PENDING | The measurement of unknown hostile apps uses known ones |  |  |
| 63bdd97:F-009 | Low | ALREADY_RESOLVED | No rule says who may add a device, or forbids a removed one |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-010 | Low | ALREADY_RESOLVED | The total for the scroll bar of a large table would not compile |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-011 | Low | PENDING | Three phases need parts of phases that they do not name |  |  |
| 63bdd97:F-012 | Low | ALREADY_RESOLVED | The root of the sandbox can be written, although the plan calls it read-only |  | The audit says so under "At HEAD", not checked again |
| 63bdd97:F-013 | Low | PENDING | Three checks of plan B1 cannot succeed as they are written |  |  |
| 63bdd97:F-014 | Low | ALREADY_RESOLVED | The decoder would refuse every ordinary call, because its credit is zero |  | The audit says so under "At HEAD", not checked again |
| 6576516:F-001 | Low | PENDING | The specification says about a minute, but the new runs took up to two |  |  |
| f9bf045:F-003 | Low | PENDING | The size of shared memory is read before its seals are checked |  |  |
| f9bf045:F-004 | Low | PENDING | A read-only region is accepted as a writable staging area |  |  |
| f9bf045:F-005 | Low | PENDING | `send_raw` ignores that a socket must not send handles |  |  |
| f9bf045:F-006 | Low | PENDING | The test of the app to app pair passes without its two settings |  |  |
| f9bf045:F-007 | Low | PENDING | `blake3` and the feature `arrow` are missing without a note |  |  |
| 73f6279:F-015 | Low | PENDING | A typed stream hides how many bytes an item used |  |  |
| 73f6279:F-016 | Low | PENDING | Names that the checker accepts give invalid Rust code |  |  |
| 73f6279:F-017 | Low | PENDING | The hash ignores the name of a result, and its test misses more |  |  |
| 73f6279:F-018 | Low | PENDING | One message can reserve far more memory than its own size |  |  |
| 73f6279:F-019 | Low | PENDING | A default on a field of the first version is accepted and has no effect |  |  |
| 73f6279:F-020 | Low | PENDING | A type shared by two interfaces can silently become incompatible with released versions |  |  |
| 73f6279:F-021 | Low | PENDING | The generator is three times as long as planned, partly through repetition |  |  |
| a511f2e:F-013 | Low | PENDING | A call with a handle closes the channel of the app |  |  |
| a511f2e:F-014 | Low | PENDING | A failed handshake looks like an old interface version |  |  |
| 7a92874:F-007 | Low | PENDING | A huge number of rows ends in a panic instead of an error |  |  |
| 7a92874:F-008 | Low | PENDING | Safe functions let the app borrow memory that the store still writes |  |  |
| 7a92874:F-009 | Low | PENDING | An abandoned batch leaves its bytes in the region |  |  |
| 106b6e4:F-003 | Low | PENDING | An app can make a failed seal look like a fault of the service |  |  |
| a36bbf8:F-005 | Low | PENDING | The limits of the leak tests are wide enough to hide small leaks |  |  |
| a36bbf8:F-006 | Low | PENDING | Nobody can repeat the check with the 16 planted mistakes |  |  |
| c3fcc81:F-006 | Low | PENDING | A call after `close()` still reaches the service |  |  |
| c3fcc81:F-007 | Low | PENDING | A channel that could not be registered keeps its socket open |  |  |
| c3fcc81:F-008 | Low | PENDING | The results name commits that do not exist and wrong line counts |  |  |
| 577f13b:F-004 | Low | ALREADY_RESOLVED | The new version of fdb is used before its required checks have run |  | The audit says so under "At HEAD", not checked again |
| 216bbf7:F-002 | Low | PENDING | A comment promises long jumps that the assembler does not build |  |  |
| 216bbf7:F-003 | Low | ALREADY_RESOLVED | The list for the store contains guesses and lacks calls that it needs |  | The audit says so under "At HEAD", not checked again |
| a3d1c2d:F-003 | Low | PENDING | Apps may execute every program below `/usr/lib`, not only themselves |  |  |
| d891b06:F-004 | Low | PENDING | The startup checks do not notice that the kernel applies no limits |  |  |
| d891b06:F-005 | Low | PENDING | The test of the memory limit accepts every failure as a kill |  |  |
| d891b06:F-006 | Low | ALREADY_RESOLVED | Processes left in the scope survive the drop of a reaped `ScopedChild` |  | The audit says so under "At HEAD", not checked again |
| d891b06:F-007 | Low | ALREADY_RESOLVED | The quick escape check accepts any program that ends with success |  | The audit says so under "At HEAD", not checked again |
| d891b06:F-008 | Low | PENDING | The reason of a failed start of the sandbox is lost |  |  |
| b22a105:F-006 | Low | PENDING | The kernel refuses the forbidden `clone` flags, not the filter |  |  |
| b22a105:F-007 | Low | ALREADY_RESOLVED | The mounts test adds the flag that it should check |  | The audit says so under "At HEAD", not checked again |
| b22a105:F-008 | Low | PENDING | The suite can test an old launcher |  |  |
| fa3fb66:F-003 | Low | PENDING | The self-test counts rows but never looks at their content |  |  |
| fa3fb66:F-004 | Low | PENDING | After 15 quiet seconds the test no longer counts refused calls |  |  |
| fa3fb66:F-005 | Low | PENDING | The store can execute memory that it wrote, and nothing says so |  |  |
| fb0ad1e:F-013 | Low | PENDING | The shutdown ignores that a scope has not stopped |  |  |
| fb0ad1e:F-014 | Low | PENDING | A store that floods counts as stopped but keeps running |  |  |
| fb0ad1e:F-015 | Low | PENDING | Several tests check less than their names and comments say |  |  |
| fb0ad1e:F-016 | Low | PENDING | Refused calls wait until the last app has started |  |  |
| fb0ad1e:F-017 | Low | ALREADY_RESOLVED | Large or duplicate app ids are not refused |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-018 | Low | ALREADY_RESOLVED | A temporary problem looks like a missing right |  | The audit says so under "At HEAD", not checked again |
| fb0ad1e:F-019 | Low | ALREADY_RESOLVED | The flood guard sends `SIGKILL` to a stored process number |  | The code is gone since `52dd43e`, checked at `dfeb65f` |
| 68bcc03:F-004 | Low | PENDING | The launch time includes the end of the app and its scope |  |  |
| 68bcc03:F-005 | Low | PENDING | The results call a failed second start a slow one |  |  |
| 68bcc03:F-006 | Low | PENDING | The results and a spec claim more than the tests show |  |  |
| d6f1f30:F-002 | Low | PENDING | The check for canonical public keys can never fail |  |  |
| d6f1f30:F-003 | Low | ALREADY_RESOLVED | No test notices if `verify_strict` is replaced by `verify` |  | The audit says so under "At HEAD", not checked again |
| d6f1f30:F-004 | Low | PENDING | The stored hash of an invitation is as good as its secret |  |  |
| d6f1f30:F-005 | Low | PENDING | `hpke_seal` panics if the system has no random numbers |  |  |
| d6f1f30:F-006 | Low | PENDING | An opened epoch key stays in memory without being erased |  |  |
| d6b1819:F-005 | Low | PENDING | Opening a package leaves copies of the epoch key in memory |  |  |
| a3cd554:F-007 | Low | PENDING | Every local change reads all members and devices of the space |  |  |
| a3cd554:F-008 | Low | ALREADY_RESOLVED | A stored signature can belong to an older state of the log |  | The audit says so under "At HEAD", not checked again |
| a3cd554:F-009 | Low | PENDING | A space can be created with the certificate of another device |  |  |
| a3cd554:F-010 | Low | PENDING | Different member lists are not noticed by the comparison of rows |  |  |
| 9f6b7db:F-017 | Low | PENDING | A difference in the rows is not reported between members |  |  |
| 9f6b7db:F-018 | Low | PENDING | Each signature of an envelope is checked twice |  |  |
| 64e2a74:F-017 | Low | PENDING | A device that has lost its database repeats its numbers |  |  |
| 64e2a74:F-018 | Low | PENDING | A changed frame counts as a bug and not as a fault of the device |  |  |
| 926696b:F-006 | Low | PENDING | The printed test for a failed run does not compile for two events |  |  |
| 926696b:F-007 | Low | PENDING | A key that is only late is reported as a mistake in the code |  |  |
| 926696b:F-008 | Low | PENDING | Some hostile tests accept any error |  |  |
| 431d5b9:F-005 | Low | PENDING | Failed writes are not counted when pauses are measured |  |  |
| 431d5b9:F-006 | Low | PENDING | A result with 6 % room is called a comfortable margin |  |  |
| 904f422:F-005 | Low | PENDING | `random()` hides wrong types in the same statement |  |  |
| 904f422:F-006 | Low | PENDING | A total with a qualified name is not recognised |  |  |
| 904f422:F-007 | Low | PENDING | The test for refusals accepts any error of the parser |  |  |
| a6fd515:F-002 | Low | ALREADY_RESOLVED | A parameter with a sign in `ORDER BY` can become a column position |  | The audit says so under "At HEAD", not checked again |
| 5d55d22:F-001 | Low | PENDING | The rule for keys refuses the right key of a `SELECT DISTINCT` |  |  |
| 5d55d22:F-002 | Low | PENDING | A wrong key in a large snapshot would cause endless new snapshots |  |  |
| 5c73eee:F-004 | Low | PENDING | `is_large` counts inserted and removed rows only once |  |  |
| 5c73eee:F-005 | Low | PENDING | At each end of a list, about 38 requests bring no new rows |  |  |
| 5c73eee:F-006 | Low | ALREADY_RESOLVED | A row with weight 0 can take the place of an equal row |  | The audit says so under "At HEAD", not checked again |
| 5c73eee:F-007 | Low | PENDING | The smallest possible weight causes a panic instead of an error |  |  |
| d502054:F-004 | Low | PENDING | `query!` removes `OFFSET` and `FETCH` before the check |  |  |
| d502054:F-005 | Low | PENDING | A right key is refused if an expression is written in two ways |  |  |
| d502054:F-006 | Low | PENDING | The mark points to the first column with the same name |  |  |
| d502054:F-007 | Low | PENDING | A column named `default` stops the whole schema from compiling |  |  |
| d502054:F-008 | Low | PENDING | A table or column named `gen` stops the whole schema from compiling |  |  |
| d502054:F-009 | Low | PENDING | A `WITH` name is taken for another query of the app |  |  |
| d502054:F-010 | Low | PENDING | A standalone view over a `query!` compiles without a check of its key |  |  |
| d502054:F-011 | Low | PENDING | `QueryInfo::table()` changes letters that the macro leaves alone |  |  |
| d502054:F-012 | Low | PENDING | `from_array` returns an invented value for `NULL` instead of failing |  |  |
| ab0fac0:F-007 | Low | PENDING | A hidden `When` still takes the gap of its container |  |  |
| ab0fac0:F-008 | Low | ALREADY_RESOLVED | Keys from the query macro cannot be used for bindings |  | The audit says so under "At HEAD", not checked again |
| 75db1bc:F-010 | Low | PENDING | After clamping at the end, added rows move the view back |  |  |
| b1a8e58:F-011 | Low | ALREADY_RESOLVED | Click on an empty place hits a row that came later |  | The audit says so under "At HEAD", not checked again |
| b1a8e58:F-012 | Low | ALREADY_RESOLVED | Cancelled press keeps the shift for later moves |  | The audit says so under "At HEAD", not checked again |
| cb4209b:F-008 | Low | PENDING | Pane that is filled by a list paints in every frame |  |  |
| cb4209b:F-009 | Low | PENDING | Transparent pane shows old rows behind the list |  |  |
| d570f82:F-004 | Low | ALREADY_RESOLVED | Two thirds of the list buffer hold old pixels after a resize |  | The code is gone since `3f85235`: pages draw the lists and remember each row. Checked at `dfeb65f` |
| d570f82:F-005 | Low | PENDING | An open popup makes the shared drawing context start again twice per frame |  |  |
| d570f82:F-006 | Low | PENDING | The checks of the burst can never fail |  |  |
| d570f82:F-007 | Low | PENDING | Three statements in the results do not match the benchmark |  |  |
| b971f57:F-003 | Low | ALREADY_RESOLVED | The store goes on saving while the change log is damaged |  | The audit says so under "At HEAD", not checked again |
| b971f57:F-004 | Low | ALREADY_RESOLVED | Without the second batch, finished queries can stay open until their time ends |  | The audit says so under "At HEAD", not checked again |
| 5f7bdd7:F-003 | Low | PENDING | After a panic on the second thread, `ready` is never called |  |  |
| 5f7bdd7:F-004 | Low | PENDING | One invalid staged value removes all staged changes of a list |  |  |
| 5f7bdd7:F-005 | Low | PENDING | A memory limit that is not allowed is accepted until the rows arrive |  |  |
| 5f7bdd7:F-006 | Low | PENDING | `local_view!` refuses a `WITH` name that equals a table |  |  |
| 5f7bdd7:F-007 | Low | PENDING | The random runs accept every refused change of parameters |  |  |
| 5f7bdd7:F-008 | Low | PENDING | No caller and no test can ever see a cancelled computation |  |  |
| f40f15c:F-003 | Low | PENDING | A command that `#[cfg]` switches off does not compile |  |  |
| f40f15c:F-004 | Low | PENDING | `$id.type` in a statement does not compile |  |  |
| f40f15c:F-005 | Low | PENDING | A statement before a deletion makes the command need the right to update |  |  |
| 47fd902:F-002 | Low | PENDING | The specification keeps old numbers that the new measurements contradict |  |  |
| 47fd902:F-003 | Low | PENDING | Program size and compile time cannot be measured again |  |  |
| 47fd902:F-004 | Low | PENDING | Times for a staged edit mostly measure an edit that changes nothing |  |  |
| 41d12c0:F-002 | Low | PENDING | No test reads the original error of a real user session |  |  |
| e26e8d1:F-001 | Low | PENDING | The table of losses leaves out a failed sync while opening |  |  |
| e26e8d1:F-002 | Low | ALREADY_RESOLVED | The document expects no change in the store, but an idle store would not notice the failure |  | The audit says so under "At HEAD", not checked again |
| d9603ef:F-006 | Low | ALREADY_RESOLVED | An `AppCloses` grant ends while another process of the app still runs |  | The audit says so under "At HEAD", not checked again |
| d9603ef:F-007 | Low | ALREADY_RESOLVED | The plan demands a compatible second version that `AGENTS.md` forbids |  | The audit says so under "At HEAD", not checked again |
| 785d238:F-001 | Low | PENDING | The step for a dropped index never runs the outdated statement |  |  |
| 785d238:F-002 | Low | PENDING | The spec names a disadvantage that the kept reader does not have |  |  |
| 28f0cfe:F-001 | Low | PENDING | The check for canonical publisher keys compares the input with itself |  |  |
| 28f0cfe:F-002 | Low | PENDING | A failed pack destroys the previous good package file |  |  |
| 28f0cfe:F-003 | Low | PENDING | The test for strict signatures also passes with the ordinary check |  |  |
| 2ec3f3b:F-003 | Low | PENDING | Some errors always name line 1, although the mistake is elsewhere |  |  |
| 2ec3f3b:F-004 | Low | PENDING | App names that nobody can see are accepted |  |  |
| 2ec3f3b:F-005 | Low | PENDING | About half of the 100,000 random cases end before the code that they should test |  |  |
| d2ec508:F-002 | Low | PENDING | Staging folder leaks when opening it fails after creation |  |  |
| d2ec508:F-003 | Low | PENDING | Disk-full test fails the reader, never the staging write |  |  |
| a10b5fc:F-006 | Low | PENDING | A named pipe at `broker/state` hangs the start instead of being refused |  |  |
| a10b5fc:F-007 | Low | ALREADY_RESOLVED | A revocation before the handshake is never reported to the app |  | The audit says so under "At HEAD", not checked again |
| 620d5c8:F-001 | Low | ALREADY_RESOLVED | Reopen signal is lost when the second checkpoint's own sync fails |  | The audit says so under "At HEAD", not checked again |
| e2d56e2:F-004 | Low | PENDING | Retrying an interrupted `Remove` reports failure although it succeeded |  |  |
| e2d56e2:F-005 | Low | PENDING | `Install` can answer `Refused` although the app is installed |  |  |
| e2d56e2:F-006 | Low | ALREADY_RESOLVED | `Submit` never answers `Denied`, only text inside `Rejected` |  | The code is gone: `Submit` of the store has no `Denied`. Checked at `dfeb65f` |
| e2d56e2:F-007 | Low | PENDING | The 100,000 random files only show that nothing panics |  |  |
| e2d56e2:F-008 | Low | PENDING | No test of the host for a command that fails |  |  |
| 9549a7e:F-011 | Low | ALREADY_RESOLVED | Reading the output of a running app can block the worker for ever |  | The audit says so under "At HEAD", not checked again |
| 9549a7e:F-012 | Low | ALREADY_RESOLVED | If one of several processes of an app ends, the others lose an `AppCloses` grant |  | The audit says so under "At HEAD", not checked again |
| 09dfa6d:F-006 | Low | PENDING | The check for canonical keys can never fail, and the test does not notice |  |  |
| 09dfa6d:F-007 | Low | PENDING | The race with a real store relies on 500 ms and does not notice if it did not happen |  |  |
| 09dfa6d:F-008 | Low | PENDING | A grant of 3 s can end before the test needs it |  |  |
| 09dfa6d:F-009 | Low | PENDING | Some changes of folders have no step |  |  |
| 09dfa6d:F-010 | Low | PENDING | If the child fails early, the test hangs instead of reporting it |  |  |
| 09dfa6d:F-011 | Low | PENDING | The expected result comes from the broker that is being tested |  |  |
| 69d719b:F-003 | Low | PENDING | A new database that opens in more than 5 s can never be installed |  |  |
| 69d719b:F-004 | Low | ALREADY_RESOLVED | Dropping the broker cannot stop a running offer |  | The audit says so under "At HEAD", not checked again |
| 69d719b:F-005 | Low | ALREADY_RESOLVED | Starting a store cannot work with the threads as described |  | The audit says so under "At HEAD", not checked again |
| 69d719b:F-006 | Low | ALREADY_RESOLVED | The loop writes to cgroup files, which can block it longer than 5 ms |  | The audit says so under "At HEAD", not checked again |
| 52dd43e:F-002 | Low | ALREADY_RESOLVED | An app whose channel failed inside the broker is never killed |  | The audit says so under "At HEAD", not checked again |
| 52dd43e:F-003 | Low | PENDING | The exit check is asserted only in part |  |  |
| 52dd43e:F-004 | Low | PENDING | Ended launches stay in memory until the broker stops |  |  |
| e9370d1:F-001 | Low | PENDING | The checker's limit of 60 s applies twice |  |  |
| e9370d1:F-002 | Low | ALREADY_RESOLVED | The spec no longer mentions slow revoking on a stalled disk |  | The audit says so under "At HEAD", not checked again |
| 3b541c8:F-001 | Low | PENDING | Moved requests start a store for revoked or ended apps |  |  |
| c896782:F-001 | Low | ALREADY_RESOLVED | 300 rows can be saved before all twenty stores are dead |  | The audit says so under "At HEAD", not checked again |
| 11839b5:F-002 | Low | PENDING | Doc comment of validate_state now describes a constant |  |  |
| 88caf52:F-001 | Low | PENDING | Status of every ended launch is kept forever |  |  |
| 6929466:F-001 | Low | PENDING | The new fdb refuses all older databases, and no document says so |  |  |
| a152c14:F-004 | Low | PENDING | Join rules contradict each other on restart and requests |  |  |
| a152c14:F-005 | Low | PENDING | Two checks of phase F cannot run as written |  |  |
| 0c613bc:F-001 | Low | ALREADY_RESOLVED | Newly missed 8 ms gate was not put to the user |  | The audit says so under "At HEAD", not checked again |
| 0c613bc:F-002 | Low | PENDING | Deadline test lost its only limit on wakeups |  |  |
| 0c613bc:F-003 | Low | PENDING | Comments still describe fdb defects that are fixed |  |  |
| 05b3a67:F-002 | Low | ALREADY_RESOLVED | S1 cleanup is listed as open although already done |  | The audit says so under "At HEAD", not checked again |
| 05b3a67:F-003 | Low | ALREADY_RESOLVED | Y4 is missing from the store's serialization rule |  | The audit says so under "At HEAD", not checked again |
| 275c362:F-006 | Low | PENDING | Fact test about complete changes does not notice lost changes |  |  |
| 275c362:F-007 | Low | PENDING | A hanging random run never reports its seed |  |  |
| 64a2ab9:F-002 | Low | PENDING | The text counts three automatic improvements and names four |  |  |
| 6bda8c4:F-001 | Low | PENDING | A live query can change another query's logged original error |  |  |
| 76def4c:F-001 | Low | PENDING | Shared memory pressure can end a live query as "too large" |  |  |
| 76def4c:F-002 | Low | ALREADY_RESOLVED | The specification still describes the removed empty views |  | The audit says so under "At HEAD", not checked again |
| 8098b67:F-001 | Low | PENDING | Doc comment of the rights measurement sits on the wrong function |  |  |
| 3b93873:F-001 | Low | PENDING | The specification names 0.8 s, the linked results 0.67 s |  |  |
| 345476d:F-001 | Low | PENDING | The specification still says 0.4 ms instead of 0.6 ms |  |  |
| 98aa6da:F-001 | Low | ALREADY_RESOLVED | Leaving is promised to other plans without a design |  | The audit says so under "At HEAD", not checked again |
| 0aede16:F-017 | Low | PENDING | Three devices of one member can block a number |  |  |
| 0aede16:F-018 | Low | PENDING | A rule of the random runs cannot hold |  |  |
| 0aede16:F-019 | Low | PENDING | Apps cannot pass part handles to their GPU process |  |  |
| 0aede16:F-020 | Low | PENDING | Nobody sets the 4 GB limit for written files |  |  |
| 0aede16:F-021 | Low | PENDING | Small contradictions in headers, limits and the order |  |  |
| 3a6be5a:F-005 | Low | PENDING | Reload meeting a given-up view skips the second attempt |  |  |
| 3a6be5a:F-006 | Low | PENDING | Two limits claimed as tested are never reached |  |  |
| 661c07b:F-001 | Low | PENDING | Index warning ignores conditions that compare with constants |  |  |
| 5a9e716:F-004 | Low | PENDING | An error while closing hides why a random run failed |  |  |
| 5a9e716:F-005 | Low | PENDING | Giving up a Take is never really tested |  |  |
| 5a9e716:F-006 | Low | PENDING | Releasing rows can make the shared channel thread wait |  |  |
| bd356ad:F-001 | Low | PENDING | Live runs never check that the new events happen |  |  |
| bd356ad:F-002 | Low | PENDING | Hostile test never checks that its 100 joins exist |  |  |
| e358e29:F-003 | Low | PENDING | One failing store keeps the others on the old time |  |  |
| e358e29:F-004 | Low | PENDING | Changing the unread time ends running one-off queries |  |  |
| e358e29:F-005 | Low | PENDING | Spec says a resting app's new query is not read |  |  |
| baefa46:F-003 | Low | PENDING | Unknown keys and open lists do not say what is right |  |  |
| baefa46:F-004 | Low | PENDING | The new app is tested only with a copied lock file |  |  |
| baefa46:F-005 | Low | PENDING | The build test never checks that the build succeeds |  |  |
| baefa46:F-006 | Low | PENDING | Some accepted names give an app that cannot compile |  |  |
| baefa46:F-007 | Low | ALREADY_RESOLVED | Results claim phases B and C, and one dependency is unused |  | The audit says so under "At HEAD", not checked again |
| 1b85cdf:F-005 | Low | PENDING | The profile that ships is never tested |  |  |
| 1538ad0:F-005 | Low | PENDING | "No test" hint is wrong for `#[frt::test(runs = 1000)]` |  |  |
| 1538ad0:F-006 | Low | PENDING | No test expects a hint or an installer-check error |  |  |
| 67ab1ae:F-003 | Low | PENDING | Dropped live queries stay open in the store |  |  |
| 67ab1ae:F-004 | Low | PENDING | The old broker test app was not replaced |  |  |
| d54b1a4:F-011 | Low | PENDING | Get returns empty when the first number exceeds the budget |  |  |
| d54b1a4:F-012 | Low | PENDING | Stream limit above 8,192 makes List answers undecodable |  |  |
| bc42a75:F-020 | Low | TARGET_VERIFIED | Locked server can change resource limits of the user's other programs | crates/frt-escape/src/attacks.rs, crates/frt-sandbox/src/bpf.rs, crates/frt-sandbox/src/doc_check.rs, crates/frt-sandbox/src/profiles.rs, specs/frt_sandbox.md | `eae2020`: frt-sandbox library (the filter with and without a new limit), frt-escape (two new attacks: setrlimit and prlimit of a host process), store_sandbox and b1 of frt-broker, operation of frt-server, sandbox_syscalls of frt-ipc |
| bc42a75:F-021 | Low | PENDING | Path traversal attack aims at a file that does not exist |  |  |
| bc42a75:F-022 | Low | PENDING | Authorization exists twice |  |  |
| bc42a75:F-023 | Low | PENDING | Connection counter stays zero and logs are world-readable |  |  |
| bc42a75:F-024 | Low | PENDING | Swallowed setup-code errors, mistyped commands, duplicate authorization |  |  |
| ae36376:F-001 | Low | PENDING | Test for leaked person key fails at random |  |  |
| f92446a:F-007 | Low | PENDING | Counter for simultaneous removals also counts removals in sequence |  |  |
| f92446a:F-008 | Low | PENDING | Epoch is read before the snapshot is taken, not from it |  |  |
| 310e328:F-004 | Low | PENDING | VMware, VirtualBox and ZeroTier interfaces are not left out |  |  |
| 310e328:F-005 | Low | PENDING | Replugging a cable with unchanged addresses goes unnoticed |  |  |
| 310e328:F-006 | Low | PENDING | announce.sh breaks with an absolute CARGO_TARGET_DIR |  |  |
| b05f24d:F-004 | Low | ALREADY_RESOLVED | One member can use up the join limit meant for strangers |  | The audit says so under "At HEAD", not checked again |
| b05f24d:F-005 | Low | PENDING | Join answers can go to the wrong connection |  |  |
| b05f24d:F-006 | Low | PENDING | After a restart, smallest keys win instead of latest contacts |  |  |
| b05f24d:F-007 | Low | PENDING | Silence instead of refusal reveals an existing space after a crash |  |  |
| b05f24d:F-008 | Low | PENDING | Messages with an unknown tag start a sleeping store |  |  |
| b05f24d:F-009 | Low | PENDING | A store that ends right after connecting never greets |  |  |
| b05f24d:F-010 | Low | PENDING | Random model checks neither reason nor device of store starts |  |  |
| cf395c1:F-007 | Low | PENDING | An outdated held message sends entries back to their sender |  |  |
| cf395c1:F-008 | Low | PENDING | Y2's hostile scenarios are not run with real stores |  |  |
| cf395c1:F-009 | Low | PENDING | Device added while a removal is signed never gets its notice |  |  |
| cf395c1:F-010 | Low | PENDING | Random runs throw away the change number they should compare |  |  |
| c09db6d:F-010 | Low | PENDING | Any start failure is reported as a missing desktop |  |  |
| c09db6d:F-011 | Low | PENDING | A stopped pane disappears without a message and its app stays |  |  |
| c09db6d:F-012 | Low | ALREADY_RESOLVED | Removed layers disappear before the rest of the commit |  | The audit says so under "At HEAD", not checked again |
| 3e7d07e:F-009 | Low | PENDING | The small picture is not cut when its pane shrinks |  |  |
| 3e7d07e:F-010 | Low | PENDING | The layout encoder writes layouts that the decoder rejects entirely |  |  |
| 3e7d07e:F-011 | Low | PENDING | Painting an empty text in a negative width panics |  |  |
| 3e7d07e:F-012 | Low | PENDING | Tab-move tests never move between windows of different sizes |  |  |
| 4fcbf0d:F-002 | Low | PENDING | No test runs with 150% scale |  |  |
| 4fcbf0d:F-003 | Low | PENDING | Phase C results claim more than the tests show |  |  |
| 3f85235:F-006 | Low | PENDING | Removing only a page leaves its rows counted as drawn |  |  |
| 3f85235:F-007 | Low | PENDING | Results leave out skipped refreshes and the buffer check |  |  |
| 3f85235:F-008 | Low | PENDING | First offset is clamped before the app's own movement counts |  |  |
| 9209d91:F-010 | Low | PENDING | After a dead key, Ctrl+Tab reaches the app |  |  |
| 9209d91:F-011 | Low | PENDING | Pressing Shift stops a key that repeats |  |  |
| 9209d91:F-012 | Low | PENDING | More than 200 dropped files are silently cut |  |  |
| 9209d91:F-013 | Low | PENDING | A moved row loses its click if the pointer moves meanwhile |  |  |
| 9209d91:F-014 | Low | PENDING | Unfinished input method text survives a restart of the UI service |  |  |
| 257d2ab:F-003 | Low | PENDING | Zero lengths are free, unlimited and believed without a request |  |  |
| 4e9ea25:F-004 | Low | PENDING | Somebody who is disconnected can still join and get all rows |  |  |
| 4e9ea25:F-005 | Low | PENDING | No test shows that endless sending is reported |  |  |
| 4e9ea25:F-006 | Low | PENDING | Changing frt.toml does not rebuild the tests |  |  |
| 6de8f16:F-002 | Low | PENDING | Shortening can use all its time without shortening anything |  |  |
| 6de8f16:F-003 | Low | PENDING | Errors from `?` show a line of the library, and count as the same failure |  |  |
| 6de8f16:F-004 | Low | PENDING | No test notices if break, repeat or restart does nothing |  |  |
| 6de8f16:F-005 | Low | PENDING | A later match can overwrite an earlier one while shortening |  |  |
| 2fc5586:F-001 | Low | PENDING | A shortened `app-world` failure can hide the original reason |  |  |
| 2fc5586:F-002 | Low | PENDING | A dropped `only` condition or reason passes the TOML comparison |  |  |
| 2fc5586:F-003 | Low | PENDING | Random projects never check `tx.sql` statements in the package |  |  |
| 088cfad:F-001 | Low | PENDING | Shared rows are read once before their applying is timed |  |  |
| 088cfad:F-002 | Low | ALREADY_RESOLVED | The regression test counts plan numbers, not the corrected plan |  | The code is gone since `16f2a78`, checked at `dfeb65f` |
| 088cfad:F-003 | Low | PENDING | The specification gives a smaller range for the disk than the measurements |  |  |
| 883bbad:F-007 | Low | PENDING | Revoking and removing are never tested while the other side sends |  |  |
| 883bbad:F-008 | Low | PENDING | The attack "execute an own file" passes without any protection |  |  |
| 883bbad:F-009 | Low | PENDING | Broker start depends on a predictable folder in /tmp |  |  |
| ded3cbc:F-010 | Low | PENDING | Joining with an expired invitation asks forever |  |  |
| ded3cbc:F-011 | Low | PENDING | The test "leaves directly after joining" waits until everything is exchanged |  |  |
| ded3cbc:F-012 | Low | PENDING | Doc comment of `partners` now describes `expected_members` |  |  |
| 94577f1:F-001 | Low | PENDING | The input test accepts shortcuts that a text field has used |  |  |
| 94577f1:F-002 | Low | PENDING | Two waiting loops in the input test have no time limit |  |  |
| 0753ebb:F-001 | Low | PENDING | A pane that returns first shows rows from when it was hidden |  |  |
| 5cfbf9a:F-001 | Low | PENDING | Shortening removes the only part that tells spaces apart |  |  |
| e9642d7:F-001 | Low | PENDING | `Paths` stops at the first credit and blames changed rights |  |  |
| c55e9b7:F-009 | Low | PENDING | Path sentences do not say who sees the source |  |  |
| c55e9b7:F-010 | Low | PENDING | Leftover scrolling counts as having read the page |  |  |
| c55e9b7:F-011 | Low | PENDING | No test checks that the settings show the installed app |  |  |
| c55e9b7:F-012 | Low | PENDING | Refusing buttons leave the page in narrow windows |  |  |
| c55e9b7:F-013 | Low | PENDING | A double click revokes a right without real confirmation |  |  |
| 16f2a78:F-001 | Low | PENDING | The commit alone uses an fdb without the new planning |  |  |
| 16f2a78:F-002 | Low | TARGET_VERIFIED | Recursive queries keep old plans while somebody writes constantly | crates/frt-store/src/own.rs, crates/frt-store/src/app.rs, crates/frt-store/src/housekeeping.rs, crates/frt-sim/tests/fdb_facts.rs | fdb plans recursive queries again by itself since `4dbc924`, and the store no longer does it: see `specs/improvements_for_fdb3.md`. fdb_facts prepared_queries_follow_tables_that_grow has a recursive query, all tests of frt-store and frt-sim pass (some with a time limit only alone) |
| 0c38abc:F-002 | Low | PENDING | The wheel over a menu still scrolls what is behind it |  |  |
| 0c38abc:F-003 | Low | PENDING | No test shows that the pane stops drawing the menu |  |  |
| 47f7c99:F-007 | Low | PENDING | A lost connection to the reader is not replaced |  |  |
| 5f38a7e:F-011 | Low | PENDING | Two stores can still sleep with different rows |  |  |
| 5f38a7e:F-012 | Low | ALREADY_RESOLVED | New port test can lose its port to another test |  | The audit says so under "At HEAD", not checked again |
| 5f38a7e:F-013 | Low | PENDING | The final rest check cannot see most store starts |  |  |
| 5f38a7e:F-014 | Low | PENDING | The crash check ignores claims that are lost completely |  |  |
| 5f38a7e:F-015 | Low | PENDING | Hostile tests keep the port race fixed elsewhere here |  |  |
| 5f38a7e:F-016 | Low | PENDING | Leaving device believes a host that is no longer an owner |  |  |
| 5f38a7e:F-017 | Low | PENDING | Delay and loss cases pass without any delay or loss |  |  |
| 5f38a7e:F-018 | Low | PENDING | New tests took over the comments of two other tests |  |  |
| 0f577e1:F-001 | Low | PENDING | The plans hide a failing test that showed a real mistake |  |  |
| aecf225:F-002 | Low | PENDING | Join limit belongs to the connection, not to the partner |  |  |
| aecf225:F-003 | Low | PENDING | Two-device test compares only row numbers and ignores failed endings |  |  |
| a44bfbd:F-001 | Low | PENDING | Seven locations in six reports lead nowhere |  |  |
| e0b50e4:F-001 | Low | PENDING | Closing a store can first write a whole new copy |  |  |
| e0b50e4:F-002 | Low | PENDING | A device whose connection is gone keeps its place in the queue |  |  |
| e0b50e4:F-003 | Low | PENDING | Limits and order of the queue have no test |  |  |
| c25910c:F-002 | Low | PENDING | The minute is measured with a clock that can jump |  |  |
| c25910c:F-003 | Low | PENDING | After a minute, whoever asks first is served, and not the first in the queue |  |  |
| c25910c:F-004 | Low | PENDING | A device that gets nothing still deletes the copy of another one |  |  |
| d7ea40c:F-001 | Low | PENDING | A device counts as heard although the store has heard only of its last connection |  |  |
| d7ea40c:F-002 | Low | PENDING | A store confirms a device that it can no longer greet |  |  |
| 12063b3:F-002 | Low | PENDING | An address that nobody uses cuts all connections when it disappears |  |  |
| 0f345f7:F-001 | Low | PENDING | The test fails on a computer without IPv6 |  |  |
| ab2a780:F-001 | Low | PENDING | If the kernel refuses a new filter, new partners are not heard |  |  |
| ab2a780:F-002 | Low | PENDING | The new watcher of the network has no test |  |  |
| ab2a780:F-003 | Low | PENDING | After an error, changes of the network are never noticed again |  |  |
| ab2a780:F-004 | Low | PENDING | Messages that change nothing cause a look at all interfaces, twice |  |  |
| ec19e30:F-001 | Low | PENDING | The test passes if somebody forgets to change the number in a new copy |  |  |
| ec19e30:F-002 | Low | PENDING | The results still describe the old state in three places |  |  |
| d9d91c8:F-001 | Low | PENDING | One cause is given for three kinds of failures |  |  |
| d9d91c8:F-002 | Low | PENDING | Two findings about the watcher of the network go too far |  |  |
| d9d91c8:F-003 | Low | PENDING | Eight locations lead nowhere, not seven |  |  |
| d9d91c8:F-004 | Low | PENDING | A proposed correction does not do what the report says |  |  |
| fcb0fe6:F-001 | Low | PENDING | The known issues say that there are none, but a test fails most of the time |  |  |
| 3a85af3:F-002 | Low | PENDING | No test notices if a copy without a checkpoint is accepted |  |  |
| 99a6222:F-001 | Low | PENDING | A question that crosses with a new channel replaces a healthy one |  |  |
| 0322483:F-003 | Low | PENDING | A line of the table can no longer happen |  |  |
| 5ac76a0:F-002 | Low | PENDING | Five more findings have a wrong or outdated state |  |  |
| 5ac76a0:F-003 | Low | PENDING | The same defect has two severities, and some severities do not fit |  |  |
| 5ac76a0:F-004 | Low | PENDING | The reference in `3a85af3` now leads to another finding |  |  |
| 5ac76a0:F-005 | Low | PENDING | Two paragraphs are there twice |  |  |
| 321f4fd:F-008 | Low | PENDING | A partner that carries own changes switches off the wait for more entries |  |  |
| 321f4fd:F-009 | Low | PENDING | `Have.seen` lists all authors, and the results do not say so |  |  |
| 321f4fd:F-010 | Low | PENDING | Three tests cannot notice what they are about |  |  |
| 9de6646:F-009 | Low | PENDING | Two other ways bring names of spaces that nobody has checked |  |  |
| 9de6646:F-010 | Low | PENDING | An admission that was saved can be reported as failed |  |  |
| 9de6646:F-011 | Low | PENDING | Whoever only looks at an invitation already gives away their signed name |  |  |
| 9de6646:F-012 | Low | PENDING | A new name can be lost without a word |  |  |
| 9de6646:F-013 | Low | PENDING | A stranger in another space can use the name that the user has given to somebody |  |  |
| 9de6646:F-014 | Low | PENDING | If a message is too long, the part that tells two spaces apart is cut off first |  |  |
| 9de6646:F-015 | Low | PENDING | A card with the number 0 or the highest one does more harm than it should |  |  |
| 9de6646:F-016 | Low | PENDING | Changing the own name keeps the broker busy until all stores have started |  |  |
| 9de6646:F-017 | Low | PENDING | No test shows the part of the key, and none has names in a prompt of the broker |  |  |
| 9de6646:F-018 | Low | PENDING | Three sentences in the documents are not exact |  |  |
| 82c692c:F-014 | Low | PENDING | A waiting space is tried again only when another app is installed |  |  |
| 82c692c:F-015 | Low | PENDING | Pairing again overwrites the names that the user has given to computers |  |  |
| 82c692c:F-016 | Low | PENDING | After a crash, the old user name of the computer replaces the person's name |  |  |
| 82c692c:F-017 | Low | PENDING | A space that was left, or a refused invitation, prevents pairing with a wrong reason |  |  |
| 82c692c:F-018 | Low | PENDING | Eight silent strangers keep the real old device away from a code |  |  |
| 82c692c:F-019 | Low | PENDING | "I have read this" also covers what the user has not seen yet |  |  |
| 82c692c:F-020 | Low | PENDING | Questions of pages pile up while the broker answers slowly |  |  |
| 82c692c:F-021 | Low | PENDING | A slow paste lands in the field of another page |  |  |
| 82c692c:F-022 | Low | PENDING | A screen reader gets only the visible part of a field |  |  |
| 82c692c:F-023 | Low | PENDING | The local number of a space gets into its name for others |  |  |
| fea2391:F-008 | Low | PENDING | After a check from a computer whose clock is ahead, all others fail |  |  |
| fea2391:F-009 | Low | PENDING | An interrupted check leaves its space behind, and a check can push out a real change |  |  |
| fea2391:F-010 | Low | PENDING | If only the program runs, other users of the computer can read the IP addresses |  |  |
| fea2391:F-011 | Low | PENDING | An account can be created without its code |  |  |
| fea2391:F-012 | Low | PENDING | In a container, a command can open the database while the server starts |  |  |
| fea2391:F-013 | Low | PENDING | An error that stays restarts the service forever, and nobody is told |  |  |
| fea2391:F-014 | Low | PENDING | A few idle connections block the numbers, and any web page can ask for them |  |  |
| fea2391:F-015 | Low | PENDING | Settings that cannot be right are accepted |  |  |
| fea2391:F-016 | Low | PENDING | Some steps and sentences of the page are missing or wrong |  |  |
| fea2391:F-017 | Low | PENDING | Small gaps in the container and in `bundle.sh` |  |  |
| f79b112:F-002 | Low | PENDING | The test of fair use still fails on a busy computer, and measures less than before |  |  |
| f79b112:F-003 | Low | PENDING | The two settings for larger teams are not enough |  |  |
| f79b112:F-004 | Low | PENDING | Nine accounts can now take all connections of the server |  |  |
| 7489f99:F-003 | Low | ALREADY_RESOLVED | How a device learns that something was left out |  | `98fda43`: the event `Behind`, and each `News` names its position |
| 7489f99:F-004 | Low | PENDING | D10 is not part of the table of decisions |  |  |
| 98fda43:F-006 | Low | PENDING | News can arrive before the answer to the `List` that started them |  |  |
| 98fda43:F-007 | Low | PENDING | What waits for a connection can hold 16 MB instead of 256 KB |  |  |
| 98fda43:F-008 | Low | PENDING | The daily numbers of an account leave out the traffic of the news |  |  |
| 46ec78b:F-001 | Low | PENDING | With a slow connection, two devices still ask once per round trip |  |  |
| b9ff542:F-003 | Low | PENDING | The large test reads the number of pieces while they are still being deleted |  |  |
| e251a81:F-003 | Low | PENDING | A device that is behind waits and pays for news that are not sent |  |  |
| e251a81:F-004 | Low | PENDING | With open registration, large pieces are refused while news wait |  |  |
| 233bd30:F-002 | Low | PENDING | Section 9 still recommends removing only the stolen laptop |  |  |
| c4d801c:F-001 | Low | PENDING | The envelope does not say to which of the two counts its number belongs |  |  |
| 1c766b2:F-002 | Low | PENDING | A `SELECT` with a limit and no complete order passes the check |  |  |
| ef4c4f2:F-001 | Low | PENDING | Any member can end an approval before its time is over |  |  |
| 727207f:F-001 | Low | PENDING | The plan for Y4 does not know that changes can be withdrawn |  |  |
| 727e35a:F-003 | Low | PENDING | A wrong clock ends the wait at once or makes it very long |  |  |
| 727e35a:F-004 | Low | PENDING | The results still say that the home waits until it is restarted |  |  |
| a5e9604:F-001 | Low | PENDING | The broker can still write its wake-up into a foreign file |  |  |
| c4a6710:F-001 | Low | PENDING | No test covers the limit in the loop of the app |  |  |
| 3288941:F-001 | Low | PENDING | No test freezes a hidden app that floods |  |  |
| 39964a1:F-002 | Low | PENDING | A grant for one use is used up although the app is gone |  |  |
| 39964a1:F-003 | Low | PENDING | The slow case never fills the socket |  |  |
| bf54922:F-002 | Low | PENDING | `ServiceHandle::send_event` between two apps loses events without a sign |  |  |
| d9abd77:F-002 | Low | PENDING | The results still list the limit for bytes in flight and the fair queue |  |  |
| 522842d:F-001 | Low | PENDING | A font registered after the first frame does not change visible text |  |  |
| cef2673:F-003 | Low | PENDING | Letters written right after Enter can be lost |  |  |
| 479229b:F-004 | Low | PENDING | An unknown change in a row is still lost |  |  |
| 7f00ec2:F-001 | Low | PENDING | The text says that other rows were measured again than the table |  |  |
| 5dce8a8:F-001 | Low | PENDING | A full picture for an old frame number is thrown away for good |  |  |
| 047d1cb:F-001 | Low | PENDING | No test lets the timer fail in the running broker |  |  |
| 4b9a39b:F-001 | Low | PENDING | The text still claims `Busy` answers that never came |  |  |
| 60df082:F-001 | Low | PENDING | In a very deep folder, the server cannot open its admin socket |  |  |
| dfeb65f:F-003 | Low | ALREADY_RESOLVED | Some findings are still open in the list although they are done |  | The ten rows are corrected since the update of 2027-01-02 |
| dfeb65f:F-004 | Low | PENDING | For many rows, nobody can see what was checked |  | The 14 rows name their commits since the update of 2027-01-02. The rows that say "not checked again" are left |
