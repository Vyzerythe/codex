"""Exercise package selection against real Windows junctions, never a live home."""
import ctypes
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import unittest
import uuid
from unittest.mock import patch
import maintain

SCRIPT = Path(__file__).with_name("maintain.py")
SCRATCH = Path(__file__).resolve().parents[2] / "scratch" / "todo-visible-tests"


class PackageSelection(unittest.TestCase):
    def setUp(self):
        self.home = SCRATCH / str(uuid.uuid4())
        self.home.mkdir(parents=True)

    def invoke(self, *args):
        return subprocess.run(
            [sys.executable, "-B", str(SCRIPT), "--home", str(self.home), *args],
            capture_output=True, text=True, timeout=15,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
        )

    def fixture(self):
        root = self.home / "packages" / "standalone"
        package = root / "releases" / "0.175.0-alpha.27+todo-visible.1-x86_64-pc-windows-msvc"
        files = {
            "bin/codex.exe": b"accepted CLI fixture",
            "bin/codex-code-mode-host.exe": b"matching host",
            "bin/codex-exec-server.exe": b"matching executor",
            "codex-path/rg.exe": b"matching search",
            "codex-resources/fixture.txt": b"matching resources",
        }
        for name, data in files.items():
            target = package / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
        metadata = {
            "layoutVersion": 1, "version": "0.175.0-alpha.27+todo-visible.1",
            "target": "x86_64-pc-windows-msvc", "variant": "codex",
            "entrypoint": "bin/codex.exe", "execServer": "bin/codex-exec-server.exe",
            "resourcesDir": "codex-resources", "pathDir": "codex-path",
        }
        (package / "codex-package.json").write_text(json.dumps(metadata), encoding="utf-8")
        digest = hashlib.sha256(files["bin/codex.exe"]).hexdigest()
        (package / "todo-visible-build.json").write_text(json.dumps({
            "kind": "local-source-build", "cli_sha256": digest,
        }), encoding="utf-8")
        self.junction(root / "current", package)
        return root, package, digest, files

    def junction(self, link, target):
        result = subprocess.run(
            ["cmd.exe", "/d", "/c", "mklink", "/J", str(link), str(target)],
            capture_output=True, text=True, creationflags=subprocess.CREATE_NO_WINDOW,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_missing_install_is_reported_without_claiming_qualification(self):
        result = self.invoke("status")
        self.assertEqual(result.returncode, 0, result.stderr)
        status = json.loads(result.stdout)
        self.assertEqual(status["client"]["state"], "missing")
        self.assertEqual(status["freshness"], "unknown: no tracked channel")
        self.assertFalse(status["pairing"]["qualified"])

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_protection_preserves_bytes_and_running_package_path(self):
        root, original, digest, files = self.fixture()
        result = self.invoke("protect", "--expected-sha256", digest,
                             "--expected-current", str(original))
        self.assertEqual(result.returncode, 0, result.stderr)
        selected = (root / "current").resolve()
        self.assertEqual(selected.parent, (root / "custom").resolve())
        for name, data in files.items():
            self.assertEqual((selected / name).read_bytes(), data)
            self.assertEqual((original / name).read_bytes(), data)
        status = json.loads(self.invoke("status").stdout)
        self.assertTrue(status["client"]["protected"])
        self.assertFalse(status["pairing"]["qualified"])
        # Repeated protection verifies the accepted package, rather than copying over it.
        again = self.invoke("protect", "--expected-sha256", digest)
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertEqual((root / "current").resolve(), selected)

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_wrong_identity_cannot_change_selection(self):
        root, original, _, _ = self.fixture()
        result = self.invoke("protect", "--expected-sha256", "0" * 64)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("identity mismatch", result.stderr)
        self.assertEqual((root / "current").resolve(), original.resolve())
        self.assertFalse((root / "custom").exists())

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_stock_installer_lock_prevents_selection(self):
        root, original, digest, _ = self.fixture()
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32,
                                      ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
        kernel.CreateFileW.restype = ctypes.c_void_p
        kernel.CloseHandle.argtypes = [ctypes.c_void_p]
        handle = kernel.CreateFileW(str(root / "install.lock"), 0xC0000000, 0, None, 4, 0x80, None)
        self.assertNotEqual(handle, ctypes.c_void_p(-1).value)
        try:
            result = self.invoke("--lock-timeout", "0.2", "protect", "--expected-sha256", digest)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("install lock", result.stderr)
            self.assertEqual((root / "current").resolve(), original.resolve())
        finally:
            kernel.CloseHandle(handle)

    def test_nonfinite_lock_timeout_is_rejected(self):
        result = self.invoke("--lock-timeout", "nan", "status")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("lock timeout", result.stderr)

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_matching_destination_junction_cannot_bypass_protection(self):
        root, original, digest, _ = self.fixture()
        custom = root / "custom"
        custom.mkdir()
        self.junction(custom / original.name, original)
        result = self.invoke("protect", "--expected-sha256", digest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("redirected", result.stderr)
        self.assertEqual((root / "current").resolve(), original.resolve())

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_receipt_failure_does_not_switch_and_old_interruption_is_recoverable(self):
        root, original, digest, _ = self.fixture()
        with patch.object(maintain, "new_json", side_effect=OSError("receipt unavailable")):
            with self.assertRaisesRegex(OSError, "receipt unavailable"):
                maintain.protect(self.home, digest, str(original), .2)
        self.assertEqual((root / "current").resolve(), original)
        destination = root / "custom" / original.name
        # Simulate the older ordering's interruption after switching, before receipt.
        maintain.retarget(root / "current", destination)
        maintain.protect(self.home, digest, str(destination), .2)
        receipts = list((root / "todo-visible-receipts").glob("*.json"))
        self.assertEqual(len(receipts), 1)
        self.assertEqual(maintain.read_json(receipts[0])["files"], maintain.inventory(original))

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_daemon_eligibility_requires_exact_native_marker_and_stable_leaf(self):
        _, original, _, _ = self.fixture()
        root = self.home / "packages/app-server-daemon"
        stable = root / "releases/1.2.3-x86_64-pc-windows-msvc"
        shutil.copytree(original, stable)
        self.junction(root / "current", stable)
        marker = root / "auto-update-version"
        marker.write_text(stable.name + "\n", encoding="utf-8")
        self.assertFalse(maintain.daemon_status(self.home)["auto_update"])
        marker.write_text(stable.name, encoding="utf-8")
        self.assertTrue(maintain.daemon_status(self.home)["auto_update"])

    def test_partial_json_is_not_published_as_an_acceptance_record(self):
        target = self.home / "receipts/accepted.json"
        def interrupted(value, stream, **kwargs):
            stream.write("{")
            raise OSError("interrupted serialization")
        with patch.object(maintain.json, "dump", side_effect=interrupted):
            with self.assertRaisesRegex(OSError, "interrupted serialization"):
                maintain.new_json(target, {"accepted": True})
        self.assertFalse(target.exists())
        maintain.new_json(target, {"accepted": True})
        with self.assertRaises(FileExistsError):
            maintain.new_json(target, {"accepted": False})
        self.assertTrue(maintain.read_json(target)["accepted"])


if __name__ == "__main__":
    unittest.main()
