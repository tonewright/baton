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
    with patch.object(baton, "_write", side_effect=RuntimeError("stop")) as writer:
        refused("rolled_back", adapter.apply, mesh, plan)
        writer.assert_called_once()
    assert list(groups.keys()) == ["mask", "helper"] and weights(mesh) == original
    adapter.apply(mesh, plan)
    with patch.object(baton, "_write", return_value=None):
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

    # A rename after successful creation must never authorize removal.
    groups["tip"].name = "renamed"
    refused("stale", adapter.revert, mesh, empty)
    assert "renamed" in groups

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


def foreign(home):
    # A second loaded library has an independent frozen edit type.
    import importlib.util
    import shutil
    path = home / "second.pyd"
    shutil.copyfile(native.__file__, path)
    spec = importlib.util.spec_from_file_location("second.tonewright_probe_v1", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    assert module.EXCHANGE == native.EXCHANGE and module.CheckedEdit is not native.CheckedEdit
    return module


def failure(code, fn, *args, **kwargs):
    try:
        fn(*args, **kwargs)
    except baton.BatchError as exc:
        assert exc.args[0] == exc.result.code == code, exc.result
        return exc.result
    raise AssertionError(f"expected {code}")


def diagnostics(adapter, fixture, rig, weights):
    class BrokenError(RuntimeError):
        def __str__(self):
            raise AssertionError("exception formatting during recovery")

    assert baton.diagnostic(MemoryError()).code == "memory"
    assert baton.diagnostic(ValueError("stale", object())).code == "transaction"
    assert baton.diagnostic(ValueError("bad code", "detail")).code == "transaction"
    assert baton.diagnostic(ValueError("ok", "unexpected")).code == "transaction"
    assert baton.diagnostic(RuntimeError("line one\nline two")).detail == "line one line two"

    write = baton._write
    for fail_inverse in (False, True):
        meshes = [fixture(rig, 3) for _ in range(2)]
        plans = [(m, native.prepare(adapter.capture(m))[0]) for m in meshes]
        original = [weights(m) for m in meshes]
        cause = BrokenError("forward failed")
        restored = []

        def interrupt(ob, runs, journal):
            if journal is None:
                restored.append(ob)
                if fail_inverse and ob == meshes[1]:
                    raise BrokenError("inverse failed")
            elif ob == meshes[1]:
                write(ob, runs[:1], journal)
                raise cause
            write(ob, runs, journal)

        with patch.object(baton, "_write", interrupt):
            try:
                adapter.apply_many(plans)
            except baton.BatchError as exc:
                result = exc.result
                assert exc.__cause__ is cause
                assert exc.args == exc.diagnostic == baton.diagnostic(exc)
                assert result.cause == ("transaction", "forward failed")
                assert result.index == 1 and result.guard_index is None
                assert str(exc).startswith(f"[{result.code}] ") and "inverse failed" not in str(exc)
            else:
                raise AssertionError("expected write failure")
        assert restored == meshes[::-1] and weights(meshes[0]) == original[0]
        if fail_inverse:
            assert result.code == "rollback_failed" and result.statuses == ("restored", "unknown")
            issue, = result.recovery
            assert issue == (1, "transaction", "inverse failed")
            assert issue.target_index == 1 and issue.code == result.cause.code
        else:
            assert result.code == "rolled_back" and result.statuses == ("restored", "restored")
            assert not result.recovery and weights(meshes[1]) == original[1]


def reader_failures(adapter, fixture, rig, weights):
    """Lose a live read at each verification boundary of a single write."""
    assert adapter._reader is baton._Reader.LIVE
    check = baton._Reader.check
    # Checks are preflight, readback, journal and recovery readback.
    # No read error can be hidden by retrying through another reader.
    for failures, code, status, writes in (
        ({1}, "capture", "untouched", 0),
        ({2}, "rolled_back", "restored", 2),
        ({2, 3}, "rollback_failed", "unknown", 1),
        ({2, 4}, "rollback_failed", "unknown", 2),
    ):
        mesh = fixture(rig)
        plan = native.prepare(adapter.capture(mesh))[0]
        original = weights(mesh)
        reads = 0

        def inject(reader, data, edit, args):
            nonlocal reads
            reads += 1
            if reads in failures:
                raise ValueError("capture", "injected live read failure")
            return check(reader, data, edit, args)

        with (patch.object(baton._Reader, "check", inject),
              patch.object(baton, "_columns", side_effect=AssertionError),
              patch.object(baton.bmesh, "new", side_effect=AssertionError),
              patch.object(baton, "_write", wraps=baton._write) as writer):
            result = failure(code, adapter.apply, mesh, plan)
        assert result.cause[0] == "capture" and result.statuses == (status,), result
        assert writer.call_count == writes
        assert (weights(mesh) == original) == (writes != 1)
        if code == "rollback_failed":
            assert result.recovery == ((0, *result.cause),), result
        else:
            assert not result.recovery

    # The first run removes tip memberships. An unexplained change in a
    # later root run must block *all* inverse writes. A failed or silent
    # inverse cannot report verified restoration either.
    write = baton._write
    for mode in ("drift", "raise", "silent"):
        mesh = fixture(rig, 3)
        plan = native.prepare(adapter.capture(mesh))[0]
        original = weights(mesh)
        inverses = []

        def interrupt(ob, runs, journal):
            if journal is None:
                inverses.append(list(runs))
                if mode == "raise":
                    raise RuntimeError("interrupted inverse")
                return
            write(ob, runs[:1], journal)
            if mode == "drift":
                ob.vertex_groups["root"].add((10,), 0.75 + 2**-24, "REPLACE")
            raise RuntimeError("interrupted forward")

        with patch.object(baton, "_write", interrupt):
            result = failure("rollback_failed", adapter.apply, mesh, plan)
        assert result.statuses == ("unknown",) and weights(mesh) != original
        assert len(inverses) == (0 if mode == "drift" else 1)
        assert result.recovery[0][1] == ("transaction" if mode == "raise" else "stale")


def recovery_storage(adapter, fixture, rig, weights):
    """Keep the original exception alive while inspecting private batch storage."""
    meshes = [fixture(rig, 3) for _ in range(3)]
    plans = [(m, native.prepare(adapter.capture(m))[0]) for m in meshes]
    original = [weights(m) for m in meshes]
    write, init = baton._write, baton._Step.__init__
    steps = []
    calls = []

    def observe(step, *args):
        init(step, *args)
        steps.append(step)

    def released(step):
        return step.written is step.forward is step.inverse is None

    def interrupt(ob, runs, journal):
        calls.append(ob)
        if journal is None:
            assert all(released(step) for step in steps[1:])
            return write(ob, runs, None)
        write(ob, runs[:1], journal)
        raise RuntimeError("interrupted before the second target")

    with (patch.object(baton._Step, "__init__", observe),
          patch.object(baton, "_write", interrupt),
          patch.object(baton, "_inverse_selection", side_effect=MemoryError) as select):
        try:
            adapter.apply_many(plans)
        except baton.BatchError as exc:
            assert exc.result.code == "rolled_back", exc.result
            assert exc.result.statuses == ("restored", "untouched", "untouched")
            assert len(steps) == 3 and all(released(step) for step in steps)
        else:
            raise AssertionError("expected interruption")
        select.assert_called_once()
    assert calls == [meshes[0], meshes[0]]
    assert [weights(m) for m in meshes] == original
    adapter.preflight_many(plans)


def interrupt_at(method, plans, stop, *, guards=(), prefix=None):
    """Interrupt one target and verify the exact reverse order of recovery."""
    write = baton._write
    calls = []

    def interrupt(ob, runs, journal):
        calls.append(ob)
        if len(calls) == stop + 1:
            write(ob, runs[:prefix], journal)
            raise RuntimeError("interrupted")
        write(ob, runs, journal)

    with patch.object(baton, "_write", interrupt):
        r = failure("rolled_back", method, plans, guards=guards)
    started = [item[0] for item in plans[:stop + 1]]
    assert calls == started + started[::-1]
    assert r.index == stop and r.guard_index is None, r
    assert r.statuses == ("restored",) * len(started) + ("untouched",) * (len(plans) - len(started)), r


def staging(adapter, fixture, rig, weights, other):
    """Keep immutable donor data, check live inputs at each review boundary."""
    donor, second, *targets = [fixture(rig) for _ in range(5)]
    data = adapter.capture(donor, selection=True)
    selection = data["selection"]
    guard = adapter.guard(data)
    foreign = other.read_guard(data)
    expected = native.inspect(data)[0]
    data["positions"].fill(99)
    data["weights"][0] = 0.
    del data
    assert native.inspect_guard(guard) == expected
    guards = [(donor, guard, selection), (second, adapter.guard(adapter.capture(second)))]
    plans = [(ob, native.prepare(adapter.capture(ob))[0]) for ob in targets]
    original = [weights(ob) for ob in targets]
    untouched = ("untouched",) * len(targets)

    with (patch.object(adapter, "capture", side_effect=AssertionError),
          patch.object(baton.bmesh, "new", side_effect=AssertionError),
          patch.object(baton, "_write", side_effect=AssertionError)):
        for reader in baton._Reader:
            with patch.object(adapter, "_reader", reader):
                adapter.check_guard(donor, guard, selection=selection)
                adapter.preflight(*plans[0], guards=guards)
                with patch.object(adapter, "_check", wraps=adapter._check) as check:
                    assert adapter.preflight_many(plans, guards=guards) is None
                    assert check.call_count == len(plans) + len(guards)
                    assert [c.args[0] for c in check.call_args_list if c.kwargs.get("guard")] == [donor, second]
                second.vertex_groups["mask"].add([0], 0.75, "REPLACE")
                r = failure("stale", adapter.preflight_many, plans, guards=guards)
                assert r.guard_index == 1 and r.index is None and r.statuses == untouched
                assert "source changed" in r.cause[1]
                second.vertex_groups["mask"].add([0], 0.125, "REPLACE")
        # A matching streamed check never repacks sparse exchange columns.
        with patch.object(baton, "_columns", side_effect=AssertionError):
            adapter.check_guard(donor, guard)
            adapter.preflight_many(plans, guards=guards)
            with patch.object(baton._Reader, "check", side_effect=ValueError("capture", "read failed")):
                r = failure("capture", adapter.check_guard, donor, guard)
                assert r.guard_index == 0 and not r.statuses
        failure("empty", adapter.preflight_many, [])
        failure("direction", adapter.preflight_many, [], "revert", guards=guards)
        failure("empty", adapter.apply_many, [], guards=guards)
        failure("alias", adapter.preflight_many, plans, guards=guards + guards[:1])
        failure("alias", adapter.preflight, *plans[0], guards=[(targets[0], guard)])
        failure("selection", adapter.check_guard, donor, guard, selection=object())
        failure("guard_type", adapter.check_guard, donor, foreign)
        selected = donor.data.vertices[0].select
        donor.data.vertices[0].select = not selected
        r = failure("stale", adapter.check_guard, donor, guard, selection=selection)
        assert r.guard_index == 0 and r.statuses == ()
        donor.data.vertices[0].select = selected
        targets[-1].location.z += 1
        r = failure("stale", adapter.preflight_many, plans, guards=guards)
        assert r.index == len(plans) - 1 and r.statuses == untouched
        targets[-1].location.z -= 1
        # A graph flush can change the donor or attempt a nested transaction.
        nested = []

        def on_update(*_):
            if not nested:
                try:
                    adapter.check_guard(donor, guard)
                except ValueError as exc:
                    nested.append(exc.args[0])
                donor.vertex_groups["mask"].add([0], 0.75, "REPLACE")

        handlers = bpy.app.handlers.depsgraph_update_post
        handlers.append(on_update)
        try:
            targets[0].data.update()
            r = failure("stale", adapter.preflight, *plans[0], guards=guards)
            assert nested == ["nested"] and r.guard_index == 0 and r.statuses == ("untouched",)
        finally:
            handlers.remove(on_update)
            donor.vertex_groups["mask"].add([0], 0.125, "REPLACE")
        # A completed preflight must not mask a later source change.
        adapter.preflight_many(plans, guards=guards)
        donor.vertex_groups["tip"].remove([3])  # explicit zero
        r = failure("stale", adapter.apply_many, plans, guards=guards)
        assert r.guard_index == 0 and r.statuses == untouched
        donor.vertex_groups["tip"].add([3], 0., "REPLACE")
    assert [weights(ob) for ob in targets] == original
    adapter.apply_many(plans, guards=guards)
    adapter.preflight_many(plans, "revert", guards=guards)
    adapter.revert_many(plans, guards=guards)
    assert [weights(ob) for ob in targets] == original


def batch(adapter, fixture, rig, weights, other):
    assert native.COORDINATED_EDITS == native.GROUP_PLANS == 1
    source = fixture(rig)
    data = adapter.capture(source)
    guard = adapter.guard(data)
    guards = [(source, guard)]
    data["weights"][0] = 0  # must not mutate evidence
    meshes = [fixture(rig) for _ in range(3)]
    def items():
        return [(m, native.prepare(adapter.capture(m))[0]) for m in meshes]

    plans = items()
    original = weights(meshes[0])
    def mask(mesh, value):
        mesh.vertex_groups["mask"].add((0,), value, "REPLACE")

    with patch.object(baton, "_write") as writer:
        mask(meshes[2], 0.75)
        r = failure("stale", adapter.apply_many, plans, guards=guards)
        assert r.index == 2 and r.guard_index is None and r.statuses == ("untouched",) * 3, r
        mask(meshes[2], 0.125)
        r = failure("alias", adapter.apply_many, [plans[0], plans[0]])
        assert r.index == 1
        failure("alias", adapter.apply_many, plans, guards=[(meshes[1], guard)])
        alias = bpy.data.objects.new("Shared", meshes[2].data)
        bpy.context.collection.objects.link(alias)
        try:
            failure("alias", adapter.apply_many, plans, guards=[(alias, guard)])
        finally:
            bpy.data.objects.remove(alias, do_unlink=True)
        twin = other.prepare(adapter.capture(meshes[2]))[0]
        failure("edit_type", adapter.apply_many, plans[:2]+[(meshes[2], twin)])
        foreign_guard = other.read_guard(adapter.capture(source))
        r = failure("guard_type", adapter.apply_many, plans, guards=[(source, foreign_guard)])
        assert r.index is None and r.guard_index == 0, r
        writer.assert_not_called()

    write = baton._write
    for inverse in (False, True):
        if inverse:
            assert adapter.apply_many(plans, guards=guards).statuses == ("applied",) * 3
        initial = [weights(m) for m in meshes]
        method = adapter.revert_many if inverse else adapter.apply_many
        for stop in range(3):
            interrupt_at(method, plans, stop, guards=guards, prefix=2)
            assert [weights(m) for m in meshes] == initial
    assert adapter.revert_many(plans, guards=guards).statuses == ("restored",) * 3
    assert all(weights(m) == original for m in meshes)

    def moved_source(ob, runs, journal):
        write(ob, runs, journal)
        if ob == meshes[0] and journal is not None:
            source.data.vertices[0].co.z = 0.125

    with patch.object(baton, "_write", moved_source):
        r = failure("rolled_back", adapter.apply_many, plans, guards=guards)
    assert r.cause[0] == "stale" and r.guard_index == 0
    assert r.statuses == ("restored", "untouched", "untouched")
    assert all(weights(m) == original for m in meshes)
    assert source.data.vertices[0].co.z == 0.125
    source.data.vertices[0].co.z = 0

    # A guard can fail before the next write or at the final batch check.
    for trigger, next_index in ((meshes[0], 1), (meshes[-1], None)):
        def late(ob, runs, journal):
            write(ob, runs, journal)
            if ob == trigger and journal is not None:
                mask(source, 0.875)

        with patch.object(baton, "_write", late):
            r = failure("rolled_back", adapter.apply_many, plans, guards=guards)
        assert r.cause[0] == "stale" and r.guard_index == 0 and r.index == next_index, r
        assert weights(source)[0]["mask"] == 0.875
        mask(source, 0.125)

    def final(ob, runs, journal):
        write(ob, runs, journal)
        if ob == meshes[2]:
            mask(meshes[0], 0.75)
    with patch.object(baton, "_write", final):
        r = failure("rollback_failed", adapter.apply_many, plans)
    assert r.index == 0 and r.statuses == ("conflicted", "restored", "restored"), r
    assert weights(meshes[0])[0]["mask"] == 0.75
    mask(meshes[0], 0.125)
    adapter.revert(*plans[0])

    def external(ob, runs, journal):
        write(ob, runs[:1], journal)
        ob.vertex_groups["root"].add((0,), 0.875, "REPLACE")
        raise RuntimeError("unattributed write")
    with patch.object(baton, "_write", external):
        r = failure("rollback_failed", adapter.apply_many, plans)
    assert r.statuses == ("unknown","untouched","untouched")
    assert weights(meshes[0])[0]["root"] == 0.875
    meshes[0] = fixture(rig)
    plans = items()

    calls = []
    def reenter(ob, runs, journal):
        calls.append(ob)
        write(ob, runs, journal)
        if len(calls) == 1:
            try:
                baton.Adapter(other).apply(ob, twin)
            except ValueError as exc:
                assert exc.args[0] == "nested"
            else:
                raise AssertionError("nested transaction")
        # Fail after the third forward write. During the second inverse
        # write (call five), change the target that was restored first.
        if len(calls) == 3:
            raise RuntimeError("recover")
        if len(calls) == 5:
            mask(meshes[2], 0.875)
    with patch.object(baton, "_write", reenter):
        r = failure("rollback_failed", adapter.apply_many, plans)
    assert r.statuses == ("restored","restored","conflicted"), r
    assert weights(meshes[2])[0]["mask"] == 0.875
    mask(meshes[2], 0.125)

    def lost(ob, runs, journal):
        write(ob, runs, journal)
        if ob == meshes[1]:
            bpy.data.objects.remove(ob, do_unlink=True)
    with patch.object(baton, "_write", lost):
        r = failure("rollback_failed", adapter.apply_many, plans)
    assert r.statuses == ("restored", "unknown", "untouched"), r
    assert weights(meshes[0]) == original


def grouped_batch(adapter, fixture, rig, weights):
    meshes = [fixture(rig) for _ in range(3)]
    plans = []
    for m in meshes:
        m.vertex_groups.remove(m.vertex_groups["tip"])
        m.vertex_groups.active_index = 1
        m.vertex_groups["mask"].lock_weight = True
        plans.append((m,native.append(adapter.capture(m), [(2,"tip")], True)))

    def state():
        return [(weights(m), tuple((g.name, g.lock_weight) for g in m.vertex_groups),
                 m.vertex_groups.active_index) for m in meshes]

    original = state()
    write = baton._write
    for undo in (False, True):
        method = adapter.revert_many if undo else adapter.apply_many
        initial = state()
        for stop in range(3):
            interrupt_at(method, plans, stop)
            assert state() == initial
        method(plans)
    assert state() == original

    # Selection changes after the inverse weights are written. Readback fails
    # after group removal, so recovery must rebuild the groups before painting.
    adapter.apply_many(plans)
    applied = state()
    reviewed = [(m, edit, adapter.capture(m, selection=True)["selection"]) for m, edit in plans]

    def change_selection(ob, runs, journal):
        write(ob, runs, journal)
        if ob == meshes[1] and journal is not None:
            v = ob.data.vertices[0]
            v.select = not v.select

    with patch.object(baton, "_write", change_selection):
        r = failure("rolled_back", adapter.revert_many, reviewed)
    assert r.index == 1 and r.cause[0] == "stale", r
    assert r.statuses == ("restored", "restored", "untouched") and state() == applied
    v = meshes[1].data.vertices[0]
    assert v.select != (0 in reviewed[1][2].vertices)
    adapter.revert_many(plans)
    assert state() == original

    # An unrelated write after removal must block re-creation.
    adapter.apply_many(plans)
    verify = baton._Step.verify

    def change_mask(step, after, **options):
        if step.ob == meshes[0] and not after and options.get("initial"):
            assert "tip" not in step.ob.vertex_groups
            step.ob.vertex_groups["mask"].lock_weight = False
        verify(step, after, **options)

    with patch.object(baton._Step, "verify", change_mask):
        r = failure("rollback_failed", adapter.revert_many, plans)
    assert r.statuses == ("unknown", "untouched", "untouched"), r
    assert plans[0][1] not in baton._receipts
    assert "tip" not in meshes[0].vertex_groups and not meshes[0].vertex_groups["mask"].lock_weight
    meshes[0].vertex_groups["mask"].lock_weight = True
    adapter.revert_many(plans[1:])
    assert state() == original

    # Structural plans cannot prove ownership across foreign callbacks.
    # Weight-only transactions still handle reentrant graph changes.
    changed = []
    def rename(scene, dg):
        groups = meshes[1].vertex_groups
        if not changed and "tip" in groups:
            changed.append(True)
            groups["tip"].name = "external"
    handlers = bpy.app.handlers.depsgraph_update_post
    handlers.append(rename)
    try:
        r = failure("ownership", adapter.apply_many, plans)
        assert r.statuses == ("untouched",)*3 and state() == original
        # Trigger the handler specifically during weight readback.
        meshes[:] = [fixture(rig) for _ in range(3)]
        handlers.remove(rename)
        simple = [(m, native.prepare(adapter.capture(m))[0]) for m in meshes]
        calls = []
        def trigger(ob, runs, journal):
            calls.append(ob)
            write(ob, runs, journal)
            if len(calls) == 2:
                handlers.append(rename)
        with patch.object(baton, "_write", trigger):
            r = failure("rollback_failed", adapter.apply_many, simple)
        assert r.statuses == ("restored","unknown","untouched"), r
        assert changed and "external" in meshes[1].vertex_groups
    finally:
        if rename in handlers:
            handlers.remove(rename)


def selection(adapter, fixture, rig, weights, refused):
    mesh, source = fixture(rig), fixture(rig)
    for vertex in mesh.data.vertices:
        vertex.select = vertex.index in (0, 3)
    data = adapter.capture(mesh, selection=True)
    evidence = data["selection"]
    assert evidence.vertices.tolist() == [0,3]
    assert evidence.vertices.dtype.kind == "i" and evidence.vertices.itemsize == 4
    assert not evidence.vertices.flags.writeable
    evidence.check(mesh)
    refused("stale", evidence.check, source)
    edit = native.prepare(data)[0]
    adapter.preflight(mesh, edit, selection=evidence)
    plans = [(mesh, edit, evidence)]
    mesh.data.vertices[2].select = True
    failure("stale", adapter.apply_many, plans)
    mesh.data.vertices[2].select = False
    data = adapter.capture(source, selection=True)
    guards = [(source, adapter.guard(data), data["selection"])]
    source.data.vertices[0].select = not source.data.vertices[0].select
    r = failure("stale", adapter.apply_many, plans, guards=guards)
    assert r.guard_index == 0
    source.data.vertices[0].select = not source.data.vertices[0].select
    initial = weights(mesh)
    write = baton._write
    def changed(ob, runs, journal):
        write(ob, runs, journal)
        mesh.data.vertices[1].select = True
    with patch.object(baton, "_write", changed):
        failure("rolled_back", adapter.apply_many, plans, guards=guards)
    assert weights(mesh) == initial and mesh.data.vertices[1].select
    mesh.data.vertices[1].select = False
    adapter.apply_many(plans, guards=guards)
    adapter.revert_many(plans, guards=guards)
    assert weights(mesh) == initial


def profile(rig, large, counters, case):
    import gc
    from time import perf_counter, thread_time
    adapter = baton.Adapter(native, low_memory=case.endswith("-direct"))
    inputs = [large["grid"](rig, 250, 200, 131072) for _ in range(4)]
    bpy.context.view_layer.update()
    for mesh, _ in inputs:
        mesh.data.calc_loop_triangles()
    gc.collect()
    ready = counters()
    times = {}
    cpu = {}

    def timed(key, method):
        def run(*args, **kwargs):
            start = perf_counter()
            thread_start = thread_time()
            try:
                return method(*args, **kwargs)
            finally:
                times[key] = times.get(key, 0.) + (perf_counter()-start)*1000
                cpu[key] = cpu.get(key, 0.) + (thread_time()-thread_start)*1000
        return run

    def prepare(mesh, source):
        data = timed("capture", adapter.capture)(mesh, selection=True)
        if source:
            plan = timed("guard", adapter.guard)(data)
        else:
            plan = timed("prepare", native.prepare)(data)[0]
        return mesh, plan, data["selection"]

    guards = [prepare(inputs[0][0], True)]
    targets = [prepare(m, False) for m, _ in inputs[1:]]
    planned = counters()
    verify = baton._Step.verify

    def checked(step, after, **kwargs):
        key = "readback" if kwargs.get("initial") else "final" if after else "prewrite"
        return timed(key, verify)(step, after, **kwargs)

    write = baton._write
    reads = 0
    capture = baton.capture

    def counted(*args, **kwargs):
        nonlocal reads
        reads += 1
        return capture(*args, **kwargs)

    with (patch.object(baton._Step, "verify", checked),
          patch.object(baton, "_write", timed("write", write)),
          patch.object(baton, "capture", counted)):
        timed("apply", adapter.apply_many)(targets, guards=guards)
    success = counters()
    timed("revert", adapter.revert_many)(targets, guards=guards)

    with patch.object(baton, "_recover", timed("recovery", baton._recover)):
        interrupt_at(adapter.apply_many, targets, 2, guards=guards, prefix=2)
    end = counters()
    for m, original in inputs:
        large["verify"](adapter.capture(m), original)
    memory = dict(ready_private=ready.private, planned_private=planned.private, prior_peak=ready.peak_pagefile,
                  apply_peak=success.peak_pagefile, final_peak=end.peak_pagefile, peak_working_set=end.peak_ws)
    emit("batch", case=case, apply_captures=reads, elapsed_ms={k: round(v, 1) for k, v in times.items()},
         main_thread_ms={k: round(cpu[k], 1) for k in ("apply", "revert", "recovery")},
         memory_mib={k: round(v / 2**20, 1) for k, v in memory.items()})

    if case == "batch-bmesh":
        # Keep the extra timing runs outside the process peak measurements.
        compare_structure(*guards[0][:2])
        compare_staging(adapter, targets, guards)
        compare_writers(adapter, targets, guards)
        for mesh, original in inputs:
            large["verify"](adapter.capture(mesh), original)


def compare_structure(source, guard):
    """Include every live geometry and rig field but exclude weight reads."""
    from statistics import median
    from time import perf_counter

    if not hasattr(guard, "_matches_live_structure"):
        return
    checks = {"columns": guard._matches_structure, "live": guard._matches_live_structure}
    samples = {key: [] for key in checks}
    for i in range(7):
        for key in reversed(checks) if i % 2 else checks:
            start = perf_counter()
            state = baton.capture(source, _refresh=False, _geometry_only=True)
            assert checks[key](state)
            del state
            if i:
                samples[key].append((perf_counter() - start) * 1000)
    emit("geometry_rig", median_ms={k: round(median(v), 2) for k, v in samples.items()})


def compare_staging(adapter, targets, guards):
    """Compare separate review actions with one synchronous batch review."""
    from statistics import median
    from time import perf_counter

    def recapture():
        for ob, plan, selection in targets:
            for source, guard, evidence in guards:
                guard.check(adapter.capture(source))
                evidence.check(source)
            adapter.preflight(ob, plan, selection=selection)

    def streamed():
        for ob, plan, selection in targets:
            adapter.preflight(ob, plan, selection=selection, guards=guards)

    def grouped():
        adapter.preflight_many(targets, guards=guards)

    methods = (recapture, streamed, grouped)
    samples = {method: [] for method in methods}
    for method in methods:
        method()
    # Give each method the same number of turns in each position.
    for i in range(len(methods)):
        order = methods[i:] + methods[:i]
        for method in (*order, *reversed(order)):
            start = perf_counter()
            method()
            samples[method].append((perf_counter() - start) * 1000)
    emit("staging", median_ms={m.__name__: round(median(v), 1) for m, v in samples.items()})


def compare_writers(adapter, targets, guards):
    """Time the same reviewed targets and guards, alternating writer order."""
    from statistics import median
    from time import perf_counter, thread_time

    block = baton._write_block
    runs = {"scalar": [], "batched": []}
    for i in range(5):
        for name in reversed(runs) if i % 2 else runs:
            writer = block if name == "batched" else lambda *_: False
            with patch.object(baton, "_write_block", writer):
                start, cpu = perf_counter(), thread_time()
                adapter.apply_many(targets, guards=guards)
                applied, apply_cpu = perf_counter(), thread_time()
                adapter.revert_many(targets, guards=guards)
                end, end_cpu = perf_counter(), thread_time()
            runs[name].append((applied - start, end - applied, apply_cpu - cpu, end_cpu - apply_cpu))
    for name, samples in runs.items():
        stages = ("apply", "revert", "apply_cpu", "revert_cpu")
        emit("writer", case=name, median_ms={k: round(1000 * median(v), 1)
                                             for k, v in zip(stages, zip(*samples), strict=True)})


def provision(adapter, fixture, rig, weights):
    """Use a separate append-only action when handlers prevent ownership."""
    def missing():
        m = fixture(rig)
        m.vertex_groups.remove(m.vertex_groups["tip"])
        m.vertex_groups.active_index = 0
        m.vertex_groups["mask"].lock_weight = True
        return m

    def plan(m, paint=False):
        data = adapter.capture(m, selection=True)
        return m, native.append(data, [(2, "tip")], paint), data["selection"]

    meshes = [missing() for _ in range(3)]
    before = [weights(m) for m in meshes]
    items = [plan(m) for m in meshes]
    source = fixture(rig)
    guards = [(source, adapter.guard(adapter.capture(source)))]
    events = []
    handlers = bpy.app.handlers

    def observe(scene, depsgraph):
        events.append(True)

    # A foreign handler may expose arbitrary truthy attributes.
    observe._baton_receipt_observer = "unrelated"
    handlers.depsgraph_update_post.append(observe)
    try:
        failure("ownership", adapter.apply_many, items)
    finally:
        handlers.depsgraph_update_post.remove(observe)
    del observe._baton_receipt_observer
    handlers.depsgraph_update_pre.append(observe)
    handlers.depsgraph_update_post.append(observe)
    try:
        failure("ownership", adapter.apply_many, items)
        failure("group_plan", adapter.create_groups,
                [(source, native.prepare(adapter.capture(source))[0])])
        # Failure between two appends must keep the known prefix in place.
        partial = missing()
        partial.vertex_groups.remove(partial.vertex_groups["root"])
        original = weights(partial)
        approved = native.append(adapter.capture(partial), [(2, "tip"), (0, "root")], False)
        append = baton._append

        def stop(groups, name):
            if name == "root":
                raise RuntimeError("interrupted during the second addition")
            return append(groups, name)

        with patch.object(baton, "_append", stop):
            r = failure("creation_failed", adapter.create_groups, [(partial, approved)])
        assert r.statuses == ("unknown",) and r.index == 0
        assert list(partial.vertex_groups.keys()) == ["mask", "helper", "tip"]
        assert weights(partial) == original

        failure("group_plan", adapter.create_groups, items[:2] + [plan(meshes[2], True)])
        failure("alias", adapter.create_groups, [items[0], items[0]])
        meshes[2].vertex_groups["mask"].lock_weight = False
        failure("stale", adapter.create_groups, items)
        assert all("tip" not in m.vertex_groups for m in meshes)
        meshes[2].vertex_groups["mask"].lock_weight = True
        source.vertex_groups["mask"].lock_weight = True
        r = failure("stale", adapter.create_groups, items, guards=guards)
        assert r.guard_index == 0 and r.statuses == ("untouched",)*3
        source.vertex_groups["mask"].lock_weight = False
        adapter.preflight(items[0][0], items[0][1], "create_groups")
        assert all("tip" not in m.vertex_groups for m in meshes)
        with patch.object(baton, "_write") as writer:
            result = adapter.create_groups(items, guards=guards)
            writer.assert_not_called()
        assert result.statuses == ("created",)*3 and events
        assert [weights(m) for m in meshes] == before
        failure("stale", adapter.create_groups, items)
        # Re-review the actual new palette and apply a separate weight edit.
        fresh = [(m, native.prepare(adapter.capture(m))[0]) for m in meshes]
        with patch.object(baton, "capture", wraps=baton.capture) as captures:
            adapter.apply_many(fresh, guards=guards)
        checked = [call.args[0] for call in captures.call_args_list]
        # With handlers, the final refresh rechecks even the last readback.
        assert checked[-4:] == [source, *meshes]
        adapter.revert_many(fresh, guards=guards)
        assert [weights(m) for m in meshes] == before
        for m in meshes:
            assert m.vertex_groups.active_index == 0
            assert m.vertex_groups["mask"].lock_weight
            assert m.vertex_groups["tip"].index == 3
    finally:
        handlers.depsgraph_update_pre.remove(observe)
        handlers.depsgraph_update_post.remove(observe)
    failure("stale", adapter.revert_many, items)

    for replace in (False, True):
        targets = [missing() for _ in range(3)]
        plans = [plan(m) for m in targets]
        groups = targets[1].vertex_groups
        triggered = []

        def interfere(scene, depsgraph):
            if "tip" not in groups or triggered:
                return
            triggered.append(True)
            if replace:
                groups.remove(groups["tip"])
                groups.new(name="tip")
                groups.active_index = 0
            else:
                groups["tip"].name = "external"

        handlers.depsgraph_update_post.append(interfere)
        try:
            if replace:
                # The requested state may be identical. No deletion right
                # is issued even when a replacement is indistinguishable.
                try:
                    adapter.create_groups(plans)
                except baton.BatchError as exc:
                    assert exc.result.code == "creation_failed"
                assert "tip" in groups
            else:
                r = failure("creation_failed", adapter.create_groups, plans)
                assert r.index == 1 and r.statuses == ("created","unknown","untouched"), r
                assert "external" in groups
            assert triggered and "tip" in targets[0].vertex_groups
        finally:
            handlers.depsgraph_update_post.remove(interfere)
        failure("stale", adapter.revert, targets[0], plans[0][1])
        if replace:
            failure("stale", adapter.revert, targets[1], plans[1][1])
            assert "tip" in groups
