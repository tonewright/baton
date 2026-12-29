# Native memory on layered skins

[Run the packaged checks](INTEGRATION.md#reproduce-the-profiles)
with `--memory`. Each combination of Blender version, mesh and reader gets
a fresh offline process and profile. Each memory value is a single observation.
Memory and elapsed time vary with allocator reuse and system load.

## Choosing a reader

Use `baton.Adapter(native)` for faster initial captures. To skip the
temporary BMesh on initial capture, use `baton.Adapter(native, low_memory=True)`.
Both configurations [read live rows directly](PERFORMANCE.md#transaction-weight-checks)
during preflight, guard checks, readback and recovery. The
[native deform reader](INTEGRATION.md#native-deform-reader) processes up
to 256 vertices per batch. At full capacity the descriptors use 4 KiB
and the copy requests and vertex ranges use 8 KiB together. The payload
buffer grows on demand up to 16 KiB for ordinary batches, including any
gaps. A row wider than that budget is copied on its own. Scratch therefore
uses at most 12 KiB plus the larger of 16 KiB and the widest raw row,
plus a reusable vector of decoded pairs and allocator overhead. Empty
and single-membership rows need no decoded vector. Nothing is retained
between checks.

The RNA fallback keeps up to eight pairs of scratch buffers during one
check. Each pair holds group IDs and weights for one row width, with
one copy in Python arrays and one in Rust. Reusing the buffers never
reuses the previous row's values.

## Interrupted writes

The adapter prepares both directions before writing. Its journal references
immutable vertex bytes for finished runs and copies partial IDs on failure.
An empty journal checks the entry state without allocating progress data.
For a nonempty journal with `N` planned destinations, Rust holds
`ceil(N / 4)` bytes for entry, base, middle or complete stages. A long
journal can also build a temporary index over the sorted changes. It uses
at most `4 × (floor(N / 16) + 1)` bytes of offsets. The index is dropped
before the live row comparison. These figures exclude the existing packed
runs, Python binding arguments and allocator overhead.

If the index allocation fails, Rust searches the sorted changes directly.
If the required stage allocation fails, recovery reports `memory` and
does not authorize an inverse for that target.

After verification the adapter skips untouched groups and reuses complete
groups from the prepared inverse. A nearly complete group with many
short runs can also reuse that inverse. Filtering a partial group needs a temporary
selection mask of one byte per mesh vertex or a set of written IDs when
that is estimated to be smaller. The set estimate is 64 bytes per ID and
actual usage depends on the Python allocator. Filtering streams at most
1,024 IDs and their corresponding values per output block. This trades
some Python scratch space for fewer Blender calls. No selection data
is used as evidence for subsequent verification.

On failure the adapter releases packed batches and journals for unstarted
targets before recovery and clears those references for started targets
on exit. Keeping a `BatchError` alive can still retain the caller's plans
and local variables from the failing call through its traceback.

## Sparse weight extraction

### Captures with dependency graph handlers

The default adapter checks for pre- or post-update handlers after its
normal graph refresh. On [qualified builds](INTEGRATION.md#native-deform-reader)
with the matching wheel it reads the original mesh directly. This path
creates no Blender IDs, BMesh, extra graph update or undo step.

The reader counts memberships in blocks of vertex descriptors, allocates
exactly `4 × (vertices + 1) + 8 × memberships` payload bytes and reopens
the layer. It checks identity and layout again before reading and sorting
each row into the three [owned columns](CONTRACT.md#capture-and-copy).
The count pass reads up to 64 KiB of descriptors at a time without
reading any weight payload. Its scratch is released before allocating
the output. No Blender address survives the allocation boundary.
The fill pass uses the same bounded batches as transaction verification.

An older wheel, unknown build, runtime mesh or initially missing deform
layer keeps the usual BMesh path. An inconsistent layer, failed read,
lost eligibility after sizing or mismatched total aborts capture.
Evaluated inspection, explicit low-memory mode and calls during a
transaction keep their existing readers. The standalone `baton.capture`
function has no wheel and retains its previous behavior.

The [sparse profile](INTEGRATION.md#reproduce-the-profiles) also compares
complete captures of a 200,000-vertex grid with 24 non-Basis keys and
a post-update handler. Disabling just the new capability exercises the
previous full BMesh reader. One warm-up and six alternating measurements
per reader gave these background medians on Windows x64.

| Blender | Full BMesh | Direct capture |
| --- | ---: | ---: |
| 4.5.9 LTS | 425 ms | 180 ms |
| 5.1.2 | 278 ms | 146 ms |

These are whole snapshot times. The measurements below isolate the sparse
stage with no graph handlers.

### Captures without dependency graph handlers

The default reader uses a smaller BMesh for fresh original captures in
Object Mode when the mesh has at least 100,000 corners, a
vertex group and editable object and mesh data without overrides. A graph
update handler or active Baton transaction disables that path. The corner
threshold limits the cost of extra graph updates on small meshes. It is
a performance choice and does not limit the exchange.

In interactive Blender, this path needs a window, an unlocked interface
and no running render. A modal operator or animation playback in any
window disables it. The adapter leaves active and selected objects alone
and does not request an undo step. The host still owns undo for writes.
Use the direct reader if your capture must avoid temporary Blender IDs.

The adapter creates one temporary mesh with the source vertex count and
one unlinked object in `bpy.data`. It checks the source and sole destination in the
overridden context before running Blender's Copy Vertex Groups to Selected
operator with undo disabled. It checks group names and order before loading
the temporary BMesh. It explicitly removes the object and mesh before
packing or on failure. The source and selected scene objects are untouched.
Blender's operator uses the editable selection as its destination list in
[4.5.9](https://raw.githubusercontent.com/blender/blender/v4.5.9/source/blender/editors/object/object_vgroup.cc)
and [5.1.2](https://raw.githubusercontent.com/blender/blender/v5.1.2/source/blender/editors/object/object_vgroup.cc).

If the operator cannot run or the copied palette differs, Baton imports
the source mesh as usual. A missing deform layer after a successful copy
triggers a direct read. Evaluated captures, low-memory reads and all edit
transactions skip the operator. This keeps operator-driven graph
updates outside the interval between a preflight check and a write.

### Measurements

Run [`--sparse-profile`](INTEGRATION.md#reproduce-the-profiles) on Windows
x64, adding `--interactive` for the UI measurements. The grid has
200,000 vertices, two UV maps, custom attributes, Basis
and 24 other shape keys. Each cell compares the full BMesh input with
the vertex-only input. Both use the same Rust membership packer.

| Mode | Blender | Median extraction | Added peak commit |
| --- | --- | ---: | ---: |
| Interactive | 4.5.9 LTS | 131.03 → 84.96 ms | 172.59 → 27.38 MiB |
| Interactive | 5.1.2 | 131.88 → 92.57 ms | 143.99 → 25.30 MiB |
| Background | 4.5.9 LTS | 205.75 → 132.61 ms | 170.79 → 28.63 MiB |
| Background | 5.1.2 | 203.47 → 151.42 ms | 164.15 → 25.29 MiB |

Timings cover six alternating pairs after a warm-up per reader in the same
process. Memory uses one fresh process per reader and host. Added peak
commit subtracts private usage just before extraction from peak commit
through extraction. If startup masks that peak, the probe also reports the
private memory increase while both the BMesh and packed columns are live.
These figures exclude capture of the other columns, plan preparation and
checked Apply. Compare readers within a row. The UI and background runs
were recorded separately under different system loads.

The probe checks group IDs, offsets and weights against the dense reference
and compares their bytes with the direct reader. It checks that the smaller
BMesh contains no edges, faces, shape keys or custom point vectors. It
fingerprints the source layers again at the end.

## Shape-key memory

The following measurements predate direct transaction reads.

On Blender 4.5.9 and 5.1.2, `use_shape_key=False` reads base coordinates
but still copies every key into a new BMesh. Initializing the BMesh with
one temporary integer per vertex skips those copies and preserves the fast
path for meshes without a deform layer. The reader still copies UVs and
other attributes. The direct reader and meshes without shape keys use
the same paths as v0.2.1.

Values show v0.2.1 → updated reader in MiB on Windows x64.
Both grids have two UV maps, custom attributes, Basis and 24 additional
shape keys. Added commit subtracts private memory just before capture
from peak commit through checked Apply. Both peaks include Blender and the scene.

| Blender | Vertices | Peak commit | Added commit | Peak working set |
| --- | ---: | ---: | ---: | ---: |
| 4.5.9 | 100k | 548.9 → 461.4 | 213.8 → 127.5 | 545.0 → 447.9 |
| 4.5.9 | 200k | 893.8 → 696.2 | 432.4 → 236.6 | 875.5 → 682.0 |
| 5.1.2 | 100k | 661.7 → 560.9 | 231.0 → 130.3 | 560.6 → 463.7 |
| 5.1.2 | 200k | 987.7 → 777.2 | 432.1 → 221.9 | 891.9 → 687.3 |

The `--memory` probe records one capture and checked Apply per process.
A separate timing comparison used both adapters with the same native wheel
and mesh in one process per Blender version and grid. After one warm-up per
adapter, six pairs alternated which adapter ran first. Each cycle captured
the original weights, prepared an edit, applied it and reverted it. Values
are median elapsed milliseconds per operation. Individual runs varied
with system load.

| Blender | Vertices | Capture | Checked Apply | Checked Revert |
| --- | ---: | ---: | ---: | ---: |
| 4.5.9 | 100k | 190.0 → 145.8 | 633.7 → 563.7 | 636.0 → 548.5 |
| 4.5.9 | 200k | 330.0 → 284.8 | 1118.0 → 987.5 | 1104.8 → 975.0 |
| 5.1.2 | 100k | 177.4 → 175.0 | 704.5 → 611.1 | 654.1 → 617.1 |
| 5.1.2 | 200k | 380.1 → 352.4 | 1444.3 → 1383.0 | 1392.6 → 1248.6 |

## Distinct weight writes

The [v0.2.1 writer comparison](PERFORMANCE.md#memory) used the 200k keyed
mesh before the reader skipped shape-key layers. Each cell shows
scalar → batched in MiB, one fresh process per build on Windows x64.
Peaks include scene setup and checked Apply. Added commit subtracts
private memory at the ready point. The probe checks the layer fingerprints
again after interrupting a second write and verifying recovery.

| Blender | Reader | Peak commit | Added commit | Peak working set |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 | BMesh | 890.9 → 891.1 | 434.1 → 431.1 | 872.9 → 873.4 |
| 4.5.9 | Direct | 568.9 → 573.3 | 112.9 → 111.1 | 557.4 → 562.0 |
| 5.1.2 | BMesh | 992.1 → 986.9 | 431.4 → 433.8 | 895.6 → 891.6 |
| 5.1.2 | Direct | 664.4 → 666.2 | 112.3 → 113.2 | 575.9 → 577.1 |

Added commit changed by −3.0 to +2.4 MiB. The choice of
membership reader still has a much larger effect on this fixture.

## Measurements

These Windows x64 measurements from 2026-12-26 predate native membership
packing and batched distinct weights.

All memory figures are MiB. Paired values show **BMesh → direct**.
Peak commit and peak working set include Blender, Python, the extension and the
loaded scene. Added commit subtracts private usage at the ready point from peak
commit through checked application, separately for each run. The first BMesh
column shows the change in private usage across the first `from_mesh` call.

| Blender | Grid and layers | First BMesh | Peak commit | Added commit | Peak working set |
| --- | --- | ---: | ---: | ---: | ---: |
| 4.5.9 | 200k plain | 106.4 | 488.5 → 391.7 | 214.8 → 117.1 | 465.9 → 375.1 |
| 4.5.9 | 200k layers | 191.1 | 622.8 → 444.7 | 307.6 → 130.3 | 599.4 → 422.9 |
| 4.5.9 | 100k keys | 125.1 | 559.3 → 397.6 | 226.9 → 68.2 | 544.0 → 384.6 |
| 4.5.9 | 200k keys | 276.2 | 910.6 → 561.9 | 470.0 → 120.5 | 883.8 → 538.6 |
| 5.1.2 | 200k plain | 115.4 | 568.7 → 476.0 | 219.6 → 127.6 | 471.6 → 379.9 |
| 5.1.2 | 200k layers | 182.4 | 715.6 → 537.9 | 301.9 → 129.7 | 612.9 → 439.0 |
| 5.1.2 | 100k keys | 133.3 | 656.1 → 490.2 | 230.9 → 65.2 | 561.9 → 399.4 |
| 5.1.2 | 200k keys | 279.2 | 1010.8 → 655.2 | 476.7 → 122.3 | 901.6 → 553.9 |

The first BMesh load cost and the following times are in milliseconds. Capture
includes that first load in the BMesh run. Application includes two more full
captures, validation, writes and verification. These timings include
instrumentation. Use [the timing profiles](PERFORMANCE.md) for repeated samples.

| Blender | Grid and layers | First BMesh load | Capture | Checked apply |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 | 200k plain | 47.8 | 241.9 → 428.8 | 780.2 → 1186.6 |
| 4.5.9 | 200k layers | 85.6 | 292.8 → 418.1 | 924.1 → 1165.6 |
| 4.5.9 | 100k keys | 54.5 | 167.1 → 204.8 | 480.3 → 583.5 |
| 4.5.9 | 200k keys | 130.2 | 372.9 → 481.3 | 1049.1 → 1454.6 |
| 5.1.2 | 200k plain | 57.4 | 291.7 → 415.0 | 906.8 → 1169.4 |
| 5.1.2 | 200k layers | 81.9 | 291.2 → 433.6 | 839.7 → 1202.8 |
| 5.1.2 | 100k keys | 59.2 | 180.2 → 245.8 | 472.5 → 598.0 |
| 5.1.2 | 200k keys | 123.4 | 365.4 → 469.1 | 1080.2 → 1275.6 |

## Scope and limits

- [The benchmark](../tools/memory.py) uses the [varied skin generator](../tools/large.py)
  with 500 × 400 or 500 × 200 vertices. The `layers` fixture adds two UV maps,
  point vectors, edge and face integers, and floating-point corner colors.
  The `keys` fixture includes those layers, Basis and 24 additional shape keys.
  The `plain` fixture has the same skin without
  the extra layers.
- The ready point follows fixture construction, dependency graph update,
  tessellation, layer fingerprinting and Python garbage collection. The test
  reads Windows `GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX`.
  It records private usage, peak commit and working set figures at ready,
  capture, preparation and application. The Python input is released after
  preparation. The peak covers a single successful transaction, ending before
  independent verification and fault injection.
- The counters include native allocations and retained allocator pages.
  They cannot isolate the Rust heap or attribute every committed page to
  BMesh. The first load delta measures process growth while making the copy.
  Later loads can reuse or release memory. A prior lifetime high-water mark
  can hide a smaller peak during the test, which the runner flags.
- The 2026-12-26 build stored an 8-byte optional value per changed destination
  alongside a 24-byte change. This saved 6.08 MiB relative to duplicating
  all 398,190 changes in the 200k fixture. See the [batch comparison](PERFORMANCE.md#batch-measurements)
  for the newer compact representation. Both readers prepare forward and
  inverse batches before weight mutation.
- The test compares sparse rows against an independent dense reference and
  fingerprints the UV, attribute and shape key data before and after the edit.
  For both readers on the 200k keyed mesh, a mask change on the final vertex
  must stop the write. A subsequent interruption inside a packed column must
  restore all weights and leave the fingerprints unchanged. Both configurations
  fail the test if they request a BMesh during transaction checks.
- These are synthetic single-target measurements. A host holding a source,
  projection index, preview history or undo stack needs its own measurements.
