# Verification and limits

The [packaged probe](INTEGRATION.md#run-the-probe) passed on Windows x64 with
both the BMesh and direct membership readers. All fixtures are synthetic.

| Blender | Python | NumPy |
| --- | --- | --- |
| 4.5.9 LTS | 3.11.11 | 1.26.4 |
| 5.1.2 | 3.13.9 | 2.3.4 |

The [runner](../tools/check.py) installs the same ZIP in a fresh profile for
each Blender version. It creates separate resource, config, script, extension
and data directories before startup. The probe checks the profile paths,
module origins, requested UI or background mode and offline state. It uses factory settings
with automatic script execution disabled.

## Automated checks

| Check | Coverage |
| --- | --- |
| [Rust example](../examples/checked_edit.rs) | Reordered groups, forward and inverse values, stale replay |
| [Contract](../tests/contract.rs) | Geometry, corner indices, world coordinates, malformed inputs and protected groups |
| [Recovery](../tests/recovery.rs) | 729 sparse weight transitions against a dense reference, interrupted batches in both directions, malformed rows and write journals |
| [Windows deform bridge](../deform/src/lib.rs) | Unsupported builds, wrong mesh identity and vertex count, invalid layer index, inaccessible storage and failure after a valid row |
| [Package](../tools/test_package.py) | ZIP contents, native DLL match, licenses, ABI tag, wheel metadata and RECORD hashes |
| [Live Blender](../tools/live.py) | Original and evaluated meshes, buffer ownership, packed and scalar batches, preflight, readback and rollback |
| [Interactive Blender](../tools/interactive.py) | Saved state, selection, temporary IDs, undo and redo, guarded edits and recovery in the UI event loop |
| [Transactions](../tools/transactions.py) | Three targets, source guards, selection, nested writes, group ownership and conflicts during recovery |

[CI](../.github/workflows/check.yml) runs the Rust, documentation and package
checks. Run the [Blender tests](INTEGRATION.md#run-the-probe) separately.

## What the Blender tests verify

- **Capture.** The probe compares topology and membership columns from both
  readers. It checks transformed coordinates, units, parent order, group
  mapping, absent weights, explicit zeros and empty columns. It compares
  native and Python output byte for byte, including a row split across two
  blocks. Changing the Python buffers after preparation leaves the Rust edit intact.
- **Invalid inputs.** Tests cover incompatible modules, mismatched shapes,
  float widths, byte order, noncontiguous storage, invalid indices, NaN and
  infinity. The thread check uses a mocked identity to avoid calling Blender
  from a worker.
- **Stale plans.** Changes to identities, topology at the same vertex count,
  positions, transforms, units, weights, group order, locks, armature binding
  and rest bones invalidate a plan. The probe also tests Edit Mode, shared
  data, missing or multiple armatures, deleted targets and evaluated meshes.
- **Recovery.** Tests interrupt forward and inverse writes on each target,
  simulate a silent short write, change a source mid-batch and alter an
  earlier target during final verification or recovery. A stale last target
  must prevent all writes. A replacement object must receive no inverse.
  If a selection change interrupts Revert after group removal, recovery
  restores the groups and weights and leaves the selection alone. An
  independent lock change blocks that restoration. A one-step f32 change
  in an unwritten group blocks the inverse. Throwing and silent inverse
  failures must both report an unknown target. The packed tests compare
  partial inverse selections with individual changes in both directions.
  An injected selection allocation failure exercises full-group replay,
  checks the restored weights and verifies that unstarted targets release
  packed batches before rollback. The plans must still pass preflight.
- **Transaction reads.** With temporary BMesh creation and full weight
  column construction disabled, both adapter configurations must still
  check guards, reject changed masks and missing
  zero weights, verify Apply and Revert and recover interrupted writes.
  The probe also tests out-of-order vertices, duplicate and invalid groups,
  nonfinite weights and a missing deform layer. Wide rows exercise
  buffer reuse, width changes, short reads and interrupted writes.
  Short bulk columns must fail capture, including a partial selection
  read before the first write.
- **Native deform reads.** On qualified builds the probe requires native
  guard and edit checks to succeed against an independently captured
  RNA reference. It changes entries around a block boundary and at the
  last vertex, restores a zero in a different storage order and checks
  both directions. Unknown, incomplete and differently typed build metadata
  must still pass matching rows through RNA and reject changed ones.
  The probe rejects another mesh with identical contents, evaluated meshes,
  excess group counts, inconsistent geometry attribute lengths and
  off-thread reads. A simulated runtime mesh must use RNA and still
  detect a changed weight without access to a native address.
- **Portable live checks.** With native qualification disabled, the probe
  checks real RNA rows of widths 0, 1, 7, 8, 9 and 17. It tests growth
  past the slice limit, missing and reordered explicit zeros, and a
  one-ULP weight change. An edit adding an eighth entry must detect
  an unexpected ninth before Revert. Triangle-only checks must reject reordered
  loop triples while avoiding temporary tessellation data.
- **Diagnostics.** A write and its inverse raise exceptions that cannot
  be formatted. The probe checks the cause, recovery fields, tuple
  compatibility and restoration of the other target.
- **Reader failures.** The probe injects failures at preflight, readback,
  journal validation and final verification. It checks the number of write
  calls, the actual weights, the primary diagnostic, the recovery diagnostic
  and the per-target status. A failed journal check must block the inverse.
  A failed final check leaves the result unknown even if the weights match.
- **Distinct weights.** Both readers interrupt the first block before any
  other writes complete. They also interrupt each of the three passes in a
  later block during Apply and Revert. The probe checks every
  restored row against a dense reference. It also checks that a conflicting
  write survives and a silently skipped addition prevents success.
- **Group creation.** Tests cover collisions, interrupted appends, existing
  locks and active group selection. Real dependency graph handlers observe,
  rename or replace groups. The separate Create Groups action must never
  remove an addition, even on failure.

## Measurements

- [Coordinated edits](PERFORMANCE.md#batch-measurements) cover one guarded
  source and three targets, including interrupted Apply and recovery.
- [Single-mesh timings](PERFORMANCE.md#single-mesh-measurements) compare
  Python and native packing at 50,000 and 100,000 vertices.
- [Memory measurements](MEMORY.md) cover both readers on meshes up to
  200,000 vertices with UV maps, attributes and shape keys. The probe checks
  that temporary BMeshes contain no shape-key layers and fingerprints the
  source layers before and after Apply and recovery.

## Before production adoption

Test your extension's undo boundary, file reloads, handlers, additional
input checks and representative workloads. Evaluated meshes remain read-only.
The interactive probe uses a factory UI and synthetic operators. It does
not cover production assets, third-party add-ons or other platforms.
The [coexistence tests](../example/COEXISTENCE.md) use the same Baton revision
in both modules. See the [release checklist](../RELEASING.md) before distribution.
