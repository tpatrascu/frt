# Implementation plan: mailbox server with relay

- **Specification:** [optional servers](../specs/frt_server.md), sections [2](../specs/frt_server.md#2-rules-for-both), [4](../specs/frt_server.md#4-server-for-the-mailbox) and [9](../specs/frt_server.md#9-operation), and step O1 of its [order of work](../specs/frt_server.md#10-order-of-work)
- **Depends on:** [Y3](sync_y3_plan.md#31-what-other-plans-can-build-on) (connections, broker, contacts) and [phase A of Y4](sync_y4_plan.md#5-a--passing-on-the-changes-of-others). Without that phase, a device drops every change that its author does not bring in person, so a mailbox would be useless. Phases A and B, the server alone, need neither
- **Overlaps:** phases C and D change `frt-net`, `frt-sync` and the sandbox of the sync service, so not at the same time as Y4
- **Database:** the latest `main` of `fdb`, on the server too
- **Results:** record them in `server_o1_results.md` in this directory
- **Decisions:** [D1 to D9](#4-decisions) were accepted on 2026-12-29, D5, D8 and D9 with changes, and D10 on 2027-01-01. D1, D2, D3, D5, D8 and D9 change or clarify what the spec says. D11 and D13 were accepted on 2027-01-02. Phase C does not have all of D11 yet, see [its results](server_o1_results.md#for-the-next-phases-c). **D12 is new since the audit of 2027-01-02, and not accepted yet.** It only concerns phase D
- **Waiting on you:** D12 before phase D, and for phase G a rented computer with a public address. `sudo` for the test network is allowed, as in Y3

## 1. Goal

Two people work together although their computers are never switched on at the same time, and although both are behind a router. The server in between can read nothing.

**Done when**

- Ana sends a change and switches off, then Bob switches on and has it. What exactly he has then depends on the home, see below,
- two devices behind different routers find each other, directly if possible, otherwise through the relay,
- a copy of the server's disk contains no readable text, no key of a person and no name of a person or space,
- a device of one team can neither find a space of another team nor open one, and nobody without a registered space can use the server at all, except that somebody with an invitation can reach the device that wrote it ([D12](#4-decisions)),
- the server can be switched off, lose everything, or lie, and no device ends up with wrong or missing data once it meets another device,
- all other tests pass without any server,
- every planted mistake of [phase F](#10-f--prove-that-it-holds) is found.

**What Bob has, depending on the home.** Only the home gives a change its place in the order ([sync](../specs/frt_sync.md)). In O1, the home is always a device:

| Home | Ana's change on Bob's device |
| --- | --- |
| Ana's device | Confirmed, visible |
| Bob's device | He gives it its number. Confirmed, visible |
| Eva's device, which is off | It is there, but **not visible** until Eva's device was on once. Then it comes from the mailbox, also if Ana and Eva are both off again |

So a team whose home is a laptop still waits for it. The server as home solves this, and that is O2. **I would show this in the interface** ("Waiting for Eva's laptop"), which `SpaceState.home` and `home_last_seen` of Y4 allow.

| Part of this step | Not part of it | Comes in |
| --- | --- | --- |
| Keeping encrypted messages until all have them, at most 30 days | Server as home, backups, recovery code | O2 |
| Relay, and learning the own public address | Large objects | O2, with [S5](store_s5_plan.md) |
| Accounts, limits, separate teams | Payment | Not planned |
| Entering and removing a server, per space | Moving to another one while people edit | O4 |
| Program, container, updates, monitoring | A server that can read | O3 |

| Phase | Content | Depends on |
| --- | --- | --- |
| **A** | Mailbox without a network: what is kept, for whom, how long | |
| **B** | Server program: connections, accounts, limits | A |
| **[B2](#61-b2--a-space-with-1000-devices)** | Changes reach 1,000 devices without 2,000 calls each | B |
| **C** | Devices use the mailbox | B2, Y4 A |
| **D** | Relay and public addresses | B |
| **E** | Operation: installing, updating, monitoring | B |
| **F** | Random runs, hostile servers and clients, planted mistakes | A to E |
| **G** | Measurements over the internet, and decision | F |

## 2. What was checked beforehand

I read `iroh` and `iroh-relay` 1.7.0 and ran two small programs with a relay and four devices, all on this computer, with direct connections switched off.

**The relay**

| Fact | Consequence |
| --- | --- |
| `iroh-relay` can be used as a library. It asks a function of ours for each device that connects | Only devices of registered spaces get in, and those with a pass ([D12](#4-decisions)). The function also sees one token that the device sends along |
| Two devices on the list: connected after 3.9 ms, 16 MB in 0.3 s. A device that is not on the list reached nobody in 6 s, and nobody reached it | Works |
| A device that is taken off the list keeps its connection. `clients().disconnect(key)` ends it at once, and it could not return | Do both when somebody is removed |
| **The relay does not separate teams.** A device of another team that was on the list too got a connection in 3.7 ms, because it knew the key | The spec asks for more than that. Three ways, see below |
| Limits: bytes per second and device exist. Limits for new connections exist as settings, but the documentation says that they do nothing | We count connections ourselves, before the relay sees them |
| **`http://` works without a certificate.** Contents are encrypted between the devices anyway. The keys of the devices are visible to whoever listens | Enough for a small computer in an office. A public server uses a certificate |

**Three ways to separate teams at the relay**

| | How | Result |
| --- | --- | --- |
| One relay for all registered devices | As above | Another team's device can knock if it knows the connection key, which is random and never shown. The device behind it refuses, because the certificate is missing ([Y3](sync_y3_plan.md#31-what-other-plans-can-build-on)) |
| One relay per team, chosen by a token | I built it: one port, and the token decides which `RelayService` gets the connection. Same team connected in 1.8 ms. Other team and wrong token: nothing in 5 s | **Real separation, but iroh has one token per address.** A person who is in two teams on the same server could only talk to one of them |
| Ask for each pair | iroh has no place for it. A small change in the library | The right one in the long run |

**Direct connections through a router**

| Fact | Consequence |
| --- | --- |
| A device has to know its address as seen from outside. iroh asks the relay for that, on **a second port (UDP 7842) that insists on a certificate** | That would mean two more things to set up for a small server |
| An endpoint can be told its address: `add_external_addr` | **Our server can simply say it,** because it sees the address of each device that is connected directly ([D3](#4-decisions)) |
| The [sandbox of Y3](sync_y3_plan.md#10-f--sandbox-and-broker) allows no TCP and no names. The relay needs both | A small extension: TCP only to the port of the server, and the broker looks up the name |

**The messages**

| Fact | Consequence |
| --- | --- |
| `Envelope`s are encrypted and signed, `OrderBatch`es are signed by the home. Any member may pass both on | The server needs to understand neither. It keeps numbered pieces of bytes |
| The headers of both can be read. Contacts, receipts and name cards are only signed, so names, keys of persons and addresses are readable | Each piece is encrypted once more as a whole, before `Put` ([D11](#4-decisions)) |
| The hidden name of a space (`space_tag`) changes with each epoch | The list has to be registered again whenever somebody leaves |
| A device that was off during such a change knows only the old name | The message with the new key must be found under the old one |
| `Have` says what a device lacks, but Y4 changes its contents | The mailbox gets calls of its own that do not depend on `Have` ([D1](#4-decisions)) |

**Not checked**

- Real routers. Whether an address that our server reports is enough for a direct connection. Phase D begins with this.
- Networks that block UDP completely.
- More than four devices. How many spaces fit on a small computer.
- 386 packages are in the tree of iroh with its relay. I have not read them.

## 3. Structure

```text
frt/crates/
  frt-box/                 new: the calls between device and server, and the rules
    src/message.rs         List, Put, Get, Done, ... Checked like every message
    src/seal.rs            encrypts a piece as a whole, and names its stream (phase C)
    src/shelf.rs           what is kept for whom, and when it goes. Pure, no clock, no disk
    src/account.rs         signed lists, limits. Pure
  frt-server/              new: the program
    src/main.rs            setup, code for the first start, settings
    src/disk.rs            keeps the shelf in fdb
    src/node.rs            iroh, connections, who may do what
    src/relay.rs           iroh-relay and its list
    src/watch.rs           numbers for monitoring
    server.service, Containerfile
  frt-net/src/mailbox.rs   the server as a partner of a device
  frt-sync/src/governance.rs   SetServer
  frt-sim/src/mailbox.rs   random runs, `--test mailbox`
```

```mermaid
sequenceDiagram
    participant A as Ana (home)
    participant M as Server
    participant B as Bob
    A->>M: Register(tag, list of keys), signed for the account
    A->>A: change, confirmed at once
    A->>M: Put(log of the space, 18, bytes)
    M->>M: saved
    M-->>A: Ok
    Note over A: switches off
    B->>M: List(tag, what I have)
    M-->>B: log: up to 18. Position 52
    B->>M: Get(log, from 18)
    M-->>B: bytes
    B->>B: check signatures, decrypt, save
    Note over B: stays connected
    M-->>B: News(position 53, log, 19, bytes)
    B->>B: check signatures, decrypt, save
    B->>M: Done(tag, position 53), at most every 30 s
    M->>M: all on the list have it: delete
```

### 3.1 The calls

A connection of its own (`ALPN frt/box/1`) from the device to the server. iroh proves both keys.

```text
CreateAccount(account_key, contact?) -> Ok | Refused | LimitReached
  // Only when open registration is enabled; per-IP rate limit and global cap apply

Register(list)                       -> Ok | Added | Refused | Outdated(number) | Unlisted | LimitReached
  // SpaceList { account, signers: [key and signature], tag, number, keys: [connection key], replaces: tag?, adds_only }
  // The account signs the first signer, each signer the next one, and the last one the list (D13)
  // With adds_only, nobody is taken off the list for the same tag

Hello(tag)                           -> Welcome(your address, limits) | Unknown
List(tag, have: [(stream, number)])  -> position, [(stream, first, last)]
Put(tag, stream, number, bytes)      -> Ok | Full | TooLarge
Get(tag, stream, from, max bytes)    -> [(number, bytes)]
Done(tag, position)                  -> Ok | Refused | Unknown
Pass(tag, hash, ends)                -> Ok | LimitReached | Unknown
  // For the relay, phase D. A device on the list lets in one that it has invited
event News(tag, position, [(stream, number, size, bytes?)])
event Behind(tag)                    // no more news of this tag until the next List
```

- **A position** counts the pieces that arrived under one tag. It says nothing about other teams. `Done` with it means: I have everything up to here, in all streams ([D10](#4-decisions)).

- **A stream is a random-looking name of 32 bytes,** computed from a key that only members have, and what it contains: the envelopes of one author, the log of one term, or the contacts and keys. The tag would not be enough as a key, because the server knows it and could try the names. So the server sees only which of the three kinds of keeping below it is.
- **Each piece is encrypted as a whole** before `Put`, also its header ([D11](#4-decisions)). What the server sees of it: tag, stream, number, size, time, and who brought it.
- **Three kinds of keeping:** numbered pieces (envelopes, log), only the newest (contacts, receipts, name cards), and pieces for one device (its new key after a change of members).
- **`Unknown`** is the answer for a wrong tag, a tag of another team, and one of which the device was removed.
- **Two different contents for the same number:** both are kept, at most three, each with the key of who brought it. The server cannot know which one is right. The devices can, because of the signature. So a hostile member cannot block a number.

## 4. Decisions

**D1 to D9 were accepted on 2026-12-29,** D10 on 2027-01-01, D11 and D13 on 2027-01-02. D12 is a proposal. Three were changed: D5 adds configurable open self-registration with tight limits, D8 evicts oldest numbered pieces instead of refusing new writes when full, and D9 logs connection metadata and IP addresses to disk with a 30-day default retention.

| # | Decision | Why | Otherwise |
| --- | --- | --- | --- |
| **D1** | **The server keeps numbered bytes and does not take part in the exchange.** `mailbox.rs` on the device translates | The server stays the same when the protocol between devices changes. It cannot make mistakes with contents that it does not know | A partner with `Have` and `Need`, as in the spec. Less code on the device, but the server has to be updated together with all devices |
| **D2** | **One relay for all registered devices.** Later one question per pair, if iroh accepts the change. I would offer it to them | A foreign device can knock, but only if it knows a secret key, and the door stays closed. A person can be in several teams | One relay per team. Works only for people who are in one team |
| **D3** | **Our server tells each device its public address.** No second port, no certificate needed for it | "One program, one folder, one port" stays nearly true: one number, for UDP and TCP | iroh's way, with port 7842 and a certificate |
| **D4** | **A certificate only for servers with a name.** With one, `Let's Encrypt` through iroh's relay. Without, `http` with the encryption that the devices have anyway | A computer in an office has no name | Always a certificate. Then nobody runs a server at home |
| **D5** | **Configurable registration: invite-only by default for self-hosted servers, with an open self-registration switch for hosted servers.** Open accounts get tight default limits, a per-IP signup rate limit, and a global cap. In both modes, the account key is computed from that of the owner **and** that of the server | Self-hosted boxes stay closed to strangers while a hosted service can allow open signup safely; two servers still cannot correlate the same customer | Always invite-only, or always open |
| **D6** | **`GovOp::SetServer`** enters a space's server: key, addresses, purpose. Only an owner can, and all members see it | As in the spec. A device contacts no server that is not in the log of one of its spaces, or in an invitation | |
| **D7** | **Mailbox first, then directly.** A device puts its messages there at once, and still connects to its partners | A change should not be lost because the lid is closed two seconds later | Only if somebody is offline. Saves traffic, and fails exactly when it matters |
| **D8** | **Kept for at most 30 days and 1 GB per space. At the 1 GB limit, evict the oldest numbered pieces (envelopes and log) first** while protecting latest-only metadata (contacts, receipts, name cards) and epoch-key wraps; per-device upload rate limits stop a hostile member from flushing the shelf. Devices that fall behind recover via [Y4](sync_y4_plan.md) | New edits keep flowing instead of wedging the mailbox when an offline device falls far behind; critical membership/key metadata stays intact | Return `Full` and refuse new pieces, or strict FIFO across all streams |
| **D9** | **Connection metadata and IP addresses are logged to disk for abuse handling and debugging,** stored separately from the mailbox database and auto-pruned after **30 days by default (configurable)**. Per-account daily counters are kept for 30 days | Enables abuse investigation and operational debugging while bounding retention and keeping connection logs out of mailbox storage | Keep addresses only in memory, or keep logs indefinitely |
| **D10** | **The server sends small pieces along with the news, and a device confirms all streams at once with a position,** at most every 30 s. Accepted on 2027-01-01 | With `Get` and `Done` for each change and device, 1,000 devices make 2,000 calls for one change. An account may make 500 per second, so that is one change every 4 s | Higher limits. Then the calls of one large team slow down all others |
| **D11** | **A device encrypts each piece as a whole before `Put`,** with a key made from the epoch key that belongs to the tag. Tag, stream and number are checked with it. The same piece always becomes the same bytes: the nonce is a keyed hash of stream, number and contents. Accepted on 2027-01-02 | Otherwise the disk would hold names, keys of persons and addresses of devices, and the headers of changes. Any member may bring a piece, so with a random nonce the server would keep two copies of the same one as two different contents. And it cannot pass off a piece as another one | Encrypt only contacts, receipts and name cards. Less work per change, but the headers still say who writes how much, and each new kind of message is one more that can be forgotten |
| **D12** | **An invitation lets one new device into the relay.** The pass is computed from the secret of the invitation, and the inviting device gives the server only its hash, with `Pass`. It counts for the first connection key that shows it, and ends when that key is on a list, when the invitation ends or is withdrawn, or after 7 days. Proposed on 2027-01-02 | The key of the new device is on no list before it has joined, and nobody can know it earlier. Without a pass, joining would only work in one local network, or with an open port. From the pass, nobody can compute the secret, so the server cannot join with it | The new device shows its key first, and the inviting person enters it. That is a second message between two people for each invitation |
| **D13** | **Every owner can sign the list of devices, and the key for it is replaced by itself when somebody is no longer an owner.** Decided on 2027-01-02 | At first, only the person who had entered the server could sign. If another owner removed somebody, the server helped nobody until a computer of the first person was on | A key of each owner on the server. Then it would know how many owners there are, and would have to be told of each change |

## 5. A — Mailbox without a network

1. **`shelf.rs`:** streams, numbers, sizes, who has what. Input: a call and the time. Output: an answer and changes for the disk.
2. **Deleting and eviction:** a piece goes when all keys on the list have said `Done`, or after 30 days. When a space reaches its 1 GB quota (or the account's storage limit), the shelf evicts the oldest numbered pieces (envelopes and log) first while protecting latest-only streams (contacts, receipts, name cards) and per-device epoch-key wraps. If a stream has lost its beginning, `List` says so with `first`, and the device knows that it needs another way.
3. **A new list for the same space** (`replaces`) moves nothing. The old tag stays readable for those who are on **both** lists, until they have collected their new key, at most 30 days. Whoever was removed gets `Unknown` for both, at once.
4. **Limits per account:** bytes, spaces, keys per space (1,000), pieces and bytes per device and hour (so one hostile member cannot rapidly flush the shelf). Per piece `MAX_MESSAGE_BYTES`.
5. **`Full`** is returned only if protected streams alone would exceed the quota (never evicting protected metadata or epoch-key wraps). Numbered streams evict their oldest pieces instead so new edits keep flowing.
   **Nobody can fill a space alone** (2027-01-02, d54b1a4 F-001). `Full` also comes if one device would have more than its share, so that the others can still store something:

   | Of a space | One device at most |
   | --- | --- |
   | Bytes in protected streams, also of the whole account | A quarter |
   | Streams | Half. The home of a large space brings a few for each member |

   Only keys for single devices can use the last quarter of the streams. A device that gets `Full` tries again later.
6. **Checks of messages** as in Y2: sizes before memory, no recursion, everything else refused.

**Exit check.** 100,000 random runs with up to 20 devices: a piece is never deleted before all have it, 30 days are over, or the 1 GB quota evicts oldest numbered pieces; protected metadata and epoch-key wraps are never evicted; nothing is ever readable for others, and the counted bytes are right. 1,000,000 damaged messages cause no crash.

## 6. B — The server program

1. **`disk.rs`:** three tables in fdb for the mailbox, plus a separate on-disk connection/IP log auto-pruned after the configured retention window (30 days by default, [D9](#4-decisions)). `Ok` is sent only after the commit. Puts that arrive together share one.
2. **First start:** creates the key of the server and shows a code: key, addresses, and a code for the first account. As text and as a QR code in the terminal.
3. **`frt-server account new|list|limit|remove`, plus `CreateAccount`:** invite-only by default (self-hosted); when `open_registration = true` (hosted), `CreateAccount` creates accounts with tight default limits subject to a per-IP signup rate limit and a global free-tier cap ([D5](#4-decisions)). Removing an account shows what will be deleted and asks.
4. **Who may do what:** `Register` only with the signature of an account. All else only with a connection key that is on the list of this tag. The check is one function, used by every call.
5. **Fair use:** traffic, requests and open connections per account with a bucket each. One account that uses all of its share does not slow down another by more than 10%.
6. **Sandbox:** the program locks itself after its start with a new `Profile::Server`: its folder, UDP and TCP, no programs, no other files. `frt-escape --server` tests it.
7. **Ends at any time.** Nothing is lost that was answered with `Ok`.

**Exit check.** Three processes on one computer: server, Ana, Bob, with a small test client. The server is killed 200 times while pieces arrive. Afterwards, every confirmed piece is there. A text search over its mailbox folder for names, titles and keys of persons finds nothing, and expired entries in the separate connection log are pruned automatically.

### 6.1 B2 — A space with 1,000 devices

Before C, because C builds on these calls. It changes `frt-box` and `frt-server`, and no device uses them yet.

**The problem.** For each change, each device calls `Get` and `Done`. And each piece has its own list of the devices that have it. With 1,000 devices, this list is written again for each `Done`, with 16 KB on average. Collecting the calls alone would not help, because one `Done` would then change the lists of hundreds of pieces.

| 1,000 devices, 10 changes of 1 KB per second | Today | With B2 |
| --- | --- | --- |
| Calls per second | 20,010 | About 45: 10 `Put` and 33 `Done` |
| Written for confirmations, per second | 160 MB, calculated | 33 short rows |
| Sent to the devices, per second | 10 MB | 10 MB, half of what an account may use |

1. **Measure first.** `tests/large_team.rs` gets 10 changes per second for 30 s, in a release build. Write down what today's code does: calls, refused calls, bytes written, and the time until a change is everywhere. If it already passes the exit check, B2 ends here.
2. **Positions.** Each piece gets the next position of its tag. Today's `insert_seq` counts over all accounts, and would show one team how busy the others are. So it stays inside the server.
3. **`News` with contents.** Pieces up to 16 KB are in it, larger ones only with their size, and the device fetches them with `Get`.
   - Each connection gets the pieces of a tag in the order of their positions, beginning after its `List`. No position is left out silently.
   - The author gets only the position of their own piece, without the bytes. Otherwise they could confirm a position although an older piece of somebody else is still on the way.
   - The bytes are read once and shared by all connections, not copied 1,000 times.
   - The traffic counts for the account, and a quarter of what it may send at once stays free for calls. If the rest is used up, the news wait, and the connections take turns. They never come without bytes instead: then each device would fetch each piece with its own call, just when there is too much to do already.
   - Each space waits on its own. A device that is also in another team gets the news of that one at once.
   - If more than 1,000 pieces or 1 MB wait for a connection, the space with the most of it gets no more news until the next `List`. So the memory per connection stays limited.
4. **`Done` with a position.** The server remembers one number per tag and device, in a table of its own, and no longer a list per piece. A piece can go when the smallest number of all keys on the list has reached it. One `Done` can be the last one for a million pieces, so the server deletes them in portions of 100, with the calls of others in between. Pieces for one device wait only for that one.
   - A position above the newest one is refused.
   - A device never saves positions. Each connection begins with `List`, so a server that was set back to an old state does no harm.
   - A second content for the same number has a position of its own. So a `Done` for the first one never deletes the second one.
5. **When a device confirms:** every 30 s if there is something new, and before it ends the connection. Each device picks at random when its 30 s begin, so the calls are spread evenly. If a `Done` is lost, the piece stays longer, and nobody gets it twice, because `List` leaves out what the device has.
6. **The limits stay:** 500 calls and 20 MB per second for an account.

**Exit check.**

- 1,000 devices behind one address and 10 changes of 1 KB per second for 30 s, in a release build: each change is on all devices within 1 s, no call is refused, and at most 60 calls per second.
- A second account is at most 10% slower, measured as in `tests/fair_use.rs`.
- With changes of 4 KB, which is twice the traffic of the account, they come later, but there are still at most 60 calls per second, and none is refused.
- After the last `Done`, the server has no pieces left.
- The 100,000 random runs of A pass with the new rules. New in them: connections end between `News` and `Done`, pieces for one device, second contents, and a server that is set back.
- The 200 `SIGKILL`s of B pass, and no confirmed piece is missing for a device that has not confirmed it.
- The damaged messages of A, with the new calls.

## 7. C — Devices use the mailbox

1. **`SetServer`** in the log, and the calls `SetServer(space, code)`, `RemoveServer(space)` and `ServerState(space)` in the broker for [U2](ui_u2_plan.md). `ServerState`: reachable, used storage, last contact.
2. **`links.rs`** gets the server as a partner that does not count as one of the six. One connection for all spaces on the same server. It ends after 5 minutes without news if the computer is running on its battery, and then every 15 minutes a short one.
3. **`mailbox.rs`** puts own envelopes, carried ones, and the log if this device is the home. Everything else only if `List` shows that it is missing, after a random pause. So 1,000 devices do not all bring the same piece. There is only one way to `Put`, and it encrypts ([D11](#4-decisions)). After `Get` or `News`, a piece that cannot be decrypted is dropped like one with a wrong signature. It keeps to the rules of [B2](#61-b2--a-space-with-1000-devices) for `List`, `News` and `Done`: a position is confirmed only after everything up to it is saved, or was refused for good.
4. **What comes from the mailbox** goes through the same checks as from a member that passes something on. The server is nobody: it has no role, and a wrong piece counts against no member.
5. **A new epoch:** the owner's device puts the sealed keys under the old tag, encrypted as a whole with the old epoch key like everything there, registers the new list, and only then uses the new tag.
6. **Invitations** contain the server: its key and addresses. The new device can reach the inviting one through the relay with the pass of [D12](#4-decisions), as soon as phase D is there. Joining still needs a member's device that is online, because the server has no copy of the whole space ([O2](../specs/frt_server.md#10-order-of-work)).
7. **Removing the server:** the owner's entry reaches everybody directly or through it, then its data is deleted. If it cannot be reached, it deletes everything by itself after 30 days.

**Exit check.** The three rows of the table in [section 1](#1-goal), each with real stores. Bob is removed while he is off: he gets nothing more. Eva was off at the same time: she gets the new key from the mailbox and everything after it. A space without a server never contacts one, which a test checks by counting packets.

The text search of phase B again, now with real devices that have names, contacts, receipts and name cards, and share spaces with a name: in a copy of the mailbox folder there is no name of a person or space, no title, no key of a person or device and no address. Only connection keys are there, because the server needs them. Both as raw bytes and as text. To see that the search works, it must find names, keys and addresses if `mailbox.rs` leaves out the encryption. Two devices that bring the same piece make the same bytes, and the server keeps one.

## 8. D — Relay and public addresses

1. **Begin with the open question** ([section 2](#2-what-was-checked-beforehand)): two devices behind two routers in network namespaces, one server outside. Is the address from `Welcome` enough for a direct connection? If not, iroh's own way with port 7842.
2. **Who gets in:** connection keys on any registered list, and a device with a pass ([D12](#4-decisions)). A changed list also ends open connections, and so does the end of a pass if the key is on no list.
   - The new device sends the pass as the token that iroh has for each relay. So it can only use one pass per server at a time. A second invitation from the same server waits until the first one is done, and then needs no pass any more, because the key is on a list.
   - The relay cannot limit whom the new device talks to, just as between teams ([D2](#4-decisions)). But it only knows the connection key from its invitation, and all other devices would refuse it, because it has no certificate for their spaces.
   - It can use nothing but the relay. The calls for the mailbox still answer `Unknown`, so it does not learn its public address and stays on the relay until it has joined.
   - Its traffic counts for the account of the inviting device. At most 100 passes are open per account. They are saved, so an invitation also works after a restart of the server.
   - Pairing a second computer of the same person goes without the relay, as today, because that computer does not know any server yet. It then joins with invitations, and these have a pass.
3. **Limits** per device from `iroh-relay`, plus our own per account, and 50 new connections per second and address, so that 1,000 devices behind one router are back within 30 s.
4. **Sandbox of the sync service:** TCP only to ports that the broker has named for the servers of this user. Names are looked up by the broker, which hands over addresses. `frt-escape --sync` gets the new cases.
5. **iroh's own servers** are never used. The test of Y3 that searches for `presets::N0` stays, and one more counts all addresses that are contacted.
6. **Without UDP,** everything goes through the relay, also the mailbox, because the server is a device of its own relay.

**Exit check.** In the test network: both behind a simple router, connected directly. Both behind a router that gives out a new port each time: through the relay. UDP blocked: through the relay. The server switched off: existing direct connections remain. A device that is on no list: nothing.

Eva joins with an invitation while both are behind a router that gives out a new port each time, and her key is on no list. Then she is on the list, and the pass is gone. Without a pass, with a wrong one, with one that has ended or was withdrawn, and with one that another key has used: nothing.

## 9. E — Operation

1. **Three ways to install:** one program, a `systemd` service with `DynamicUser` and a folder of its own, and a container file. A page of documentation with a small computer at the office and a rented one.
2. **Settings** in one file with eight entries: folder, port, name, limits, contact, monitoring port, registration mode (invite-only default / open registration with tight limits), and connection-log retention (30 days default). Everything else has a default.
3. **Updating:** stop, replace, start. Devices reconnect after random pauses of up to 30 s, so not all at once.
4. **Monitoring** on a local port in the usual text format (Prometheus): devices, spaces, bytes, oldest piece, refused calls. Numbers per account only as a number, never a name.
5. **Backup:** not needed, and the documentation says why. If the disk is lost, a new server with a new key is entered, and the devices bring what is missing.
6. **A page for users** about what a server can see and retain: keys of devices, times, amounts, IP addresses and connection metadata (logged to disk for the configured retention period, 30 days by default), and who shares a space with whom.

**Exit check.** On an empty computer, or a new container, from the download to the first change that went through it in less than 10 minutes, only with the page of documentation. An update while 100 test devices are writing loses nothing.

## 10. F — Prove that it holds

1. **Random runs (`--test mailbox`):** 2 to 8 real stores, a server in the same process, a clock under our control. Devices go on and off, meet or never meet, members leave, the server is entered, removed, full, restarted, set back to an old state, or loses everything. Rules: the rules of Y2 to Y4 still hold, and whenever the home has been on after the author, everybody who then switches on has the change, without meeting anybody. 20,000 runs.
2. **The same runs without a server** have the same results at the end, only later.
3. **Hostile servers:** drops pieces, repeats old ones, mixes spaces, invents pieces, says `Ok` and saves nothing, gives a wrong public address, sends 10 GB. No device has wrong data. As soon as two devices meet, nothing is missing.
4. **Hostile clients:**

   | Attempt | Result |
   | --- | --- |
   | Guesses tags, or uses one of another team | `Unknown`, in the same time as for one that does not exist |
   | Was removed and comes back with the old tag | `Unknown` |
   | Puts rubbish under numbers of others | Kept next to the right one, and ignored by all devices |
   | Says `Done` for others | Counts only for its own key |
   | Says `Done` for a position that does not exist yet | Refused |
   | Fills the storage of its space | Evicts only the oldest numbered pieces of this space; protected metadata and epoch-key wraps remain; per-device upload rate limits stop rapid flushing; other accounts unaffected |
   | Floods open self-registration (`CreateAccount`) | Blocked by per-IP signup rate limit and global cap; returns `Refused` when invite-only |
   | 10,000 connections | Limit per address and account |
   | Passes on the pass of an invitation, or uses it again after joining | Only the first connection key gets in, and only until it is on a list |
   | Registers passes for strangers, to give them a relay | At most 100 are open per account, each for one device and at most 7 days. The traffic counts for this account |
   | Uses the relay as a tunnel to a device of another account | Possible if both want it. Counts for both accounts |
   | Registers a list with foreign keys | They notice nothing. It only costs the account |
   | An old list with a smaller number | `Refused` |

5. **Planted mistakes,** each in a copy of its own, plus an unchanged one:

   | # | Mistake |
   | --- | --- |
   | 1 | Say `Ok` before the commit |
   | 2 | Delete after the first `Done` |
   | 3 | Count `Done` of a removed device as missing, forever |
   | 4 | Answer differently for foreign and unknown tags |
   | 5 | Let a removed device read the old tag |
   | 6 | Leave open relay connections alone when the list changes |
   | 7 | Keep only the first content for a number |
   | 8 | Take a piece from the mailbox without checking its signature |
   | 9 | Use the new tag before the list is registered |
   | 10 | Write the key of the author into the name of a stream |
   | 11 | Treat the server as a member |
   | 12 | Accept an older list |
   | 13 | Show `Confirmed` because the server has it |
   | 14 | Contact a server for a space that has none |
   | 15 | Fail to prune expired IP connection logs, or write IPs into mailbox tables |
   | 16 | All devices bring the same piece |
   | 17 | Evict protected metadata or epoch-key wraps instead of oldest numbered pieces at the 1 GB limit |
   | 18 | Leave out a position in `News` without saying so |
   | 19 | Confirm a position before everything up to it is saved |
   | 20 | Count positions over all teams |

**Exit check.** All runs and tests pass, all 20 mistakes are found, and the unchanged copy has none. The random runs of Y2 to Y4 still pass.

## 11. G — Measure and decide

On a small rented computer (2 processors, 4 GB) and two networks at different places. Load comes from a program that imitates many devices. First on this computer, over loopback.

| | The design has to change before O2 if |
| --- | --- |
| Change on Ana's device until it is visible on Bob's, both on, through the mailbox | More than 0.5 s plus the way |
| Bob switches on after a day with 1,000 changes, until all are there | More than 5 s |
| Direct connections between two ordinary home networks | Fewer than 7 of 10 attempts at different places |
| The test of [B2](#61-b2--a-space-with-1000-devices) with 1,000 devices, against the small computer | A change needs more than 1 s to all devices, or a call is refused |
| Connected devices on the small computer, idle | Fewer than 10,000 |
| Pieces per second, saved | Fewer than 2,000 |
| Memory per connected device | More than 100 KB |
| A second account while the first uses everything it may, and while 1,000 devices get 10 changes per second | More than 10% slower |
| Storage of a space with 1,000 devices, 10 changes per second, 30 days | More than its limit of 1 GB |
| Wakeups of an idle laptop per minute with a server, on battery | More than twice as many as without |

Then write `server_o1_results.md` and correct the specs: [servers](../specs/frt_server.md) (4: calls instead of `Have`, relay between teams, configurable open/invite registration, eviction of oldest numbered pieces, what Bob has. 9: ports, connection-log retention), [synchronization](../specs/frt_sync.md) (`SetServer`, new epoch) and [sandbox](../specs/frt_sandbox.md#4-profiles).

## 12. Checks for every phase

```sh
cargo update fdb
cargo fmt --all -- --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
cargo run --locked --release -p frt-sim -- --test world --runs 2000       # without a server, as before
cargo run --locked --release -p frt-sim -- --test mailbox --runs 2000     # from C
```

- **Tests never contact a computer outside,** and never use iroh's public servers. Only phase G does, with your server.
- `frt-sync` and `frt-store` must not depend on `frt-box`. `cargo tree` checks this, as proof that a server is optional.
- Each phase leaves everything passing and is one commit.

## 13. Main risks

| Risk | Where it shows | Response |
| --- | --- | --- |
| People expect that Bob sees everything, and the home is a closed laptop | After O1 | Say so in the interface, suggest a computer that is usually on (Y4 has `suggested_home`), and do O2 soon |
| Direct connections fail with the address from our server | D | iroh's way with a certificate. Otherwise the relay, which costs traffic |
| Devices get a change twice, directly and with the news | B2, C | At most 10 MB per second for a team of 1,000. If that is too much in G, a device can ask for news without bytes |
| A new version of iroh changes the relay | Later | Fixed to one version, all of it in `relay.rs` and `node.rs` |
| 386 packages on a computer that is reachable from everywhere | B | Sandbox, no secrets on the server except its own key, `cargo audit` before each release |
| Whoever runs the server for many teams has legal duties (connection data, abuse) | Before offering it | [D9](#4-decisions) bounds disk connection-log retention (30 days default, configurable) and keeps it separate from mailbox data. The rest is not a technical question, so ask somebody who knows |
| Encryption and hidden names of our own | F | The [review by a specialist](../specs/frt_sync.md#4-keys) includes the mailbox |
