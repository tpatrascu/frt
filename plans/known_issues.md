# Known issues

Failures that were seen and are not explained or not corrected yet. Whoever corrects one deletes it here and writes in the results of that step what it was. Limits that were decided on purpose are in the results of each step, for example in those of [Y3](sync_y3_results.md#open-for-the-next-phases-7).

All were corrected on 2026-12-31 and 2027-01-01, see the results of Y3: [the first eight](sync_y3_results.md#tests-that-fail-now-and-then), and then [seven more](sync_y3_results.md#corrected-after-phase-i).

- **`services_that_are_killed_lose_nothing`** in `sync` of `frt-broker` failed once on 2027-01-01, next to four other test programs: one side had 1,200 entries and the other one 1,100. Since then it has passed 24 times with the same version, and 12 times after a correction that could have to do with it. With 24 of them at once, apps do not start in time, with the code from before as well. So the cause is not known. The test only waits until both stores have been silent for half a second, and a service that was killed often begins again later than that. So perhaps it has looked too early, and nothing was lost.
