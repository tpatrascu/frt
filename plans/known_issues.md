# Known issues

Failures that were seen and are not explained or not corrected yet. Whoever corrects one deletes it here and writes in the results of that step what it was. Limits that were decided on purpose are in the results of each step, for example in those of [Y3](sync_y3_results.md#open-for-the-next-phases-7).

The last eight were corrected on 2026-12-31, see the [results of Y3](sync_y3_results.md#tests-that-fail-now-and-then).

## 1. Whoever joins next to others waits in steps of 10 s

A host writes one copy at a time. All others that want one get no answer, and ask again after 10 s (`PART_MS` in `crates/frt-store/src/outside.rs`). The copy itself takes 0.1 s for 1,000 rows. So eight devices that joined at once needed 30 s, and nearly all of it was waiting.

**Next step:** the host remembers who has asked, and answers the next one as soon as it has deleted a copy (`crates/frt-store/src/copies.rs`).

## 2. After a change of address, changes take 12 to 35 s to arrive

The service keeps its connections when its own addresses change, and notices only after up to 15 s of silence that they are dead. Measured with `tests/kind/run.py`: 12 to 16 s with a default route. Without one, the second of two devices that move shortly after each other took 34.5 to 34.8 s in each of four runs. The reason for that is not known. The plan has no limit for this.

**Next step:** give up a connection at once if the address that it uses is gone, as already happens after sleep (`Node::on_slept` in `crates/frt-net/src/node.rs`).

## 3. Once, a store did not start in time during an installation

A device in a new pod failed with "database unavailable: it does not start in time". The broker gives a store 5 s for this. The computer was not busy. 112 more first starts, eight at a time, took 1.9 s at most, so the reason is not known.

## 4. On battery, the service is only just within its limit

With one idle partner it wakes up 28.6 and 29.7 times per minute, measured over 10 minutes with `tests/kind/run.py rest`. The limit is 30. Without a connection and without announcements, about 20 per minute are left. They come from iroh, about one every 3 s, and it is not known what for. Each connection, once in 5 minutes, costs about 70 more. Other devices in the network that announce themselves come on top, because each announcement wakes up everybody: roughly 2 to 4 per minute for each device that is not on battery. So even one of them can exceed the limit. That is estimated from a recording of 75 s, not measured.

**Next step:** find the timers of iroh. `bpftrace` on the system calls after each wakeup shows only that nothing is sent. Then consider to stop listening on battery too, since the device calls its partners every 5 minutes anyway.

**The automated energy test does not notice if announcements cost too much.** `an_idle_partner_on_battery_costs_few_wakeups` in `crates/frt-broker/tests/sync.rs` runs without them, because tests must not announce anything in the real network. That is why this was found only in phase I. Only `tests/kind/run.py rest` measures the normal case, and somebody has to start it.

## 5. A test of the broker is too slow next to others

`a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time` in `crates/frt-broker/tests/b3.rs` allows an app 110 ms to be frozen, or less. Next to other tests it takes a little longer now and then, last 112 ms. It is also in the results of S2, B4, U2, A2 and phase D of Y3. Alone, it passed 20 of 20 times. So a failure says nothing about the code, and somebody has to check that by hand each time.

**Next step:** run it alone, for example in a test program of its own. Do not raise the limits, because they are what it is meant to check.

## Not seen, but possible: a device that stops joining blocks the others for an hour

This was found by reading the code. A host writes one copy at a time (`SnapshotDonor::answer` in `crates/frt-sync/src/snapshot.rs`). It frees the place only when the joining device asks once more after the last part, and this request is sent only once (`Space::go_on` in `crates/frt-store/src/outside.rs`). If it gets lost, or if the device is switched off in the middle, all others get "not now" until the copy has not been used for an hour (`COPY_IDLE_MS`), or until the store of the host starts again. The hour is there on purpose, so that a join can go on after a break.

**Next step:** if others wait, give up a copy that nobody has asked for in the last minute or so. The device that comes back then gets a new one. A test with two joining devices, of which the first one disappears, can show both.

## Not seen, but possible: two stores end before they hear of a connection

This was found by reading `crates/frt-net/src/links.rs`, and is noted there at `Links::speak_for`. If a connection begins while the store of a space is running, the service leaves the greeting to that store. If the store ends before it hears of the connection, nobody greets. Usually, the greeting of the other side makes up for it. If the same happens there at the same moment, both sides stay silent until somebody writes or the connection begins anew.

It was not the reason for any failure: 150 of 150 runs under load passed without a correction. A first try let the service greet for every store that had said nothing. It broke `messages_go_from_store_to_store_and_wake_up_one_that_sleeps`, where a store that says nothing new must stay silent, so it was taken out again.
