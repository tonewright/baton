# Credits and dependencies

Baton is distributed under [GPL-3.0-or-later](../LICENSE). In December 2026,
Baton adapted the following GPL-3.0-or-later code from stringwright's
Blender extension and build tools.

| Baton file | Original file | Adaptation |
| --- | --- | --- |
| [Python adapter](../python/baton.py) | `blender/skins.py` | Deform-layer and corner reads for the exchange contract |
| [Package builder](../tools/package.py) | `tools/package.py` | Wheel assembly for the independent probe |
| [Blender runner](../tools/check.py) | `tools/check_standalone.py` | Offline profiles and packaged extension checks |

The Rust core has no default dependencies. The optional bridge uses PyO3.
[Cargo.lock](../Cargo.lock) records the exact dependency versions.
Packaging reads the cached sources selected by Cargo for Windows x64 and
includes their license texts in `THIRD_PARTY_NOTICES.txt` inside the ZIP.
This includes build dependencies. An unrecognized license expression or
missing required text stops the build.

Blender provides Python, NumPy, `bpy` and `bmesh` at runtime. The probe ZIP
contains the extension code, wheel, Baton license and notices. If you embed
Baton in another product, review that product's dependency set and include
its own notices.
