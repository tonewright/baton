# SPDX-License-Identifier: GPL-3.0-or-later
# Wheel assembly adapted in December 2026 from stringwright's tools/package.py.
"""Package the example's own Windows x64 native module and private adapter."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tomllib
import zipfile

from events import emit

ROOT = Path(__file__).resolve().parents[1]
PROBE = ROOT / "example"
TAG = "cp311-abi3-win_amd64"
TARGET = "x86_64-pc-windows-msvc"

# Require a deliberate review when the locked dependency licenses change.
LICENSE_FILES = {
    "MIT OR Apache-2.0": ("LICENSE-MIT", "LICENSE-APACHE"),
    "(MIT OR Apache-2.0) AND Unicode-3.0": ("LICENSE-MIT", "LICENSE-APACHE", "LICENSE-UNICODE"),
    "Apache-2.0 WITH LLVM-exception": ("LICENSE",),
}


def notices():
    """Include license texts for the target's locked crates, including build tools."""
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
         "--filter-platform", TARGET], cwd=ROOT))
    parts = ["Baton Probe | third-party Rust crates (including build dependencies)"]
    for crate in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        if crate["id"] in metadata["workspace_members"]:
            continue
        name, license_id = crate["name"], crate["license"]
        if license_id not in LICENSE_FILES:
            raise ValueError(f"review license files for {name} ({license_id})")
        directory = Path(crate["manifest_path"]).parent
        parts.append(f"{name} {crate['version']} | {license_id}")
        for filename in LICENSE_FILES[license_id]:
            parts.append((directory / filename).read_text(encoding="utf-8").strip())
        for path in sorted(directory.glob("NOTICE*")):
            parts.append(path.read_text(encoding="utf-8").strip())
    return ("\n\n".join(parts) + "\n").encode()


def archive(files):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w") as out:
        for name, data in files.items():
            entry = zipfile.ZipInfo(name)
            # ZIP host 3 is Unix. The high 16 bits store a regular file with mode 0644.
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            out.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
    return stream.getvalue()


def wheel(module, version, binary):
    info = f"{module}-{version}.dist-info"
    files = {
        f"{module}_bindings/__init__.py": b"",
        f"{module}_bindings/{module}.pyd": binary,
        f"{info}/METADATA": f"Metadata-Version: 2.1\nName: {module}\nVersion: {version}\n\n".encode(),
        f"{info}/WHEEL": f"Wheel-Version: 1.0\nGenerator: Baton\nRoot-Is-Purelib: false\nTag: {TAG}\n".encode(),
    }
    record = []
    for path, data in files.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode().rstrip("=")
        record.append(f"{path},sha256={digest},{len(data)}\n")
    record.append(f"{info}/RECORD,,\n")
    files[f"{info}/RECORD"] = "".join(record).encode()
    return archive(files)


def build_environment():
    """Keep local source paths out of Rust panic locations in the wheel."""
    env = os.environ.copy()
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    if flags is None:
        flags = "\x1f".join(env.get("RUSTFLAGS", "").split())
    cargo_home = Path(env.get("CARGO_HOME") or Path.home() / ".cargo").absolute()
    # Cargo's encoded form preserves spaces in profile and checkout names.
    # Cargo can record either spelling of a cache reached through a junction.
    mappings = [f"--remap-path-prefix={prefix}=cargo"
                for prefix in dict.fromkeys((cargo_home, cargo_home.resolve()))]
    mappings.append(f"--remap-path-prefix={ROOT}=baton")
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(filter(None, [flags, *mappings]))
    return env


def build():
    if sys.platform != "win32" or platform.machine().lower() not in ("amd64", "x86_64"):
        raise SystemExit("Use a Windows x64 build host")
    crate = tomllib.loads((PROBE / "Cargo.toml").read_text())
    module, version = crate["lib"]["name"], crate["package"]["version"]
    subprocess.run(["cargo", "build", "--release", "--locked", "--offline",
                    "--target", TARGET, "--target-dir", ROOT / "target",
                    "-p", crate["package"]["name"]], cwd=ROOT, env=build_environment(), check=True)
    binary = (ROOT / f"target/{TARGET}/release/{module}.dll").read_bytes()
    path = f"wheels/{module}-{version}-{TAG}.whl"
    manifest = (PROBE / "blender_manifest.toml").read_text() + f'\nwheels = ["./{path}"]\n'
    dest = ROOT / "dist" / (tomllib.loads(manifest)["id"] + ".zip")
    dest.parent.mkdir(exist_ok=True)
    dest.write_bytes(archive({
        "blender_manifest.toml": manifest.encode(),
        "__init__.py": (PROBE / "__init__.py").read_bytes(),
        "baton.py": (ROOT / "python/baton.py").read_bytes(),
        "LICENSE": (ROOT / "LICENSE").read_bytes(),
        "THIRD_PARTY_NOTICES.txt": notices(),
        path: wheel(module, version, binary),
    }))
    emit("probe_built", archive=dest.name, version=version, tag=TAG)


if __name__ == "__main__":
    build()
