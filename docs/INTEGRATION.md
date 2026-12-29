# Integrating Baton

Use the Rust crate on its own for snapshot validation and edit planning.
For Blender, compile it into your extension's native module and ship the
matching Python adapter alongside your add-on. Users install one extension.

## Run the probe

Use Windows x64, Rust 1.95 or later with the `x86_64-pc-windows-msvc` target
and MSVC build tools, and 64-bit CPython 3.11 or later on `PATH`. The host
scripts use the standard library. The adapter runs inside Blender with its
bundled Python and NumPy.

From the checkout root, fetch the locked dependencies once if the Cargo cache
is empty. Packaging and the Blender runs work offline after this step.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
```

Set `BLENDER_45` and `BLENDER_51` to the full paths of the two Blender
executables. In PowerShell, run

```powershell
python tools/package.py
python tools/test_package.py
python tools/check.py $env:BLENDER_45 $env:BLENDER_51
```

[The builder](../tools/package.py) writes `dist/baton_probe.zip`. The
[runner](../tools/check.py) installs that ZIP into a new temporary profile
under `.work` for each executable. It creates separate resource, config,
script, extension and data directories before launching Blender with factory
startup, offline mode and automatic script execution disabled. The probe
has no panel. Look for one `probe_passed` event per run.

Baton tools emit one JSON object per event alongside Blender and Cargo
output. Filter for `"source":"baton"`. Each record has `level` and `event`.
Metrics include their units in the field name. A null peak delta means a
previous allocation masked the measurement. Check the process exit status
to detect failure.

To run the [interactive checks](../tools/interactive.py), add `--interactive`
to the last command. Each run opens a separate Blender window, saves a
synthetic file in the disposable profile, checks undo and recovery, then
closes that instance. Leave the test window idle.

The [fixture](../tools/fixtures.py) creates a quad, a rig and four groups. Bone
order is `root, helper, tip`. Group order is `tip, mask, root, helper`.
On vertex 2 the probe changes the following weights.

| Group | Before | After |
| --- | ---: | ---: |
| tip | 0.25 | 0.75 |
| mask | 0.125 | 0.125 |
| root | 0.75 | 0.25 |
| helper | absent | absent |

The test replays the plan, expects `stale` and prepares a fresh swap to
restore the original. It also interrupts writes and verifies recovery.

## Embed Baton

### 1. Choose a module name and pin the source

For a consumer crate next to the Baton checkout, start with these entries.

```toml
[lib]
name = "my_skin_v1"
crate-type = ["cdylib"]

[dependencies]
baton = { path = "../baton", features = ["python"] }
pyo3 = { version = "0.30", features = ["abi3-py311"] }
```

Pin the checkout and [adapter](../python/baton.py) to the same full commit.
Use a consumer-specific extension ID, wheel distribution, import package
and PyO3 module name. Match the library name to the `#[pymodule]` function.
See [coexistence](../example/COEXISTENCE.md) before shipping a second module.

### 2. Prepare an edit in Rust

Follow the [complete native module](../example/src/lib.rs). Call
`baton::python::register(m)?` once inside your module initializer. Register
your own `prepare` function and expose your product API version.

1. Accept the captured dictionary as `&Bound<'_, PyAny>`. Use
   `baton::python::copy(data)?` while attached to Python. Keep the buffers
   stable until this returns. Each numeric column is copied into Rust.
2. Move the owned snapshot into `data.py().detach(move || …)`. Start with
   `snapshot.validate()?`. No Python buffer, object or Blender handle is
   needed in this closure. Detaching releases the GIL. The call stays synchronous.
3. Use `world_positions()?` for Z-up metres and `vertex_triangles()?` for
   vertex triples. Match each group to its optional `Group::bone` row.
   Choose how to handle missing groups, non-deforming bones and normalization.
4. Emit one `Change` per affected vertex and group. `None` removes an entry,
   `Some(0.0)` preserves a zero. Wrap `Edit::new(snapshot, changes)?` in
   `baton::python::CheckedEdit`. Map errors with `baton::python::diagnostic`.
   The probe adds two timing values to its return tuple for measurement.

#### Share a reviewed donor

For a source used by several plans, accept a `&baton::python::ReadGuard`
from your module in the PyO3 entry point. Call `guard.snapshot()` to get an
`Arc<Snapshot>` before detaching, as in the [probe](../example/src/lib.rs).
This shares the validated original with the guard. No Blender handle or
Python buffer crosses into the planner. Continue to capture and validate
each writable target separately.

The shared value identifies the reviewed input only. Use
[guarded staging](TRANSACTIONS.md#stage-several-edits-from-one-source)
for every new Blender action and keep selection evidence separately.

### 3. Package and apply

Copy `baton.py` beside [your extension initializer](../example/__init__.py).
Build the native wheel and list its relative path in the Blender manifest.
The [example manifest](../example/blender_manifest.toml) gets its `wheels`
entry at build time. Keep these versions independent.

| Version | What it selects |
| --- | --- |
| `cp311-abi3-win_amd64` | CPython stable ABI floor and platform for the probe wheel |
| `CONTRACT` / `EXCHANGE` | Snapshot layout |
| [Capability versions](TRANSACTIONS.md#compatibility) | Available adapter and native operations |
| `native.API` | Your product's functions and return values, checked by your extension |
| Consumer crate version | Probe wheel version |
| Blender manifest version | Installable extension version |

Check your API at registration. Call `baton.clear_receipts()` in
`unregister()` to remove the group ownership handler.
Create `baton.Adapter(native)` or
`baton.Adapter(native, low_memory=True)` once and use that instance for both
`capture(mesh)` and `apply(mesh, edit)` on the main thread. Use the original
mesh object in Object Mode. `capture(mesh, evaluated=True)` is for inspection.
The low-memory option controls initial capture. Transactions always read
the original mesh directly.
See [the exact input requirements](CONTRACT.md#identity-and-space).

## Native deform reader

The `python` feature includes the [deform bridge](../deform/src/lib.rs)
on Windows x64. Keep the `deform` directory with the checkout. The bridge
builds into the same wheel and requires no separate installation.
It recognizes these release builds by version, source hash, date and time.

| Blender | Source hash | Build date and time |
| --- | --- | --- |
| 4.5.9 LTS | `8bf95cbd38d1` | 2026-04-21 01:33:45 |
| 5.1.2 | `ec6e62d40fa9` | 2026-05-19 01:37:34 |

Blender's internal layout can change between builds. Before adding a
build, verify the offsets and lengths in the SDNA of a file written by
that build. Check the Mesh, ID, CustomData, CustomDataLayer, MDeformVert
and MDeformWeight definitions and the RNA group accessor. Run the native
and RNA parity checks, interrupted writes and UI checks on the new host.
Unlisted builds and builds with incomplete identifying metadata use RNA
for transaction checks. Ordinary captures with dependency graph handlers
use the [existing BMesh fallback](MEMORY.md#sparse-weight-extraction)
on those builds. To enable direct capture, update both the vendored
adapter and the consumer's wheel. No callback changes are required.

The [layout checks](../deform/src/layout.rs) follow Blender's
[4.5.9](https://raw.githubusercontent.com/blender/blender/v4.5.9/source/blender/makesdna/DNA_meshdata_types.h)
and [5.1.2](https://raw.githubusercontent.com/blender/blender/v5.1.2/source/blender/makesdna/DNA_meshdata_types.h)
deform arrays. Blender resolves the active layer by adding an offset to
the type map index in both
[4.5.9](https://raw.githubusercontent.com/blender/blender/v4.5.9/source/blender/blenkernel/intern/customdata.cc)
and [5.1.2](https://raw.githubusercontent.com/blender/blender/v5.1.2/source/blender/blenkernel/intern/customdata.cc).
The bridge uses Windows
[ReadProcessMemory](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-readprocessmemory)
only on the current Blender process. Windows checks accessibility.
The layout checks and synchronous main-thread contract are still required.
The bridge never writes through a Blender address.

### Live geometry

Ship the matching adapter and rebuilt wheel to enable
[bounded geometry checks](CONTRACT.md#transaction-reads) during transactions.
They use the same release allowlist as the deform reader. An older wheel,
unknown build, runtime mesh or missing compatible built-in attribute uses
the portable comparison. If a built-in attribute has the expected domain
and type but the wrong length, both readers stop with `capture`.
No additional handler or cache is required.

The [geometry reader](../deform/src/geometry.rs) obtains live collection
elements through RNA. Before qualifying another build, verify the polygon
and loop triangle accessors in
[4.5.9](https://raw.githubusercontent.com/blender/blender/v4.5.9/source/blender/makesrna/intern/rna_mesh.cc)
and [5.1.2](https://raw.githubusercontent.com/blender/blender/v5.1.2/source/blender/makesrna/intern/rna_mesh.cc)
against that build. Check attribute array access in
[4.5.9](https://raw.githubusercontent.com/blender/blender/v4.5.9/source/blender/makesrna/intern/rna_attribute.cc)
and [5.1.2](https://raw.githubusercontent.com/blender/blender/v5.1.2/source/blender/makesrna/intern/rna_attribute.cc)
as well. Confirm element widths, domains, contiguous storage and bulk
rest-matrix ordering with the live tests. The reader checks array lengths
and endpoint spacing and uses a private scratch buffer per comparison.

## Handle failures

Branch on codes. Display the detail and retain the original exception
for debugging. Rust exposes `Error::code()` and `Error::detail()`. Tuple
access still works. In Python, `baton.diagnostic(exc)` reads both native
and adapter failures. Existing `ValueError(code, detail)` handlers work
unchanged. Rust errors and Python diagnostics display as `[code] detail`.

```python
try:
    adapter.apply_many(targets, guards=guards)
except baton.BatchError as exc:
    report = exc.result
    show_failure(report.code, report.cause.detail, report.statuses)
    for issue in report.recovery:
        show_recovery(issue.target_index, issue.code, issue.detail)
    raise
```

The embedded library leaves logging to the consumer. Use separate fields
for the outcome, original cause and recovery issues. Avoid formatting
arbitrary exception objects during recovery.

| Code | Suggested response |
| --- | --- |
| `version`, `contract`, `edit_type`, `guard_type` | Check the adapter, wheel and module identity. Restart Blender after replacing a DLL. |
| `dtype`, `shape`, `layout` | Fix the producer against the [numeric columns](CONTRACT.md#numeric-columns). |
| `capture` | Stop the operation. Refresh and inspect the mesh and rig before preparing a new plan. |
| `mode`, `binding`, `readonly`, `protected` | Fix object state or revise the edit's destinations before trying again. |
| `stale` | Discard the plan, recapture inputs and repeat review. |
| `alias` | Use each object and mesh data block only once across targets and sources. |
| `ownership` | Offer [separate group creation](TRANSACTIONS.md#creating-groups-with-other-add-ons) and a fresh review. |
| `group_plan` | Supply at least one approved group and no weight changes for Create Groups. |
| `creation_failed` | Inspect group additions before continuing. Partial additions may remain. |
| `rolled_back` | Report the failed write. Baton verified the state at entry to the operation. |
| `rollback_failed` | Stop further writes. Preserve the error and inspect the scene for partial changes. |
| `memory` | Free memory. Inspect the recovery report before retrying a write. |
| `transaction` | Check the original exception and inspect target statuses. |

A `baton.BatchError` also carries a [per-target report](TRANSACTIONS.md#failure-and-recovery).
Use [coordinated edits](TRANSACTIONS.md#edit-several-meshes) for multiple
targets, source guards or selection checks. Guard any other
inputs the [contract](CONTRACT.md) omits. Discard outstanding plans across
file loads, module reloads and undo or redo. Your operator must provide undo
for successful writes. Test handlers that could change the scene during a call.

## Reproduce the profiles

Run the modes separately after building the probe. None sets a timing threshold.

```powershell
python tools/check.py --profile $env:BLENDER_45 $env:BLENDER_51
python tools/check.py --sparse-profile $env:BLENDER_45 $env:BLENDER_51
python tools/check.py --interactive --sparse-profile $env:BLENDER_45 $env:BLENDER_51
python tools/check.py --memory $env:BLENDER_45 $env:BLENDER_51
python tools/check.py --batch-profile $env:BLENDER_45 $env:BLENDER_51
```

`--profile` times [triangle capture and matching checks](PERFORMANCE.md#authoring-capture-and-verification)
and [transaction weight checks](PERFORMANCE.md#transaction-weight-checks)
using full columns, streamed RNA and the native deform reader when available.
On qualified builds it also times just the native sparse weight checks
before a write, after Apply and during recovery.
It also compares Python and native membership packing and scalar
and batched writes on the same [50k and 100k meshes](PERFORMANCE.md).
`--sparse-profile` isolates [sparse extraction](MEMORY.md#sparse-weight-extraction)
on the 200k keyed grid with full and vertex-only BMesh inputs. It also
compares complete captures under a dependency graph observer. Adding
`--interactive` runs the profile in Blender's UI event loop.
`--memory` launches a new process per [mesh and membership reader](MEMORY.md)
and records Windows process counters through checked application.
`--batch-profile` measures [three targets and one guarded source](PERFORMANCE.md#batch-measurements)
per reader. After recording process peaks, the BMesh run also times five
paired Apply and Revert cycles with each writer.
