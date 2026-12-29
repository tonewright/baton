# Changelog

## Unreleased

- Reject inconsistent native deform layer metadata. Use RNA when build
  identifiers are incomplete. Keep failed read diagnostics through recovery.
- [Read live deform rows in Rust](docs/INTEGRATION.md#native-deform-reader)
  for transaction checks on qualified Windows x64 Blender builds. Other
  builds use streamed RNA checks. Both paths reduced peak memory in the
  [comparison with 0.2.2](docs/PERFORMANCE.md#release-comparison-with-022).
  RNA can take longer than 0.2.2, especially for guarded batches.
  No change to the exchange format.
- Removed temporary BMeshes from transaction reads, including diagnostics
  and recovery. The [RNA fallback](docs/PERFORMANCE.md#transaction-weight-checks)
  uses bounded bulk reads on wide rows.
- [Check transaction weights one vertex at a time](docs/PERFORMANCE.md#transaction-weight-checks)
  during preflight, readback and recovery. Guard checks and group changes
  use the same path. Public captures still return owned arrays.
- Reduced memory and time for [sparse weight extraction](docs/MEMORY.md#sparse-weight-extraction)
  during large captures in background Blender and the idle UI. Evaluated
  meshes, low-memory reads and transactions keep their existing readers.
- Read positions from the built-in point attribute and construct corner
  triples directly when every face is triangular. Mixed meshes still use
  Blender's tessellation.
- Compare matching guard and edit snapshots in bounded blocks. Readback
  also retains the observed sparse weights while merging the planned changes.
  Exchange 1 and the public API are unchanged.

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
