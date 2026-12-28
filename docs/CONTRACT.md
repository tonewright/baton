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

1. `baton.capture(mesh)` returns Python-owned columns and metadata. By default a
   temporary BMesh supplies only deform memberships. Its vertex count and indices
   must match. It is freed before capture returns. With `low_memory=True` the adapter
   reads each vertex's groups directly. Both readers check vertex order and produce
   the same sorted sparse rows. Use `Adapter(native, low_memory=True).capture` and
   `.apply` on the same instance to avoid a BMesh throughout the transaction. This
   choice is local to the reader and has no effect on snapshot identity or the wire
   format. Topology comes from the requested mesh, including
   bulk reads of Blender's edge and corner attributes when available. No Blender handle crosses
   into native computation. Keep inputs stable until the synchronous copy finishes, including
   against native writers that can run outside the GIL.
2. `baton::python::copy` copies all columns with PyO3 `copy_to_slice` or `to_vec` and extracts
   owned strings and values. Buffer exports end before returning. Move the owned snapshot
   into `py.detach`, call `validate()?` and run the consumer operation. No zero-copy guarantee.
3. `Edit::new(snapshot, changes)` consumes the original revision. Each `Change` addresses one
   vertex/group pair once. `Some(f32)` replaces or inserts, `None` removes. Only mapped,
   unlocked groups are writable. Invalid indices, duplicate edits and out-of-range values
   fail before producing a plan. The edit retains the original snapshot and one
   16-byte record per destination with both optional weights. Checks merge these
   records with the original rows while comparing the observed memberships.
   Inverse batches use the same destinations. Return `baton::python::CheckedEdit(edit)` to Python.
4. `Adapter(native).apply(mesh, edit)` checks the module's edit type and prepares forward
   and inverse batches. Each batch carries a group and immutable bytes of native i32
   vertex IDs. The second field is None for removal or a scalar for a uniform replacement.
   The optional `packed(undo)` method also permits immutable bytes of native f32 weights,
   one per ID in the same order. `batches(undo)` retains the scalar form for compatibility.
   A fresh capture must match every field exactly, including all
   memberships, units, transforms, binding and ordered topology. Writes require editable,
   single-user mesh data without overrides. Only addressed pairs change.
5. The adapter reads the result back and checks the full expected snapshot. On an exception
   or mismatch it checks the exact state explained by completed writes before recovery.
   The inverse must restore the entire original snapshot. A lost target or failed recovery
   reports `rollback_failed`. Stop and inspect the scene because partial changes may remain.

Errors carry `Error(code, detail)` in Rust and `ValueError(code, detail)` in Python.
Handle `exc.args[0]` programmatically and show the detail. Examples include `dtype`,
`layout`, `shape`, `mapping`, `protected`, `evaluated`, `stale`, `rolled_back` and
`rollback_failed`. A stale edit needs fresh capture and review. A verified rollback
restores memberships and weights, without promising original internal entry order.

Equality covers the exchanged state at check time. Identical restored state is accepted.
Drop plans across file loads, undo/redo and module reloads. The adapter rejects nesting
and keeps an in-memory write journal. See [coordinated transactions](TRANSACTIONS.md)
for ownership, selection and recovery limits. The adapter does not track arbitrary modifier
stacks, pose settings or other uncaptured dependencies. A product using those inputs must
guard them separately. UI undo for a successful operator belongs to the host.
