# Capture and checked application on larger skins

Windows x64, 2026-12-26. [Run both packaged profiles](INTEGRATION.md#run-the-probe)
with `--profile`. The ordinary run retains the smaller fixture and the refusal
and recovery suite. All runs used fresh offline profiles. Both versions passed.
See [native memory measurements](MEMORY.md) for the later comparison of
direct and BMesh reads with UVs, custom attributes and shape keys.

## Results

Milliseconds, median of three measured swaps after one warm-up per connected
grid. The development baseline read memberships directly and batched equal
replacements. The optimized build used read-only BMesh capture and packed
replacements. The current probe exercises the optimized path. The earlier
build is included here for historical comparison only. Times vary with
system load. No assertion depends on time.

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

## Where the time went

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

## Safety checks

Both hosts checked all sparse rows against a dense reference after alternating
swaps. A changed mask on the final vertex blocked mutation. Injecting an exception
halfway through a packed column triggered verified rollback. The test read every
restored membership through Blender's vertex collections independently of BMesh.

[The standard suite](../tools/live.py) also compares packed and scalar batches in
both directions with adjacent f32 weights, compares topology and membership
rows on mixed polygons and loose geometry, and checks UV and shape key data.
Full preflight, readback, rollback target checks and rollback verification remain
in place. [First milestone limitations](VERIFICATION.md#before-production-adoption)
still apply.
