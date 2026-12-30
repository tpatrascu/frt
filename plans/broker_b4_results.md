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
- **The two stand-ins were not run against each other.** The [plan](broker_b4_plan.md#14-main-risks) wants that. The real broker and the real UI service do run together, in the desktop tests, but no prompt is drawn before phase F of U2.

**Planted mistakes,** each in a copy of its own. The unchanged copy has none.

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
| Library of `frt-app-macros` | It was started without the path of the compiler's libraries. Passed with it |
