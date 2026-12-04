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
from build import run, v8_environment


def main():
    output = ROOT / "scratch/todo-continuity-core"
    output.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    v8_environment(ROOT, output, env)
    for package, name, expected in [
        ("codex-core", "todo_snapshot_tests", 2),
        ("codex-core", "todo_producer_tests", 2),
        ("codex-core", "todo_context_tests", 5),
        ("codex-core", "todo_inheritance_tests", 3),
        ("codex-core", "context::world_state::tests::", None),
        ("codex-tui", "todo_presentation_tests", 7),
    ]:
        code, text = run(
            ["cargo", "test", "--release", "--locked", "-p", package, "--lib",
             "-j", "2", name, "--", "--test-threads=1"],
            ROOT / "codex-rs", output / (name.replace(":", "_") + ".log"), env, check=False,
        )
        result = re.search(r"test result: ok\. ([0-9]+) passed; 0 failed; 0 ignored;", text)
        if code or not result or int(result[1]) == 0 or (expected is not None and int(result[1]) != expected):
            raise RuntimeError(f"native core checks did not all pass: {name}")


if __name__ == "__main__":
    main()
