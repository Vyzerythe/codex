"""Cargo's implicit path members must be stamped without changing registry pins."""
import os
from pathlib import Path
import tomllib
import unittest
import uuid

from build import normalize_workspace_lock
from contract import source_digest
from maintain import sha256


class BuildInputs(unittest.TestCase):
    def test_source_checkout_newlines_do_not_weaken_binary_hashes(self):
        root = Path(__file__).resolve().parents[2] / "scratch/todo-visible-tests" / uuid.uuid4().hex
        root.mkdir(parents=True)
        lf, crlf = root / "lf.txt", root / "crlf.txt"
        lf.write_bytes(b"source\nline\n")
        crlf.write_bytes(b"source\r\nline\r\n")
        self.assertEqual(source_digest(lf), source_digest(crlf))
        self.assertNotEqual(sha256(lf), sha256(crlf))

    def test_implicit_path_member_is_normalized_with_explicit_member(self):
        source = Path(__file__).resolve().parents[2] / "scratch/todo-visible-tests" / uuid.uuid4().hex
        cargo = source / "codex-rs"
        for name in ("main", "helper"):
            (cargo / name / "src").mkdir(parents=True)
            (cargo / name / "src/lib.rs").write_text("", encoding="utf-8")
            manifest = f'[package]\nname="{name}"\nversion.workspace=true\nedition="2024"\n'
            if name == "main":
                manifest += '[dependencies]\nhelper={path="../helper"}\n'
            (cargo / name / "Cargo.toml").write_text(manifest, encoding="utf-8")
        (cargo / "Cargo.toml").write_text(
            '[workspace]\nmembers=["main"]\nresolver="3"\n[workspace.package]\nversion="2.3.4"\n',
            encoding="utf-8")
        external = ('[[package]]\nname = "pinned-external"\nversion = "1.2.3"\n'
                    'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                    'checksum = "' + 'a' * 64 + '"\n')
        (cargo / "Cargo.lock").write_text(
            'version = 4\n[[package]]\nname = "main"\nversion = "0.0.0"\ndependencies = ["helper"]\n'
            '[[package]]\nname = "helper"\nversion = "0.0.0"\n' + external, encoding="utf-8")
        result = normalize_workspace_lock(source)
        packages = {p["name"]: p for p in tomllib.loads((cargo / "Cargo.lock").read_text())["package"]}
        self.assertEqual(packages["main"]["version"], "2.3.4")
        self.assertEqual(packages["helper"]["version"], "2.3.4")
        self.assertEqual(result["workspace_versions_normalized"], 2)
        self.assertIn(external, (cargo / "Cargo.lock").read_text())


if __name__ == "__main__":
    unittest.main()
