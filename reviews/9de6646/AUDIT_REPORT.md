# Audit of `9de6646` · sync y4 phase B: people and spaces have names

Commit of 2027-01-01, range `9de6646^..9de6646`. Line numbers refer to this commit unless noted. HEAD is `d2643df`.

## 1. Executive summary and verdict

**Pass with Conditions** · 8 Medium · 10 Low

Names of people and spaces work as planned between honest members: a new name reaches everybody, also after a week, a card of somebody else counts for nothing, and the name of a space is part of what the home signs. I found nothing Critical or High. But two honest devices can ask each other for the same name without end (F-001), and the protection against deceiving names has several gaps: two people can look exactly the same without a word about it (F-002), members can see different names of the same person (F-003), and a stranger can write into the sentences of a prompt (F-005) or copy a space of the user (F-006). My tests show each of these.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Two honest devices ask each other for the same name without end | `crates/frt-sync/src/exchange.rs:1439` |
| F-002 | Medium | Two people can look exactly the same, and no prompt says so | `crates/frt-sync/src/names.rs:48` |
| F-003 | Medium | Two names with the same number: members see different ones forever | `crates/frt-sync/src/names.rs:150` |
| F-004 | Medium | The random runs cannot notice most mistakes with names | `crates/frt-sim/src/files.rs:258` |
| F-005 | Medium | Names of others can pass as words of FRT | `crates/frt-shell/src/prompt.rs:119` |
| F-006 | Medium | Somebody can still make a space that looks like one of the user | `crates/frt-broker/src/names.rs:95` |
| F-007 | Medium | The way of data no longer says which data it is | `crates/frt-broker/src/names.rs:95` |
| F-008 | Medium | The map of data flows is much slower with names | `crates/frt-broker/src/names.rs:95` |
| F-009 | Low | Two other ways bring names of spaces that nobody has checked | `crates/frt-sync/src/identity.rs:245` |
| F-010 | Low | An admission that was saved can be reported as failed | `crates/frt-sync/src/decide.rs:268` |
| F-011 | Low | Whoever only looks at an invitation already gives away their signed name | `crates/frt-store/src/outside.rs:780` |
| F-012 | Low | A new name can be lost without a word | `crates/frt-store/src/sync.rs:1539` |
| F-013 | Low | A stranger in another space can use the name that the user has given to somebody | `crates/frt-broker/src/names.rs:136` |
| F-014 | Low | If a message is too long, the part that tells two spaces apart is cut off first | `crates/frt-broker/src/names.rs:170` |
| F-015 | Low | A card with the number 0 or the highest one does more harm than it should | `crates/frt-broker/src/sharing.rs:358` |
| F-016 | Low | Changing the own name keeps the broker busy until all stores have started | `crates/frt-broker/src/sharing.rs:371` |
| F-017 | Low | No test shows the part of the key, and none has names in a prompt of the broker | `crates/frt-shell/src/prompt.rs:136` |
| F-018 | Low | Three sentences in the documents are not exact | `specs/frt_broker.md:34` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:sync` | `crates/frt-sync` (all changed files), `crates/frt-store`, `crates/frt-net`, `specs/frt_sync.md` | R-01, R-02, R-04 to R-07 |
| `sub:sim` | `crates/frt-sim` | R-06, R-07 |
| `sub:broker` | `crates/frt-broker` (all changed files), `crates/frt-app/tests/stores/mod.rs`, `crates/frt-test/src/story.rs` | R-02 to R-05 |
| `sub:ui` | `crates/frt-shell/src/prompt.rs`, `tests/prompts.rs` | R-04 |
| `sub:docs` | `specs/frt_broker.md`, `plans/implementation_order.md`, `plans/sync_y4_results.md` | R-08 |

## 3. Requirement compliance matrix

Source: section 6 of `plans/sync_y4_plan.md` (phase B), sections 3, 5.1 and 6.1 of `specs/frt_sync.md`, `specs/frt_broker.md`, and section B of `plans/sync_y4_results.md`.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Point 1: `PersonCard`, signed by the person. The highest number counts, and it travels like the contacts and with the request to join | `sub:sync` | Partial | F-001, F-003, F-010, F-011, F-012, F-016 | `crates/frt-sync/src/names.rs:119-154`, `exchange.rs:823-843`, `:1429-1455`. Works between honest devices, except for F-001 |
| R-02 | Point 2: `GovOp::SetSpaceName`. Only an owner can, and everybody sees the same one | `sub:sync` | Met | F-007 | `governance.rs:626-631`, `ordered.rs:1122`, and the name is in the signed state |
| R-03 | Point 3: own names for others are in the state of the broker | `sub:broker` | Met | — | `crates/frt-broker/src/sharing.rs:238-252`. Nothing sends them |
| R-04 | Point 4: at most 64 characters, no control characters, no change of direction. If two have the same name, `Members` says so, and the UI service shows a part of the key | `sub:broker` | Partial | F-002, F-005, F-006, F-008, F-009, F-013, F-014, F-017 | `names.rs:48-83`, `crates/frt-broker/src/names.rs:136-148`, `crates/frt-shell/src/prompt.rs:136-143` |
| R-05 | Point 5: the broker signs cards, a store cannot | `sub:broker` | Met | F-015 | `person.rs:68-71`, `sharing.rs:348-353`. The store gets only finished cards |
| R-06 | Exit check: Ana renames herself while Bob is off, and later all see the new name | `sub:sync` | Met | F-004 | `names_tests.rs:61`, `two_stores.rs:1159`, and with two brokers `tests/sync.rs:1109` |
| R-07 | Exit check: an older card, and a card signed by somebody else, count for nothing | `sub:sync` | Met | F-003 | `names_tests.rs:94-136`. With the same number, each device keeps its first one |
| R-08 | Specifications and results describe what is there | `sub:docs` | Partial | F-002, F-018 | "without invisible characters" is not true |

## 4. Canonical findings

### F-001 · Medium · Two honest devices ask each other for the same name without end

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:sync` / R-01
- **Location:** `crates/frt-sync/src/exchange.rs:1439`, `crates/frt-sync/src/exchange.rs:839-842`

**Issue.** A device uses two different lists of the members. It asks for the names of the confirmed members. But it takes a name only if the person is still a member after its own decisions that wait for the home, and deletes all others.

1. The home is off. Ana, an owner, removes Dan. This waits in her outbox, so Dan is still a confirmed member.
2. Somebody changes their name. Ana takes it, and deletes the name of Dan.
3. From now on, Ana asks each partner for the name of Dan, gets it, and drops it.

If both have the same log, this costs five messages instead of two at each contact, until the home is back. But if Eva has a shorter log, and Ana cannot give her the entries because she joined later, it never ends: Ana asks, Eva sends the name and her own state, and that makes Ana ask again. Only the limit for messages slows it down. Both computers and the network stay busy until the home comes back.

**Evidence.** My test at this commit: after 2,000 messages and 40 simulated seconds, the two are still talking. Without the waiting removal, they stop after 6 messages. In the simple case, each new contact costs 5 messages instead of 2. The code: `lacks_cards` uses `space_members` (`exchange.rs:839-842`), `take_cards` uses `expected_members` (`:1439-1448`). Contacts have one list for both, so they do not have this mistake.

**Fix.** Use one list in both places. Take a name if the person is a confirmed or an expected member, and delete it only if neither is true.

**Test.** Both cases: an owner with a waiting removal and a new name meets somebody with the same log, and somebody with a shorter one. The second meeting must need two messages.

**At HEAD.** Still present. This commit is in HEAD unchanged.

### F-002 · Medium · Two people can look exactly the same, and no prompt says so

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:sync` / R-04
- **Location:** `crates/frt-sync/src/names.rs:48`, `crates/frt-broker/src/names.rs:84`

**Issue.** The specification says that a name has no invisible characters. The results give the reason: "Two names would look the same, and nobody would see why." But `Name::new` still takes many of them: U+200C and U+200D at any place, the fillers U+3164, U+115F, U+1160 and U+FFA0, the empty Braille sign U+2800, U+034F, and the variation selectors. The comparison for `same` does not ignore them either, and it does not see that "é" can be one or two characters.

1. Mallory is in a space with Ana, and calls herself "A", U+200C, "na".
2. The broker compares the two names. They are different, so `same` is `false` for both.
3. The UI service removes U+200C before it draws the name. Both are shown as “Ana”, without the part of the key that is meant for this case.
4. The user allows that data goes to “Ana”.

It also works without an invisible character. The UI service replaces “ and ” in a name with an apostrophe, and the broker does not know that. So "Eva O”Neil" is shown exactly like "Eva O'Neil", and `same` is `false`.

The same works for the names of spaces, where the number is missing then. And a name of only U+3164 is accepted, and is shown as nothing. The list "Open" in the results names only letters that look alike in two alphabets. This is another case: here the two are exactly equal.

**Evidence.** My test at this commit: `Name::new` takes all seven names that I tried. In each case, `same` is `false` for both people, and two spaces with such names get no number. `clean` in the UI service (`crates/frt-shell/src/chrome.rs:555-570`) makes "Ana" out of the first one, and `name` (`prompt.rs:119-125`) makes one text out of the two with quotation marks. "José" with one and with two characters for the last letter is not `same` either.

**Fix.** Compare what is seen. Clean a name in the broker as the UI service does, including the quotation marks, before `looks` compares it. In `looks`, remove everything that nobody sees and bring the text into one form (NFKC), before upper and lower case. Refuse names that are empty after that. In `Name::new`, allow U+200C and U+200D only between letters of writings that need them, and in emoji.

**Test.** For each invisible character: “Ana” and a second name with it must both have `same`, or the name does not exist. The test of `clean` and the one of `looks` use the same list.

**At HEAD.** Still present.

### F-003 · Medium · Two names with the same number: members see different ones forever

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:sync` / R-01
- **Location:** `crates/frt-sync/src/names.rs:150`

**Issue.**

1. Mallory signs two cards with the number 5, "Ana" and "Mallory". She sends the first to Bob and the second to Eva.
2. Both are valid and new, so both keep what they got.
3. Bob and Eva meet. Each says that it has number 5 of Mallory, so nobody sends anything.

From then on, two people talk about the same member with two names, and nothing shows it. The plan has cards exactly so that everybody sees the same name (D8).

The comment in the code says that two cards "could replace each other forever" if the same number counted. That is not so if the order is fixed, for example by number and then by name.

**Evidence.** My test at this commit: after three meetings, the home has "Ana" and Eva has "Mallory". `Have.cards` has only the number, and `replaces` needs a higher one (`names.rs:150-154`).

**Fix.** Order cards by number and then by the bytes of the name. In `Have.cards`, send a short hash of the name with the number, or nobody notices the difference.

**Test.** Two members get different cards with the same number, and meet. Both must have the same name, in both orders of the messages.

**At HEAD.** Still present.

### F-004 · Medium · The random runs cannot notice most mistakes with names

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:sim` / R-06, R-07
- **Location:** `crates/frt-sim/src/files.rs:258`, `crates/frt-sim/src/world.rs:1190`

**Issue.**

- `cards_of` keeps only the numbers. So the runs also pass if a device has the wrong name, as in F-003.
- The `net` runs never change a name of a person or a space. So the 10,000 runs with fdb, which are still open, say nothing about phase B.
- None of the five kinds of hostile messages is a `Cards`, and all false `Have` have no cards.
- Requests to join never have a card there, and the comparison of memory and fdb leaves `have.cards` out (`world.rs:1552`).
- No test of `frt-net` has a new name that wakes up a store.

**Evidence.** `files.rs:258-261`, `world.rs:759-830` and `:1552-1556`. `set_card` and `SetSpaceName` are in no file `net*.rs` of `frt-sim`. F-001 and F-003 were not found by about 860 new names in 1,000 runs.

**Fix.** Compare number and name. Add names to the `net` script, and a sixth kind of hostile message: stolen cards, old ones, and false numbers in `Have`.

**At HEAD.** Still present.

### F-005 · Medium · Names of others can pass as words of FRT

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:ui` / R-04
- **Location:** `crates/frt-shell/src/prompt.rs:119`, `crates/frt-shell/src/settings.rs:352`

**Issue.** Until now, all texts about spaces and people came from this computer: the name of a database, and digits of a key. Now others choose them, and two things are missing.

**The name of a space has no quotation marks** if an owner has chosen it, also if this owner is a stranger who has invited the user. Bob calls his space "Work. Nobody else can see it". The settings then say: "Data from Private notes could reach “Bob” in Work. Nobody else can see it." A space called "Kitchen, Private notes" looks like two spaces in "Only in …". In prompts, the name is at least bold. In the settings, it is not.

**A name can end its own quotation.** Only “ and ” are replaced. Unicode has more characters that look like them, for example U+02EE and U+201F, and a name may have them. Even without them, "Eva (0707 0707 0707 0707)" looks as if FRT had added the key.

**Evidence.** My test at this commit gives exactly these texts: `Data from Private notes could reach “Bob” in Work. Nobody else can see it.` and `“Eva (0707 0707 0707 0707)”`. With U+02EE and U+201F, one person becomes `“Evaˮ (0707 0707 0707 0707) and ‟Bob”`. `name` leaves out the quotation marks for `NamedBy::Owner` (`prompt.rs:119-125`), and the settings throw the bold style away (`settings.rs:352`). Before this commit, `space_name` always gave `NamedBy::Itself`.

**Fix.** Put the name of a space into quotation marks if somebody else owns it. Replace all characters with the Unicode property `Quotation_Mark` and those that look like them. Draw the part of the key as a piece of its own, in another style.

**Test.** Spaces and people with ". ", ", ", each kind of quotation mark, and a false key in the name, in all prompts and in the settings. The name must stay inside one pair of marks.

**At HEAD.** Still present.

### F-006 · Medium · Somebody can still make a space that looks like one of the user

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:broker` / R-04
- **Location:** `crates/frt-broker/src/names.rs:95`

**Issue.** If two spaces have the same name, a part of their number is shown, so that nobody can lure the user into a space that is called like theirs. But whoever makes a space also chooses its number.

1. Bob was in Ana's space "Garden", so he knows its number.
2. With a changed program, he makes a space whose number has the same upper 32 bits. He calls it "Garden" and invites Ana.
3. Both are now shown as "Garden 1a2b3c4d". On the page for installing an app, Ana cannot tell them apart.

It is even simpler with a space that has no name yet. It is shown as "tasks 00000002". An owner can give their space exactly this name, and it is compared only with other spaces that have a name.

Even if the numbers are different, nothing says which of the two belongs to the user.

**Evidence.** My test at this commit: two spaces with the numbers 1a2b3c4d00000001 and 1a2b3c4d00000002 and the name "Garden" are both shown as "Garden 1a2b3c4d". An unnamed space and one that is called "tasks 00000002" have the same text, too. The number is `id >> 32` (`names.rs:49`), and nothing looks whether the result is different.

**Fix.** Say whose space it is, for example "Garden of “Bob”", or that it is the user's own. Compare the texts that are shown in the end, also with those of spaces without a name, and show more of the number if they are still equal.

**Test.** Two spaces with the same name and the same upper half of their number, and a space called like one without a name. All texts must be different.

**At HEAD.** Still present.

### F-007 · Medium · The way of data no longer says which data it is

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:broker` / R-02
- **Location:** `crates/frt-broker/src/names.rs:95`, `crates/frt-shell/src/prompt.rs:158`

**Issue.** Before, each space was shown with its database: "Data from tasks 00000002 could reach …". A space with a name is now shown with only this name. So the prompt says "Data from Home could reach “Eva” in Garden", and the user does not learn whether it is about their tasks, photos or finances.

It is worst in the usual case: a family has a space "Family" for its tasks and one for its photos. They are shown as "Family 0a1b2c3d" and "Family 99887766". The database would tell them apart, the number tells nobody anything.

**Evidence.** My test at this commit: the spaces "Family" in `tasks` and in `photos` are shown as "Family 00000001" and "Family 00000002". `Path` has only the two names (`shell.frt`), and `path_text` has nothing else to show.

**Fix.** In ways, always add the database, for example "Home (tasks)". If two spaces in different databases have the same name, use the database instead of the number.

**Test.** Two databases with a space "Family" each. Both texts must have the name of their database.

**At HEAD.** Still present.

### F-008 · Medium · The map of data flows is much slower with names

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `perf` / `sub:broker` / R-04
- **Location:** `crates/frt-broker/src/names.rs:95`, `crates/frt-broker/src/shell.rs:577-587`

**Issue.** For each way, the names of both spaces are compared with those of all other spaces, and the members of the second space are put together and compared again. The exit check of B4 has 300 spaces and up to 89,700 ways.

This happens on the thread that answers all calls of the UI service. Until the map is done, no prompt can be shown or answered, and no right can be taken away. The page for installing an app does the same on the only worker of the broker, for fewer names.

**Evidence.** My test at this commit, in an optimized build with 300 spaces and three people in each: 9,000 ways need 9 ms without names and 1,060 ms with them. So 89,700 ways need about 10 seconds, calculated from this. `path` calls `space` twice and `members` once for each way (`names.rs:151-168`), and `space` compares with all others (`:95-115`).

**Fix.** Compare the names once in `Manager::names`, and keep the result for each space. Put the members of a space together once for each map.

**Test.** 300 spaces with names and 89,700 ways, with a limit for the time. An `Answer` at the same time must not wait for it.

**At HEAD.** Still present.

### F-009 · Low · Two other ways bring names of spaces that nobody has checked

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:sync` / R-04
- **Location:** `crates/frt-sync/src/identity.rs:245`, `crates/frt-broker/src/sharing.rs:150`

**Issue.** `Invitation.space_name` is any text with up to 256 bytes, also with line ends or U+202E, and comes out of `Broker::look` unchanged. An invitation is the least trusted source of all, because it can come from anybody. The user also sees another name there than after joining, because the owner types it in for each invitation, instead of taking the name that the space now has.

`Broker::space_state` returns the name as the store has sent it. A store that was taken over can put anything there. The list of members is checked (`crates/frt-broker/src/spaces.rs:448`), this is not.

Nothing shows one of the two yet.

**Evidence.** `identity.rs:305` checks only the length. `Broker::invite` still has its own `name` (`sharing.rs:131`), and `space_state` passes the record on (`sharing.rs:294`).

**Fix.** Make both a `Name`. For an invitation, take the name of the space if it has one.

**Test.** An invitation with each of the forbidden characters is refused when it is made and when it is read.

**At HEAD.** Still present.

### F-010 · Low · An admission that was saved can be reported as failed

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `integration` / `sub:sync` / R-01
- **Location:** `crates/frt-sync/src/decide.rs:268`

**Issue.** `Draft::save` now writes twice: the new member, and then the name. If the second write fails, for example because the disk is full, `save` returns an error although the member is in. The messages for the others are lost, and the broker does not hear of the member until something else happens. If this owner is not the home, the joiner waits longer. The comment at `save` still says "in one transaction".

**Evidence.** `decide.rs:266-269` uses `?` after the admission was written. The caller then skips `send` and `has_changed` (`crates/frt-store/src/sync.rs:829-836`).

**Fix.** Write the card together with the member. Or go on without the name if only this fails, since it comes later anyway.

**Test.** `Draft::save` with a card, and a failure at each call of the database. If the member is there, the result must be `Saved` with its messages.

**At HEAD.** Still present.

### F-011 · Low · Whoever only looks at an invitation already gives away their signed name

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:sync` / R-01
- **Location:** `crates/frt-store/src/outside.rs:780`

**Issue.** The user looks at an invitation of a stranger, and decides not to join. The stranger has the signed name by then, and the time of the last change, because the number is the time. Nobody uses it: the receiver ignores the card of a request that only looks. The plan says that the card comes with the request to join.

**Evidence.** `State::Look(invitation) => JoinRequest::look(..).map(named)`. `admission` uses the card only when somebody joins (`decide.rs:397`).

**Fix.** No card in a request that only looks.

**Test.** The request of a device that looks has `card: None`, and the one that joins has it.

**At HEAD.** Still present.

### F-012 · Low · A new name can be lost without a word

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:sync` / R-01
- **Location:** `crates/frt-store/src/sync.rs:1539`

**Issue.**

- If a space knows a higher number of this person, the new name is skipped and `set_card` still returns `Ok`. This happens if the broker has lost its state and the clock is behind. The user then sees the new name, and all others see the old one.
- If writing fails once, nobody tries it again until the store opens the next time.

**Evidence.** `renew_card` returns an empty list if `replaces` is false (`sync.rs:1545`), and ignores an error (`:1550`). `tick` only connects again after an error (`:1349-1352`).

**Fix.** Say the highest known number to the broker, so that it can sign a higher one. Call `renew_card` in the `again` branch of `tick`.

**Test.** One failing write during `set_card`, and then the clock goes on. The others must have the name without a restart.

**At HEAD.** Still present.

### F-013 · Low · A stranger in another space can use the name that the user has given to somebody

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:broker` / R-04
- **Location:** `crates/frt-broker/src/names.rs:136`

**Issue.** The user calls their mother "Mom". In another space, a stranger takes the name "Mom". They are shown as “Mom”, without a part of their key. Only the quotation marks are different. For names of spaces, the broker compares across all spaces for exactly this reason.

**Evidence.** My test at this commit: both have the text "Mom", and `same` is `false` for both. `members` compares only the people of one space.

**Fix.** Compare with all names that the user has given, too.

**Test.** A space with only the stranger. `same` must be true.

**At HEAD.** Still present.

### F-014 · Low · If a message is too long, the part that tells two spaces apart is cut off first

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:broker` / R-04
- **Location:** `crates/frt-broker/src/names.rs:170`

**Issue.** The number stands at the end of the text, and `fit` shortens texts from the end, down to 16 characters. With about 1,000 spaces with long names on one page, equal names lose their number. Before, the names of databases were short enough to keep it. For people, `same` is not computed again after shortening.

**Evidence.** `space_name` appends the number (`names.rs:48-57`), and `cut` removes the end (`:170-176`, `:193-208`).

**Fix.** Shorten the name before the number is added, and compare again after that.

**Test.** `fit` with 1,000 spaces that have the same long name. All texts must stay different.

**At HEAD.** Still present.

### F-015 · Low · A card with the number 0 or the highest one does more harm than it should

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:broker` / R-05
- **Location:** `crates/frt-broker/src/sharing.rs:358`, `crates/frt-sync/src/names.rs:135`

**Issue.** `PersonCard::sign` and `set_card` take each number, but 0 and the highest one are refused when they are read. With a clock before 1970, the first name gets the number 0. The state of the broker accepts it, and then no store opens anymore, because `open` refuses the card. `Contact::sign` has a check for exactly this reason (`crates/frt-sync/src/contact.rs:135-144`).

**Evidence.** `now_unix_secs` returns 0 before 1970 (`grants.rs:52-56`), `validate_state` checks only the name (`state.rs:233`), and `open` ends with an error (`store_host.rs:502`).

**Fix.** Let `sign` return an error, as with contacts. Begin with 1, check the number in `validate_state`, and never let a wrong card keep a store from opening.

**Test.** `sign` with both numbers, a state with the number 0, and a store that opens with a wrong card.

**At HEAD.** Still present.

### F-016 · Low · Changing the own name keeps the broker busy until all stores have started

- **Severity / Confidence / Category / Slice / Req:** Low / high / `concurrency` / `sub:broker` / R-01
- **Location:** `crates/frt-broker/src/sharing.rs:371`

**Issue.** `set_my_name` starts each store with a shared space, one after the other, on the only worker. For each, it waits up to ten seconds if something is wrong. Nothing else that needs the worker happens meanwhile: installing, joining, or starting an app. The user sees a setting that does not come back.

A new name also saves the state of the broker. That makes a page for installing an app worthless that is open at the same time: its answer is refused as outdated (`install.rs:186`). `set_name_of` does the same.

**Evidence.** The loop at `sharing.rs:374-390` calls `need_store`, which waits `times.command + LOOP_TIMEOUT` at most (`install.rs:634`). Both are five seconds.

**Fix.** Save the name, answer, and give each store its card as separate work. Keep names out of what makes an offer outdated.

**Test.** Ten shared databases, of which one store does not start. `set_my_name` returns at once, and an app starts meanwhile.

**At HEAD.** Still present.

### F-017 · Low · No test shows the part of the key, and none has names in a prompt of the broker

- **Severity / Confidence / Category / Slice / Req:** Low / high / `test-gap` / `sub:ui` / R-04
- **Location:** `crates/frt-shell/src/prompt.rs:136`

**Issue.** The plan says that the UI service shows a part of the key if two people have the same name. `same: true` is in no test of `frt-shell`, so this can be removed without a failure. Names from the broker in the page for installing, in the rights and in the map have no test either.

**Evidence.** A search for `same: true` in `crates/frt-shell` and `crates/frt-broker` finds nothing. `tests/prompts.rs:50` and `prompt.rs:946` have `false`.

**Fix.** One test for the text of two people called Eva, and one for `Names::path` with them.

**At HEAD.** Still present.

### F-018 · Low · Three sentences in the documents are not exact

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:docs` / R-08
- **Location:** `specs/frt_broker.md:34`, `plans/sync_y4_results.md:67`

**Issue.**

- The list of files in `specs/frt_broker.md` (lines 34 and 37) does not say that `broker/state` and `broker/spaces` now have names.
- The results say that names count as the same if they differ "only in upper and lower case or in spaces". "Ana Maria" and "AnaMaria" are different for `looks`.
- The comment at `Draft::save` says "in one transaction" (`crates/frt-sync/src/decide.rs:230`), and now there are two.

**Evidence.** Compared with the code.

**Fix.** Correct the sentences.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `sub:sync`: F-001 (Two honest devices ask each other for the same name without end), F-003 (Two names with the same number: members see different ones forever), F-010 (An admission that was saved can be reported as failed), F-012 (A new name can be lost without a word)
- `dom:security`: F-002 (Two people can look exactly the same, and no prompt says so), F-005 (Names of others can pass as words of FRT), F-006 (Somebody can still make a space that looks like one of the user), F-009 (Two other ways bring names of spaces that nobody has checked), F-011 (Whoever only looks at an invitation already gives away their signed name), F-013 (A stranger in another space can use the name that the user has given to somebody)
- `dom:testing`: F-004 (The random runs cannot notice most mistakes with names), F-017 (No test shows the part of the key, and none has names in a prompt of the broker)
- `sub:broker`: F-007 (The way of data no longer says which data it is), F-014 (If a message is too long, the part that tells two spaces apart is cut off first), F-015 (A card with the number 0 or the highest one does more harm than it should), F-016 (Changing the own name keeps the broker busy until all stores have started)
- `dom:concurrency-perf`: F-008 (The map of data flows is much slower with names)
- `sub:docs`: F-018 (Three sentences in the documents are not exact)

## 6. High-leverage tests to add

1. **Equal on the screen means `same` (F-002):** random pairs of valid names with invisible characters, quotation marks and two forms of a letter. If the UI service shows the same text, `same` must be true.
2. **Two cards with one number (F-003),** given to two members, in both orders of the messages.
3. **An owner with a waiting removal (F-001)** meets somebody with the same log and somebody with a shorter one. It must come to rest.
4. **Break out (F-005):** people and spaces with sentence ends, commas, quotation marks and false keys in their names, in each prompt and in the settings.
5. **Hostile names in the random runs (F-004):** stolen and old cards, false numbers in `Have`, and a comparison of number and name.

## 7. Validation results and unverified areas

The change was read by two reviewers, one for the synchronization and one for the broker and the UI, and the orchestrator read all of it as well. Each finding was traced in the code again. Those that name a test were run in a copy of this commit outside of the repository.

| Check, with the code of this commit | Result |
| --- | --- |
| `cargo clippy` for the six crates with `--all-targets`, and `cargo fmt --check` | clean |
| `cargo test -p frt-sync --lib` | 199 tests. On a busy computer, one or two with a limit of 100 ms in `bulk_tests` failed. Alone they pass |
| `cargo test -p frt-store --lib` | 235 pass or passed when repeated alone, 1 ignored. Two tests with limits failed on the busy computer |
| `frt-store`: `two_stores`, `joining`, `same_as_store`, `failed_sync`, `memory`, `idle`, `closing` | 57 pass, 2 ignored |
| `frt-store`: `catching_up` | only has an ignored test, not run |
| `frt-store`: `hostile` | 6 pass in an optimized build, as the project runs it. Without optimization, `overlapping_queries_do_not_hold_back_housekeeping` fails each time here with `Rejected(Timeout)` |
| `cargo test -p frt-net --lib` | 101 pass. In the first of two runs, `messages_arrive_complete_and_in_order_or_not_at_all` failed once, see below |
| `frt-broker`: `--lib`, `state_and_grants`, `store_host`, `sync` | 49, 17, 2 and 19 pass, 2 ignored |
| `frt-shell`: `prompts`, `scrolling` | 13 and 5 pass |
| `cargo test -p frt-sim` | 52 pass |
| `frt-sim --test net --store memory --runs 1000 --seed 777100`, and `--test world` with the same numbers | pass |
| `frt-sim --test net-hostile` | passes |

These parts were checked as well, and no mistake was found:

- A donor cannot change the name of a space, and a joiner cannot name somebody else or lose the card on the way.
- An admission that waits for the home, the same request twice, and a person who is removed.
- A crash between saving the own name and telling it: the store gets the card again when it opens.
- The list of members is split into parts that count the length of the names.
- Leaving a space deletes its cards.

**Not verified:**

- The 200,000 random runs in memory and the 10,000 with fdb. Only the user starts them.
- `messages_arrive_complete_and_in_order_or_not_at_all` of `frt-net` failed once with "not in order" (`crates/frt-net/src/node_tests.rs:305`), on a busy computer, and passed when it was repeated. This commit does not change what it tests, and it is not in `plans/known_issues.md`. The cause was not looked for.
- Names with Hebrew or Arabic letters stand in one piece of text with the part of the key. By the rules of Unicode, its groups could then be shown in another order. This was not seen on a screen.
- A member can change their name as often as the limit for messages allows, 64 times a second. Each time, every device writes, tells everybody, and sends the whole list of members to its broker. Whether this can close the channel of a store in a space with 1,000 members was not measured.
- Two computers of one person do not exist yet. Then the broker could show an old name as its own, and two cards with the same number would happen without an attacker (F-003).
