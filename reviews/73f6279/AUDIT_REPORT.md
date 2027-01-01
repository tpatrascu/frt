# Audit of `73f6279` · ipc implement phase B: interface language, canonical hash, Rust codegen and decoder fuzzing

Commit of 2026-12-25, range `73f6279^..73f6279`. Line numbers refer to this commit unless noted. "Today" and HEAD mean `d656ee4`, so later corrections are not considered.

## 1. Executive summary and verdict

**Pass with Conditions** · 14 Medium, 7 Low

The commit adds `frt-ipc-gen` (a parser, a checker, a BLAKE3 hash and a generator for Rust code), seven test interfaces, the traits that connect generated clients with a channel, and a random test of the decoders. The core works as planned: versions, defaults and cycles are checked, the codecs are canonical, and the client encodes completely before it sends. There is no Critical or High defect.

The weak point is a set of definitions that the checker accepts although the result is wrong. A new case at the end of an inline sum moves the whole method to the new version (F-005), and a record as the first case of an inline sum loses its content (F-006). Recursive types with handles and interfaces with only events give code that does not compile (F-008, F-009). The generated server side cannot see the version of its client (F-007) and cannot pause a stream (F-010).

The random test proves less than it claims: it leaves out many decoders (F-001), counts valid inputs as accepted random ones (F-002), and never sees the inputs that break its limit for memory (F-003). Almost all findings are still open today. F-005 and F-007 have no effect yet, because every real interface still has version 1.

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | The random test leaves out many decoders, also those for messages from apps | `crates/frt-sim/src/ipc.rs:310` |
| F-002 | Medium | Valid inputs count as accepted random ones, so a check can never fail | `crates/frt-sim/src/ipc.rs:248` |
| F-003 | Medium | The memory check never sees the inputs that break its limit | `crates/frt-sim/src/ipc.rs:236` |
| F-004 | Medium | No test sends newer data from a newer server to an older client | `crates/frt-sim/tests/ipc_codegen.rs:224` |
| F-005 | Medium | `@since` after a new case of an inline sum moves the whole method | `crates/frt-ipc-gen/src/parse.rs:536` |
| F-006 | Medium | A record as the first case of an inline sum loses its content | `crates/frt-ipc-gen/src/parse.rs:658` |
| F-007 | Medium | The service cannot see the client's version, and newer replies fail as `Internal` | `crates/frt-ipc-gen/src/emit.rs:1161` |
| F-008 | Medium | Recursive types with handles generate code that does not compile | `crates/frt-ipc-gen/src/emit.rs:1484` |
| F-009 | Medium | An interface with only events generates code that does not compile | `crates/frt-ipc-gen/src/emit.rs:494` |
| F-010 | Medium | A generated stream method cannot wait for credit, so long streams break off | `crates/frt-ipc-gen/src/emit.rs:1175` |
| F-011 | Medium | After a malformed reply, the client reports `Closed` but the channel stays open | `crates/frt-ipc-gen/src/emit.rs:1081` |
| F-012 | Medium | The broker fixture is not a mirror, and the connector's stream cannot be written | `crates/frt-ipc-gen/fixtures/broker.frt:1` |
| F-013 | Medium | A `Bundle` can never carry a column with children, and the checker is silent | `crates/frt-ipc-gen/fixtures/live_group.frt:16` |
| F-014 | Medium | A small hostile definition exhausts the memory or the stack of its reader | `crates/frt-ipc-gen/src/check.rs:1236` |
| F-015 | Low | A typed stream hides how many bytes an item used | `crates/frt-ipc/src/transport.rs:70` |
| F-016 | Low | Names that the checker accepts give invalid Rust code | `crates/frt-ipc-gen/src/emit.rs:1801` |
| F-017 | Low | The hash ignores the name of a result, and its test misses more | `crates/frt-ipc-gen/src/parse.rs:652` |
| F-018 | Low | One message can reserve far more memory than its own size | `crates/frt-ipc-gen/src/emit.rs:1740` |
| F-019 | Low | A default on a field of the first version is accepted and has no effect | `crates/frt-ipc-gen/src/check.rs:480` |
| F-020 | Low | A type shared by two interfaces can silently become incompatible with released versions | `crates/frt-ipc-gen/src/check.rs:246` |
| F-021 | Low | The generator is three times as long as planned, partly through repetition | `crates/frt-ipc-gen/src/emit.rs:1160` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:frt-ipc-gen` | `crates/frt-ipc-gen/Cargo.toml` (9)<br>`crates/frt-ipc-gen/fixtures/broker.frt` (26)<br>`crates/frt-ipc-gen/fixtures/connector.frt` (24)<br>`crates/frt-ipc-gen/fixtures/database.frt` (64)<br>`crates/frt-ipc-gen/fixtures/live_group.frt` (60)<br>`crates/frt-ipc-gen/fixtures/sample_v1.frt` (18)<br>`crates/frt-ipc-gen/fixtures/sample_v2.frt` (24)<br>`crates/frt-ipc-gen/fixtures/sample_v3.frt` (28)<br>`crates/frt-ipc-gen/src/ast.rs` (240)<br>`crates/frt-ipc-gen/src/check.rs` (1330)<br>`crates/frt-ipc-gen/src/emit.rs` (1841)<br>`crates/frt-ipc-gen/src/hash.rs` (294)<br>`crates/frt-ipc-gen/src/lib.rs` (197)<br>`crates/frt-ipc-gen/src/parse.rs` (824) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15, R-16 |
| `sub:frt-sim+glue+frt-ipc` | `crates/frt-sim/Cargo.toml` (4)<br>`crates/frt-sim/build.rs` (26)<br>`crates/frt-sim/src/ipc.rs` (786)<br>`crates/frt-sim/src/ipc_fixtures.rs` (29)<br>`crates/frt-sim/src/main.rs` (13)<br>`crates/frt-sim/tests/ipc_codegen.rs` (705)<br>`Cargo.toml` (10)<br>`crates/frt-ipc/src/lib.rs` (2)<br>`crates/frt-ipc/src/transport.rs` (88) | R-01, R-02, R-03, R-04, R-05, R-06, R-07, R-08, R-09, R-10, R-11, R-12, R-13, R-14, R-15, R-16 |
| `sub:deps` (low risk) | `Cargo.lock` (9) | claims and pins |

## 3. Requirement compliance matrix

Source: plans/ipc_plan.md, section "6. B — Interface definition language, code generator and versioning", as of 73f6279^.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Create `crates/frt-ipc-gen` (usable from `build.rs` and later directly by the broker). Keep parser, validator, hasher and emitter small and free of proc-macro complexity (~1,000–1,500 lines). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-014, F-021 | The crate exists and is callable from `build.rs` and as a library (`crates/frt-ipc-gen/src/lib.rs:58-92`). It has 4,726 lines instead of 1,000 to 1,500, and it is not ready for definitions from a package |
| R-02 | (step 2) Top-level `record`, `union`, and `interface Name @version { ... }`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | `crates/frt-ipc-gen/src/parse.rs:401-456`, `crates/frt-ipc-gen/src/parse.rs:502-526` |
| R-03 | (step 2) Methods `Name(args) -> ReturnType [@since N]` and `Name(args) -> stream ItemType [@since N]`, plus inline sum return types `A(...) \| B(...)`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-005, F-006, F-012 | `crates/frt-ipc-gen/src/parse.rs:528-548`, `crates/frt-ipc-gen/src/parse.rs:632-696`. Methods, streams and inline sums parse, but two forms of inline sums are misread and a stream with a refusal cannot be written |
| R-04 | (step 2) Server-to-client events `event Name(args) [@coalesce] [@since N]`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | `crates/frt-ipc-gen/src/parse.rs:550-592` |
| R-05 | (step 2) Field defaults for evolved fields: `field: Type = default @since N` (and `T? @since N` defaults to `None`). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | F-019 | `crates/frt-ipc-gen/src/parse.rs:698-719`, `crates/frt-ipc-gen/src/emit.rs:1648-1698`. A default on a field of version 1 has no effect |
| R-06 | (step 2) Comments (`// ...`). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | `crates/frt-ipc-gen/src/parse.rs:100-119` |
| R-07 | (step 3) Versions start at 1; `@since` is monotonic within every interface, record and union, and never exceeds the interface version. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | F-005, F-020 | `crates/frt-ipc-gen/src/check.rs:190-195`, `crates/frt-ipc-gen/src/check.rs:441-477`, `crates/frt-ipc-gen/src/check.rs:580-619`, `crates/frt-ipc-gen/src/check.rs:753-771`, `crates/frt-ipc-gen/src/check.rs:776-890` |
| R-08 | (step 3) Every field with `@since > 1` is either `T?` or has an explicit default of matching type. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | `crates/frt-ipc-gen/src/check.rs:480-492`, `crates/frt-ipc-gen/src/check.rs:504-547`. The rule is relative to the enclosing `@since`, which is sound |
| R-09 | (step 3) Method, event, record, field and union case names are unique; handle types use only valid kinds; cycles are permitted only through optional, list or union indirection (bounded at runtime by depth 8). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | F-016 | `crates/frt-ipc-gen/src/check.rs:367-380`, `crates/frt-ipc-gen/src/check.rs:438`, `crates/frt-ipc-gen/src/check.rs:574`, `crates/frt-ipc-gen/src/check.rs:750`, `crates/frt-ipc-gen/src/check.rs:938-980`, `crates/frt-ipc-gen/src/parse.rs:732-737` |
| R-10 | Write `hash.rs`: BLAKE3 over a canonical serialization of the validated AST (ignoring comments and whitespace, preserving names, types, handle kinds, order, defaults and `@since`), for broker interface matching. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-017 | `crates/frt-ipc-gen/src/hash.rs:115-267`. The name of a result is dropped before the hash |
| R-11 | (step 5) Data structs/enums with canonical `encode_for(ver, ...)` and `decode_for(ver, ...)` methods. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-008 | `crates/frt-ipc-gen/src/emit.rs:30-283`. Correct for the fixtures, but recursive types with handles do not compile |
| R-12 | (step 5) Client proxy struct: returns `Err(CallError::NotSupported)` before touching the socket if the caller invokes a method, sends a union case, or sets a non-default/present field whose `@since > negotiated_version`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | `crates/frt-ipc-gen/src/emit.rs:1048-1064`. The version check and the whole encoding come before the first call of the transport |
| R-13 | (step 5) Server trait + dispatcher: decodes incoming `Call`s against `negotiated_version`, rejecting unknown methods, unknown cases, `@since > negotiated_version` fields and trailing bytes with `Malformed` (closing the channel). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | F-007, F-010 | `crates/frt-ipc-gen/src/emit.rs:541-588`, `crates/frt-ipc-gen/src/emit.rs:1199-1209`. Newer fields fail as `BytesLeftOver`, and the caller of `dispatch_call` closes the channel |
| R-14 | Write test interface fixtures: mirrors of `Database`, `LiveGroup` and `Broker`, plus an evolving `SampleV1`, `SampleV2`, `SampleV3` suite (adding methods, events, optional fields, defaulted fields, union cases and handles). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-012, F-013 | The `Sample` suite is complete (`crates/frt-ipc-gen/fixtures/sample_v3.frt:1-28`). `broker.frt` is not a mirror of the spec, and `live_group.frt` cannot carry nested columns |
| R-15 | Exit check: Generated code builds cleanly under `cargo clippy --all-targets`. `SampleV1` <-> `SampleV2` <-> `SampleV3` works in every pair and direction: negotiates the lower version, fills defaults for absent newer fields, refuses newer fields/cases/methods on the wire, and returns `NotSupported` locally without sending. The canonical hash ignores formatting/comments and changes on any structural edit. One million random and mutated inputs across all generated decoders pass canonicality and counting-allocator checks. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-001, F-002, F-003, F-004, F-008, F-009, F-011, F-017 | The version matrix covers calls, but no newer replies and no events. The random test covers only some decoders, has fewer than one million random or altered inputs, and its check of the memory is weak. The hash misses one kind of edit, and there are accepted definitions that do not compile. |
| R-16 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 73f6279^:plans/ipc_plan.md`) | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | — | The commit changes no file under `plans` or `specs`, so it hides nothing. It also records no results. They came later with `c3fcc81`. |

## 4. Canonical findings

### F-001 · Medium · The random test leaves out many decoders, also those for messages from apps

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/src/ipc.rs:310`

**Issue.** The plan demands random input "across all generated decoders", and the first line of the file claims "all generated interfaces". `run_decode` reaches only a part of them. It never decodes:
- `live_group::Call` and `broker::Call`. Their input comes from apps, which nobody trusts.
- `live_group::Reply`, `broker::Event`, `connector::Reply`, and `Reply` of all three sample versions.
- `StreamItem` of every interface, and `Event` of `sample_v1` and `sample_v2`.
- Some cases of the decoders that it does reach, such as `Conflict` of `Submit`.
Three comments claim more than the code does: "Database StreamItem (BatchDesc)" (364), "Connector Call & Reply" (563) and "SampleV2 Call & Event" (633).
The handles always have the right number and kind for the original message. So the test never tries an additional, missing or wrong handle on purpose. A mistake of the generator in `Take(released: [BatchId])` or `ForwardBuffer` would stay unnoticed.

**Evidence.** The ten arms at crates/frt-sim/src/ipc.rs:312-783 call only `database::Call`, `database::ColumnDesc`, `database::Reply`, `live_group::Event`, `broker::Reply`, `connector::Call`, the three sample `Call` types and `sample_v3::Event`. `clone_set(handle_kinds)` at 273 always builds the matching set of handles.

**Fix.** Let the generator emit a table with every decoder and its encoder, and loop over this table. Also change the number and kind of the handles at random.

**Test.** The run fails unless every pair of decoder and method has accepted and refused at least one input.

**At HEAD.** Still present (crates/frt-sim/src/ipc.rs is unchanged).

### F-002 · Medium · Valid inputs count as accepted random ones, so a check can never fail

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/src/ipc.rs:248`

**Issue.** `check_pure` and `check_with_handles` increase `accepted` for every input that decodes. `run_decode` also calls them for the valid message with which each run starts. This has two results:
- The guard "mutated/random accepted" in `too_rare` can never report anything, because each successful run adds at least one. If the decoders refused all altered input, the run would still pass. But only accepted altered input tests the rule that every accepted input encodes to the same bytes.
- The printed numbers are wrong. The later results document reports 1,040,256 inputs, 400,000 round trips and "430,801 mutated/random accepted". Without the valid messages, 30,801 altered or random inputs were accepted. Only 640,256 inputs were random or altered, and the plan demands one million.

**Evidence.** crates/frt-sim/src/ipc.rs:248 and 288 count, and the first call of each arm passes the valid bytes (for example 338-344). `too_rare` tests `accepted == 0` at 44. The numbers are in plans/ipc_results.md:27 of today.

**Fix.** Count valid, altered and random inputs separately, and base the guard on altered inputs only. Require more than one accepted input. Correct the results document and run the test with enough runs.

**Test.** Replace the decoder with one that accepts only the original bytes. The run with 1,000 seeds must fail.

**At HEAD.** Still present (same lines). The wrong numbers are in plans/ipc_results.md:27 and 85.

### F-003 · Medium · The memory check never sees the inputs that break its limit

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/src/ipc.rs:236`

**Issue.** The test demands that a decoder uses at most six times the input. The recursive type `ColumnDesc`, which the test covers, does not keep this limit. Each level of `children` can claim all remaining bytes again, and four such lists fit into the depth of 8.
1. Take 400 bytes: a `ColumnDesc` with an empty `buffers` list and a count of 17 for `children`. An element needs at least 22 bytes on the wire and 64 bytes in memory.
2. Its first child claims 16 children, the next one 15, and the next one 14.
3. The decoder reserves 62 elements, which are 3,968 bytes. That is almost ten times the input. Only then it fails with `TooDeep`.
With 64 KiB, the factor is more than 11. The random test cannot find this. It changes at most four places in a short message, and it never raises the counts on several levels together. So "0 memory-bound violations" says little about the real limit.

**Evidence.** crates/frt-sim/src/ipc.rs:236 checks the limit. `rand_col_desc` (124-146) builds messages of at most about 400 bytes, `rand_payload` (305-308) fewer than 96, and `alter` (205-225) changes up to four places. The generated decoder calls `read_list` with the encoded minimum (crates/frt-ipc-gen/src/emit.rs:1740-1743), and crates/frt-ipc/src/wire.rs:536 reserves the whole count.

**Fix.** Correct the reservation in `read_list`, which came with `f9bf045` ("ipc implement phase A"). In the random test, build messages with the highest allowed count on every level, and also messages near 64 KiB. The second limit in line 236, one reservation of at most 65,520 bytes, must change for this, since a large valid list already exceeds it.

**Test.** Decode the 400 bytes above with the counting allocator.

**At HEAD.** Still present (crates/frt-sim/src/ipc.rs:236, crates/frt-ipc/src/wire.rs:547).

### F-004 · Medium · No test sends newer data from a newer server to an older client

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/tests/ipc_codegen.rs:224`

**Issue.** The test is called `sample_v1_v2_v3_matrix_works_in_every_pair_and_direction`, but it checks newer features only from the client to the server.
- The newer servers return only default values in `list_items`, and `echo` returns what the older client sent. So no reply to an older client ever contains a newer value.
- In reality, this case fails. If a v3 server returns `priority: 55` to a v1 client, the encoder refuses it, and the client gets `Error::Internal`. The `Server` trait does not tell the service which version the client has, so the service cannot avoid it.
- No test in this file encodes or decodes an event.
- `ListItems` has the newer argument `prefix`, but no v2 or v3 client calls it. The v1 client checks only the `id` of the items, so a wrong default for `prefix` would pass.

**Evidence.** crates/frt-sim/tests/ipc_codegen.rs:224-231 and 268-276 return defaults, and 403-406 check only `id`. In the generated dispatcher, an encoding error becomes `Internal` (crates/frt-ipc-gen/src/emit.rs:1278-1282 and 1352-1356). The trait has no version (1161-1195).

**Fix.** Decide what an older client gets in this case, and give the service the version of the channel. Then add servers that return newer fields and cases, and test events and `prefix` in the same matrix.

**Test.** A v3 server answers a v1 client with `priority: 55` and `note: Some(..)`, once as a reply and once as a stream item. The client must get the result that the specification defines, and not `Internal`.

**At HEAD.** Still present (same lines, crates/frt-ipc-gen/src/emit.rs:1161 and 1280). It has no effect yet, because all interfaces outside the test fixtures have version 1.

### F-005 · Medium · `@since` after a new case of an inline sum moves the whole method

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-03, R-07
- **Location:** `crates/frt-ipc-gen/src/parse.rs:536`

**Issue.** A case of an inline sum cannot have its own `@since`. The parser does not report this. It gives the `@since` after the last case to the method.
1. An interface at version 2 ends with `Submit(c: ChangeBatch) -> Committed(version: u64) | Rejected(Reason)`.
2. For version 3, the author adds `| Throttled(ms: u32) @since 3`. Section 3.3 of the spec allows this, because cases may be added at the end.
3. The result is a method `Submit` of version 3. If it is the last method, the definition passes the check.
4. A new client on a channel of version 2 now gets `NotSupported` for every `Submit`. An old client that calls `Submit` on a new service gets its channel closed with `FeatureAboveVersion`.
If another method without `@since` follows, the check fails, but its message complains about the order of that other method.

**Evidence.** `parse_return_spec` calls `parse_union_case(false)` (`crates/frt-ipc-gen/src/parse.rs:661-668`, `crates/frt-ipc-gen/src/parse.rs:687`), which leaves the `@` alone (`crates/frt-ipc-gen/src/parse.rs:467-471`). `parse_method` then reads it (`crates/frt-ipc-gen/src/parse.rs:536-540`). `check_member_common` accepts the rising number (`crates/frt-ipc-gen/src/check.rs:756-771`). The generator writes the guards for the method at `crates/frt-ipc-gen/src/emit.rs:554-561` and `crates/frt-ipc-gen/src/emit.rs:1048-1055`. In the `Sample` suite, no inline sum ever grows.

**Fix.** Give the cases of an inline sum their own `@since`, with a syntax that separates it from the one of the method. Or refuse `@since` directly after an inline sum with several cases, and tell the author to use a named `union`, which has the same bytes on the wire.

**Test.** Parse the definition above at version 3. `Submit` must keep version 1 and only `Throttled` may have version 3, or the parser must return an error.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/parse.rs:536`). Most real interfaces use inline sums, for example `Preview`, the last method of `Database` (`crates/frt-store/interfaces/store.frt:166`). All of them still have version 1.

### F-006 · Medium · A record as the first case of an inline sum loses its content

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-03
- **Location:** `crates/frt-ipc-gen/src/parse.rs:658`

**Issue.** `Find(id: u64) -> Row | NotFound` with a declared `record Row` becomes a sum with two empty cases, `Row` and `NotFound`. The reply cannot carry a row, and neither parser nor checker says so. `-> u64 | Denied` gives an empty case with the name `u64`, and `-> handle | Cancelled` one with the name `handle`. In contrast, `-> [Row] | NotFound` and `-> Row? | NotFound` carry their value in a case `Ok`. The comment in the parser promises the same for `Type | CaseName(...)`.

**Evidence.** A name followed by `|` counts as a case (`crates/frt-ipc-gen/src/parse.rs:657-671`). Without a parenthesis, its payload is `Unit` (`crates/frt-ipc-gen/src/parse.rs:460-466`). `check_union_cases` never compares the name of a case with the declared types (`crates/frt-ipc-gen/src/check.rs:549-644`). The form with a type comes only later (`crates/frt-ipc-gen/src/parse.rs:676-692`).

**Fix.** In the checker, refuse an empty case of an inline sum whose name is a declared type, a built-in type or `handle`. Or treat such a first case as a type.

**Test.** `record Row { id: u64 } interface I @1 { Find(id: u64) -> Row | NotFound }` must fail or give a case that contains `Row`.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/parse.rs:658`). No current interface uses this form.

### F-007 · Medium · The service cannot see the client's version, and newer replies fail as `Internal`

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:frt-ipc-gen` / R-13
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1161`

**Issue.** The methods of the generated trait `Server` do not get the version of the channel. Section 3.3 of the spec says that both sides send only what this version contains, but the service has no way to know it.
1. A client of version 1 calls `ListItems` of a service of version 3.
2. The service returns an item with `priority: 20`, as it does for everybody.
3. The encoder refuses the field with `NotSupported`, and `dispatch_call` turns this into `Internal`.
4. The old client can never read this list, and nothing tells the service why.
A reply that is larger than a message also becomes `Internal`, although the spec has the error `TooLarge` for it.

**Evidence.** The signatures contain no version (`crates/frt-ipc-gen/src/emit.rs:1161-1195`). All three forms of a reply drop the reason (`crates/frt-ipc-gen/src/emit.rs:1278-1282`, `crates/frt-ipc-gen/src/emit.rs:1321-1325`, `crates/frt-ipc-gen/src/emit.rs:1352-1356`). The servers in the test return only default values or what the client has sent (`crates/frt-sim/tests/ipc_codegen.rs:218-233`, `crates/frt-sim/tests/ipc_codegen.rs:262-278`), so they never reach this case.

**Fix.** Pass the negotiated version to each method of `Server`. Keep `TooLarge` and `NotSupported` apart in the result of `dispatch_call`.

**Test.** A client of version 1 calls a service of version 3 that returns `priority: 20` for version 2 and above. It must get the item without the new field.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:1161`, `crates/frt-ipc-gen/src/emit.rs:1280`). The part about versions has no effect as long as all interfaces have version 1. The lost reason `TooLarge` already applies to the users of `dispatch_call`, for example `crates/frt-broker/src/shell.rs:698`.

### F-008 · Medium · Recursive types with handles generate code that does not compile

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-09, R-11
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1484`

**Issue.** The checker accepts `record Node { file: handle<file>, next: Node? }` and `union Tree { Leaf(handle<region>), Inner(Tree) }`. For both, the generator writes `*__v.encode_for(__ver, __enc)?;`. Rust applies the `*` to the result of the call, which is `()`, and refuses it with E0614. The author sees an error in generated code that does not name the definition.

**Evidence.** `mark_recursive_boxes` sets `boxed` (`crates/frt-ipc-gen/src/check.rs:1062-1088`). Types with handles are encoded by value, so the expression is `*__v` or `*{expr}` (`crates/frt-ipc-gen/src/emit.rs:171-176`, `crates/frt-ipc-gen/src/emit.rs:1482-1487`, `crates/frt-ipc-gen/src/emit.rs:1490-1498`). For records and unions, `.encode_for(...)` is appended to it (`crates/frt-ipc-gen/src/emit.rs:1556-1558`). No fixture has a boxed field, because `ColumnDesc` is recursive only through a list. The unit test validates such types but never generates code for them (`crates/frt-ipc-gen/src/lib.rs:175-186`).

**Fix.** Write `(*__v)` and `(*{expr})`.

**Test.** Add a fixture with both types above and with the same types without handles. Compile it and send values two levels deep there and back.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:172`, `crates/frt-ipc-gen/src/emit.rs:1484`, `crates/frt-ipc-gen/src/emit.rs:1495`). No real interface has such a type.

### F-009 · Medium · An interface with only events generates code that does not compile

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-02, R-04
- **Location:** `crates/frt-ipc-gen/src/emit.rs:494`

**Issue.** `interface Viewer @1 { event Changed() @coalesce }` passes the check. The generator writes an empty `enum Call` and a function `encode(&self)` with `match self {}`. Rust refuses an empty `match` on a reference with E0004. The spec has exactly such an interface: `Viewer` contains only `Region` and `Changed`, which the service sends to the app.

**Evidence.** Without methods, `any_handles` is false, so the function takes `&self` (`crates/frt-ipc-gen/src/emit.rs:457`, `crates/frt-ipc-gen/src/emit.rs:484-494`), and the loop adds no case (`crates/frt-ipc-gen/src/emit.rs:495-531`). `check_interface` does not require a method (`crates/frt-ipc-gen/src/check.rs:646-739`). `Viewer` is at `specs/frt_design_v1.md:395-398`. The fixture avoids the problem by putting both events into `LiveGroup` (`crates/frt-ipc-gen/fixtures/live_group.frt:58-59`).

**Fix.** Skip `Call`, `Server` and `dispatch_call` for interfaces without methods, or write `match *self {}`.

**Test.** Compile the definition above as a fixture and decode `Changed`.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:494`). All real interfaces have at least one method.

### F-010 · Medium · A generated stream method cannot wait for credit, so long streams break off

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:frt-ipc-gen` / R-13
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1175`

**Issue.** Section 5 of the spec says that a sender without credit pauses the query. The generated trait does not allow this. A stream method must pass all items to `sink` within a single call, on the thread that serves all channels. If there is no credit, `sink` can only return an error. The item is lost, because `sink` takes it by value, and the method ends with an error or without the rest. The method cannot return and continue later.

**Evidence.** The signature is `sink: &mut dyn FnMut(Item) -> Result<(), Error>` with the result `Result<(), Error>` (`crates/frt-ipc-gen/src/emit.rs:1173-1184`). `dispatch_call` sends the final reply as soon as the method returns (`crates/frt-ipc-gen/src/emit.rs:1331-1379`). The rule is at `specs/frt_ipc.md:111`. The stream in the test has no limit at all (`crates/frt-sim/tests/ipc_codegen.rs:316-324`).

**Fix.** Let a stream method return a source that the caller asks for the next item when there is credit. Or give it a sender that it can keep after it has returned.

**Test.** A service offers 1,000 items and the client grants credit for 10 at a time. The client must receive all 1,000.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:1175`). The store avoids the dispatcher and encodes its items itself (`crates/frt-store/src/serve.rs:306`). The broker uses it and answers `Busy` when the credit is used up (`crates/frt-broker/src/shell.rs:698-710`).

### F-011 · Medium · After a malformed reply, the client reports `Closed` but the channel stays open

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-13
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1081`

**Issue.** Section 4 of the spec says that a malformed message closes the channel at once. The generated client only returns `Service(Closed)`. The transport does not learn that anything was wrong, and the next call uses the same channel. In a stream, the next call of `next_item` returns the item after the malformed one, so one item is missing without a further sign. This matters most between two apps, where the other side is not trusted.

**Evidence.** All three forms of a reply map the decoding error to a return value (`crates/frt-ipc-gen/src/emit.rs:1079-1083`, `crates/frt-ipc-gen/src/emit.rs:1093-1097`, `crates/frt-ipc-gen/src/emit.rs:1106-1110`). `ClientTransport` has no function to close the channel (`crates/frt-ipc/src/transport.rs:11-33`). `TypedStream::next_item` does the same and keeps the stream (`crates/frt-ipc/src/transport.rs:70-79`). The rule is at `specs/frt_ipc.md:100`.

**Fix.** Add a function to `ClientTransport` and `ClientStream` that closes the channel, and call it before the error is returned.

**Test.** The transport returns a reply with one extra byte. The second call must fail without sending a frame.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:1081`). `AppChannel::close` exists today (`crates/frt-ipc/src/loop.rs:1311`), but the generated code does not use it.

### F-012 · Medium · The broker fixture is not a mirror, and the connector's stream cannot be written

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ipc-gen` / R-03, R-14
- **Location:** `crates/frt-ipc-gen/fixtures/broker.frt:1`

**Issue.** The plan asks for a language that covers every form of interface in the specs, and for mirrors that prove it.
- `broker.frt` says that it mirrors `Broker` and `Lifecycle`. Only `NewBuffer` and the event `Revoked` exist in the spec. `Request`, `PassOn`, `PickFile`, `SendBuffer`, `OpenPane`, `Suspend`, `Resume` and `Stop` are missing. `Connect`, `ForwardBuffer`, `OpenPickedFile`, `WhoAmI`, `SealedBuffer` and `FreezeWarning` are invented.
- The spec defines the connector as `Fetch(...) -> stream Answer | Refused(reason) | Offline`. The parser refuses a stream with further cases. `connector.frt` calls itself a mirror, but it has two other methods and no refusal.
So the phase looks complete, although the language lacks a form that the specs need.

**Evidence.** `crates/frt-ipc-gen/fixtures/broker.frt:1`, `crates/frt-ipc-gen/fixtures/broker.frt:16-26`, `crates/frt-ipc-gen/fixtures/connector.frt:21-24`, `specs/frt_broker.md:192-194`, `specs/frt_broker.md:218-231`. After `stream`, `parse_return_spec` reads one type and returns (`crates/frt-ipc-gen/src/parse.rs:639-647`). The `|` then reaches `parse_method` and fails with "expected method name".

**Fix.** Support a refusal before the first item, or change the spec of the connector. Then write the fixtures from the specs.

**Test.** Write every interface block of the specs as a fixture, with the types filled in, and compile it.

**At HEAD.** Still present. The fixtures and the parser are unchanged, and the spec still has the same `Fetch` (`specs/frt_broker.md:267`). The real broker interface is now in `crates/frt-broker/interfaces/broker.frt`.

### F-013 · Medium · A `Bundle` can never carry a column with children, and the checker is silent

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-14
- **Location:** `crates/frt-ipc-gen/fixtures/live_group.frt:16`

**Issue.** The wire format allows eight levels. In the reply to `Take`, a column is already on level 6: `Bundle`, `parts`, `BundlePart`, `BatchDesc`, `columns`, `ColumnDesc`. Its list `children` is level 7 and the child level 8. The child always writes its list `buffers`, which is level 9. So each bundle with a list or struct column fails with `TooDeep`, even if the lists of the child are empty. `dispatch_call` reports this as `Internal`. The checker could compute this, but it only checks that a finite value exists, not that one fits into eight levels. A definition with nine nested records is also accepted, and no value of it can be sent.

**Evidence.** `crates/frt-ipc-gen/fixtures/live_group.frt:12-24`, `crates/frt-ipc-gen/fixtures/live_group.frt:40-50`, `crates/frt-ipc-gen/fixtures/live_group.frt:56`. The encoder counts the levels at `crates/frt-ipc/src/wire.rs:139-145`. The check for finite values is at `crates/frt-ipc-gen/src/check.rs:1092-1167`. The random test builds a `ColumnDesc` only on its own (`crates/frt-sim/src/ipc.rs:365-368`).

**Fix.** Compute the smallest depth of each type and case in the checker. Refuse a definition if a field or the element of a list can never fit into eight levels. Give the bundle a flatter form.

**Test.** Encode `Reply::Take` with one column that has one child without buffers.

**At HEAD.** Still present. The real `LiveGroup` has the same form (`crates/frt-store/interfaces/store.frt:186-212`). The app macros refuse arrays (`crates/frt-app/src/source.rs:372`), so I found no way to reach it today.

### F-014 · Medium · A small hostile definition exhausts the memory or the stack of its reader

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:frt-ipc-gen` / R-01
- **Location:** `crates/frt-ipc-gen/src/check.rs:1236`

**Issue.** The crate says that the broker will use it to parse the interfaces of packages. Such a file comes from an app and is not trusted. Nothing limits its size, its depth or the version:
- `interface X @65535 {}` with 20,000 empty records has less than 400 KB. For each record, the checker allocates one number for each version, which is 512 KB. Together this is more than 10 GB.
- A few hundred thousand `[` in a row, or a long chain of records that contain each other, overflow the stack, and the process aborts.
If the broker does this, one package ends the process that all apps depend on.

**Evidence.** The promise is at `crates/frt-ipc-gen/src/lib.rs:3-5`, and the definitions in a package at `specs/frt_broker.md:52`. `interface_hash` runs the whole check (`crates/frt-ipc-gen/src/lib.rs:71-78`). The memory is allocated at `crates/frt-ipc-gen/src/check.rs:1235-1240`, and the loops over all versions are at `crates/frt-ipc-gen/src/check.rs:1100` and `crates/frt-ipc-gen/src/check.rs:1242`. Recursion without a limit is at `crates/frt-ipc-gen/src/parse.rs:721-725`, `crates/frt-ipc-gen/src/check.rs:382-406` and `crates/frt-ipc-gen/src/check.rs:953-980`.

**Fix.** Limit the length of the source, the number of definitions and the nesting of types. Compute the sizes only for versions that occur as `@since`.

**Test.** Both inputs above must return an error within 100 ms and with less than 10 MB.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/check.rs:1236`, `crates/frt-ipc-gen/src/parse.rs:721`). Only build scripts call the crate today, so no input from outside reaches it.

### F-015 · Low · A typed stream hides how many bytes an item used

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-sim+glue+frt-ipc` / -
- **Location:** `crates/frt-ipc/src/transport.rs:70`

**Issue.** The receiver of a stream grants credit in bytes. `next_item` knows the length of the payload, but returns only the decoded value. So the caller must guess how much credit to give back. If it guesses too little, the credit stays at or below zero, and the stream stops for good. If it always grants the maximum, the credit grows with every short item. The service may then have more than 1 MiB of unread items on the way, and at that limit it closes the channel.

**Evidence.** crates/frt-ipc/src/transport.rs:71-78 drops `payload` after decoding. `grant_credit` at 81 needs a number of bytes. Section 7 of plans/ipc_plan.md pauses a stream while its credit is at or below zero, and limits unread data to 1 MiB.

**Fix.** Let `TypedStream` return the used credit itself when the caller asks for the next item, or return the length together with the item.

**Test.** Send items of different length to a slow reader. The sum of the granted credit must be equal to the sum of the consumed bytes.

**At HEAD.** Still present. Both users grant 64 KiB for every item, whatever its length is (crates/frt-store/src/client.rs:321, crates/frt-app/src/remote.rs:250).

### F-016 · Low · Names that the checker accepts give invalid Rust code

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc-gen` / R-09
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1801`

**Issue.** The checker compares names only with each other, not with what the generator makes of them. These definitions pass and then fail in the generated code:
- Fields with the names `final`, `try`, `macro`, `box`, `override` or `yield`. They are reserved in Rust, but missing in `rust_ident`. The fields `self` and `super` become `r#self` and `r#super`, which Rust does not allow.
- A method `New`, `IntoInner` or `NegotiatedVersion`, because `Client` already has these functions. Also the methods `GetUrl` and `GetURL` together, which both become `get_url`.
- An argument `initial_credit` or `sink` of a stream method.
- A record with the name `Result`, `Option`, `Vec` or `String`. Inside an interface with events also one with the name `Event`, and always `Call`, `Client` or `Server`.
In addition, `type u32 = u64` is accepted and has no effect, because the parser looks for built-in types first.

**Evidence.** `crates/frt-ipc-gen/src/emit.rs:1801-1833`, `crates/frt-ipc-gen/src/emit.rs:998-1006`, `crates/frt-ipc-gen/src/emit.rs:1023`, `crates/frt-ipc-gen/src/emit.rs:1175`, `crates/frt-ipc-gen/src/emit.rs:317`, `crates/frt-ipc-gen/src/check.rs:367-380`, `crates/frt-ipc-gen/src/check.rs:750`, `crates/frt-ipc-gen/src/parse.rs:744`.

**Fix.** Check the converted names in `check.rs`, and refuse built-in and generated names with the position in the definition.

**Test.** A table with one definition for each name above. Each must return a `CheckError`.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:1808`).

### F-017 · Low · The hash ignores the name of a result, and its test misses more

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc-gen` / R-10, R-15
- **Location:** `crates/frt-ipc-gen/src/parse.rs:652`

**Issue.** The plan wants a hash that preserves names and changes with each structural edit.
- `PutObject(...) -> hash: bytes32` and `PutObject(...) -> token: bytes32` have the same hash. The parser drops the name.
- The other way round, `note: text? @since 2` and `note: text? = none @since 2` mean the same but have different hashes. The same applies to the defaults `0` and `0.0` of a float.
- The test for `@since` cannot fail. It also raises the version of the interface, and this alone changes the hash. Without line 119 of `hash.rs`, all tests would still pass. Nothing tests the order of fields, cases and methods, the kind of a handle, or a changed case or event.

**Evidence.** `crates/frt-ipc-gen/src/parse.rs:648-656`, `crates/frt-ipc-gen/src/hash.rs:91-120`, `crates/frt-ipc-gen/src/hash.rs:237`, `crates/frt-ipc-gen/src/lib.rs:122-141`.

**Fix.** Keep the name of the result in the tree and hash it. Store defaults in one form. In the test, change exactly one thing at a time.

**Test.** Use a base with `interface Demo @3` and change only the `@since` of one field from 2 to 3. Add one such case for each kind of edit.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/parse.rs:652`, `crates/frt-ipc-gen/src/lib.rs:127`). Nothing uses the generated `HASH` yet.

### F-018 · Low · One message can reserve far more memory than its own size

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-ipc-gen` / R-15
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1740`

**Issue.** The decoder limits the length of a list by the smallest encoded size of an element. It does not look at the size of the element in memory. An absent `T?` takes one byte in the message, but the full size of `T` in the `Vec`. A message of 64 KiB with a list `[bytes32?]` reserves about 2 MB, which is 33 times its size. Phase A promised at most 6 times. With `[bytes<4096>?]` it is 268 MB, and the checker accepts up to 65,520 bytes for each element. No fixture has a list of optional values, so the check of the memory cannot notice this.

**Evidence.** The generator passes only the smallest encoded size (`crates/frt-ipc-gen/src/emit.rs:1740-1759`). `read_list` reserves `count` elements at once (`crates/frt-ipc/src/wire.rs:532-536`). The limit for fixed bytes is at `crates/frt-ipc-gen/src/check.rs:12`.

**Fix.** Reserve at most as many elements as fit into the bytes that are left, measured with `size_of::<T>()`, and let the list grow from there.

**Test.** Decode a list `[bytes32?]` from 60 KB of zeros with the counting allocator and the limit of 6.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/emit.rs:1746`, in `min_size_expr` and its caller). No real interface has a list of optional values.

### F-019 · Low · A default on a field of the first version is accepted and has no effect

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc-gen` / R-05
- **Location:** `crates/frt-ipc-gen/src/check.rs:480`

**Issue.** `record Options { limit: u32 = 100 }` passes the check. The author expects that a missing `limit` becomes 100. The generated code always writes and requires the field and never uses the 100. The default only changes the hash.

**Evidence.** The checker tests only the type of the default (`crates/frt-ipc-gen/src/check.rs:480-482`). The generator uses it only if the field is newer than what surrounds it (`crates/frt-ipc-gen/src/emit.rs:1417-1434`, `crates/frt-ipc-gen/src/emit.rs:1687-1697`). The hash contains it (`crates/frt-ipc-gen/src/hash.rs:118`).

**Fix.** Refuse a default on a field that is not newer than its record, method, event or case.

**Test.** The definition above must return a `CheckError`.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/check.rs:480`).

### F-020 · Low · A type shared by two interfaces can silently become incompatible with released versions

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc-gen` / R-07
- **Location:** `crates/frt-ipc-gen/src/check.rs:246`

**Issue.** Each `@since` is the version of an interface, but a type belongs to the whole file. If two interfaces with different versions share a type, one number must fit both.
1. `Database` is released at version 3 and `LiveGroup` at version 1. Both use `Value`.
2. The author adds `Date @since 2` to `Value` and raises `LiveGroup` to 2.
3. The check passes, because 2 is not above 3.
4. A new `Database` client sends `Date` on a channel of version 3. The old service does not know the case and closes the channel.
It is correct only if the new number is above the released version of every interface that uses the type. Neither the checker nor a comment says this.

**Evidence.** The only check is `since <= version` for each interface (`crates/frt-ipc-gen/src/check.rs:246-308`, `crates/frt-ipc-gen/src/check.rs:839-847`). The generated code compares the same number with the version of whichever channel it is used on (`crates/frt-ipc-gen/src/emit.rs:157-164`).

**Fix.** Write the rule into section 3.3 of the spec. Let the generator compare a definition with its last released text, which also finds removed or reordered entries.

**Test.** With such a comparison, the example above must fail.

**At HEAD.** Still present (`crates/frt-ipc-gen/src/check.rs:246`). `Database` and `LiveGroup` share several types in `crates/frt-store/interfaces/store.frt`, both still at version 1.

### F-021 · Low · The generator is three times as long as planned, partly through repetition

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc-gen` / R-01
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1160`

**Issue.** The plan allows 1,000 to 1,500 lines so that the crate can be tested completely. It has 4,726. Part of this is repetition. In `emit_server`, the code for a single reply and for a sum is the same except for the type. The check of the version is written out again for each enum. `emit_encode_field_local` only calls `emit_encode_field`. The map `resolved_aliases` is filled but never read. Repeated branches must be changed together, and F-007 already needs the same fix in three places.

**Evidence.** `crates/frt-ipc-gen/src/emit.rs:1246-1287`, `crates/frt-ipc-gen/src/emit.rs:1288-1330`, `crates/frt-ipc-gen/src/emit.rs:1437-1458`, `crates/frt-ipc-gen/src/check.rs:199-204`.

**Fix.** Use one function for all replies and one for the check of the version. Remove the function and the map without a use.

**Test.** The output for all fixtures stays the same.

**At HEAD.** Still present, with 4,741 lines. `plans/ipc_results.md:194` names the size openly.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ipc-gen`: F-012 (The broker fixture is not a mirror, and the connector's stream cannot be written)

**Tier 2: optional and polish (Medium, Low)**

- `dom:testing`: F-001 (The random test leaves out many decoders, also those for messages from apps); F-002 (Valid inputs count as accepted random ones, so a check can never fail); F-003 (The memory check never sees the inputs that break its limit); F-004 (No test sends newer data from a newer server to an older client)
- `sub:frt-ipc-gen`: F-005 (`@since` after a new case of an inline sum moves the whole method); F-006 (A record as the first case of an inline sum loses its content); F-008 (Recursive types with handles generate code that does not compile); F-009 (An interface with only events generates code that does not compile); F-011 (After a malformed reply, the client reports `Closed` but the channel stays open); F-013 (A `Bundle` can never carry a column with children, and the checker is silent); F-016 (Names that the checker accepts give invalid Rust code); F-017 (The hash ignores the name of a result, and its test misses more); F-019 (A default on a field of the first version is accepted and has no effect); F-021 (The generator is three times as long as planned, partly through repetition)
- `dom:architecture`: F-007 (The service cannot see the client's version, and newer replies fail as `Internal`); F-010 (A generated stream method cannot wait for credit, so long streams break off); F-015 (A typed stream hides how many bytes an item used); F-020 (A type shared by two interfaces can silently become incompatible with released versions)
- `dom:security`: F-014 (A small hostile definition exhausts the memory or the stack of its reader)
- `dom:concurrency-perf`: F-018 (One message can reserve far more memory than its own size)

## 6. High-leverage tests to add

- A table from the generator that lists every decoder, and a run that fails if one of them never accepted and refused an input (F-001, F-002).
- Newer servers with newer values against every older client, for replies, stream items and events (F-004).
- Generate random definitions that the checker accepts, compile their code, and send random values of each type there and back at every version. This would have found F-008, F-009, F-016 and F-013.
- Write each interface block of the specs as a definition, and compare the parsed methods and payloads with an expected list. This would have found F-005, F-006 and F-012.

## 7. Validation results and unverified areas

This commit was audited by reading, twice: once by 2 reviewers, each with a part of the files, at effort xhigh, who first looked without knowing the earlier report and then checked each of its findings. The orchestrator compared every Critical, High and Medium finding that only one of the two audits has with the code. Low findings rest mostly on the trace of the reviewer. Apart from the following, nothing of the commit was built or run.

For the findings about the generator, the crates `frt-ipc` and `frt-ipc-gen` of this commit were built in a copy outside of the repository, and the definitions of the findings were generated and compiled. The results:

- F-008: both types fail with E0614, and the same record without handles compiles. F-009: fails with E0004. F-016: `final`, `New`, `GetUrl` with `GetURL`, and a record `Result` all fail.

- F-005: the table of versions has version 3 for `Submit`. F-006: the reply is an `enum` with the empty cases `Row` and `NotFound`. F-017: `hash: bytes32` and `token: bytes32` have the same hash. F-019: accepted without a message.

- F-013: `Reply::Take` with one column that has one child returns `TooDeep`, and without the child it has 81 bytes.

- F-014: 20,000 empty records at version 65535 need more than 4 GB, and 300,000 opening brackets end the process with a stack overflow.

- F-003: 400 bytes reserve 3,968 bytes, and 65,000 bytes reserve 755,584. F-018: 60,000 bytes of `[bytes32?]` reserve 1,979,736 bytes, 33 times as much.

**Not verified:**

- I could not check whether clippy is clean. For `prefix: text = ""`, the generator writes `prefix.as_str() != ""` (`crates/frt-ipc-gen/src/emit.rs:1636`, `crates/frt-ipc-gen/fixtures/sample_v2.frt:19`). The lint `comparison_to_empty` may report this, and the generated module does not allow it. The later results document says that clippy passes.
- I did not find out whether a live query can return a column with children today without the app macros. This decides whether F-013 has an effect.
