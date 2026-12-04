"""Request one exact-version build through an ordinary non-forced Git push."""
import os
from pathlib import Path
import re
import subprocess
import time
import uuid

import maintain as base
import contract
from github_artifact import REPO, candidate_status


def prepare(home, version):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", version):
        raise ValueError("an exact upstream version is required")
    root = home / "packages/standalone/todo-visible-preparation" / uuid.uuid4().hex
    root.mkdir(parents=True, exist_ok=False)
    candidates = [Path(p) / ("git.exe" if os.name == "nt" else "git")
                  for p in os.get_exec_path() if Path(p).is_absolute()]
    git = next((p for p in candidates if p.is_file()), None)
    if git is None:
        raise ValueError("Git is unavailable")
    env = {**os.environ, "GCM_INTERACTIVE": "0", "GIT_TERMINAL_PROMPT": "0"}
    def run(*args):
        result = subprocess.run([str(git), *args], cwd=root, env=env, capture_output=True,
            text=True, timeout=120, creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
        if result.returncode:
            raise ValueError("candidate Git operation failed without changing selection: " + result.stderr.strip())
        return result.stdout.strip()
    run("init", "--quiet")
    run("remote", "add", "origin", "https://github.com/" + REPO + ".git")
    run("fetch", "--depth=1", "origin", "refs/heads/feature/todo-preservation")
    commit = run("rev-parse", "FETCH_HEAD")
    if commit != contract.control_commit():
        raise ValueError("remote maintenance controller differs from the accepted local revision; review/deploy it before preparing candidates")
    branch = "todo-candidate/" + version
    # Existing different candidate refs are never overwritten or force-pushed.
    existing = run("ls-remote", "--heads", "origin", "refs/heads/" + branch)
    if existing and existing.split()[0] != commit:
        raise ValueError("candidate branch already exists; inspect its run or use maintainer repair")
    if not existing:
        run("push", "origin", "FETCH_HEAD:refs/heads/" + branch)
    record = {"schema": 1, "requested_version": version, "branch": branch,
              "control_commit": commit, "state": "requested (not qualified)", "requested_at_ns": time.time_ns()}
    base.new_json(home / "packages/standalone/todo-visible-requests" / f"{record['requested_at_ns']}.json", record)
    return {**candidate_status(record), "runs": "https://github.com/" + REPO + "/actions/workflows/todo-candidate-windows.yml",
            "next": "After a successful run: codex-maintain install --version " + version + " --run <run-id>"}
