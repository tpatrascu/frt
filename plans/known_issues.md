# Known issues

Failures that were seen and are not explained or not corrected yet. Whoever corrects one deletes it here and writes in the results of that step what it was. Limits that were decided on purpose are in the results of each step, for example in those of [Y3](sync_y3_results.md#open-for-the-next-phases-7).

All of these are from 2026-12-31, after phase H of [Y3](sync_y3_plan.md) was rebased onto `47f7c99`. "Branch" is phase H, and "`main`" is `94577f1`, where phase H began, unless it says otherwise. The first computer is a virtual machine with 14 cores. The second one has 7 cores, and there, ten copies of the test ran at the same time.

| # | Issue | Can it be a mistake in frt? | On `main` too? |
| --- | --- | --- | --- |
| [1](#1-both-sides-have-different-rows-after-apps-were-killed) | Both sides have different rows after apps were killed | Yes | Yes |
| [2](#2-two-sides-never-connect) | Two sides never connect | Yes | Not seen. **Phase H can have caused it** |
| [3](#3-nodesh-reports-an-announcement-that-must-not-happen) | `node.sh` reports an announcement that must not happen | Probably the script | Not compared |
| [4](#4-nodesh-fails-in-about-half-of-all-runs) | `node.sh` fails in about half of all runs | No, the script | Partly |
| [5](#5-a-question-is-not-answered-in-time) | A question of the UI is not answered in time | Not known | Not compared |
| [6](#6-the-old-port-is-taken) | The old port is taken | No, the test | Yes |
| [7](#7-tests-that-failed-once-under-load) | Two tests that failed once under load | Probably not | Not compared |
| [8](#8-the-correction-for-a-dropped-index-is-probably-not-needed-anymore) | A correction that is probably not needed anymore | No | – |

## 1. Both sides have different rows after apps were killed

**Test:** `apps_that_are_killed_leave_both_sides_equal` in `crates/frt-broker/tests/sync.rs`, at line 245 or 247.

Two brokers with real services share a space. Apps write in turn and are killed while they do. At the end, both stores have stopped, nobody says anything anymore, and the two sides still differ.

| Computer | Branch | `main` |
| --- | --- | --- |
| Second one, ten at a time | 34 of 1,020 | 27 of 740 |
| First one | 0 of 268 alone, and once while all tests ran | 1 of 200 |

**What the logs show:** what is missing is always the end, and never something in between. Side 0 is the home of the space, and side 1 writes last. 60 of the differences were compared:

- **In 39 of them, side 1 did not have the last 1 to 15 entries of the log,** which side 0 had already put in order.
- **In 21 of them, side 0 did not have the last 1 to 5 changes of side 1.** It cannot be the other way round, because no side lacks its own changes.

The runs that fail take as long as those that pass, about 9 s.

**Not known:** whether the rest would still arrive. `settle` waits until both sides are connected and both stores have been stopped for 500 ms. If the service still holds a message for one of them at that moment, the test looks too early. If it holds nothing, the rows stay different until somebody writes again or the connection begins anew, and that is a real mistake.

**Next step:** when the sides differ, keep both brokers open and compare again for 30 s. If they become equal, `settle` has to ask the services too. If not, write down `Have`, `owed` and `unheard` of both services. Do not only make the test wait longer, or it would hide the mistake.

## 2. Two sides never connect

**Test:** the same one, at line 224: `0 is alone`. The two sides have not connected within 60 s.

| Second computer | Branch | `main` |
| --- | --- | --- |
| Runs that could wait for the whole 60 s | 20 of 780 | 0 of 500 |

It comes in groups. In one round, 8 of 10 pairs were affected at once, and in all other rounds none. So the number of independent cases is only about four, which is too few to say that `main` does not have it. On `main`, 6 of 10 pairs in one round were stopped after 25 s, and the other 4 needed 15 s instead of 10. Whether those 6 would have connected is not known. On the first computer, it never happened: 200 runs each.

**What was seen in 8 pairs that hung:**

- Both services run, listen on their ports, and wait in `epoll`. In 6 s, there was not one packet between them.
- The store of side 0 is still running after 20 s, although it should end after 1.5 s without work. All of its threads wait.
- The store of side 1 has ended.
- In a pair from an earlier round, both brokers had the same list of members, and each side knew the address of the other.

So neither service tries to connect, and something keeps the store of side 0 open.

**Excluded:** the ports. It also happened when each copy had a network of its own.

**Where to look:** what phase H has changed between store, broker and service. None of this is shown to be the cause.

- A store begins with the list of its spaces (`Out::Spaces`), and the service forgets all others (`Links::keep_spaces`). A list that is too early or too old would make it forget the partner.
- The broker ignores a request for a store while an earlier one is open (`needed` in `crates/frt-broker/src/serve/sync.rs`). If one never ends, no other gets through.

**Next step:** let both services write down which partners and spaces they know and when they want to call next, and repeat it until a pair hangs.

**To repeat 1 and 2:** build the test, then start ten copies at once, again and again, with an empty page cache. It took up to 8 rounds until pairs hung.

```sh
cargo test --release -p frt-broker --test sync --no-run    # prints the path of the program
cargo build --release -p frt-net -p frt-store -p frt-launch --bins
cd crates/frt-broker
for round in $(seq 20); do
  sudo sh -c 'echo 3 > /proc/sys/vm/drop_caches'
  for n in $(seq 10); do
    <program> --exact apps_that_are_killed_leave_both_sides_equal > /tmp/killed-$round-$n.txt 2>&1 &
  done
  wait
done
grep -l FAILED /tmp/killed-*.txt
```

Now and then, it also fails at line 354 because nothing was written at all (2 of 1,020). On a slow computer, all apps are killed before they have written anything. This is only the test.

## 3. `node.sh` reports an announcement that must not happen

In one run of `tests/net/node.sh`, the check `address: nothing is announced` failed. There, two devices know each other's address, so neither may announce itself in the network. It did not happen in 9 repeats.

The packets of that run were not kept, so it is not known whether there was an announcement at all. The script searches the whole lines of the recorded packets for the port `47271`, and each line begins with a time that has six decimals. With about 900 lines, these digits are in one of the times by chance in about 2 of 100 runs. That is a likely reason, but not shown.

**Next step:** search only for the port (`\.47271[ :]`), and print the line that was found.

## 4. `node.sh` fails in about half of all runs

All 27 checks passed in 5 of 9 repeats. There are two reasons, both in the script:

- **`address: nobody else is asked for anything`** (3 repeats, and the first run). The script starts both programs at once. If `b` calls before `a` has opened its port, the kernel of `a` answers with "port unreachable". The script takes that for a question to somebody else.
- **`found: a has never lost before the end`** (1 repeat). If both sides call at the same moment, one connection replaces the other, as intended. The script counts that as a loss. In 60 pairs each, this was as frequent on `main` as on the branch.

**Next step:** start `b` only after `a` has printed its port, and do not count a connection that is replaced at once as lost.

## 5. A question is not answered in time

`every_kind_of_question_is_drawn_and_answered` in `crates/frt-shell/tests/prompts.rs` ends with `there is no answer` at line 239. It failed in the complete run, and in 2 of 8 repeats alone. The test came with [U2](ui_u2_plan.md), and phase H does not change that crate. Whether a click gets lost or the answer is only late is not known.

## 6. The old port is taken

`a_port_is_used_again_unless_somebody_has_it` in `crates/frt-net/src/endpoint_tests.rs` closes an endpoint and wants its port back. In between, another program can get the same one. With four copies at the same time, 76 of 100 pass on the branch, and 77 on `main`. The tests with two whole nodes had the same problem, and now take ports that the system does not give to others. That would help here too.

## 7. Tests that failed once under load

Both failed once while all tests ran, and never alone.

| Test | Failure | Alone |
| --- | --- | --- |
| `small_queries_survive_unrelated_grants_and_index_changes` in `crates/frt-store/src/query_tests.rs` | `too few grant changes: 40`. It wants 50 in a fixed time | 8 of 8 pass |
| `whoever_leaves_is_removed_once_an_owner_is_there` in `crates/frt-store/tests/joining.rs`, line 393 | The rows were not deleted yet. The test looks directly after the store was opened | 40 of 40 pass |

## 8. The correction for a dropped index is probably not needed anymore

`is_index_gone` in `crates/frt-store/src/answer.rs` prepares a query again if housekeeping has dropped its index at that moment. The newer fdb on `main` notices this itself. Without the correction, `a_query_does_not_notice_that_its_index_is_dropped_just_now` still passes (planted mistake 30).

**Next step:** repeat that test and `nobody_fails_during_housekeeping` a few hundred times without the correction. If they pass, remove it and case 30, and keep both tests. Live queries use it too, and have no test of their own for it.
