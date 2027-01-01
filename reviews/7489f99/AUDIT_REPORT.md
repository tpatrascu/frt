# Audit of `7489f99` · plans, specs: server o1 phase B2, so that changes reach 1,000 devices

Commit of 2027-01-01, range `7489f99^..7489f99`. Line numbers refer to this commit unless noted. HEAD is `7489f99`.

## 1. Executive summary and verdict

**Pass with Conditions** · 2 Medium · 2 Low

The new phase B2 solves the right problem, its numbers are right, and the plan and the specification agree with each other. Two parts of the design do not hold as written. If an account has used up its traffic, the news come without their contents, and that brings back exactly the flood of calls that B2 removes (F-001). And nothing says that the counter of the positions has to survive when all pieces are deleted (F-002). Both are cheap to correct now, before B2 is built.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | When the traffic is used up, the flood of calls comes back | `plans/server_o1_plan.md:231` |
| F-002 | Medium | Nothing says that the counter of the positions survives | `plans/server_o1_plan.md:226` |
| F-003 | Low | How a device learns that something was left out | `plans/server_o1_plan.md:232` |
| F-004 | Low | D10 is not part of the table of decisions | `plans/server_o1_plan.md:188` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:plan` | `plans/server_o1_plan.md` (+59 −11), `plans/implementation_order.md`, `plans/server_o1_results.md`, `specs/frt_server.md` | R-01 to R-05 |

## 3. Requirement compliance matrix

Source: `plans/server_o1_plan.md` at this commit, `specs/frt_server.md`, and the message of the commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | A change in a space with 1,000 devices needs few calls | `sub:plan` | Partial | F-001 | 43 calls per second instead of 20,010. Calculated again: 10 `Put`, and 1,000 `Done` in 30 s |
| R-02 | A device confirms everything up to a position, and no piece is lost by that | `sub:plan` | Partial | F-002, F-003 | section 6.1, points 2 to 4 |
| R-03 | The limits of an account stay | `sub:plan` | Met | F-001 | section 6.1, point 6. 10 MB per second are half of `bytes_per_sec` |
| R-04 | D10, three planted mistakes and a measurement in G | `sub:plan` | Met | F-004 | mistakes 18 to 20 and the new row in section 11 |
| R-05 | Specification, results and order of work agree with the plan | `sub:plan` | Met | — | compared sentence by sentence |

## 4. Canonical findings

### F-001 · Medium · When the traffic is used up, the flood of calls comes back

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:plan` / R-01, R-03
- **Location:** `plans/server_o1_plan.md:231`

**Issue.** The plan says: if the share of the account is used up, `News` comes without bytes. Then each device has to fetch the piece with `Get`.

1. A space has 1,000 connected devices, and somebody writes 10 changes of 3 KB per second. That is 30 MB per second for all devices, and the account may use 20.
2. The news for about a third of the changes come without contents.
3. For each of them, 999 devices call `Get`. That is more than 3,000 calls per second, and the account may make 500. So most of them are refused and tried again.
4. The answers need the same traffic, which is used up already.

So the system becomes worse exactly when it is overloaded. One piece of 16 KB for 1,000 devices is already 16 MB, so two of them in a second are enough to begin this.

**Evidence.** Section 6.1, point 3 and point 6. In today's code, a call is refused if the account has no traffic left, also if the call itself is small (`crates/frt-server/src/fair.rs:338-365`).

**Fix.** Do not change to another way under load. Let the news wait until the account has traffic again, in their order. They are numbered and limited to 1,000 for each connection anyway. Leave out the bytes only for pieces that are larger than 16 KB.

**Test.** Add to the exit check: 10 changes of 4 KB per second for 30 s. The changes may come later, but the number of calls must stay below 60 per second.

**At HEAD.** Still present. B2 is not built yet.

### F-002 · Medium · Nothing says that the counter of the positions survives

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:plan` / R-02
- **Location:** `plans/server_o1_plan.md:226`

**Issue.** A device confirms with a position, and a piece goes when all have confirmed a position that is at least as high. The server remembers one number for each device. But the plan does not say where the newest position itself is kept. Today's counter is read from the pieces that are still there.

1. All 1,000 devices have confirmed position 500, so the server has no pieces left. The exit check asks for exactly this.
2. The server restarts. If the counter comes from the pieces, it begins with 1 again. The confirmed numbers are in a table of their own and still say 500.
3. Ana brings a change, and it gets position 1. All have already confirmed 500, so it is deleted at once. Bob, who is off, never gets it from the server.

The same happens without a restart of all devices if the last pieces were deleted after 30 days or for lack of space.

**Evidence.** `Shelf` computes `next_insert_seq` from the stored pieces when it starts (`crates/frt-box/src/shelf.rs:550`). None of the 20 planted mistakes is this one, and the exit check has no restart of an empty server.

**Fix.** Write into point 2: the newest position of each tag is saved with the tag, in the same transaction as the piece. When a server was set back, positions above the newest one are ignored. Add it as a planted mistake.

**Test.** Confirm everything, restart the server, bring a piece, and restart again. A device that was off must get it.

**At HEAD.** Still present. B2 is not built yet.

### F-003 · Low · How a device learns that something was left out

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:plan` / R-02
- **Location:** `plans/server_o1_plan.md:232`

**Issue.** Two rules fit together badly. "No position is left out silently", but whoever falls behind by more than 1,000 pieces "gets no more news until the next `List`". The calls in section 3.1 have no message that says so. Such a device would wait, and believe that there is nothing new.

Pieces for one device also have a position. All others then see a hole, and have to know that there is nothing for them. After a change of members in a space with 1,000 devices, there are up to 1,000 such pieces, one for each device. If each is announced to everybody, that is a million entries.

**Evidence.** Section 6.1, points 3 and 4, and the calls in section 3.1. Planted mistake 18 expects that leaving out a position is said, but not how.

**Fix.** Let `News` always mean "this is everything up to position P", also with an empty list, so that holes need no entries of their own. Add a flag "ask with `List`".

**Test.** A connection that reads nothing for 2,000 pieces and then goes on, and a change of members with 1,000 devices.

**At HEAD.** Still present. B2 is not built yet.

### F-004 · Low · D10 is not part of the table of decisions

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:plan` / R-04
- **Location:** `plans/server_o1_plan.md:188`

**Issue.** There is an empty line between D9 and D10. In Markdown it ends the table, so D10 is shown as a line of text with vertical bars.

**Evidence.** Line 187 is empty.

**Fix.** Delete the empty line.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

Nothing.

**Tier 2: optional and polish (Medium, Low)**

- `dom:architecture`: F-001 (When the traffic is used up, the flood of calls comes back), F-002 (Nothing says that the counter of the positions survives), F-003 (How a device learns that something was left out)
- `sub:plan`: F-004 (D10 is not part of the table of decisions)

## 6. High-leverage tests to add

1. **Overload (F-001):** changes that need twice the traffic of the account. The number of calls must not grow.
2. **An empty server that restarts (F-002).**
3. **Falling behind by more than 1,000 pieces (F-003),** and then going on without a new connection.

## 7. Validation results and unverified areas

This commit was audited directly by the orchestrator. It changes only documents, so nothing was built. The plan was compared with the code of `frt-box` and `frt-server` at this commit, and all its numbers were calculated again. 20,010 calls, 160 MB, 33 confirmations and 10 MB per second are right, and so is "one change every 4 s".

**Not verified:**

- The decision D10 is marked as accepted on 2027-01-01. Who accepted it cannot be seen in the repository.
- The measurement in G about storage can be answered by calculation already: 10 changes of 1 KB per second are 26 GB in 30 days. In a space with 1,000 devices, somebody is nearly always away for longer than a day, and nothing is deleted until then. So the limit of 1 GB is reached after about 28 hours. This row is older than this commit.
