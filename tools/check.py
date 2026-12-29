# SPDX-License-Identifier: GPL-3.0-or-later
# Profile setup adapted in December 2026 from stringwright's tools/check_standalone.py.
"""Install the ZIP and test it inside a fresh offline profile per executable."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from events import emit

ROOT = Path(__file__).resolve().parents[1]


def verify(blender, home, profile, case=None, *, interactive=False):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("BLENDER_", "PYTHON"))}
    env["BLENDER_USER_RESOURCES"] = str(home)
    for name in ("CONFIG", "SCRIPTS", "EXTENSIONS", "DATAFILES"):
        folder = home / name.lower()
        folder.mkdir()
        env["BLENDER_USER_" + name] = str(folder)
    env.update(TEMP=str(home), TMP=str(home))
    base = [blender, "--factory-startup", "--offline-mode", "--disable-autoexec"]
    subprocess.run([*base, "--command", "extension", "install-file", "--repo", "user_default",
                    ROOT / "dist/baton_probe.zip"], env=env, cwd=home, check=True, timeout=120)
    options = ["--memory", case] if case else (["--profile"] if profile else [])
    mode = [] if interactive else ["--background"]
    script = "interactive.py" if interactive else "live.py"
    subprocess.run([*base, *mode, "--addons", "bl_ext.user_default.baton_probe",
                    "--python-exit-code", "1", "--python", ROOT / "tools" / script,
                    "--", *options],
                   env=env, cwd=home, check=True, timeout=600 if options else 180)
    if not (home / "passed").is_file():
        raise RuntimeError("Blender did not complete the probe")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--profile", action="store_true", help="also measure larger varied skins")
    mode.add_argument("--memory", action="store_true", help="profile Windows process memory in separate runs")
    mode.add_argument("--sparse-profile", action="store_true", help="compare BMesh inputs and captures with a graph observer")
    mode.add_argument("--batch-profile", action="store_true", help="measure guarded three-target transactions per reader")
    parser.add_argument("--interactive", action="store_true", help="test UI capture, optionally with --sparse-profile")
    parser.add_argument("blender", type=Path, nargs="+")
    scratch = ROOT / ".work"
    scratch.mkdir(exist_ok=True)
    args = parser.parse_args()
    if args.interactive and (args.profile or args.memory or args.batch_profile):
        parser.error("only --sparse-profile supports --interactive")
    for exe in args.blender:
        cases = ("batch",) if args.batch_profile else ("plain", "layers", "keys100", "keys")
        runs = [f"{case}-{reader}" for case in cases for reader in ("bmesh", "direct")]
        if args.sparse_profile:
            runs = ("sparse-full", "sparse-points", "sparse-callback")
        elif not (args.memory or args.batch_profile):
            runs = (None,)
        for case in runs:
            try:
                with tempfile.TemporaryDirectory(dir=scratch) as home:
                    verify(exe.resolve(strict=True), Path(home), args.profile, case, interactive=args.interactive)
            except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
                emit("probe_failed", level="error", mode="interactive" if args.interactive else "background",
                     case=case, error_type=type(exc).__name__, exit_code=getattr(exc, "returncode", None))
                raise
