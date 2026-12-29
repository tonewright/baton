# SPDX-License-Identifier: GPL-3.0-or-later
"""Shared profile checks and synthetic skinned meshes for the Blender probes."""
import os
from pathlib import Path
import sys

import bpy
import numpy as np
from bl_ext.user_default import baton_probe as probe
from bl_ext.user_default.baton_probe import baton, native


def initialize(*, background):
    home = Path(os.environ["BLENDER_USER_RESOURCES"]).resolve()
    if not __debug__ or bpy.app.background != background or bpy.app.online_access or home != Path.cwd():
        raise RuntimeError("expected isolated offline Blender in the requested mode with assertions")
    for module in (probe, baton, native):
        assert Path(module.__file__).resolve().is_relative_to(home), module.__file__
    for kind in ("CONFIG", "SCRIPTS", "EXTENSIONS", "DATAFILES"):
        assert Path(bpy.utils.user_resource(kind)).resolve().is_relative_to(home)
    build = getattr(bpy.app, "build_hash", None)
    emit("probe_started", blender=bpy.app.version_string, build=build.decode("ascii", "replace") if isinstance(build, bytes) else None,
         python=sys.version.split()[0], numpy=np.__version__, background=background)
    probe.register()
    return home


def linked(data):
    ob = bpy.data.objects.new(data.name, data)
    bpy.context.collection.objects.link(ob)
    return ob


def armature():
    rig = linked(bpy.data.armatures.new("TestRig"))
    bpy.context.view_layer.objects.active = rig
    bpy.ops.object.mode_set(mode="EDIT")
    parent = None
    for i, name in enumerate(("root", "helper", "tip")):
        bone = rig.data.edit_bones.new(name)
        bone.head, bone.tail = (0, 0, i), (0, 0, i+1)
        bone.parent = parent
        bone.use_deform = i != 1
        parent = bone
    bpy.ops.object.mode_set(mode="OBJECT")
    return rig


def fixture(rig, count=1):
    mesh = bpy.data.meshes.new("Quads")
    points = [(x+2*i, y, 0) for i in range(count) for x, y in ((1, 0), (1, 1), (0, 1), (0, 0))]
    mesh.from_pydata(points, [], [(i+3, i, i+1, i+2) for i in range(0, len(points), 4)])
    mesh.update()
    ob = linked(mesh)
    ob.location = (2, 4, 6)
    ob.scale = (2, 1, 1)
    ob.modifiers.new("Skin", "ARMATURE").object = rig
    tip, mask, root, helper = [ob.vertex_groups.new(name=n) for n in ("tip", "mask", "root", "helper")]
    mask.add(list(range(len(points))), 0.125, "REPLACE")
    helper.add([1], 0.25, "REPLACE")
    root.add(list(range(0, len(points), 4)), 1.0, "REPLACE")
    tip.add(list(range(1, len(points), 4)), 1.0, "REPLACE")
    root.add(list(range(2, len(points), 4)), 0.75, "REPLACE")
    tip.add(list(range(2, len(points), 4)), 0.25, "REPLACE")
    tip.add([3], 0., "REPLACE")
    return ob


def weights(ob):
    return [{ob.vertex_groups[g.group].name: g.weight for g in v.groups} for v in ob.data.vertices]
