"""Explicit connected diagnostic and immutable input-bound qualification receipts."""
import os
from pathlib import Path
import re
import subprocess
import time
import uuid

import maintain as base
from qualification import strip_terminal_controls

TEST = "chatwidget::tests::maintained_pair_check::connected_plan_visibility_smoke"
CONTINUITY_TEST = "chatwidget::todo::todo_pairing_tests::connected_todo_continuity_smoke"


def inputs(home):
    state = base.status(home)
    configuration = home / "config.toml"
    if state["client"].get("selected"):
        state["client"]["package_files"] = base.inventory(Path(state["client"]["selected"]))
    if state["daemon"].get("selected"):
        state["daemon"]["package_files"] = base.inventory(Path(state["daemon"]["selected"]))
    return {"client": state["client"], "daemon": state["daemon"],
            "overrides": state["overrides"],
            "configuration_sha256": base.sha256(configuration) if configuration.is_file() else None}


def state(home):
    current = inputs(home)
    root = home / "packages/standalone/todo-visible-pairings"
    for path in sorted(root.glob("*.json"), reverse=True):
        record = base.read_json(path)
        if record.get("kind") not in ("connected-plan-rendered", "connected-todo-continuity"):
            continue
        if record.get("inputs") != current:
            return {"qualified": False, "reason": "client, daemon, configuration or override inputs changed"}
        evidence = Path(record["evidence"])
        frame = evidence.with_suffix(".frame.txt")
        if (not evidence.is_file() or base.sha256(evidence) != record.get("evidence_sha256")
                or not frame.is_file() or base.sha256(frame) != record.get("frame_sha256")):
            return {"qualified": False, "reason": "connected evidence missing or changed"}
        return {"qualified": True, "scope": "selected client renderer and explicitly probed default local server",
                "kind": record["kind"],
                "server_version": record["server_version"], "checked_at_ns": record["checked_at_ns"],
                "present_terminal_connection": "not observed"}
    return {"qualified": False, "reason": "no connected visibility evidence"}


def qualify(home, artifact, qualification, control_commit):
    canonical = qualification.get("requirement") == "personal-codex-preservation/v3"
    test = CONTINUITY_TEST if canonical else TEST
    probe = artifact / "probes/connected-check.exe"
    if base.inventory(artifact / "probes") != qualification.get("probes"):
        raise ValueError("connected probe differs from qualified build")
    before = inputs(home)
    selected = Path(before["client"].get("selected", ""))
    if (not before["client"].get("protected") or before["overrides"]
            or base.inventory(selected) != qualification["files"]):
        raise ValueError("selected package is not the exact protected qualified candidate")
    if not before["daemon"].get("identity"):
        raise ValueError("selected daemon identity is unknown")
    if canonical and before["daemon"].get("package_files") != qualification["files"]:
        raise ValueError("selected backend is not the exact complete qualified package")
    output = home / "packages/standalone/todo-visible-pairings" / uuid.uuid4().hex
    output.mkdir(parents=True, exist_ok=False)
    evidence = output / "connected.json"
    env = os.environ.copy()
    env.update({"CODEX_HOME": str(home), "TODO_PAIR_HOME": str(home),
                "TODO_PAIR_EVIDENCE": str(evidence), "TODO_PAIR_SOCKET": "unix://"})
    if canonical:
        backend = Path(before["daemon"]["selected"]) / "bin/codex.exe"
        env.update({"TODO_PAIR_SERVER_EXECUTABLE": str(backend.resolve(strict=True)),
                    "TODO_PAIR_SERVER_SHA256": qualification["files"]["bin/codex.exe"]["sha256"]})
    # One explicit ephemeral diagnostic; this neither launches nor updates a daemon.
    result = subprocess.run([str(probe), "--ignored", "--exact", test, "--test-threads=1"],
        capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
        cwd=output, timeout=210, creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
    with (output / "result.log").open("x", encoding="utf-8") as log:
        log.write(result.stdout + result.stderr)
    if result.returncode or not re.search(r"^test " + re.escape(test) + r" \.\.\. ok$", strip_terminal_controls(result.stdout), re.M):
        raise ValueError(f"connected diagnostic did not pass; inspect {output / 'result.log'}")
    proof = base.read_json(evidence)
    after = inputs(home)
    if before != after:
        raise ValueError("selection/configuration changed during the diagnostic; qualification withheld")
    frame = evidence.with_suffix(".frame.txt")
    kind = "connected-todo-continuity" if canonical else "connected-plan-rendered"
    server_version = before["daemon"]["version"].split("+", 1)[0] if canonical else before["daemon"]["version"]
    if (proof.get("schema") != (2 if canonical else 1) or proof.get("kind") != kind
            or proof.get("server_version") != server_version
            or not Path(proof.get("server_home", "")).samefile(home)
            or proof.get("probe_control_commit") != control_commit
            or not all(proof.get(key) is True for key in
                       ("plan_rendered", "tools_collapsed", "ephemeral_acknowledged"))
            or base.sha256(frame) != proof.get("frame_sha256")):
        raise ValueError("connected diagnostic identity or rendered evidence did not match")
    if canonical and (proof.get("todo_snapshot_version") != 1
            or proof.get("canonical_capture") is not True
            or proof.get("canonical_legacy_deduplicated") is not True
            or type(proof.get("server_pid")) is not int or proof["server_pid"] <= 0
            or not str(proof.get("server_process_created", "")).isdigit()
            or not Path(proof.get("server_executable", "")).samefile(backend)
            or proof.get("server_executable_sha256") != qualification["files"]["bin/codex.exe"]["sha256"]):
        raise ValueError("connected canonical capture or authenticated backend identity differs")
    now = time.time_ns()
    base.new_json(output.parent / f"{now}-{uuid.uuid4().hex}.json", {
        "schema": 1, "kind": kind, "inputs": before,
        "server_version": proof["server_version"], "checked_at_ns": now,
        "evidence": str(evidence), "evidence_sha256": base.sha256(evidence),
        "frame_sha256": proof["frame_sha256"], "probe_sha256": base.sha256(probe),
    })
    return state(home)
