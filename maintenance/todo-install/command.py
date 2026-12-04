"""One user-facing install/status command for the maintained Codex package."""
import argparse
import math
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import uuid

VISIBLE = Path(__file__).resolve().parents[1] / "todo-visible"
sys.path.insert(0, str(VISIBLE))
import maintain as base
import github_artifact
import pairing
import prepare

REQUIREMENT = "native-todos-visible-tools-collapsed/v1"


def verified_artifact(directory, manifest_sha256, control_commit, version):
    manifest = directory / "qualification.json"
    if base.sha256(manifest) != manifest_sha256:
        raise ValueError("qualification evidence identity changed")
    record = base.read_json(manifest)
    if (record.get("schema") != 1 or record.get("kind") != "render-qualified"
            or record.get("requirement") != REQUIREMENT
            or record.get("repository") != github_artifact.REPO
            or record.get("control_commit") != control_commit
            or record.get("upstream_version") != version):
        raise ValueError("qualification metadata does not match the accepted run/version")
    expected = set(base.read_json(VISIBLE / "scenarios.json"))
    controls = record.get("controls", [])
    if len(controls) != 4 or [c.get("control") for c in controls[1:]] != ["patched", "uncollapsed", "patched"]:
        raise ValueError("qualification controls are incomplete")
    for check in controls:
        scenarios = check.get("scenarios", {})
        if set(scenarios) != expected or not check.get("accepted") or "ignored" in scenarios.values():
            raise ValueError("required scenario evidence is incomplete")
        if check["control"] == "patched" and (check.get("exit_code") != 0 or set(scenarios.values()) != {"ok"}):
            raise ValueError("positive rendered-behavior evidence did not pass")
    if controls[0]["control"] not in ("unpatched", "upstream-native"):
        raise ValueError("missing upstream/control comparison")
    if controls[0]["control"] == "unpatched" and controls[0]["scenarios"].get("todo_visibility_native_steps_and_statuses") != "FAILED":
        raise ValueError("hidden-checklist control did not discriminate")
    if controls[2]["scenarios"].get("todo_visibility_ordinary_tools_stay_collapsed") != "FAILED":
        raise ValueError("disabled-collapsing control did not discriminate")
    package = directory / "package"
    metadata = base.package_metadata(package)
    if (base.inventory(package) != record.get("files") or base.inventory(directory / "logs") != record.get("logs")
            or base.inventory(directory / "probes") != record.get("probes")):
        raise ValueError("package or qualification logs differ from their recorded hashes")
    if not metadata["version"].startswith(version + "+todo-visible."):
        raise ValueError("package version does not identify the requested upstream release")
    return record, metadata


def records(root, selected):
    found = []
    for path in sorted((root / "todo-visible-receipts").glob("*.json")):
        record = base.read_json(path)
        if Path(record.get("selected", "")).resolve() == selected:
            found.append(record)
    return found


def status(home):
    result = base.status(home)
    root = home / "packages/standalone"
    client = result["client"]
    if client["state"] == "selected":
        selected = Path(client["selected"])
        matching = records(root, selected)
        receipt = matching[-1] if matching else None
        client["qualification"] = receipt.get("kind") if receipt else "unrecorded"
        client["integrity"] = "verified" if receipt and base.inventory(selected) == receipt.get("files") else "unqualified"
    result["pairing"] = pairing.state(home)
    requests = sorted((root / "todo-visible-requests").glob("*.json"))
    result["latest_requested_candidate"] = base.read_json(requests[-1]) if requests else None
    result["launcher_on_path"] = shutil.which("codex")
    return result


def native_package_check(package, validation_home):
    validation_home.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    env.update({"CODEX_HOME": str(validation_home), "GCM_INTERACTIVE": "0", "GIT_TERMINAL_PROMPT": "0"})
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    executable = package / "bin/codex.exe"
    version = subprocess.run([str(executable), "--version"], capture_output=True, text=True,
                             timeout=15, env=env, creationflags=flags)
    refusal = subprocess.run([str(executable), "update"], capture_output=True, text=True,
                             timeout=20, env=env, creationflags=flags)
    search = subprocess.run([str(package / "codex-path/rg.exe"), "--version"],
                            capture_output=True, text=True, timeout=10, env=env, creationflags=flags)
    expected_version = base.package_metadata(package)["version"].split("+", 1)[0]
    if (version.returncode or version.stdout.strip() != "codex-cli " + expected_version
            or search.returncode or refusal.returncode == 0
            or "Could not detect the Codex installation method" not in refusal.stderr):
        raise ValueError("native package startup, helper or stock-update boundary check failed")
    return {"version": version.stdout.strip(), "stock_update_refused": True,
            "bundled_search": search.stdout.splitlines()[0]}


def install_artifact(home, artifact, manifest_sha256, control_commit, version,
                     expected_current, timeout):
    record, metadata = verified_artifact(artifact, manifest_sha256, control_commit, version)
    root = home / "packages/standalone"
    current = root / "current"
    if not current.is_junction():
        raise ValueError("an existing inspected Codex selection junction is required")
    with base.install_lock(root, timeout):
        previous = current.resolve(strict=True)
        if previous != expected_current.resolve(strict=True):
            raise ValueError("selection changed since inspection; refusing stale installation")
        if base.environment_conflicts():
            raise ValueError("package-manager environment override conflicts with protected selection")
        custom = root / "custom"
        if custom.is_symlink() or custom.is_junction():
            raise ValueError("custom package root is redirected")
        custom.mkdir(exist_ok=True)
        destination = custom / f"{metadata['version']}-{metadata['target']}"
        if destination.is_symlink() or destination.is_junction() or destination.resolve().parent != custom.resolve():
            raise ValueError("package destination is redirected")
        package = artifact / "package"
        if destination.exists():
            if base.inventory(destination) != record["files"]:
                raise ValueError("existing immutable package differs; it was not overwritten")
        else:
            staged = custom / (".staging-" + uuid.uuid4().hex)
            shutil.copytree(package, staged)
            if base.inventory(staged) != record["files"]:
                raise ValueError("staged package identity differs")
            if staged.resolve().parent != custom.resolve() or destination.resolve().parent != custom.resolve():
                raise ValueError("package staging escaped custom root")
            staged.rename(destination)
        diagnostics = native_package_check(destination, root / "todo-visible-validation" / uuid.uuid4().hex)
        # Recheck evidence and bytes after native startup and immediately before selection.
        verified_artifact(artifact, manifest_sha256, control_commit, version)
        if base.inventory(destination) != record["files"]:
            raise ValueError("package changed during qualification")
        base.retarget(current, destination)
        base.new_json(root / "todo-visible-receipts" / f"{time.time_ns()}-{uuid.uuid4().hex}.json", {
            "schema": 1, "kind": "render-qualified", "previous": str(previous),
            "selected": str(destination.resolve()), "files": record["files"],
            "control_commit": control_commit, "manifest_sha256": manifest_sha256,
            "run_id": record.get("run_id"), "native": diagnostics, "artifact": str(artifact),
            "pairing_qualified": False,
        })
    return status(home)


def select_retained(home, package, expected_current, timeout):
    root = home / "packages/standalone"
    with base.install_lock(root, timeout):
        if (root / "current").resolve(strict=True) != expected_current.resolve(strict=True):
            raise ValueError("selection changed since inspection")
        if package.is_symlink() or package.is_junction() or package.resolve().parent != (root / "custom").resolve():
            raise ValueError("retained package is not an ordinary protected directory")
        matching = records(root, package.resolve())
        receipt = matching[-1] if matching else None
        if not receipt or base.inventory(package) != receipt.get("files"):
            raise ValueError("retained package has no matching intact acceptance record")
        if base.environment_conflicts():
            raise ValueError("package-manager environment override conflicts with selection")
        native_package_check(package, root / "todo-visible-validation" / uuid.uuid4().hex)
        base.retarget(root / "current", package)
    return status(home)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, default=Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")))
    parser.add_argument("--lock-timeout", type=float, default=30)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("status")
    protect = commands.add_parser("protect")
    protect.add_argument("--expected-sha256", required=True)
    protect.add_argument("--expected-current")
    install = commands.add_parser("install", help="install a successful authenticated qualification artifact")
    install.add_argument("--run", type=int, required=True)
    install.add_argument("--version", required=True)
    select = commands.add_parser("select-retained", help="manual package rollback; never restores databases")
    select.add_argument("--package", type=Path, required=True)
    select.add_argument("--expected-current", type=Path, required=True)
    commands.add_parser("qualify-pair", help="explicitly run one ephemeral plan diagnostic on the default local server")
    preparation = commands.add_parser("prepare", help="request an exact upstream version; never selects it")
    preparation.add_argument("--version", required=True)
    args = parser.parse_args()
    try:
        if not math.isfinite(args.lock_timeout) or not 0 <= args.lock_timeout <= 60:
            raise ValueError("invalid bounded lock timeout")
        home = args.home.resolve()
        if args.command == "protect":
            result = base.protect(home, args.expected_sha256, args.expected_current, args.lock_timeout)
        elif args.command == "install":
            current = home / "packages/standalone/current"
            previous = current.resolve(strict=True)
            output = home / "packages/standalone/todo-visible-downloads" / uuid.uuid4().hex
            artifact, acquisition = github_artifact.download(args.run, output)
            manifest = artifact / "qualification.json"
            result = install_artifact(home, artifact, base.sha256(manifest),
                acquisition["control_commit"], args.version, previous, args.lock_timeout)
        elif args.command == "select-retained":
            result = select_retained(home, args.package, args.expected_current, args.lock_timeout)
        elif args.command == "prepare":
            result = prepare.prepare(home, args.version)
        elif args.command == "qualify-pair":
            root = home / "packages/standalone"
            selected = (root / "current").resolve(strict=True)
            matching = records(root, selected)
            receipt = matching[-1] if matching else None
            if not receipt or receipt.get("kind") != "render-qualified":
                raise ValueError("selected client has no render-qualified probe artifact")
            artifact = Path(receipt["artifact"])
            qualification, _ = verified_artifact(artifact, receipt["manifest_sha256"],
                receipt["control_commit"], base.package_metadata(selected)["version"].split("+", 1)[0])
            result = pairing.qualify(home, artifact, qualification, receipt["control_commit"])
        else:
            result = status(home)
        print(json.dumps(result, indent=2, sort_keys=True))
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"codex maintenance: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
