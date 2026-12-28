# Changelog

## Unreleased

- Added public preflight, checked Revert, coordinated weight edits and owned
  read guards. Failures report individual target states and recovery details.
- Added explicit append-only group plans and optional original vertex selection
  evidence. See [transaction limits and migration](docs/TRANSACTIONS.md).
- Added an explicit Create Groups action for sessions with other add-ons'
  dependency-graph handlers. It never removes groups and requires fresh review.
- Reduced retained edit and recovery data and avoided redundant batch captures.
  See [measurements](docs/TRANSACTIONS.md#batch-measurements).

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
