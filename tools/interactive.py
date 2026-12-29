# SPDX-License-Identifier: GPL-3.0-or-later
"""Foreground Blender probe. Run only through check.py in its disposable profile."""
from pathlib import Path
import runpy
import sys
import traceback
from unittest.mock import patch

import bpy
from bl_ext.user_default import baton_probe as probe
from bl_ext.user_default.baton_probe import baton, native

scripts = Path(__file__).parent
fixtures = runpy.run_path(str(scripts / "fixtures.py"))
home = fixtures["initialize"](background=False)
large = runpy.run_path(str(scripts / "large.py"))
weights = fixtures["weights"]


class BATON_OT_swap(bpy.types.Operator):
    bl_idname = "baton.swap"
    bl_label = "Test checked swap"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        probe.swap(context.active_object)
        return {"FINISHED"}


def state():
    context = bpy.context
    return (bpy.data.is_dirty, context.mode, context.active_object, tuple(context.selected_objects),
            tuple(bpy.data.objects), tuple(bpy.data.meshes),
            tuple(op.bl_idname for op in context.window_manager.operators))


def checked_copy(bm, ob, copy=baton._copy_weights):
    # Do not let a silent fallback pass the UI and undo checks.
    assert copy(bm, ob)
    return True


def exercise():
    rig = fixtures["armature"]()
    if "--memory" in sys.argv:
        memory = runpy.run_path(str(scripts / "memory.py"))
        memory["sparse"](rig, large, sys.argv[-1])
        return

    source = fixtures["fixture"](rig, 3)
    source.vertex_groups["mask"].lock_weight = True
    source.vertex_groups["tip"].remove([7])
    source.vertex_groups["mask"].remove([7])
    other = fixtures["fixture"](rig, 3)
    other.select_set(True)
    bpy.context.view_layer.objects.active = other
    source_name, other_name = source.name, other.name
    before = weights(source), weights(other), source.vertex_groups.active_index
    for marker in range(3):
        bpy.context.scene["marker"] = marker
        bpy.ops.ed.undo_push(message=f"Marker {marker}")
    bpy.ops.ed.undo()
    assert bpy.context.scene["marker"] == 1
    bpy.ops.wm.save_as_mainfile(filepath=str(home / "test.blend"))
    yield  # Let Blender process the file-save notification.
    assert not bpy.data.is_dirty
    # Undo can invalidate every old RNA handle.
    source, other = (bpy.data.objects[name] for name in (source_name, other_name))
    expected = baton.Adapter(native, low_memory=True).capture(source)
    initial = state()
    with patch.object(baton, "_COPY_MIN_CORNERS", 0):
        with patch.object(baton, "_copy_weights", wraps=checked_copy) as copy:
            data = probe.adapter.capture(source)
            copy.assert_called_once()
        for field in ("offsets", "members", "weights"):
            assert expected[field].tobytes() == data[field].tobytes()
        native.read_guard(expected).check(data)
        assert state() == initial

        def observe(*args):
            pass

        handlers = bpy.app.handlers.depsgraph_update_post
        handlers.append(observe)
        try:
            with patch.object(baton, "_copy_weights", side_effect=AssertionError):
                native.read_guard(expected).check(probe.adapter.capture(source))
            assert state() == initial
        finally:
            handlers.remove(observe)
        yield  # Check again after queued notifications and redraw.
        assert state() == initial
        assert before == (weights(source), weights(other), source.vertex_groups.active_index)
        for action, marker in ((bpy.ops.ed.redo, 2), (bpy.ops.ed.undo, 1), (bpy.ops.ed.undo, 0)):
            assert action() == {"FINISHED"}
            assert bpy.context.scene["marker"] == marker

        # A capture inside a host operator must leave exactly one undo step.
        bpy.utils.register_class(BATON_OT_swap)
        try:
            original = weights(bpy.context.active_object)
            with patch.object(baton, "_copy_weights", wraps=checked_copy) as copy:
                assert bpy.ops.baton.swap("EXEC_DEFAULT", True) == {"FINISHED"}
                copy.assert_called_once()
            changed = weights(bpy.context.active_object)
            assert changed != original
            history = state()
            probe.adapter.capture(bpy.context.active_object)
            assert state() == history
            bpy.ops.ed.undo()
            assert weights(bpy.context.active_object) == original
            bpy.ops.ed.redo()
            assert weights(bpy.context.active_object) == changed
        finally:
            bpy.utils.unregister_class(BATON_OT_swap)

    # Cross the real corner threshold and trigger packed replacements.
    mesh, reference = large["grid"](bpy.data.objects["TestRig"], 200, 150, 65536)
    with patch.object(baton, "_copy_weights", wraps=checked_copy) as copy:
        large["partial_write"](mesh, reference)
        copy.assert_called_once()  # Only the initial capture, never during recovery.

    data = probe.adapter.capture(mesh, selection=True)
    plan = native.prepare(data)[0]
    guard = probe.adapter.guard(probe.adapter.capture(bpy.data.objects[source_name]))
    items = [(mesh, plan, data["selection"])]
    dependencies = [(bpy.data.objects[source_name], guard)]
    write = baton._write

    def observed_write(target, *args):
        # Check the transaction exclusion without refreshing the graph.
        assert not baton._can_copy_weights(target)
        return write(target, *args)

    with (patch.object(baton, "_COPY_MIN_CORNERS", 0),
          patch.object(baton.bmesh, "new", side_effect=AssertionError),
          patch.object(baton, "_write", observed_write),
          patch.object(baton, "_copy_weights", side_effect=AssertionError)):
        assert baton._can_copy_weights(mesh) and baton._can_copy_weights(dependencies[0][0])
        probe.adapter.preflight(mesh, plan, selection=data["selection"])
        probe.adapter.apply_many(items, guards=dependencies)
        probe.adapter.revert_many(items, guards=dependencies)
    large["verify"](probe.adapter.capture(mesh), reference)


steps = exercise()


def tick():
    try:
        window = bpy.context.window_manager.windows[0]
        area = next(a for a in window.screen.areas if a.type == "VIEW_3D")
        region = next(r for r in area.regions if r.type == "WINDOW")
        with bpy.context.temp_override(window=window, area=area, region=region):
            next(steps)
        return 0.1
    except StopIteration:
        print("Baton interactive checks passed", flush=True)
        (home / "passed").touch()
    except Exception:
        traceback.print_exc()
    bpy.ops.wm.quit_blender()
    return None


bpy.context.preferences.view.show_splash = False
bpy.context.preferences.view.use_save_prompt = False
bpy.app.timers.register(tick, first_interval=0.1)
