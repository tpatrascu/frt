# Known issues

Failures that were seen and are not explained or not corrected yet. Whoever corrects one deletes it here and writes in the results of that step what it was. Limits that were decided on purpose are in the results of each step, for example in those of [Y3](sync_y3_results.md#open-for-the-next-phases-7).

All of these are from 2026-12-31, after phase H of [Y3](sync_y3_plan.md) was rebased onto `47f7c99`. "Branch" is phase H, and "`main`" is `94577f1`, where phase H began, unless it says otherwise. The first computer is a virtual machine with 14 cores. The second one has 7 cores, and there, ten copies of the test ran at the same time.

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

**To repeat it:** build the test, then start ten copies at once, again and again, with an empty page cache. About one in ten runs fails then.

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

Now and then, it also fails because nothing was written at all (2 of 1,020). On a slow computer, all apps are killed before they have written anything. This is only the test.
