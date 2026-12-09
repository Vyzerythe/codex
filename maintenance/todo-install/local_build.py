"""Build and qualify locally with explicit, pinned source identity; never select a package.

`start` freezes the committed controller, writes an immutable request, pins its digest,
runs the existing builder at below-normal priority under a free-space floor, then runs
normal-user runtime qualification. `qualify` retries runtime qualification of a retained
build in a new attempt directory. Original build evidence is never rewritten.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "todo-visible"))
import contract
import controller
import maintain as base
from local_qualification import require_normal_user

ROOT = contract.ROOT
TOOLCHAIN = "1.99.1"
DEFAULT_BASE = Path(r"D:\codex-builds")
# Windows MAX_PATH leaves 259 usable characters; the longest tracked source path is
# 193 characters, so the source prefix (trailing separator included) may use 66.
MAX_SOURCE_PREFIX = 66
# Cargo checks git dependencies out with libgit2, which enforces the legacy path
# limit (259 characters). rusty_v8's checkout prefix is
# <cargo home>\git\checkouts\rusty_v8-<16 hex>\<7 hex>\ (cargo home + 49 characters,
# trailing separator included) and its deepest file, measured over the complete
# checkout with submodules, adds 199, so the cargo home may use at most 11 characters.
# The director chose D:\c (2026-12-09), the hosted workflow's own cargo home;
# compiled output stays under DEFAULT_BASE.
DEFAULT_CARGO_HOME = Path(r"D:\c")
MAX_CARGO_HOME = 11
MIN_FREE_BYTES = 10 * 1024 ** 3
MAX_JOBS = 32
BELOW_NORMAL_PRIORITY_CLASS = 0x00004000
REQUEST_FIELDS = {"schema", "kind", "build_id", "control_commit", "version", "upstream_commit",
                  "gate_inputs", "ownership_inputs", "controller_sha256", "compiler",
                  "msvc_setup_sha256", "output", "cache", "cargo_home", "jobs", "started_at_ns",
                  "free_bytes"}


def clean_source():
    paths = ["codex-rs", "maintenance", ".github/actions/setup-msvc-env"]
    if controller.git(ROOT, "status", "--porcelain", "--untracked-files=all", "--", *paths).strip():
        raise ValueError("local build source must be committed and clean")


def valid_jobs(value):
    return type(value) is int and 1 <= value <= MAX_JOBS


def verify_request(path, expected_sha256, commit):
    """Accept only the exact pinned request for the accepted source, gates and producer."""
    if not (isinstance(expected_sha256, str) and re.fullmatch(r"[0-9a-f]{64}", expected_sha256)):
        raise ValueError("local build request digest is not pinned")
    if base.sha256(path) != expected_sha256:
        raise ValueError("local build request identity differs")
    row = base.read_json(path)
    if (set(row) != REQUEST_FIELDS or row.get("schema") != 1
            or row.get("kind") != "local-codex-build-request"
            or row.get("control_commit") != commit
            or not re.fullmatch(r"[0-9a-f]{32}", row.get("build_id", ""))
            or not re.fullmatch(r"[0-9a-f]{40}", row.get("upstream_commit", ""))
            or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", row.get("version", ""))
            or not valid_jobs(row.get("jobs"))
            or not all(isinstance(row.get(k), str) and Path(row[k]).is_absolute()
                       for k in ("output", "cache", "cargo_home"))
            or len(row["cargo_home"]) > MAX_CARGO_HOME
            or row.get("gate_inputs") != contract.gate_inputs()
            or row.get("ownership_inputs") != contract.ownership_inputs()):
        raise ValueError("local build request does not match accepted source and gates")
    return row


def source_prefix_fits(root):
    """The candidate source lives at root/build/source; keep every tracked path under MAX_PATH."""
    return len(str(Path(root) / "build" / "source")) + 1 <= MAX_SOURCE_PREFIX


def _key(path):
    return Path(os.path.normcase(os.path.abspath(path)))


def _redirected_between(path, stop):
    """True when any existing component from path up to (and including) stop is a link or junction."""
    current = Path(os.path.abspath(path))
    stop = _key(stop)
    while True:
        if (current.is_symlink() or current.is_junction()):
            return True
        if _key(current) == stop or current.parent == current:
            return False
        current = current.parent


def confine(root, cache, base_dir=DEFAULT_BASE, source=ROOT, home=None):
    """Refuse output or cache outside the approved base, behind links, overlapping, or too deep."""
    home = Path(home or os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    root, cache, base_dir = Path(os.path.abspath(root)), Path(os.path.abspath(cache)), Path(os.path.abspath(base_dir))
    if not base_dir.is_dir() or base_dir.is_symlink() or base_dir.is_junction():
        raise ValueError("local build base is missing or redirected")
    for label, path in (("output", root), ("cache", cache)):
        if not _key(path).is_relative_to(_key(base_dir)) or _key(path) == _key(base_dir):
            raise ValueError(f"local build {label} must be inside {base_dir}")
        if _redirected_between(path, base_dir):
            raise ValueError(f"local build {label} is behind a redirected path")
    if root.exists() or root.is_symlink() or root.is_junction():
        raise ValueError("local build output must be new")
    for a, b in ((root, cache), (cache, root)):
        if _key(a).is_relative_to(_key(b)):
            raise ValueError("local build output and cache must not contain each other")
    for label, protected in (("source checkout", source), ("Codex home", home)):
        for path in (root, cache):
            if _key(path).is_relative_to(_key(protected)) or _key(protected).is_relative_to(_key(path)):
                raise ValueError(f"local build paths must not overlap the {label}")
    if not source_prefix_fits(root):
        raise ValueError(f"local build source prefix exceeds {MAX_SOURCE_PREFIX} characters; choose a shorter root")
    if len(os.fsencode(root / "s" / ("x" * 12 + ".sock"))) >= 104:
        raise ValueError("choose a shorter local build path for native qualification sockets")
    return root, cache


def confine_cargo_home(cargo_home, root, cache, source=ROOT, home=None):
    """The short cargo home must fit the checkout budget, sit behind no link and overlap nothing owned."""
    home = Path(home or os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    cargo_home = Path(os.path.abspath(cargo_home))
    if len(str(cargo_home)) > MAX_CARGO_HOME:
        raise ValueError(f"cargo home exceeds {MAX_CARGO_HOME} characters; git dependency checkouts would not fit")
    if _redirected_between(cargo_home, cargo_home.anchor):
        raise ValueError("cargo home is behind a redirected path")
    for label, other in (("build output", root), ("build cache", cache), ("source checkout", source),
                         ("Codex home", home)):
        if _key(cargo_home).is_relative_to(_key(other)) or _key(other).is_relative_to(_key(cargo_home)):
            raise ValueError(f"cargo home must not overlap the {label}")
    return cargo_home


def _kill_tree(process):
    if os.name == "nt":
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True, timeout=60)
    else:
        process.kill()
    process.wait(timeout=60)


def run_watched(command, cwd, env, log, watch_path, floor=MIN_FREE_BYTES, interval=15.0):
    """Run the owned build at below-normal priority; stop it if free space falls below the floor."""
    flags = (BELOW_NORMAL_PRIORITY_CLASS | subprocess.CREATE_NO_WINDOW) if os.name == "nt" else 0
    with Path(log).open("xb") as stream:
        process = subprocess.Popen(command, cwd=cwd, env=env, stdout=stream, stderr=subprocess.STDOUT,
                                   creationflags=flags)
        try:
            while True:
                try:
                    code = process.wait(timeout=interval)
                    break
                except subprocess.TimeoutExpired:
                    pass
                free = shutil.disk_usage(watch_path).free
                if free < floor:
                    _kill_tree(process)
                    raise RuntimeError(f"free space {free} fell below the {floor}-byte floor; "
                                       f"the owned build was stopped and its log retained at {log}")
        except BaseException:
            if process.poll() is None:
                _kill_tree(process)
            raise
    if code:
        raise RuntimeError(f"local build exited {code}; inspect {log}")


def attempt_directory(root):
    """First unused runtime-qualification directory; earlier attempts are retained."""
    first = Path(root) / "qualified"
    if not first.exists():
        return first
    for number in range(2, 1000):
        candidate = Path(root) / f"qualified-{number}"
        if not candidate.exists() and not candidate.is_symlink():
            return candidate
    raise ValueError("too many retained qualification attempts")


def tree_bytes(path):
    total = 0
    for folder, _, files in os.walk(path):
        for name in files:
            try:
                total += os.lstat(os.path.join(folder, name)).st_size
            except OSError:
                pass
    return total


def qualify_root(root, request_sha256):
    import command
    from local_qualification import qualify
    request = verify_request(root / "request.json", request_sha256, contract.control_commit())
    snapshot = controller.verify(root / "controller", request["controller_sha256"])
    if snapshot["accepted_control_commit"] != request["control_commit"]:
        raise ValueError("local controller snapshot differs from build request")
    artifact = root / "build/artifact"
    manifest_sha256 = base.sha256(artifact / "qualification.json")
    acquisition = {"kind": "local-build", "control_commit": request["control_commit"],
                   "request_sha256": request_sha256, "build_manifest_sha256": manifest_sha256}

    def verify_build(directory, identity, commit, version, upstream):
        record, metadata = command.verified_build_artifact(directory, identity, commit, version, upstream)
        verify_request(directory / "local-build-request.json", request_sha256, commit)
        producer = {"kind": "local", "build_id": request["build_id"], "request_sha256": request_sha256}
        if (record.get("producer") != producer or record.get("run_id") is not None
                or base.read_json(directory / "build-provenance.json").get("producer") != producer):
            raise ValueError("local producer identity differs")
        return record, metadata

    output = attempt_directory(root)
    (root / "s").mkdir(exist_ok=True)
    completed = qualify(artifact, acquisition, output, request["version"], request["upstream_commit"],
                        verify_build, command.verified_artifact, root / "s")
    result = {"artifact": str(completed), "manifest_sha256": base.sha256(completed / "qualification.json"),
              "request_sha256": request_sha256, "qualification": "continuity-package-qualified", "selected": False}
    base.new_json(output.with_name(output.name + "-result.json"), result)
    return result


def start(root, cache, version, jobs, base_dir=DEFAULT_BASE, cargo_home=DEFAULT_CARGO_HOME):
    require_normal_user()
    if not valid_jobs(jobs):
        raise ValueError(f"compile job count must be between 1 and {MAX_JOBS}")
    clean_source()
    root, cache = confine(root, cache, base_dir)
    cargo_home = confine_cargo_home(cargo_home, root, cache)
    free = shutil.disk_usage(base_dir).free
    if free < MIN_FREE_BYTES:
        raise ValueError("free space is already below the build floor")
    root.mkdir(parents=True, exist_ok=False)
    cache.mkdir(parents=True, exist_ok=True)
    cargo_home.mkdir(exist_ok=True)
    env = os.environ.copy()
    # Short target folder, as in the hosted workflow: cmake-built native crates
    # create deep paths under it.
    env.update({"RUSTUP_TOOLCHAIN": TOOLCHAIN, "CARGO_HOME": str(cargo_home),
                "CARGO_TARGET_DIR": str(cache / "t"), "TEMP": str(cache / "tmp"),
                "TMP": str(cache / "tmp"), "PYTHONUTF8": "1", "PYTHONDONTWRITEBYTECODE": "1"})
    (cache / "tmp").mkdir(exist_ok=True)
    compiler = subprocess.run(["rustc", "-vV"], env=env, check=True, capture_output=True,
                              text=True, timeout=30).stdout
    if not compiler.startswith("rustc " + TOOLCHAIN + " "):
        raise ValueError("local compiler differs from pinned toolchain")
    export = root / "msvc-environment.txt"
    env["GITHUB_ENV"] = str(export)
    setup = ROOT / ".github/actions/setup-msvc-env/setup-msvc-env.ps1"
    # Windows PowerShell's default client policy refuses scripts; bypass for this
    # process only, for this committed, clean-checked script.
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                    "-File", str(setup),
                    "-Target", "x86_64-pc-windows-msvc"], env=env, check=True, timeout=180)
    for line in export.read_text(encoding="utf-8-sig").splitlines():
        name, value = line.split("=", 1)
        env[name] = value
    env.pop("GITHUB_ENV")
    if not shutil.which("cl.exe", path=env.get("PATH")):
        raise ValueError("MSVC compiler was not exposed by the existing setup script")
    commit = controller.git(ROOT, "rev-parse", "HEAD").decode().strip()
    frozen = controller.freeze(root / "controller", commit)
    target = base.read_json(ROOT / "maintenance/todo-visible/target.json")
    version = version or target["upstream_version"]
    if version == target["upstream_version"]:
        upstream = target["upstream_commit"]
    else:
        import github_artifact
        upstream = github_artifact.upstream_commit(version)
    base.new_json(root / "request.json", {"schema": 1, "kind": "local-codex-build-request",
        "build_id": uuid.uuid4().hex, "control_commit": commit, "version": version,
        "upstream_commit": upstream, "gate_inputs": contract.gate_inputs(),
        "ownership_inputs": contract.ownership_inputs(),
        "controller_sha256": frozen["controller_sha256"], "compiler": compiler,
        "msvc_setup_sha256": base.sha256(setup), "output": str(root / "build"), "cache": str(cache),
        "cargo_home": str(cargo_home), "jobs": jobs, "started_at_ns": time.time_ns(), "free_bytes": free})
    request_sha256 = base.sha256(root / "request.json")
    print(json.dumps({"request_sha256": request_sha256, "root": str(root),
                      "build_log": str(root / "build.log"), "selected": False}), flush=True)
    started = time.monotonic()
    args = [sys.executable, "-B", str(ROOT / "maintenance/todo-visible/build.py"),
            "--version", version, "--output", str(root / "build"),
            "--local-request", str(root / "request.json"), "--local-request-sha256", request_sha256]
    try:
        run_watched(args, ROOT, env, root / "build.log", cache)
    finally:
        base.new_json(root / "producer-record.json", {
            "request_sha256": request_sha256, "build_seconds": round(time.monotonic() - started, 1),
            "free_bytes_before": free, "free_bytes_after": shutil.disk_usage(base_dir).free,
            "output_bytes": tree_bytes(root), "cache_bytes": tree_bytes(cache),
            "cargo_home_bytes": tree_bytes(cargo_home), "jobs": jobs})
    if controller.git(ROOT, "rev-parse", "HEAD").decode().strip() != commit:
        raise ValueError("source revision changed during local compilation")
    clean_source()
    return qualify_root(root, request_sha256)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    build = commands.add_parser("start")
    build.add_argument("--root", type=Path, required=True)
    build.add_argument("--cache", type=Path, required=True)
    build.add_argument("--version")
    build.add_argument("--jobs", type=int, required=True)
    build.add_argument("--cargo-home", type=Path, default=DEFAULT_CARGO_HOME)
    qualify = commands.add_parser("qualify", help="retry runtime qualification in a new attempt directory")
    qualify.add_argument("--root", type=Path, required=True)
    qualify.add_argument("--request-sha256", required=True)
    args = parser.parse_args()
    require_normal_user()
    result = (start(args.root, args.cache, args.version, args.jobs, cargo_home=args.cargo_home)
              if args.operation == "start"
              else qualify_root(args.root.resolve(strict=True), args.request_sha256))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
