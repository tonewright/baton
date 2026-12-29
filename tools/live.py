# SPDX-License-Identifier: GPL-3.0-or-later
"""Background integration test. Everything comes from the installed extension."""
from array import array
from pathlib import Path
import runpy
import statistics
import sys
import time
import tracemalloc
from unittest.mock import patch

import bpy
import numpy as np
from bl_ext.user_default import baton_probe as probe
from bl_ext.user_default.baton_probe import baton, native

events = runpy.run_path(str(Path(__file__).with_name("events.py")))
emit, load = events["emit"], events["load"]
fixtures = load("fixtures.py")
home = fixtures["initialize"](background=True)
linked, armature, fixture, weights = (fixtures[name] for name in ("linked", "armature", "fixture", "weights"))


def refused(code, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except ValueError as exc:
        assert len(exc.args) == 2 and exc.args[0] == code and exc.args[1], exc
    else:
        raise AssertionError(f"expected {code}")


scene = bpy.context.scene
scene.unit_settings.system = "METRIC"
scene.unit_settings.scale_length = 0.5
rig = armature()
ob = fixture(rig)
data = baton.capture(ob)
point, triangles = native.inspect(data)
assert tuple(point) == (2., 2., 3.), point
assert [tuple(t) for t in triangles] == [tuple(t.vertices) for t in ob.data.loop_triangles]
assert [b[1] for b in data["bones"]] == [None, 0, 1]
assert [g[1] for g in data["groups"]] == [2, None, 0, 1]
assert list(data["corners"]) == [3, 0, 1, 2]
before = weights(ob)
edit, _, _ = native.prepare(data)
data["positions"].fill(99)
data["weights"][0] = 0.
data["groups"].clear()
probe.adapter.apply(ob, edit)
expected = [{**{n: v for n, v in row.items() if n not in ("root", "tip")},
             **{a: row[b] for a, b in (("root", "tip"), ("tip", "root")) if b in row}}
            for row in before]
assert weights(ob) == expected, weights(ob)
refused("stale", probe.adapter.apply, ob, edit)
probe.swap(ob)
assert weights(ob) == before


def malformed():
    from types import SimpleNamespace
    legacy = SimpleNamespace(EXCHANGE=1, CheckedEdit=native.CheckedEdit)
    refused("version", baton.Adapter, legacy)
    with patch.object(baton.threading, "current_thread", return_value=object()):
        refused("thread", baton.capture, ob)
        refused("thread", baton._columns, [], pack=native._deform_columns)
        refused("thread", probe.adapter.apply, ob, edit)
        refused("thread", probe.adapter.check_guard, ob, object())
        refused("thread", probe.adapter.preflight_many, [(ob, edit)])
    refused("edit_type", probe.adapter.apply, ob, object())
    refused("version", baton.Adapter, object())
    good = baton.capture(ob)
    guard = probe.adapter.guard(good)
    plan = native.prepare(good)[0]
    missing = good.copy()
    del missing["positions"]
    try:
        native.prepare(missing)
    except ValueError as exc:
        issue = baton.diagnostic(exc)
        assert issue == exc.args == ("field", "missing positions")
        assert str(issue) == "[field] missing positions"
        assert isinstance(exc.__cause__, KeyError)
    else:
        raise AssertionError("accepted missing positions")
    pos = good["positions"]
    for code, key, wrong in (
        ("contract", "contract", 99),
        ("field", "ids", [1]),
        ("dtype", "positions", pos.astype(np.float64)),
        ("dtype", "positions", pos.astype(">f4")),
        ("layout", "positions", pos[::-1]),
        ("shape", "positions", pos.ravel()),
        ("shape", "positions", pos.reshape(2, 6)),
        ("position", "positions", np.full_like(pos, np.nan)),
        ("weight", "weights", np.full(len(good["weights"]), np.inf, np.float32)),
        ("corner", "corners", np.full(4, -1, np.intc)),
        ("triangle", "triangles", np.full((2, 3), 9, np.intc)),
        ("shape", "offsets", good["offsets"][:-1]),
        ("ambiguous", "bones", good["bones"] * 2),
        ("mapping", "groups", [("mask", 0, False)]),
    ):
        bad = dict(good, **{key: wrong})
        refused(code, native.prepare, bad)
        refused(code, guard.check, bad)
        for after in (False, True):
            refused(code, plan.check, bad, after)
    assert weights(ob) == before


def prepare(mesh):
    return native.prepare(baton.capture(mesh))[0]


def short_columns():
    # Start with exactly matching reused storage. A silent short read must
    # fail even when the missing element would otherwise appear correct.
    class Short:
        def foreach_get(self, field, out):
            out[:-1] = 0

    for field, dtype in (("loop_start", np.intc), ("matrix_local", np.float32),
                         ("select", np.bool_)):
        refused("capture", baton._read_into, Short(), field, np.zeros(16, dtype))
    # Check that a failed selection read cannot authorize a write.
    mesh = fixture(rig)
    adapter = probe.adapter
    evidence = adapter.capture(mesh, selection=True)["selection"]
    plan = prepare(mesh)
    read = baton._read_into

    def incomplete(rows, field, data):
        read(Short() if field == "select" else rows, field, data)

    with (patch.object(baton, "_read_into", incomplete),
          patch.object(baton, "_write", side_effect=AssertionError) as write):
        refused("capture", adapter.apply_many, [(mesh, plan, evidence)])
        write.assert_not_called()


def live_structure():
    """Compare the live path with the standard columns on the same revision."""
    from types import SimpleNamespace

    # One more quad than fits in a 64 KiB corner block.
    mesh = fixture(rig, 4097)
    adapter = probe.adapter
    data = adapter.capture(mesh)
    guard = adapter.guard(data)
    plan = native.prepare(data)[0]

    def current():
        return baton.capture(mesh, _refresh=False, _geometry_only=True)

    state = current()
    assert guard._matches_structure(state) and plan._matches_structure(state, 0)
    assert state["bones"] == data["bones"]
    if not hasattr(guard, "_matches_live_structure"):
        return
    with patch.object(baton.threading, "current_thread", return_value=object()):
        refused("thread", guard._matches_live_structure, state)
    # A missing build qualification must use ordinary RNA even with a new wheel.
    with patch.dict(sys.modules, bpy=SimpleNamespace(app=SimpleNamespace())):
        state = current()
        assert guard._matches_live_structure(state)
        assert "face_offsets" in state

    # Both readers must stop on inconsistent attribute lengths, even if
    # reading coordinates through the original vertices would still match.
    invalid = SimpleNamespace(domain="POINT", data_type="FLOAT_VECTOR", data=[])
    fake = SimpleNamespace(is_evaluated=False, is_editmode=False, is_runtime_data=False,
                           session_uid=mesh.data.session_uid, polygons=mesh.data.polygons,
                           vertices=mesh.data.vertices, edges=mesh.data.edges, loops=mesh.data.loops,
                           attributes={"position": invalid},
                           calc_loop_triangles=mesh.data.calc_loop_triangles,
                           loop_triangles=mesh.data.loop_triangles)
    broken = current()
    broken.mesh = fake
    refused("capture", guard._matches_structure, broken)
    with patch.dict(sys.modules, bpy=SimpleNamespace(app=bpy.app, types=SimpleNamespace(Mesh=type(fake)))):
        refused("capture", guard._matches_live_structure, broken)

    state = current()
    assert guard._matches_live_structure(state) and plan._matches_live_structure(state, 0)
    if "face_offsets" in state:
        assert not qualified_host()
        return
    # An unmodified live read uses the bulk rest column and no geometry columns.
    with (patch.object(baton, "_attribute", side_effect=AssertionError),
          patch.object(baton, "_triangles", side_effect=AssertionError),
          patch.object(baton, "_columns", side_effect=AssertionError)):
        adapter.check_guard(mesh, guard)
        adapter.preflight(mesh, plan)
        # A bad matrix export must abort without retrying a different reader.
        with patch.object(baton, "_read", return_value=np.empty((1, 16), np.float32)):
            refused("capture", adapter.apply, mesh, plan)
    np.testing.assert_array_equal(state["bone_rest"].reshape(-1, 4, 4).transpose(0, 2, 1),
                                  [b[3] for b in data["bones"]])
    # Test changes in the last block, including valid noncanonical triangles.
    for key in ("positions", "edges", "corners", "triangles"):
        column = data[key].copy()
        if key in ("edges", "triangles"):
            column[-1, -2:] = column[-1, -2:][::-1]
        elif key == "positions":
            column[-1, 0] = np.nextafter(column[-1, 0], np.float32(np.inf))
        else:
            column[-1] -= 1
        different = adapter.guard(dict(data, **{key: column}))
        assert not different._matches_structure(current())
        assert not different._matches_live_structure(current())
    # Same counts, but a triangle and a pentagon replace the last two quads.
    offsets, tris = data["face_offsets"].copy(), data["triangles"].copy()
    offsets[-2] -= 1
    tris[-4:] = offsets[-3] + np.array([(0, 1, 2), (3, 4, 5), (3, 5, 6), (3, 6, 7)])
    different = adapter.guard(dict(data, face_offsets=offsets, triangles=tris))
    assert not different._matches_live_structure(current())
    rest = state["bone_rest"]
    rest[-1, 12] = np.nextafter(rest[-1, 12], np.float32(np.inf))
    state["bone_rest"] = rest
    assert not guard._matches_live_structure(state)
    # Even a diagnostic reread matching the original cannot clear a mismatch.
    read = baton._read
    with patch.object(baton, "_read", lambda rows, field, *args:
                      rest if field == "matrix_local" else read(rows, field, *args)):
        refused("stale", adapter.preflight, mesh, plan)
    state.mesh = ob.data
    refused("capture", guard._matches_live_structure, state)
    # The next check must reread the same live mesh and rig, with unchanged counts.
    with patch.object(baton, "_write", side_effect=AssertionError):
        mesh.data.vertices[-1].co.x += 1
        refused("stale", adapter.apply, mesh, plan)
        mesh.data.vertices[-1].co.x -= 1
        rig.data.bones["helper"].use_deform = True
        try:
            refused("stale", adapter.check_guard, mesh, guard)
        finally:
            rig.data.bones["helper"].use_deform = False
    adapter.preflight(mesh, plan)

    # A roll edit changes only the rest basis, keeping hierarchy and lengths.
    previous = bpy.context.view_layer.objects.active
    other_rig = armature()
    target = fixture(other_rig)
    original = adapter.guard(adapter.capture(target))
    bpy.ops.object.mode_set(mode="EDIT")
    other_rig.data.edit_bones["tip"].roll += 0.125
    bpy.ops.object.mode_set(mode="OBJECT")
    bpy.context.view_layer.objects.active = previous
    refused("stale", adapter.check_guard, target, original)
    adapter.check_guard(target, adapter.guard(adapter.capture(target)))


def matching_checks():
    # Cross the 64 KiB comparison boundary in a width-three table. Its last
    # row sits in a short final block. Both readback directions must see it.
    mesh = fixture(rig, 1500)
    initial = probe.adapter.capture(mesh)
    guard = probe.adapter.guard(initial)
    plan = native.prepare(initial)[0]
    probe.adapter.apply(mesh, plan)
    result = probe.adapter.capture(mesh)
    for data, after in ((initial, False), (result, True)):
        plan.check(data, after)
        for name in ("positions", "edges", "corners", "triangles", "weights"):
            values = np.asarray(data[name]).reshape(-1)
            saved = values[-2:].copy()
            if name in ("edges", "triangles"):
                values[-2:] = saved[::-1]
            elif name == "weights":
                values[-1] = 0.625
            else:
                values[-1] += 1 if name == "positions" else -2
            refused("stale", plan.check, data, after)
            if not after:
                refused("stale", guard.check, data)
            values[-2:] = saved
        plan.check(data, after)
    guard.check(initial)
    # A diagnostic reread must never turn a detected difference into success.
    class Changing(dict):
        first = True

        def __getitem__(self, key):
            if key == "positions" and self.first:
                self.first = False
                return initial[key] + 1
            return super().__getitem__(key)

    refused("stale", guard.check, Changing(initial))
    refused("stale", plan.check, Changing(initial), False)
    probe.adapter.revert(mesh, plan)


def packed_parity():
    def expand(runs):
        changes = {}
        for group, value, raw in runs:
            ids = memoryview(raw).cast("i")
            values = memoryview(value).cast("f") if isinstance(value, bytes) else [value] * len(ids)
            for vertex, weight in zip(ids, values, strict=True):
                assert (group, vertex) not in changes
                changes[group, vertex] = weight
        return changes

    mesh = fixture(rig, 4)
    root = mesh.vertex_groups["root"]
    # Distinct weights on both sides of repeated values, including adjacent f32s.
    for v, w in enumerate([0.125, 0.125 + 2**-26, 0.5, 0.5, 0.875]):
        root.add((v,), w, "REPLACE")
    plan = prepare(mesh)
    for undo in (False, True):
        packed = plan.packed(undo)
        assert expand(packed) == expand(plan.batches(undo))
        assert any(isinstance(w, bytes) and len(w) > 4 for _, w, _ in packed)
        assert any(isinstance(w, float) for _, w, _ in packed)
        assert any(w is None for _, w, _ in packed)
        # A partial group may have different run boundaries in the inverse.
        # Compare every prefix, including prefixes inside a run, on both
        # the dense and sparse selection paths.
        inverse = plan.packed(not undo)
        expected = expand(inverse)
        journal = baton._Journal(plan)
        restored = {}
        for group, _, raw in packed:
            for vertex in memoryview(raw).cast("i"):
                journal.record(group, array("i", [vertex]).tobytes())
                restored[group, vertex] = expected[group, vertex]
                for count in (len(mesh.data.vertices), 100_000):
                    assert expand(journal.inverse(inverse, count)) == restored
    initial = baton.capture(mesh)
    plan.check_progress(initial, False, [])
    refused("shape", plan.check_progress, initial, False, [(0, b"abc")])
    refused("progress", plan.check_progress, initial, False, [(0, array("i", [-1]).tobytes())])
    journal = [(g, raw) for g, _, raw in plan.packed(False)]
    refused("progress", plan.check_progress, initial, False, journal + journal[:1])
    group, ids = journal[0]
    refused("shape", plan._check_partial, initial, False, [], group, b"x", b"")
    refused("progress", plan._check_partial, initial, False, journal, group, ids, b"")
    removal, _, removed = next(run for run in plan.packed(False) if run[1] is None)
    refused("progress", plan._check_partial, initial, False, [], removal, b"", removed)
    probe.adapter.apply(mesh, plan)
    plan.check_progress(baton.capture(mesh), False, journal)
    inverse = [(g, raw) for g, _, raw in plan.packed(True)]
    plan.check_progress(initial, True, inverse)

    # Mix complete and partial IDs across the write block boundary.
    n = baton._WRITE_BLOCK_SIZE + 3
    ids = np.arange(n, dtype=np.intc)
    values = np.linspace(0, 1, n, dtype=np.float32)
    values[0] = -0.0
    runs = [(0, values.tobytes(), ids.tobytes()), (1, None, ids.tobytes())]
    for stage in range(3):
        journal = baton._Journal(plan)
        journal.record(0, ids[:1].tobytes())
        journal.interrupt(0, stage, memoryview(ids[-3:]), 2)
        selected = [0, n-3, n-2] if stage == 0 else [0, n-3, n-2, n-1]
        for count in (n, 100_000):
            filtered = list(journal.inverse(runs, count))
            assert all(group == 0 for group, _, _ in filtered)
            assert b"".join(v for _, v, _ in filtered) == values[selected].tobytes()
            assert b"".join(raw for _, _, raw in filtered) == ids[selected].tobytes()

    # Late interruption in a group with many short runs can reuse that
    # verified group, never the following untouched group.
    runs = [(0, i / 1024, ids[2*i:2*i+2].tobytes()) for i in range(1024)]
    runs.append((1, None, ids[:1].tobytes()))
    journal = baton._Journal(plan)
    journal.record(0, ids[:1024].tobytes())
    assert list(journal.inverse(runs, n)) == runs[:512]
    journal.record(0, ids[1024:1536].tobytes())
    assert list(journal.inverse(runs, n)) == runs[:-1]
    journal.record(1, ids[:1].tobytes())
    assert journal.inverse(runs, n) is runs


def stale():
    mesh = fixture(rig)
    plan = prepare(mesh)

    def rejected(target=mesh, code="stale"):
        old = weights(target)
        with patch.object(baton, "_write") as writer:
            refused(code, probe.adapter.apply, target, plan)
            writer.assert_not_called()
        assert old == weights(target)

    rejected(fixture(rig))
    mesh.data = mesh.data.copy()
    rejected()
    plan = prepare(mesh)
    mesh.data.flip_normals()
    rejected()  # same counts, different loop order
    plan = prepare(mesh)
    mesh.data.vertices[0].co.x += 1
    rejected()
    plan = prepare(mesh)
    mesh.location.z += 1
    rejected()
    plan = prepare(mesh)
    scene.unit_settings.scale_length = 1.
    rejected()
    scene.unit_settings.scale_length = 0.5
    mesh.vertex_groups["mask"].add([1], 0.75, "REPLACE")
    rejected()
    plan = prepare(mesh)
    mesh.vertex_groups["root"].lock_weight = True
    rejected()
    refused("protected", prepare, mesh)
    mesh.vertex_groups["root"].lock_weight = False
    bpy.context.view_layer.objects.active = mesh
    mesh.vertex_groups.active_index = 0
    assert bpy.ops.object.vertex_group_move(direction="DOWN") == {"FINISHED"}
    assert mesh.vertex_groups["tip"].index == 1
    rejected()
    plan = prepare(mesh)
    rig.data.bones["root"].use_deform = False
    rejected()
    rig.data.bones["root"].use_deform = True
    rig.location.x += 1
    rejected()
    rig.location.x -= 1
    mesh.modifiers[0].object = armature()
    rejected()
    mesh.modifiers[0].object = rig
    plan = prepare(mesh)
    mesh.modifiers[0].use_deform_preserve_volume = True
    rejected()
    mesh.modifiers[0].use_deform_preserve_volume = False
    mod = mesh.modifiers.new("Extra", "ARMATURE")
    rejected(code="armature")
    mesh.modifiers.remove(mod)
    mesh.modifiers[0].object = None
    rejected(code="identity")
    mesh.modifiers[0].object = rig
    duplicate = linked(mesh.data)
    rejected(code="readonly")
    bpy.data.objects.remove(duplicate, do_unlink=True)
    bpy.context.view_layer.objects.active = mesh
    bpy.ops.object.mode_set(mode="EDIT")
    refused("mode", probe.adapter.apply, mesh, plan)
    bpy.ops.object.mode_set(mode="OBJECT")
    mesh.vertex_groups["root"].name = "renamed"
    rejected()
    refused("missing_group", prepare, mesh)
    bpy.data.objects.remove(mesh, do_unlink=True)
    refused("capture", probe.adapter.apply, mesh, plan)


def rest_edit():
    other = armature()
    mesh = fixture(other)
    plan = prepare(mesh)
    bpy.ops.object.mode_set(mode="EDIT")
    refused("mode", probe.adapter.apply, mesh, plan)
    other.data.edit_bones["root"].tail.x += 0.25
    bpy.ops.object.mode_set(mode="OBJECT")
    refused("stale", probe.adapter.apply, mesh, plan)
    assert weights(mesh) == before


def empty_columns():
    mesh = linked(bpy.data.meshes.new("Loose vertex"))
    mesh.data.from_pydata([(0, 0, 0)], [], [])
    mesh.modifiers.new("Skin", "ARMATURE").object = rig
    for name in ("tip", "root"):
        mesh.vertex_groups.new(name=name)
    for adapter in (probe.adapter, baton.Adapter(native, low_memory=True)):
        data = adapter.capture(mesh)
        assert not len(data["weights"]) and not len(data["triangles"])
        adapter.apply(mesh, native.prepare(data)[0])
    assert weights(mesh) == [{}]

    # A shape key alone must not create deform rows to scan.
    bare = linked(bpy.data.meshes.new("No deform layer"))
    bare.data.vertices.add(1)
    bare.modifiers.new("Skin", "ARMATURE").object = rig
    bare.shape_key_add(name="Basis")
    with patch.object(baton, "_columns", side_effect=AssertionError):
        keyed = probe.adapter.capture(bare)
    assert keyed["offsets"].tolist() == [0, 0]
    assert not len(keyed["members"]) and not len(keyed["weights"])
    if hasattr(native, "_capture_deform"):
        assert native._capture_deform(bare.data, 0) is None
    assert probe.adapter.guard(keyed)._check_live(bare.data) == "rna"
    # An allocated layer can have zero memberships after the last removal.
    group = mesh.vertex_groups["tip"]
    group.add([0], 0., "REPLACE")
    group.remove([0])
    handlers = bpy.app.handlers.depsgraph_update_post
    handlers.append(observe)
    try:
        empty = probe.adapter.capture(mesh)
        assert empty["offsets"].tolist() == [0, 0]
        probe.adapter.guard(empty).check(baton.capture(mesh, low_memory=True))
    finally:
        handlers.remove(observe)


def observe(*args):
    pass


def background_weights():
    import gc
    from types import SimpleNamespace
    from unittest.mock import Mock

    # Force the large-mesh branch on a small fixture so we can inspect
    # every row, including a zero, an empty row and a locked mask.
    mesh = fixture(rig, 3)
    mesh.vertex_groups["mask"].lock_weight = True
    mesh.vertex_groups["tip"].remove([7])
    mesh.vertex_groups["mask"].remove([7])
    mesh.vertex_groups["root"].add([8], 0.123456, "REPLACE")
    other = fixture(rig, 3)
    other.select_set(True)
    bpy.context.view_layer.objects.active = other
    direct = baton.Adapter(native, low_memory=True)
    expected = direct.capture(mesh)
    adapter = probe.adapter

    def scene_state():
        return (bpy.context.active_object, tuple(bpy.context.selected_objects),
                tuple(bpy.data.objects), tuple(bpy.data.meshes), bpy.data.is_dirty,
                weights(other), weights(mesh), mesh.vertex_groups.active_index)

    initial = scene_state()
    assert not baton._can_copy_weights(mesh)
    with patch.object(baton, "_COPY_MIN_CORNERS", 0):
        assert baton._can_copy_weights(mesh)
        idle = SimpleNamespace(modal_operators=[], screen=SimpleNamespace(is_animation_playing=False))
        manager = SimpleNamespace(is_interface_locked=False, windows=[idle])
        context = SimpleNamespace(window=idle, window_manager=manager, mode="OBJECT")
        app = SimpleNamespace(background=False, handlers=bpy.app.handlers, is_job_running=Mock(return_value=False))
        with patch.object(baton, "bpy", SimpleNamespace(app=app, context=context)):
            assert baton._can_copy_weights(mesh)
            for owner, name, value in ((context, "window", None), (manager, "is_interface_locked", True),
                                       (app.is_job_running, "return_value", True),
                                       (idle.screen, "is_animation_playing", True),
                                       (manager, "windows", [idle, SimpleNamespace(modal_operators=[object()])])):
                with patch.object(owner, name, value):
                    assert not baton._can_copy_weights(mesh)
        with patch.object(baton, "_copy_weights", wraps=baton._copy_weights) as copy:
            data = adapter.capture(mesh)
            copy.assert_called_once()
        for field in ("offsets", "members", "weights"):
            assert expected[field].tobytes() == data[field].tobytes()
        assert scene_state() == initial
        native.read_guard(expected).check(data)
        # If Blender refuses the operator after polling, the untouched
        # BMesh must be populated from the original mesh instead.
        failure = RuntimeError("operator unavailable")
        op = Mock(side_effect=failure)
        op.poll.return_value = True
        ops = SimpleNamespace(object=SimpleNamespace(vertex_group_copy_to_selected=op))
        api = SimpleNamespace(app=bpy.app, context=bpy.context, data=bpy.data, ops=ops)
        with patch.object(baton, "bpy", api):
            native.read_guard(expected).check(adapter.capture(mesh))
            op.assert_called_once()
            # The exception still holds the operator frame during collection.
            assert failure.__traceback__ is not None
            gc.collect()
            op.side_effect = [{"CANCELLED"}, {"FINISHED"}]
            for _ in range(2):
                native.read_guard(expected).check(adapter.capture(mesh))
        with patch.object(baton, "_copy_to_target", side_effect=RuntimeError("interrupted")):
            refused("capture", adapter.capture, mesh)
        gc.collect()
        assert scene_state() == initial
        plan = native.prepare(data)[0]
        with patch.object(baton, "_copy_weights", side_effect=AssertionError):
            direct.capture(mesh)
            adapter.capture(mesh, evaluated=True)
            adapter.apply(mesh, plan)
            adapter.revert(mesh, plan)
            for handlers in (bpy.app.handlers.depsgraph_update_pre, bpy.app.handlers.depsgraph_update_post):
                handlers.append(observe)
                try:
                    adapter.capture(mesh)
                finally:
                    handlers.remove(observe)
        assert scene_state() == initial
        empty = linked(bpy.data.meshes.new("Palette only"))
        empty.data.from_pydata([(0, 0, 0), (1, 0, 0), (1, 1, 0)], [], [(0, 1, 2)])
        empty.modifiers.new("Skin", "ARMATURE").object = rig
        empty.vertex_groups.new(name="root")
        assert not len(adapter.capture(empty)["members"])


def transaction_rows():
    # Neither a matching check nor a conflict in the last row should need
    # the three materialized columns. Check guards and both edit directions.
    for low in (False, True):
        adapter = baton.Adapter(native, low_memory=low)
        mesh, source = fixture(rig, 3), fixture(rig, 3)
        original = weights(mesh)
        plan = native.prepare(adapter.capture(mesh))[0]
        guard = adapter.guard(adapter.capture(source))
        guards = [(source, guard)]
        tip = mesh.vertex_groups["tip"]
        with (patch.object(baton, "_columns", side_effect=AssertionError),
              patch.object(baton.bmesh, "new", side_effect=AssertionError)):
            adapter.preflight(mesh, plan)
            tip.remove([3])  # Absent and explicit zero differ.
            refused("stale", adapter.preflight, mesh, plan)
            tip.add([3], 0., "REPLACE")
            source.vertex_groups["mask"].add([11], 0.25, "REPLACE")
            with patch.object(baton, "_write", side_effect=AssertionError):
                refused("stale", adapter.apply_many, [(mesh, plan)], guards=guards)
            source.vertex_groups["mask"].add([11], 0.125, "REPLACE")
            adapter.apply_many([(mesh, plan)], guards=guards)
            adapter.revert_many([(mesh, plan)], guards=guards)
            write = baton._write

            def interrupt(target, runs, journal):
                if journal is None:
                    return write(target, runs, journal)
                write(target, runs[:1], journal)
                raise RuntimeError("interrupt after a completed run")

            with patch.object(baton, "_write", interrupt):
                refused("rolled_back", adapter.apply, mesh, plan)
        assert weights(mesh) == original
        # A structure mismatch still needs complete diagnostic columns.
        with patch.object(baton.bmesh, "new", side_effect=AssertionError):
            mesh.vertex_groups["mask"].lock_weight = True
            refused("stale", adapter.preflight, mesh, plan)
            mesh.vertex_groups["mask"].lock_weight = False
            with patch.object(adapter, "_reader", baton._Reader.COLUMNS):
                adapter.preflight(mesh, plan)
                adapter.apply_many([(mesh, plan)], guards=guards)
                adapter.revert_many([(mesh, plan)], guards=guards)
        assert weights(mesh) == original

    # Exercise exact row boundaries and identity independently of Blender's
    # own constraints on corrupt group indices, duplicate entries and NaNs.
    from types import SimpleNamespace as Record
    rows = [Record(index=v.index, groups=list(v.groups)) for v in source.data.vertices]
    guard._check_rows(rows, None, False)
    refused("identity", guard._check_rows, rows[::-1], None, False)
    refused("stale", guard._check_rows, rows, None, True)
    refused("stale", guard._check_rows, rows[:-1], None, False)
    with patch.object(baton.threading, "current_thread", return_value=object()):
        refused("thread", guard._check_rows, rows, None, False)
    for code, group, weight in (("membership", 1, 0.5), ("membership", 4, 0.5),
                                ("weight", 0, float("nan")), ("stale", 0, 0.0)):
        rows[-1].groups.append(Record(group=group, weight=weight))
        refused(code, guard._check_rows, rows, None, False)
        rows[-1].groups.pop()


def callback_capture(mesh, reference, qualified):
    """Ordinary capture with a host observer. Compare against Python RNA."""
    from types import SimpleNamespace

    adapter = baton.Adapter(native)
    capture = adapter._capture_deform
    expected = adapter.guard(reference)
    original = weights(mesh)
    for handlers in (bpy.app.handlers.depsgraph_update_pre, bpy.app.handlers.depsgraph_update_post):
        handlers.append(observe)
        try:
            with patch.object(baton, "_copy_weights", side_effect=AssertionError):
                if qualified:
                    with (patch.object(baton.bmesh, "new", side_effect=AssertionError),
                          patch.object(baton, "_columns", side_effect=AssertionError)):
                        data = adapter.capture(mesh, selection=True)
                else:
                    data = adapter.capture(mesh, selection=True)
                expected.check(data)
                for key in ("offsets", "members", "weights"):
                    a, b = memoryview(data[key]), memoryview(reference[key])
                    assert a.c_contiguous and not a.readonly
                    assert a.shape == b.shape and a.format == b.format and a.tobytes() == b.tobytes()
                # Older wheels and unavailable layouts still capture the same rows.
                for unavailable in (None, lambda *_: None):
                    with patch.object(adapter, "_capture_deform", unavailable):
                        expected.check(adapter.capture(mesh))
                # A failed read must never turn into a successful BMesh retry.
                with patch.object(adapter, "_capture_deform", side_effect=ValueError("capture", "short read")):
                    refused("capture", adapter.capture, mesh)
                with patch.object(adapter, "_capture_deform", return_value=bytearray(4)):
                    refused("capture", adapter.capture, mesh)
                plan = native.prepare(data)[0]
                data["weights"][0] = 0.875
                assert weights(mesh) == original
                with patch.object(adapter, "_capture_deform", side_effect=AssertionError):
                    adapter.capture(mesh, evaluated=True)
                    with patch.object(baton.threading.main_thread(), baton._BUSY, True, create=True):
                        expected.check(adapter.capture(mesh))
                    adapter.preflight(mesh, plan)
                    adapter.apply(mesh, plan)
                    adapter.revert(mesh, plan)
                expected.check(adapter.capture(mesh))
        finally:
            handlers.remove(observe)
    assert weights(mesh) == original
    if not qualified:
        return
    groups = len(mesh.vertex_groups)
    with patch.object(baton.threading, "current_thread", return_value=object()):
        refused("thread", capture, mesh.data, groups)
    evaluated = mesh.evaluated_get(bpy.context.evaluated_depsgraph_get()).data
    assert evaluated.is_runtime_data and capture(evaluated, groups) is None
    refused("membership", capture, mesh.data, 0)
    # Simulate a change between sizing and filling, before reacquiring
    # any Blender storage. Never expose a truncated or overfull result.
    class Changed:
        types = bpy.types

        def __init__(self, change):
            self.change = change
            self.first = True

        @property
        def app(self):
            if self.first:
                self.first = False
                return bpy.app
            return self.change() or bpy.app

    group = mesh.vertex_groups["mask"]
    for change in (SimpleNamespace, lambda: group.add([0], 0., "REPLACE"), lambda: group.remove([0])):
        with patch.dict(sys.modules, bpy=Changed(change)):
            refused("capture", capture, mesh.data, groups)
    expected.check(adapter.capture(mesh))


def qualified_host():
    known = (bpy.app.version, bpy.app.build_hash, bpy.app.build_date, bpy.app.build_time) in {
        ((4, 5, 9), b"8bf95cbd38d1", b"2026-04-21", b"01:33:45"),
        ((5, 1, 2), b"ec6e62d40fa9", b"2026-05-19", b"01:37:34"),
    }
    return known and bpy.app.build_type == b"Release" and sys.platform == "win32"


def native_transaction_rows():
    from types import SimpleNamespace

    # Cross both the row batching and capture count boundaries.
    mesh = fixture(rig, 1026)
    last = len(mesh.data.vertices) - 1
    boundaries = (256, 4096)
    probes = [v for boundary in boundaries for v in (boundary - 1, boundary)] + [last]
    for group in mesh.vertex_groups:
        group.remove([0])
    for i in range(16):
        extra = mesh.vertex_groups.new(name=f"layer{i}")
        extra.add(probes, i / 16, "REPLACE")
        extra.lock_weight = True
    adapter = baton.Adapter(native, low_memory=True)
    data = adapter.capture(mesh)
    guard = adapter.guard(data)
    plan = native.prepare(data)[0]
    original = weights(mesh)
    # Independent reference reads use the original per-element RNA packer.
    reference = baton.capture(mesh, low_memory=True)
    guard.check(reference)
    qualified = qualified_host()
    callback_capture(mesh, reference, qualified)
    reader = "native" if qualified else "rna"
    assert adapter._reader is baton._Reader.LIVE
    assert guard._check_live(mesh.data) == reader
    assert plan._check_live(mesh.data, len(mesh.vertex_groups), False, None) == reader
    refused("membership", plan._check_live, mesh.data, len(mesh.vertex_groups) + 1, False, None)
    with patch.object(baton.threading, "current_thread", return_value=object()):
        refused("thread", guard._check_live, mesh.data)
    duplicate = mesh.data.copy()
    try:
        refused("capture", guard._check_live, duplicate)
    finally:
        bpy.data.meshes.remove(duplicate)
    evaluated = mesh.evaluated_get(bpy.context.evaluated_depsgraph_get())
    refused("capture", guard._check_live, evaluated.data)
    if qualified:
        # A runtime result can carry a UID without setting is_evaluated.
        # Even with matching identity it must never need an address.
        runtime = SimpleNamespace(is_evaluated=False, is_editmode=False, is_runtime_data=True,
                                  session_uid=mesh.data.session_uid, vertices=mesh.data.vertices)
        module = SimpleNamespace(app=bpy.app, types=SimpleNamespace(Mesh=type(runtime)))
        with patch.dict(sys.modules, bpy=module):
            assert guard._check_live(runtime) == "rna"
            extra.remove([last])
            refused("stale", guard._check_live, runtime)
            extra.add([last], 15 / 16, "REPLACE")
    # Unknown, incomplete and differently typed host metadata must still
    # check every row through RNA. No Mesh type or address is available here.
    props = {k: getattr(bpy.app, k) for k in ("version", "build_type", "build_date", "build_time", "build_hash")}
    for fields in ({"version": (5, 2, 0)}, dict(props, build_hash="unknown"),
                   dict(props, build_type=b"Debug"), dict(props, build_time=b"00:00:00")):
        with patch.dict(sys.modules, bpy=SimpleNamespace(app=SimpleNamespace(**fields))):
            if hasattr(native, "_capture_deform"):
                assert native._capture_deform(mesh.data, len(mesh.vertex_groups)) is None
            assert guard._check_live(mesh.data) == "rna"
            extra.remove([last])
            refused("stale", guard._check_live, mesh.data)
            extra.add([last], 15 / 16, "REPLACE")
    with (patch.object(baton.bmesh, "new", side_effect=AssertionError),
          patch.object(baton, "_columns", side_effect=AssertionError)):
        for i in probes:
            # A single f32 step must fail even when every row count matches.
            extra.add([i], 15 / 16 - 2**-24, "REPLACE")
            refused("stale", guard._check_live, mesh.data)
            extra.remove([i])
            refused("stale", guard._check_live, mesh.data)
            extra.add([i], 15 / 16, "REPLACE")
            assert guard._check_live(mesh.data) == reader
        # Reallocate membership storage, then restore in a different order.
        zero = mesh.vertex_groups["layer0"]
        zero.remove([last])
        for path in (baton._Reader.RNA, baton._Reader.LIVE):
            with patch.object(adapter, "_reader", path):
                refused("stale", adapter.preflight, mesh, plan)
        zero.add([last], 0., "REPLACE")
        assert guard._check_live(mesh.data) == reader
        adapter.apply(mesh, plan)
        assert plan._check_live(mesh.data, len(mesh.vertex_groups), True, None) == reader
        adapter.revert(mesh, plan)
        assert guard._check_live(mesh.data) == reader
    assert weights(mesh) == original


def portable_transaction_rows():
    """Force the real RNA collections through both sides of the short row limit."""
    from types import SimpleNamespace

    mesh = fixture(rig, 3)
    widths = [0, 1, 7, 8, 9, 17]
    for group in mesh.vertex_groups:
        group.remove(list(range(len(widths))))
    masks = [mesh.vertex_groups.new(name=f"mask{i}") for i in range(max(widths))]
    for i, mask in enumerate(masks):
        mask.add([v for v, width in enumerate(widths) if i < width], i / 32, "REPLACE")
    adapter = probe.adapter
    data = baton.capture(mesh, low_memory=True)
    guard = adapter.guard(data)
    plan = native.prepare(data)[0]
    module = SimpleNamespace(app=SimpleNamespace(), types=bpy.types)
    with (patch.dict(sys.modules, bpy=module),
          patch.object(baton.bmesh, "new", side_effect=AssertionError),
          patch.object(baton, "_columns", side_effect=AssertionError)):
        assert type(mesh.data.vertices) is bpy.types.bpy_prop_collection
        assert guard._check_live(mesh.data) == "rna"
        adapter.check_guard(mesh, guard)
        adapter.preflight(mesh, plan)
        # A clipped read must never accept the original prefix, even if
        # every excess weight lies beyond the expected seven entries.
        for mask in masks[7:]:
            mask.add([2], 0., "REPLACE")
            refused("stale", adapter.check_guard, mesh, guard)
        refused("stale", adapter.preflight, mesh, plan)
        for mask in masks[7:]:
            mask.remove([2])
        masks[0].remove([2])
        refused("stale", adapter.check_guard, mesh, guard)
        masks[0].add([2], 0., "REPLACE")
        adapter.check_guard(mesh, guard)
        masks[0].remove([1])
        refused("stale", adapter.check_guard, mesh, guard)
        masks[0].add([1], 0., "REPLACE")
        masks[0].add([0], 0., "REPLACE")
        refused("stale", adapter.check_guard, mesh, guard)
        masks[0].remove([0])
        masks[6].add([2], float(np.nextafter(np.float32(6 / 32), np.float32(1))), "REPLACE")
        refused("stale", adapter.check_guard, mesh, guard)
        masks[6].add([2], 6 / 32, "REPLACE")
        adapter.check_guard(mesh, guard)

    # The plan legitimately grows seven entries to eight. Limiting the
    # result read to eight could hide a ninth entry and authorize Revert.
    mesh.vertex_groups.remove(mesh.vertex_groups["tip"])
    for group in list(mesh.vertex_groups)[-7:]:
        group.add([0], 0.5, "REPLACE")
    original = weights(mesh)
    growth = native.append(adapter.capture(mesh), [(2, "tip")], True)
    with (patch.dict(sys.modules, bpy=module),
          patch.object(baton.bmesh, "new", side_effect=AssertionError)):
        adapter.apply(mesh, growth)
        assert len(mesh.data.vertices[0].groups) == 8
        adapter.revert(mesh, growth)
        assert weights(mesh) == original
        adapter.apply(mesh, growth)
        mesh.vertex_groups["mask"].add([0], 0., "REPLACE")
        # Check the row directly too, before a graph update can expire
        # the separate receipt for the added group.
        refused("stale", growth._check_live, mesh.data, len(mesh.vertex_groups), True, None)
        with patch.object(baton, "_write", side_effect=AssertionError):
            refused("stale", adapter.revert, mesh, growth)
        assert len(mesh.data.vertices[0].groups) == 9


def wide_transaction_rows():
    from types import SimpleNamespace as Record

    mesh = fixture(rig, 4)
    # Include two widths that collide in the bounded buffer cache. Keep
    # adjacent equal rows to expose any leak from a short foreach_get.
    for group in range(16):
        extra = mesh.vertex_groups.new(name=f"mask{group}")
        extra.add([0, 1, 2, 4, 5, 6, 8, 9], group / 16, "REPLACE")
        if group < 8:
            extra.add([3, 7, 11, 15], group / 16, "REPLACE")
        extra.lock_weight = True
    original = weights(mesh)
    data = probe.adapter.capture(mesh)
    guard = probe.adapter.guard(data)
    plan = native.prepare(data)[0]
    with patch.object(baton.bmesh, "new", side_effect=AssertionError):
        write = baton._write

        def partial(target, runs, journal):
            if journal is None:
                return write(target, runs, journal)
            write(target, runs[:1], journal)
            raise RuntimeError("interrupt a wide row")

        with patch.object(baton, "_write", partial):
            refused("rolled_back", probe.adapter.apply, mesh, plan)
        assert weights(mesh) == original
        probe.adapter.preflight(mesh, plan)
        probe.adapter.apply(mesh, plan)
        probe.adapter.preflight(mesh, plan, "revert")
        probe.adapter.revert(mesh, plan)
        extra.add([9], 0.875, "REPLACE")
        refused("stale", probe.adapter.preflight, mesh, plan)
        extra.remove([9])
        refused("stale", probe.adapter.preflight, mesh, plan)
        extra.add([9], 15 / 16, "REPLACE")
    assert weights(mesh) == original

    class Row(list):
        skip = None

        def foreach_get(self, field, out):
            for i, g in enumerate(self):
                if field != self.skip or i:
                    out[i] = getattr(g, field)

    rows = [Record(index=v.index, groups=Row(v.groups)) for v in mesh.data.vertices]
    guard._check_rows(rows, None, False)
    for field, code in (("group", "membership"), ("weight", "weight")):
        rows[11].groups.skip = field
        refused(code, guard._check_rows, rows, None, False)
    rows[11].groups.skip = None
    guard._check_rows(rows, None, False)


def column_checks():
    from types import SimpleNamespace as Record

    rows = [Record(index=i, groups=[]) for i in range(4)]
    rows[1].groups = [Record(group=2, weight=-0.), Record(group=0, weight=0.1)]
    pack = native._deform_columns
    columns = baton._columns(rows, pack=pack)
    assert columns[0].tolist() == [0, 0, 2, 2, 2]
    assert columns[1].tolist() == [0, 2]
    assert columns[2].tobytes() == array("f", [0.1, -0.]).tobytes()
    refused("identity", baton._columns, rows[::-1], pack=pack)

    class Short(list):
        def __len__(self):
            return super().__len__() + 1

    refused("identity", baton._columns, Short(rows), pack=pack)
    # Two 16,384-word staging buffers plus one vertex. Shorten the first
    # row so a buffer boundary falls inside a later membership row.
    many = [Record(index=i, groups=rows[1].groups) for i in range(32769)]
    many[0].groups = many[0].groups[:1]
    for old, new in zip(baton._columns(many), baton._columns(many, pack=pack), strict=True):
        assert old.tobytes() == new.tobytes()
    data = baton.capture(ob)
    for code, group, weight in (("membership", 2, 1.), ("weight", 1, float("nan"))):
        rows[1].groups[1] = Record(group=group, weight=weight)
        data["offsets"], data["members"], data["weights"] = baton._columns(rows, pack=pack)
        refused(code, native.prepare, data)


def capture_parity():
    def check_layers(vertices, layer, *columns):
        # Inspect the temporary BMesh before capture frees it.
        assert len(vertices.layers.shape) == 0, "temporary BMesh copied shape keys"
        baton._python_columns(vertices, layer, *columns)

    # Mixed face sizes, a loose edge, an isolated vertex and noncanonical group order.
    data = bpy.data.meshes.new("Domains")
    data.from_pydata([(0, 0, 0), (1, 0, 0), (2, 1, 0), (1, 2, 0), (0, 1, 0),
                      (3, 0, 0), (4, 0, 0), (5, 0, 0), (6, 0, 0)],
                     [(7, 6)], [(1, 2, 3, 4, 0), (2, 1, 5)])
    data.update()
    mesh = linked(data)
    mesh.modifiers.new("Skin", "ARMATURE").object = rig
    tip, mask, root = [mesh.vertex_groups.new(name=n) for n in ("tip", "mask", "root")]
    root.add([2, 3, 6, 8], 0.123456, "REPLACE")
    mask.add([3, 4, 8], 0., "REPLACE")
    tip.add([1, 2, 7, 8], 0.789, "REPLACE")
    mesh.shape_key_add(name="Basis")
    key = mesh.shape_key_add(name="Move")
    key.data[2].co.z = 3
    key.value = 0.5
    uv = data.uv_layers.new(name="Keep")
    uv.uv[0].vector = (0.25, 0.75)
    direct = baton.Adapter(native, low_memory=True)
    original = weights(mesh)
    for adapter in (probe.adapter, direct):
        snapshot = baton.capture(mesh, _pack=check_layers)
        assert type(snapshot) is dict
        plan = native.prepare(snapshot)[0]
        assert snapshot["positions"][2, 2] == 0
        assert snapshot["edges"].tolist() == [list(e.vertices) for e in data.edges]
        assert snapshot["corners"].tolist() == [c.vertex_index for c in data.loops]
        assert snapshot["triangles"].tolist() == [list(t.loops) for t in data.loop_triangles]
        for i, v in enumerate(data.vertices):
            start, end = snapshot["offsets"][i:i+2]
            row = list(zip(snapshot["members"][start:end], snapshot["weights"][start:end]))
            assert row == sorted((g.group, g.weight) for g in v.groups)
        with patch.object(baton, "_python_columns", side_effect=AssertionError):
            fast = adapter.capture(mesh)
            plan.check(fast, False)
            for name in ("offsets", "members", "weights"):
                a, b = memoryview(snapshot[name]), memoryview(fast[name])
                assert b.c_contiguous and not b.readonly and a.format == b.format
                assert a.tobytes() == b.tobytes()
            fast["weights"][0] = 0.5
            adapter.apply(mesh, plan)
    assert weights(mesh) == original
    with patch.object(native, "_deform_columns", None):
        legacy = baton.Adapter(native)
        plan = native.prepare(legacy.capture(mesh))[0]
        legacy.apply(mesh, plan)
        legacy.revert(mesh, plan)
    assert weights(mesh) == original
    assert key.data[2].co.z == 3 and tuple(uv.uv[0].vector) == (0.25, 0.75)


def triangle_capture():
    from types import SimpleNamespace

    # Corner IDs differ from vertex IDs. Include opposite winding, a loose
    # vertex and a nonzero shape key so evaluated positions differ from base.
    data = bpy.data.meshes.new("Triangles")
    data.from_pydata([(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (3, 0, 0)],
                     [], [(2, 1, 0), (3, 0, 2)])
    data.update()
    mesh = linked(data)
    mesh.modifiers.new("Skin", "ARMATURE").object = rig
    for name in ("tip", "root"):
        mesh.vertex_groups.new(name=name)
    mesh.shape_key_add(name="Basis")
    key = mesh.shape_key_add(name="Lift")
    key.data[2].co.z = 1
    key.value = 0.5
    for evaluated in (False, True):
        state = probe.adapter.capture(mesh, evaluated=evaluated)
        source = mesh.evaluated_get(bpy.context.evaluated_depsgraph_get()) if evaluated else mesh
        current = source.data
        current.calc_loop_triangles()
        assert state["triangles"].tolist() == [list(t.loops) for t in current.loop_triangles]
        assert state["positions"].tobytes() == baton._read(current.vertices, "co", 3, np.float32).tobytes()
        assert state["positions"][2, 2] == (0.5 if evaluated else 0.)
        native.inspect(state)
    plan = prepare(mesh)
    guard = probe.adapter.guard(probe.adapter.capture(mesh))
    probe.adapter.check_guard(mesh, guard)
    rotated = probe.adapter.capture(mesh)
    rotated["triangles"][-1] = np.roll(rotated["triangles"][-1], 1)
    refused("stale", probe.adapter.check_guard, mesh, probe.adapter.guard(rotated))
    with patch.dict(sys.modules, bpy=SimpleNamespace(app=SimpleNamespace(), types=bpy.types)):
        with patch.object(baton, "_triangles", side_effect=AssertionError):
            probe.adapter.check_guard(mesh, guard)
            probe.adapter.preflight(mesh, plan)
            state = baton.capture(mesh, _refresh=False, _geometry_only=True)
            assert not probe.adapter.guard(rotated)._matches_live_structure(state)
            state["triangles"] = rotated["triangles"]
            assert not guard._matches_live_structure(state)
        refused("stale", guard.check, rotated)
        refused("stale", probe.adapter.check_guard, mesh, probe.adapter.guard(rotated))
    data.flip_normals()
    refused("stale", probe.adapter.preflight, mesh, plan)
    changed = probe.adapter.capture(mesh)
    refused("stale", guard.check, changed)
    refused("stale", plan.check, changed, False)


def evaluated():
    mesh = fixture(rig)
    same_size = baton.capture(mesh, evaluated=True)
    assert len(same_size["positions"]) == 4
    refused("evaluated", native.prepare, same_size)
    mesh.modifiers.new("More faces", "SUBSURF")
    evaluated = baton.capture(mesh, evaluated=True)
    assert len(evaluated["positions"]) > 4
    native.inspect(evaluated)
    refused("evaluated", native.prepare, evaluated)
    refused("evaluated", native.prepare, baton.Adapter(native, low_memory=True).capture(mesh, evaluated=True))
    plan = prepare(mesh)
    guard = probe.adapter.guard(probe.adapter.capture(mesh))
    target = fixture(rig)
    target_plan = prepare(target)
    live = mesh.evaluated_get(bpy.context.evaluated_depsgraph_get())
    refused("evaluated", baton.capture, live)
    # A graph update may invalidate an evaluated object before it can be checked.
    with patch.object(baton, "bpy") as api:
        refused("evaluated", probe.adapter.preflight, live, plan)
        refused("evaluated", probe.adapter.apply_many, [(target, target_plan)], guards=[(live, guard)])
        api.context.view_layer.update.assert_not_called()
    assert weights(mesh) == before
    probe.swap(mesh)
    assert weights(mesh) == expected
    assert len(baton.capture(mesh)["positions"]) == 4


def inverse(adapter):
    mesh = fixture(rig)
    plan = prepare(mesh)
    with patch.object(baton, "_write") as writer:
        adapter.preflight(mesh, plan)
        refused("stale", adapter.revert, mesh, plan)
        refused("edit_type", adapter.preflight, mesh, object())
        refused("direction", adapter.preflight, mesh, plan, "undo")
        writer.assert_not_called()
    adapter.apply(mesh, plan)
    adapter.preflight(mesh, plan, "revert")
    mesh.vertex_groups["mask"].add([0], 0.5, "REPLACE")
    refused("stale", adapter.revert, mesh, plan)
    assert weights(mesh)[0]["mask"] == 0.5
    mesh.vertex_groups["mask"].add([0], 0.125, "REPLACE")
    adapter.revert(mesh, plan)
    assert weights(mesh) == before


def recovery(adapter):
    inverse(adapter)
    write = baton._write
    for kind in ("exception", "silent", "lost_target"):
        mesh = fixture(rig)
        plan = prepare(mesh)
        calls = []

        def partial(target, runs, journal):
            calls.append(1)
            if len(calls) > 1:
                return write(target, runs, journal)
            write(target, runs[:3], journal)
            assert weights(target) not in (before, expected)
            if kind == "lost_target":
                target.data = target.data.copy()
            if kind != "silent":
                raise RuntimeError("injected partial write")

        with patch.object(baton, "_write", partial):
            refused("rollback_failed" if kind == "lost_target" else "rolled_back",
                    adapter.apply, mesh, plan)
        if kind == "lost_target":
            assert len(calls) == 1 and weights(mesh) != before
        else:
            assert len(calls) == 2 and weights(mesh) == before


def measure():
    mesh = fixture(rig, 2500)
    samples = []
    for i in range(6):
        start = time.perf_counter()
        data = probe.adapter.capture(mesh)
        captured = time.perf_counter()
        plan, conversion, transfer = native.prepare(data)
        ready = time.perf_counter()
        probe.adapter.apply(mesh, plan)
        done = time.perf_counter()
        if i:
            samples.append((captured - start, conversion, transfer, done - ready))
    payload = sum(memoryview(v).nbytes for v in data.values() if isinstance(v, (np.ndarray, array, memoryview)))
    tracemalloc.start()
    try:
        captured = probe.adapter.capture(mesh)
        _, peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    assert len(captured["positions"]) == 10000
    assert weights(mesh)[:4] == before
    stages = ("capture", "conversion", "transfer", "apply")
    emit("small_mesh", vertices=len(captured["positions"]), numeric_bytes=payload, traced_peak_bytes=peak,
         median_ms={k: round(statistics.median(v)*1000, 3) for k, v in zip(stages, zip(*samples), strict=True)})


malformed()
matching_checks()
short_columns()
packed_parity()
stale()
rest_edit()
empty_columns()
background_weights()
transaction_rows()
native_transaction_rows()
live_structure()
portable_transaction_rows()
wide_transaction_rows()
column_checks()
capture_parity()
triangle_capture()
evaluated()
recovery(probe.adapter)
recovery(baton.Adapter(native, low_memory=True))
transactions = load("transactions.py")
transactions["diagnostics"](probe.adapter, fixture, rig, weights)
transactions["reader_failures"](probe.adapter, fixture, rig, weights)
transactions["recovery_storage"](probe.adapter, fixture, rig, weights)
other = transactions["foreign"](home)
for low in (False, True):
    adapter = baton.Adapter(native, low_memory=low)
    transactions["staging"](adapter, fixture, rig, weights, other)
    transactions["structure"](adapter, fixture, rig, weights, refused)
    transactions["batch"](adapter, fixture, rig, weights, other)
    transactions["grouped_batch"](adapter, fixture, rig, weights)
    transactions["provision"](adapter, fixture, rig, weights)
    transactions["selection"](adapter, fixture, rig, weights, refused)
# The structural tests installed Baton's receipt observer. Finish that
# session so the following probes start with a clean background context.
baton.clear_receipts()
large = load("large.py")
if "--memory" in sys.argv:
    memory = load("memory.py")
    if sys.argv[-1].startswith("sparse-"):
        memory["sparse"](rig, large, sys.argv[-1])
    elif sys.argv[-1].startswith("batch-"):
        transactions["profile"](rig, large, memory["counters"], sys.argv[-1])
    else:
        memory["measure"](rig, large, sys.argv[-1])
else:
    for low in (False, True):
        large["interrupted_blocks"](rig, baton.Adapter(native, low_memory=low), refused)
    measure()
if "--profile" in sys.argv:
    large["profile"](rig)
emit("probe_passed", mode="background")
(home / "passed").touch()
