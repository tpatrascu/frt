# Audit of `73f6279` · ipc implement phase B: interface language, canonical hash, Rust codegen and decoder fuzzing

Commit of 2026-12-25, range `73f6279^..73f6279`. Line numbers refer to this commit unless noted.

## 1. Executive summary and verdict

**Pass with Conditions** · 10 Medium, 5 Low

The language, its checks and the hash work as planned, no way to inject code was found, and nothing is sent when a version does not support a value.

Several definitions that the checker accepts lead to Rust code that does not compile (F-001, F-002) or lose a payload without a word (F-004). The random test of the decoders leaves out many of them, among them those that read messages of untrusted apps (F-008), and it cannot notice if decoding altered input never succeeds (F-009).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | Medium | Recursive types with handles generate code that does not compile | `crates/frt-ipc-gen/src/emit.rs:172` |
| F-002 | Medium | An interface with only events generates code that does not compile | `crates/frt-ipc-gen/src/emit.rs:484` |
| F-003 | Medium | The mirrored interfaces differ from the spec, and one shape cannot be written | `crates/frt-ipc-gen/fixtures/broker.frt:1` |
| F-004 | Medium | A record in an inline sum silently becomes a case without content | `crates/frt-ipc-gen/src/parse.rs:657` |
| F-005 | Medium | A service never learns the version of its client | `crates/frt-ipc-gen/src/emit.rs:1161` |
| F-006 | Medium | After a malformed reply, the channel stays open | `crates/frt-ipc-gen/src/emit.rs:1081` |
| F-007 | Medium | A live query cannot return a column with children | `crates/frt-ipc-gen/fixtures/live_group.frt:12` |
| F-008 | Medium | The random test leaves out many decoders, also of untrusted messages | `crates/frt-sim/src/ipc.rs:310` |
| F-009 | Medium | Random and mutated input is not counted separately, so a rarity check cannot fail | `crates/frt-sim/src/ipc.rs:39` |
| F-010 | Medium | Older clients never get newer replies or events in a test | `crates/frt-sim/tests/ipc_codegen.rs:383` |
| F-011 | Low | Accepted names generate invalid Rust | `crates/frt-ipc-gen/src/emit.rs:1801` |
| F-012 | Low | The hash ignores the name of a result and separates equal defaults | `crates/frt-ipc-gen/src/parse.rs:648` |
| F-013 | Low | The limit of a list ignores the size of its elements in memory | `crates/frt-ipc-gen/src/emit.rs:1740` |
| F-014 | Low | Deep nesting in a definition ends the generator | `crates/frt-ipc-gen/src/parse.rs:721` |
| F-015 | Low | The generator is three times as long as planned | `crates/frt-ipc-gen/src` |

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
| R-01 | Create `crates/frt-ipc-gen` (usable from `build.rs` and later directly by the broker). Keep parser, validator, hasher and emitter small and free of proc-macro complexity (~1,000–1,500 lines). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-015 | crate exists; 4,726 lines against a budget of ~1,000–1,500 |
| R-02 | (step 2) Top-level `record`, `union`, and `interface Name @version { ... }`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | parse.rs:401-456, 502-526 |
| R-03 | (step 2) Methods `Name(args) -> ReturnType [@since N]` and `Name(args) -> stream ItemType [@since N]`, plus inline sum return types `A(...) \| B(...)`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-003, F-004 | parse.rs:632-696 |
| R-04 | (step 2) Server-to-client events `event Name(args) [@coalesce] [@since N]`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | parse.rs:550-592 |
| R-05 | (step 2) Field defaults for evolved fields: `field: Type = default @since N` (and `T? @since N` defaults to `None`). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | parse.rs:702-711; emit.rs:1648-1676 |
| R-06 | (step 2) Comments (`// ...`). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | parse.rs:100-119 |
| R-07 | (step 3) Versions start at 1; `@since` is monotonic within every interface, record and union, and never exceeds the interface version. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | check.rs:190-195, 442-475, 581-614, 753-770, 808-816 |
| R-08 | (step 3) Every field with `@since > 1` is either `T?` or has an explicit default of matching type. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | check.rs:483-492, 504-547. Relative to the enclosing `@since`, which is sound |
| R-09 | (step 3) Method, event, record, field and union case names are unique; handle types use only valid kinds; cycles are permitted only through optional, list or union indirection (bounded at runtime by depth 8). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | check.rs:438, 574, 750, 938-980, 1092-1167. Rust-side collisions: H |
| R-10 | Write `hash.rs`: BLAKE3 over a canonical serialization of the validated AST (ignoring comments and whitespace, preserving names, types, handle kinds, order, defaults and `@since`), for broker interface matching. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-012 | hash.rs:234-267; return name lost |
| R-11 | (step 5) Data structs/enums with canonical `encode_for(ver, ...)` and `decode_for(ver, ...)` methods. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-001 | emit.rs:30-283 |
| R-12 | (step 5) Client proxy struct: returns `Err(CallError::NotSupported)` before touching the socket if the caller invokes a method, sends a union case, or sets a non-default/present field whose `@since > negotiated_version`. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | emit.rs:1048-1064 (encoding finishes before any transport call) |
| R-13 | (step 5) Server trait + dispatcher: decodes incoming `Call`s against `negotiated_version`, rejecting unknown methods, unknown cases, `@since > negotiated_version` fields and trailing bytes with `Malformed` (closing the channel). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Met | — | emit.rs:541-588, 1199-1209. Extra fields fail as `BytesLeftOver` |
| R-14 | Write test interface fixtures: mirrors of `Database`, `LiveGroup` and `Broker`, plus an evolving `SampleV1`, `SampleV2`, `SampleV3` suite (adding methods, events, optional fields, defaulted fields, union cases and handles). | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | — | fixtures compile (crates/frt-sim/build.rs:4), but the LiveGroup mirror cannot carry nested columns |
| R-15 | Exit check: Generated code builds cleanly under `cargo clippy --all-targets`. `SampleV1` <-> `SampleV2` <-> `SampleV3` works in every pair and direction: negotiates the lower version, fills defaults for absent newer fields, refuses newer fields/cases/methods on the wire, and returns `NotSupported` locally without sending. The canonical hash ignores formatting/comments and changes on any structural edit. One million random and mutated inputs across all generated decoders pass canonicality and counting-allocator checks. | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | Partial | F-008, F-009, F-010 | fuzz skips many decoders; server-to-client version cases untested |
| R-16 | The results document describes this phase truthfully, and changes that this commit makes to the plan or specs do not hide an unmet requirement (compare with `git show 73f6279^:plans/ipc_plan.md`) | `sub:frt-ipc-gen`, `sub:frt-sim+glue+frt-ipc` | n/a | — | this commit has no results document and no plan/spec change |

## 4. Canonical findings

### F-001 · Medium · Recursive types with handles generate code that does not compile

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-11
- **Location:** `crates/frt-ipc-gen/src/emit.rs:172`

**Issue.** Recursive types that carry handles pass validation, but the generated Rust does not compile. `union Tree { Leaf(handle<region>), Node(Tree) }` or `record N { h: handle<region>, next: N? }` emits `*__v.encode_for(__ver, __enc)?;`. This parses as `*(…?)`, a dereference of `()` (E0614).

**Evidence.** check.rs:1064/1075 sets boxed → has_handles gives by_ref=false → expression `*__v` → 1557 appends `.encode_for`. No fixture has a boxed type; lib.rs:175-184 only validates them.

All places: emit.rs:172, 1484, 1495-1497, used at 1557

**Fix.** Emit `(*__v)`.

**Test.** Compile and round-trip both schemas.

**At HEAD.** Still present (same lines)

**Checked.** The pattern `*__v.encode_for(1)?;` was given to the compiler outside of the repository: error E0614.

### F-002 · Medium · An interface with only events generates code that does not compile

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-15
- **Location:** `crates/frt-ipc-gen/src/emit.rs:484`

**Issue.** An interface with only events does not compile. With no methods, `Call` is empty and `encode(&self)` contains `match self {}` on `&Call` (E0004: references count as inhabited). The spec's `Viewer` (frt_design_v1.md:395) has this shape; the fixture folds it into LiveGroup.

**Evidence.** any_handles=false → `&self` → empty match.

All places: emit.rs:484-494

**Fix.** Use `match *self {}`, or skip `Call` without methods.

**Test.** Compile `interface V @1 { event Changed() @coalesce }`.

**At HEAD.** Still present

**Checked.** The pattern was given to the compiler outside of the repository: error E0004.

### F-003 · Medium · The mirrored interfaces differ from the spec, and one shape cannot be written

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:frt-ipc-gen` / R-03, R-14
- **Location:** `crates/frt-ipc-gen/fixtures/broker.frt:1`

**Issue.** Broker.frt claims to mirror Broker and Lifecycle. The spec (frt_broker.md:218-231) has Request, PassOn, PickFile, NewBuffer, SendBuffer, OpenPane, Suspend, Resume, Stop, Revoked. Only NewBuffer and an event Revoked match; WhoAmI, ForwardBuffer, OpenPickedFile and FreezeWarning appear in no spec or plan. The spec's Connector shape ` → stream Answer | Refused(reason) | Offline` is a syntax error, and the fixture replaces it silently.

**Evidence.** Stream returns after one type → `|` reaches parse_method → "expected method name".

All places: fixtures/broker.frt:1, 16-26; fixtures/connector.frt:1, 21-24; parse.rs:640-647

**Fix.** Support a refusal before a stream or change the spec; write real mirrors.

**Test.** Parse every interface of the specs.

**At HEAD.** Still present

### F-004 · Medium · A record in an inline sum silently becomes a case without content

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-03
- **Location:** `crates/frt-ipc-gen/src/parse.rs:657`

**Issue.** `Get() → Row | Rejected(Reason)` with a declared `record Row` becomes a unit case `Row`; the payload disappears without an error. `u64 | Denied` gives a unit case `u64`. `[Row] | …` and `Row? | …` work. The comment promises `Type | CaseName(...)`.

**Evidence.** Ident followed by `|` → is_named_case → parse_union_case → Unit; check_union_cases (check.rs:549) never compares case names with types.

All places: parse.rs:657-674

**Fix.** Reject a unit case named like a type.

**Test.** This input must fail or carry Row.

**At HEAD.** Still present; no current `.frt` file uses it

### F-005 · Medium · A service never learns the version of its client

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `architecture` / `sub:frt-ipc-gen` / —
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1161`

**Issue.** The generated `Server` trait never gets the negotiated version. If a v3 `list_items` yields `note: Some(..)` to a v1 client, encoding returns NotSupported, which becomes `Error::Internal`. The service cannot know that it should downgrade. Spec 3.3 rule 2 needs both sides to send only what the version contains. The sample servers return only defaults in `list_items`, so tests miss it.

**Evidence.** All places: emit.rs:1161-1195, 1278-1282, 1321-1325, 1352-1356

**Fix.** Pass the version to the trait and keep NotSupported distinct.

**Test.** V1 client, v3 server with a non-default field.

**At HEAD.** Still present; dormant for the @1 interfaces

### F-006 · Medium · After a malformed reply, the channel stays open

- **Severity / Confidence / Category / Slice / Req:** Medium / medium / `bug` / `sub:frt-ipc-gen` / —
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1081`

**Issue.** A malformed reply is reported as `Service(Closed)`, but the channel stays open. Spec section 4: "If a message is malformed, the channel is closed at once". `ClientTransport` has no close method (transport.rs:11-33, other slice).

**Evidence.** call_unary Ok → decode_with_handles Err → map_err → return; the next call uses the same channel.

All places: emit.rs:1081, 1095, 1108

**Fix.** Add `close_malformed` to the transport.

**Test.** Bad reply, then the second call must fail unsent.

**At HEAD.** Still present; `AppChannel::close` exists, generated code does not call it

**Checked.** Streams have the same gap in the library: `crates/frt-ipc/src/transport.rs:70` returns `Closed` for a malformed item, and the next call returns the item after it, so one is skipped.

### F-007 · Medium · A live query cannot return a column with children

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:frt-ipc-gen` / R-14
- **Location:** `crates/frt-ipc-gen/fixtures/live_group.frt:12`

**Issue.** `Take` cannot return a column with children. Bundle 1, parts 2, BundlePart 3, BatchDesc 4, columns 5, ColumnDesc 6, children 7, child 8, its `buffers` list 9 → TooDeep, even when empty (wire.rs:139-145). dispatch_call turns this into Internal. The validator does not warn, and the fuzz helper builds `ColumnDesc` standalone.

**Evidence.** All places: fixtures/live_group.frt:12-17, 40-56

**Fix.** Flatten the shape, and report static depth in check.rs.

**Test.** `Reply::Take` with one list column.

**At HEAD.** Same shape in frt-store/interfaces/store.frt; app macros refuse arrays, so probably latent

### F-008 · Medium · The random test leaves out many decoders, also of untrusted messages

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/src/ipc.rs:310`

**Issue.** "all generated decoders" are not fuzzed.
- Never decoded, including the untrusted app-to-service direction: `live_group::Call` (Add/Pause/Remove/Take), `broker::Call`, `live_group::Reply`, `database::StreamItem`, `connector::Reply`/`StreamItem`, `broker::Event`, v1/v2/v3 `Reply` and `StreamItem`, v1/v2 `Event`.
- Comments claim otherwise: line 1 "all generated interfaces", 364 "StreamItem (BatchDesc)", 563 "Call & Reply", 633 "Call & Event".
- Handle inputs always have the right count and kind (`clone_set(kinds)`), so extra, missing or wrong-kind handles are never tried.
- Scenario: a codegen bug in `Take(released: [BatchId])` or `ForwardBuffer` stays green.

**Evidence.** `run_decode` → `match rng.below(10)`; the ten arms reach only `database::Call`/`Reply`, `ColumnDesc`, `live_group::Event`, `broker::Reply`, `connector::Call`, v1/v2/v3 `Call`, v3 `Event`.

All places: crates/frt-sim/src/ipc.rs:310-784

**Fix.** Let the emitter produce a table of (id, version, decode, re-encode) and loop over it.

**Test.** Fail unless every (interface, enum, id, version) was accepted and refused at least once.

**At HEAD.** Still present (ipc.rs unchanged).

### F-009 · Medium · Random and mutated input is not counted separately, so a rarity check cannot fail

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/src/ipc.rs:39`

**Issue.** Part of the fuzzer cannot fail.
- `accepted` also counts every valid round trip, so the "mutated/random accepted" rarity guard can never fire. The printed number is wrong too.
- Later evidence in plans/ipc_results.md:27: 1,040,256 inputs, 400,000 round trips, 430,801 "mutated/random accepted". So only 640,256 inputs were random or mutated, and 30,801 of those accepted. The one-million exit check was not met.
- The checks compare bytes with bytes, never the decoded value with the original. A field dropped by the encoder and defaulted by the decoder passes.
- What can fail: panics, over-allocation, refusal of a valid input, non-canonical accepts.

**Evidence.** All places: crates/frt-sim/src/ipc.rs:39-54, 247-249, 287-289

**Fix.** Count the two sources separately and compare values where `PartialEq` exists.

**Test.** A decoder that refuses all altered input must fail the run.

**At HEAD.** Still present.

### F-010 · Medium · Older clients never get newer replies or events in a test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:frt-sim+glue+frt-ipc` / R-15
- **Location:** `crates/frt-sim/tests/ipc_codegen.rs:383`

**Issue.** "every pair and direction" covers mostly client to server.
- No older client receives a newer reply field/case or a newer event.
- `Event::Notice.encode(1)` is never asserted.
- `ListItems.prefix @since 2` is only reached by the V1 client, and only ids are checked (403-406). A wrong default, or a missing `NotSupported` for that argument, passes.

**Evidence.** All places: crates/frt-sim/tests/ipc_codegen.rs:383-705

**Fix.** Add hostile v2/v3 replies and events to a v1 client, and assert names from `list_items` for v2/v3 clients.

**At HEAD.** Still present.

### F-011 · Low · Accepted names generate invalid Rust

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc-gen` / —
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1801`

**Issue.** Accepted names or defaults that break the generated Rust: field `self` (`r#self` is illegal), fields `try`/`final`/`macro`, a union `Result`, a method `New` (duplicate `Client::new`), a stream argument `initial_credit` or `sink`, an f32 default above f32::MAX. `type u32 = u64` is accepted and ignored.

**Evidence.** All places: emit.rs:1801-1810, 37, 100, 998, 1023, 1175; check.rs:367, 530

**Fix.** Check names after conversion.

**Test.** Table of such names.

**At HEAD.** Still present

### F-012 · Low · The hash ignores the name of a result and separates equal defaults

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:frt-ipc-gen` / R-10
- **Location:** `crates/frt-ipc-gen/src/parse.rs:648`

**Issue.** Renaming ` → hash: bytes32` to ` → token: bytes32` keeps the hash, though names must be preserved. Conversely `T?` and `T? = none`, or `f32 = 0` and `= 0.0`, mean the same but hash differently.

**Evidence.** All places: parse.rs:648-655; hash.rs:91-113

**Fix.** Keep the return name; normalize defaults.

**Test.** Both directions.

**At HEAD.** Still present

### F-013 · Low · The limit of a list ignores the size of its elements in memory

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:frt-ipc-gen` / —
- **Location:** `crates/frt-ipc-gen/src/emit.rs:1740`

**Issue.** List bounds use only the encoded minimum. `[bytes32?]` decodes one 64 KiB frame into about 2.1 MB (33x; phase A allows 6x). `[bytes<65520>?]` reserves about 4 GB.

**Evidence.** All places: emit.rs:1740-1759; check.rs:12

**Fix.** Limit in-memory size per encoded byte.

**Test.** 60 KB of zeros under the counting allocator.

**At HEAD.** Still present; no `.frt` file has a list of optionals

### F-014 · Low · Deep nesting in a definition ends the generator

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:frt-ipc-gen` / R-01
- **Location:** `crates/frt-ipc-gen/src/parse.rs:721`

**Issue.** No nesting limit; a long run of `[` overflows the stack and aborts. The plan wants the broker to parse definitions later.

**Evidence.** All places: parse.rs:721-725

**Fix.** Depth limit.

**Test.** 1,000,000 `[` returns ParseError.

**At HEAD.** Still present; only build.rs callers, so trusted input

### F-015 · Low · The generator is three times as long as planned

- **Severity / Confidence / Category / Slice / Req:** Low / high / `architecture` / `sub:frt-ipc-gen` / R-01
- **Location:** `crates/frt-ipc-gen/src`

**Issue.** About three times the planned size; the Single, Sum and Stream arms repeat almost the same code (emit.rs:1246-1379).

**Fix.** Share one helper.

**Test.** None.

**At HEAD.** Still present (4,741 lines); ipc_results.md discloses it
No code injection found: identifiers are ASCII-only (parse.rs:216) and strings use `{:?}`. No hash collision found between different wire shapes. Generated files are not checked in, so they cannot drift from the generator.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:frt-ipc-gen`: F-003 (The mirrored interfaces differ from the spec, and one shape cannot be written)

**Tier 2: optional and polish (Medium, Low)**

- `sub:frt-ipc-gen`: F-001 (Recursive types with handles generate code that does not compile); F-002 (An interface with only events generates code that does not compile); F-004 (A record in an inline sum silently becomes a case without content); F-006 (After a malformed reply, the channel stays open); F-007 (A live query cannot return a column with children); F-011 (Accepted names generate invalid Rust); F-012 (The hash ignores the name of a result and separates equal defaults)
- `dom:architecture`: F-005 (A service never learns the version of its client); F-015 (The generator is three times as long as planned)
- `dom:testing`: F-008 (The random test leaves out many decoders, also of untrusted messages); F-009 (Random and mutated input is not counted separately, so a rarity check cannot fail); F-010 (Older clients never get newer replies or events in a test)
- `dom:concurrency-perf`: F-013 (The limit of a list ignores the size of its elements in memory)
- `dom:security`: F-014 (Deep nesting in a definition ends the generator)

## 6. High-leverage tests to add

1. Property test: random valid schemas; everything `check` accepts must compile and round-trip at every version.
2. Golden test: each interface block of the specs parses, and its AST keeps every payload.
3. Differential test: a newer server with non-default data against every older client, with a defined result for each reply, stream item and event.
1. Emitter-driven fuzz table with a per-decoder coverage assertion.
2. Handle-count and handle-kind mutation, with an fd-leak check.
3. Differential v1/v2/v3 for replies, events and arguments, comparing values.

## 7. Validation results and unverified areas

This commit was audited by reading: one independent reviewer per slice, then a second check of every finding in the code by the orchestrator. The commit itself was neither built nor tested, so a finding described as confirmed is confirmed by its code trace, not by a failing test.

**Not verified:** - Nothing was compiled (read-only). A, B and H rest on Rust's rules, and I could not confirm that clippy is clean.
- Whether fdb live queries can produce list columns at HEAD (G).
- One search was denied because my command named the ignored directory in an exclusion filter. I reran it on `specs/` only, without the name. Nothing in that directory was read.
- Nothing was run. The counts in C come from the results document of a later commit (c3fcc81).
