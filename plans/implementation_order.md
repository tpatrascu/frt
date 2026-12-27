# Implementation order

This is a proposed order across components, following the milestones in the [runtime design](../specs/frt_design_v1.md#13-order-of-work). Component steps can overlap; this is not a dependency graph. Check each component plan for its prerequisites and exit checks before starting it.

1. **Finish the core data path.** Broker B3 is done, with [one limit still slightly exceeded](broker_b3_results.md#decision). The [store S1 checks](store_s1_results.md#final-checks) are recorded, and its [8 ms target remains open](store_s1_results.md#open-after-verification) on the VM's disk. Complete [store S2](store_s2_plan.md) for registered live queries. App library A1 and headless UI toolkit U1 are already implemented.
2. **Make two devices work.** Build sync Y3–Y4, the needed store S3 work, and app library A2. The goal is to exchange changes between real devices and build and test an app with two simulated devices. Sync Y1–Y2 are already done. Plan store and sync work together.
3. **Build a usable shared app.** Build UI service U2, broker B4, app library A3–A4, and UI U3: windows, prompts, a shared table, drafts, conflict handling and developer tools. Coordinate B4's permission and data-flow logic with U2's prompt UI.
4. **Add the first 3D view.** Build store S5 for large objects, UI U4 for an isolated GPU process, and server O1 for mailbox and relay. The shared table should be usable on its own before the 3D view is finished.
5. **Support several apps together.** Build broker B5–B6 and store S4: app-to-app channels, passing access, connectors, published views and derived databases.
6. **Expand synchronization.** Build sync Y5–Y6: merging, app-defined algorithms, joint approval and moving data between spaces.
7. **Expand optional servers.** Build server O2–O4: server home and backup, a whole-database server, and moving between server arrangements.
8. **Finish developer and product work.** Complete app library A5's guide, reference and examples before release. Build UI U5 when toolkit-based 3D and games are a priority, including sound and gamepad support. Any versioning work follows the project's current [backwards compatibility policy](../AGENTS.md#backwards-compatibility-policy).

The detailed steps and acceptance criteria are in the [broker](../specs/frt_broker.md#8-order-of-work), [store](../specs/frt_store.md#12-order-of-work), [sync](../specs/frt_sync.md#13-order-of-work), [app library](../specs/frt_app.md#10-order-of-work), [UI](../specs/frt_ui.md#8-order-of-work), and [server](../specs/frt_server.md#10-order-of-work) specifications. Sandbox profiles follow the services they protect, as described in the [sandbox specification](../specs/frt_sandbox.md).
