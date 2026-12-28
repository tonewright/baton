# Baton

[![Check Baton](https://github.com/tonewright/baton/actions/workflows/check.yml/badge.svg?branch=main&event=push)](https://github.com/tonewright/baton/actions/workflows/check.yml)
[![License GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)
[![Rust 1.95 or later](https://img.shields.io/badge/rust-1.95%2B-orange)](Cargo.toml)

Baton lets a Blender extension read a skinned mesh and its armature into Rust,
then apply vertex weights only if the captured state still matches. It checks
the result in Blender and attempts a verified rollback if a write fails.

Your extension ships one ZIP with its own native wheel and a small Python
adapter. You supply the operation and UI. The default Rust crate has no
dependencies and runs without Python or Blender.

## Try a checked edit

With Rust 1.95 or later, run this from a source checkout.

```sh
cargo run --locked --example checked_edit
```

```text
Arm 0.25 -> 0.75, Mask 0.50 unchanged, stale replay rejected
```

The [example](examples/checked_edit.rs) puts the mask first. Bone 0 maps to
**group 1**, so copying the bone index would overwrite the mask. Baton checks
the name mapping, keeps the old value for recovery and rejects the same edit
once its input weights have changed.

## Use it in Blender

Enable the `python` feature in your PyO3 module and bundle [baton.py](python/baton.py)
beside your extension's `__init__.py`. The [probe extension](example/) shows
the whole call on a synthetic mesh object in Object Mode.

```python
from . import baton
from tonewright_probe_v1_bindings import tonewright_probe_v1 as native

adapter = baton.Adapter(native)
edit, conversion_s, transfer_s = native.prepare(adapter.capture(mesh))
adapter.apply(mesh, edit)
```

Here `prepare` swaps two deform groups. Replace it with your own Rust operation.
Capture and application run on Blender's main thread. The Rust operation can
release the GIL once it owns the data.

**Current scope** · Each edit targets one editable single-user mesh with
one Armature modifier. Evaluated meshes are read-only. You can coordinate
several edits, guard a shared source and explicitly plan new groups.
With other dependency-graph handlers installed, use a separate
[Create Groups action](docs/TRANSACTIONS.md#creating-groups-with-other-add-ons)
and review again. Weight Revert leaves those groups in place.
The Windows x64 probe has passed on Blender 4.5.9 LTS and 5.1.2.
Successful operator undo and checks of inputs outside the contract belong to the host.

| Task | Start here |
| --- | --- |
| Build and run the offline Blender probe | [Run the probe](docs/INTEGRATION.md#run-the-probe) |
| Write a native operation and handle errors | [Integration guide](docs/INTEGRATION.md#embed-baton) · [Rust module](example/src/lib.rs) |
| Apply or revert several edits together | [Transactions, guards and structural limits](docs/TRANSACTIONS.md) |
| Interpret topology, units and sparse weights | [Exchange contract](docs/CONTRACT.md) |
| Ship independent extensions in one process | [Module coexistence](example/COEXISTENCE.md) |
| Check failure cases and limitations | [Verification](docs/VERIFICATION.md) |

## Choosing a membership reader

The default reader uses a temporary BMesh for speed. For meshes with many
layers, `baton.Adapter(native, low_memory=True)` reads memberships directly.
Both readers use the same preflight, readback and rollback checks.

| Blender | Added peak commit, BMesh → direct | Checked apply, BMesh → direct |
| --- | ---: | ---: |
| 4.5.9 LTS | 470.0 → 120.5 MiB | 1.05 → 1.45 s |
| 5.1.2 | 476.7 → 122.3 MiB | 1.08 → 1.28 s |

One Windows run per reader on a synthetic 200,000-vertex mesh with two UV
maps, four attributes and 24 shape keys plus Basis. Memory is process commit
above the ready scene. See the [memory measurements](docs/MEMORY.md) and
[repeated timing profiles](docs/PERFORMANCE.md) for methods and limits.

## Project

[Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) ·
[Release checks](RELEASING.md) · [Security](SECURITY.md)

Baton is licensed under [GPL-3.0-or-later](LICENSE).
See [credits and dependencies](docs/CREDITS.md) for adapted code and license notices.
