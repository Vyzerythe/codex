"""Check native downstream coverage; this is never a package qualification receipt."""
import argparse
import json
from pathlib import Path, PurePosixPath
import re
import subprocess

ROOT = Path(__file__).resolve().parents[2]
REQUIRED_FEATURES = {
    "visible-todos", "durable-todo-continuity", "quiet-handoff-and-audits",
    "authenticated-backend-pairing", "reproducible-build-inputs",
}


def validate(record, changed_paths):
    if record.get("schema") != 1 or record.get("requirement") != "personal-codex-preservation/v3":
        raise ValueError("unsupported personal preservation inventory")
    source = record.get("source", {})
    if source.get("repository") != "Vyzerythe/codex" or not re.fullmatch(
            r"[0-9a-f]{40}", source.get("upstream_commit", "")):
        raise ValueError("inventory has no exact canonical upstream baseline")
    features = record.get("features", [])
    identities = [feature.get("id") for feature in features]
    if len(identities) != len(set(identities)) or set(identities) != REQUIRED_FEATURES:
        raise ValueError("personal feature inventory is incomplete or duplicated")
    owners = {}
    for feature in features:
        if (not feature.get("origin_commits") or not feature.get("requirements")
                or not feature.get("gates") or not feature.get("evidence_scope")
                or not feature.get("state")):
            raise ValueError("feature has no provenance, requirements, gates or evidence scope")
        if any(not re.fullmatch(r"[0-9a-f]{40}", commit) for commit in feature["origin_commits"]):
            raise ValueError("feature provenance must use exact source commits")
        paths = feature.get("native_paths", [])
        if not paths or len(paths) != len(set(paths)):
            raise ValueError("feature has no distinct native paths")
        for name in paths:
            path = PurePosixPath(name)
            if (not name.startswith("codex-rs/") or "\\" in name or ":" in name
                    or path.is_absolute() or any(part in ("", ".", "..") for part in name.split("/"))):
                raise ValueError("feature path escapes native scope")
            owners.setdefault(name, []).append(feature["id"])
    changed = set(changed_paths)
    missing = changed - owners.keys()
    stale = owners.keys() - changed
    if missing or stale:
        raise ValueError("native inventory differs from downstream delta: " + json.dumps({
            "unowned": sorted(missing), "no_longer_downstream": sorted(stale)}, sort_keys=True))
    if set(record.get("ownership", {})) != {"native", "hook_policy", "configuration", "backend", "evidence"}:
        raise ValueError("component ownership is incomplete")
    baseline = record.get("accepted_frontend", {})
    if baseline.get("durable_continuity_qualified") is not False:
        raise ValueError("retained frontend acceptance cannot certify durable continuity")
    return {"kind": "personal-native-inventory-coverage", "requirement": record["requirement"],
            "native_paths": len(changed), "features": identities,
            "package_qualified": False,
            "unfinished_features": [feature["id"] for feature in features
                                    if feature["state"] == "candidate-not-qualified"]}


def check(root=ROOT):
    root = Path(root)
    inventory = root / "maintenance/personal-preservation/inventory.json"
    record = json.loads(inventory.read_text(encoding="utf-8"))
    baseline = record.get("source", {}).get("upstream_commit", "")
    if not re.fullmatch(r"[0-9a-f]{40}", baseline):
        raise ValueError("inventory has no exact canonical upstream baseline")
    dirty = subprocess.run(["git", "status", "--porcelain", "--untracked-files=all", "--", "codex-rs"],
                           cwd=root, capture_output=True, text=True, check=True, timeout=30)
    if dirty.stdout.strip():
        raise ValueError("native inventory requires committed source; working changes are not covered by HEAD")
    result = subprocess.run(["git", "diff", "--name-only", baseline, "HEAD", "--", "codex-rs"],
                            cwd=root, capture_output=True, text=True, check=True, timeout=30)
    receipt = validate(record, result.stdout.splitlines())
    receipt["source_commit"] = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root,
        capture_output=True, text=True, check=True, timeout=10).stdout.strip()
    return receipt


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args()
    print(json.dumps(check(args.root), indent=2, sort_keys=True))
