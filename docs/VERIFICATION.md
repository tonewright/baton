# Verification and limits

## What the checks cover

The [packaged probe](INTEGRATION.md#run-the-probe) passed on Windows x64
in Blender 4.5.9 LTS and 5.1.2. The same ZIP was installed into a fresh
profile for each run. These checks use synthetic data.

| Check | Coverage |
| --- | --- |
| [Rust example](../examples/checked_edit.rs) | Reordered groups, forward and inverse values, stale replay |
| [Contract](../tests/contract.rs) and [recovery](../tests/recovery.rs) | Invalid geometry, sparse merge, protected groups and rollback of interrupted batches |
| [Package](../tools/test_package.py) | ZIP contents, native DLL match, license texts, ABI tag, wheel metadata and RECORD hashes |
| [Live Blender](../tools/live.py) | Ownership, refusals, both membership readers, checked write and recovery |
| [Coordinated transactions](../tools/transactions.py) | Three-target failures and inverses, source and selection invalidation, structural ownership, nested edits, foreign module, graph callbacks and recovery conflicts |
| [Varied weights](PERFORMANCE.md) | 50k and 100k vertices, packed writes, independent readback after interruption |
| [Memory](MEMORY.md) | Layered meshes up to 200k vertices, shape keys and process memory |

The package and live checks through 100k vertices were repeated after adding
dependency notices. The memory and [two-module](../example/COEXISTENCE.md)
results come from earlier runs.

## Initial timing baseline

These figures precede the BMesh reader and packed writes. See the
[larger mesh profiles](PERFORMANCE.md) for subsequent measurements.

Windows x64, 2026-12-26. [Reproduction commands](INTEGRATION.md#run-the-probe).
Cargo 1.95.0 and PyO3 0.30.1. The Windows CPython 3.11 stable ABI wheel
in the same development ZIP ran on both installations.

| Blender | Python | NumPy | Capture ms | Copy and validate ms | Test transfer ms | Checked apply ms |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 4.5.9 LTS | 3.11.11 | 1.26.4 | 16.916 | 0.117 | 0.434 | 37.319 |
| 5.1.2 | 3.13.9 | 2.3.4 | 16.348 | 0.108 | 0.403 | 35.619 |

One local release run, one warm-up and five timed samples per version. Each cell is
the median for that stage. [The fixture](../tools/live.py) has 2,500 disconnected
quads, 10,000 vertices, 5,000 loop triangles, 20,002 memberships, four groups and
three bones. The timer excludes startup, installation, fixture creation and the
separate allocation probe. No pass criterion uses elapsed time.

- Capture includes view-layer update, tessellation, bulk reads and the Python
  traversal of variable-length memberships. Conversion includes all metadata and
  array copies into Rust, entry into detached work and initial validation.
- Transfer measures the probe swap, edit validation and construction of expected
  weights and inverse edits. It exercises no projection or matching.
- Apply includes batching in both directions, packing indices, preflight recapture,
  group mutation and full readback. A few repeated weights batch well. Distinct
  values can require a separate RNA call per membership.
- Each capture produces eight numeric buffers totaling 510,024 logical bytes.
  Each native read copies them into eight owned vectors. A successful cycle reads
  three snapshots including the initial input. The Python capture's traced peak
  in a separate sample was 581,831 bytes on 4.5 and 581,775 on 5.1. These are
  `tracemalloc` observations, excluding untraced native allocations. Rust also
  allocates metadata, validation maps, the expected sparse result, forward and
  inverse changes and batch storage. Total process peak was not measured.

## Initial test coverage

- Rust core and workspace runs passed two unit tests, five contract tests and
  [a dense reference check](../tests/recovery.rs) of 729 transitions including
  rollback after each batch prefix. Formatting and Clippy with warnings denied passed.
- [The runner](../tools/check.py) created user resources, config, scripts, extensions
  and data files directories before each install. It used factory startup, offline
  mode and disabled auto-execution. The test checked profile paths, native and
  script origins, background mode and offline state. No user scenes were opened.
- Both packaged runs checked transformed coordinates and units, loop-to-vertex
  resolution against Blender's triangles, parent indices, reordered groups,
  non-deforming and unrelated memberships, explicit zeros, absent weights, empty
  columns, a swap and its inverse. Overwriting Python inputs after preparation
  left the owned edit intact.
- Refusals included incompatible versions and edit types, wrong field shape,
  float width, endianness, noncontiguous storage, invalid indices, mapping and
  parent identity cases, NaN and infinity. The main-thread guard was tested with
  a mocked thread identity, without accessing Blender from a worker.
- Live stale checks covered replacement objects, mesh data, same-size topology
  changes, positions, units, transforms, weights, group locks, order and rename,
  armature reassignment, rest geometry, deform flags, modifier settings, shared
  meshes, missing and multiple armatures, deletion and mesh and rig Edit Mode.
  Same-size and subdivided evaluated captures were read-only. Original geometry
  remained independently editable with subdivision present.
- The test interrupted actual group writes after three batches with an exception
  and with a silent short write. Both restored the original memberships. Replacing
  the target after three batches caused `rollback_failed` and no inverse write to
  the replacement. See [the contract](CONTRACT.md#ownership-and-editing).

## Before production adoption

Exercise the host's additional dependencies, decide its group creation and skinning
policy and integrate successful edits with interactive undo. Test handler reentrancy,
file reload and real asset sizes before interactive use. No write
correspondence for evaluated meshes is implemented. No UI, production assets,
cross-platform builds or different-revision consumer coexistence were tested here.
The separate [coexistence note](../example/COEXISTENCE.md) covers two same-revision
builds. See the [release checklist](../RELEASING.md) for distribution checks.
