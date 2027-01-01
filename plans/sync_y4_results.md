# Results: passing on changes, names, and large spaces

Belongs to the [plan](sync_y4_plan.md). Each phase adds a section.

## A — Passing on changes of others

**Built** on 2027-01-01 with fdb `f0f6a3f`. A change now reaches the home through anybody who meets its author first and the home later.

| Exit check | Result |
| --- | --- |
| Ana never meets Bob, the home. Eva meets her, then him, then her again, and the change is confirmed | Yes, with sessions and with real stores that end in between (`a_change_reaches_the_home_through_somebody_who_meets_both`) |
| The same in random runs | Yes, in short ones. A third of them end in a line, in which everybody meets only the next one. **The 200,000 runs are open** |
| Changed, repeated and invented envelopes change nothing | Yes, for carriers and for the home |

### What there is now

- **`carry.rs` and `frt_carried`:** envelopes of others, until their changes are in the log. They are kept as they came, with the signature of their author.
- **One `Changes` message can have envelopes of several authors.** Each author is checked alone. If one of them sent something invalid, the others still count.
- **`Session::lost`** replaces `disconnect` where a partner goes away. If that was the home, the others hear what it does not have yet.
- **`FloodGuard::check_author`:** new changes count for their author too, whoever brings them.

### Different from the plan

| Decision | Why |
| --- | --- |
| A device that carries changes opens the envelopes to check them. The plan said that it does not | Otherwise a member could fill the 16 MB of an author with garbage that the home refuses, and honest devices would bring it |
| A removal, and what its author did after it, is not carried | The home needs the new key, and only the author gives it to the home. Changes behind the removal cannot be ordered before it |
| Beyond the limits, a change goes only to the home and not to all partners | Nobody else could do more with it than this device |
| Others hear of new changes only if the home is not connected | Usually the home is there, and then each change would be sent several times for nothing |
| The same question goes to the same partner once a second at most | Two devices that both lack something could ask each other forever, if their questions overtook the answers |

### Found by the random runs

- **A partner that was overtaken stayed without the newest key.** Device 3 got its entries from device 4, and then the next key from somebody else. It had never understood what 4 said at first, so it used a tag that 4 could not recognize, and 4 ignored it until the next contact. Now a device remembers from any message which epoch its partner knows, and whoever lacks the key of its own epoch asks for it. The run is a test now: `a_partner_that_was_overtaken_gets_the_key`. With only the home as a partner, this could not happen.
- **A test of hostile services depended on its seeds.** It looked at stores that still had something to announce. This has its own commit.

### Open

- The 200,000 runs in memory and the 10,000 with fdb (`--test net`). Only the user starts them.
- Nothing limits how many devices carry the same change. With six partners for each device ([phase C](sync_y4_plan.md)), this has to be measured.

### Verification (A)

| Check | Result |
| --- | --- |
| All tests of the workspace except `frt-cli`, in 112 programs | Pass. The time-limited ones ran one after the other on a quiet computer. One test needed a change: `many_own_changes_wait_for_more_entries` expected that own changes stay open while the home cannot be reached, and now others bring them there. The test now loses them on the way |
| `frt-cli` | Pass: 20 tests in 7 programs |
| Short random runs: `world` 3 × 1,000, `net` 500 + 1,000 in memory and 60 with fdb, `links` 2,000, `fdb` 220, and both with hostile members | Pass. About 590 changes in 1,000 runs reached the home through others |
| Clippy for all targets, formatting, planted mistakes | Clean, and 50 of 50 mistakes still fit the code |

## B — Names of people and spaces

**Built** on 2027-01-01 with fdb `f0f6a3f`. People choose their own name, an owner names a space, and each user can call others what they want.

| Exit check | Result |
| --- | --- |
| Ana renames herself while Bob is off for a week. Later, all see the new name | Yes, with sessions (`everybody_sees_a_new_name_later`), with stores (`a_new_name_reaches_everybody_and_survives_a_restart`) and with two brokers (`a_person_renames_herself_while_the_other_one_is_off`) |
| An older card does not replace a newer one | Yes. With the same number, the one that was there first stays |
| A card signed by another person is dropped | Yes, and so is one with a changed name, or of somebody who is not a member |

### What there is now

- **`names.rs`:** `Name` can only be a good name, and `PersonCard` is signed by its person. `Session::set_card` takes only the card of the own person.
- **`GovOp::SetSpaceName`:** the name is part of the state that the home signs, so whoever gives a copy cannot change it.
- **`Store::set_card`** puts the card into all spaces, also into those that begin later. `SyncEvent::Members` brings the names.
- **For the UI service:** `Broker::set_my_name`, `set_space_name`, `set_name_of`, `member_names` and `space_name`. The prompts and the map of data flows use the names already.
- **`PersonName.same`** in `shell.frt` says that somebody else in the space has the same name. Names count as the same if they differ only in upper and lower case or in spaces.

### Different from the plan

| Decision | Why |
| --- | --- |
| No line ends and no invisible characters either | Two names would look the same, and nobody would see why |
| The number of a card is the time, not a count | A broker that has lost its state would begin at 1 again, and nobody would believe the new name |
| If two spaces on the computer have the same name, a part of their number is shown | Anybody can invite the user to a space that is called like one of theirs. In a prompt, they could choose the wrong one |
| A new name starts the stores that have shared spaces | Otherwise others would hear of it only when the user opens the app the next time |

### Open

- The 200,000 runs in memory and the 10,000 with fdb (`--test net`). Only the user starts them.
- **Names that only look the same:** a Cyrillic `а` instead of a Latin `a` is another name here. Names that people give themselves are therefore in quotation marks.
- Entering and showing names is [built in phase G of U2](ui_u2_results.md#g--status-invitations-names-pairing).

### Verification (B)

| Check | Result |
| --- | --- |
| All tests of the workspace, in 120 programs | Pass. Three `bulk_tests` of `frt-sync`, which depend on the speed of the computer, failed next to other programs and pass alone |
| Short random runs: `world` 8 × 1,000, `net` 2 × 500 in memory and 40 with fdb, `links` 2,000, `fdb` 120, and both with hostile members | Pass. In 1,000 runs, people chose about 860 new names, and the space got about 450 |
| Clippy for all targets, formatting, planted mistakes | Clean, and 50 of 50 mistakes still fit the code |

At first, the renames took the place of other events in `world`. Then "blocked changes applied in the end" happened only about 100 times in 1,000 runs, which is the limit, and some runs failed for that reason. Now the renames come in addition, and it happens about 120 times, as in phase A.
