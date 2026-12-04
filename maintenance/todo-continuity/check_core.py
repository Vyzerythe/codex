"""Compile the actual core and exercise the reserved todo admission boundary.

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
    code, text = run(
        ["cargo", "test", "--release", "--locked", "-p", "codex-core", "--lib",
         "-j", "2", "todo_snapshot_tests", "--", "--test-threads=1"],
        ROOT / "codex-rs", output / "core-admission.log", env, check=False,
    )
    if code or not re.search(r"test result: ok\. 2 passed; 0 failed; 0 ignored;", text):
        raise RuntimeError("native core admission checks did not all pass")


if __name__ == "__main__":
    main()
