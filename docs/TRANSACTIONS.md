# Coordinated mesh edits

## Compatibility

Use the same revision of the crate and [adapter](../python/baton.py). Keep
`baton::python::register(m)?` in the consumer's existing module. No additional
module or service is required. The exchange remains **1**. The Rust snapshot
and the default capture dictionary are unchanged. Existing `Edit::new`,
`CheckedEdit(edit)`, `adapter.apply` and both batch encodings still work.

| Capability at version 1 | Where to check |
| --- | --- |
| Exact preflight and inverse | `baton.CHECKED_INVERSE` |
| Separate Create Groups action | `baton.CREATE_GROUPS` |
| Explicit group additions | `baton.GROUP_PLANS` and `native.GROUP_PLANS` |
| Owned read guards and coordinated edits | `baton.COORDINATED_EDITS` and `native.COORDINATED_EDITS` |
| Optional original vertex selection | `baton.VERTEX_SELECTION` |

Upgrade both sides together. The new adapter rejects the old wheel with
`version` even though its exchange is compatible. Restart Blender when
replacing native code. In your add-on's `unregister()` call
`baton.clear_receipts()` to detach the lazy structural observer. Discard
plans on file load, undo, redo or reload. Each extension uses its own
`CheckedEdit` and `ReadGuard` types. Keep checking your product API separately.

## Caller example

This example uses the [probe's](../example/src/lib.rs) synthetic swap. Supply
one original source and three distinct original targets in Object Mode.
A real operation uses the same reviewed source data for computation and
for the guard. Use the same items and evidence for the later Revert.

```python
from . import baton
from tonewright_probe_v1_bindings import tonewright_probe_v1 as native

adapter = baton.Adapter(native, low_memory=True)
reviewed = adapter.capture(source, selection=True)
guards = [(source, adapter.guard(reviewed), reviewed["selection"])]
items = []
for mesh in targets:
    data = adapter.capture(mesh, selection=True)
    edit, _, _ = native.prepare(data)
    items.append((mesh, edit, data["selection"]))

try:
    result = adapter.apply_many(items, guards=guards)
except baton.BatchError as exc:
    report = exc.result
    print(report.index, report.guard_index, report.cause, report.statuses, report.recovery)
    raise

# At the user's later Revert action, while the review is still valid
restored = adapter.revert_many(items, guards=guards)
```

- A target is `(object, edit)`. A read dependency is `(object, guard)`.
  Both accept optional selection evidence as a third field. The guard owns
  a validated copy of the original snapshot. Create it from the exact inputs
  used for review before changing any producer buffers. Pass all reviewed
  dependencies on every call. Omitting a guard omits its checks.
- With `selection=True`, `data["selection"].vertices` is a read-only sorted
  native i32 column of selected original vertex IDs. The evidence also
  compares scene, object, mesh IDs and vertex count via `evidence.check(ob)`.
  Always pair it with the full revision for topology checks. The extra key
  stays outside exchange 1. Evaluated selection is refused.
- For one target use `adapter.preflight(ob, edit, "apply")` or `"revert"`
  with optional `selection=evidence`. This checks without writing and reserves
  nothing. `adapter.apply(ob, edit)` and `adapter.revert(ob, edit)` return
  `None` and check again. Use the batch methods even for one target if the
  write depends on guards or selection.
- An inverse needs the exact expected after state. `check_target` permits
  arbitrary weight differences and cannot authorize Revert.

## Group creation

Rust callers can supply an approved append order. For example, given a
validated snapshot and a reviewed bone row and name, the following creates
one group and adds an explicit zero at vertex 0.

```rust
let group = snapshot.groups.len();
let changes = vec![baton::Change { vertex: 0, group, value: Some(0.0) }];
let edit = baton::Edit::with_groups(snapshot, vec![(bone_row, name)], changes)?;
```

Group indices start at the old palette length. Exact bone names must fit
63 UTF-8 bytes. No suffixes, remapping or implicit creation are accepted.
The caller selects eligible bones. `Edit::new` remains strict. An empty
change vector supports a separate create-only action. Recapture and repeat
review after such an action. Wrap the plan as `CheckedEdit(edit)` as usual.

The adapter verifies the actual appended indices, names and original state
before weight writes. Removal proceeds in reverse after restoring weights.
It preserves prior order, locks and the active original group. Blender chooses
the active group when the starting palette is empty. If a new group is active
and original groups exist, select an original group before attempting Revert.

**Ownership limit.** Blender can recycle a group address immediately, even
inside one dependency-graph callback. Reversible group plans refuse with `ownership`
while foreign dependency-graph pre/post handlers are registered. Weight-only
edits remain available. Never disable another extension's handlers to force a
write. Use the separate action below when handlers are present.

For delayed structural Revert keep the exact live edit. The adapter holds
a weak-keyed receipt of the verified group addresses and session IDs. An
observed object or mesh update outside the transaction expires the receipt,
even if the new snapshot looks identical. Blender can tag unrelated objects
during group creation. Prefer one coordinated transaction. Inside it, group
addresses, order and full state are rechecked directly. This is a conservative
session check for cooperating extensions. There is no permanent group UID.

### Creating groups with other add-ons

Offer **Create Groups** as an explicit user action with its own Blender undo
boundary. Build each plan using `Edit::with_groups(snapshot, approved, vec![])`.
In the probe, the last argument to `native.append` disables weight changes.

```python
data = adapter.capture(mesh, selection=True)
plan = native.append(data, [(bone_row, name)], False)
adapter.preflight(mesh, plan, "create_groups", selection=data["selection"])
created = adapter.create_groups([(mesh, plan, data["selection"])], guards=guards)
```

Every item needs at least one approved addition and **no** weight changes
(`group_plan`). Include only meshes missing groups. The same guard, selection,
identity and full revision checks apply. No handlers are disabled. The adapter
checks the resulting palette and empty memberships but never issues a receipt
or deletes a group, even after a failure. A handler can replace a group with
an indistinguishable one. Success describes the resulting state only.

On `creation_failed`, stop and inspect the scene. The result reports verified
`created` items, `unknown` items (possibly partial) and `untouched` items.
Use host undo if needed. Never automatically retry a rejected reversible
edit through this API. Discard the old review, recapture the actual groups
and rebuild guards and weight plans with `Edit::new`. Apply and Revert of
these weights leave the new groups in place.

## Failure and recovery

All payloads, targets and guards are checked before the first write.
Repeated objects or mesh data across inputs raise `alias`. Shared read-only
armatures are fine. Nested writes raise `nested` on the main thread.
After each graph refresh, the adapter rechecks sources and the next target
without another refresh between them. It verifies each result and then the
entire batch. `guard_type` and `edit_type` reject foreign modules.

On success the batch returns `BatchResult` with code `ok`. A transaction
failure raises `BatchError`, a `ValueError(code, detail)` with `.result`.
The result includes the zero-based target `index` when applicable, optional
`guard_index`, original `cause` as a code and detail, and any recovery
failures as `(target_index, code, detail)`. Thread and nesting refusals
occur before a transaction starts and raise plain `ValueError`.

| Per-target status | Meaning |
| --- | --- |
| `untouched` | Baton did not start writing this item. External changes may exist. |
| `created` | Verified empty additions from the separate Create Groups action. |
| `applied` | Verified forward result. |
| `restored` | Verified Revert or verified return to transaction entry during recovery. |
| `conflicted` | A previously verified item changed. Inspect it before retrying. |
| `unknown` | Attribution, access or recovery failed. Partial changes may remain. |

For Apply and Revert, recovery starts with the interrupted item. A journal
records completed RNA writes, including packed column prefixes. Rust compares
the observed rows with the original and the journaled changes in a single
pass without cloning the snapshot or building another edit. A partially
executed Blender call can leave an unprovable state. Completed targets
unwind in reverse only after a full endpoint check. Recovery continues past
conflicts and rechecks restored items at the end. `rolled_back` requires verification of every started
target. On `rollback_failed` stop and inspect the scene. The adapter never
writes sources or restores selections. Keep the host's undo boundary and
review lifecycle separate.

These checks observe exchanged state at synchronous boundaries. There is
no scene lock, isolation from arbitrary native writers, or crash recovery.
Identical intermediate states cannot identify who wrote a value. Guard
pose, policies, external data and other dependencies outside exchange 1
in the host. See the [synthetic tests](../tools/transactions.py).

## Batch measurements

Run `python tools/check.py --batch-profile $env:BLENDER_45 $env:BLENDER_51`
after [building the probe](INTEGRATION.md#run-the-probe). Each combination
gets a fresh offline Blender process on Windows x64. The fixture has one
source and three targets sharing a rig. Each connected grid has 50,000
vertices, four existing groups and varied sparse weights. The test retains
an owned read guard, three native edits and original selection evidence.
It applies the swap, reverts it, then interrupts a second application
inside the third target. Independent dense rows are checked after recovery.

The batch now takes 14 full captures during Apply, down from 17. Preflight
checks the first target last, immediately after its guards. The final pass
includes the last target's just-completed readback. With foreign graph
handlers, an extra refresh and last-target check bring the count to 15.
Each later target still gets a fresh source and target check before writing.
Revert uses the same checks. For the reverse recovery pass, the first target
is restored last and verified after all possible recovery writes.

On x64 each of these three edits has 99,546 destinations. Previously, beyond
the original snapshot, each needed a 24-byte change and an 8-byte optional
weight per destination, plus a second weight table with 168,211 memberships
and 50,001 offsets. The new representation uses 16 bytes per destination
including both optional values. Across all targets that is **4.56 MiB instead
of 13.54 MiB** of element storage, excluding spare capacity and allocator
overhead. This calculation excludes unchanged snapshot data, batch payloads
and Blender allocations.

These are single observations in milliseconds for the compact implementation.
Capture spans four meshes. Prepare covers the three native calls.
Apply includes payload generation, preflight, guard checks, graph updates,
writes, immediate readback and final verification. The two verification
columns are subsets of Apply and cover target checks only. Readback covers
three targets. Final covers the two earlier targets. Recovery times
the reverse unwind and its checks, excluding work before the injected failure.

| Blender | Reader | Capture | Prepare | Apply | Readback | Final | Revert | Recovery |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4.5.9 | BMesh | 424.6 | 29.3 | 1910.2 | 319.1 | 207.7 | 1859.3 | 1230.5 |
| 4.5.9 | Direct | 823.7 | 31.4 | 3737.4 | 694.4 | 495.6 | 4075.1 | 2127.9 |
| 5.1.2 | BMesh | 457.2 | 31.9 | 2045.0 | 341.6 | 227.7 | 1988.7 | 1229.2 |
| 5.1.2 | Direct | 895.3 | 31.8 | 3542.4 | 669.0 | 450.0 | 3392.0 | 2067.8 |

For a paired comparison, both ZIPs used the same fixture and probe setup
from the earlier implementation with the updated timing and capture counters.
The earlier implementation retained both weight tables and repeated the
first prewrite check and last readback. Main-thread CPU time excludes time waiting to run
and work on other threads. Windows [process counters](MEMORY.md) include
Blender, dense reference data and retained allocator pages. Peak commit
includes everything since process start through the interrupted transaction
and verified recovery. BMesh results below are medians of three runs per
build in fresh processes, with the build order reversed for the middle
pair. Direct results are one run per build. All pairs used the same reader
and no foreign handlers. Arrows show earlier → compact.

| Blender | Reader | Apply elapsed ms | Apply CPU ms | Revert CPU ms | Recovery CPU ms |
| --- | --- | ---: | ---: | ---: | ---: |
| 4.5.9 | BMesh | 2496.3 → 2016.7 | 2296.9 → 1921.9 | 2234.4 → 1921.9 | 1359.4 → 1281.2 |
| 4.5.9 | Direct | 3866.7 → 3737.4 | 3562.5 → 3562.5 | 3703.1 → 3593.8 | 2109.4 → 2062.5 |
| 5.1.2 | BMesh | 2258.1 → 2045.0 | 2218.8 → 2015.6 | 1968.8 → 1984.4 | 1343.8 → 1265.6 |
| 5.1.2 | Direct | 4098.5 → 3542.4 | 4015.6 → 3515.6 | 3687.5 → 3359.4 | 2156.2 → 2000.0 |

| Blender | Reader | Peak commit through Apply (MiB) | Peak commit through recovery (MiB) | Peak working set (MiB) |
| --- | --- | ---: | ---: | ---: |
| 4.5.9 | BMesh | 343.5 → 334.3 | 352.2 → 334.3 | 350.2 → 335.9 |
| 4.5.9 | Direct | 348.0 → 337.9 | 359.1 → 346.1 | 342.3 → 332.9 |
| 5.1.2 | BMesh | 452.2 → 442.3 | 464.2 → 446.4 | 367.6 → 352.7 |
| 5.1.2 | Direct | 436.6 → 424.3 | 451.9 → 428.2 | 360.7 → 339.9 |

The reduction in retained edit data and number of captures is deterministic.
Elapsed time and process peaks vary with system load, allocator reuse and
other scene data. No timing threshold is enforced. Host undo, review history,
structural additions and external handlers are outside these measurements.
