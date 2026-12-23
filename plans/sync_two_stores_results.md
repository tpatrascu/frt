# Results: synchronization between two stores

Belongs to the [plan](sync_two_stores_plan.md). Each phase adds a section.

## A — Changes, and the rules in memory

**Done** on 2026-12-23, without fdb. The dependency on fdb comes with phase B.

| Exit check | Result |
| --- | --- |
| `apply_change` and the reference agree on every row and result | 300,000 runs with 4.0 million changes, no difference. 100,000 runs took 14 s |
| Every change decodes to itself | Checked for each of these changes |
| Altered and random bytes never crash the decoder | Three byte strings per change, 12 million in total |
| The decoder never reserves more than the limit | Checked with a counting allocator for all these bytes: no single reservation above 4 MB, and at most six times the length of the input in total |
| Two byte strings never decode to the same change | Whatever the decoder accepts must encode to the same bytes again |

The changes of a run collide often. In the first 1.35 million, 55 % applied. Each of the nine reasons why a change does not apply came up at least 10,000 times. The program fails if one of them becomes rare.

**Planted mistakes.** This belongs to phase F, but I tried 14 in advance, each in a copy of the code. The random runs found 13 within 1,000 runs, among them numbers 9 and 15 of the plan. They cannot find a decoder that accepts a column twice, because such a change still has one encoding. A unit test finds it.

### Decided while building

| Decision | Reason |
| --- | --- |
| **The encoding follows the IPC document literally,** with a length in front of each record | One set of rules. The price is 6 bytes per value and 4 per record. Setting one 64-bit number in a row whose key is two such numbers takes 84 bytes. Phase G measures whether that matters |
| **A change has at most 10,000 steps,** not 10,000 different rows | Each step changes one row, so the limit for rows holds too, and memory for steps is limited |
| **4 MB means 4,000,000 bytes** of the encoded change | |
| **The limit of 4,064 bytes is checked once for the tables,** not for each row: the longest possible values of all indexable columns must fit together | No row can break it, so there is no further reason for refusing a change. A zero byte takes two bytes in an index, so all texts of a table that can be in an index may have about 2,000 bytes together. Other texts are marked as not indexable |
| **The form of a change is checked when it is made or decoded,** its values when it is applied | A value of the wrong type is a result that all devices note. An unknown column is a malformed message |
| Not allowed in a change: `expect` or `add` in an insert, `set` or `add` in a delete, a column in both `set` and `add`, key columns outside `key` | None of them has a clear meaning |
| Columns that an insert leaves out become `NULL` | Shared tables have no default values so far |
| Results contain the first reason, in a fixed order | The comparison with the reference is stricter that way |

### Open for the next phases

- **B:** `Tx` has only `get`, `unique_owner` and `write` for rows. Outbox, log and numbers are added with their tables.
- **B:** Arrays are missing. fdb has them, and `samples` should contain every column type. Either they are added, or shared tables do not allow them.
- **C:** Nothing checks yet that all steps of a change belong to the space of its log. [Synchronization](../specs/frt_sync.md#63-every-device) requires it, but the list in phase A does not contain it.
