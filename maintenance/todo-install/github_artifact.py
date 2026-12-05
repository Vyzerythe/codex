"""Acquire artifacts only from this fork's successful native qualification job."""
import hashlib
import json
import ntpath
import os
from pathlib import Path, PurePosixPath
import stat
import re
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile

REPO = "Vyzerythe/codex"
WORKFLOW = ".github/workflows/todo-visible-windows.yml"
WORKFLOWS = {WORKFLOW, ".github/workflows/todo-candidate-windows.yml"}


class SafeRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, response, code, message, headers, url):
        if urllib.parse.urlsplit(url).scheme != "https":
            raise ValueError("artifact redirect is not HTTPS")
        redirected = super().redirect_request(request, response, code, message, headers, url)
        if urllib.parse.urlsplit(request.full_url).netloc != urllib.parse.urlsplit(url).netloc:
            redirected.remove_header("Authorization")
        return redirected


def credential():
    supplied = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if supplied:
        return supplied
    # Resolve an absolute Git path; never execute a git.exe in the caller's cwd.
    candidates = [Path(folder) / ("git.exe" if os.name == "nt" else "git")
                  for folder in os.get_exec_path() if Path(folder).is_absolute()]
    executable = next((p for p in candidates if p.is_file()), None)
    if executable is None:
        raise ValueError("Git credential access is unavailable")
    env = os.environ.copy()
    env.update({"GCM_INTERACTIVE": "0", "GIT_TERMINAL_PROMPT": "0"})
    result = subprocess.run(
        [str(executable), "-c", "credential.interactive=never", "credential", "fill"],
        input="protocol=https\nhost=github.com\n\n", capture_output=True, text=True,
        cwd=Path(__file__).resolve().parent, env=env, timeout=15,
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    values = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
    if result.returncode or not values.get("password"):
        raise ValueError("GitHub credentials unavailable; no interactive sign-in was attempted")
    return values["password"]


def api(path, token, repository=REPO, *, method="GET", data=None):
    request = urllib.request.Request("https://api.github.com/repos/" + repository + "/" + path,
        data=json.dumps(data).encode("utf-8") if data is not None else None, method=method,
        headers={"User-Agent": "todo-visible-maintenance", "Accept": "application/vnd.github+json",
                 "Authorization": "Bearer " + token, "Content-Type": "application/json"})
    for attempt in range(3):
        try:
            with urllib.request.build_opener(SafeRedirect()).open(request, timeout=45) as response:
                if response.status == 204:
                    return None
                return json.load(response)
        except urllib.error.HTTPError as error:
            if method == "GET" and error.code in (500, 502, 503, 504) and attempt < 2:
                time.sleep(0.5 * (attempt + 1))
                continue
            # Paths here contain repository/ref/run identities, never credentials.
            raise ValueError(f"GitHub API {repository}/{path} failed with HTTP {error.code}") from None


def verify_run(run):
    branch = run.get("head_branch", "")
    if run.get("repository", {}).get("full_name", "").lower() != REPO.lower():
        raise ValueError("qualification run belongs to a different repository")
    if run.get("head_repository", {}).get("full_name", "").lower() != REPO.lower():
        raise ValueError("qualification source is not the trusted fork")
    if run.get("path") not in WORKFLOWS or run.get("event") not in ("push", "workflow_dispatch"):
        raise ValueError("run is not the accepted qualification workflow/event")
    if branch != "feature/todo-preservation" and not branch.startswith("todo-candidate/"):
        raise ValueError("run is not on a maintained candidate branch")
    if run.get("status") != "completed" or run.get("conclusion") != "success":
        raise ValueError("native qualification run is not successfully completed")


def upstream_commit(version):
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", version):
        raise ValueError("an exact upstream version is required")
    token = credential()
    value = api("git/ref/tags/rust-v" + version, token, "openai/codex")["object"]
    for _ in range(5):
        if value.get("type") == "commit" and re.fullmatch(r"[0-9a-f]{40}", value.get("sha", "")):
            return value["sha"]
        if value.get("type") != "tag":
            break
        value = api("git/tags/" + value["sha"], token, "openai/codex")["object"]
    raise ValueError("requested upstream tag did not resolve to one commit")


def candidate_status(request):
    try:
        query = urllib.parse.urlencode({"branch": request["branch"], "per_page": 100})
        runs = api("actions/runs?" + query, credential())["workflow_runs"]
        matches = [run for run in runs if run.get("head_sha") == request["control_commit"]
                   and run.get("path") in WORKFLOWS
                   and (run.get("display_title") == request["run_name"] if request.get("request_id")
                        else run.get("event") == "push")]
        if not matches:
            return {**request, "state": "awaiting workflow", "reason": "no matching workflow run observed"}
        run = max(matches, key=lambda item: item["id"])
        state = "workflow passed; package verification pending" if run.get("conclusion") == "success" else run.get("status", "unknown")
        if run.get("status") == "completed" and run.get("conclusion") != "success":
            state = "blocked: " + str(run.get("conclusion"))
        return {**request, "state": state, "run_id": run["id"], "run_url": run.get("html_url"),
                "reason": run.get("conclusion") if state.startswith("blocked") else None}
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        return {**request, "state": "unavailable", "reason": str(error)}


def extract_archive(archive, destination):
    destination.mkdir(parents=True, exist_ok=False)
    seen = set()
    with zipfile.ZipFile(archive) as bundle:
        for item in bundle.infolist():
            name = item.filename.rstrip("/")
            parts = name.split("/")
            path = PurePosixPath(name)
            mode = item.external_attr >> 16
            if (not name or path.is_absolute() or "\\" in name or ":" in name
                    or any(part in ("", ".", "..") or ntpath.isreserved(part) for part in parts)
                    or stat.S_ISLNK(mode) or name.casefold() in seen):
                raise ValueError("artifact contains an unsafe or duplicate path")
            seen.add(name.casefold())
            target = destination.joinpath(*parts)
            if not target.resolve().is_relative_to(destination.resolve()):
                raise ValueError("artifact path escaped its destination")
            if item.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                with bundle.open(item) as source, target.open("xb") as output:
                    while chunk := source.read(1024 * 1024):
                        output.write(chunk)


def download(run_id, output):
    token = credential()
    run = api(f"actions/runs/{int(run_id)}", token)
    verify_run(run)
    artifacts = []
    page = 1
    while True:
        batch = api(f"actions/runs/{int(run_id)}/artifacts?per_page=100&page={page}", token)["artifacts"]
        artifacts.extend(batch)
        if len(batch) < 100:
            break
        page += 1
    matches = [a for a in artifacts if a["name"] == f"todo-visible-windows-{int(run_id)}"]
    if len(matches) != 1 or matches[0].get("expired"):
        raise ValueError("the exact qualification artifact is missing, ambiguous or expired")
    artifact = matches[0]
    advertised = artifact.get("digest", "")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", advertised):
        raise ValueError("artifact has no authoritative digest")
    output.mkdir(parents=True, exist_ok=False)
    archive = output / "artifact.zip"
    request = urllib.request.Request(f"https://api.github.com/repos/{REPO}/actions/artifacts/{int(artifact['id'])}/zip",
        headers={"User-Agent": "todo-visible-maintenance", "Authorization": "Bearer " + token})
    digest = hashlib.sha256()
    with urllib.request.build_opener(SafeRedirect()).open(request, timeout=120) as response, archive.open("xb") as target:
        while chunk := response.read(1024 * 1024):
            target.write(chunk)
            digest.update(chunk)
    if digest.hexdigest() != advertised[7:]:
        raise ValueError("downloaded artifact differs from GitHub's digest")
    extracted = output / "contents"
    extract_archive(archive, extracted)
    return extracted, {"run_id": int(run_id), "control_commit": run["head_sha"],
                       "artifact_id": artifact["id"], "artifact_sha256": digest.hexdigest()}
