# Implementation order

Master execution plan across all FRT components, following the milestones in the [runtime design](../specs/frt_design_v1.md#13-order-of-work) and the step breakdowns in each component specification. Updated **2026-12-27**.

<<<<<<< Updated upstream
1. **Finish the core data path.** Broker B3 is done, with [one limit still slightly exceeded](broker_b3_results.md#decision). The [store S1 checks](store_s1_results.md#final-checks) are recorded, and its [8 ms target remains open](store_s1_results.md#open-after-verification) on the VM's disk. Complete [store S2](store_s2_plan.md) for registered live queries. App library A1 and headless UI toolkit U1 are already implemented.
2. **Make two devices work.** Build sync Y3–Y4, the needed store S3 work, and app library A2. The goal is to exchange changes between real devices and build and test an app with two simulated devices. Sync Y1–Y2 are already done. Plan store and sync work together.
3. **Build a usable shared app.** Build UI service U2, broker B4, app library A3–A4, and UI U3: windows, prompts, a shared table, drafts, conflict handling and developer tools. Coordinate B4's permission and data-flow logic with U2's prompt UI.
4. **Add the first 3D view.** Build store S5 for large objects, UI U4 for an isolated GPU process, and server O1 for mailbox and relay. The shared table should be usable on its own before the 3D view is finished.
5. **Support several apps together.** Build broker B5–B6 and store S4: app-to-app channels, passing access, connectors, published views and derived databases.
6. **Expand synchronization.** Build sync Y5–Y6: merging, app-defined algorithms, joint approval and moving data between spaces.
7. **Expand optional servers.** Build server O2–O4: server home and backup, a whole-database server, and moving between server arrangements.
8. **Finish developer and product work.** Complete app library A5's guide, reference and examples before release. Build UI U5 when toolkit-based 3D and games are a priority, including sound and gamepad support. Any versioning work follows the project's current [backwards compatibility policy](../AGENTS.md#backwards-compatibility-policy).
=======
- **Detailed acceptance criteria:** [IPC](../specs/frt_ipc.md), [sandbox](../specs/frt_sandbox.md#9-decided), [broker](../specs/frt_broker.md#8-order-of-work), [store](../specs/frt_store.md#12-order-of-work), [sync](../specs/frt_sync.md#13-order-of-work), [app library](../specs/frt_app.md#10-order-of-work), [UI](../specs/frt_ui.md#8-order-of-work), and [optional servers](../specs/frt_server.md#10-order-of-work).
- **Versioning rule:** while in R&D, update V1 in place without backwards-compatibility layers ([policy](../AGENTS.md#backwards-compatibility-policy)).
- **Sandbox profiles** land with the service that needs them (`Profile::Sync` in Y3, `Profile::Ui` in U2, `Profile::Gpu` in U4, `Profile::Connector` in B6).
>>>>>>> Stashed changes

## 1. Completed foundation

| Step | Component | Status | Results / notes |
| --- | --- | --- | --- |
| **IPC** | `frt-ipc`, `frt-ipc-gen` | Done | [ipc_results.md](ipc_results.md) |
| **B1** | Sandbox (`App`, `App+JIT`, `Store`), `frt-launch`, `frt-escape`, broker core | Done | [sandbox_broker_b1_results.md](sandbox_broker_b1_results.md) |
| **B2** | Packages, signatures, grants in state file, revocation | Done | [broker_b2_results.md](broker_b2_results.md) |
| **B3** | Store on-demand lifecycle, app suspend/freeze/restart, limits, memory pressure | Done | [broker_b3_results.md](broker_b3_results.md). One limit slightly exceeded (6.4 ms vs 5 ms under all loads at once); awaiting sign-off |
| **S1** | Store sessions, one-off queries, writes, SQL statements, indexes, housekeeping | Built | [store_s1_results.md](store_s1_results.md). Small cleanup left before S2 ([S1 cleanup](#2-dependency-table)) |
| **fdb 5** | Reopen handling, `read_ts`, FI-19 (view without contents), FI-21 | Done | [improvements_for_fdb1_results.md](improvements_for_fdb1_results.md) |
| **Y1** | In-process ordered sync exchange and undo/replay | Done | [sync_two_stores_results.md](sync_two_stores_results.md) |
| **Y2** | Identity, Ed25519/HPKE/XChaCha20-Poly1305, `LtHash16`, snapshot join, removal | Done | [sync_y2_results.md](sync_y2_results.md) |
| **A1** | `live_query!`, `LiveTable`, `local_view!`, commands (headless) | Done | [app_a1_results.md](app_a1_results.md) |
| **U1** | Headless retained toolkit on Masonry Core + Vello CPU, bindings, `KeyedList`, dirty rects | Done | [ui_u1_results.md](ui_u1_results.md) |

## 2. Dependency table

"Hard dependencies" are technical prerequisites that must exist before the step can finish (and usually before it starts). "Do not run in parallel with" marks steps that touch the same hot files or IPC definitions and should be serialized.

| Step | Milestone | Scope | Hard dependencies | Do not run in parallel with | Current state |
| --- | --- | --- | --- | --- | --- |
| **S1 cleanup** | M1 | Un-ignore 4 fdb-fixed tests, remove `is_known` in `twins.rs`, fix idle test 60 s harness wakeup, quiet-machine check | S1, fdb 5 | S2 | Ready ([store_s1_results.md](store_s1_results.md#left-to-do)) |
| **[S2](store_s2_plan.md)** | M1 | Live query groups, FI-19 lists without a view, view eviction, regions, real `store.frt` (`Database` + `LiveGroup`) | S1 cleanup, fdb 5, B1–B3 | Y3 (Phases C, F) | Ready; D1–D7 accepted |
| **[Y3](sync_y3_plan.md) (incl. S3a)** | M2 | `frt-net` (iroh direct + mDNS), `Profile::Sync`, broker person key + `SyncControl`, **S3a** (signed own changes + foreign commits in store), network join | Y2, S1, B3 (recommended after **S2**) | S2, B4 (broker loop/proto) | Plan written; waiting on D1–D10 (esp. D2, D7, D10), `sudo`, k8s test def |
| **Y4** | M2 | Receipts, absent devices, log shortening, `LtHash16` copy comparison, moving the home, 6-partner mesh (1,000 devices) | Y3 | S3b, Y5 | Not planned |
| **A2** | M2 | `frt test` with two simulated devices + `t.shuffle()`, `frt build` package compiler/signer | A1, S2, Y3, B2 | A3 | Not planned |
| **U2** | M3 | UI service (`Profile::Ui`): Wayland windows/tabs/panes, subsurfaces, scrolling, popups, IME/clipboard/AccessKit, sync status, prompts UI, invite/pairing UI | U1, B3, S2, Y3 (for status/invites/pairing) | U3 | Not planned; coordinate prompt IPC with B4 |
| **B4** | M3 | Permission prompts, data-flow graph (sources -> drains -> audience), `PickFile`, `OpenPane` | B3, Y3 (space membership/audience) | Y3 (Phase F), B5, B6 | Not planned; coordinate prompt IPC with U2 |
| **A3** | M3 | Drafts, session state, 100 ms `Suspend`/`Stop` persistence, undo, `#[command(retry)]`, conflict surfacing, `done_when` status | A2, B3, Y3 (Y4 for `Received`) | A2, A4 | Not planned; coordinate staging/drafts with U3 |
| **U3** | M3 | Staged edits, held rows when teammates edit a list, conflict display, first usable shared table app | U2, A3, S2, Y3 | U2 | Not planned |
| **A4** | M3 | Developer CLI: `frt run` (real sandbox + live reload), `frt inspect`, `frt check` (schema/query/migration checks) | A3, B3, U2 (S3b for full migration checks) | A3 | Not planned |
| **O1** | M4 (can start after M2/Y3) | `frt-server`: encrypted mailbox and iroh relay (multi-tenant limits, no open relay) | Y3 | O2 | Not planned |
| **S5** | M4 | Large objects: raw + app-divided parts, `objects/` storage, `GetPart`/`GetRange`, ref-count cleanup | S2 (`store.frt` + IPC buffers); Y3/Y4 for sync transfer | S3b, S4 | Not planned |
| **U4** | M4 | Per-app locked GPU process (`Profile::Gpu`, `wgpu`/`naga`), Wayland `dmabuf`/`syncobj` layers, pointer capture, streaming large 3D models in parts | U2 (and **S5** for streaming 20 GB models in parts) | U5 | Not planned |
| **S3b** | M5 (or late M4) | Schema version switching per space, side-by-side table versions, 5,000-row migrations, package attached as large object, broker schema-update support | Y3 (S3a), S5 (for attached package), B2 | S4, S5, Y4 | Not planned |
| **B5** | M5 | App-to-app channels, passing on narrower grants (`PassOn`), broker-sealed buffers (`NewBuffer`/`SendBuffer`), combining grants | B4 | B4, B6 | Not planned |
| **B6** | M5 | Connectors to external HTTPS services, `Profile::Connector` (Landlock port filter + auth injection) | B4, Y3 (`Profile::Sync` pattern) | B4, B5 | Not planned |
| **S4** | M5 | Published views, own queries, derived databases (`ReplicationSource` over IPC channel) | S2, B5 (for cross-app wiring) | S3b, S5, O3 | Not planned |
| **Y5** | M6 | Merging/CRDT tables (counters, sets, fields, list order), `sync app` algorithms, large-object piece sync | Y4, S2, S5 | Y4, Y6, O3 (`frt-store` overlap) | Not planned |
| **Y6** | M6 | Joint approval (2PC within a space), two-step move between spaces, collaborative text CRDT | Y5 | Y5 | Not planned |
| **O2** | M7 | Mailbox server as home, encrypted snapshot backups + recovery-code restore, large-object storage | O1, Y4, S5 | O1, O4 | Not planned |
| **O3** | M7 | Whole-database server: space-list subscriptions, `UNION ALL` local+server views, remote `Submit` + `Offline`, `on server` queries | S2, Y3 (independent of O1/O2) | S4, Y5, O4 | Not planned |
| **O4** | M7 | Switching spaces between none / mailbox / whole-database server, failover to second server, weekly copy verification | O2, O3, Y4 | O2, O3 | Not planned |
| **U5** | M8 (or anytime after U4) | Vello GPU toolkit rendering via U4 for 3D apps, sound and gamepad capabilities, sample game | U4, U3 | U4 | Not planned |
| **A5** | M8 | Developer guide, reference, 3 example apps, semver & IPC version-compatibility checks | M1–M5 (M6–M7 for full feature coverage) | — | Not planned |
| **Release gates** | M8 | Specialist cryptography review ([sync spec](../specs/frt_sync.md#4-keys)), multi-distro sandbox tests (Fedora/Debian/Arch), AMD/Intel GPU validation, all-servers-off full regression | M1–M7 | — | Not planned |

## 3. Milestones and parallel tracks

```mermaid
flowchart TD
    M0["Done: IPC, B1-B3, S1, fdb 5, Y1-Y2, A1, U1"]
    M1["M1: S1 cleanup -> S2 (live queries + store.frt)"]
    M2_Y3["M2a: Y3 + S3a (iroh sync + real keys)"]
    M2_Y4["M2b: Y4 (receipts, 1000-device mesh)"]
    M2_A2["M2b: A2 (frt test 2-device, frt build)"]

    M3_U2["M3a: U2 (UI service) + B4 (prompts/flow)"]
    M3_A3U3["M3b: A3 (drafts/undo) + U3 (shared table) -> A4"]

    M4_O1["M4: O1 (mailbox + relay server)"]
    M4_S5["M4: S5 (large objects)"]
    M4_U4["M4: U4 (GPU process + 3D streaming)"]

    M5_B["M5: B5 (app-to-app) -> B6 (connectors)"]
    M5_S["M5: S3b (schema switch) -> S4 (published views / derived DBs)"]

    M6["M6: Y5 (CRDTs + blob sync) -> Y6 (2PC + text)"]
    M7_O2["M7: O2 (server home/backup)"]
    M7_O3["M7: O3 (whole-DB server)"]
    M7_O4["M7: O4 (switch/failover)"]

    M8["M8: U5 (GPU UI/game), A5 (docs/ABI), crypto review & distro/GPU matrix"]

    M0 --> M1 --> M2_Y3
    M2_Y3 --> M2_Y4
    M2_Y3 --> M2_A2
    M2_Y3 --> M4_O1
    M2_Y3 --> M3_U2
    M2_A2 --> M3_A3U3
    M3_U2 --> M3_A3U3
    M3_U2 --> M4_U4
    M2_Y3 --> M4_S5
    M4_S5 --> M4_U4
    M3_U2 --> M5_B
    M4_S5 --> M5_S
    M5_B --> M5_S
    M2_Y4 --> M6
    M4_S5 --> M6
    M4_O1 --> M7_O2
    M2_Y4 --> M7_O2
    M4_S5 --> M7_O2
    M2_Y3 --> M7_O3
    M7_O2 --> M7_O4
    M7_O3 --> M7_O4
    M3_A3U3 --> M8
    M4_U4 --> M8
    M5_S --> M8
    M6 --> M8
    M7_O4 --> M8
```

### Milestone 1 — Finish the core single-device data path

**Goal:** Live queries work end to end over shared-memory regions with the real `store.frt` IPC interface.

- **Sequential path:** `S1 cleanup` -> `S2` (Phases A -> B/C/D -> E -> F).
  - Inside `S2`, Phases **B** (rights/limits/evictions), **C** (FI-19 lists without a view), and **D** (regions + `store.frt` channels) do not depend on each other once Phase A lands.
- **Safe parallel prep for M2 (optional):**
  - Settle Y3's open decisions (D1–D10, especially D2, D7, D10) and define its Phase I Kubernetes test.
  - Run Y3's standalone, non-overlapping checks: Phase E.1 (iroh mDNS local discovery in network namespaces), Phase D (`frt-net/src/links.rs` pure state machine), or Phase B (`frt-sync` persisted key wraps & split snapshot).
  - **Do not** start Y3 Phases C or F until S2 is merged (shared edits in `writer.rs`, `store_host.rs`, `serve.rs`, and `broker.frt`).

### Milestone 2 — Make two devices work

**Goal:** Two real devices discover each other, sync signed encrypted changes with live queries active, handle joins/removals/receipts, and app authors can test two simulated devices with `frt test`.

- **Step 2a (sequential gate):** `Y3` (includes `S3a`).
  - Inside `Y3`, Phase C (`frt-store` signing & sync) and Phases D/E (`frt-net` rules + iroh) do not depend on each other and can proceed in parallel after Phase A/B before joining in Phase F.
- **Step 2b (parallel tracks once Y3 lands):**

  | Track | Step | Touches |
  | --- | --- | --- |
  | **Track A** | **Y4** | `frt-sync`, `frt-net`, `frt-store/src/sync.rs` |
  | **Track B** | **A2** | `frt-app`, `frt-app-macros`, `frt-package` / CLI (`frt build`, `frt test`) |
  | **Track C (early M4)** | **O1** | New `frt-server` crate (mailbox + iroh relay; only needs Y3) |
  | **Track D (early M3)** | **U2 core** | New UI service crate (Wayland windows, tabs, panes, layers; only needs U1 + B3 + S2) |

### Milestone 3 — Build a usable shared app

**Goal:** Real multi-window desktop UI with prompts, data-flow warnings, a shared table with staged edits/drafts/held rows/conflicts, and developer tooling.

- **Step 3a (parallel, coordinated on prompt IPC contract):**

  | Track | Step | Notes |
  | --- | --- | --- |
  | **Track A** | **U2** | UI service (`Profile::Ui`), Wayland compositing, sync status bar, invitation/pairing UI (Y3 D10), prompt rendering |
  | **Track B** | **B4** | Broker data-flow graph, prompt orchestration, `PickFile`, `OpenPane` |

- **Step 3b (parallel once U2 + B4 + A2 are in place):**

  | Track | Step | Notes |
  | --- | --- | --- |
  | **Track A** | **A3 -> A4** | Drafts, session persistence, undo, retries (`A3`), then `frt run` / `frt inspect` / `frt check` (`A4`) |
  | **Track B** | **U3** | Staged edits, held rows, conflict UI, first shared table app (integrates with A3) |
  | **Track C (early M4)** | **U4 core** | GPU process, `Profile::Gpu`, `wgpu`/`naga` forwarding, Wayland `dmabuf` layers (depends only on U2) |

### Milestone 4 — Add the first 3D view and relay/mailbox server

**Goal:** The shared table pairs with a sandboxed 3D view backed by multi-GB streamed objects, and teams behind separate routers sync through an optional mailbox/relay server.

- **Parallel tracks:**

  | Track | Step | Touches | Notes |
  | --- | --- | --- | --- |
  | **Track A** | **S5** | `frt-store` (`objects/`, `store.frt` `GetPart`/`GetRange`) | Local large-object storage and ref-counting |
  | **Track B** | **U4** | New `frt-gpu` crate, `frt-sandbox` (`Profile::Gpu`), `frt-ui` | Core GPU process runs in parallel with S5; 20 GB part-streaming integrates once S5 lands |
  | **Track C** | **O1** | `frt-server` | Mailbox + iroh relay (can already be completed in M2/M3) |

### Milestone 5 — Support several apps together and schema upgrades

**Goal:** Multiple apps share databases safely via published views, derived databases, app-to-app channels, and HTTPS connectors; spaces migrate cleanly across schema versions.

- **Parallel tracks:**

  | Track | Steps (sequential within track) | Touches |
  | --- | --- | --- |
  | **Track A (Broker)** | **B5 -> B6** | `frt-broker`, `frt-sandbox` (`Profile::Connector`). B5 (app-to-app channels, `PassOn`, buffers) and B6 (connectors) both edit `frt-broker`, so serialize them |
  | **Track B (Store)** | **S3b -> S4** | `frt-store`, `frt-app-schema`. Schema switching + migrations (`S3b`, also unlocks full `frt check` in A4), then published views, own queries, derived databases (`S4`, wires to B5 at the end) |

### Milestone 6 — Expand synchronization

**Goal:** Conflict-free merging (CRDTs), app-defined sync algorithms, large-object sync, joint approval (2PC), cross-space moves, and collaborative text.

- **Sequential path:** `Y5` -> `Y6` (both share `frt-sync` and `frt-store/src/sync.rs`).
- **Can run in parallel with M6:** **O2** (in `frt-server`), **U5** (in `frt-ui` / `frt-gpu`), and **B6** (if still open).

### Milestone 7 — Expand optional servers

**Goal:** Optional server modes for home/backup and whole-database hosting, with lossless switching and failover, while all tests still pass with every server off.

- **Parallel tracks before convergence:**

  | Track | Step | Dependencies | Notes |
  | --- | --- | --- | --- |
  | **Track A** | **O2** | O1, Y4, S5 | Server as home, encrypted backups + recovery code, large-object storage. Can run alongside M6 |
  | **Track B** | **O3** | S2, Y3 | Whole-database server (`UNION ALL` views, remote `Submit`, `on server` queries). Independent of O1/O2; avoid editing `frt-store` at the same time as S4 or Y5 |

- **Convergence:** **O4** (switching between server arrangements, second-server failover, weekly verification) runs after O2 + O3.
- *Optional shortcut:* per the [server spec](../specs/frt_server.md#10-order-of-work), **O3** depends on neither O1 nor O2, so it could be pulled earlier if a server-backed shared app were prioritized ahead of full peer-to-peer sync.

### Milestone 8 — Developer readiness, GPU toolkit, and release gates

**Goal:** Ready for outside developers and real user data.

- **Parallel tracks:**

  | Track | Work | Notes |
  | --- | --- | --- |
  | **Track A** | **U5** | Vello GPU rendering via U4, sound + gamepad capabilities, sample game (can also run anytime after U4 + U3) |
  | **Track B** | **A5** | Guide, reference, 3 example apps, semver + IPC version-compatibility tooling |
  | **Track C** | **Release gates** | Specialist cryptography review ([sync spec](../specs/frt_sync.md#4-keys)), Fedora/Debian/Arch sandbox validation ([sandbox spec](../specs/frt_sandbox.md#6-how-it-is-built)), AMD & Intel GPU testing ([UI spec](../specs/frt_ui.md#9-decided)), and full test suite with all optional servers disabled |

## 4. Shared-file serialization rules

When running work in parallel (separate branches or agents), keep changes to each hotspot sequential:

| Hotspot | Steps that touch it | Rule |
| --- | --- | --- |
| `frt-store` (`writer.rs`, `own.rs`, `serve.rs`, `store.frt`) | S1 cleanup, S2, Y3 (Phase C), S5, S3b, S4, Y5, O3 | Never run two store-modifying steps concurrently |
| `frt-broker` (`serve.rs`, `life.rs`, `store_host.rs`, `broker.frt`) | S2 (Phase D), Y3 (Phase F), B4, B5, B6 | Serialize broker changes; B4 and U2 can run in parallel once their prompt IPC contract is fixed |
| `frt-sync` / `frt-net` | Y3, Y4, Y5, Y6 | Sequential along the sync chain; O1 can proceed after Y3 freezes the wire format |
| `frt-ui` / UI service / `frt-gpu` | U2, U3, U4, U5 | U3 and U4 can run in parallel after U2; U5 follows U4 + U3 |
| `frt-app` / CLI | A2, A3, A4, A5 | Sequential along the app-library chain; runs cleanly in parallel with broker, UI service, and server work |
