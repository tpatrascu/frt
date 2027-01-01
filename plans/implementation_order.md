# Implementation order

Master execution plan across all FRT components, following the milestones in the [runtime design](../specs/frt_design_v1.md#13-order-of-work) and the step breakdowns in each component specification. Updated **2026-12-28**.

- **Detailed acceptance criteria:** [IPC](../specs/frt_ipc.md), [sandbox](../specs/frt_sandbox.md#9-decided), [broker](../specs/frt_broker.md#8-order-of-work), [store](../specs/frt_store.md#12-order-of-work), [sync](../specs/frt_sync.md#13-order-of-work), [app library](../specs/frt_app.md#10-order-of-work), [UI](../specs/frt_ui.md#8-order-of-work), and [optional servers](../specs/frt_server.md#10-order-of-work).
- **Known issues:** failures that are not explained or not corrected yet are in [known_issues.md](known_issues.md).
- **Versioning rule:** while in R&D, update V1 in place without backwards-compatibility layers ([policy](../AGENTS.md#backwards-compatibility-policy)).
- **Sandbox profiles** land with the service that needs them (`Profile::Sync` in Y3, `Profile::Ui` in U2, `Profile::Gpu` in U4, `Profile::Connector` in B6).

## 1. Completed foundation

| Step | Component | Status | Results / notes |
| --- | --- | --- | --- |
| **IPC** | `frt-ipc`, `frt-ipc-gen` | Done | [ipc_results.md](ipc_results.md) |
| **B1** | Sandbox (`App`, `App+JIT`, `Store`), `frt-launch`, `frt-escape`, broker core | Done | [sandbox_broker_b1_results.md](sandbox_broker_b1_results.md) |
| **B2** | Packages, signatures, grants in state file, revocation | Done | [broker_b2_results.md](broker_b2_results.md) |
| **B3** | Store on-demand lifecycle, app suspend/freeze/restart, limits, memory pressure | Done | [broker_b3_results.md](broker_b3_results.md). One limit slightly exceeded (6.4 ms vs 5 ms under all loads at once); awaiting sign-off |
| **S1** | Store sessions, one-off queries, writes, SQL statements, indexes, housekeeping | Done | [store_s1_results.md](store_s1_results.md). The [final checks](store_s1_results.md#final-checks) are recorded; missing the 8 ms target on the VM's disk is [accepted](store_s1_results.md#accepted-after-verification) |
| **S2** | Live query groups, lists without a view, view eviction, regions, real `store.frt` (`Database` + `LiveGroup`) | Done | [store_s2_results.md](store_s2_results.md). The design holds for one app and for a few. 16 *visible* apps with the same data make a commit [7 to 9 ms longer](store_s2_results.md#decided-apps-that-take-nothing-lose-their-views); hidden ones lose their views |
| **fdb 5** | Reopen handling, `read_ts`, FI-19 (view without contents), FI-21 | Done | [improvements_for_fdb1_results.md](improvements_for_fdb1_results.md) |
| **Y1** | In-process ordered sync exchange and undo/replay | Done | [sync_two_stores_results.md](sync_two_stores_results.md) |
| **Y2** | Identity, Ed25519/HPKE/XChaCha20-Poly1305, `LtHash16`, snapshot join, removal | Done | [sync_y2_results.md](sync_y2_results.md) |
| **A1** | `live_query!`, `LiveTable`, `local_view!`, commands (headless) | Done | [app_a1_results.md](app_a1_results.md) |
| **U1** | Headless retained toolkit on Masonry Core + Vello CPU, bindings, `KeyedList`, dirty rects | Done | [ui_u1_results.md](ui_u1_results.md) |

## 2. Dependency table

"Hard dependencies" are technical prerequisites that must exist before the step can finish (and usually before it starts). "Do not run in parallel with" marks steps that touch the same hot files or IPC definitions and should be serialized.

| Step | Milestone | Scope | Hard dependencies | Do not run in parallel with | Current state |
| --- | --- | --- | --- | --- | --- |
| **[Y3](sync_y3_plan.md) (incl. S3a)** | M2 | `frt-net` (iroh direct + mDNS), `Profile::Sync`, broker person key + `SyncControl`, **S3a** (signed own changes + foreign commits in store), network join | Y2, S1, B3, S2: all done | B4 (broker loop/proto) | All phases [done](sync_y3_results.md), except for the [long random runs](sync_y3_results.md#h--prove-that-it-holds) of H. D1–D12 accepted |
| **[Y4](sync_y4_plan.md)** | M2 | **Passing on changes of others (phase A), names (phase B)**, receipts, absent devices, log shortening, `LtHash16` copy comparison, moving the home, 6-partner mesh (1,000 devices) | Y3 | S3b, S5, Y5, O1 (phases C, D) | **In progress:** phases A and B done ([results](sync_y4_results.md)), so O1, U2 and B4 can go on. The long random runs are open |
| **[A2](app_a2_plan.md)** | M2 | `frt test` with two simulated devices + `t.shuffle()`, `frt build` package compiler/signer | Phases A–C: A1, B2 (done). D, E: Y3 (phase C). F: S2 (phase D) | A3 | All phases done ([results](app_a2_results.md)), and [decided](app_a2_results.md#decisions-of-phase-h): U2 has to ask for changes before the frame begins, except that `frt-b1-app` stays until Y3 is merged; D1–D9 accepted, D2 and D3 with changes |
| **[U2](ui_u2_plan.md)** | M3 | UI service (`Profile::Ui`): Wayland windows/tabs/panes, subsurfaces, scrolling, popups, IME/clipboard/AccessKit, sync status, prompts UI, invite/pairing UI | Phases A–E: U1, B3, S2. F: contract of B4. G: Y3, Y4 (phase B) | U3, Y4 (phase G) | **In progress:** phases A to F and H are built, and [asking early](ui_u2_results.md#asking-early) as well ([results](ui_u2_results.md)). G needs Y4 (phase B). Phase J waits for a laptop with GNOME |
| **[B4](broker_b4_plan.md)** | M3 | Permission prompts, data-flow graph (sources -> drains -> audience), `PickFile`, `OpenPane` | B3, Y3 (space membership/audience), Y4 (phase B, for names) | Y3 (Phase F), B5, B6 | **In progress:** phase A, the [contract with U2](broker_b4_plan.md#31-the-contract-with-the-ui-service), and phase B, the map of data flows, are built ([results](broker_b4_results.md)). Phase C is next. D1–D9 accepted |
| **A3** | M3 | Drafts, session state, 100 ms `Suspend`/`Stop` persistence, undo, `#[command(retry)]`, conflict surfacing, `done_when` status | A2, B3, Y3 (Y4 for `Received`) | A2, A4 | Not planned; coordinate staging/drafts with U3 |
| **U3** | M3 | Staged edits, held rows when teammates edit a list, conflict display, first usable shared table app | U2, A3, S2, Y3 | U2 | Not planned |
| **A4** | M3 | Developer CLI: `frt run` (real sandbox + live reload), `frt inspect`, `frt check` (schema/query/migration checks) | A3, B3, U2 (S3b for full migration checks) | A3 | Not planned |
| **[O1](server_o1_plan.md)** | M4 (can start after M2/Y3) | `frt-server`: encrypted mailbox and iroh relay (multi-tenant limits, no open relay) | Phases A, B: none. From C: Y3, **Y4 (phase A)** | O2, Y4 (phases C, D) | Phases A, B and E done (`frt-box`, `frt-server`, `Profile::Server`, `frt-escape --server`, [installing and running one](../docs/server.md)); D1–D10 accepted (D5, D8, D9 with changes). **Next: [B2](server_o1_plan.md#61-b2--a-space-with-1000-devices)**, so that changes reach 1,000 devices. It only touches `frt-box` and `frt-server`, so it can run next to Y4. Then C, which needs it. C and D not at the same time as Y4; waiting on a rented computer for Phase G |
| **[S5](store_s5_plan.md)** | M4 | Large objects: raw + app-divided parts, `objects/` storage, `GetPart`/`GetRange`, ref-count cleanup | S2 (`store.frt` + IPC buffers); Y3 (phase C) for rows of other devices; B4 (phase E) for picked files. Transfer between devices is Y5 | Y4, S3b, S4, Y5, O3 | Plan written; D1–D9 proposed, waiting on you |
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
    M0["Done: IPC, B1-B3, S1-S2, fdb 5, Y1-Y2, A1, U1"]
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

    M0 --> M2_Y3
    M2_Y3 --> M2_Y4
    M2_Y3 --> M2_A2
    M2_Y4 -->|"phase A"| M4_O1
    M2_Y3 --> M3_U2
    M2_Y4 -->|"phase B"| M3_U2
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

### Milestone 1 — Finish the core single-device data path (done)

**Goal:** Live queries work end to end over shared-memory regions with the real `store.frt` IPC interface.

- **Reached** on 2026-12-28 with [S2](store_s2_results.md).
- **What can run next to Y3** without touching the same files:
  - [A2](app_a2_plan.md) phases A–C (`frt new`, `frt build`, keys), D and E (tests with two devices, shuffling), F (the channel to the store), G (random runs, planted mistakes) and H (measurements) are done.
  - [O1](server_o1_plan.md) phases A, B and E (the mailbox without devices, and how to run it) are done. B2 (a space with 1,000 devices) can run next to the others too.

### Milestone 2 — Make two devices work

**Goal:** Two real devices discover each other, sync signed encrypted changes with live queries active, handle joins/removals/receipts, and app authors can test two simulated devices with `frt test`.

- **Step 2a (sequential gate):** `Y3` (includes `S3a`).
  - Inside `Y3`, Phase C (`frt-store` signing & sync) and Phases D/E (`frt-net` rules + iroh) do not depend on each other and can proceed in parallel after Phase A/B before joining in Phase F.
- **Step 2b (parallel tracks once Y3 lands).** Y4 begins with its phases A and B, which are small, because O1, U2 and B4 wait for them:

  | Track | Step | Touches |
  | --- | --- | --- |
  | **Track A** | **Y4** | `frt-sync`, `frt-net`, `frt-store/src/sync.rs` |
  | **Track B** | **A2** | `frt-app`, `frt-app-macros`, `frt-package` / CLI (`frt build`, `frt test`) |
  | **Track C (early M4)** | **O1** | New `frt-server` and `frt-box` crates, also for phase B2, which comes before C. Phases C and D also touch `frt-net` and `frt-sync`: after Y4 phase A, and not at the same time as its other phases |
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
| `frt-store` (`writer.rs`, `own.rs`, `serve.rs`, `store.frt`) | S2, Y3 (Phase C), Y4, S5, S3b, S4, Y5, O3 | Never run two store-modifying steps concurrently |
| `frt-broker` (`serve.rs`, `life.rs`, `store_host.rs`, `broker.frt`) | S2 (Phase D), Y3 (Phase F), Y4 (Phase B), B4, U2 (Phase G), B5, B6 | Serialize broker changes; B4 and U2 can run in parallel on their [contract](broker_b4_plan.md#31-the-contract-with-the-ui-service) (`shell.frt`), until phase G of U2 adds pairing |
| `frt-sync` / `frt-net` | Y3, Y4, O1 (Phases C, D), U2 (Phase G), Y5, Y6 | Sequential along the sync chain. O1 and U2 take a turn in it with these phases, after Y4 phases A and B |
| `frt-ui` / UI service / `frt-gpu` | U2, U3, U4, U5 | U3 and U4 can run in parallel after U2; U5 follows U4 + U3 |
| `frt-app` / CLI | A2, A3, A4, A5 | Sequential along the app-library chain; runs cleanly in parallel with broker, UI service, and server work |
