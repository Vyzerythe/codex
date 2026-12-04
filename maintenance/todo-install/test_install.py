"""Discriminating artifact, selection, acquisition and drift checks on disposable data."""
import io
import json
import os
from pathlib import Path
import shutil
import sys
import unittest
from unittest.mock import patch
import urllib.request
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "todo-visible"))
import maintain as base
import test_maintain
import command
import github_artifact as acquisition
import pairing


class Installation(unittest.TestCase):
    def setUp(self):
        self.fixture = test_maintain.PackageSelection()
        self.fixture.setUp()
        self.home = self.fixture.home
        self.root, self.original, self.digest, _ = self.fixture.fixture()
        self.artifact = self.home / "artifact"
        shutil.copytree(self.original, self.artifact / "package")
        for folder in ("logs", "probes"):
            (self.artifact / folder).mkdir()
            (self.artifact / folder / "evidence.txt").write_text("synthetic evidence", encoding="utf-8")
        scenarios = {name: "ok" for name in base.read_json(command.VISIBLE / "scenarios.json")}
        controls = [{"control": name, "accepted": True, "exit_code": 0,
                     "scenarios": scenarios.copy()} for name in ("unpatched", "patched", "uncollapsed", "patched")]
        controls[0]["exit_code"] = 101
        controls[0]["scenarios"]["todo_visibility_native_steps_and_statuses"] = "FAILED"
        controls[2]["exit_code"] = 101
        controls[2]["scenarios"]["todo_visibility_ordinary_tools_stay_collapsed"] = "FAILED"
        self.record = {"schema": 1, "kind": "render-qualified", "requirement": command.REQUIREMENT,
            "repository": acquisition.REPO, "control_commit": "a" * 40, "upstream_version": "0.175.0-alpha.27",
            "controls": controls, "files": base.inventory(self.artifact / "package"),
            "logs": base.inventory(self.artifact / "logs"), "probes": base.inventory(self.artifact / "probes")}
        self.manifest = self.artifact / "qualification.json"
        base.new_json(self.manifest, self.record)
        self.sha = base.sha256(self.manifest)

    def verified(self):
        return command.verified_artifact(self.artifact, self.sha, "a" * 40, "0.175.0-alpha.27")

    def install(self, previous=None):
        return command.install_artifact(self.home, self.artifact, self.sha, "a" * 40,
            "0.175.0-alpha.27", previous or self.original, 0.2)

    def test_corruption_missing_evidence_and_wrong_run_revision_refused(self):
        self.verified()
        with self.assertRaisesRegex(ValueError, "metadata"):
            command.verified_artifact(self.artifact, self.sha, "b" * 40, "0.175.0-alpha.27")
        (self.artifact / "logs/evidence.txt").write_text("corrupt", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "hashes"):
            self.verified()
        self.assertEqual((self.root / "current").resolve(), self.original)

    def test_incomplete_scenario_cannot_pass(self):
        self.record["controls"][1]["scenarios"].popitem()
        self.manifest.write_text(json.dumps(self.record), encoding="utf-8")
        self.sha = base.sha256(self.manifest)
        with self.assertRaisesRegex(ValueError, "scenario evidence"):
            self.verified()

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_native_failure_and_stale_selection_keep_original(self):
        with patch.object(command, "native_package_check", side_effect=ValueError("native failure")):
            with self.assertRaisesRegex(ValueError, "native failure"):
                self.install()
        self.assertEqual((self.root / "current").resolve(), self.original)
        with patch.object(command, "native_package_check") as check:
            with self.assertRaisesRegex(ValueError, "changed since"):
                self.install(self.artifact / "package")
            check.assert_not_called()
        self.assertEqual((self.root / "current").resolve(), self.original)

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_exact_selection_receipt_integrity_and_manual_reselection(self):
        with patch.object(command, "native_package_check", return_value={"synthetic": True}) as check:
            status = self.install()
            check.assert_called_once()
        selected = Path(status["client"]["selected"])
        self.assertTrue(status["client"]["protected"])
        self.assertEqual(status["client"]["integrity"], "verified")
        self.assertFalse(status["pairing"]["qualified"])
        self.assertTrue(self.original.exists())
        (selected / "codex-resources/fixture.txt").write_text("changed", encoding="utf-8")
        self.assertEqual(command.status(self.home)["client"]["integrity"], "unqualified")
        with self.assertRaisesRegex(ValueError, "intact"):
            command.select_retained(self.home, selected, selected, .2)

    @unittest.skipUnless(os.name == "nt", "Windows junction selection")
    def test_matching_destination_junction_is_not_eligible(self):
        custom = self.root / "custom"
        custom.mkdir()
        self.fixture.junction(custom / self.original.name, self.original)
        with self.assertRaisesRegex(ValueError, "redirected"):
            self.install()
        self.assertEqual((self.root / "current").resolve(), self.original)

    def test_pairing_receipt_invalidates_on_configuration_and_daemon_drift(self):
        proof = self.home / "pair.json"
        frame = proof.with_suffix(".frame.txt")
        base.new_json(proof, {"synthetic": True})
        frame.write_text("synthetic frame", encoding="utf-8")
        original = pairing.inputs(self.home)
        receipt = {"kind": "connected-plan-rendered", "inputs": original, "server_version": "synthetic",
            "checked_at_ns": 1, "evidence": str(proof), "evidence_sha256": base.sha256(proof),
            "frame_sha256": base.sha256(frame)}
        base.new_json(self.root / "todo-visible-pairings/1.json", receipt)
        self.assertTrue(pairing.state(self.home)["qualified"])
        for changed in ({**original, "configuration_sha256": "changed"},
                        {**original, "daemon": {"identity": "changed"}}):
            with patch.object(pairing, "inputs", return_value=changed):
                self.assertFalse(pairing.state(self.home)["qualified"])


class Acquisition(unittest.TestCase):
    def test_redirect_never_forwards_github_auth_to_storage(self):
        request = urllib.request.Request("https://api.github.com/file", headers={"Authorization": "secret"})
        result = acquisition.SafeRedirect().redirect_request(request, None, 302, "", {}, "https://storage.example/file")
        self.assertIsNone(result.get_header("Authorization"))
        with self.assertRaisesRegex(ValueError, "HTTPS"):
            acquisition.SafeRedirect().redirect_request(request, None, 302, "", {}, "http://storage.example/file")

    def test_failed_foreign_and_wrong_workflow_runs_are_rejected(self):
        run = {"repository": {"full_name": acquisition.REPO}, "head_repository": {"full_name": acquisition.REPO},
            "path": acquisition.WORKFLOW, "event": "push", "head_branch": "feature/todo-preservation",
            "status": "completed", "conclusion": "success"}
        acquisition.verify_run(run)
        for change in ({"conclusion": "failure"}, {"head_branch": "main"}, {"path": "other.yml"},
                       {"head_repository": {"full_name": "foreign/repo"}}):
            with self.assertRaises(ValueError):
                acquisition.verify_run({**run, **change})

    def test_zip_rejects_escape_ads_device_and_case_collisions(self):
        for names in (["../escape"], ["C:/escape"], ["file:stream"], ["CON.txt"], ["name."], ["A", "a"]):
            fixture = test_maintain.PackageSelection()
            fixture.setUp()
            archive = io.BytesIO()
            with zipfile.ZipFile(archive, "w") as bundle:
                for name in names:
                    bundle.writestr(name, b"synthetic")
            archive.seek(0)
            with self.assertRaisesRegex(ValueError, "unsafe|duplicate"):
                acquisition.extract_archive(archive, fixture.home / "extracted")


if __name__ == "__main__":
    unittest.main()
