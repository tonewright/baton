# SPDX-License-Identifier: GPL-3.0-or-later
"""Development probe. Invoke only on a synthetic fixture."""
from . import baton
from tonewright_probe_v1_bindings import tonewright_probe_v1 as native

adapter = baton.Adapter(native)


def register():
    if getattr(native, "API", None) != 1:
        raise baton.BatonError("version", "install the matching probe wheel and adapter together")


def unregister():
    baton.clear_receipts()


def swap(mesh):
    edit, _, _ = native.prepare(adapter.capture(mesh))
    adapter.apply(mesh, edit)
