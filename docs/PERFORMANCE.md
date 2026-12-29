# Performance

## Release comparison with 0.2.2

The 0.2.3 candidate (`976c8bf`) was compared with the released source
(`v0.2.2`, `1a418cf`) on the two [qualified Windows x64 builds](INTEGRATION.md#native-deform-reader).
The native and RNA columns use the candidate's default capture settings.
For RNA, a separate build used unrecognized source hashes in the layout
selector. The probe checked which reader actually ran. The
[low-memory capture option](MEMORY.md#choosing-a-reader) is independent
of this choice.

Each cycle captured the original meshes and selection, prepared the edits
and any source guard, then completed checked Apply and Revert. The probe
swapped the first two deform groups. The times include write preparation,
graph updates and verification. A separate interrupted Apply tested recovery.

| Blender | Workload | 0.2.2 | Native | RNA | Native change | RNA change |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 LTS | Triangles | 1,421 ms | 830 ms | 1,547 ms | −42% | +8% |
| 5.1.2 | Triangles | 872 ms | 538 ms | 1,005 ms | −37% | +13% |
| 4.5.9 LTS | Shape keys | 3,193 ms | 1,982 ms | 3,374 ms | −35% | +8% |
| 5.1.2 | Shape keys | 3,322 ms | 2,281 ms | 4,157 ms | −30% | +27% |
| 4.5.9 LTS | Guarded batch | 2,109 ms | 1,448 ms | 3,195 ms | −32% | +61% |
| 5.1.2 | Guarded batch | 2,545 ms | 1,676 ms | 3,792 ms | −34% | +64% |

Each row used one Blender process, one warm-up per build and all six
orders of the three packaged adapter and wheel pairs. Times are medians.
Changes are medians of the six within-round percentage differences against
0.2.2. Machine load varied, so compare builds within a row. Native cycles
finished sooner in 35 of 36 pairs, with median main-thread CPU time
reductions of 28–38% across the six comparisons.

The RNA fallback can take longer than 0.2.2 when a guarded transaction
rechecks the same weights throughout a batch.

In the idle Blender UI on the triangle grid, median capture times for
0.2.2, native and RNA were 195, 94 and 105 ms on 4.5.9 LTS, and 111, 72
and 70 ms on 5.1.2. Standalone preflight took 192, 79 and 253 ms on
4.5.9 LTS, and 119, 51 and 178 ms on 5.1.2. These measurements ran
inside the UI event loop and exclude redraw.

The [grid fixture](../tools/large.py) used 100,000 vertices and 336,424
memberships for triangles. The batch used four 50,000-vertex quad grids,
one guarded source and three targets. The [shape-key fixture](../tools/memory.py)
used a 200,000-vertex quad grid with two UV layers, four custom attributes,
Basis and 24 variations.

| Blender | Workload | 0.2.2 | Native | RNA |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 LTS | Triangles | 141 MiB | 54 MiB | 52 MiB |
| 5.1.2 | Triangles | 126 MiB | 44 MiB | 41 MiB |
| 4.5.9 LTS | Shape keys | 252 MiB | 84 MiB | 85 MiB |
| 5.1.2 | Shape keys | 237 MiB | 80 MiB | 80 MiB |
| 4.5.9 LTS | Guarded batch | 87 MiB | 53 MiB | 51 MiB |
| 5.1.2 | Guarded batch | 84 MiB | 69 MiB | 75 MiB |

Memory is the Windows process commit peak through interrupted recovery
minus private usage after setup, before capture. Each cell used a fresh
process and exceeded its setup peak. On both single-mesh fixtures, the
native path stayed within the peak reached by the end of planning. The
guarded batch added less than 3 MiB to that peak on each host. These
single observations include allocator reuse.

The probe checked captured columns, compared applied
and restored weights with an independent dense reference, and required a
stale final target to prevent all writes. An interruption halfway through
the final target's packed runs required verified recovery in reverse order.

## Transaction weight checks

### Interrupted Apply

A 100,000-vertex triangle grid with 336,424 memberships was interrupted
after half its forward runs, reaching 99,547 of 199,094 destinations.
These Windows x64 medians compare `7a5ca26` with indexed journal checks
and selective rollback. Both builds ran in one process per host with
alternating order after warm-up.

| Blender | Native journal weights | Inverse writes | Complete recovery |
|---|---:|---:|---:|
| 4.5.9 LTS | 63.7 → 35.3 ms | 411.9 → 210.9 ms | 511.9 → 283.1 ms |
| 5.1.2 | 75.3 → 46.9 ms | 372.3 → 192.0 ms | 469.8 → 270.4 ms |

The weight column isolates eight paired measurements in the same interrupted
revision, averaging three reads per measurement. Inverse and recovery
medians cover six paired faults. Complete recovery includes graph updates,
the live journal check, inverse writes and final verification. A separate
dense reference checked every restored row. Results depend on which
destinations the write reached and how many distinct weights need restoring.

The [profile command](INTEGRATION.md#reproduce-the-profiles) prints the
installed build's journal weight time and the target restore time through
inverse writes. The latter excludes graph updates and final readback.

### Native row reads

The [native deform reader](INTEGRATION.md#native-deform-reader) groups
nearby sparse rows into [bounded copies](MEMORY.md#choosing-a-reader).
The benefit depends on how closely Blender allocated the rows. Widely
scattered rows can still require one copy per nonempty vertex.
The reader avoids per-membership Python objects and a temporary BMesh.
Other builds use streamed RNA.
The [capture options](MEMORY.md#choosing-a-reader) control preview and
planning reads outside a transaction.

`--profile` reports the native weight comparison separately from the
complete transaction check. This includes reconstructing the expected
rows from the journal during recovery. The weight timings exclude geometry,
the graph refresh and inverse writes.

On the 100,000-vertex triangle grid with 336,424 memberships, the
current probe produced these medians in milliseconds after one warm-up
and six measured rounds. Complete checks include geometry and metadata.
The native column uses both accelerated geometry and batched weight
reads. The last column times weights independently in a separate loop.
Host load can vary between loops, so the columns are not additive.

| Blender | Check | Streamed RNA | Native | Native weights only |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 LTS | Preflight | 226.10 | 12.22 | 8.12 |
| 4.5.9 LTS | Edited state | 211.20 | 12.49 | 9.07 |
| 4.5.9 LTS | Recovery journal | 267.60 | 38.95 | 43.45 |
| 5.1.2 | Preflight | 233.83 | 12.69 | 8.19 |
| 5.1.2 | Edited state | 242.43 | 13.99 | 10.29 |
| 5.1.2 | Recovery journal | 277.17 | 58.49 | 49.30 |

### Previous single-row native reader

On Windows x64, a 100,000-vertex triangle grid had 336,424 memberships.
These medians include geometry and metadata checks. Each comparison
used six timed rounds after warm-up, reversing reader order each round.
All readers saw the same mesh and equivalent plans. Timings vary with load.

| Blender | Check | BMesh (`3f9c67d`) | Streamed RNA (`640501f`) | Native |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 LTS | Preflight | 158 ms | 244 ms | 69 ms |
| 4.5.9 LTS | Apply readback | 181 ms | 263 ms | 81 ms |
| 4.5.9 LTS | Recovery check | 247 ms | 315 ms | 124 ms |
| 5.1.2 | Preflight | 196 ms | 313 ms | 85 ms |
| 5.1.2 | Apply readback | 150 ms | 271 ms | 69 ms |
| 5.1.2 | Recovery check | 203 ms | 313 ms | 173 ms |

Recovery measures the journal check after half of the forward runs.
The benchmark executed the inverse writes and verified the restored
weights separately. This column does not measure total rollback time.

The [profile command](INTEGRATION.md#reproduce-the-profiles) compares
full columns, streamed RNA and native reads in the same wheel when
available. Python allocation measurements exclude Rust buffers and
Blender's own allocations. On Blender 5.1.2, streamed RNA and native
checks each peaked at 3.0 MiB of Python allocations on the 100k grid.
In fresh processes on both hosts, preflight with the native reader
stayed below the setup peak, bounding additional process commit above
the preflight baseline at 9.4 MiB. This bound depends on allocator reuse.

### Previous switch from BMesh to streamed RNA

On Windows x64, a 100,000-vertex triangle grid had 336,424 memberships.
The table compares the BMesh path in `3f9c67d` with direct RNA reads
in `640501f`. Times are medians of six alternating pairs after warm-up.
The recovery column covers the journal check after half the forward
runs completed, excluding inverse writes and final verification.

| Blender | Preflight | Apply readback | Recovery check | Added peak commit at preflight |
| --- | ---: | ---: | ---: | ---: |
| 4.5.9 LTS | 131 → 267 ms | 156 → 278 ms | 173 → 299 ms | 69.6 → ≤8.4 MiB |
| 5.1.2 | 138 → 252 ms | 151 → 250 ms | 182 → 292 ms | 79.1 → ≤7.1 MiB |

Memory measurements used a fresh process for each build and host. The
baseline is private usage just before preflight. The process set a new
commit peak during the BMesh read. Direct reads stayed below the setup
peak, so the table reports an upper bound on the increase. Allocator
reuse and system load vary.

The RNA reader switches to two bulk field reads for wide rows.
On a 20,000-vertex test with 16 memberships per vertex in Blender 5.1.2,
this reduced median weight checking from 129 to 88 ms compared with
iterating individual RNA elements. The previous BMesh read took 28 ms
on the same low-topology fixture of independent quads.

### Previous BMesh measurements

The [profile command](INTEGRATION.md#reproduce-the-profiles) compares full
weight columns with streamed comparison in the same native module.
The following measurements predate direct transaction reads. The
former BMesh reader ran on a triangular grid of 100,000 vertices and
336,424 memberships. Each value is the median of six timed runs after a
warm-up, alternating which path runs first. These Windows x64 measurements
include reading the mesh and checking the plan.

| Blender | Preflight | Check edited state | Check interrupted write |
| --- | ---: | ---: | ---: |
| 4.5.9 LTS | 144.80 → 145.46 ms | 143.40 → 133.57 ms | 182.74 → 161.79 ms |
| 5.1.2 | 142.99 → 134.75 ms | 143.02 → 137.65 ms | 192.58 → 178.75 ms |

Preflight checks the original state. Preflight for Revert checks the
edited state with the same comparison used for Apply readback. The last
column measures journal verification after half the forward runs completed.
It excludes inverse writes and the final check. The probe finishes recovery
and verifies the restored rows against a dense reference. Timings vary with
load. The 4.5 preflight result was effectively flat.

Separate `tracemalloc` runs measured 11.8 → 3.0 MiB peak Python allocations
during preflight on both hosts. The adapter can release each geometry
column after comparison, retaining face offsets for triangulation. It then
compares one sorted weight row at a time. This avoids building 3,091,396
bytes of sparse columns on this fixture, plus any Rust copy needed to
check an edited or interrupted state. At that revision recovery used one byte
per planned destination. See [current journal storage](MEMORY.md#interrupted-writes).

These Python peaks exclude native allocations, including the former
temporary BMesh and the retained Rust edit. All transaction checks and
graph update boundaries remain in place.

## Authoring capture and verification

The [profile command](INTEGRATION.md#reproduce-the-profiles) includes a
100,000-vertex grid with 198,702 triangular faces and 336,424 memberships.
The probe checks corner triples against Blender, compares both weight states
with a dense reference and rechecks the original after Revert.

These measurements predate [vertex-only extraction](MEMORY.md#sparse-weight-extraction).
They show elapsed milliseconds on Windows x64, **v0.2.2 → a21b35f**.
Both native modules and their adapters ran in one process per Blender
version. Each stage had one warm-up and 12 timed pairs, alternating which
build ran first. The table shows medians. System load varied.

| Blender | Capture | Guard check | Check original | Check edited |
| --- | ---: | ---: | ---: | ---: |
| 4.5.9 | 174.0 → 149.4 | 16.9 → 6.0 | 15.0 → 5.2 | 16.0 → 7.1 |
| 5.1.2 | 205.8 → 186.7 | 18.0 → 7.0 | 17.9 → 7.1 | 16.2 → 8.0 |

Capture includes the dependency graph refresh and default membership
reader. The three checks time the native comparison on already captured
data. They exclude capture, plan creation, Blender writes and file I/O.
The standard profile reports each stage for the installed build alone.

The numeric columns occupy 12,244,664 bytes. Previously, a matching check
allocated a second Rust copy of all those columns. A guard or original-state
check now needs at most 64 KiB of numeric scratch at once. The edited-state
check also needs 3,091,396 bytes for the observed sparse rows after geometry
comparison. These sizes exclude metadata, the retained plan, Python-owned
columns, allocator overhead and Blender's temporary BMesh. See the
[comparison contract](CONTRACT.md#capture-and-copy) for mismatch behavior.

## Single-mesh measurements

The [packaged probe](INTEGRATION.md#reproduce-the-profiles) runs
`--profile` on synthetic grids. Each row below compares the original
scalar writer with [batched distinct weights](CONTRACT.md#writing-distinct-values).
Both use the same native BMesh reader and the same installed wheel in one
offline process per host on Windows x64. Arrows show scalar → batched.
Times are medians in milliseconds after one warm-up and three timed swaps
per configuration.

| Blender | Vertices | Blender calls | Write | Checked Apply | Apply CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 | 50,000 | 514 → 514 | 8.9 → 9.4 | 104.6 → 109.6 | 109.4 → 109.4 |
| 4.5.9 | 100,000 | 186,426 → 17,960 | 401.0 → 151.6 | 716.9 → 465.6 | 703.1 → 468.8 |
| 5.1.2 | 50,000 | 514 → 514 | 24.2 → 24.3 | 183.5 → 178.5 | 187.5 → 171.9 |
| 5.1.2 | 100,000 | 186,426 → 17,960 | 368.6 → 155.3 | 701.3 → 486.5 | 703.1 → 468.8 |

Write covers calls into Blender and preparing the blocks. Checked Apply
also includes preparing both batch directions, validation, two captures,
graph updates and readback. The CPU column measures the main thread.
Installation, scene setup, initial preview, the test swap calculation and
independent reference checks are outside these times.

[The fixture](../tools/large.py) swaps two groups. A mask covers every
vertex and a non-deforming group covers alternate vertices. Each deform
group skips a different periodic subset. The smaller grid uses 256 weight
levels per edited group and already batches equal values. It gets no
benefit from the new path. The larger grid has 336,424 memberships and
186,424 distinct edited group/value pairs. Other distributions can give
different results.

The same probe compares the Python fallback reader with native packing.
With batched writes enabled, median preview capture on the 100k grid fell
from 197.9 to 147.6 ms on 4.5.9 and from 207.1 to 140.7 ms on 5.1.2.

## Batch measurements

The historical results below predate direct transaction reads. The
reader choice in the current probe applies to initial capture only.

Run `--batch-profile` for one guarded source and three targets sharing a
rig. Each grid has 50,000 vertices and varied weights. The test retains
an owned guard, three edits and selection evidence. It applies the swap,
reverts it, then interrupts a second application in the third target.
It checks all four meshes against independent dense rows after recovery.

After recording memory peaks, the default capture run times the source
[geometry and rig checks](CONTRACT.md#transaction-reads) separately where
the wheel exposes the live reader. The columns and live cases read the
same original after the graph flush and exclude memberships. The live
case falls back to columns on unqualified hosts.

The same run compares
preflight of the same three plans. It times a fresh source capture and
comparison per target, a streamed guard per target and one grouped
preflight. The last case represents a single synchronous review. Each
method runs once to warm up and six times in rotating order. The timings
exclude initial planning, Apply and Revert.

Apply still takes 14 captures on this fixture. It checks all targets
before writing, checks the guard and each target before its write, reads
each one back and verifies the batch. With external graph handlers the
extra refresh and last-target check bring the count to 15. Revert uses the
same checks. Recovery checks the interrupted target and restores in reverse
order using the original writer.

### Fresh processes

Arrows show scalar → batched writes. Both builds use native membership
packing. BMesh results are medians of three fresh processes
per build and host, reversing the build order for the middle pair. Direct
results are one run per build. Times are elapsed milliseconds. Process
peak commit includes Blender, reference data and retained allocator pages
through recovery.

| Blender | Reader | Write | Apply | Revert | Recovery | Peak commit (MiB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 | BMesh | 582.9 → 181.9 | 1590.7 → 1248.0 | 1510.1 → 1171.2 | 1144.2 → 1160.3 | 342.3 → 347.0 |
| 4.5.9 | Direct | 580.7 → 192.7 | 2448.7 → 2053.8 | 2406.3 → 2014.8 | 1733.2 → 1649.9 | 320.2 → 329.8 |
| 5.1.2 | BMesh | 377.8 → 217.9 | 1288.9 → 1332.9 | 999.5 → 1262.7 | 1090.1 → 1095.5 | 438.5 → 439.5 |
| 5.1.2 | Direct | 721.6 → 194.0 | 2786.4 → 2058.6 | 2544.3 → 2067.2 | 1589.3 → 1578.2 | 412.8 → 421.6 |

System load varied. In the 5.1.2 BMesh runs, writes were faster but median
Apply and Revert took longer. The scalar Apply times alone ranged from
837 to 1,507 ms.

### Same-process comparison

The [paired benchmark](../tools/transactions.py) keeps one BMesh reader,
source guard, three edits and selection evidence in the same process per
host. Run `--batch-profile` and look for the `Paired` lines. Each of five
pairs ran Apply and Revert with each writer, reversing the order every
pair. The scalar case disabled only `_write_block`, as in the
[single-mesh probe](../tools/large.py). The test verified all four original
meshes after the last Revert. These medians in milliseconds exclude preview
and preparation. They cover separate successful transactions, with no
injected failure.

| Blender | Apply | Revert | Apply CPU | Revert CPU |
| --- | ---: | ---: | ---: | ---: |
| 4.5.9 | 1615.5 → 1229.0 | 1589.9 → 1205.6 | 1593.8 → 1218.8 | 1593.8 → 1203.1 |
| 5.1.2 | 1794.3 → 1417.8 | 1748.1 → 1373.5 | 1609.4 → 1343.8 | 1640.6 → 1328.1 |

### Memory

Each target retains the original snapshot and 99,546 destinations at
16 bytes each. The three edits use 4.56 MiB of change records, excluding
capacity and allocation overhead. Packed forward and inverse payloads
are unchanged. The writer sorts at most 8,192 weights at once and
keeps no per-vertex Python journal. At that revision the progress check
used one byte per destination.

The probe replays the packed writes against a call counter outside the timed
runs. This measures writer scratch space with `tracemalloc` separately from
the payloads and Blender's native allocations. On the 100k grid it recorded
289 KiB on both Blender versions. [Layered mesh measurements](MEMORY.md)
cover native process peaks
with UVs, custom attributes and shape keys.

### Safety checks

Both hosts checked all sparse rows against a dense reference after
alternating swaps. A changed mask on the final vertex blocked mutation.
The probe interrupts all three write passes in both directions. It also
checks a silent short write, an unattributed change and rollback halfway
through a packed column. The last test reads every restored membership
through Blender's vertex collections independently of BMesh.

Results exclude host undo, structural additions, external handlers and
product-specific computation. No test imposes timing thresholds.
See [verification and limits](VERIFICATION.md) for the full test scope.
