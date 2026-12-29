# Changelog

## Unreleased

- Sped up repeated [RNA verification](docs/CONTRACT.md#transaction-reads)
  of sparse donors. Short original rows use bounded collection slices.
  Triangle-only meshes avoid a temporary array of loop triples during
  portable live checks.

- Hardened live reads against incomplete RNA columns and inconsistent
  geometry attribute lengths. Geometry and deform reads now share the same
  original-mesh checks, including runtime data and session identity.
- Reduced the packed data retained by failed batches. Recovery can skip
  optional lookup and selection allocations under memory pressure while
  still checking every journal entry and the complete live state.

- Reduced [interrupted-write recovery](docs/TRANSACTIONS.md#failure-and-recovery)
  work. Journal verification uses two bits per planned destination and
  narrows lookups for long journals. After a full live comparison, rollback
  skips untouched groups and can filter partially written groups by vertex.

- Batched nearby native sparse weight reads on
  [qualified Windows builds](docs/INTEGRATION.md#native-deform-reader).
  Verification checks every fresh row in vertex order. Initial native
  captures with graph handlers also use the batched reader.

- Accelerated [live geometry and rig checks](docs/CONTRACT.md#transaction-reads)
  on the two qualified Windows builds. Transactions compare geometry in
  bounded blocks and read bone rest matrices in bulk. The public snapshot
  format, graph update boundaries and weight checks are unchanged.

- Added [guarded staging](docs/TRANSACTIONS.md#stage-several-edits-from-one-source)
  with `Adapter.check_guard`, guarded `preflight` and `preflight_many`.
  Native planners can share the validated donor through `ReadGuard::snapshot`.
  Apply and Revert still verify the live inputs at each write boundary.

- Accelerated ordinary original-mesh capture with dependency graph handlers
  on the [qualified Windows builds](docs/INTEGRATION.md#native-deform-reader).
  The default adapter writes sorted sparse rows directly into owned
  Exchange 1 buffers. Existing wheels, unrecognized builds and evaluated
  captures keep their previous readers. Transaction checks remain separate.

## 0.2.3 — 2026-12-29

- Accelerated [large mesh captures](docs/MEMORY.md#sparse-weight-extraction)
  in background Blender and the idle UI. Eligible meshes copy only vertices
  and weights into a temporary BMesh. Triangle-only meshes skip tessellation.
  Public captures still own their arrays.
- Removed temporary BMeshes from transaction preflight, source guards,
  readback, diagnostics and recovery. Matching geometry is compared in
  bounded blocks and weights are checked one vertex at a time.
- Enabled [native deform reads](docs/INTEGRATION.md#native-deform-reader)
  on two Windows x64 release builds of Blender 4.5.9 LTS and 5.1.2.
  Other builds use streamed RNA. An inconsistent layer or failed native
  read stops verification and preserves the diagnostic through recovery.
- In the [comparison with 0.2.2](docs/PERFORMANCE.md#release-comparison-with-022),
  native capture through checked Revert took 30–42% less time. Both paths
  reduced peak memory. RNA took 8–64% longer, with the largest cost in
  guarded batches.
- [Upgrade](docs/TRANSACTIONS.md#compatibility) by including the new
  `deform` crate, rebuilding the wheel and replacing the matching adapter.
  Restart Blender. Exchange 1, the public API and the Python ABI floor are
  unchanged.

## 0.2.2 — 2026-12-28

- Reduced peak memory on meshes with shape keys. The default reader skips
  their coordinate layers when copying vertex groups into a temporary BMesh.
- Added Blender checks for shape-key copies, base coordinates and meshes
  without a deform layer. See [memory measurements](docs/MEMORY.md#shape-key-memory).
- Named the weight scales and buffer limits used by the adapter and Rust
  bridge. Exchange 1, the public API and the Python ABI floor are unchanged.

## 0.2.1 — 2026-12-28

- Accelerated sparse weight capture for both membership readers, including
  preflight, readback and recovery. Use `adapter.capture(mesh)` with a
  rebuilt wheel and matching adapter. Exchange 1 is unchanged.
- Batched large sets of distinct weights in Apply and Revert. The adapter
  preserves exact f32 values and checks interrupted batches against the
  original plan before recovery.

## 0.2.0 — 2026-12-28

Exchange 1 is unchanged. [Upgrade the adapter and wheel together](docs/TRANSACTIONS.md#compatibility).

- Added preflight and checked Revert for weight edits.
- Added multi-mesh Apply and Revert with source guards, optional vertex
  selection checks and per-target recovery reports.
- Added reversible group plans and a separate Create Groups action for
  sessions with other add-ons' dependency graph handlers. The separate
  action leaves groups in place and requires a fresh review.
- Reduced edit storage and the number of full captures per batch.
  See [measurements](docs/PERFORMANCE.md#batch-measurements).

## 0.1.0 — 2026-12-26

First source release for Blender extension authors.

- Added exchange version 1 for owned mesh and rest-armature snapshots,
  world coordinates, corner topology and sparse memberships.
- Added reversible weight edits with full target checks, readback and
  explicit diagnostics for interrupted writes and recovery failures.
- Added an optional PyO3 bridge and a Blender adapter with a choice of
  temporary BMesh or lower-memory direct membership reads.
- Added a [Rust example](examples/checked_edit.rs), a Windows x64 probe
  extension, offline Blender checks and [synthetic profiles](docs/PERFORMANCE.md).
