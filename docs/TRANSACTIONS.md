# Coordinated mesh edits

Use `apply_many` when one operation changes several meshes or depends on
a source mesh. Calling `apply` in a loop leaves earlier writes in place if
a later target fails. A batch checks every input before writing and attempts
to restore started targets on failure. [Check the result](#failure-and-recovery)
before allowing another write.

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

For 0.3.0, include the `deform` crate, rebuild your wheel, replace
`baton.py` and restart Blender. Use `adapter.capture(mesh)` for native
packing. The module-level `baton.capture(mesh)` uses Python.

| Combination | Behavior |
| --- | --- |
| Matching 0.3.0 pair | Guarded staging, live geometry and weight checks, direct capture with handlers on qualified hosts |
| 0.3.0 adapter with 0.2.3 wheel | Guarded staging with portable geometry and the older weight reader |
| 0.2.3 adapter with 0.3.0 wheel | Earlier staging API, portable geometry and earlier capture paths |
| 0.3.0 adapter with 0.2.2 wheel | Owned weight columns during checks |
| 0.3.0 adapter with 0.2.0 wheel | Python reads and per-vertex replacements for distinct weights |

Only a matching pair includes all fixes. Live checks use the
[native reader or RNA](INTEGRATION.md#native-deform-reader) regardless of
the initial capture setting. The adapter rejects wheels missing
`GROUP_PLANS` or `COORDINATED_EDITS` with `version`. Check your product API
separately.

Call `baton.clear_receipts()` in your extension's `unregister()` to remove
the ownership handler. Discard edits and guards on file load, undo, redo
or module reload.

## Edit one mesh

Use `adapter.preflight(mesh, edit, "apply")` or `"revert"` to check a plan
without writing. Optional `selection=evidence` checks the selection at
preflight only. The check reserves nothing.

`adapter.apply(mesh, edit)` and `adapter.revert(mesh, edit)` check again
and return `None` on success. Revert requires the exact expected result of
Apply. The native `check_target` method ignores weights and cannot authorize
Revert. Use the batch methods even for one mesh if a write depends on
selection or source guards.

## Stage several edits from one source

Capture the donor once and keep its guard with the review. Pass that guard
to the [native planner](INTEGRATION.md#share-a-reviewed-donor) so it can
share the reviewed snapshot. Release the capture dictionary as soon as the
planner and guard have everything they need.

```python
data = adapter.capture(source, selection=True)
guard, evidence = adapter.guard(data), data["selection"]
del data
guards = [(source, guard, evidence)]

# Before reusing a donor in a later preview
adapter.check_guard(source, guard, selection=evidence)

# When staging one target
adapter.preflight(target, edit, selection=target_selection, guards=guards)

# When checking a whole set of plans in one action
adapter.preflight_many(items, guards=guards)
```

Choose the check for the current action. Each call flushes the dependency
graph and checks the live originals. A grouped preflight checks each
distinct guard once in that graph revision. Supply each dependency once.
For a source-only check of multiple donors, use
`adapter.preflight_many([], guards=guards)` with the default direction.
Do not combine separate user actions or cache a successful check. Pass the
same guards to Apply and Revert, which repeat their own checks. On source
drift discard the dependent previews. A source-only failure has no target
statuses and identifies the failing guard with `guard_index`.

These methods require the new adapter. The version 1 coordinated edits
flag alone does not imply support. Older wheels can check via full weight
columns. Native sharing requires rebuilding the consumer against the new crate.

## Edit several meshes

This example uses the [probe's](../example/src/lib.rs) synthetic swap. Supply
one original source and three distinct original targets in Object Mode.
The swap only edits targets. The source illustrates how to reject a change
to a read dependency. In a transfer, compute the weights from the same
source snapshot you pass to `adapter.guard`.

```python
from . import baton
from tonewright_probe_v1_bindings import tonewright_probe_v1 as native

adapter = baton.Adapter(native, low_memory=True)
reviewed = adapter.capture(source, selection=True)
guards = [(source, adapter.guard(reviewed), reviewed["selection"])]
items = []
for target in targets:
    data = adapter.capture(target, selection=True)
    edit, _, _ = native.prepare(data)
    items.append((target, edit, data["selection"]))

try:
    result = adapter.apply_many(items, guards=guards)
except baton.BatchError as exc:
    report = exc.result
    print(report.index, report.guard_index, report.cause, report.statuses, report.recovery)
    raise

# Call this from the Revert action while the review is still valid.
def revert_review():
    return adapter.revert_many(items, guards=guards)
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

## Group creation

Choose whether Revert should remove the new groups. For reversible additions,
keep the edit that created them. When other add-ons have dependency graph
handlers, use [a separate action](#creating-groups-with-other-add-ons).

### Reversible additions

This plan appends one group and assigns an explicit zero at vertex 0.
The caller supplies the approved bone row and its exact name.

```rust
let group = snapshot.groups.len();
let changes = vec![baton::Change { vertex: 0, group, value: Some(0.0) }];
let edit = baton::Edit::with_groups(snapshot, vec![(bone_row, name)], changes)?;
```

Group indices start at the old group count. Names must fit 63 UTF-8 bytes.
Baton rejects duplicates, suffixes and remapping. Wrap the plan as
`CheckedEdit(edit)`. Use `Edit::new` for existing groups only.

The adapter verifies the actual appended indices, names and original state
before weight writes. Removal proceeds in reverse after restoring weights.
It preserves prior order, locks and the active original group. Blender chooses
the active group when the starting palette is empty. If a new group is active
and original groups exist, select an original group before attempting Revert.

**Ownership limit.** Blender can recycle a group address immediately, even
inside one dependency-graph callback. Baton returns `ownership` for reversible additions
while another add-on has registered a dependency graph pre- or post-handler. Weight-only
edits remain available. Never disable another extension's handlers to force a
write. Use the separate action below when handlers are present.

Blender gives vertex groups no permanent ID. The adapter records group
addresses and session IDs against the exact edit object. An observed update
to the object or mesh outside the transaction invalidates this record,
even if the snapshot still matches. Blender can flag unrelated objects
during group creation, so include all related targets in one batch.

### Creating groups with other add-ons

Offer **Create Groups** as an explicit user action with its own Blender undo
boundary. Build each plan using `Edit::with_groups(snapshot, approved, vec![])`.
Use the adapter and guards from the batch example. Choose a `mesh` missing
the group for the approved `bone_row` and `name`. The probe's final argument
to `native.append` disables weight changes.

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

Baton checks all targets and guards before writing. Repeated objects or
mesh data raise `alias`. Targets can share a read-only armature. Edits and
guards from another native module raise `edit_type` or `guard_type`.
Before each write, Baton checks the sources and current target. It verifies
each result and the final batch.

On success the batch returns `BatchResult` with code `ok`. A transaction
failure raises `BatchError`, a `ValueError(code, detail)` with `.result`.
Off-thread calls (`thread`) and nested writes (`nested`) raise
`BatonError` before the batch starts. Both exception types remain
compatible with `except ValueError`.

- `index` identifies the current target. `guard_index` identifies a failing
  source. Both are zero-based. Both can be set before an individual write.
  Initial and final source checks have no target index.
- `cause` is a [Diagnostic](INTEGRATION.md#handle-failures) with `code`
  and `detail`. Each `RecoveryIssue` in `recovery` has `target_index`,
  `code` and `detail`. A graph refresh failure during group inspection
  has no target index (`None`). Both records still unpack as tuples.

| Per-target status | Meaning |
| --- | --- |
| `untouched` | Baton did not start writing this item. External changes may exist. |
| `created` | Verified empty additions from the separate Create Groups action. |
| `applied` | Verified forward result. |
| `restored` | Verified Revert or verified return to transaction entry during recovery. |
| `conflicted` | A previously verified item changed. Inspect it before retrying. |
| `unknown` | Attribution, access or recovery failed. Partial changes may remain. |

For Apply and Revert, recovery starts with the interrupted target. Baton
compares its state with the original snapshot and the journal of completed
writes. For a [partially written block](CONTRACT.md#writing-distinct-values),
Rust computes the expected intermediate weights from the reviewed plan.
If a Blender call stopped partway through and the journal cannot
explain the result, Baton leaves that target alone. A change to an
unwritten destination or an unrelated membership also blocks recovery.

After a match, Baton skips untouched groups and normally selects the
journaled destinations from the prepared inverse. A vertex at either
intermediate prefix also needs its entry value restored. Forward and
inverse runs may have different weight boundaries, so selection uses
group and vertex IDs. When most of a group with many short runs was
written, Baton can replay that group's full inverse. It can also do this
if allocating the optional selection fails before the first inverse run
for that group. The same comparison has proved the untouched entries
already have their entry values. Recovery writes only direct replacements
and removals. Baton never retries a failed write or starts another
recovery after a failed inverse.
Completed targets still receive their full inverses in reverse target order.
Group resizing and ownership checks are unchanged. Baton verifies the
entire restored state after the graph update and rechecks earlier
restorations after recovering the remaining targets.

- `rolled_back` means Baton verified the entry state of every started target.
- `rollback_failed` means at least one target could not be restored or
  verified. Baton discards the group ownership record for each such target.
  Stop and inspect the scene. Check `result.recovery` for details.
- `creation_failed` applies only to [Create Groups](#creating-groups-with-other-add-ons).
  The adapter inspects the additions and leaves them in place.

Baton never writes to sources or restores selections. It checks the fields
in [exchange 1](CONTRACT.md) at each boundary. Identical values cannot tell
you who wrote them. Your extension must guard other inputs such as pose
and external data. There is no scene lock or crash recovery.

See the [synthetic tests](../tools/transactions.py) and
[batch measurements](PERFORMANCE.md#batch-measurements).
