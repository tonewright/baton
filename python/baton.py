# SPDX-FileCopyrightText: 2026 stringwright
# SPDX-License-Identifier: GPL-3.0-or-later
# Adapted in December 2026 from stringwright's blender/skins.py for deform-layer and corner reads.
"""Embed beside the consumer's __init__.py. All RNA access is synchronous."""
from array import array
from bisect import bisect_left
from enum import Enum
from itertools import chain, islice
from operator import itemgetter
from typing import NamedTuple
import threading
import weakref

import bmesh
import bpy
import numpy as np

CONTRACT = 1
CHECKED_INVERSE = 1
GROUP_PLANS = 1
CREATE_GROUPS = 1
COORDINATED_EDITS = 1
VERTEX_SELECTION = 1


class Diagnostic(NamedTuple):
    """One machine-readable code and a display message."""
    code: str
    detail: str

    def __str__(self):
        return f"[{self.code}] {self.detail}"


class BatonError(ValueError):
    """Adapter failure with the same two arguments as the native bridge."""

    def __init__(self, code, detail):
        self.diagnostic = Diagnostic(code, detail)
        super().__init__(code, detail)

    def __str__(self):
        return str(self.diagnostic)


def diagnostic(exc):
    """Read adapter or wheel diagnostics without calling exception formatters."""
    # Recovery can itself fail. Never invoke arbitrary __str__ or __repr__
    # while restoring the remaining targets, even for an exception argument.
    args = BaseException.args.__get__(exc)
    if type(args) is not tuple:
        return Diagnostic("transaction", "invalid exception arguments")
    if issubclass(type(exc), ValueError) and len(args) == 2:
        code, detail = args
        if (type(code) is str and code != "ok" and code.isascii() and code.isidentifier()
                and type(detail) is str and detail.strip()):
            return Diagnostic(code, " ".join(detail.splitlines()))
    if issubclass(type(exc), MemoryError):
        return Diagnostic("memory", "insufficient memory")
    if len(args) == 1 and type(args[0]) is str and args[0].strip():
        return Diagnostic("transaction", " ".join(args[0].splitlines()))
    return Diagnostic("transaction", "unexpected transaction failure")


def _main():
    if threading.current_thread() is not threading.main_thread():
        raise BatonError("thread", "run the Blender adapter on the main thread")


def _matrix(value):
    return tuple(map(tuple, value))


def _read_into(rows, field, data):
    if not data.size:
        return
    # RNA returns no element count. All-one bytes encode an invalid index,
    # a NaN, or a noncanonical bool. A short read must never reuse old data.
    raw = data.view(np.uint8)
    raw.fill(0xff)
    rows.foreach_get(field, data)
    if data.dtype == np.bool_:
        invalid = raw.max() > 1
    elif data.dtype == np.float32:
        invalid = np.isnan(data.min())
    else:
        invalid = data.min() < 0
    if invalid:
        raise BatonError("capture", f"incomplete or invalid RNA column {field}")


def _read(rows, field, width=1, dtype=np.intc):
    # Blender expects C int on Windows, where int32 can export C long.
    data = np.empty(len(rows) * width, dtype=dtype)
    _read_into(rows, field, data)
    return data if width == 1 else data.reshape(-1, width)


def _attribute(mesh, name, domain, kind, rows, field, width, dtype=np.intc):
    # The built-in attribute storage supports a direct bulk copy on both hosts.
    attr = mesh.attributes.get(name)
    if attr is not None and attr.domain == domain and attr.data_type == kind:
        data = attr.data
        if len(data) != len(rows):
            raise BatonError("capture", f"inconsistent attribute length for {name}")
        return _read(data, "vector" if kind == "FLOAT_VECTOR" else "value", width, dtype)
    return _read(rows, field, width, dtype)


def _triangles(mesh, faces):
    # A triangular face has exactly one loop triple in its original winding.
    # Check every span, including the last, before bypassing tessellation.
    if (len(mesh.loops) == 3 * (len(faces) - 1) and faces[0] == 0
            and np.all(np.diff(faces) == 3)):
        return np.arange(len(mesh.loops), dtype=np.intc).reshape(-1, 3)
    mesh.calc_loop_triangles()
    return _read(mesh.loop_triangles, "loops", 3)


def _columns(vertices, layer=None, pack=None):
    offsets, members, weights = array("i", [0]), array("i"), array("f")
    if pack is None:
        pack = _python_columns
    pack(vertices, layer, offsets, members, weights)
    if not members:
        # Empty array.array can export an unaligned sentinel address on CPython 3.11.
        return offsets, np.empty(0, np.intc), np.empty(0, np.float32)
    return offsets, members, weights


def _python_columns(vertices, layer, offsets, members, weights):
    member, weight, end = members.append, weights.append, offsets.append
    for index, vertex in enumerate(vertices):
        if vertex.index != index:
            raise BatonError("identity", f"unexpected deform vertex at {index}")
        if layer is None:
            row = [(g.group, g.weight) for g in vertex.groups]
        else:
            row = vertex[layer].items()
        row.sort()
        for group, value in row:
            member(group)
            weight(value)
        end(len(members))


# The copy operator refreshes the graph. On the mixed authoring workload
# that cost outweighed the topology savings on small pieces.
_COPY_MIN_CORNERS = 100_000


def _idle_ui(context):
    # The temporary IDs live in the shared file even across windows.
    manager = context.window_manager
    return (context.window is not None and not manager.is_interface_locked
            and not bpy.app.is_job_running("RENDER")
            and all(not window.modal_operators and not window.screen.is_animation_playing
                    for window in manager.windows))


def _has_graph_handlers():
    handlers = bpy.app.handlers
    return bool(handlers.depsgraph_update_pre or handlers.depsgraph_update_post)


def _can_copy_weights(ob):
    # Never introduce an operator or a graph update into a transaction
    # or a capture with graph callbacks.
    return (len(ob.data.loops) >= _COPY_MIN_CORNERS
            and len(ob.vertex_groups) > 0 and ob.is_editable and ob.data.is_editable
            and not ob.override_library and not ob.data.override_library
            and not hasattr(threading.main_thread(), _BUSY)
            and not _has_graph_handlers()
            and bpy.context.mode == "OBJECT"
            and (bpy.app.background or _idle_ui(bpy.context)))


def _copy_weights(bm, ob):
    # Keep both IDs unlinked. Explicit removal invalidates their Python
    # wrappers even when a caller retains a traceback from the operator.
    try:
        points = bpy.data.meshes.new("Baton weights")
    except RuntimeError:
        # Some read-only callbacks forbid creating temporary data.
        return False
    try:
        points.vertices.add(len(ob.data.vertices))
        target = bpy.data.objects.new("Baton weights", points)
        try:
            if not _copy_to_target(ob, target):
                return False
            bm.from_mesh(points, face_normals=False, vertex_normals=False, use_shape_key=False)
        finally:
            bpy.data.objects.remove(target, do_unlink=False)
    finally:
        bpy.data.meshes.remove(points, do_unlink=False)
    return True


def _copy_to_target(ob, target):
    # Blender copies rows by vertex index, including explicit zero weights.
    # The only destination must be the new object, regardless of selection.
    context = bpy.context
    with context.temp_override(object=ob, active_object=ob, selected_objects=[target],
                               selected_editable_objects=[target]):
        copy = bpy.ops.object.vertex_group_copy_to_selected
        if (context.object != ob or context.active_object != ob
                or list(context.selected_objects) != [target]
                or list(context.selected_editable_objects) != [target] or not copy.poll()):
            return False
        try:
            status = copy("EXEC_DEFAULT", False)
        except RuntimeError:
            return False
        if status != {"FINISHED"}:
            return False
    # Blender can finish without copying a palette with no deform layer.
    return [g.name for g in target.vertex_groups] == [g.name for g in ob.vertex_groups]


def _deform_views(data, vertices):
    # One end per vertex after the initial zero, then one ID and one
    # float32 per membership. Slicing these views never copies payloads.
    words = memoryview(data).cast("i")
    end = vertices + 1
    if words.readonly or len(words) < end or words[0] != 0 or words[vertices] * 2 != len(words) - end:
        raise BatonError("capture", "inconsistent deform columns")
    split = end + words[vertices]
    return words[:end], words[end:split], memoryview(data).cast("f")[split:]


def _memberships(mesh, low_memory, pack, *, original=None, capture_deform=None):
    # Includes public captures requested by callbacks during a transaction.
    if low_memory or hasattr(threading.main_thread(), _BUSY):
        return _columns(mesh.vertices, pack=pack)
    if original is not None and capture_deform is not None and _has_graph_handlers():
        # A graph callback rules out the copy operator. On qualified builds
        # read directly into owned offsets, group IDs and float32 values.
        data = capture_deform(mesh, len(original.vertex_groups))
        if data is not None:
            return _deform_views(data, len(mesh.vertices))
    # BMDeformVert.items reads each variable-length row in C. Never write the
    # temporary BMesh back or assume its face/loop order matches the original.
    bm = bmesh.new(use_operators=False)
    try:
        copied = original is not None and _can_copy_weights(original) and _copy_weights(bm, original)
        if not copied:
            # A scratch integer skips shape keys while keeping a missing
            # deform layer detectable. use_shape_key=False alone does not.
            if mesh.shape_keys is not None:
                bm.verts.layers.int.new()
            bm.from_mesh(mesh, face_normals=False, vertex_normals=False, use_shape_key=False)
        if len(bm.verts) != len(mesh.vertices):
            raise BatonError("identity", "deform layer vertex count changed while reading mesh")
        layer = bm.verts.layers.deform.active
        if copied and layer is None:
            # Never infer an empty source from a missing temporary layer.
            return _columns(mesh.vertices, pack=pack)
        if layer is None:
            return (np.zeros(len(mesh.vertices) + 1, np.intc),
                    np.empty(0, np.intc), np.empty(0, np.float32))
        return _columns(bm.verts, layer, pack)
    finally:
        bm.free()


def _original(ob, kind, *, check_layer=True):
    if ob is None or ob.type != kind or ob.data is None:
        raise BatonError("identity", f"choose a {kind} object with data")
    if ob.is_evaluated or ob.data.is_evaluated or ob.original != ob or ob.data.original != ob.data:
        raise BatonError("evaluated", "pass the original object and use evaluated=True for inspection")
    if ob.mode != "OBJECT" or ob.data.is_editmode:
        raise BatonError("mode", f"return {ob.name!r} to Object Mode")
    if check_layer and bpy.context.view_layer.objects.get(ob.name) != ob:
        raise BatonError("identity", f"include {ob.name!r} in the active view layer")


class _CheckData(dict):
    """Provide one geometry column at a time to the synchronous Rust check."""

    def __init__(self, mesh, rig_bones, **fields):
        super().__init__(fields)
        self.mesh = mesh
        self.rig_bones = rig_bones

    def __missing__(self, key):
        mesh = self.mesh
        if key == "bone_rest":
            return _read(self.rig_bones, "matrix_local", 16, np.float32)
        if key == "bones":
            return [(name, parent, deform, _matrix(bone.matrix_local), length)
                    for (name, parent, deform, length), bone in
                    zip(self["bone_headers"], self.rig_bones, strict=True)]
        if key == "positions":
            return _attribute(mesh, "position", "POINT", "FLOAT_VECTOR", mesh.vertices, "co", 3, np.float32)
        if key == "edges":
            return _attribute(mesh, ".edge_verts", "EDGE", "INT32_2D", mesh.edges, "vertices", 2)
        if key == "face_offsets":
            faces = np.empty(len(mesh.polygons) + 1, dtype=np.intc)
            _read_into(mesh.polygons, "loop_start", faces[:-1])
            faces[-1] = len(mesh.loops)
            self[key] = faces
            return faces
        if key == "corners":
            return _attribute(mesh, ".corner_vert", "CORNER", "INT", mesh.loops, "vertex_index", 1)
        if key == "triangles":
            return _triangles(mesh, self["face_offsets"])
        raise KeyError(key)


def _capture(ob, evaluated, writing, low_memory, refresh, pack, geometry_only, capture_deform):
    # Never carry a caller's evaluated RNA handle across a depsgraph update.
    if refresh:
        _original(ob, "MESH", check_layer=False)
        bpy.context.view_layer.update()
    _original(ob, "MESH")
    if writing and (ob.data.users != 1 or not ob.is_editable or not ob.data.is_editable
                    or ob.override_library or ob.data.override_library):
        raise BatonError("readonly", "choose a single-user editable local mesh")
    mods = [m for m in ob.modifiers if m.type == "ARMATURE"]
    if len(mods) != 1:
        raise BatonError("armature", "use exactly one Armature modifier")
    mod = mods[0]
    if not mod.use_vertex_groups or mod.use_bone_envelopes or mod.vertex_group or not mod.show_viewport:
        raise BatonError("binding", "enable vertex groups and viewport. Disable envelopes and the modifier mask")
    rig = mod.object
    _original(rig, "ARMATURE")
    source = ob.evaluated_get(bpy.context.evaluated_depsgraph_get()) if evaluated else ob
    mesh = source.data
    # Finish any graph refresh before collecting metadata and geometry.
    original = ob if refresh and not evaluated and not writing else None
    if not geometry_only:
        offsets, members, weights = _memberships(mesh, low_memory, pack, original=original,
                                                capture_deform=capture_deform)
    binding = repr((mod.persistent_uid, mod.use_deform_preserve_volume, mod.use_multi_modifier))
    scene = bpy.context.scene
    ids = tuple(x.session_uid for x in (scene, ob, ob.data, rig, rig.data))
    scale = scene.unit_settings.scale_length if scene.unit_settings.system != "NONE" else 1.0

    bones, palette = [], {}
    rig_bones = rig.data.bones
    for bone in rig_bones:
        name, ancestor = bone.name, bone.parent
        if name in palette:
            raise BatonError("ambiguous", f"duplicate bone {name!r}")
        parent = None
        if ancestor:
            parent = palette.get(ancestor.name)
            if parent is None:
                raise BatonError("parent", f"missing earlier parent for {name!r}")
        palette[name] = len(bones)
        if geometry_only:
            bones.append((name, parent, bone.use_deform, bone.length))
        else:
            bones.append((name, parent, bone.use_deform, _matrix(bone.matrix_local), bone.length))

    groups = []
    for group in source.vertex_groups:
        if group.index != len(groups):
            raise BatonError("identity", f"unexpected group index for {group.name!r}")
        name = group.name
        groups.append((name, palette.get(name), group.lock_weight))
    data = _CheckData(mesh, rig_bones, contract=CONTRACT, ids=ids, binding=binding, evaluated=evaluated,
                      metres_per_unit=scale, mesh_world=_matrix(source.matrix_world),
                      rig_world=_matrix(rig.matrix_world), groups=groups)
    if geometry_only:
        data["bone_headers"] = bones
        return data
    # Public snapshots always own every column and never reference Blender.
    return dict(data, bones=bones, positions=data["positions"], edges=data["edges"],
                face_offsets=data["face_offsets"], corners=data["corners"],
                triangles=data["triangles"], offsets=offsets, members=members, weights=weights)


def capture(ob, *, evaluated=False, low_memory=False, _writing=False, _refresh=True, _pack=None,
            _geometry_only=False, _capture_deform=None):
    """Read original base geometry or inspect a modifier result with no write correspondence."""
    _main()
    try:
        return _capture(ob, evaluated, _writing, low_memory, _refresh, _pack, _geometry_only, _capture_deform)
    except (ReferenceError, RuntimeError, AttributeError, OverflowError, TypeError) as exc:
        raise BatonError("capture", "refresh the mesh and rig") from exc


_BUSY = '_baton_active_transaction'


# A single interrupted block can contain two adjacent stages of a weight.
# Keep the normal journal compact. Copy partial vertex lists only on failure.
class _Journal:
    def __init__(self, edit):
        self._runs = []
        self._partial = None
        # Older wheels can only verify completed replacements.
        self.can_split = callable(getattr(edit, "_check_partial", None))

    def record(self, group, ids):
        self._runs.append((group, ids))

    def has_writes(self):
        return bool(self._runs) or self._partial is not None

    def progress(self):
        return (self._runs, *(self._partial or (0, b"", b"")))

    def check(self, edit, state, undo):
        if self._partial is None:
            edit.check_progress(state, undo, self._runs)
        else:
            edit._check_partial(state, undo, *self.progress())

    def inverse(self, runs, vertex_count):
        # Called only after full journal verification. Both directions are
        # grouped by palette index, but their weight runs need not align.
        written, group, base, middle = self.progress()
        prefix = 0
        parts = []
        start = 0
        while start < len(written) or base or middle:
            index = written[start][0] if start < len(written) else group
            end = bisect_left(written, (index + 1,), start)
            lo = bisect_left(runs, (index,))
            hi = bisect_left(runs, (index + 1,), lo)
            partial = ()
            if index == group:
                partial = base, middle
                base = middle = b""
            size = _run_bytes(written, start, end) + sum(map(len, partial))
            total = _run_bytes(runs, lo, hi)
            # Verification proved the entire group, including untouched
            # destinations. For many short runs near completion, filtering
            # can cost more than replaying the prepared inverse unchanged.
            if size == total or _prefer_whole_group(hi - lo, total, size):
                if lo == prefix:
                    prefix = hi
                else:
                    parts.append(map(runs.__getitem__, range(lo, hi)))
            elif size:
                ids = (written[i][1] for i in range(start, end))
                inverse = (runs[i] for i in range(lo, hi))
                parts.append(_partial_inverse(inverse, chain(ids, partial), vertex_count, size))
            start = end
        if prefix == len(runs):
            return runs
        return chain(islice(runs, prefix), *parts)

    def interrupt(self, group, stage, ids, count):
        # Stages 0, 1 and 2 write the base, middle and tail in order.
        # Count only vertices whose write calls returned before the failure.
        done = bytes(ids[:count])
        if stage == 0:
            if count:
                self._partial = group, done, b""
        elif stage == 1:
            self._partial = group, bytes(ids[count:]), done
        else:
            self.record(group, done)
            self._partial = group, b"", bytes(ids[count:])


# Bound sorting work and keep short blocks on the scalar path.
_WRITE_BLOCK_SIZE = 8192
_MIN_BATCH_SIZE = _WRITE_BLOCK_SIZE // 2
_MIN_VERTICES_PER_TAIL_CHANGE = 4
_MIN_NORMAL_F32_BITS = 0x00800000
# Avoid NumPy setup for short runs of equal weights.
_ID_BYTES = np.dtype(np.intc).itemsize
_SHORT_RUN_BYTES = 16 * _ID_BYTES
_SET_BYTES_PER_ID = 64  # Approximate Python integer and hash table cost.
# Filtering may hold the previous output while gathering the next one.
# Keep each temporary ID or weight column within 4 KiB.
_INVERSE_BLOCK_SIZE = 1024


def _run_bytes(runs, start, end):
    # Both journal and inverse tuples end with packed vertex IDs.
    rows = islice(runs, end) if not start else map(runs.__getitem__, range(start, end))
    return sum(map(len, map(itemgetter(-1), rows)))


def _prefer_whole_group(run_count, total_bytes, written_bytes):
    # Only skip filtering for large run lists with at most a quarter
    # remaining and less than one avoidable destination per inverse run.
    min_runs = 1024
    remaining = total_bytes - written_bytes
    return (run_count >= min_runs and 4 * remaining <= total_bytes
            and remaining < run_count * _ID_BYTES)


def _inverse_selection(chunks, vertex_count, size):
    # One group at a time. Avoid a mesh-sized mask for a sparse prefix.
    sparse = vertex_count > _SET_BYTES_PER_ID * (size // _ID_BYTES)
    touched = set() if sparse else bytearray(vertex_count)
    mask = None if sparse else np.frombuffer(touched, np.bool_)
    for raw in chunks:
        if sparse:
            touched.update(memoryview(raw).cast("i"))
        elif len(raw) <= _SHORT_RUN_BYTES:
            for vertex in memoryview(raw).cast("i"):
                touched[vertex] = 1
        else:
            vertices = np.frombuffer(raw, np.intc)
            for start in range(0, len(vertices), _INVERSE_BLOCK_SIZE):
                mask[vertices[start:start + _INVERSE_BLOCK_SIZE]] = True
    contains = touched.__contains__ if sparse else touched.__getitem__
    return contains, mask


def _partial_inverse(runs, chunks, vertex_count, size):
    try:
        selection = _inverse_selection(chunks, vertex_count, size)
    except MemoryError:
        selection = None
    if selection is None:
        # Selection is optional after the full journal check. No inverse
        # run from this group has been consumed. Never retry a write.
        yield from runs
        return
    contains, mask = selection
    for run in runs:
        group, value, raw = run
        if len(raw) <= _SHORT_RUN_BYTES:
            ids = memoryview(raw).cast("i")
            count = sum(map(contains, ids))
            if count == len(ids):
                yield run
                continue
            if not count:
                continue
        vertices = np.frombuffer(raw, np.intc)
        for start in range(0, len(vertices), _INVERSE_BLOCK_SIZE):
            block = slice(start, start + _INVERSE_BLOCK_SIZE)
            v = vertices[block]
            if mask is None:
                keep = np.fromiter(map(contains, memoryview(v)), np.bool_, len(v))
            else:
                keep = mask[v]
            if keep.any():
                weights = value
                if isinstance(value, bytes):
                    # Preserve the exact packed words, including signed zeros.
                    weights = np.frombuffer(value, np.uint32)[block][keep].tobytes()
                yield group, weights, v[keep].tobytes()


# Match Stage::weight in Rust so recovery can verify each binary prefix.
_BASE_SCALE = 2.0**9
_MIDDLE_SCALE = _BASE_SCALE * _BASE_SCALE


def _write_block(add, group, vertices, weights, journal):
    # The first two terms contain nine fractional bits each. Adding the
    # remaining f32 bits last reconstructs the exact destination. Never
    # normalize, round the final weight or change membership by subtraction.
    w = np.frombuffer(weights, np.float32)
    ids = np.frombuffer(vertices, np.intc)
    bits = w.view(np.uint32)
    if np.any((bits > 0) & (bits < _MIN_NORMAL_F32_BITS)):
        return False  # Avoid subnormal arithmetic on hosts that flush to zero.
    base = np.floor(w * _BASE_SCALE) / _BASE_SCALE
    middle = np.floor(w * _MIDDLE_SCALE) / _MIDDLE_SCALE
    tail = w - middle
    tail_order = None
    if tail.any():
        tail_order = tail.argsort(kind="stable")
        tail = tail[tail_order]
        # Too many distinct remainders would make extra calls unprofitable.
        if np.count_nonzero(tail[1:] != tail[:-1]) > len(w) // _MIN_VERTICES_PER_TAIL_CHANGE:
            return False

    stage, active, start = 0, vertices, 0
    try:
        # The base is already in runs from the packed weight sort.
        for i, part in enumerate((base, middle - base, tail)):
            if i and not part.any():
                continue
            if i == 0:
                rows = vertices
            elif i == 1:
                order = part.argsort(kind="stable")
                part, rows = part[order], memoryview(ids[order])
            else:
                rows = memoryview(ids[tail_order])
            stage, active, start = i, rows, 0
            values = memoryview(part)
            ends = (np.flatnonzero(part[1:] != part[:-1]) + 1).tolist()
            ends.append(len(part))
            for end in ends:
                if not i or values[start]:
                    add(active[start:end], values[start], "ADD" if i else "REPLACE")
                start = end
    except BaseException:
        journal.interrupt(group, stage, active, start)
        raise
    return True


def _write(ob, runs, journal):
    # Keep packed columns intact. Only an interrupted run needs a prefix copy.
    # Recovery writes have no journal because recovery never recurses.
    for index, value, raw in runs:
        group = ob.vertex_groups[index]
        vertices = memoryview(raw).cast("i")
        if value is None:
            group.remove(vertices)
        elif isinstance(value, bytes):
            add = group.add
            count = 0
            try:
                weights = memoryview(value).cast("f")
                if len(weights) != len(vertices):
                    raise BatonError("shape", "expected one packed weight per vertex")
                for start in range(0, len(vertices), _WRITE_BLOCK_SIZE):
                    ids = vertices[start:start + _WRITE_BLOCK_SIZE]
                    values = weights[start:start + _WRITE_BLOCK_SIZE]
                    if (len(ids) >= _MIN_BATCH_SIZE and journal is not None and journal.can_split
                            and _write_block(add, index, ids, values, journal)):
                        count += len(ids)
                        continue
                    for vertex, weight in zip(ids, values, strict=True):
                        add((vertex,), weight, "REPLACE")
                        count += 1
            except BaseException:
                if journal is not None and count:
                    journal.record(index, raw[:vertices.itemsize * count])
                raise
        else:
            group.add(vertices, value, "REPLACE")
        if journal is not None:
            journal.record(index, raw)


class Selection(NamedTuple):
    """Original mesh selection bound to scene, object, mesh and vertex count."""
    ids: tuple
    count: int
    packed: bytes

    @property
    def vertices(self):
        """A read-only sorted native i32 column of selected vertex indices."""
        return np.frombuffer(self.packed, dtype=np.intc)

    def check(self, ob):
        """Reject a changed selection on the original mesh."""
        if self != _selection(ob):
            raise BatonError("stale", "vertex selection changed, repeat review")


def _selection(ob):
    _main()
    _original(ob, "MESH")
    vertices = ob.data.vertices
    ids = bpy.context.scene.session_uid, ob.session_uid, ob.data.session_uid
    selected = _read(vertices, "select", dtype=np.bool_)
    return Selection(ids, len(vertices), np.flatnonzero(selected).astype(np.intc).tobytes())


def _check_selection(ob, evidence):
    if evidence is not None:
        if type(evidence) is not Selection:
            raise BatonError("selection", "pass the original selection evidence")
        evidence.check(ob)


class _Reader(Enum):
    """Choose one complete transaction check supported by the installed wheel."""
    COLUMNS = "columns"
    RNA = "RNA"
    LIVE = "native"

    @classmethod
    def supported(cls, native):
        checks = native.CheckedEdit, getattr(native, "ReadGuard", None)

        def both_support(method):
            return all(callable(getattr(check, method, None)) for check in checks)

        if not callable(getattr(native, "_deform_columns", None)) or not both_support("_matches_structure"):
            return cls.COLUMNS
        if both_support("_check_live"):
            return cls.LIVE
        if both_support("_check_rows"):
            return cls.RNA
        return cls.COLUMNS

    def check(self, mesh, plan, args):
        if self is _Reader.LIVE:
            # Rust owns reader selection and consumes the journal once.
            # Any exception ends this check without a second read.
            if plan._check_live(mesh, *args) not in ("native", "rna"):
                raise BatonError("version", "unexpected live reader result")
            return
        if self is _Reader.RNA:
            return plan._check_rows(mesh.vertices, None, False, *args)
        raise AssertionError("column checks require an owned snapshot")


class Adapter:
    """Bind the vendored script to one consumer's extension module."""

    def __init__(self, native, *, low_memory=False):
        if (getattr(native, "EXCHANGE", None) != CONTRACT
                or getattr(native, "GROUP_PLANS", None) != GROUP_PLANS
                or getattr(native, "COORDINATED_EDITS", None) != COORDINATED_EDITS
                or not isinstance(getattr(native, "CheckedEdit", None), type)):
            raise BatonError("version", "install the matching native wheel and adapter together")
        self._native = native
        self._edit_type = native.CheckedEdit
        self._low_memory = low_memory
        self._pack = getattr(native, "_deform_columns", None)
        self._capture_deform = getattr(native, "_capture_deform", None)
        self._reader = _Reader.supported(native)

    def _check(self, ob, plan, *, guard=False, after=False, prefix=None, journal=None):
        stream = self._reader is not _Reader.COLUMNS
        state = capture(ob, low_memory=True, _writing=not guard, _refresh=False,
                        _pack=self._pack, _geometry_only=stream)
        ids = state["ids"]
        if stream:
            row_args = structure_args = ()
            if not guard:
                # Intermediate writes always have the full palette. A group
                # prefix has only the original weights, even during Revert.
                appended = None if after or journal is not None else 0
                if prefix is not None:
                    appended = prefix
                structure_args = (appended,)
                row_args = (len(state["groups"]), after, journal.progress() if journal is not None else None)

            try:
                check = plan._matches_structure
                if self._reader is _Reader.LIVE:
                    check = getattr(plan, "_matches_live_structure", check)
                if check(state, *structure_args):
                    # Check the live rows on the original mesh in this graph revision.
                    del state
                    self._reader.check(ob.data, plan, row_args)
                    return ids
                # Preserve the full validator's diagnostics on structural
                # differences. A detected mismatch can never authorize a write.
                state["offsets"], state["members"], state["weights"] = _columns(
                    ob.data.vertices, pack=self._pack)
            except ValueError as exc:
                # Match ReadGuard.check for source drift on the streamed path.
                if guard and diagnostic(exc).code == "stale":
                    raise BatonError("stale", "source changed, repeat review") from exc
                raise
            except (ReferenceError, RuntimeError, AttributeError, OverflowError, TypeError) as exc:
                raise BatonError("capture", "refresh the mesh and rig") from exc

        if guard:
            plan.check(state)
        elif prefix is not None:
            plan.check_prefix(state, prefix)
        elif journal is not None:
            journal.check(plan, state, after)
        else:
            plan.check(state, after)
        if stream:
            raise BatonError("stale", "snapshot changed during verification")
        return ids

    def capture(self, ob, *, evaluated=False, selection=False):
        """Capture an owned snapshot for inspection or planning."""
        if selection and evaluated:
            raise BatonError("evaluated", "capture selection on the original mesh")
        data = capture(ob, evaluated=evaluated, low_memory=self._low_memory, _pack=self._pack,
                       _capture_deform=self._capture_deform)
        if selection:
            data["selection"] = _selection(ob)
        return data

    def _plan(self, edit, direction):
        if type(edit) is not self._edit_type:
            raise BatonError("edit_type", "prepare the edit with this extension's native module")
        if direction not in ("apply", "revert", "create_groups"):
            raise BatonError("direction", "choose apply, revert or create_groups")
        return direction == "revert"

    def preflight(self, ob, edit, direction="apply", *, selection=None, guards=()):
        """Check the exact write precondition without changing memberships."""
        self.preflight_many([(ob, edit, selection)], direction, guards=guards)

    def preflight_many(self, items, direction="apply", *, guards=()):
        """Check staged targets and their sources together without reserving a write."""
        _run(self, items, guards, direction, dry=True)

    def guard(self, data):
        """Freeze the exchange data used for review, before releasing the input."""
        _main()
        return self._native.read_guard(data)

    def check_guard(self, ob, guard, *, selection=None):
        """Compare a live original to a reviewed source without recapturing it."""
        self.preflight_many((), guards=[(ob, guard, selection)])

    def apply(self, ob, edit):
        """Check, apply and verify a single plan on the main thread."""
        self.apply_many([(ob, edit)])

    def revert(self, ob, edit):
        """Require the full expected result before restoring the original."""
        self.revert_many([(ob, edit)])

    def apply_many(self, items, *, guards=()):
        """Apply ordered (object, edit) pairs or raise BatchError with recovery detail."""
        return _run(self, items, guards, "apply")

    def revert_many(self, items, *, guards=()):
        """Check every after state before restoring the targets in the given order."""
        return _run(self, items, guards, "revert")

    def create_groups(self, items, *, guards=()):
        """Append approved empty groups permanently, then require a fresh review.

        This separate action never removes a group, even after a failure.
        Use a host undo boundary and inspect BatchError.result on interruption.
        """
        return _run(self, items, guards, "create_groups")


class RecoveryIssue(NamedTuple):
    """A failed recovery check. Graph-wide failures have no target index."""
    target_index: int | None
    code: str
    detail: str


class BatchResult(NamedTuple):
    """Statuses in input order. Index is zero-based, cause is (code, detail)."""
    code: str
    statuses: tuple
    index: int | None = None
    cause: Diagnostic | None = None
    guard_index: int | None = None
    recovery: tuple[RecoveryIssue, ...] = ()


class BatchError(BatonError):
    """Compatible with ValueError(code, detail), with a structured result."""
    def __init__(self, result):
        self.result = result
        detail = result.cause[1]
        if result.code == "rollback_failed":
            detail = f"inspect affected targets before continuing ({detail})"
        elif result.code == "rolled_back":
            detail = f"original state restored ({detail})"
        elif result.code == "creation_failed":
            detail = f"inspect group additions before continuing ({detail})"
        super().__init__(result.code, detail)


# VertexGroup has no session UID. Its address can be immediately recycled.
# Invalidate delayed structural inverses on any observed target update.
_receipts = weakref.WeakKeyDictionary()
_in_flight = set()


def _foreign_handlers():
    handlers = bpy.app.handlers
    return bool(handlers.depsgraph_update_pre) or any(
        getattr(fn, "_baton_receipt_observer", False) is not True
        for fn in handlers.depsgraph_update_post)


def _require_ownership():
    # A callback can remove and recreate the identical group at the same
    # address inside a single update. Blender emits no second notification.
    if _foreign_handlers():
        raise BatonError("ownership", "graph callbacks prevent ownership checks. "
                                      "Create approved groups separately and repeat review")


def _invalidate(scene, depsgraph):
    if not _receipts:
        return
    if _foreign_handlers():
        _receipts.clear()
        return
    dirty = {update.id.original.session_uid for update in depsgraph.updates}
    for edit, (ids, _) in list(_receipts.items()):
        # A palette change tags unrelated objects as well. Within one
        # transaction these plans have explicit live checks at every boundary.
        if edit not in _in_flight and dirty.intersection(ids):
            _receipts.pop(edit, None)


_invalidate._baton_receipt_observer = True


def clear_receipts():
    """Discard this adapter module's structural receipts on extension unload."""
    _main()
    _receipts.clear()
    handlers = bpy.app.handlers.depsgraph_update_post
    if _invalidate in handlers:
        handlers.remove(_invalidate)


def _pointers(ob):
    return tuple(g.as_pointer() for g in ob.vertex_groups)


def _append(groups, name):
    return groups.new(name=name)


class _Step:
    def __init__(self, adapter, ob, edit, direction, selection, dry):
        self.undo = adapter._plan(edit, direction)
        self.create_only = direction == "create_groups"
        self.selection = selection
        self.ob, self.edit = ob, edit
        self.adapter = adapter
        self.names = edit.additions()
        batches = getattr(edit, "packed", edit.batches)
        if self.create_only:
            if not self.names or batches(False):
                raise BatonError("group_plan", "approve only missing groups with no weight changes")
        elif not dry:
            self.forward, self.inverse = batches(self.undo), batches(not self.undo)
        self.written = _Journal(edit)
        self.phase = "groups" if self.names and not self.undo else "weights"

    def release_batches(self):
        # A retained BatchError traceback can keep all the steps alive.
        # The immutable edit remains usable without the two packed copies.
        self.forward = self.inverse = self.written = None

    def check(self, **kwargs):
        return self.adapter._check(self.ob, self.edit, **kwargs)

    def begin(self):
        ids = self.check(after=self.undo)
        _check_selection(self.ob, self.selection)
        self.ids = ids[1:3]  # Object and mesh session IDs for ownership checks.
        if self.names:
            self.count = len(self.names) if self.undo else 0
            self.addresses = _pointers(self.ob)
            self.base = len(self.addresses) - self.count
            self.active = self.ob.vertex_groups.active_index if self.base else -1
            if self.active >= self.base:
                raise BatonError("stale", "select an original group before reverting additions")
            self.ownership(self.undo)

    def ownership(self, after):
        if not self.names:
            return
        if not self.create_only:
            _require_ownership()
        if _pointers(self.ob) != self.addresses:
            raise BatonError("stale", "group identity changed")
        if after and not self.create_only and (_invalidate not in bpy.app.handlers.depsgraph_update_post
                      or _receipts.get(self.edit) != (self.ids, self.addresses)):
            raise BatonError("stale", "group ownership expired, inspect the target")
        if self.base and self.ob.vertex_groups.active_index != self.active:
            raise BatonError("stale", "active group changed")

    def remember(self, after):
        if not self.names or self.create_only:
            return
        if after:
            handlers = bpy.app.handlers.depsgraph_update_post
            if _invalidate not in handlers:
                handlers.append(_invalidate)
            _receipts[self.edit] = self.ids, self.addresses
        else:
            _receipts.pop(self.edit, None)

    def resize(self, after):
        if self.create_only and not after:
            raise BatonError("ownership", "permanent additions cannot be removed by this action")
        groups = self.ob.vertex_groups
        goal = len(self.names) if after else 0
        while self.count != goal:
            self.ownership(False)
            if after:
                name = self.names[self.count]
                group = _append(groups, name)
                self.addresses += (group.as_pointer(),)
                self.count += 1
                if group.index != self.base + self.count - 1 or group.name != name:
                    raise BatonError("stale", "Blender changed the planned group name or index")
            else:
                last = groups[self.base + self.count - 1]
                if last.name != self.names[self.count - 1]:
                    raise BatonError("stale", "appended group changed before removal")
                groups.remove(last)
                self.addresses = self.addresses[:-1]
                self.count -= 1
            if self.base:
                groups.active_index = self.active
            self.ownership(False)
        self.check(prefix=self.count)

    def write(self):
        if self.create_only:
            _receipts.pop(self.edit, None)
            self.resize(True)
            return
        if self.names:
            _require_ownership()
        if self.names and not self.undo:
            self.resize(True)
        self.phase = "weights"
        _write(self.ob, self.forward, self.written)
        if self.names and self.undo:
            self.check(prefix=self.count)
            # Keep this phase through readback. Once removed, these groups
            # must be recreated before the weights can be restored.
            self.phase = "groups"
            self.resize(False)

    def verify(self, after, *, initial=False, reviewed=False):
        self.check(after=after)
        self.ownership(after and not initial)
        if reviewed:
            _check_selection(self.ob, self.selection)
        if initial:
            self.remember(after)

    def restore(self, completed):
        if completed:
            self.verify(not self.undo)
        else:
            if self.phase == "groups":
                self.check(prefix=self.count)
            else:
                self.check(after=self.undo, journal=self.written)
            self.ownership(False)
        if self.phase == "groups" and self.undo:
            # Recreate the removed suffix before restoring its memberships.
            self.resize(True)
        elif not completed and not self.written.has_writes():
            # The journal check proved the weights are still at entry.
            if self.names and not self.undo and self.count:
                self.resize(False)
            return
        inverse = self.inverse
        if not completed and self.phase == "weights":
            inverse = self.written.inverse(inverse, len(self.ob.data.vertices))
        _write(self.ob, inverse, None)
        if self.names and not self.undo:
            self.check(prefix=self.count)
            self.resize(False)


def _recover(steps, statuses, started, completed):
    errors = []

    def fail(i, exc, uncertain):
        # Recovery lost proof of the group identities. An old receipt cannot
        # authorize a later removal, even if Blender reuses the addresses.
        steps[i].remember(False)
        code, detail = diagnostic(exc)
        statuses[i] = "conflicted" if not uncertain and code == "stale" else "unknown"
        errors.append(RecoveryIssue(i, code, detail))

    for i in reversed(range(started)):
        step = steps[i]
        try:
            bpy.context.view_layer.update()
            step.restore(i < completed)
            bpy.context.view_layer.update()
            step.verify(step.undo, initial=True)
            statuses[i] = "restored"
        except BaseException as exc:
            fail(i, exc, i >= completed)
    # A later recovery or graph handler may have changed an earlier restoration.
    # Item zero was checked last, after all such changes.
    for i in range(1, started):
        if statuses[i] == "restored":
            try:
                steps[i].verify(steps[i].undo)
            except BaseException as exc:
                fail(i, exc, False)
    return tuple(errors)


def _inspect_additions(steps, statuses, started):
    """Only observe. An exposed group has no reliable identity across callbacks."""
    errors = []
    try:
        bpy.context.view_layer.update()
    except BaseException as exc:
        statuses[:started] = ["unknown"] * started
        return (RecoveryIssue(None, *diagnostic(exc)),)
    for i in range(started):
        step = steps[i]
        try:
            step.verify(True)
            statuses[i] = "created"
        except BaseException as exc:
            statuses[i] = "unknown"
            errors.append(RecoveryIssue(i, *diagnostic(exc)))
    return tuple(errors)


def _unique(seen, ob):
    try:
        ids = ob.session_uid, ob.data.session_uid
    except (ReferenceError, AttributeError) as exc:
        raise BatonError("capture", "refresh the mesh and rig") from exc
    if seen.intersection(ids):
        raise BatonError("alias", "object or mesh repeats in batch inputs")
    seen.update(ids)


def _run(adapter, items, guards, direction, dry=False):
    _main()
    # Share the main-thread exclusion across independently vendored adapters.
    thread = threading.main_thread()
    if hasattr(thread, _BUSY):
        raise BatonError("nested", "finish the current edit first")
    setattr(thread, _BUSY, True)
    try:
        return _transaction(adapter, tuple(items), tuple(guards), direction, dry)
    finally:
        _in_flight.clear()
        delattr(thread, _BUSY)


def _item(ob, value, selection=None):
    # Reject evaluated RNA handles before the first graph update can free them.
    try:
        _original(ob, "MESH", check_layer=False)
    except (ReferenceError, AttributeError) as exc:
        raise BatonError("capture", "refresh the mesh and rig") from exc
    return ob, value, selection


def _transaction(adapter, items, guards, direction, dry):
    statuses = ["untouched"] * len(items)
    steps = []
    dependencies = []
    index = guard_index = None
    started = completed = 0

    def sources():
        nonlocal guard_index
        for guard_index, (ob, guard, selection) in enumerate(dependencies):
            adapter._check(ob, guard, guard=True)
            _check_selection(ob, selection)
        guard_index = None

    try:
        if not items and not (dry and guards):
            raise BatonError("empty", "choose at least one target")
        if not items and direction != "apply":
            raise BatonError("direction", "a source-only check has no edit direction")
        for index, item in enumerate(items):
            ob, edit, selection = _item(*item)
            steps.append(_Step(adapter, ob, edit, direction, selection, dry))
        index = None
        for guard_index, item in enumerate(guards):
            ob, guard, selection = _item(*item)
            if type(guard) is not adapter._native.ReadGuard:
                raise BatonError("guard_type", "use this module's immutable read guard")
            dependencies.append((ob, guard, selection))
        guard_index = None
        # Flush graph callbacks once per boundary. No further graph update
        # between checking dependencies and touching the current target.
        bpy.context.view_layer.update()
        seen = set()
        for index, step in enumerate(steps):
            _unique(seen, step.ob)
        index = None
        for guard_index, (ob, _, _) in enumerate(dependencies):
            _unique(seen, ob)
        guard_index = None
        # Check the first writer last. Its preflight and source checks
        # are also its prewrite checks, in the same graph revision.
        for index in range(1, len(steps)):
            steps[index].begin()
        index = None
        sources()
        if not steps:
            return  # Source-only preflight. Never enter the write path.
        index = 0
        steps[0].begin()
        if dry:
            return
        _in_flight.update(step.edit for step in steps if step.names and not step.create_only)
        for index, step in enumerate(steps):
            if index:
                bpy.context.view_layer.update()
                sources()
                step.verify(step.undo, reviewed=True)
            started += 1
            step.write()
            bpy.context.view_layer.update()
            step.verify(not step.undo, initial=True, reviewed=True)
            completed += 1
            # A completed item only needs its inverse and endpoint checks.
            step.written = None
            step.forward = None
            statuses[index] = "created" if step.create_only else "restored" if step.undo else "applied"
        # The last readback already belongs to the final graph revision.
        # With callbacks, flush any follow-up changes and recheck all items.
        if len(steps) > 1 or guards:
            index = None
            remaining = len(steps) - 1
            if _foreign_handlers():
                bpy.context.view_layer.update()
                remaining = len(steps)
            sources()
            for index in range(remaining):
                step = steps[index]
                step.verify(not step.undo, reviewed=True)
        return BatchResult("ok", tuple(statuses))
    except BaseException as exc:
        # Only started targets can need their prepared inverse. Relieve
        # memory pressure before allocating recovery scratch.
        for i in range(started, len(steps)):
            steps[i].release_batches()
        if started and direction == "create_groups":
            errors = _inspect_additions(steps, statuses, started)
            outcome = "creation_failed"
        else:
            errors = _recover(steps, statuses, started, completed)
            outcome = "rollback_failed" if errors else "rolled_back"
        cause = diagnostic(exc)
        code = outcome if started else cause.code
        raise BatchError(BatchResult(code, tuple(statuses), index, cause, guard_index, errors)) from exc
    finally:
        for i in range(started):
            steps[i].release_batches()
