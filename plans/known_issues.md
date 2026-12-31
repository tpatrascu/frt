# Known issues

Failures that were seen and are not explained or not corrected yet. Whoever corrects one deletes it here and writes in the results of that step what it was. Limits that were decided on purpose are in the results of each step, for example in those of [Y3](sync_y3_results.md#open-for-the-next-phases-7).

The last eight were corrected on 2026-12-31, see the [results of Y3](sync_y3_results.md#tests-that-fail-now-and-then). No failure is open at the moment.

## Not seen, but possible: two stores end before they hear of a connection

This was found by reading `crates/frt-net/src/links.rs`, and is noted there at `Links::speak_for`. If a connection begins while the store of a space is running, the service leaves the greeting to that store. If the store ends before it hears of the connection, nobody greets. Usually, the greeting of the other side makes up for it. If the same happens there at the same moment, both sides stay silent until somebody writes or the connection begins anew.

It was not the reason for any failure: 150 of 150 runs under load passed without a correction. A first try let the service greet for every store that had said nothing. It broke `messages_go_from_store_to_store_and_wake_up_one_that_sleeps`, where a store that says nothing new must stay silent, so it was taken out again.
