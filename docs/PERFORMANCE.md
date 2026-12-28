# Performance

## Batch measurements

Run [the packaged probe](INTEGRATION.md#reproduce-the-profiles) with
`--batch-profile`. Each reader runs in a fresh offline Blender process on Windows x64. The fixture has one
source and three targets sharing a rig. Each connected grid has 50,000
vertices, four existing groups and varied sparse weights. The test retains
an owned read guard, three native edits and original selection evidence.
It applies the swap, reverts it, then interrupts a second application
inside the third target. Independent dense rows are checked after recovery.

This batch takes 14 full captures during Apply, down from 17. Preflight
checks the first target last, immediately after its guards. The final pass
includes the last target's just-completed readback. With foreign graph
handlers, an extra refresh and last-target check bring the count to 15.
Each later target still gets a fresh source and target check before writing.
Revert uses the same checks. Recovery restores targets in reverse order.

### Edit storage

On x64 each of these three edits has 99,546 destinations. Previously, beyond
the original snapshot, each needed a 24-byte change and an 8-byte optional
weight per destination, plus a second weight table with 168,211 memberships
and 50,001 offsets. The new representation uses 16 bytes per destination
including both optional values. Across all targets that is **4.56 MiB instead
of 13.54 MiB** of element storage, excluding spare capacity and allocator
overhead. This calculation excludes unchanged snapshot data, batch payloads
and Blender allocations.

### Time by stage

Single runs in milliseconds with compact edits.
Capture spans four meshes. Prepare covers the three native calls.
Apply includes payload generation, preflight, guard checks, graph updates,
writes, immediate readback and final verification. The two verification
columns are subsets of Apply and cover target checks only. Readback covers
three targets. Final covers the two earlier targets. Recovery times
the reverse unwind and its checks, excluding work before the injected failure.

| Blender | Reader | Capture | Prepare | Apply | Readback | Final | Revert | Recovery |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 | BMesh | 424.6 | 29.3 | 1910.2 | 319.1 | 207.7 | 1859.3 | 1230.5 |
| 4.5.9 | Direct | 823.7 | 31.4 | 3737.4 | 694.4 | 495.6 | 4075.1 | 2127.9 |
| 5.1.2 | BMesh | 457.2 | 31.9 | 2045.0 | 341.6 | 227.7 | 1988.7 | 1229.2 |
| 5.1.2 | Direct | 895.3 | 31.8 | 3542.4 | 669.0 | 450.0 | 3392.0 | 2067.8 |

### Before and after

Both builds used the same fixture and timing code. The earlier build kept
both weight tables and repeated the first prewrite check and last readback.
Main-thread CPU time excludes scheduling delays and work on other threads. Windows [process counters](MEMORY.md) include
Blender, dense reference data and retained allocator pages. Peak commit
includes everything since process start through the interrupted transaction
and verified recovery. BMesh results below are medians of three runs per
build in fresh processes, with the build order reversed for the middle
pair. Direct results are one run per build. All pairs used the same reader
and no foreign handlers. Arrows show earlier → compact.

| Blender | Reader | Apply elapsed ms | Apply CPU ms | Revert CPU ms | Recovery CPU ms |
| --- | --- | ---: | ---: | ---: | ---: |
| 4.5.9 | BMesh | 2496.3 → 2016.7 | 2296.9 → 1921.9 | 2234.4 → 1921.9 | 1359.4 → 1281.2 |
| 4.5.9 | Direct | 3866.7 → 3737.4 | 3562.5 → 3562.5 | 3703.1 → 3593.8 | 2109.4 → 2062.5 |
| 5.1.2 | BMesh | 2258.1 → 2045.0 | 2218.8 → 2015.6 | 1968.8 → 1984.4 | 1343.8 → 1265.6 |
| 5.1.2 | Direct | 4098.5 → 3542.4 | 4015.6 → 3515.6 | 3687.5 → 3359.4 | 2156.2 → 2000.0 |

| Blender | Reader | Peak commit through Apply (MiB) | Peak commit through recovery (MiB) | Peak working set (MiB) |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 | BMesh | 343.5 → 334.3 | 352.2 → 334.3 | 350.2 → 335.9 |
| 4.5.9 | Direct | 348.0 → 337.9 | 359.1 → 346.1 | 342.3 → 332.9 |
| 5.1.2 | BMesh | 452.2 → 442.3 | 464.2 → 446.4 | 367.6 → 352.7 |
| 5.1.2 | Direct | 436.6 → 424.3 | 451.9 → 428.2 | 360.7 → 339.9 |

The reduction in retained edit data and number of captures is deterministic.
Elapsed time and process peaks vary with system load, allocator reuse and
other scene data. No timing threshold is enforced. Host undo, review history,
structural additions and external handlers are outside these measurements.

## Single-mesh measurements

Windows x64, 2026-12-26. These measurements predate coordinated edits.
Run [the probe](INTEGRATION.md#reproduce-the-profiles) with `--profile` to
repeat the workload on the current build. See [memory measurements](MEMORY.md)
for meshes with UVs, custom attributes and shape keys.

Milliseconds, median of three measured swaps after one warm-up per connected
grid. The development baseline read memberships directly and batched equal
replacements. The optimized build used read-only BMesh capture and packed
replacements. The current probe uses BMesh and packed writes.

| Blender | Vertices | Capture before → after | Checked apply before → after | Copy and validate after | Test transfer after |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 LTS | 50,000 | 111.1 → 50.0 | 240.3 → 122.6 | 1.64 | 3.92 |
| 5.1.2 | 50,000 | 121.5 → 52.4 | 254.8 → 127.5 | 1.75 | 4.05 |
| 4.5.9 LTS | 100,000 | 223.2 → 98.9 | 786.5 → 349.6 | 2.95 | 8.26 |
| 5.1.2 | 100,000 | 242.4 → 109.9 | 850.7 → 358.4 | 3.18 | 8.90 |

[The fixture](../tools/large.py) alternates a swap of two deform groups in a reordered
palette. A mask covers every vertex and a non-deforming group covers alternate
vertices. Each deform group skips a different periodic subset. Weights use exact
binary fractions. The 250 × 200 grid has 168,211 memberships and 256 levels per
edited group. The 400 × 250 grid has 336,424 memberships and 186,424 distinct
edited group/value pairs. Size and weight diversity both change between grids.
Compare implementations within each row.

### Where the time went

100,000 vertices, median ms. Sparse reads are included in capture. The last three
columns are components of checked apply, measured separately in each sample.
Component medians need not sum to the overall median.

| Blender | Sparse read | Two recaptures | Blender writes | Remaining apply work |
| --- | ---: | ---: | ---: | ---: |
| 4.5.9 LTS | 178.9 → 80.6 | 449.6 → 203.4 | 228.4 → 123.3 | 106.5 → 23.6 |
| 5.1.2 | 195.8 → 86.0 | 488.1 → 214.1 | 246.2 → 118.2 | 116.4 → 25.5 |

- Capture reads variable-length rows with `BMDeformVert.items()` on a temporary
  BMesh and sorts them by group. Edge endpoints and corner indices use direct
  integer attributes with a collection fallback. The adapter never writes the
  BMesh back. Building it costs additional native memory and can copy custom
  data. Attribute-heavy production meshes need separate measurement.
- Rust sorts by group, exact weight bits and vertex. Repeated weights still use
  one Blender call per group/value pair. Distinct single-vertex replacements
  share two byte columns per group. Python binds the group's add method once
  and still calls it for each distinct replacement. On the larger grid this
  reduces 186,426 Python batches to four per direction, including two removals.
  On the 50k grid both versions use 514 batches per direction. The sort adds
  overhead there, offset by faster recapture.
- Remaining apply work includes preparing both batch directions, validation
  copies, comparisons and cleanup. The Python allocation peak while materializing
  both directions on the larger grid fell from 49.6 MB to 3.1 MB on both hosts.
  This separate `tracemalloc` sample excludes native storage in Rust and Blender.
  It does not measure total process peak.
- Timers exclude installation, startup, grid creation and independent correctness
  checks. The transfer phase measures the probe operation and edit construction.
  No matching or surface projection runs.

### Safety checks

Both hosts checked all sparse rows against a dense reference after alternating
swaps. A changed mask on the final vertex blocked mutation. Injecting an exception
halfway through a packed column triggered verified rollback. The test read every
restored membership through Blender's vertex collections independently of BMesh.

[The standard suite](../tools/live.py) also compares packed and scalar batches in
both directions with adjacent f32 weights, compares topology and membership
rows on mixed polygons and loose geometry, and checks UV and shape key data.
See [verification and limits](VERIFICATION.md) for the full test scope.
