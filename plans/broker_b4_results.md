# Results: broker, step B4

Results of the [plan](broker_b4_plan.md). Each phase adds a section.

## A — The contract

**Built** on 2026-12-30. Phases A to E of [U2](ui_u2_results.md) had already written `shell.frt` and `shell.rs`, and the broker already started the UI service again after growing pauses. New here: the queue of prompts (`ask.rs`), names and how they fit into a message (`names.rs`), the calls `Prompt`, `Answer`, `Grants` and `Revoke`, and a stand-in for the UI service (`frt-b4-shell`).

| Exit check | Result |
| --- | --- |
| The stand-in opens an app, gets its pane, hides it, answers a prompt and ends in between | Passed. The next UI service gets the same prompt with the same number and the same pane, and the app has not noticed anything |
| A second program that connects gets no `Shell` | Passed. The broker listens nowhere, neither on a Unix socket nor in the network. An app that calls `Shell` on its own channel gets only errors, and nothing changes |
| 0 wakeups in 60 s if nothing happens | Passed, with an open prompt and a visible app: no thread of the broker, the UI service or the app woke up. The test runs alone: `--ignored --exact nothing_wakes_up_in_a_minute` |

More than the exit check asks for:

- **`Revoke` of the settings** uses the same function as the library: the loop refuses new channels at once, also while the worker is busy.
- **Without a UI service,** apps count as hidden after 5 s. This was built in U2, but had no test. A question then stays open until whoever asks gives up. It does not make the broker look for a desktop again, only the user does.
- **Whoever asks does not hold up a broker that ends.**

| Decided while building | Why |
| --- | --- |
| **The half second begins when a UI service gets the prompt,** and again with the next UI service | A new window is new for the user too. Fetching the same prompt twice does not begin anew |
| `Deny` and `Close` are never too early | They give nothing away |
| An `Allow` with a space that was not offered gets `Invalid`, and the prompt stays. So does one without any space, if there were some to choose | An empty list must never be taken for "all spaces" |
| **If a message is too long, all names in it get shorter,** down to 8 characters. Then paths are left out, and counted in `more`. Spaces are never left out | With 1,000 spaces, names of 64 characters do not fit. The user can choose only what is there |
| A path names at most 10 people and counts the others | The same number as in Y4 |
| Names of spaces are the name of the database and a short form of the number, those of people a short form of the key | Until [Y4](sync_y4_plan.md#6-b--names-of-people-and-spaces) |

**Open:**

- **Giving `Shell` to an app** (18 in the plan) was not planted. An app has no way to it that one changed line would open. The test with the other program would notice it.
- **Nobody asks yet.** `Request` comes with phase C. Until then, only tests put a prompt into the queue.
- **`SetFocus`, `AllowAgain`, `Dropped` and `WindowHandle`** do nothing yet. They belong to phases C and E.
- **The two stand-ins were not run against each other,** as the [plan](broker_b4_plan.md#14-main-risks) wanted. Since [phase F of U2](ui_u2_results.md#f--popups-prompts-and-settings), the real broker asks through the real UI service on GNOME instead.

**Planted mistakes,** one after the other in a copy. All were found, and the unchanged copy passes.

| Mistake | Found by |
| --- | --- |
| `Allow` counts at once (8 in the plan) | `nobody_can_allow_what_they_have_not_read` and two more |
| A late yes counts for the next question (11 in the plan) | `the_oldest_question_stays_open_until_it_is_answered` |
| An empty list allows all spaces | `only_what_was_offered_can_be_allowed` |
| The half second does not begin again with the next UI service | `nobody_can_allow_what_they_have_not_read` and one more |
| A question is lost together with the UI service | `an_app_is_opened_and_hidden_and_a_prompt_survives_the_ui_service` |
| Nobody tells the UI service about a question | `questions_are_answered_in_order_from_a_list` and two more |
| A question that nobody waits for stays open | `questions_are_answered_in_order_from_a_list` and one more |
| Names stay too long for a message | `a_grant_for_many_spaces_fits` and one more |

**Tests of the whole workspace:** 112 test programs, `cargo fmt`, and `cargo clippy` without a warning. A new commit of `fdb` changes only documents there. The 7 programs of `frt-cli` ran in a copy outside of the repository, because one of them does not work inside of a worktree, and all passed. Of the other 105, 98 passed in the first run, next to other programs. The remaining 7:

| Test | What happened |
| --- | --- |
| `b3` of the broker | Two tests exceeded their time limits next to other programs. All 40 passed alone |
| `frames` of `frt-shell` | `a_frame_says_when_it_will_be_seen` failed next to other programs. All 6 passed alone |
| `scope_and_bwrap` of `frt-launch` | It wants no other sandboxes on the computer. Passed alone |
| Library of `frt-net` | Two of 79 tests failed next to other programs: `a_port_is_used_again_unless_somebody_has_it` and `messages_arrive_complete_and_in_order_or_not_at_all`. **The second one is no time limit:** a message came too late or twice. All passed in two further runs. U2 had such failures too, before this phase |
| Library of `frt-store` | `views_that_need_too_much_memory_end` failed next to other programs, and passed three times out of three alone |
| `hostile` of `frt-store` | **Still fails,** as in U2: `a_hostile_app_does_not_stop_another_one_in_its_space` took 862 ms alone, and the limit is 800 ms. The other five passed alone, one test at a time |
| Library of `frt-app-macros` | It only starts through `cargo`. All 14 passed then |

## B — The map of data flows

**Built** on 2026-12-30: `flow.rs` in the broker, a slow reference in `frt-sim` (`--test flow`), and `Paths` of `Shell`, which shows all ways that exist now.

| Exit check | Result |
| --- | --- |
| 100,000 random sets of up to 8 apps, 10 spaces, 8 people and 5 tables give the same pairs as the slow reference | Passed, in 4 parts with different seeds. Each run also makes three changes and compares what is new after each: 400,000 maps with about 2.4 million ways |
| Each shown way exists, and none is shorter | Passed. The reference tries the apps in order, so it also finds the same way among equal ones |
| 60 apps, 300 spaces and 20 tables take less than 100 ms | Passed: 2 to 29 ms in a release build, with up to 89,700 ways. The more tables and spaces each app has, the longer. The first version took 109 to 136 ms, comparison included, because it built the sets of spaces again for each two apps |

**With a real broker and store:** one app copies from a private space to a second one, and another app from there to a shared one. Neither can carry the private data to other people alone. As soon as somebody joins the shared space, with two devices, `Paths` shows the way through both apps and this person once. After one app is removed, it is empty.

| Decided while building | Why |
| --- | --- |
| **Whoever asks computes the map,** and not the worker. The worker only makes the copies | A large map would hold up installing and revoking |
| `Paths` ends with `Busy` if the map may be incomplete | The ways found so far arrive before it. This happens if the rights have changed three times meanwhile, or if a store has not said yet who is in its spaces |
| Ways into a space from which this computer was removed are not shown. Ways out of it are | What is written there reaches nobody. The old rows can still be read |
| If more people can see an existing way, only the new ones are named | The user has already accepted the others |
| The comparison with the map before has no limit of its own. It takes at most 0.3 s, if all 89,700 ways are new | It holds up nobody but the one who asks, and in practice few ways are new |
| New ways are grouped by the space where they end, those with the most new people first | The user sees at most five |

**The plan is wrong in one point: whoever leaves a space can get a new way.** While Bea is in spaces A and B, an app that copies from A to B shows her nothing new. If she is removed from A, the same app still carries new rows of A to her. [Phase D](broker_b4_plan.md#8-d--when-the-audience-grows), item 6, said that removing somebody only makes ways disappear, and so showed no notice. On 2026-12-31, the user decided that a notice appears then too, and the plan is corrected. The map already finds this way, and a test shows it.

**Open:**

- **Nobody is asked about new ways yet.** `new_since` is compared with the reference, but the broker uses it only from phase C on.
- **Names** of spaces and people are short forms until [Y4](sync_y4_plan.md#6-b--names-of-people-and-spaces).

**Planted mistakes,** one after the other in a copy. All were found, and the unchanged copy passes.

| Mistake | Found by |
| --- | --- |
| Links through tables are ignored (1 in the plan) | `two_harmless_apps_are_a_way_together`, the random runs and two more |
| Deleting is harmless (2 in the plan) | `every_kind_of_change_counts_as_writing` |
| Changing a column is harmless | `every_kind_of_change_counts_as_writing` |
| Audiences are compared the wrong way around (3 in the plan) | `a_way_needs_somebody_who_does_not_see_the_data_yet`, the random runs and three more |
| Only the number of people is compared | `a_way_needs_somebody_who_does_not_see_the_data_yet`, the random runs and one more |
| Two devices count as two people (4 in the plan) | `an_audience_consists_of_people_and_not_of_devices` |
| All ways are new (5 in the plan) | `only_what_was_not_possible_before_is_new` and the random runs |
| Another app on the way makes it new | `only_what_was_not_possible_before_is_new` and the random runs |
| Spaces of different databases with the same number are the same | `spaces_with_the_same_number_in_other_databases_are_others` and the random runs |
| A space from which this computer was removed still reaches people | `a_way_needs_somebody_who_does_not_see_the_data_yet` and the random runs |
| Among equal ways, not the one with the smallest numbers | Only the random runs |
| Two apps are linked if they share a space, but no table | `two_harmless_apps_are_a_way_together` and the random runs |
| The map counts as complete before a store has said who is in its spaces | `a_map_of_rights_that_change_begins_again` |
| The map does not begin again if the rights have changed | `a_map_of_rights_that_change_begins_again` |

**Computing in the loop** (6 in the plan) was not planted. The map is computed on the thread that answers the UI service, so there is no line to move. Phase G measures the delay of other apps.

**Tests of the whole workspace,** as in phase A. `cargo clippy` has no warning. Of 104 programs, 101 passed in the first run, next to other programs. The remaining 3:

| Test | What happened |
| --- | --- |
| `b3` of the broker | `a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` exceeded its time limit next to other programs. All 40 passed alone |
| Library of `frt-store` | `a_receiver_that_never_reads_is_limited` and `views_that_need_too_much_memory_end` failed next to other programs. **The second one failed in both phases,** and U2 did not mention it. All 234 passed when the program ran alone. The store does not use the broker |
| Library of `frt-app-macros` | It only starts through `cargo`. All 14 passed then |

`hostile` of `frt-store` was not repeated, because nothing that it uses has changed since phase A. The 7 programs of `frt-cli` ran in a copy again, and all passed.
