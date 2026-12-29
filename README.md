<h1 align="center">Baton</h1>

<p align="center">Checked vertex weight edits for Blender extensions written in Rust.</p>

<p align="center">
  <a href="https://github.com/tonewright/baton/actions/workflows/check.yml"><img src="https://github.com/tonewright/baton/actions/workflows/check.yml/badge.svg?branch=main&amp;event=push" alt="Check Baton"></a>
  <img src="https://img.shields.io/badge/Rust-1.95%2B-d9c08a?labelColor=161920" alt="Rust 1.95 or later">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-d9c08a?labelColor=161920" alt="GPL-3.0-or-later"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="docs/INTEGRATION.md#run-the-probe">Blender probe</a> ·
  <a href="docs/CONTRACT.md">Exchange contract</a> ·
  <a href="docs/TRANSACTIONS.md">Apply and revert</a> ·
  <a href="#performance">Performance</a>
</p>

Capture a mesh and its rest armature, compute new weights in Rust and apply them in Blender.
Baton rejects a plan if the captured data changes after preview. It reads back each mesh
after writing and checks what changed before attempting recovery on failure.

## Choose an operation

| Task | API | What Baton checks |
| :--- | :--- | :--- |
| [Read a mesh](docs/CONTRACT.md) | `adapter.capture` | Object and rig identity, binding and vertex order |
| [Edit one mesh](#edit-one-mesh) | `preflight`, `apply`, `revert` | The full snapshot before Apply and the expected result before Revert |
| [Edit several meshes](docs/TRANSACTIONS.md#edit-several-meshes) | `apply_many`, `revert_many` | All targets, supplied source guards and optional vertex selections |
| [Add missing groups](docs/TRANSACTIONS.md#group-creation) | `Edit::with_groups`, `create_groups` | Exact bone names, group order, locks and existing weights |

Writes require an editable, single-user mesh in Object Mode with one Armature modifier.
Evaluated meshes are read-only. Your extension chooses the weights and provides the UI and Blender undo.

## Install

Build Baton into your extension's native module. With a Baton checkout beside your Rust
crate, add these dependencies to `Cargo.toml`.

```toml
[dependencies]
baton = { path = "../baton", features = ["python"] }
pyo3 = { version = "0.30", features = ["abi3-py311"] }
```

[Register Baton](docs/INTEGRATION.md#embed-baton) in your module and bundle its wheel and
[baton.py](python/baton.py) in one extension ZIP. Pin the crate and adapter to the same commit.
To upgrade, include the `deform` crate in the checkout, rebuild the wheel,
replace the adapter and restart Blender.
The [exchange and capability versions](docs/TRANSACTIONS.md#compatibility) are unchanged since v0.2.0.

<details>
<summary><strong>Try it in Rust</strong> · Edit one weight without Blender or Python</summary>

Run the [example](examples/checked_edit.rs) from the Baton checkout with Rust 1.95 or later.

```sh
cargo run --locked --example checked_edit
```

```text
Arm 0.25 -> 0.75, Mask 0.50 unchanged, stale replay rejected
```

The mask occupies group 0. Bone 0 maps to group 1, so the example looks up the group
before changing the arm weight. It then simulates readback and rejects a second Apply.

</details>

## Edit one mesh

In the [probe extension](example/), `native.prepare` swaps the weights of two deform groups.
Replace it with your own Rust operation. Run the adapter on Blender's main thread.

```python
from . import baton
from tonewright_probe_v1_bindings import tonewright_probe_v1 as native

adapter = baton.Adapter(native)
edit, _, _ = native.prepare(adapter.capture(mesh))
adapter.apply(mesh, edit)

# Call this only when the user chooses Revert.
def revert_weights():
    adapter.revert(mesh, edit)
```

If other add-ons have dependency graph handlers, offer [Create Groups](docs/TRANSACTIONS.md#creating-groups-with-other-add-ons)
as a separate action. Capture the new groups and review the weights again. Revert then
restores the weights and leaves those groups in place.

## Performance

[Transaction checks](docs/PERFORMANCE.md#transaction-weight-checks)
read the live weights without allocating a temporary BMesh. On
[two Windows x64 builds](docs/INTEGRATION.md#native-deform-reader)
Baton reads the deform layer directly in Rust, batching nearby rows
within a [bounded scratch budget](docs/MEMORY.md#choosing-a-reader).
On a 100,000-vertex triangle mesh in Blender 5.1.2, median preflight took
12.7 ms with native geometry and weights and 233.8 ms with streamed RNA.
Other builds use streamed RNA. In the
[comparison with 0.2.2](docs/PERFORMANCE.md#release-comparison-with-022),
both paths reduced peak memory, but RNA took longer on guarded batches.

On those same builds [live structure checks](docs/INTEGRATION.md#live-geometry)
compare geometry in blocks of up to 64 KiB and read rest matrices in bulk.
Every check rereads the current mesh and rig.

When a dependency graph handler is installed, the default adapter can
[capture sparse weights directly](docs/MEMORY.md#sparse-weight-extraction)
on the same two Windows builds. Eligible captures need no temporary
Blender objects, BMesh or copy operator. Other builds keep the BMesh path.

For large meshes without graph handlers, Baton can copy just
the vertices and weights into a temporary BMesh. On the [200k-vertex test](docs/MEMORY.md#sparse-weight-extraction)
in the Blender 5.1.2 UI, extraction took 93 ms instead of 132 ms and added
25 MiB of peak commit instead of 144 MiB. This optimization applies to
initial capture. Edit checks keep their existing graph update boundaries.

On an [already triangulated 100k-vertex mesh](docs/PERFORMANCE.md#authoring-capture-and-verification),
matching guard checks use at most 64 KiB of numeric scratch. On Blender 5.1.2
the median check fell from 18.0 to 7.0 ms and capture from 205.8 to 186.7 ms.

Use `adapter.capture(mesh)` to pack group memberships in Rust. Apply and Revert
[batch distinct weights](docs/CONTRACT.md#writing-distinct-values) while preserving exact f32 values.
On the [100,000-vertex test mesh](docs/PERFORMANCE.md#single-mesh-measurements) this reduced
Blender write calls from 186,426 to 17,960. Repeated weights already share a call.

| Blender on Windows x64 | Apply to three meshes | Peak process commit through recovery |
| :--- | ---: | ---: |
| 4.5.9 LTS | 1.25 s | 347 MiB |
| 5.1.2 | 1.33 s | 440 MiB |

[Historical three-run medians](docs/PERFORMANCE.md#batch-measurements) with the previous BMesh reader,
one guarded source and three targets of 50,000 vertices each. Apply includes validation,
writes and readback. The memory measurement also covers Revert and an interrupted Apply.

The default reader skips shape-key layers in its temporary BMesh. On a
[200,000-vertex mesh with 25 keys](docs/MEMORY.md#shape-key-memory), peak process
commit fell by 198 MiB on Blender 4.5.9 and 211 MiB on 5.1.2 compared with v0.2.1.
For a smaller peak, `baton.Adapter(native, low_memory=True)`
[reads memberships directly](docs/MEMORY.md#choosing-a-reader) and avoids the BMesh entirely.

## Project

[Verification](docs/VERIFICATION.md) · [Module coexistence](example/COEXISTENCE.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Release checks](RELEASING.md) · [Security](SECURITY.md) · [Credits and licenses](docs/CREDITS.md)
