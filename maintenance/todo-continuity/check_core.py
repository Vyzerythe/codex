"""Exercise native todo admission, publication, model context and child isolation.

Run on the disposable Windows builder. This is component evidence, never a
package or connected-pair qualification receipt.
"""
import os
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "maintenance/todo-visible"))


def check_components(source, output, env, run):
    source, output = Path(source), Path(output)
    output.mkdir(parents=True, exist_ok=False)
    env = env.copy()
    # The producer records this count; the remote hosted build keeps two jobs.
    jobs = env.get("TODO_BUILD_JOBS", "2")
    if not (jobs.isdigit() and 1 <= int(jobs) <= 64):
        raise ValueError("invalid compile job count")
    runtime_temp = output / "runtime-temp"
    runtime_temp.mkdir()
    for name in ("TMP", "TEMP", "TMPDIR"):
        env[name] = str(runtime_temp.resolve())
    # Catch production integration/type failures before paying for optimized
    # native test executables. This never substitutes for their execution.
    run(["cargo", "check", "--release", "--locked", "--keep-going",
         "-p", "codex-protocol", "-p", "codex-thread-store", "-p", "codex-core",
         "-p", "codex-tui", "-p", "codex-uds", "-p", "codex-cli", "--lib", "--tests", "-j", jobs],
        source / "codex-rs", output / "production-typecheck.log", env)
    (output / "production-typecheck.ok").touch(exist_ok=False)
    failures = []
    code, _ = run(["cargo", "build", "--release", "--locked", "-p", "codex-exec-server", "-p", "codex-code-mode-host", "--bins", "-j", jobs],
        source / "codex-rs", output / "runtime-helpers-build.log", env, check=False)
    if code:
        failures.append("runtime helper build")
    checks = []
    fixture_root = output / "persisted-fixtures"
    fixture_root.mkdir()
    cold_env = {**env, "TODO_CONTINUITY_FIXTURES": str(fixture_root.resolve())}
    cold_passed = 0
    # The actual nested legacy path gets first feedback, without executing it
    # twice. Both invocations export into the same isolated fixture inventory.
    for label, selection, options, expected in [
        ("legacy_nested", ["legacy_nested"], [], 1),
        ("remaining", [], ["--skip", "legacy_nested"], 3),
    ]:
        code, text = run(["cargo", "test", "--release", "--locked", "-p", "codex-core",
                          "--test", "todo_continuity", "-j", jobs, *selection,
                          "--", "--test-threads=1", *options],
                         source / "codex-rs", output / f"cold-lifecycle-{label}.log", cold_env, check=False)
        if code or not re.search(rf"test result: ok\. {expected} passed; 0 failed; 0 ignored;", text):
            failures.append("cold lifecycle/" + label)
        else:
            cold_passed += expected
    if cold_passed == 4:
        checks.append({"package": "codex-core", "target": "todo_continuity", "passed": 4, "ignored": 0})
    code, text = run(["cargo", "test", "--release", "--locked", "-p", "codex-core",
                      "--test", "todo_children", "-j", jobs, "--", "--test-threads=1"],
                     source / "codex-rs", output / "child-lifecycle.log", env, check=False)
    if code or not re.search(r"test result: ok\. 4 passed; 0 failed; 0 ignored;", text):
        failures.append("child ownership/reentry lifecycle")
    else:
        checks.append({"package": "codex-core", "target": "todo_children", "passed": 4, "ignored": 0})
    code, text = run(["cargo", "test", "--release", "--locked", "-p", "codex-cli",
                      "--bin", "codex", "-j", jobs, "daemon_install::tests::no_restart_",
                      "--", "--test-threads=1"],
                     source / "codex-rs", output / "backend-no-restart.log", env, check=False)
    if code or not re.search(r"test result: ok\. 4 passed; 0 failed; 0 ignored;", text):
        failures.append("CLI backend no-restart policy")
    else:
        checks.append({"package": "codex-cli", "filter": "daemon_install::tests::no_restart_", "passed": 4, "ignored": 0})
    for package, name, expected in [
        ("codex-protocol", "todo_snapshot::tests", 4),
        ("codex-uds", "implicit_peer_validation_rejects_elevated_listener", 1),
        ("codex-thread-store", "todo_history", 14),
        ("codex-core", "todo_snapshot_tests", 2),
        ("codex-core", "todo_producer_tests", 3),
        ("codex-core", "todo_context_tests", 5),
        ("codex-core", "todo_inheritance_tests", 3),
        ("codex-core", "context::world_state::tests::", None),
        ("codex-tui", "todo_presentation_tests", 14),
        ("codex-tui", "todo_native_reader_tests", 3),
        ("codex-tui", "todo_peer_identity_check", 1),
        ("codex-tui", "quiet_handoff_", 5),
        ("codex-tui", "history_cell::hook_instructions::tests::quiet_hook_audit_", 2),
    ]:
        code, text = run(
            ["cargo", "test", "--release", "--locked", "-p", package, "--lib",
             "-j", jobs, name, "--", "--test-threads=1"],
            source / "codex-rs", output / (name.replace(":", "_") + ".log"), env, check=False,
        )
        result = re.search(r"test result: ok\. ([0-9]+) passed; 0 failed; 0 ignored;", text)
        if code or not result or int(result[1]) == 0 or (expected is not None and int(result[1]) != expected):
            failures.append(f"{package}/{name}")
        else:
            checks.append({"package": package, "filter": name, "passed": int(result[1]), "ignored": 0})
    if failures:
        raise RuntimeError("native qualification checks failed: " + ", ".join(failures))
    return checks


def main():
    sys.path.insert(0, str(ROOT / "maintenance/personal-preservation"))
    from inventory import check as check_personal_inventory
    print(check_personal_inventory(ROOT), flush=True)
    from build import run, v8_environment
    output = ROOT / "scratch/todo-continuity-core"
    assets = ROOT / "scratch/todo-continuity-assets"
    assets.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    v8_environment(ROOT, assets, env)
    check_components(ROOT, output, env, run)


if __name__ == "__main__":
    main()
