"""Build dispatch identity, controller trust and duplicate-request boundaries."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "todo-visible"))
import maintain as base
import prepare
import github_artifact


class BuildRequests(unittest.TestCase):
    def setUp(self):
        scratch = Path(__file__).resolve().parents[2] / "scratch/prepare-checks"
        scratch.mkdir(parents=True, exist_ok=True)
        home = tempfile.TemporaryDirectory(dir=scratch)
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)
        self.calls = []
        for target, result in (("control_commit", "a" * 40),):
            mocked = patch.object(prepare.contract, target, return_value=result)
            mocked.start()
            self.addCleanup(mocked.stop)
        for target, result in (("credential", "synthetic-test-token"), ("upstream_commit", "b" * 40)):
            mocked = patch.object(prepare, target, return_value=result)
            mocked.start()
            self.addCleanup(mocked.stop)

    def api(self, path, _token, **kwargs):
        self.calls.append((path, kwargs))
        if kwargs.get("method") == "POST":
            return None
        return {"object": {"type": "commit", "sha": "a" * 40}}

    def test_one_correlated_dispatch_is_reconciled_without_duplicate_publication(self):
        with patch.object(prepare, "api", side_effect=self.api), \
             patch.object(prepare, "candidate_status", side_effect=lambda request: request):
            first = prepare.prepare(self.home, "0.175.0-alpha.27")
            second = prepare.prepare(self.home, "0.175.0-alpha.27")
            self.assertEqual(first["request_id"], second["request_id"])
            posts = [call for call in self.calls if call[1].get("method") == "POST"]
            self.assertEqual(len(posts), 1)
            data = posts[0][1]["data"]
            self.assertEqual(data["ref"], "feature/todo-preservation")
            self.assertEqual(data["inputs"], {"requested_version": first["requested_version"], "request_id": first["request_id"]})
            files = list((self.home / "packages/standalone/todo-visible-requests").glob("*.json"))
            self.assertEqual(len(files), 1)
            self.assertEqual(base.read_json(files[0])["upstream_commit"], "b" * 40)
            retried = prepare.prepare(self.home, "0.175.0-alpha.27", retry=True)
            self.assertNotEqual(retried["request_id"], first["request_id"])

    def test_lost_dispatch_reply_retains_request_for_reconciliation(self):
        def ambiguous(path, token, **kwargs):
            if kwargs.get("method") == "POST":
                raise TimeoutError("synthetic lost acknowledgement")
            return self.api(path, token, **kwargs)
        with patch.object(prepare, "api", side_effect=ambiguous), \
             patch.object(prepare, "candidate_status", side_effect=lambda request: request):
            with self.assertRaises(TimeoutError):
                prepare.prepare(self.home, "0.175.0-alpha.27")
            # Repeating the normal command must poll the persisted identity,
            # not submit a second potentially accepted request.
            recovered = prepare.prepare(self.home, "0.175.0-alpha.27")
            self.assertEqual(recovered["state"], "dispatch requested (not qualified)")

    def test_changed_controller_and_invalid_version_cannot_dispatch(self):
        with patch.object(prepare, "api", return_value={"object": {"type": "commit", "sha": "c" * 40}}) as api:
            with self.assertRaisesRegex(ValueError, "controller differs"):
                prepare.prepare(self.home, "0.175.0-alpha.27")
            self.assertEqual(api.call_count, 1)
            with self.assertRaisesRegex(ValueError, "exact upstream"):
                prepare.prepare(self.home, "../invalid")
            self.assertEqual(api.call_count, 1)
        self.assertFalse((self.home / "packages/standalone/current").exists())

    def test_status_cannot_confuse_two_versions_built_from_the_same_controller(self):
        request = {"branch": "feature/todo-preservation", "control_commit": "a" * 40,
                   "request_id": "owned", "run_name": "Todo candidate 1.2.3 / owned"}
        runs = [{"id": 1, "head_sha": "a" * 40, "path": github_artifact.WORKFLOW,
                 "display_title": request["run_name"], "status": "completed", "conclusion": "success"},
                {"id": 2, "head_sha": "a" * 40, "path": github_artifact.WORKFLOW,
                 "display_title": "Todo candidate 1.2.4 / unrelated", "status": "completed", "conclusion": "failure"}]
        with patch.object(github_artifact, "credential", return_value="synthetic"), \
             patch.object(github_artifact, "api", return_value={"workflow_runs": runs}):
            result = github_artifact.candidate_status(request)
        self.assertEqual(result["run_id"], 1)
        self.assertEqual(result["state"], "workflow passed; package verification pending")


if __name__ == "__main__":
    unittest.main()
