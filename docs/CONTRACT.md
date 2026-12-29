# Exchange contract, version 1

This is an in-process contract for cooperating extensions. A snapshot represents one mesh
and one rest armature in the active scene. Capture and application run synchronously on
Blender's main thread. The adapter checks both objects in Object Mode in the active view
layer. The mesh must have exactly one Armature modifier. It must be enabled in the
viewport and use vertex groups, without envelopes or a mask.
See the [integration guide](INTEGRATION.md) for setup and error handling.

## Identity and space

Indices start at zero and are stable within the captured revision. The dictionary passed to
`baton::python::copy` has `contract = 1` and the following metadata.

| Field | Meaning |
| --- | --- |
| `ids` | Five distinct nonzero u64 session IDs in scene, mesh object, mesh data, rig object, armature data order. Object names have no identity role. |
| `binding` | Nonempty opaque string. The Blender adapter records modifier persistent ID, preserve-volume and multi-modifier flags. |
| `evaluated` | Boolean. False reads original base mesh data even with modifiers. True inspects dependency graph geometry and can include pose or other deformation. Never write evaluated rows, even at matching counts. |
| `metres_per_unit` | Positive finite f64. Use the scene length scale, or one metre per unit with units disabled. |
| `mesh_world`, `rig_world` | Blender local to world affine 4×4 matrices, nested rows of finite f64 values multiplying column vectors. Final row [0, 0, 0, 1]. |
| `bones` | Ordered tuples (unique name, optional parent index, deform flag, rest matrix, positive finite length). Bone order follows the armature. Roots have None, parents precede children. Rest maps bone space to armature space. Length is in armature units. |
| `groups` | Tuples (unique name, optional bone index, locked flag) in vertex-group index order. Resolve exact names including non-deforming bones. An unrelated group maps to None. A bone may have no group. |

Names are nonempty Unicode without NUL. No suffix stripping, alias inference, case folding
or implicit group creation. Duplicate names in either table or an inconsistent mapping
invalidate the snapshot. Consumers decide which mapped bones participate.

Use `Snapshot::world_positions()` for absolute metres in Blender axes, Z up.
For a bone-local point multiply by rest then rig world, then scale the resulting XYZ by
metres per unit. Translation scales too. Directions omit translation. Forward transforms
can flatten an axis. The consumer must check invertibility when needed, confirm alignment
and choose how to handle reflections, degeneracies and winding. No pose, normals, UVs,
shape key deltas, bind inverses or alignment decisions cross this contract.

## Numeric columns

All buffers are direct, aligned and C-contiguous in native byte order. The exact PEP 3118
formats are `i` (signed i32, NumPy intc) and `f` (f32). Use rank one for a column and rank
two for a table, including empty tables. Row counts fit signed 32 bits. All floats must
be finite. Buffer shape, format and layout are checked before copying each array. Rust
validates cross-column relationships before use.

| Field | Format and shape | Domain |
| --- | --- | --- |
| positions | f [V,3] | Mesh-local vertex coordinates, V positive |
| edges | i [E,2] | Two distinct vertex IDs per edge, including loose edges |
| face_offsets | i [F+1] | Face spans in corner order, first 0, last C, at least three corners per face |
| corners | i [C] | Vertex ID per corner, repetitions across faces allowed |
| triangles | i [T,3] | Loop triangle rows in face order, n−2 triples of distinct corner IDs inside each n-sided face |
| offsets | i [V+1] | Nondecreasing membership boundaries from 0 to M, empty spans allowed |
| members | i [M] | Group indices strictly increasing within each vertex span |
| weights | f [M] | One [0,1] value per entry. Explicit zero and absence differ. |

Each span is half open. `vertex_triangles()?` resolves corner rows to [u32,3] vertex triples
without reordering. These are structural checks. They do not prove manifoldness, geometric
validity or completeness of an arbitrary tessellation. Sparse order is canonical by group.
No weight pruning, normalization, storage limit or game rule is implied.

## Ownership and editing

### Capture and copy

`adapter.capture(mesh)` returns Python-owned columns and metadata. With a
dependency graph handler installed, the default adapter can read original
mesh weights directly on [qualified builds](INTEGRATION.md#native-deform-reader).
The three sparse columns are then writable, non-overlapping memoryviews
of one Python bytearray. Retaining one view keeps the whole allocation
alive. Consume the buffer formats above without assuming a concrete
container type or resizable storage.

The default fallback uses a temporary BMesh for memberships only. It
checks vertex count and indices and frees the BMesh before returning.
Use `baton.Adapter(native, low_memory=True)` to request direct RNA on
every build. All readers sort memberships by group and read topology
from the requested mesh.

For [eligible UI and background captures](MEMORY.md#sparse-weight-extraction)
Baton populates the BMesh from a temporary mesh containing only vertices
and their group data. The copy operator can update Blender's dependency
graph. Baton runs it only during a fresh original capture, before collecting
the remaining fields. Preflight, writes, guard recaptures and recovery
never invoke this operator.

The adapter reads the built-in point attribute `position` when its type,
domain and length match the vertex collection. Otherwise it reads vertex
coordinates. When every face spans exactly three corners, triangle rows are
consecutive triples of corner IDs in face order. All other meshes use
Blender's loop triangles. Both paths return writable, owned columns.

For BMesh and RNA capture with the matching wheel, the adapter packs
sparse rows in Rust on Blender's main thread. It sorts one vertex at a
time and appends native-endian blocks to Python arrays. Temporary output
buffers hold up to 64 KiB per column.
The module-level `baton.capture` and adapters with a v0.2.0 wheel use the
Python implementation. Both produce the same writable columns.

Keep the buffers stable during `baton::python::copy`, including against
native writers outside the GIL. PyO3 copies every column and extracts owned
metadata. Buffer exports end before the call returns. Move the owned snapshot
into `py.detach`, call `validate()?` and run the operation there.

Keep the dictionary and its buffers stable for the entire duration of
guard and edit checks too. A successful comparison with a validated plan
checks the metadata, numeric layouts and all values while holding the GIL.
Geometry comparisons copy up to 64 KiB of whole rows at a time. Guards and
checks against the original state also compare memberships this way.
Checking the edited state copies the three sparse columns together for
the merge with the planned changes. A mismatch triggers full validation
for diagnostics and always fails, even if a subsequent read matches.
The dictionary methods for group mutation and partial-write recovery use
full owned copies.

### Transaction reads

With the matching native module, the adapter [checks the live mesh](PERFORMANCE.md#transaction-weight-checks)
at each transaction boundary. It checks the current identities, binding,
units, transforms, rest bones, palette and geometry. No successful check
or Blender address carries over to another target or graph revision.
It releases the geometry before reading weights. It checks every vertex in index order against the
original, the planned result or the state allowed by the write journal.
This includes unchanged, locked and unmapped groups. Each sorted row must
end at exactly the expected membership boundary. An explicit zero remains
different from absence.

All transaction reads use the original mesh. They never allocate a BMesh
or run the vertex-copy operator. Matching checks skip full weight columns.
The first different row fails the check. A structural mismatch can still
materialize the full snapshot to diagnose invalid input and cannot become
a successful check.
Older native modules retain the full capture path with direct row reads.

On [qualified originals](INTEGRATION.md#live-geometry) the wheel compares
positions, ordered edges, face starts, the final loop count and corner
vertex IDs against the plan in blocks of at most 64 KiB. If every live
face span matches a triangle, the expected loop triples must be exactly
the consecutive corner IDs in winding order. Otherwise the reader also
compares every loop triple from Blender's tessellation. Bone rest matrices
come from a fresh bulk RNA read. The bridge transposes the storage order
and widens f32 components to f64 for the same comparisons as the public
snapshot. Names, parents, lengths, deform flags, group order, bone mapping
and locks are read on every check. There are no tolerance or hash tests.

The portable path compares one RNA geometry column at a time and reads
individual bone matrices. It checks corners before retaining face offsets.
When every live face span matches and has three corners, it compares
the expected loop triples directly with consecutive corner IDs, avoiding
a temporary triangle array. Explicit snapshot triples and tessellation
for meshes containing quads or n-gons still compare in full. The portable
geometry path is independent of weight reader selection. An inconsistent address,
failed copy or comparison error stops verification.

The adapter initializes bulk RNA buffers for geometry, rest matrices and
selection with invalid values. It rejects negative indices, NaNs and
noncanonical boolean bytes after the read, before using the column.
This catches missing elements even when RNA returns without an exception.
Reading a lazy column can itself fail. The bridge preserves that exception
and reports a missing field only for a key lookup failure.

On [two Windows x64 builds](INTEGRATION.md#native-deform-reader) the
wheel reads the live deform layer using a [read-only bridge](../deform/src/lib.rs).
Both native readers require an original mesh outside Edit Mode with the
expected session UID. Runtime data and a matching UID of zero make native
reads unavailable. A conflicting identity on a qualified build is an error.
It checks mesh identity, vertex count, layer counts, the type map and
the selected layer's type. The single deform layer must have an active
offset of zero. The [Windows copy](../deform/src/memory.rs) rejects
null, misaligned and overflowing ranges and requires an exact byte count.
The [row reader](../deform/src/rows.rs) validates descriptors and orders
nonempty copy requests by address within one bounded batch. It can copy
disjoint neighbors together, including gaps of at most 16 bytes. It never
extends a read beyond the outer row boundaries. Larger gaps and overlaps
start new copies. The reader decodes only the exact byte range for each
row. An incomplete copy aborts the batch before it can emit any rows.

The reader visits every vertex in index order, including empty rows.
It sorts each row by group and uses the same comparison as the RNA
reader. This preserves the expected-row cursor for both the planned
result and a partially completed write. No Blender address is
cached between calls. The GIL stays held and the successful read loop
never calls back into Python. A bad header, short copy, invalid row or
failed comparison stops the check. A later successful read cannot clear
an observed mismatch.

The [live reader](../src/python/rows.rs) consumes one expected-row cursor
per check, including the write journal during recovery. Only an unavailable
reader can switch to RNA, before consuming the first row. Other builds,
incomplete build identification and a missing deform layer use RNA. This
fallback also applies to older wheels with streamed checks. Full diagnostic
reads use RNA on every host. The RNA reader in the matching wheel uses
the original row width only to choose a read method. When both the
original and live rows have at least eight entries,
the adapter reads group IDs and weights into separate arrays sized to
the current row. It resets both arrays to invalid values before each use.
When checking the original state through Blender RNA, an expected row
of zero to seven entries uses a fresh `groups[:8]`. An eighth entry always
disproves a match, even if the live row is longer. This covers donor
guards and checks of the original target. For planned results and partial
writes, short rows still use full iteration because edits can change
their length. Every accepted row matches in full after sorting by group,
including explicit zeros. No memberships are reused between checks.

### Plan and apply

`Edit::new(snapshot, changes)` consumes the original revision. Each
`Change` addresses one vertex and group. `Some(f32)` inserts or replaces a
weight. `None` removes the membership. Only mapped, unlocked groups are
writable. Invalid indices, duplicate destinations and out-of-range values
fail during planning. For new groups use an [explicit plan](TRANSACTIONS.md#group-creation).

The edit retains the snapshot and one 16-byte record per destination with
both optional weights. Checks merge these records with the original rows
while comparing observed memberships. Inverse batches use the same
destinations. Return `baton::python::CheckedEdit(edit)` to Python.

`adapter.apply(mesh, edit)` checks the native edit type and prepares both
directions before writing. Each batch contains a group index, replacement
and immutable bytes of native i32 vertex IDs.

| Replacement | Meaning |
| --- | --- |
| `None` | Remove the listed memberships. |
| Scalar f32 | Assign the same value to every listed vertex. |
| Immutable bytes of native f32 values | Assign one value per vertex in order. Only `packed(undo)` uses this form. |

`batches(undo)` retains the scalar form. Both encodings represent the same
changes. A fresh capture must match every field, including memberships,
units, transforms, binding and ordered topology. Writes require editable,
single-user mesh data without overrides.

### Writing distinct values

Blender accepts one weight for many vertices in `VertexGroup.add`. For
packed runs with many distinct weights, the adapter processes at most
8,192 vertices at once. For each target weight `w`, it computes two
binary prefixes, `a = floor(w × 512) / 512` and
`b = floor(w × 262144) / 262144`. It groups equal components and calls
Blender to replace with `a`, then add `b - a` and `w - b`. It skips zero
additions. Each prefix retains leading bits of the original f32, so both
additions have exactly representable results. A zero replacement still
creates a membership.

Short blocks, subnormal weights and blocks with too many distinct
remainders use the original per-vertex replacements. Recovery always
uses direct replacements and removals. The batch encodings are unchanged.

### Verify and recover

Baton reads back the result and compares it with the expected snapshot.
On failure it checks which writes completed before attempting recovery.
A partially written block records which vertex IDs reached each prefix.
Rust derives the corresponding weights from the plan in the requested
direction and verifies the whole snapshot. Any unexplained difference
prevents an inverse on that target.
A verified rollback restores memberships and weights. Blender may store
the entries in a different internal order.

`adapter.revert(mesh, edit)` requires the exact expected result of Apply.
For weight edits, an identical restored state passes. Removing added groups
also requires [proof of ownership](TRANSACTIONS.md#reversible-additions).
Discard plans on file load, undo, redo or module reload.

Rust reports `Error(code, detail)`. Python callers can inspect `exc.args[0]`
on a Baton `ValueError`. See [diagnostics](INTEGRATION.md#handle-failures)
and [batch recovery](TRANSACTIONS.md#failure-and-recovery). Your extension
provides Blender undo and checks any dependencies outside this contract.
