# SPDX-License-Identifier: GPL-3.0-or-later
"""Profile the installed probe in the same isolated process as the live checks."""
from statistics import median
from time import perf_counter, thread_time
from types import SimpleNamespace
import tracemalloc
from unittest.mock import patch

import bpy
import numpy as np
from bl_ext.user_default import baton_probe as probe
from bl_ext.user_default.baton_probe import baton, native


def grid(rig, width, height, levels, *, triangles=False):
    n = width * height
    data = bpy.data.meshes.new("Grid")
    points = [(i % width, i // width, 0) for i in range(n)]
    faces = [(i, i+1, i+width+1, i+width) for i in range(n-width) if (i+1) % width]
    if triangles:
        faces = [t for a, b, c, d in faces for t in ((a, b, c), (c, d, a))]
    data.from_pydata(points, [], faces)
    data.update()
    mesh = bpy.data.objects.new("Grid", data)
    bpy.context.collection.objects.link(mesh)
    mesh.modifiers.new("Skin", "ARMATURE").object = rig
    tip, mask, root, helper = [mesh.vertex_groups.new(name=name)
                               for name in ("tip", "mask", "root", "helper")]
    mask.add(list(range(n)), 0.125, "REPLACE")
    helper.add(list(range(0, n, 2)), 0.25, "REPLACE")
    expected = np.full((n, 4), -1, np.float32)
    expected[:, 1] = 0.125
    expected[::2, 3] = 0.25
    # The odd stride permutes each power-of-two range from offset 19.
    # Binary fractions allow exact checks. The two groups skip vertices
    # at different intervals so the missing memberships rarely coincide.
    for i in range(n):
        weight = ((i * 40503 + 19) % levels) / (levels * 2)
        if i % 13:
            tip.add((i,), weight, "REPLACE")
            expected[i, 0] = weight
        if i % 17:
            root.add((i,), 1 - weight, "REPLACE")
            expected[i, 2] = 1 - weight
    return mesh, expected


def verify(data, expected):
    rows, groups = np.nonzero(expected >= 0)
    np.testing.assert_array_equal(data["members"], groups)
    np.testing.assert_array_equal(data["weights"], expected[rows, groups])
    np.testing.assert_array_equal(data["offsets"], np.searchsorted(rows, np.arange(len(expected)+1)))


def sample(mesh, adapter):
    times = {}

    def timed(key, method):
        def run(*args, **kwargs):
            start = perf_counter()
            result = method(*args, **kwargs)
            times[key] = times.get(key, 0.) + perf_counter() - start
            return result
        return run

    with patch.object(baton, "_memberships", timed("sparse", baton._memberships)):
        start = thread_time()
        data = timed("capture", adapter.capture)(mesh)
        times["capture_cpu"] = thread_time() - start
    plan, times["convert"], times["transfer"] = native.prepare(data)
    with (patch.object(adapter, "_check", timed("verification", adapter._check)),
          patch.object(baton, "_write", timed("write", baton._write))):
        start = thread_time()
        timed("apply", adapter.apply)(mesh, plan)
        times["apply_cpu"] = thread_time() - start
    times["other_apply"] = times["apply"] - times["verification"] - times["write"]
    return data, times


def batch_storage(plan):
    # Exclude tracing overhead from all stage measurements. Keep both
    # directions live, as the adapter does before it attempts a write.
    batches = getattr(plan, "packed", plan.batches)
    tracemalloc.start()
    try:
        forward, inverse = batches(False), batches(True)
        _, peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    print("Forward / inverse runs", len(forward), len(inverse), "traced peak bytes", peak)

    # Count Blender calls and trace temporary writer storage separately from
    # the packed payloads. No scene changes or RNA allocations in this sample.
    class Counter:
        calls = 0

        def add(self, *args):
            self.calls += 1

        remove = add

    counter = Counter()
    target = SimpleNamespace(vertex_groups=dict.fromkeys((g for g, _, _ in forward), counter))
    tracemalloc.start()
    try:
        baton._write(target, forward, baton._Journal(plan))
        _, temporary = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    scalar_calls = sum(len(memoryview(raw).cast("i")) if isinstance(w, bytes) else 1
                       for _, w, raw in forward)
    print("Writer calls scalar / default", scalar_calls, counter.calls, "traced peak bytes", temporary)


def partial_write(mesh, original, adapter=probe.adapter):
    plan = native.prepare(adapter.capture(mesh))[0]
    last = len(original) - 1
    mask = mesh.vertex_groups["mask"]
    mask.add((last,), 0.5, "REPLACE")
    with (patch.object(baton, "_write") as writer,
          patch.object(baton.bmesh, "new", side_effect=AssertionError)):
        try:
            adapter.apply(mesh, plan)
        except ValueError as exc:
            assert exc.args[0] == "stale", exc
        else:
            raise AssertionError("accepted stale last vertex")
        writer.assert_not_called()
    mask.add((last,), 0.125, "REPLACE")

    write = baton._write
    calls = []
    written = {}

    def interrupt(target, runs, journal):
        calls.append(1)
        if len(calls) == 2:
            runs = list(runs)
            restored = {}
            for group, _, raw in runs:
                restored.setdefault(group, []).extend(memoryview(raw).cast("i"))
            assert {g: sorted(ids) for g, ids in restored.items()} == written
            return write(target, runs, journal)
        for group, values, ids in runs:
            if isinstance(values, bytes):
                vertices = memoryview(ids).cast("i")
                cut = (len(vertices) // 2) * vertices.itemsize
                assert 0 < cut < len(ids) == len(values)
                write(target, [(group, values[:cut], ids[:cut])], journal)
                written[group] = sorted(vertices[:len(vertices)//2])
                first = vertices[0]
                assert target.vertex_groups[group].weight(first) != original[first, group]
                raise RuntimeError("interrupted inside packed replacements")
        raise AssertionError("expected at least one packed column")

    with (patch.object(baton, "_write", interrupt),
          patch.object(baton.bmesh, "new", side_effect=AssertionError)):
        try:
            adapter.apply(mesh, plan)
        except ValueError as exc:
            assert exc.args[0] == "rolled_back" and "interrupted inside" in exc.args[1], exc
        else:
            raise AssertionError("expected interruption")
    assert len(calls) == 2
    # Check against RNA itself so the recovery oracle is independent of capture.
    actual = np.full_like(original, -1)
    for v in mesh.data.vertices:
        for g in v.groups:
            actual[v.index, g.group] = g.weight
    np.testing.assert_array_equal(actual, original)


def remove_grid(mesh):
    data = mesh.data
    bpy.data.objects.remove(mesh, do_unlink=True)
    bpy.data.meshes.remove(data)


def interrupted_blocks(rig, adapter, refused):
    # All three passes have several distinct runs in both directions.
    mesh, original = grid(rig, 100, 150, 1 << 23)
    # Cover very small normals and neighboring f32s around a stage boundary.
    for i, value in enumerate((0., 2**-120, 0.5 - 2**-25, 0.5, 0.5 + 2**-24, 1.)):
        mesh.vertex_groups["tip"].add((i,), value, "REPLACE")
        original[i, 0] = value
    mesh.vertex_groups["mask"].lock_weight = True
    swapped = original[:, [2, 1, 0, 3]]
    edit = native.prepare(adapter.capture(mesh))[0]
    block = baton._write_block

    def interrupt(method, stage, code, *, first=False, conflict=False, silent=False):
        calls = blocks = 0

        def inject(add, group, ids, values, journal):
            nonlocal blocks
            blocks += 1
            if blocks != (1 if first else 2):
                return block(add, group, ids, values, journal)
            if first:
                assert not journal.has_writes()

            def write(vertices, value, mode):
                nonlocal calls
                # The smallest nonzero middle increment is 2**-18. Every tail is smaller.
                level = 0 if mode == "REPLACE" else (1 if value >= 2**-18 else 2)
                if level == stage:
                    calls += 1
                    if calls == 3:
                        if silent:
                            return
                        if conflict:
                            add((vertices[0],), 0.625, "REPLACE")
                            changed.append((group, vertices[0]))
                        raise RuntimeError("interrupted weight block")
                add(vertices, value, mode)
            return block(write, group, ids, values, journal)

        changed = []
        with (patch.object(baton, "_write_block", inject),
              patch.object(baton.bmesh, "new", side_effect=AssertionError),
              patch.object(baton, "_columns", side_effect=AssertionError)):
            refused(code, method, mesh, edit)
        assert calls >= 3
        if conflict:
            group, vertex = changed[0]
            assert mesh.vertex_groups[group].weight(vertex) == 0.625
        assert mesh.vertex_groups["mask"].lock_weight

    for method, expected in ((adapter.apply, original), (adapter.revert, swapped)):
        for phase in range(3):
            interrupt(method, phase, "rolled_back")
            verify(adapter.capture(mesh), expected)
        method(mesh, edit)
    verify(adapter.capture(mesh), original)
    interrupt(adapter.apply, 1, "rollback_failed", conflict=True)
    # Use a fresh target without removals or repeated values before the
    # first packed block. Only the partial journal can authorize recovery.
    remove_grid(mesh)
    mesh, original = grid(rig, 100, 50, 1 << 23)
    for i in range(0, len(original), 17):
        value = (i + 1) / 2**18
        mesh.vertex_groups["root"].add((i,), value, "REPLACE")
        original[i, 2] = value
    mesh.vertex_groups["mask"].lock_weight = True
    edit = native.prepare(adapter.capture(mesh))[0]
    interrupt(adapter.apply, 0, "rolled_back", first=True)
    verify(adapter.capture(mesh), original)
    interrupt(adapter.apply, 2, "rollback_failed", first=True, silent=True)
    remove_grid(mesh)


def transaction_profile(mesh, edit, original):
    """Compare full columns, streamed RNA and the installed reader."""
    adapter = baton.Adapter(native)
    assert adapter._reader is baton._Reader.LIVE
    readers = [baton._Reader.COLUMNS, baton._Reader.RNA]
    if edit._check_live(mesh.data, len(mesh.vertex_groups), False, None) == "native":
        readers.append(baton._Reader.LIVE)

    def measure(name, run, *, after=False, journal=None):
        samples = {reader: [] for reader in readers}
        for i in range(7):
            for reader in (readers if i % 2 else reversed(readers)):
                adapter._reader = reader
                start = perf_counter()
                run()
                if i:
                    samples[reader].append((perf_counter() - start) * 1000)
        adapter._reader = readers[-1]
        print("Transaction", name, " / ".join(r.value for r in readers), "median ms",
              *(round(median(s), 2) for s in samples.values()), flush=True)
        if baton._Reader.LIVE in readers:
            # Isolate the weight comparison in the very same revision, including
            # construction of the expected-row cursor for interrupted writes.
            times = []
            for i in range(7):
                start = perf_counter()
                progress = journal.progress() if journal is not None else None
                reader = edit._check_live(mesh.data, len(mesh.vertex_groups), after, progress)
                assert reader == "native"
                if i:
                    times.append((perf_counter() - start) * 1000)
            print("Native weights", name, "median ms", round(median(times), 2), flush=True)

    measure("preflight", lambda: adapter.preflight(mesh, edit))
    for reader in readers:
        adapter._reader = reader
        tracemalloc.start()
        try:
            adapter.preflight(mesh, edit)
            peak = tracemalloc.get_traced_memory()[1]
        finally:
            tracemalloc.stop()
        print("Transaction preflight", reader.value, "traced peak bytes", peak, flush=True)
    adapter.apply(mesh, edit)
    measure("edited", lambda: adapter.preflight(mesh, edit, "revert"), after=True)
    adapter.revert(mesh, edit)
    write, restore = baton._write, baton._Step.restore

    def interrupt(target, runs, journal):
        if journal is None:
            return write(target, runs, journal)
        write(target, runs[:len(runs)//2], journal)
        raise RuntimeError("interrupt for recovery profile")

    def recovery(step, completed):
        assert not completed and step.written.has_writes()
        measure("journal", lambda: step.check(after=step.undo, journal=step.written),
                after=step.undo, journal=step.written)
        planned = sum(len(raw) for _, _, raw in step.inverse) // np.dtype(np.intc).itemsize
        written = sum(len(raw) for _, raw in step.written.progress()[0]) // np.dtype(np.intc).itemsize
        start = perf_counter()
        restore(step, completed)
        print("Interrupted restore including journal and inverse, ms", round((perf_counter()-start)*1000, 2),
              "written / planned destinations", written, planned, flush=True)

    with (patch.object(baton, "_write", interrupt), patch.object(baton._Step, "restore", recovery)):
        try:
            adapter.apply(mesh, edit)
        except baton.BatchError as exc:
            assert exc.result.code == "rolled_back" and "interrupt for recovery" in exc.result.cause[1], exc
        else:
            raise AssertionError("expected interrupted application")
    verify(adapter.capture(mesh), original)


def authoring(rig):
    """Time capture and matching checks independently on already split faces."""
    mesh, original = grid(rig, 400, 250, 131072, triangles=True)
    adapter = probe.adapter
    data = adapter.capture(mesh)
    verify(data, original)
    mesh.data.calc_loop_triangles()
    np.testing.assert_array_equal(data["triangles"], baton._read(mesh.data.loop_triangles, "loops", 3))
    payload = sum(memoryview(v).nbytes for v in data.values() if hasattr(v, "itemsize"))
    guard = adapter.guard(data)
    edit = native.prepare(data)[0]
    adapter.apply(mesh, edit)
    result = adapter.capture(mesh)
    verify(result, original[:, [2, 1, 0, 3]])
    adapter.revert(mesh, edit)
    guard.check(adapter.capture(mesh))
    stages = {"capture": lambda: adapter.capture(mesh), "guard": lambda: guard.check(data),
              "before": lambda: edit.check(data, False), "after": lambda: edit.check(result, True)}
    timings = {}
    for name, run in stages.items():
        run()
        samples = []
        for _ in range(7):
            start = perf_counter()
            run()
            samples.append(perf_counter() - start)
        timings[name] = round(median(samples) * 1000, 3)
    print("Triangle mesh", len(original), "vertices, numeric bytes", payload,
          "median ms", timings, flush=True)
    transaction_profile(mesh, edit, original)
    remove_grid(mesh)


def profile(rig):
    authoring(rig)
    # Compare one change at a time. Each configuration sees both directions.
    with patch.object(native, "_deform_columns", None):
        fallback = baton.Adapter(native)
    cases = (("python", fallback), ("native", probe.adapter), ("scalar", probe.adapter))
    block = baton._write_block
    for width, height, levels in ((250, 200, 256), (400, 250, 131072)):
        mesh, original = grid(rig, width, height, levels)
        swapped = original[:, [2, 1, 0, 3]]
        samples = {name: [] for name, _ in cases}
        for i in range(4):
            for j, (name, adapter) in enumerate(cases):
                writer = (lambda *_: False) if name == "scalar" else block
                with patch.object(baton, "_write_block", writer):
                    data, times = sample(mesh, adapter)
                verify(data, swapped if (i+j) % 2 else original)
                if i:
                    samples[name].append(times)
        restored = probe.adapter.capture(mesh)
        verify(restored, original)
        distinct = sum(np.unique(col[col >= 0]).size for col in original[:, [0, 2]].T)
        for name, runs in samples.items():
            print("Profile", name, len(original), "vertices", len(data["weights"]), "memberships",
                  distinct, "distinct group/value pairs, median ms",
                  {k: round(median(s[k] for s in runs)*1000, 3) for k in runs[0]}, flush=True)
        batch_storage(native.prepare(restored)[0])
        if levels > len(original):
            partial_write(mesh, original)
        remove_grid(mesh)
