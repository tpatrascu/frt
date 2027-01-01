# Known issues

Failures that were seen and are not explained or not corrected yet. Whoever corrects one deletes it here and writes in the results of that step what it was. Limits that were decided on purpose are in the results of each step, for example in those of [Y3](sync_y3_results.md#open-for-the-next-phases-7).

The others were corrected on 2026-12-31 and 2027-01-01, see the results of Y3: [first eight](sync_y3_results.md#tests-that-fail-now-and-then), and then [six more](sync_y3_results.md#corrected-after-phase-i).

## 1. On battery, the service is only just within its limit

The limit is 30 wakeups per minute. With one idle partner, 10 minutes with the latest code gave 23.5 and 25.0, and next to strangers once 29.1 and 30.4, and once 29.7 and 31.7. So it can still be exceeded. The difference comes from the connections: there is one every 5 minutes, it costs about 70 wakeups, and a window can contain two or three.

Between the connections, 20 to 22 per minute are left. In a recording of the system calls, nothing is sent or received then. Only timers of iroh run out, and it is not known which ones. One of them is its own monitor of the network, which looks at the clock every 15 s. Strangers in the network cost nothing anymore, see the [results of Y3](sync_y3_results.md#corrected-after-phase-i).

**Next step:** find these timers. Then either switch them off, or make the connections on battery cheaper: each one stays open for 30 s without use.
