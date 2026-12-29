# SPDX-License-Identifier: GPL-3.0-or-later
"""Structured output for the offline checks. The embedded library stays silent."""
import json
from pathlib import Path
import runpy


def emit(event, *, level="info", **fields):
    record = {"source": "baton", "level": level, "event": event, **fields}
    print(json.dumps(record, allow_nan=False, separators=(",", ":")), flush=True)


def load(script):
    """Share the event writer without modifying Blender's import path."""
    return runpy.run_path(str(Path(__file__).with_name(script)), init_globals={"emit": emit})
