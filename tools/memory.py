# SPDX-License-Identifier: GPL-3.0-or-later
"""Native process counters in an isolated Windows Blender."""
import ctypes as ct
from ctypes import wintypes
import gc
import hashlib
from statistics import median
from time import perf_counter
from types import SimpleNamespace
from unittest.mock import patch

import bmesh
import bpy
import numpy as np
from bl_ext.user_default.baton_probe import baton, native


class ProcessMemory(ct.Structure):
    # PROCESS_MEMORY_COUNTERS_EX from the Windows SDK.
    _fields_ = [
        ("cb", wintypes.DWORD), ("faults", wintypes.DWORD),
        ("peak_ws", ct.c_size_t), ("ws", ct.c_size_t),
        ("peak_paged", ct.c_size_t), ("paged", ct.c_size_t),
        ("peak_nonpaged", ct.c_size_t), ("nonpaged", ct.c_size_t),
        ("pagefile", ct.c_size_t), ("peak_pagefile", ct.c_size_t),
        ("private", ct.c_size_t),
    ]


current_process = ct.WinDLL("kernel32").GetCurrentProcess
current_process.restype = wintypes.HANDLE
get_memory = ct.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
get_memory.argtypes = (wintypes.HANDLE, ct.POINTER(ProcessMemory), wintypes.DWORD)
get_memory.restype = wintypes.BOOL


def counters():
    stats = ProcessMemory()
    stats.cb = ct.sizeof(stats)
    if not get_memory(current_process(), ct.byref(stats), stats.cb):
        raise ct.WinError(ct.get_last_error())
    return stats


def report(stage):
    m = counters()
    emit("memory", stage=stage, private_mib=round(m.private / 2**20, 1),
         peak_commit_mib=round(m.peak_pagefile / 2**20, 1), working_set_mib=round(m.ws / 2**20, 1),
         peak_working_set_mib=round(m.peak_ws / 2**20, 1))
    return m


ATTRS = (
    ("drift", "FLOAT_VECTOR", "POINT", "vector", 3, np.float32),
    ("crease_id", "INT", "EDGE", "value", 1, np.intc),
    ("region", "INT", "FACE", "value", 1, np.intc),
    ("shade", "FLOAT_COLOR", "CORNER", "color", 4, np.float32),
)


def decorate(ob, case):
    mesh = ob.data
    if case == "plain":
        return
    for i in range(2):
        layer = mesh.uv_layers.new(name=f"UV{i}", do_init=False)
        coords = np.arange(len(layer.uv)*2, dtype=np.float32)
        layer.uv.foreach_set("vector", ((coords + i) % 512) / 512)
    for name, kind, domain, field, width, dtype in ATTRS:
        rows = mesh.attributes.new(name=name, type=kind, domain=domain).data
        values = np.arange(len(rows)*width, dtype=dtype) % 256
        if dtype == np.float32:
            values /= 256
        rows.foreach_set(field, values)
    if case.startswith("keys"):
        ob.shape_key_add(name="Basis", from_mix=False)
        xyz = np.empty(len(mesh.vertices)*3, np.float32)
        mesh.vertices.foreach_get("co", xyz)
        for i in range(24):
            key = ob.shape_key_add(name=f"Variation{i}", from_mix=False)
            xyz[2::3] = (i+1) / 32
            key.data.foreach_set("co", xyz)
    mesh.update()


def fingerprint(mesh):
    digest = hashlib.sha256()

    def include(name, rows, field, width, dtype):
        values = np.empty(len(rows)*width, dtype=dtype)
        rows.foreach_get(field, values)
        digest.update(name.encode())
        digest.update(values)

    for layer in mesh.uv_layers:
        include(layer.name, layer.uv, "vector", 2, np.float32)
    if mesh.uv_layers:
        for name, _, _, field, width, dtype in ATTRS:
            include(name, mesh.attributes[name].data, field, width, dtype)
    if mesh.shape_keys:
        for key in mesh.shape_keys.key_blocks:
            include(key.name, key.data, "co", 3, np.float32)
    return digest.digest()


class MeasuredMesh:
    """Observe the actual temporary copy without a second live BMesh."""
    def __init__(self, **kwargs):
        self.bm = bmesh.new(**kwargs)

    def from_mesh(self, *args, **kwargs):
        start = counters()
        tick = perf_counter()
        self.bm.from_mesh(*args, **kwargs)
        elapsed = perf_counter() - tick
        loaded = counters()
        assert len(self.bm.verts.layers.shape) == 0, "temporary BMesh copied shape keys"
        peak = (loaded.peak_pagefile - start.private) / 2**20
        emit("bmesh_load", elapsed_ms=round(elapsed*1000, 1),
             private_delta_mib=round((loaded.private-start.private) / 2**20, 1),
             peak_delta_mib=round(peak, 1) if loaded.peak_pagefile > start.peak_pagefile else None)

    @property
    def verts(self):
        return self.bm.verts

    def free(self):
        self.bm.free()


def forbid_copy(**kwargs):
    raise AssertionError("direct reader requested a BMesh")


def callback_profile(ob, original, verify):
    """Compare complete captures under the same dependency graph observer."""
    def observe(*args):
        pass

    handlers = bpy.app.handlers.depsgraph_update_post
    handlers.append(observe)
    try:
        assert not baton._can_copy_weights(ob)
        with patch.object(native, "_capture_deform", None, create=True):
            previous = baton.Adapter(native)
        current = baton.Adapter(native)
        gc.collect()
        report("ready")
        data = current.capture(ob)
        report("callback capture")
        verify(data, original)
        if not isinstance(data["offsets"], memoryview):
            emit("callback_capture", reader="fallback")
            return
        native.read_guard(data).check(previous.capture(ob))
        del data
        samples = {previous: [], current: []}
        for i in range(7):
            for adapter in ((previous, current) if i % 2 else (current, previous)):
                tick = perf_counter()
                adapter.capture(ob)
                if i:
                    samples[adapter].append((perf_counter() - tick) * 1000)
        emit("callback_capture", reader="native", median_ms={"bmesh": round(median(samples[previous]), 2),
                                                            "native": round(median(samples[current]), 2)})
    finally:
        handlers.remove(observe)


def sparse(rig, large, run):
    """Measure extraction alone, before any second reader can affect the peak."""
    ob, original = large["grid"](rig, 500, 400, 262144)
    decorate(ob, "keys")
    bpy.context.view_layer.update()
    before = fingerprint(ob.data)
    assert baton._can_copy_weights(ob)
    if run == "sparse-callback":
        callback_profile(ob, original, large["verify"])
        assert fingerprint(ob.data) == before
        return

    def read(points, pack=native._deform_columns):
        return baton._memberships(ob.data, False, pack, original=ob if points else None)

    copy_weights = baton._copy_weights

    def checked_copy(bm, source):
        copied = copy_weights(bm, source)
        assert copied and len(bm.verts) == len(original)
        assert not len(bm.edges) and not len(bm.faces)
        assert not len(bm.verts.layers.shape) and not len(bm.verts.layers.float_vector)
        return copied

    # UI startup can set a higher peak than the entire extraction. Also
    # sample while both the input BMesh and output columns are still live.
    def measured_pack(*args):
        nonlocal packed
        native._deform_columns(*args)
        packed = counters()

    points = run == "sparse-points"
    packed = None
    gc.collect()
    ready = report("ready")
    with patch.object(baton, "_copy_weights", wraps=checked_copy) as copy:
        rows = read(points, measured_pack)
        assert copy.call_count == int(points)
    end = report("extracted")
    delta = (end.peak_pagefile - ready.private) / 2**20
    emit("sparse_pack", case=run, private_delta_mib=round((packed.private-ready.private) / 2**20, 2),
         peak_delta_mib=round(delta, 2) if end.peak_pagefile > ready.peak_pagefile else None)
    large["verify"](dict(zip(("offsets", "members", "weights"), rows, strict=True)), original)
    reference = baton._memberships(ob.data, True, native._deform_columns)
    for column, expected in zip(rows, reference, strict=True):
        assert column.tobytes() == expected.tobytes()
    del rows, reference, column, expected
    if points:
        samples = [[], []]
        for i in range(7):
            for use_points in ((False, True) if i % 2 else (True, False)):
                tick = perf_counter()
                read(use_points)
                if i:
                    samples[use_points].append((perf_counter() - tick) * 1000)
        emit("sparse_read", median_ms={"full": round(median(samples[0]), 2),
                                       "vertices": round(median(samples[1]), 2)})
    assert fingerprint(ob.data) == before


def measure(rig, large, run):
    case, reader = run.split("-")
    direct = reader == "direct"
    adapter = baton.Adapter(native, low_memory=direct)
    emit("memory_started", case=run)
    height = 200 if case == "keys100" else 400
    ob, original = large["grid"](rig, 500, height, 262144)
    decorate(ob, case)
    bpy.context.view_layer.update()
    ob.data.calc_loop_triangles()
    before = fingerprint(ob.data)
    gc.collect()
    ready = report("ready")
    with patch.object(baton, "bmesh", SimpleNamespace(new=forbid_copy if direct else MeasuredMesh)):
        start = perf_counter()
        snapshot = adapter.capture(ob)
        capture = perf_counter() - start
        report("captured")
        plan, conversion, transfer = native.prepare(snapshot)
        del snapshot
        report("prepared")
        start = perf_counter()
        with patch.object(baton, "bmesh", SimpleNamespace(new=forbid_copy)):
            adapter.apply(ob, plan)
        apply = perf_counter() - start
    end = report("applied")
    delta = (end.peak_pagefile - ready.private) / 2**20
    times = dict(capture=capture, conversion=conversion, transfer=transfer, apply=apply)
    emit("memory_summary", case=run, elapsed_ms={k: round(t*1000, 1) for k, t in times.items()},
         peak_delta_mib=round(delta, 1) if end.peak_pagefile > ready.peak_pagefile else None)
    del plan
    assert fingerprint(ob.data) == before
    swapped = original[:, [2, 1, 0, 3]]
    large["verify"](adapter.capture(ob), swapped)
    if case == "keys":
        with patch.object(baton, "bmesh", SimpleNamespace(new=forbid_copy) if direct else bmesh):
            large["partial_write"](ob, swapped, adapter)
        assert fingerprint(ob.data) == before
    emit("memory_passed", case=run)
