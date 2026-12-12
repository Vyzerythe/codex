"""Discriminating unit tests for maintenance/display-only/package.py."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import package as pkg  # noqa: E402


class CheckTestOutput(unittest.TestCase):
    def test_footer_requires_timeout_and_recovery_coverage(self):
        cases = ("hung_read_is_not_retried_while_outstanding",
                 "timeouts_retry_after_late_replies_during_backoff",
                 "transport_error_stops_immediately")
        lines = [f"test chatwidget::statusline_reader::tests::statusline_{case} ... ok" for case in cases]
        self.assertTrue(pkg.check_test_output("footer", 0, "\n".join(lines))["accepted"])
        for invalid in [lines[1:], lines[:-1], lines + ["test other ... FAILED"]]:
            with self.assertRaises(ValueError):
                pkg.check_test_output("footer", 0, "\n".join(invalid))

    def test_pinned_plan_requires_all_named_checks_and_success(self):
        cases = ("live_replacement", "lifecycle", "window", "space", "background")
        lines = [f"test chatwidget::tests::pinned_plan::pinned_plan_{case} ... ok" for case in cases]
        lines.insert(0, "test app::tests::pinned_plan_first_child_selection ... ok")
        check = lambda rows, code=0: pkg.check_test_output("pinned-plan", code, "\n".join(rows))
        self.assertTrue(check(lines)["accepted"])
        with self.assertRaises(ValueError):
            check(lines, 101)
        for invalid in [[], lines[1:], lines[:-1], lines[:-1] + [lines[0]],
                        lines[:-1] + [lines[-1].replace("background", "unrelated")],
                        lines + ["test other::pinned_plan_extra ... FAILED"]]:
            with self.assertRaises(ValueError):
                check(invalid)

    def test_todo_positive_requires_7_ok_and_zero_exit(self):
        lines = "\n".join(f"test transcript_view::todo_visibility_tests::todo_visibility_case_{i} ... ok" for i in range(7))
        self.assertTrue(pkg.check_test_output("todo-positive", 0, lines)["accepted"])
        with self.assertRaises(ValueError):
            pkg.check_test_output("todo-positive", 1, lines)
        with self.assertRaises(ValueError):
            pkg.check_test_output("todo-positive", 0, "\n".join(lines.splitlines()[:6]))

    def test_todo_negative_control_requires_specific_failure_and_nonzero_exit(self):
        good_neg = (
            "test transcript_view::todo_visibility_tests::todo_visibility_native_steps_and_statuses ... ok\n"
            "test transcript_view::todo_visibility_tests::todo_visibility_ordinary_tools_stay_collapsed ... FAILED\n"
        )
        self.assertTrue(pkg.check_test_output("todo-negative", 101, good_neg)["control_failed_as_expected"])
        # All-green negative control MUST fail closed!
        all_ok = good_neg.replace("FAILED", "ok")
        with self.assertRaises(ValueError):
            pkg.check_test_output("todo-negative", 0, all_ok)
        # Failing the wrong test MUST fail closed!
        wrong_fail = (
            "test transcript_view::todo_visibility_tests::todo_visibility_native_steps_and_statuses ... FAILED\n"
            "test transcript_view::todo_visibility_tests::todo_visibility_ordinary_tools_stay_collapsed ... ok\n"
        )
        with self.assertRaises(ValueError):
            pkg.check_test_output("todo-negative", 101, wrong_fail)

    def test_quiet_handoff_and_audit_exact_counts(self):
        hf = "\n".join(f"test history_cell::tests::quiet_handoff_case_{i} ... ok" for i in range(5))
        au = "\n".join(f"test history_cell::hook_instructions::tests::quiet_hook_audit_case_{i} ... ok" for i in range(2))
        self.assertEqual(pkg.check_test_output("quiet-handoff", 0, hf)["count"], 5)
        self.assertEqual(pkg.check_test_output("quiet-audit", 0, au)["count"], 2)
        with self.assertRaises(ValueError):
            pkg.check_test_output("quiet-audit", 0, au.splitlines()[0])


class AssembleAndBoundary(unittest.TestCase):
    def test_assemble_replaces_only_cli_and_reconciles_voice_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            official = root / "official"
            (official / "bin").mkdir(parents=True)
            (official / "codex-resources" / "voice").mkdir(parents=True)
            stock_cli = official / "bin" / "codex.exe"
            stock_cli.write_bytes(b"stock-codex-bytes")
            helper = official / "bin" / "codex-exec-server.exe"
            helper.write_bytes(b"stock-helper-bytes")
            (official / "codex-package.json").write_text(
                json.dumps({"version": "0.177.1", "entrypoint": "bin/codex.exe", "execServer": "bin/codex-exec-server.exe"}),
                encoding="utf-8",
            )
            (official / "codex-resources" / "voice" / "manifest.json").write_text(
                json.dumps({"schemaVersion": 1, "sha256": {"bin/codex.exe": pkg.sha256_file(stock_cli)}}),
                encoding="utf-8",
            )
            custom_cli = root / "custom-codex.exe"
            custom_cli.write_bytes(b"custom-display-only-bytes")
            receipt = pkg.assemble_package(
                version="0.177.1", commit="abcdef1234567890", binary=custom_cli,
                output_dir=root / "out", official_dir=official, skip_smoke=True,
            )
            pkg_dir = root / "out" / f"0.177.1+display-only.abcdef123456-{pkg.TARGET}"
            self.assertEqual((pkg_dir / "bin" / "codex.exe").read_bytes(), b"custom-display-only-bytes")
            self.assertEqual((pkg_dir / "bin" / "codex-exec-server.exe").read_bytes(), b"stock-helper-bytes")
            meta = json.loads((pkg_dir / "codex-package.json").read_text(encoding="utf-8"))
            self.assertEqual(meta["version"], "0.177.1+display-only.abcdef123456")
            vm = json.loads((pkg_dir / "codex-resources" / "voice" / "manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(vm["sha256"]["bin/codex.exe"], pkg.sha256_file(custom_cli))
            self.assertEqual(receipt["upstreamCliSha256"], pkg.sha256_file(stock_cli))
            self.assertTrue(receipt["voiceManifestReconciled"])
            self.assertTrue((root / "out" / receipt["archiveName"]).is_file())

    def test_assemble_fails_closed_on_unrecognized_voice_manifest_shape(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            official = root / "official"
            (official / "bin").mkdir(parents=True)
            (official / "codex-resources" / "voice").mkdir(parents=True)
            (official / "bin" / "codex.exe").write_bytes(b"stock")
            (official / "codex-package.json").write_text(
                json.dumps({"version": "0.177.1", "entrypoint": "bin/codex.exe"}), encoding="utf-8",
            )
            (official / "codex-resources" / "voice" / "manifest.json").write_text(
                json.dumps({"schemaVersion": 2, "files": {}}), encoding="utf-8",
            )
            custom_cli = root / "custom-codex.exe"
            custom_cli.write_bytes(b"custom")
            with self.assertRaises(ValueError):
                pkg.assemble_package(
                    version="0.177.1", commit="abcdef1234567890", binary=custom_cli,
                    output_dir=root / "out", official_dir=official, skip_smoke=True,
                )

    def test_assemble_loads_prefetched_official_integrity_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            official = root / "official"
            (official / "bin").mkdir(parents=True)
            (official / "bin" / "codex.exe").write_bytes(b"stock")
            (official / "codex-package.json").write_text(
                json.dumps({"version": "0.177.1", "entrypoint": "bin/codex.exe"}), encoding="utf-8",
            )
            (root / "official-integrity.json").write_text(
                json.dumps({"version": "0.177.1", "archive_sha256": "a" * 64, "authenticated_api": True}),
                encoding="utf-8",
            )
            custom_cli = root / "custom-codex.exe"
            custom_cli.write_bytes(b"custom")
            receipt = pkg.assemble_package(
                version="0.177.1", commit="abcdef1234567890", binary=custom_cli,
                output_dir=root / "out", official_dir=official, skip_smoke=True,
            )
            self.assertEqual(receipt["upstreamIntegrity"]["archive_sha256"], "a" * 64)
            self.assertTrue(receipt["upstreamIntegrity"]["authenticated_api"])

    def test_boundary_guard_fails_closed_on_non_tui_change_and_passes_on_tui_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            git = lambda *args: subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, text=True)
            git("init")
            git("config", "user.email", "test@example.com")
            git("config", "user.name", "Test")
            (repo / "codex-rs" / "tui" / "src").mkdir(parents=True)
            (repo / "codex-rs" / "core" / "src").mkdir(parents=True)
            (repo / "codex-rs" / "tui" / "src" / "a.rs").write_text("base\n", encoding="utf-8")
            (repo / "codex-rs" / "core" / "src" / "b.rs").write_text("base\n", encoding="utf-8")
            git("add", ".")
            git("commit", "-m", "base")
            git("tag", "rust-v0.177.1")
            # Empty delta fails closed
            with self.assertRaises(ValueError):
                pkg.check_boundary(repo, "rust-v0.177.1")
            # Missing ref fails closed
            with self.assertRaises(ValueError):
                pkg.check_boundary(repo, "rust-v9.9.9")
            # TUI-only change passes
            (repo / "codex-rs" / "tui" / "src" / "a.rs").write_text("changed\n", encoding="utf-8")
            git("add", "codex-rs/tui/src/a.rs")
            git("commit", "-m", "tui change")
            self.assertEqual(pkg.check_boundary(repo, "rust-v0.177.1"), ["codex-rs/tui/src/a.rs"])
            # Touching codex-rs/core/ fails closed
            (repo / "codex-rs" / "core" / "src" / "b.rs").write_text("bad\n", encoding="utf-8")
            git("add", "codex-rs/core/src/b.rs")
            git("commit", "-m", "core change")
            with self.assertRaises(ValueError):
                pkg.check_boundary(repo, "rust-v0.177.1")


if __name__ == "__main__":
    unittest.main()
