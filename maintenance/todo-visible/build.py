"""Materialize, qualify and package an explicitly selected upstream Windows build.

Run on a disposable Windows builder. The control checkout stays separate from the
upstream candidate; every generated package and evidence file is created afresh.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import time
import tomllib
import urllib.request

from maintain import inventory, new_json, read_json, sha256
from qualification import assess, results
import contract

ROOT = Path(__file__).resolve().parents[2]
CONTROL = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT / "maintenance/todo-continuity"))
sys.path.insert(0, str(ROOT / "maintenance/personal-preservation"))
TARGET = "x86_64-pc-windows-msvc"
UPSTREAM = "https://github.com/openai/codex.git"
# Elapsed seconds of each logged phase, recorded in the build provenance.
PHASES = []


def run(command, cwd, log=None, env=None, check=True):
    print("RUN " + " ".join(map(str, command)), flush=True)
    started = time.monotonic()
    process = subprocess.Popen(list(map(str, command)), cwd=cwd, env=env,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               text=True, encoding="utf-8", errors="replace")
    output = []
    stream = log.open("x", encoding="utf-8", newline="\n") if log else None
    try:
        for line in process.stdout:
            print(line, end="", flush=True)
            output.append(line)
            if stream:
                stream.write(line)
        code = process.wait()
    finally:
        if stream:
            stream.close()
    if log:
        PHASES.append({"log": log.name, "seconds": round(time.monotonic() - started, 1), "exit": code})
    if check and code:
        raise RuntimeError(f"command exited {code}: {command[0]}")
    return code, "".join(output)


def fetch(url, path):
    request = urllib.request.Request(url, headers={"User-Agent": "todo-visible-build"})
    with urllib.request.urlopen(request, timeout=120) as response, path.open("xb") as target:
        shutil.copyfileobj(response, target)


def normalize_workspace_lock(source):
    cargo = source / "codex-rs"
    # Cargo automatically includes local path dependencies not listed in members.
    # --no-deps works with an empty registry cache and does not resolve/fetch dependencies.
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--offline", "--locked", "--format-version", "1"],
        cwd=cargo, capture_output=True, text=True, encoding="utf-8", check=True, timeout=60,
    )
    metadata = json.loads(metadata.stdout)
    members = set(metadata["workspace_members"])
    versions = {p["name"]: p["version"] for p in metadata["packages"] if p["id"] in members}
    lock = cargo / "Cargo.lock"
    original_bytes = lock.read_bytes()
    original = original_bytes.decode("utf-8").replace("\r\n", "\n")
    before = tomllib.loads(original)
    blocks = original.split("[[package]]")
    changed = 0
    for index in range(1, len(blocks)):
        package = tomllib.loads("[[package]]" + blocks[index])["package"][0]
        if "source" not in package and package["name"] in versions:
            desired = versions[package["name"]]
            if package["version"] != desired:
                blocks[index], count = re.subn(r'(?m)^version = "[^"]+"$',
                                               f'version = "{desired}"', blocks[index], count=1)
                if count != 1:
                    raise ValueError("workspace normalization did not match one version")
                changed += 1
    normalized = "[[package]]".join(blocks)
    after = tomllib.loads(normalized)
    if [p for p in before["package"] if "source" in p] != [p for p in after["package"] if "source" in p]:
        raise ValueError("normalization changed an external dependency pin")
    # This is generated candidate build input, not an edit to the control checkout.
    lock.write_text(normalized, encoding="utf-8", newline="\n")
    return {"workspace_versions_normalized": changed, "effective_sha256": sha256(lock),
            "original_sha256": hashlib.sha256(original_bytes).hexdigest()}


def v8_environment(source, output, env):
    _, output_version = run([sys.executable, source / ".github/scripts/rusty_v8_bazel.py",
                             "resolved-v8-crate-version"], source)
    version = output_version.strip()
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("invalid resolved rusty_v8 version")
    prefix = f"rusty_v8_ptrcomp_sandbox_release_{TARGET}"
    names = [prefix + ".lib.gz", f"src_binding_ptrcomp_sandbox_release_{TARGET}.rs"]
    manifest = prefix + ".sha256"
    trusted = source / f"third_party/v8/rusty_v8_{version.replace('.', '_')}_release_manifests.sha256"
    trusted_rows = {line.split(maxsplit=1)[1].strip(): line.split()[0]
                    for line in trusted.read_text().splitlines() if line.strip()}
    destination = output / "v8"
    destination.mkdir()
    base = f"https://github.com/openai/codex/releases/download/rusty-v8-v{version}"
    fetch(f"{base}/{manifest}?cache_bust={time.time_ns()}", destination / manifest)
    if sha256(destination / manifest) != trusted_rows.get(manifest):
        raise ValueError("V8 manifest differs from the pinned upstream manifest digest")
    rows = {line.split(maxsplit=1)[1].strip(): line.split()[0]
            for line in (destination / manifest).read_text().splitlines() if line.strip()}
    if set(rows) != set(names):
        raise ValueError("unexpected V8 artifact manifest")
    for name in names:
        fetch(f"{base}/{name}?cache_bust={time.time_ns()}", destination / name)
        if sha256(destination / name) != rows[name]:
            raise ValueError(f"V8 checksum mismatch: {name}")
    env["RUSTY_V8_ARCHIVE"] = str(destination / names[0])
    env["RUSTY_V8_SRC_BINDING_PATH"] = str(destination / names[1])
    return {"version": version, "manifest_sha256": sha256(destination / manifest)}


def official_package(version, output):
    release_path = output / "upstream-release.json"
    fetch(f"https://api.github.com/repos/openai/codex/releases/tags/rust-v{version}", release_path)
    release = read_json(release_path)
    if release.get("tag_name") != f"rust-v{version}":
        raise ValueError("release metadata does not match requested version")
    assets = {asset["name"]: asset for asset in release["assets"]}
    archive = f"codex-package-{TARGET}.tar.gz"
    checksum_name = "codex-package_SHA256SUMS"
    for name in (checksum_name, archive):
        asset = assets[name]
        fetch(asset["browser_download_url"] + f"?cache_bust={time.time_ns()}", output / name)
        digest = asset.get("digest", "")
        if not digest.startswith("sha256:") or sha256(output / name) != digest[7:]:
            raise ValueError(f"release asset digest mismatch: {name}")
    rows = {line.split(maxsplit=1)[1].strip(): line.split()[0]
            for line in (output / checksum_name).read_text().splitlines() if line.strip()}
    if sha256(output / archive) != rows.get(archive):
        raise ValueError("official package checksum manifest mismatch")
    official = output / "official"
    official.mkdir()
    with tarfile.open(output / archive) as bundle:
        bundle.extractall(official, filter="data")
    return official, {"archive_sha256": sha256(output / archive),
                      "checksum_manifest_sha256": sha256(output / checksum_name)}


def build(args):
    from inventory import check as check_personal_inventory
    personal_inventory = check_personal_inventory(ROOT)
    local_request = read_json(args.local_request) if args.local_request else None
    run_id = None if local_request else int(os.environ["GITHUB_RUN_ID"])
    target = read_json(CONTROL / "target.json")
    version = args.version or target["upstream_version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", version):
        raise ValueError("invalid requested upstream version")
    expected_commit = args.commit or (target["upstream_commit"] if version == target["upstream_version"] else None)
    output = args.output.resolve() if args.output else ROOT / "scratch/todo-build"
    output.mkdir(parents=True, exist_ok=False)
    artifact = output / "artifact"
    artifact.mkdir()
    shutil.copyfile(ROOT / "maintenance/personal-preservation/inventory.json", artifact / "personal-inventory.json")
    new_json(artifact / "inventory-coverage.json", personal_inventory)
    logs = artifact / "logs"
    logs.mkdir()
    source = output / "source"
    _, control_commit = run(["git", "rev-parse", "HEAD"], ROOT)
    control_commit = control_commit.strip()
    if local_request:
        sys.path.insert(0, str(ROOT / "maintenance/todo-install"))
        from local_build import verify_request, clean_source
        # The parent producer pins the request digest; this process never re-derives it.
        if not args.local_request_sha256:
            raise ValueError("a local build requires the producer's pinned request digest")
        local_request = verify_request(args.local_request, args.local_request_sha256, control_commit)
        if (Path(local_request["output"]).resolve() != output or local_request["version"] != version
                or (Path(local_request["cache"]) / "t").resolve()
                != Path(os.environ.get("CARGO_TARGET_DIR") or ".").resolve()):
            raise ValueError("local build output, cache or version differs from its pinned request")
        clean_source()
        shutil.copyfile(args.local_request, artifact / "local-build-request.json")
    jobs = local_request["jobs"] if local_request else 2
    run(["git", "fetch", "--no-tags", "--depth=1", UPSTREAM, f"refs/tags/rust-v{version}"], ROOT)
    _, upstream_commit = run(["git", "rev-parse", "FETCH_HEAD^{commit}"], ROOT)
    upstream_commit = upstream_commit.strip()
    if expected_commit and upstream_commit != expected_commit:
        raise ValueError("upstream tag does not match the pinned commit")
    if local_request and upstream_commit != local_request["upstream_commit"]:
        raise ValueError("upstream tag does not match the local request's pinned commit")
    run(["git", "worktree", "add", "--detach", source, upstream_commit], ROOT)
    workspace_version = tomllib.loads((source / "codex-rs/Cargo.toml").read_text())["workspace"]["package"]["version"]
    if workspace_version != version:
        raise ValueError("upstream workspace version differs from requested release")
    ownership = contract.ownership_inputs()
    if {name: contract.source_digest(source / name) for name in ownership} != ownership:
        raise ValueError("candidate ownership/update mechanism changed; source review is required before eligibility")
    run(["git", "apply", "--check", CONTROL / "test-registration.patch"], source)
    run(["git", "apply", CONTROL / "test-registration.patch"], source)
    fixture = source / "codex-rs/tui/src/transcript_view/todo_visibility_tests.rs"
    if fixture.exists():
        raise ValueError("upstream already owns the downstream fixture path")
    shutil.copyfile(ROOT / "codex-rs/tui/src/transcript_view/todo_visibility_tests.rs", fixture)
    pair_fixture = source / "codex-rs/tui/src/chatwidget/tests/maintained_pair_check.rs"
    if pair_fixture.exists():
        raise ValueError("upstream already owns the downstream probe path")
    shutil.copyfile(ROOT / "codex-rs/tui/src/chatwidget/tests/maintained_pair_check.rs", pair_fixture)
    lock = normalize_workspace_lock(source)
    shutil.copyfile(source / "codex-rs/Cargo.lock", artifact / "effective-Cargo.lock")
    run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
         "-File", CONTROL / "check-installer-boundary.ps1",
         "-Installer", source / "scripts/install/install.ps1", "-Fixture", output / "installer-boundary"],
        ROOT, logs / "installer-boundary.log")
    expected = read_json(CONTROL / "scenarios.json")
    gate_inputs = contract.gate_inputs()
    env = os.environ.copy()
    env.update({"CARGO_PROFILE_RELEASE_DEBUG": "0", "CARGO_PROFILE_RELEASE_LTO": "false",
                "CARGO_INCREMENTAL": "0", "CARGO_NET_GIT_FETCH_WITH_CLI": "true",
                "CARGO_TERM_COLOR": "never", "STABLE_GIT_COMMIT": control_commit,
                "GCM_INTERACTIVE": "0", "GIT_TERMINAL_PROMPT": "0", "TODO_BUILD_JOBS": str(jobs)})
    v8 = v8_environment(source, output, env)
    command = ["cargo", "test", "--release", "--locked", "-p", "codex-tui", "--lib",
               "-j", str(jobs), "todo_visibility_", "--", "--test-threads=1"]
    controls = []

    def gate(name, override=False):
        gate_env = env.copy()
        gate_env.pop("TODO_VISIBILITY_CONTROL_UNCOLLAPSED", None)
        if override:
            gate_env["TODO_VISIBILITY_CONTROL_UNCOLLAPSED"] = "1"
        gate_env["TODO_VISIBILITY_FRAMES"] = str(artifact / "frames" / name)
        return run(command, source / "codex-rs", logs / f"{name}.log", gate_env, check=False)

    code, native = gate("unpatched")
    observed = results(native, expected)
    patch_required = not (code == 0 and all(value == "ok" for value in observed.values()))
    if patch_required:
        controls.append(assess(native, code, expected, "unpatched"))
        run(["git", "apply", "--check", CONTROL / "presentation.patch"], source)
        run(["git", "apply", CONTROL / "presentation.patch"], source)
    else:
        baseline = read_json(CONTROL / "baseline-evidence.json")
        if baseline.get("gate_inputs") != gate_inputs or not baseline.get("historical_controls_accepted"):
            raise ValueError("native upstream passes, but this gate has no qualified historical baseline")
        controls.append({"control": "upstream-native", "accepted": True, "scenarios": observed})
    # Materialize every committed native feature path, not just the presentation
    # exemption. Component checks run against this generated candidate tree.
    from materialize import apply_accepted_feature
    from check_core import check_components
    native_feature = apply_accepted_feature(source, artifact)
    component_checks = check_components(source, logs / "continuity", env, run)
    code, positive = gate("patched")
    controls.append(assess(positive, code, expected, "patched"))
    if upstream_commit != target["upstream_commit"]:
        baseline = read_json(CONTROL / "baseline-evidence.json")
        if (baseline.get("gate_inputs") != gate_inputs
                or baseline.get("upstream_commit") != target["upstream_commit"]
                or not baseline.get("historical_controls_accepted")):
            raise ValueError("active validator has no authenticated historical qualification baseline")
    code, negative = gate("uncollapsed", override=True)
    controls.append(assess(negative, code, expected, "uncollapsed"))
    # Final artifact is built after a normal-environment positive run, never a red-control state.
    code, positive = gate("final-positive")
    controls.append(assess(positive, code, expected, "patched"))
    executables = re.findall(r"Running unittests .*?\(([^\r\n]+\.exe)\)", positive)
    if len(executables) != 1:
        raise ValueError("cannot identify the exact qualified native test executable")
    probe = Path(executables[0]).resolve(strict=True)
    if not probe.is_relative_to(Path(env["CARGO_TARGET_DIR"]).resolve()):
        raise ValueError("native probe executable escaped the build output")
    probes = artifact / "probes"
    probes.mkdir()
    shutil.copyfile(probe, probes / "connected-check.exe")
    run(["cargo", "build", "--release", "--locked", "-p", "codex-cli", "-p", "codex-exec-server",
         "-p", "codex-code-mode-host", "--bins", "-j", str(jobs)],
        source / "codex-rs", logs / "cli-build.log", env)
    binaries = {f"bin/{name}.exe": Path(env["CARGO_TARGET_DIR"]) / f"release/{name}.exe"
                for name in ("codex", "codex-exec-server", "codex-code-mode-host")}
    built = binaries["bin/codex.exe"]
    official, release_integrity = official_package(version, output)
    historical = official
    historical_integrity = release_integrity
    if version != target["upstream_version"]:
        historical_output = output / "historical-stock"
        historical_output.mkdir()
        historical, historical_integrity = official_package(target["upstream_version"], historical_output)
    metadata = read_json(official / "codex-package.json")
    if (metadata.get("version") != version or metadata.get("entrypoint") != "bin/codex.exe"
            or metadata.get("execServer", "bin/codex-exec-server.exe") != "bin/codex-exec-server.exe"):
        raise ValueError("official package layout/version differs")
    package = artifact / "package"
    package.mkdir()
    for relative_name in inventory(official):
        if relative_name in binaries or relative_name in ("codex-package.json", "todo-visible-build.json"):
            continue
        destination = package / relative_name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(official / relative_name, destination)
    (package / "bin").mkdir(exist_ok=True)
    for name, executable in binaries.items():
        shutil.copyfile(executable, package / name)
    metadata["version"] = version + "+todo-preserved." + control_commit[:12]
    new_json(package / "codex-package.json", metadata)
    licenses = artifact / "licenses"
    licenses.mkdir()
    for name in ("LICENSE", "NOTICE"):
        if (source / name).is_file():
            shutil.copyfile(source / name, licenses / name)
            if not (package / name).exists():
                shutil.copyfile(source / name, package / name)
    provenance = {"kind": "downstream-source-build", "upstream_tag": "rust-v" + version,
                  "upstream_commit": upstream_commit, "control_commit": control_commit,
                  "cli_sha256": sha256(built), "lock": lock, "v8": v8,
                  "presentation_patch_applied": patch_required,
                  "presentation_patch_sha256": sha256(CONTROL / "presentation.patch"),
                  "native_feature": native_feature, "continuity_components": component_checks,
                  "personal_inventory": personal_inventory,
                  "personal_inventory_sha256": sha256(artifact / "personal-inventory.json"),
                  "runtime_binaries": {name: sha256(path) for name, path in binaries.items()},
                  "gate_inputs": gate_inputs, "official_inputs": release_integrity,
                  "ownership_inputs": ownership, "package_kind": "downstream-patched",
                  "installer_sha256": sha256(source / "scripts/install/install.ps1"),
                  "toolchain": (source / "codex-rs/rust-toolchain.toml").read_text(),
                  "python": sys.version,
                  "release_profile": {key: env[key] for key in env if key.startswith("CARGO_PROFILE_")},
                  "build_jobs": jobs, "phase_seconds": list(PHASES),
                  "repository": "Vyzerythe/codex", "run_id": run_id}
    if local_request:
        provenance["producer"] = {"kind": "local", "build_id": local_request["build_id"],
                                  "request_sha256": args.local_request_sha256}
    new_json(artifact / "build-provenance.json", provenance)
    new_json(package / "todo-visible-build.json", provenance)
    # The packaged executable itself must load from its final package layout.
    _, loaded_version = run([package / "bin/codex.exe", "--version"], package, logs / "package-version.log", env)
    if version not in loaded_version:
        raise ValueError("packaged CLI reports a different upstream version")
    from package_reads import qualify_packaged_reads
    fixtures = logs / "continuity/persisted-fixtures"
    cold_package = qualify_packaged_reads(package, fixtures, logs / "packaged-cold")
    try:
        qualify_packaged_reads(historical, fixtures, logs / "stock-backend-control")
    except ValueError as error:
        if "does not advertise native todo snapshot version 1" not in str(error):
            raise
        stock_backend_control = {"control": "stock-backend", "accepted": True, "reason": str(error)}
    else:
        raise ValueError("stock-backend negative control unexpectedly satisfied the downstream capability")
    new_json(artifact / "packaged-cold.json", cold_package)
    if local_request:
        clean_source()
        if run(["git", "rev-parse", "HEAD"], ROOT)[1].strip() != control_commit:
            raise ValueError("local source revision changed before evidence publication")
    new_json(artifact / "qualification.json", {
        "schema": 1, "kind": "continuity-candidate", "requirement": native_feature["requirement"],
        "render_requirement": target["requirement"],
        "upstream_version": version, "upstream_commit": upstream_commit,
        "control_commit": control_commit, "gate_inputs": gate_inputs,
        "historical_controls_accepted": True, "controls": controls,
        "ownership_inputs": ownership, "package_kind": "downstream-patched",
        "native_feature": native_feature, "continuity_components": component_checks,
        "personal_inventory_sha256": sha256(artifact / "personal-inventory.json"),
        "inventory_coverage_sha256": sha256(artifact / "inventory-coverage.json"),
        "packaged_cold_sha256": sha256(artifact / "packaged-cold.json"),
        "runtime_qualification": "pending-local-runtime",
        "historical_stock_inputs": historical_integrity,
        "stock_backend_control": stock_backend_control,
        "provenance_sha256": sha256(artifact / "build-provenance.json"),
        "files": inventory(package), "logs": inventory(logs), "probes": inventory(probes), "licenses": inventory(licenses),
        "connected_pairing_qualified": False, "repository": "Vyzerythe/codex",
        "installer_ownership_boundary_qualified": True,
        "run_id": run_id,
        **({"producer": provenance["producer"]} if local_request else {}),
    })
    print("TODO_CONTINUITY_CANDIDATE_COMPLETE " + sha256(artifact / "qualification.json"), flush=True)


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version")
    parser.add_argument("--commit")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--local-request", type=Path)
    parser.add_argument("--local-request-sha256")
    build(parser.parse_args())
