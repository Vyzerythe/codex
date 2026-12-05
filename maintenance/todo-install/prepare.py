"""Request an exact-version build from the accepted controller, without publishing new refs."""
import re
import time
import uuid

import maintain as base
import contract
from github_artifact import REPO, WORKFLOW, api, candidate_status, credential, upstream_commit


def prepare(home, version, retry=False):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", version):
        raise ValueError("an exact upstream version is required")
    commit = contract.control_commit()
    requests = home / "packages/standalone/todo-visible-requests"
    for path in sorted(requests.glob("*.json"), reverse=True):
        existing = base.read_json(path)
        if not retry and existing.get("requested_version") == version and existing.get("control_commit") == commit:
            # Repeated polling must not rebuild a known failed candidate or
            # duplicate an acknowledged/ambiguous dispatch. A reviewed controller
            # change, new upstream version or explicit maintainer retry creates
            # a distinct request. Automatic polling never sets retry.
            return candidate_status(existing)
    token = credential()
    branch = "feature/todo-preservation"
    remote = api("git/ref/heads/" + branch, token)["object"]
    if remote.get("type") != "commit" or remote.get("sha") != commit:
        raise ValueError("remote maintenance controller differs from the accepted local revision; review/deploy it before preparing candidates")
    request_id = uuid.uuid4().hex
    record = {"schema": 1, "requested_version": version, "branch": branch,
              "control_commit": commit, "upstream_commit": upstream_commit(version),
              "request_id": request_id, "run_name": f"Todo candidate {version} / {request_id}",
              "state": "dispatch requested (not qualified)", "requested_at_ns": time.time_ns()}
    # Record the correlation identity before the external request. If its reply
    # is lost, subsequent calls reconcile this request rather than blindly retry.
    base.new_json(requests / f"{record['requested_at_ns']}.json", record)
    api("actions/workflows/" + WORKFLOW.rsplit("/", 1)[1] + "/dispatches", token,
        method="POST", data={"ref": branch, "inputs": {"requested_version": version, "request_id": request_id}})
    return {**candidate_status(record), "runs": "https://github.com/" + REPO + "/actions/workflows/todo-visible-windows.yml",
            "next": "After a successful run: codex-maintain install --version " + version + " --run <run-id>"}
