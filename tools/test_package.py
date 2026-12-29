# SPDX-License-Identifier: GPL-3.0-or-later
"""Check the local probe ZIP against the source tree and release build."""
import base64
import csv
from email.parser import BytesParser
import hashlib
import io
import re
import tomllib
import unittest
from zipfile import ZipFile

from package import PROBE, ROOT, TARGET, notices


def read_files(source):
    with ZipFile(source) as archive:
        if len(set(archive.namelist())) != len(archive.namelist()):
            raise ValueError("duplicate archive member")
        return {name: archive.read(name) for name in archive.namelist()}


def check_record(files, record):
    rows = list(csv.reader(io.StringIO(files[record].decode())))
    if len(rows) != len(files) or {row[0] for row in rows} != files.keys():
        raise ValueError("RECORD must list every file exactly once")
    for path, digest, size in rows:
        data = files[path]
        encoded = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
        expected = ("", "") if path == record else ("sha256=" + encoded, str(len(data)))
        if (digest, size) != expected:
            raise ValueError(f"incorrect RECORD entry for {path}")


class ProbePackage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        crate = tomllib.loads((PROBE / "Cargo.toml").read_text(encoding="utf-8"))
        cls.module = crate["lib"]["name"]
        cls.version = crate["package"]["version"]
        cls.tag = "cp311-abi3-win_amd64"
        cls.info = f"{cls.module}-{cls.version}.dist-info"
        cls.wheel = f"wheels/{cls.module}-{cls.version}-{cls.tag}.whl"
        cls.extension = read_files(ROOT / "dist/baton_probe.zip")
        cls.files = read_files(io.BytesIO(cls.extension[cls.wheel]))

    def test_release_versions(self):
        manifest = tomllib.loads((PROBE / "blender_manifest.toml").read_text(encoding="utf-8"))
        self.assertEqual(manifest["version"], self.version)
        for directory in (ROOT, ROOT / "deform"):
            with self.subTest(crate=directory.name):
                crate = tomllib.loads((directory / "Cargo.toml").read_text(encoding="utf-8"))
                self.assertEqual(crate["package"]["version"], self.version)

    def test_extension(self):
        manifest = tomllib.loads((PROBE / "blender_manifest.toml").read_text(encoding="utf-8"))
        self.assertEqual(manifest["id"], "baton_probe")
        self.assertEqual(manifest["platforms"], ["windows-x64"])
        manifest["wheels"] = ["./" + self.wheel]
        self.assertEqual(tomllib.loads(self.extension["blender_manifest.toml"].decode()), manifest)
        sources = {
            "__init__.py": PROBE / "__init__.py",
            "baton.py": ROOT / "python/baton.py",
            "LICENSE": ROOT / "LICENSE",
        }
        self.assertEqual(set(self.extension), {*sources, "blender_manifest.toml",
                                               "THIRD_PARTY_NOTICES.txt", self.wheel})
        for name, path in sources.items():
            self.assertEqual(self.extension[name], path.read_bytes())
        credits = self.extension["THIRD_PARTY_NOTICES.txt"]
        self.assertEqual(credits, notices())
        self.assertIn(b"pyo3 ", credits)
        self.assertIn(b"Unicode-3.0", credits)

    def test_native_wheel(self):
        package = self.module + "_bindings"
        binary = f"{package}/{self.module}.pyd"
        self.assertEqual(set(self.files), {
            f"{package}/__init__.py", binary, f"{self.info}/METADATA",
            f"{self.info}/WHEEL", f"{self.info}/RECORD",
        })
        dll = ROOT / f"target/{TARGET}/release/{self.module}.dll"
        self.assertEqual(self.files[binary], dll.read_bytes())
        metadata = BytesParser().parsebytes(self.files[f"{self.info}/METADATA"])
        self.assertEqual(metadata["Name"], self.module)
        self.assertEqual(metadata["Version"], self.version)
        wheel = BytesParser().parsebytes(self.files[f"{self.info}/WHEEL"])
        self.assertEqual(wheel.get_all("Tag"), [self.tag])
        self.assertEqual(wheel["Root-Is-Purelib"], "false")
        check_record(self.files, f"{self.info}/RECORD")

    def test_reject_modified_wheel(self):
        record = f"{self.info}/RECORD"
        with self.assertRaisesRegex(ValueError, "incorrect RECORD"):
            check_record({**self.files, f"{self.info}/WHEEL": b"changed"}, record)
        with self.assertRaisesRegex(ValueError, "every file"):
            check_record({**self.files, "extra": b""}, record)

    def test_native_paths(self):
        binary = self.files[f"{self.module}_bindings/{self.module}.pyd"]
        # Source locations can be concatenated with panic text. Avoid printing
        # any matching path in CI logs, including the build user's name.
        for pattern in (rb"[A-Za-z]:[\\/][^\x00-\x1f]{3}", rb"[A-Za-z]\0:\0[\\/]\0"):
            if re.search(pattern, binary):
                self.fail("absolute drive path in native wheel")


if __name__ == "__main__":
    unittest.main()
