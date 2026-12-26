# SPDX-License-Identifier: GPL-3.0-or-later
"""Synthetic transaction tests loaded by the isolated live probe."""
from unittest.mock import patch

import bpy
from bl_ext.user_default.baton_probe import baton, native


def structure(adapter, fixture, rig, weights, refused):
    mesh = fixture(rig)
    groups = mesh.vertex_groups
    for name in ("tip", "root"):
        groups.remove(groups[name])
    groups.active_index = 0
    groups["mask"].lock_weight = True
    original = weights(mesh)
    names = [(2, "tip"), (0, "root")]
    data = adapter.capture(mesh)
    for code, additions in (("mapping", [(2, "root")]), ("ambiguous", names * 2),
                            ("ambiguous", [(1, "helper")])):
        refused(code, native.append, data, additions, False)
    for paint in (True, False):
        plan = native.append(data, names, paint)
        adapter.preflight(mesh, plan)
        assert list(groups.keys()) == ["mask", "helper"]
        adapter.apply(mesh, plan)
        assert list(groups.keys()) == ["mask", "helper", "tip", "root"]
        assert groups.active_index == 0 and groups["mask"].lock_weight
        if paint:
            assert weights(mesh)[0]["tip"] == 0 and weights(mesh)[1]["root"] == 0.5
        else:
            assert weights(mesh) == original
        adapter.revert(mesh, plan)
        assert weights(mesh) == original and groups.active_index == 0
        assert list(groups.keys()) == ["mask", "helper"]

    plan = native.append(data, names, True)
    with patch.object(baton, "_write", side_effect=[RuntimeError("stop"), None]):
        refused("rolled_back", adapter.apply, mesh, plan)
    assert list(groups.keys()) == ["mask", "helper"] and weights(mesh) == original
    adapter.apply(mesh, plan)
    with patch.object(baton, "_write", side_effect=[None, None]):
        # A silent inverse must never delete groups containing unexpected weights.
        refused("rolled_back", adapter.revert, mesh, plan)
    adapter.preflight(mesh, plan, "revert")
    adapter.revert(mesh, plan)
    empty = native.append(data, names, False)
    adapter.apply(mesh, empty)
    groups.remove(groups["root"])
    groups.new(name="root")
    groups.active_index = 0
    refused("stale", adapter.revert, mesh, empty)
    assert "root" in groups

    mesh = fixture(rig)
    mesh.vertex_groups.clear()
    plan = native.append(adapter.capture(mesh), names, True)
    adapter.apply(mesh, plan)
    adapter.revert(mesh, plan)
    assert not mesh.vertex_groups

    def collide(groups, name):
        groups.new(name=name)
        return groups.new(name=name)

    with patch.object(baton, "_append", collide):
        refused("rollback_failed", adapter.apply, mesh, plan)
    assert list(mesh.vertex_groups.keys()) == ["tip", "tip.001"]
