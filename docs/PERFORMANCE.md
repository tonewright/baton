# Performance

## Batch measurements

Run [the packaged probe](INTEGRATION.md#reproduce-the-profiles) with
`--batch-profile`. Each reader runs in a fresh offline Blender process on Windows x64. The fixture has one
source and three targets sharing a rig. Each connected grid has 50,000
vertices, four existing groups and varied sparse weights. The test retains
an owned read guard, three native edits and original selection evidence.
It applies the swap, reverts it, then interrupts a second application
inside the third target. Independent dense rows are checked after recovery.

This batch takes 14 full captures during Apply. Preflight
checks the first target last, immediately after its guards. The final pass
includes the last target's just-completed readback. With foreign graph
handlers, an extra refresh and last-target check bring the count to 15.
Each later target still gets a fresh source and target check before writing.
Revert uses the same checks. Recovery restores targets in reverse order.

### Native membership packing

Both builds use the same [fixture](../tools/transactions.py). Arrows show
v0.2.0 → native packing. The default BMesh results are medians of three
fresh processes per build and host, with build order reversed for the middle
pair. Direct results are one run per build. All runs used Windows x64 with
no foreign dependency graph handlers.

Elapsed and main-thread CPU times are in milliseconds. Capture spans the
four meshes. Apply includes payload generation, preflight, guards, graph
updates, writes, readback and final verification. Recovery covers restoring
the targets in reverse order and verifying them. CPU time excludes scheduling
delays and work on other threads. System load varied. The direct reader used
less CPU on both hosts but took longer on 4.5.9 in the single timed run.

| Blender | Reader | Capture elapsed | Apply elapsed | Apply CPU | Revert CPU | Recovery CPU |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 | BMesh | 409.3 → 254.1 | 1880.0 → 1369.7 | 1875.0 → 1343.8 | 1484.4 → 1343.8 | 1171.9 → 906.2 |
| 4.5.9 | Direct | 895.0 → 932.3 | 3780.2 → 4034.0 | 3703.1 → 2140.6 | 3671.9 → 2390.6 | 2375.0 → 1500.0 |
| 5.1.2 | BMesh | 523.7 → 285.1 | 2242.9 → 1627.2 | 1968.8 → 1515.6 | 1921.9 → 1296.9 | 1265.6 → 890.6 |
| 5.1.2 | Direct | 1488.4 → 536.9 | 4302.8 → 2437.9 | 3640.6 → 2156.2 | 3468.8 → 2656.2 | 2234.4 → 1671.9 |

[Process peaks](MEMORY.md) include Blender, the reference data, the full
transaction sequence and memory retained by allocators. The Rust packer
uses a reusable row and up to 64 KiB of staging space per column. A BMesh
still copies mesh layers, which can dominate memory on meshes with shape keys.

| Blender | Reader | Peak commit (MiB) | Peak working set (MiB) |
| --- | --- | ---: | ---: |
| 4.5.9 | BMesh | 349.8 → 350.6 | 334.3 → 337.0 |
| 4.5.9 | Direct | 332.4 → 326.9 | 323.6 → 316.6 |
| 5.1.2 | BMesh | 440.5 → 441.3 | 349.9 → 350.9 |
| 5.1.2 | Direct | 423.7 → 425.6 | 335.8 → 337.9 |

Each target retains the original snapshot and 99,546 changed destinations.
At 16 bytes per destination the three edits need 4.56 MiB of change records,
excluding capacity and allocation overhead. See the [v0.2.0 measurements](https://github.com/tonewright/baton/blob/v0.2.0/docs/PERFORMANCE.md)
for edit storage, capture counts and earlier results.

## Single-mesh measurements

Run [the probe](INTEGRATION.md#reproduce-the-profiles) with `--profile`.
Arrows show Python fallback → native packing in the same packaged adapter
using BMesh. Each path gets one warm-up and three
measured swaps per grid. Each pair reverses the order of the previous pair.
Times are medians in milliseconds. Capture includes the sparse read. Checked
Apply includes two new captures and excludes the initial preview.

| Blender | Vertices | Capture elapsed | Apply elapsed | Capture CPU | Apply CPU |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 | 50,000 | 102.6 → 56.4 | 257.2 → 155.7 | 93.8 → 46.9 | 250.0 → 156.2 |
| 4.5.9 | 100,000 | 200.2 → 112.8 | 720.9 → 532.4 | 187.5 → 109.4 | 718.8 → 531.2 |
| 5.1.2 | 50,000 | 94.1 → 58.7 | 226.9 → 151.4 | 93.8 → 46.9 | 218.8 → 156.2 |
| 5.1.2 | 100,000 | 198.3 → 119.7 | 700.1 → 683.6 | 203.1 → 109.4 | 703.1 → 671.9 |

[The fixture](../tools/large.py) alternates a swap of two deform groups in a reordered
palette. A mask covers every vertex and a non-deforming group covers alternate
vertices. Each deform group skips a different periodic subset. Weights use exact
binary fractions. The 250 × 200 grid has 168,211 memberships and 256 levels per
edited group. The 400 × 250 grid has 336,424 memberships and 186,424 distinct
edited group/value pairs. Size and weight diversity both change between grids.
Compare implementations within each row.

The default reader still builds a temporary BMesh and calls
`BMDeformVert.items()` for each vertex. Rust sorts the memberships and
fills typed columns in blocks. Both paths use the same packed writes.
Repeated weights share a Blender call. The larger grid still needs a
`VertexGroup.add` call for each distinct single-vertex replacement.
On the 100k grid in Blender 5.1.2, median recapture time fell from 399.5 to
268.9 ms, while the unchanged Blender write step took 368.6 ms compared
with 264.8 ms. The resulting improvement in total Apply time was only 2%.

Startup, mesh construction and independent correctness checks are outside
the timers. The test operation swaps two groups. Results exclude host undo,
structural additions, external handlers and product-specific computation.
No test imposes timing thresholds.

### Safety checks

Both hosts checked all sparse rows against a dense reference after alternating
swaps. A changed mask on the final vertex blocked mutation. Injecting an exception
halfway through a packed column triggered verified rollback. The test read every
restored membership through Blender's vertex collections independently of BMesh.

[The standard suite](../tools/live.py) also compares packed and scalar batches in
both directions with adjacent f32 weights, compares topology and membership
rows on mixed polygons and loose geometry, and checks UV and shape key data.
See [verification and limits](VERIFICATION.md) for the full test scope.
