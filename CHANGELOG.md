# Changelog

## Unreleased

- Added exchange version 1 for owned mesh and rest-armature snapshots,
  world coordinates, corner topology and sparse memberships.
- Added reversible weight edits with full target checks, readback and
  explicit diagnostics for interrupted writes and recovery failures.
- Added an optional PyO3 bridge and a Blender adapter with a choice of
  temporary BMesh or lower-memory direct membership reads.
- Added a [Rust example](examples/checked_edit.rs), a Windows x64 probe
  extension, offline Blender checks and [synthetic profiles](docs/PERFORMANCE.md).
