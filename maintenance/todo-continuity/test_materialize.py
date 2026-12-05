"""Exercise the real Git materialization boundary with independent source trees."""
from pathlib import Path
import subprocess
import unittest
import uuid

from materialize import apply_native_feature, git

ROOT = Path(__file__).resolve().parents[2]


def commit(root, message):
    git(root, "-c", "user.name=Todo fixture", "-c", "user.email=todo-fixture@example.invalid",
        "commit", "-m", message)
    return git(root, "rev-parse", "HEAD").decode().strip()


class Materialization(unittest.TestCase):
    def fixture(self):
        home = ROOT / "scratch/todo-materialization-tests" / uuid.uuid4().hex
        control, source, output = home / "control", home / "source", home / "output"
        control.mkdir(parents=True)
        output.mkdir()
        git(control, "init")
        native = control / "codex-rs"
        native.mkdir()
        for name in ("capture.rs", "context.rs", "backend.rs", "ui.rs"):
            (native / name).write_text("before\n", encoding="utf-8")
        git(control, "add", "--", "codex-rs")
        base = commit(control, "fixture baseline")
        git(home, "clone", "--no-hardlinks", control, source)
        for name in ("capture.rs", "context.rs", "backend.rs", "ui.rs"):
            (native / name).write_text("after\n", encoding="utf-8")
        (native / "history.rs").write_text("new history reader\n", encoding="utf-8")
        git(control, "add", "--", "codex-rs")
        commit(control, "complete fixture feature")
        return control, source, output, base

    def test_materializes_every_committed_native_component_including_new_files(self):
        control, source, output, base = self.fixture()
        receipt = apply_native_feature(control, source, output, base)
        expected = {"codex-rs/" + name for name in ("capture.rs", "context.rs", "backend.rs", "ui.rs", "history.rs")}
        self.assertEqual(set(receipt["native_files"]), expected)
        for name in expected:
            self.assertEqual((source / name).read_bytes(), (control / name).read_bytes())
        self.assertEqual(receipt["control_commit"], git(control, "rev-parse", "HEAD").decode().strip())
        self.assertEqual(len(receipt["patch_sha256"]), 64)

    def test_dirty_controller_cannot_be_misrepresented_as_its_commit(self):
        control, source, output, base = self.fixture()
        (control / "codex-rs/capture.rs").write_text("uncommitted\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "committed revision"):
            apply_native_feature(control, source, output, base)
        self.assertEqual((source / "codex-rs/capture.rs").read_text(), "before\n")

    def test_conflicting_upstream_rejects_without_partially_applying_other_components(self):
        control, source, output, base = self.fixture()
        (source / "codex-rs/backend.rs").write_text("incompatible upstream\n", encoding="utf-8")
        with self.assertRaises(subprocess.CalledProcessError):
            apply_native_feature(control, source, output, base)
        self.assertEqual((source / "codex-rs/backend.rs").read_text(), "incompatible upstream\n")
        self.assertEqual((source / "codex-rs/capture.rs").read_text(), "before\n")
        self.assertFalse((source / "codex-rs/history.rs").exists())


if __name__ == "__main__":
    unittest.main()
