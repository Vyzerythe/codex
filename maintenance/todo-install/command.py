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
sys.path.insert(0, str(VISIBLE.parent / "todo-continuity"))
from package_reads import private_environment
import maintain as base
import contract
import github_artifact
import pairing
import prepare
import discovery
import continuity
import controller

REQUIREMENT = "native-todos-visible-tools-collapsed/v1"


def verified_artifact(directory, manifest_sha256, control_commit, version, expected_upstream=None):
    return _verified_artifact(directory, manifest_sha256, control_commit, version, expected_upstream, True)


def verified_build_artifact(directory, manifest_sha256, control_commit, version, expected_upstream=None):
    record, metadata = _verified_artifact(directory, manifest_sha256, control_commit, version, expected_upstream, False)
    if record.get("kind") != "continuity-candidate" or record.get("runtime_qualification") != "pending-local-runtime":
        raise ValueError("artifact is not a build candidate awaiting normal-user runtime qualification")
    return record, metadata


def _verified_artifact(directory, manifest_sha256, control_commit, version, expected_upstream, require_runtime):
    manifest = directory / "qualification.json"
    if base.sha256(manifest) != manifest_sha256:
        raise ValueError("qualification evidence identity changed")
    record = base.read_json(manifest)
    complete = record.get("kind") == "continuity-candidate"
    requirement = continuity.REQUIREMENT if complete else REQUIREMENT
    if (record.get("schema") != 1 or record.get("kind") not in ("render-qualified", "continuity-candidate")
            or record.get("requirement") != requirement
            or (complete and record.get("render_requirement") != REQUIREMENT)
            or record.get("repository") != github_artifact.REPO
            or record.get("control_commit") != control_commit
            or control_commit != contract.control_commit()
            or record.get("upstream_version") != version
            or record.get("gate_inputs") != contract.gate_inputs()
            or record.get("ownership_inputs") != contract.ownership_inputs()
            or record.get("installer_ownership_boundary_qualified") is not True):
        raise ValueError("qualification metadata does not match the accepted run/version")
    expected = set(base.read_json(VISIBLE / "scenarios.json"))
    target = base.read_json(VISIBLE / "target.json")
    expected_upstream = target["upstream_commit"] if version == target["upstream_version"] else expected_upstream
    if not expected_upstream or record.get("upstream_commit") != expected_upstream:
        raise ValueError("candidate differs from the independently pinned upstream identity")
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
            or base.inventory(directory / "probes") != record.get("probes")
            or base.inventory(directory / "licenses") != record.get("licenses")):
        raise ValueError("package or qualification logs differ from their recorded hashes")
    required_logs = {"unpatched.log", "patched.log", "uncollapsed.log", "final-positive.log", "installer-boundary.log", "package-version.log"}
    if not required_logs.issubset(record["logs"]) or set(record["probes"]) != {"connected-check.exe"}:
        raise ValueError("required native evidence files or probe are missing")
    if "LICENSE" not in record["licenses"]:
        raise ValueError("upstream attribution evidence is incomplete")
    official = record.get("package_kind") == "official-cli"
    if record.get("package_kind") not in ("official-cli", "downstream-patched"):
        raise ValueError("unsupported qualified package kind")
    if complete:
        valid_version = not official and metadata["version"] == version + "+todo-preserved." + control_commit[:12]
    else:
        valid_version = metadata["version"] == version if official else metadata["version"].startswith(version + "+todo-visible.")
    if not valid_version:
        raise ValueError("package version does not identify the requested upstream release")
    if base.sha256(directory / "build-provenance.json") != record.get("provenance_sha256"):
        raise ValueError("build provenance differs from the accepted evidence")
    if complete:
        (continuity.verify if require_runtime else continuity.verify_build)(directory, record)
    return record, metadata


def records(root, selected):
    found = []
    for path in sorted((root / "todo-visible-receipts").glob("*.json")):
        try:
            record = base.read_json(path)
        except (OSError, ValueError):
            continue
        if Path(record.get("selected", "")).resolve() == selected:
            found.append(record)
    return found


def incomplete_records(root):
    errors = []
    for path in sorted((root / "todo-visible-receipts").glob("*.json")):
        try:
            base.read_json(path)
        except (OSError, ValueError):
            errors.append(str(path))
    return errors


def status(home):
    result = base.status(home)
    root = home / "packages/standalone"
    client = result["client"]
    result["incomplete_acceptance_records"] = incomplete_records(root)
    if client["state"] == "selected":
        selected = Path(client["selected"])
        matching = records(root, selected)
        receipt = matching[-1] if matching else None
        client["qualification"] = receipt.get("kind") if receipt else "unrecorded"
        client["integrity"] = "verified" if receipt and base.inventory(selected) == receipt.get("files") else "unqualified"
        client["last_successful_qualification"] = ({"run_id": int(receipt["run_id"]) if receipt.get("run_id") else None, "accepted_at_ns": receipt.get("accepted_at_ns")}
            if receipt and receipt.get("kind") in ("render-qualified", "continuity-package-qualified") else None)
    result["pairing"] = pairing.state(home)
    requests = sorted((root / "todo-visible-requests").glob("*.json"))
    result["latest_requested_candidate"] = github_artifact.candidate_status(base.read_json(requests[-1])) if requests else None
    if result["latest_requested_candidate"]:
        candidate = result["latest_requested_candidate"]
        candidate["activation_restriction"] = base.read_json(VISIBLE / "activation-policy.json")["manual_only"].get(candidate["requested_version"])
        if candidate.get("run_id") and (client.get("last_successful_qualification") or {}).get("run_id") == candidate["run_id"]:
            candidate["state"] = "selected"
    result["launcher_on_path"] = shutil.which("codex")
    result["launcher_matches_selection"] = bool(result["launcher_on_path"] and client.get("selected")
        and Path(result["launcher_on_path"]).resolve() == (Path(client["selected"]) / "bin/codex.exe").resolve())
    return result


def native_package_check(package, validation_home, probe=None):
    validation_home.mkdir(parents=True, exist_ok=False)
    # Preserve real classification geometry while keeping all runtime state private.
    probe_package = validation_home / "packages/standalone/custom" / package.name
    shutil.copytree(package, probe_package)
    if base.inventory(probe_package) != base.inventory(package):
        raise ValueError("isolated package copy differs")
    with (validation_home / "config.toml").open("x", encoding="utf-8") as config:
        config.write("[tui]\ncollapse_turn_details = true\n")
    env = private_environment(validation_home)
    env["TODO_PACKAGE_PATH"] = str(probe_package)
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    executable = probe_package / "bin/codex.exe"
    version = subprocess.run([str(executable), "--version"], capture_output=True, text=True,
                             timeout=15, env=env, cwd=validation_home, creationflags=flags)
    refusal = subprocess.run([str(executable), "update"], capture_output=True, text=True,
                             timeout=20, env=env, cwd=validation_home, creationflags=flags)
    search = subprocess.run([str(probe_package / "codex-path/rg.exe"), "--version"],
                            capture_output=True, text=True, timeout=10, env=env, cwd=validation_home, creationflags=flags)
    expected_version = base.package_metadata(package)["version"].split("+", 1)[0]
    if (version.returncode or version.stdout.strip() != "codex-cli " + expected_version
            or search.returncode or refusal.returncode == 0
            or "Could not detect the Codex installation method" not in refusal.stderr):
        raise ValueError("native package startup, helper or stock-update boundary check failed")
    if probe is not None:
        name = "chatwidget::tests::maintained_pair_check::package_boundary_smoke"
        result = subprocess.run([str(probe), "--ignored", "--exact", name, "--test-threads=1"],
            capture_output=True, text=True, timeout=60, env=env, cwd=validation_home, creationflags=flags)
        if result.returncode or "1 passed; 0 failed" not in result.stdout:
            raise ValueError("production package classifier/helper/configuration probe failed: " + result.stdout + result.stderr)
    return {"version": version.stdout.strip(), "stock_update_refused": True,
            "bundled_search": search.stdout.splitlines()[0]}


def install_artifact(home, artifact, manifest_sha256, control_commit, version,
                     expected_current, timeout, expected_upstream=None):
    restriction = base.read_json(VISIBLE / "activation-policy.json")["manual_only"].get(version)
    if restriction:
        raise ValueError("candidate requires reviewed manual activation: " + restriction)
    record, metadata = verified_artifact(artifact, manifest_sha256, control_commit, version, expected_upstream)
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
        identity = metadata['version'] + ("+managed." + control_commit[:12] if record.get("package_kind") == "official-cli" else "")
        destination = custom / f"{identity}-{metadata['target']}"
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
        diagnostics = native_package_check(destination, root / "todo-visible-validation" / uuid.uuid4().hex,
                                           artifact / "probes/connected-check.exe")
        # Recheck evidence and bytes after native startup and immediately before selection.
        verified_artifact(artifact, manifest_sha256, control_commit, version, expected_upstream)
        if base.inventory(destination) != record["files"]:
            raise ValueError("package changed during qualification")
        base.new_json(root / "todo-visible-receipts" / f"{time.time_ns()}-{uuid.uuid4().hex}.json", {
            "schema": 1, "kind": "continuity-package-qualified" if record["kind"] == "continuity-candidate" else "render-qualified", "previous": str(previous),
            "requirement": record["requirement"],
            "selected": str(destination.resolve()), "files": record["files"],
            "control_commit": control_commit, "manifest_sha256": manifest_sha256,
            "run_id": int(record["run_id"]) if record.get("run_id") is not None else None,
            "producer": record.get("producer"), "native": diagnostics, "artifact": str(artifact),
            "upstream_commit": record["upstream_commit"], "accepted_at_ns": time.time_ns(),
            "pairing_qualified": False,
        })
        base.retarget(current, destination)
    return status(home)


def select_retained(home, package, expected_current, timeout):
    root = home / "packages/standalone"
    with base.install_lock(root, timeout):
        current = root / "current"
        empty_placeholder = (current.is_dir() and not current.is_junction() and not current.is_symlink()
                             and not any(current.iterdir()))
        if expected_current is None:
            if (current.exists() and not empty_placeholder) or (current.is_symlink() and not current.is_junction()):
                raise ValueError("selection is not missing; explicit repair expectation differs")
        elif current.resolve(strict=True) != expected_current.resolve(strict=True):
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
        if empty_placeholder:
            current.rename(current.with_name(".preserved-empty-current-" + uuid.uuid4().hex))
        if current.is_junction():
            base.retarget(current, package)
        else:
            base.create_junction(current, package)
    return status(home)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, default=Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")))
    parser.add_argument("--lock-timeout", type=float, default=30)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("status")
    freeze = commands.add_parser("freeze-controller", help="create an immutable source snapshot without installing it")
    freeze.add_argument("--output", type=Path, required=True)
    freeze.add_argument("--build-control", required=True)
    protect = commands.add_parser("protect")
    protect.add_argument("--expected-sha256", required=True)
    protect.add_argument("--expected-current")
    install = commands.add_parser("install", help="install a successful authenticated qualification artifact")
    install.add_argument("--run", type=int, required=True)
    install.add_argument("--version", required=True)
    qualify = commands.add_parser("qualify-candidate", help="qualify an authenticated build in private local homes without selecting it")
    qualify.add_argument("--run", type=int, required=True)
    qualify.add_argument("--version", required=True)
    qualify.add_argument("--output", type=Path, required=True)
    select = commands.add_parser("select-retained", help="manual package rollback; never restores databases")
    select.add_argument("--package", type=Path, required=True)
    previous = select.add_mutually_exclusive_group(required=True)
    previous.add_argument("--expected-current", type=Path)
    previous.add_argument("--expect-missing", action="store_true", help="explicit repair of an absent/dangling selection")
    commands.add_parser("qualify-pair", help="explicitly run one ephemeral plan diagnostic on the default local server")
    preparation = commands.add_parser("prepare", help="request an exact upstream version; never selects it")
    preparation.add_argument("--version", required=True)
    preparation.add_argument("--retry", action="store_true", help="explicitly retry a failed or unresolved build request")
    discover = commands.add_parser("discover", help="observe the latest release in an explicit stream; never selects it")
    discover.add_argument("--channel", required=True, choices=discovery.CHANNELS)
    latest = commands.add_parser("prepare-latest", help="discover and request the explicit stream's latest candidate")
    latest.add_argument("--channel", required=True, choices=discovery.CHANNELS)
    args = parser.parse_args()
    try:
        if not math.isfinite(args.lock_timeout) or not 0 <= args.lock_timeout <= 60:
            raise ValueError("invalid bounded lock timeout")
        home = args.home.resolve()
        if args.command == "freeze-controller":
            result = controller.freeze(args.output, args.build_control)
        elif args.command == "protect":
            result = base.protect(home, args.expected_sha256, args.expected_current, args.lock_timeout)
        elif args.command in ("install", "qualify-candidate"):
            from local_qualification import require_normal_user, qualify
            require_normal_user()
            current = home / "packages/standalone/current"
            previous = current.resolve(strict=True) if args.command == "install" else None
            output = (home / "packages/standalone/todo-visible-downloads" / uuid.uuid4().hex
                      if args.command == "install" else args.output.resolve())
            artifact, acquisition = github_artifact.download(args.run, output)
            upstream = github_artifact.upstream_commit(args.version)
            if base.read_json(artifact / "qualification.json").get("runtime_qualification") == "pending-local-runtime":
                artifact = qualify(artifact, acquisition, output / "qualified", args.version, upstream,
                                   verified_build_artifact, verified_artifact,
                                   home / "tmp/qualification-sockets" if args.command == "install" else output / "sockets")
            manifest = artifact / "qualification.json"
            if args.command == "qualify-candidate":
                qualification, _ = verified_artifact(artifact, base.sha256(manifest), acquisition["control_commit"], args.version, upstream)
                result = {"artifact": str(artifact), "manifest_sha256": base.sha256(manifest),
                          "qualification": "continuity-package-qualified" if qualification["kind"] == "continuity-candidate" else "render-qualified",
                          "selected": False}
            else:
                result = install_artifact(home, artifact, base.sha256(manifest),
                    acquisition["control_commit"], args.version, previous, args.lock_timeout, upstream)
        elif args.command == "select-retained":
            result = select_retained(home, args.package, args.expected_current, args.lock_timeout)
        elif args.command == "prepare":
            result = prepare.prepare(home, args.version, args.retry)
        elif args.command in ("discover", "prepare-latest"):
            observed = discovery.discover(args.channel)
            result = observed if args.command == "discover" else {
                "discovery": observed, "candidate": prepare.prepare(home, observed["upstream_version"])}
        elif args.command == "qualify-pair":
            root = home / "packages/standalone"
            selected = (root / "current").resolve(strict=True)
            matching = records(root, selected)
            receipt = matching[-1] if matching else None
            if not receipt or receipt.get("kind") not in ("render-qualified", "continuity-package-qualified"):
                raise ValueError("selected client has no qualified probe artifact")
            artifact = Path(receipt["artifact"])
            qualification, _ = verified_artifact(artifact, receipt["manifest_sha256"],
                receipt["control_commit"], base.package_metadata(selected)["version"].split("+", 1)[0], receipt["upstream_commit"])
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
