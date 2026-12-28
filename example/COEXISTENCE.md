# Two consumers in one Blender process

Blender can expose installed wheels to other extensions. Give each consumer its
own wheel distribution, import package, native module name and Blender extension
ID. Use a new native name for an incompatible generation that must coexist.
Check the product API separately from `EXCHANGE`. Vendor `baton.py` with a
relative import and create one `baton.Adapter(native)` for that product.

Each native module registers its own `CheckedEdit` and `ReadGuard` types.
Two adapters can read the same Blender object. Each accepts only its own
module's edits and guards, even when both use exchange version 1. Keep plans within
the owning extension. A second consumer writing to the object invalidates any
outstanding plan whose preconditions no longer hold.

The [automated probe](../tools/transactions.py) installs one ZIP and loads
a second copy of its native library. It checks that foreign edits and guards
fail before writes and that nested transactions are rejected.

## Manual coexistence check

This additional check passed on Windows in Blender 4.5.9 LTS and 5.1.2 with
two builds of the same Baton revision. This earlier check used two independently packaged ZIPs.

1. Build the ordinary probe. In a temporary copy under `.work`, change
   `tonewright_probe_v1` to `alternate_probe_v2` in the example library name,
   PyO3 module function and extension import. Give the second manifest ID
   `alternate_probe` and name `Alternate Probe`. Build that copy independently.
2. In the temporary test runner, use the same fresh home for two offline
   `extension install-file` calls, one per ZIP. Enable both add-ons with
   `--addons bl_ext.user_default.baton_probe,bl_ext.user_default.alternate_probe`.
3. Use the beginning of `tools/live.py` through the first `native.prepare(data)`
   and replace the rest in the temporary copy with this check.

```python
from bl_ext.user_default import alternate_probe as twin

assert Path(twin.native.__file__).resolve().is_relative_to(home)
assert twin.native.CheckedEdit is not native.CheckedEdit
assert twin.baton is not baton
second = twin.native.prepare(twin.baton.capture(ob))[0]
refused("edit_type", probe.adapter.apply, ob, second)
refused("edit_type", twin.adapter.apply, ob, edit)
assert weights(ob) == before
twin.adapter.apply(ob, second)
assert weights(ob) != before
refused("stale", probe.adapter.apply, ob, edit)
probe.swap(ob)
assert weights(ob) == before
(home / "passed").touch()
```

Different Baton revisions, upgrading a loaded DLL, and real products remain
untested. Restart Blender before replacing loaded native code.
