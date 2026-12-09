"""Local producer and evidence-consumer refusals on real files, archives, folders and processes.

Each refusal sits beside an accepted control built from the same fixture, so a check
that refuses everything fails too. None of this proves a real build compiles or passes.
"""
from collections import namedtuple
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import time
import unittest
import uuid
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "todo-visible"))
import maintain as base
import contract
import continuity
import local_build

SCRATCH = Path(__file__).resolve().parents[2] / "scratch" / "lb"
Usage = namedtuple("Usage", "total used free")


def scratch():
    path = SCRATCH / uuid.uuid4().hex[:8]
    path.mkdir(parents=True)
    return path


def junction(link, target):
    result = subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", str(link), str(target)],
                            capture_output=True, text=True, creationflags=subprocess.CREATE_NO_WINDOW)
    if result.returncode:
        raise RuntimeError(result.stdout + result.stderr)


class Confinement(unittest.TestCase):
    def setUp(self):
        self.t = scratch()
        self.base = self.t / "b"
        self.base.mkdir()
        self.source = self.t / "src"
        self.home = self.t / "home"
        self.source.mkdir()
        self.home.mkdir()
        # Path budget is tested separately and exactly; this disposable folder is deeper.
        limit = patch.object(local_build, "MAX_SOURCE_PREFIX", 10_000)
        limit.start()
        self.addCleanup(limit.stop)

    def confine(self, root, cache):
        return local_build.confine(root, cache, self.base, self.source, self.home)

    def test_confined_new_output_and_cache_are_accepted(self):
        root, cache = self.confine(self.base / "r" / "x", self.base / "cache")
        self.assertEqual(root, self.base / "r" / "x")
        self.assertEqual(cache, self.base / "cache")

    def test_output_outside_the_approved_base_is_refused(self):
        with self.assertRaisesRegex(ValueError, "inside"):
            self.confine(self.t / "elsewhere" / "x", self.base / "cache")
        with self.assertRaisesRegex(ValueError, "inside"):
            self.confine(self.base / "x", self.t / "cache")

    @unittest.skipUnless(os.name == "nt", "Windows junction")
    def test_output_behind_a_junction_ancestor_is_refused(self):
        outside = self.t / "outside"
        outside.mkdir()
        junction(self.base / "j", outside)
        with self.assertRaisesRegex(ValueError, "redirected"):
            self.confine(self.base / "j" / "x", self.base / "cache")
        with self.assertRaisesRegex(ValueError, "redirected"):
            self.confine(self.base / "x", self.base / "j" / "cache")

    def test_output_and_cache_cannot_contain_each_other(self):
        with self.assertRaisesRegex(ValueError, "contain"):
            self.confine(self.base / "x", self.base / "x" / "cache")
        with self.assertRaisesRegex(ValueError, "contain"):
            self.confine(self.base / "cache" / "x", self.base / "cache")

    def test_overlap_with_source_or_codex_home_is_refused(self):
        source = local_build.confine
        with self.assertRaisesRegex(ValueError, "source checkout"):
            source(self.base / "x", self.base / "cache", self.base, self.base / "x" / "inner", self.home)
        with self.assertRaisesRegex(ValueError, "Codex home"):
            source(self.base / "x", self.base / "cache", self.base, self.source, self.base / "cache")

    def test_existing_output_is_refused(self):
        (self.base / "x").mkdir()
        with self.assertRaisesRegex(ValueError, "must be new"):
            self.confine(self.base / "x", self.base / "cache")


class CargoHome(unittest.TestCase):
    def setUp(self):
        self.t = scratch()

    def confine(self, cargo_home):
        return local_build.confine_cargo_home(cargo_home, self.t / "root", self.t / "cache",
                                              self.t / "src", self.t / "home")

    def test_chosen_short_cargo_home_is_accepted(self):
        self.assertEqual(self.confine(Path(r"D:\c")), Path(r"D:\c"))

    def test_budget_boundary_is_exact(self):
        # Measured on the real checkout: cargo home D:\c gives a 53-character prefix
        # (4 + 49) and the deepest file is 199, so 11 + 49 + 199 = 259 fits; 12 does not.
        self.assertEqual(len(str(self.confine(Path("D:\\" + "a" * 8)))), 11)
        with self.assertRaisesRegex(ValueError, "exceeds 11"):
            self.confine(Path("D:\\" + "a" * 9))
        with self.assertRaisesRegex(ValueError, "exceeds"):
            self.confine(Path(r"D:\codex-builds\h"))

    def test_cargo_home_containing_owned_folders_is_refused(self):
        drive = Path(self.t.anchor)
        with self.assertRaisesRegex(ValueError, "overlap"):
            self.confine(drive)


class SourcePrefix(unittest.TestCase):
    def test_prefix_budget_boundary_is_exact(self):
        # root + "\build\source" + trailing separator: 3 + n + 13 + 1 characters.
        self.assertTrue(local_build.source_prefix_fits(Path("D:\\" + "a" * 49)))
        self.assertFalse(local_build.source_prefix_fits(Path("D:\\" + "a" * 50)))
        self.assertTrue(local_build.source_prefix_fits(Path(r"D:\codex-builds\r\0123abcd")))


class Request(unittest.TestCase):
    def setUp(self):
        self.t = scratch()
        self.commit = "a" * 40
        self.row = {"schema": 1, "kind": "local-codex-build-request", "build_id": "b" * 32,
                    "control_commit": self.commit, "version": "0.175.0", "upstream_commit": "c" * 40,
                    "gate_inputs": contract.gate_inputs(), "ownership_inputs": contract.ownership_inputs(),
                    "controller_sha256": "d" * 64, "compiler": "rustc 1.99.1", "msvc_setup_sha256": "e" * 64,
                    "output": r"D:\codex-builds\r\x\build", "cache": r"D:\codex-builds\cache",
                    "cargo_home": r"D:\c", "jobs": 8, "started_at_ns": 1, "free_bytes": 1}

    def write(self, row):
        path = self.t / (uuid.uuid4().hex + ".json")
        path.write_text(json.dumps(row), encoding="utf-8")
        return path, hashlib.sha256(path.read_bytes()).hexdigest()

    def test_exact_pinned_request_is_accepted(self):
        path, digest = self.write(self.row)
        self.assertEqual(local_build.verify_request(path, digest, self.commit)["jobs"], 8)

    def test_request_changed_after_pinning_is_refused(self):
        path, digest = self.write(self.row)
        path.write_text(json.dumps({**self.row, "jobs": 16}), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "identity differs"):
            local_build.verify_request(path, digest, self.commit)

    def test_unpinned_digest_is_refused(self):
        path, _ = self.write(self.row)
        for unpinned in (None, "", "not-a-digest"):
            with self.assertRaisesRegex(ValueError, "not pinned"):
                local_build.verify_request(path, unpinned, self.commit)

    def test_inconsistent_requests_are_refused(self):
        changes = [{"control_commit": "f" * 40}, {"upstream_commit": "short"}, {"jobs": 0},
                   {"jobs": 33}, {"jobs": True}, {"output": "relative\\build"}, {"kind": "remote"},
                   {"cargo_home": r"D:\codex-builds\h"}, {"cargo_home": "c"},
                   {"gate_inputs": {**self.row["gate_inputs"], "builder": "0" * 64}},
                   {"unexpected": 1}]
        for change in changes:
            path, digest = self.write({**self.row, **change})
            with self.subTest(change=list(change)):
                with self.assertRaisesRegex(ValueError, "does not match"):
                    local_build.verify_request(path, digest, self.commit)
        missing = dict(self.row)
        missing.pop("upstream_commit")
        path, digest = self.write(missing)
        with self.assertRaisesRegex(ValueError, "does not match"):
            local_build.verify_request(path, digest, self.commit)


class Watchdog(unittest.TestCase):
    def setUp(self):
        self.t = scratch()

    def test_free_space_floor_stops_the_owned_build_quickly(self):
        started = time.monotonic()
        with patch.object(local_build.shutil, "disk_usage", return_value=Usage(100, 99, 1)):
            with self.assertRaisesRegex(RuntimeError, "floor"):
                local_build.run_watched([sys.executable, "-c", "import time; time.sleep(120)"],
                                        self.t, os.environ.copy(), self.t / "build.log", self.t,
                                        floor=10, interval=0.2)
        self.assertLess(time.monotonic() - started, 60)
        self.assertTrue((self.t / "build.log").is_file())

    def test_completed_and_failed_builds_are_distinguished(self):
        plenty = Usage(10 ** 12, 0, 10 ** 12)
        with patch.object(local_build.shutil, "disk_usage", return_value=plenty):
            local_build.run_watched([sys.executable, "-c", "print('ok')"], self.t, os.environ.copy(),
                                    self.t / "ok.log", self.t, floor=10, interval=0.2)
            with self.assertRaisesRegex(RuntimeError, "exited 3"):
                local_build.run_watched([sys.executable, "-c", "raise SystemExit(3)"], self.t,
                                        os.environ.copy(), self.t / "fail.log", self.t, floor=10, interval=0.2)
        self.assertIn("ok", (self.t / "ok.log").read_text())

    @unittest.skipUnless(os.name == "nt", "Windows priority class")
    def test_owned_build_runs_below_normal_priority(self):
        probe = ("import ctypes; k=ctypes.windll.kernel32; "
                 "k.GetCurrentProcess.restype=ctypes.c_void_p; k.GetPriorityClass.argtypes=[ctypes.c_void_p]; "
                 "print(k.GetPriorityClass(k.GetCurrentProcess()))")
        local_build.run_watched([sys.executable, "-c", probe], self.t, os.environ.copy(),
                                self.t / "priority.log", self.t, floor=0, interval=0.2)
        self.assertEqual(int((self.t / "priority.log").read_text().strip()), 0x4000)


class Attempts(unittest.TestCase):
    def test_retries_use_new_directories_and_keep_earlier_attempts(self):
        root = scratch()
        self.assertEqual(local_build.attempt_directory(root), root / "qualified")
        (root / "qualified").mkdir()
        self.assertEqual(local_build.attempt_directory(root), root / "qualified-2")
        (root / "qualified-2").mkdir()
        self.assertEqual(local_build.attempt_directory(root), root / "qualified-3")


def official_archive(path, members):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, "w:gz") as bundle:
        for name, data in members:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            bundle.addfile(info, io.BytesIO(data))


class StockPeers(unittest.TestCase):
    HISTORICAL = b"historical stock executable bytes"
    CURRENT = b"current stock executable bytes"

    def setUp(self):
        self.d = scratch()
        self.target = base.read_json(contract.ROOT / "maintenance/todo-visible/target.json")
        name = continuity.OFFICIAL_ARCHIVE
        official_archive(self.d / "historical-stock-inputs" / name, [("./bin/codex.exe", self.HISTORICAL)])
        official_archive(self.d / "stock-inputs" / name, [("./bin/codex.exe", self.CURRENT)])
        self.record = {"upstream_version": "0.175.0", "historical_stock_inputs": {
            "archive_sha256": base.sha256(self.d / "historical-stock-inputs" / name)}}
        self.provenance = {"official_inputs": {"archive_sha256": base.sha256(self.d / "stock-inputs" / name)}}
        # Independent expectation: hashes of the literal executable bytes placed in each archive.
        self.peers = {"custom": "c" * 64, "stock": hashlib.sha256(self.HISTORICAL).hexdigest(),
                      "current-stock": hashlib.sha256(self.CURRENT).hexdigest()}

    def verify(self, record=None, provenance=None, peers=None):
        continuity.verify_stock_peers(self.d, record or self.record, provenance or self.provenance,
                                      peers or self.peers)

    def test_newer_candidate_with_anchored_matrix_is_accepted(self):
        self.verify()

    def test_newer_candidate_without_current_stock_is_refused(self):
        peers = {k: v for k, v in self.peers.items() if k != "current-stock"}
        with self.assertRaisesRegex(ValueError, "required matrix"):
            self.verify(peers=peers)

    def test_target_candidate_requires_exactly_custom_and_stock(self):
        record = {"upstream_version": self.target["upstream_version"],
                  "historical_stock_inputs": self.provenance["official_inputs"]}
        peers = {"custom": "c" * 64, "stock": self.peers["current-stock"]}
        self.verify(record=record, peers=peers)
        with self.assertRaisesRegex(ValueError, "required matrix"):
            self.verify(record=record, peers={**peers, "current-stock": self.peers["current-stock"]})

    def test_peer_hash_not_from_its_archive_is_refused(self):
        with self.assertRaisesRegex(ValueError, "anchored official executable"):
            self.verify(peers={**self.peers, "stock": self.peers["current-stock"]})

    def test_archive_differing_from_its_anchor_is_refused(self):
        with self.assertRaisesRegex(ValueError, "differs from its anchor"):
            self.verify(provenance={"official_inputs": {"archive_sha256": "0" * 64}})

    def test_ambiguous_or_missing_executable_member_is_refused(self):
        name = continuity.OFFICIAL_ARCHIVE
        for members in ([("./bin/codex.exe", self.CURRENT), ("bin/codex.exe", self.CURRENT)],
                        [("./bin/other.exe", self.CURRENT)]):
            path = self.d / "stock-inputs" / name
            path.unlink()
            official_archive(path, members)
            provenance = {"official_inputs": {"archive_sha256": base.sha256(path)}}
            with self.subTest(members=[m[0] for m in members]):
                with self.assertRaisesRegex(ValueError, "missing or ambiguous"):
                    self.verify(provenance=provenance)


class Producer(unittest.TestCase):
    LOCAL = {"kind": "local", "build_id": "b" * 32, "request_sha256": "a" * 64}

    def test_known_producers_are_accepted(self):
        self.assertEqual(continuity.producer_kind({"producer": self.LOCAL, "run_id": None}), "local")
        self.assertEqual(continuity.producer_kind({"run_id": 123}), "remote")
        self.assertEqual(continuity.producer_kind({"run_id": "123"}), "remote")

    def test_unknown_or_inconsistent_producers_are_refused(self):
        for record in ({"producer": {**self.LOCAL, "kind": "ci"}, "run_id": None},
                       {"producer": self.LOCAL, "run_id": 123},
                       {"producer": {**self.LOCAL, "request_sha256": "short"}, "run_id": None},
                       {"producer": "local", "run_id": None},
                       {"run_id": None}):
            with self.subTest(record=record):
                with self.assertRaises(ValueError):
                    continuity.producer_kind(record)


if __name__ == "__main__":
    unittest.main()
