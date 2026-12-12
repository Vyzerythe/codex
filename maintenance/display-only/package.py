"""Lean display-only Codex Windows build helper: boundary guard, lock normalization,
test-output verification (including negative control), and same-version official package assembly.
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

TARGET = "x86_64-pc-windows-msvc"
ANSI_RE = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def check_boundary(repo: Path, base_ref: str) -> list[str]:
    """Fail closed if base_ref is missing, HEAD does not descend from base_ref,
    codex-rs/ diff is empty, or any changed path under codex-rs/ escapes codex-rs/tui/."""
    base_commit = subprocess.run(
        ["git", "rev-parse", "--verify", f"{base_ref}^{{commit}}"],
        cwd=repo, capture_output=True, text=True, encoding="utf-8",
    )
    if base_commit.returncode != 0 or not base_commit.stdout.strip():
        raise ValueError(f"base ref did not resolve cleanly: {base_ref}")
    anc = subprocess.run(
        ["git", "merge-base", "--is-ancestor", base_commit.stdout.strip(), "HEAD"],
        cwd=repo, capture_output=True, text=True, encoding="utf-8",
    )
    if anc.returncode != 0:
        raise ValueError(f"HEAD does not descend from {base_ref} ({base_commit.stdout.strip()})")
    diff = subprocess.run(
        ["git", "diff", "--name-only", f"{base_commit.stdout.strip()}..HEAD", "--", "codex-rs/"],
        cwd=repo, capture_output=True, text=True, encoding="utf-8",
    )
    if diff.returncode != 0:
        raise ValueError(f"git diff failed: {diff.stderr.strip()}")
    paths = [ln.strip() for ln in diff.stdout.splitlines() if ln.strip()]
    if not paths:
        raise ValueError("empty feature delta under codex-rs/")
    outside = [p for p in paths if not p.startswith("codex-rs/tui/")]
    if outside:
        raise ValueError(f"codex-rs changes outside codex-rs/tui/: {outside}")
    return paths


def normalize_workspace_lock(repo: Path) -> dict:
    """Align local workspace package versions in codex-rs/Cargo.lock with codex-rs/Cargo.toml
    without altering any external dependency pin."""
    cargo = repo / "codex-rs"
    meta = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--offline", "--locked", "--format-version", "1"],
        cwd=cargo, capture_output=True, text=True, encoding="utf-8", check=True, timeout=60,
    )
    data = json.loads(meta.stdout)
    members = set(data["workspace_members"])
    versions = {p["name"]: p["version"] for p in data["packages"] if p["id"] in members}
    lock = cargo / "Cargo.lock"
    original_bytes = lock.read_bytes()
    original = original_bytes.decode("utf-8").replace("\r\n", "\n")
    before = tomllib.loads(original)
    blocks = original.split("[[package]]")
    changed = 0
    for idx in range(1, len(blocks)):
        pkg = tomllib.loads("[[package]]" + blocks[idx])["package"][0]
        if "source" not in pkg and pkg["name"] in versions:
            desired = versions[pkg["name"]]
            if pkg["version"] != desired:
                blocks[idx], count = re.subn(
                    r'(?m)^version = "[^"]+"$', f'version = "{desired}"', blocks[idx], count=1,
                )
                if count != 1:
                    raise ValueError(f"failed to normalize version for workspace package {pkg['name']}")
                changed += 1
    normalized = "[[package]]".join(blocks)
    after = tomllib.loads(normalized)
    if [p for p in before["package"] if "source" in p] != [p for p in after["package"] if "source" in p]:
        raise ValueError("lock normalization modified an external dependency pin")
    lock.write_text(normalized, encoding="utf-8", newline="\n")
    return {
        "workspace_versions_normalized": changed,
        "original_sha256": hashlib.sha256(original_bytes).hexdigest(),
        "effective_sha256": sha256_file(lock),
    }


def check_test_output(kind: str, exit_code: int, text: str) -> dict:
    """Validate exact Cargo test results, including the uncollapsed negative control."""
    clean = ANSI_RE.sub("", text)
    found = {}
    for line in clean.splitlines():
        m = re.match(r"^test (\S+) \.\.\. (ok|FAILED|ignored)\s*$", line)
        if m:
            found[m.group(1)] = m.group(2)
    if "ignored" in found.values():
        raise ValueError(f"{kind}: a required test was ignored: {found}")

    if kind in ("pinned-plan", "footer"):
        if kind == "pinned-plan":
            cases = ("live_replacement", "lifecycle", "window", "space", "background")
            required = {f"chatwidget::tests::pinned_plan::pinned_plan_{case}" for case in cases}
            required.add("app::tests::pinned_plan_first_child_selection")
        else:
            cases = ("hung_read_is_not_retried_while_outstanding",
                     "timeouts_retry_after_late_replies_during_backoff",
                     "transport_error_stops_immediately")
            required = {f"chatwidget::statusline_reader::tests::statusline_{case}" for case in cases}
        if exit_code != 0 or not required.issubset(found) or any(v != "ok" for v in found.values()):
            raise ValueError(f"{kind} failed (rc={exit_code}), missing={required - found.keys()}, {found}")
        return {"kind": kind, "count": len(found), "accepted": True}
    if kind == "todo-positive":
        matched = {k: v for k, v in found.items() if "::todo_visibility_" in k or k.startswith("todo_visibility_")}
        if exit_code != 0 or len(matched) != 7 or any(v != "ok" for v in matched.values()):
            raise ValueError(f"todo-positive expected 7 ok tests (rc=0), got rc={exit_code}, {matched}")
        return {"kind": kind, "count": len(matched), "accepted": True}
    if kind == "todo-negative":
        matched = {k: v for k, v in found.items() if "::todo_visibility_" in k or k.startswith("todo_visibility_")}
        target = [v for k, v in matched.items() if k.endswith("todo_visibility_ordinary_tools_stay_collapsed")]
        if exit_code == 0 or target != ["FAILED"]:
            raise ValueError(
                f"todo-negative control must exit nonzero and fail todo_visibility_ordinary_tools_stay_collapsed; "
                f"got rc={exit_code}, target={target}, all={matched}"
            )
        return {"kind": kind, "count": len(matched), "control_failed_as_expected": True, "accepted": True}
    if kind == "quiet-handoff":
        matched = {k: v for k, v in found.items() if "quiet_handoff_" in k}
        if exit_code != 0 or len(matched) != 5 or any(v != "ok" for v in matched.values()):
            raise ValueError(f"quiet-handoff expected 5 ok tests (rc=0), got rc={exit_code}, {matched}")
        return {"kind": kind, "count": len(matched), "accepted": True}
    if kind == "quiet-audit":
        matched = {k: v for k, v in found.items() if "quiet_hook_audit_" in k}
        if exit_code != 0 or len(matched) != 2 or any(v != "ok" for v in matched.values()):
            raise ValueError(f"quiet-audit expected 2 ok tests (rc=0), got rc={exit_code}, {matched}")
        return {"kind": kind, "count": len(matched), "accepted": True}
    raise ValueError(f"unknown check kind: {kind}")


def _fetch(url: str, dest: Path, *, auth_token: str | None = None) -> None:
    headers = {"User-Agent": "codex-display-only-build"}
    if auth_token:
        headers["Authorization"] = f"Bearer {auth_token}"
        headers["Accept"] = "application/vnd.github+json"
    req = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(req, timeout=180) as resp, dest.open("wb") as out:
        shutil.copyfileobj(resp, out)


def fetch_official_package(version: str, work_dir: Path) -> tuple[Path, dict]:
    work_dir = work_dir.resolve()
    work_dir.mkdir(parents=True, exist_ok=True)
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN") or None
    release_json = work_dir / "upstream-release.json"
    _fetch(
        f"https://api.github.com/repos/openai/codex/releases/tags/rust-v{version}",
        release_json,
        auth_token=token,
    )
    release = json.loads(release_json.read_text(encoding="utf-8"))
    if release.get("tag_name") != f"rust-v{version}":
        raise ValueError(f"unexpected upstream tag: {release.get('tag_name')}")
    assets = {a["name"]: a for a in release.get("assets") or []}
    archive = f"codex-package-{TARGET}.tar.gz"
    sums = "codex-package_SHA256SUMS"
    for name in (sums, archive):
        if name not in assets:
            raise ValueError(f"missing expected upstream release asset: {name}")
        asset = assets[name]
        # Public release asset URLs redirect to blob storage; omit API auth headers on asset downloads.
        _fetch(asset["browser_download_url"] + f"?cache_bust={time.time_ns()}", work_dir / name)
        digest = asset.get("digest", "")
        if digest.startswith("sha256:") and sha256_file(work_dir / name) != digest[7:]:
            raise ValueError(f"GitHub release digest mismatch for {name}")
    rows = {
        ln.split(maxsplit=1)[1].strip(): ln.split()[0]
        for ln in (work_dir / sums).read_text(encoding="utf-8").splitlines()
        if ln.strip()
    }
    archive_sha = sha256_file(work_dir / archive)
    if archive_sha != rows.get(archive):
        raise ValueError(f"SHA256SUMS mismatch for {archive}")
    extracted = work_dir / "official"
    if extracted.exists():
        shutil.rmtree(extracted)
    extracted.mkdir(parents=True, exist_ok=True)
    with tarfile.open(work_dir / archive) as tf:
        tf.extractall(extracted, filter="data")
    integrity = {
        "version": version,
        "archive_sha256": archive_sha,
        "checksum_manifest_sha256": sha256_file(work_dir / sums),
        "authenticated_api": bool(token),
    }
    (work_dir / "official-integrity.json").write_text(json.dumps(integrity, indent=2) + "\n", encoding="utf-8", newline="\n")
    return extracted, integrity


def assemble_package(
    *,
    version: str,
    commit: str,
    binary: Path,
    output_dir: Path,
    official_dir: Path | None = None,
    skip_smoke: bool = False,
) -> dict:
    """Assemble immutable <version>+display-only.<short-sha> Windows package from the same-version
    official package, replacing ONLY bin/codex.exe and reconciling codex-package.json and
    codex-resources/voice/manifest.json."""
    output_dir = output_dir.resolve()
    output_dir.mkdir(parents=True, exist_ok=True)
    if official_dir is None:
        official_dir, upstream_integrity = fetch_official_package(version, output_dir / "upstream")
    else:
        integrity_file = official_dir.parent / "official-integrity.json"
        if integrity_file.is_file():
            upstream_integrity = json.loads(integrity_file.read_text(encoding="utf-8"))
            upstream_integrity["local_official_dir"] = str(official_dir)
        else:
            upstream_integrity = {"local_official_dir": str(official_dir)}

    short_sha = commit[:12]
    pkg_version = f"{version}+display-only.{short_sha}"
    pkg_dir_name = f"{pkg_version}-{TARGET}"
    package = output_dir / pkg_dir_name
    if package.exists():
        shutil.rmtree(package)
    shutil.copytree(official_dir, package)

    meta_path = package / "codex-package.json"
    meta = json.loads(meta_path.read_text(encoding="utf-8"))
    if meta.get("version") != version or meta.get("entrypoint") != "bin/codex.exe":
        raise ValueError(f"unexpected official codex-package.json: {meta}")

    stock_cli = package / "bin" / "codex.exe"
    upstream_cli_sha = sha256_file(stock_cli) if stock_cli.is_file() else None
    shutil.copy2(binary, stock_cli)
    new_cli_sha = sha256_file(stock_cli)

    meta["version"] = pkg_version
    meta_path.write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8", newline="\n")

    voice_manifest = package / "codex-resources" / "voice" / "manifest.json"
    voice_reconciled = False
    if voice_manifest.is_file():
        vm = json.loads(voice_manifest.read_text(encoding="utf-8"))
        if not (isinstance(vm, dict) and isinstance(vm.get("sha256"), dict) and "bin/codex.exe" in vm["sha256"]):
            raise ValueError(f"unexpected voice/manifest.json shape (missing sha256['bin/codex.exe']): {voice_manifest}")
        vm["sha256"]["bin/codex.exe"] = new_cli_sha
        voice_manifest.write_text(json.dumps(vm, indent=2) + "\n", encoding="utf-8", newline="\n")
        voice_reconciled = True

    if not skip_smoke:
        proc = subprocess.run([str(stock_cli), "--version"], capture_output=True, text=True, encoding="utf-8", check=True)
        if version not in (proc.stdout or ""):
            raise ValueError(f"packaged codex.exe --version did not report {version}: {proc.stdout!r}")

    receipt = {
        "schemaVersion": 1,
        "kind": "display-only-windows-package",
        "upstreamVersion": version,
        "packageVersion": pkg_version,
        "commit": commit,
        "target": TARGET,
        "cliSha256": new_cli_sha,
        "upstreamCliSha256": upstream_cli_sha,
        "voiceManifestReconciled": voice_reconciled,
        "upstreamIntegrity": upstream_integrity,
    }
    (package / "display-only-build.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8", newline="\n")

    archive_path = output_dir / f"{pkg_dir_name}.tar.gz"
    with tarfile.open(archive_path, "w:gz") as tf:
        tf.add(package, arcname=pkg_dir_name)
    receipt["archiveName"] = archive_path.name
    receipt["archiveSha256"] = sha256_file(archive_path)
    (output_dir / "display-only-build.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8", newline="\n")
    return receipt


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_b = sub.add_parser("check-boundary")
    p_b.add_argument("--repo", type=Path, default=Path("."))
    p_b.add_argument("--base", required=True)

    p_l = sub.add_parser("normalize-lock")
    p_l.add_argument("--repo", type=Path, default=Path("."))

    p_t = sub.add_parser("check-test-output")
    p_t.add_argument("--kind", required=True, choices=("todo-positive", "todo-negative", "pinned-plan", "footer", "quiet-handoff", "quiet-audit"))
    p_t.add_argument("--exit-code", type=int, required=True)
    p_t.add_argument("--log", type=Path, required=True)

    p_f = sub.add_parser("fetch-official")
    p_f.add_argument("--version", required=True)
    p_f.add_argument("--output", type=Path, required=True)

    p_a = sub.add_parser("assemble")
    p_a.add_argument("--version", required=True)
    p_a.add_argument("--commit", required=True)
    p_a.add_argument("--binary", type=Path, required=True)
    p_a.add_argument("--output", type=Path, required=True)
    p_a.add_argument("--official-dir", type=Path, default=None)
    p_a.add_argument("--skip-smoke", action="store_true")

    a = ap.parse_args(argv)
    if a.cmd == "check-boundary":
        paths = check_boundary(a.repo.resolve(), a.base)
        print(json.dumps({"ok": True, "count": len(paths), "paths": paths}, indent=2))
    elif a.cmd == "normalize-lock":
        print(json.dumps(normalize_workspace_lock(a.repo.resolve()), indent=2))
    elif a.cmd == "check-test-output":
        res = check_test_output(a.kind, a.exit_code, a.log.read_text(encoding="utf-8", errors="replace"))
        print(json.dumps(res, indent=2))
    elif a.cmd == "fetch-official":
        extracted, integrity = fetch_official_package(a.version, a.output.resolve())
        print(json.dumps({"official_dir": str(extracted), "integrity": integrity}, indent=2))
    elif a.cmd == "assemble":
        res = assemble_package(
            version=a.version, commit=a.commit, binary=a.binary.resolve(),
            output_dir=a.output.resolve(), official_dir=a.official_dir.resolve() if a.official_dir else None,
            skip_smoke=a.skip_smoke,
        )
        print(json.dumps(res, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
