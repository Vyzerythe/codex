"""Freeze reviewed controller source for an exact build producer; never activate it."""
from pathlib import Path
import re
import subprocess

import contract
import maintain as base

FOLDERS = ("maintenance/todo-install", "maintenance/todo-visible",
           "maintenance/todo-continuity", "maintenance/personal-preservation")


def git(root, *args):
    return subprocess.run(["git", *map(str, args)], cwd=root, capture_output=True,
                          check=True, timeout=30).stdout


def freeze(destination, build_commit):
    source = contract.ROOT.resolve(strict=True)
    if Path(git(source, "rev-parse", "--show-toplevel").decode().strip()).resolve() != source:
        raise ValueError("controller freezing requires the canonical source checkout")
    if not re.fullmatch(r"[0-9a-f]{40}", build_commit):
        raise ValueError("an exact reviewed build-control commit is required")
    head = git(source, "rev-parse", "HEAD").decode().strip()
    git(source, "merge-base", "--is-ancestor", build_commit, head)
    if git(source, "diff", build_commit, head, "--", "codex-rs").strip():
        raise ValueError("native source differs from the reviewed build producer")
    paths = set(git(source, "ls-files", "-z", "--", *FOLDERS).decode().rstrip("\0").split("\0"))
    paths.update(contract.INPUTS.values())
    paths.update(contract.OWNERSHIP_SOURCES)
    paths.add("LICENSE")
    if (source / "NOTICE").is_file():
        paths.add("NOTICE")
    gate = contract.gate_inputs()
    ownership = contract.ownership_inputs()
    for name in set(contract.INPUTS.values()) | set(contract.OWNERSHIP_SOURCES):
        accepted = git(source, "show", build_commit + ":" + name).replace(b"\r\n", b"\n")
        if (source / name).read_bytes().replace(b"\r\n", b"\n") != accepted:
            raise ValueError("qualification input differs from the reviewed producer: " + name)
    scope = [*FOLDERS, *sorted(paths)]
    if git(source, "status", "--porcelain", "--untracked-files=all", "--", *scope).strip():
        raise ValueError("controller source must be committed before freezing")
    destination = Path(destination).absolute()
    if destination.exists() or destination.is_symlink() or destination.is_junction():
        raise ValueError("controller destination already exists or is redirected")
    destination.mkdir(parents=True, exist_ok=False)
    for name in sorted(paths):
        relative = base.relative(name)
        original = source / relative
        if (original.is_symlink() or original.is_junction() or not original.is_file()
                or not original.resolve(strict=True).is_relative_to(source)):
            raise ValueError("controller input is missing or redirected: " + name)
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as stream:
            stream.write(original.read_bytes())
    files = base.inventory(destination)
    if (git(source, "rev-parse", "HEAD").decode().strip() != head
            or git(source, "status", "--porcelain", "--untracked-files=all", "--", *scope).strip()
            or any(base.sha256(source / name) != entry["sha256"] for name, entry in files.items())):
        raise ValueError("source changed while freezing; partial snapshot retained for inspection")
    base.new_json(destination / "controller.json", {
        "schema": 1, "kind": "frozen-controller-source", "controller_source_commit": head,
        "accepted_control_commit": build_commit, "gate_inputs": gate,
        "ownership_inputs": ownership, "files": files, "installed": False,
    })
    identity = base.sha256(destination / "controller.json")
    verify(destination, identity)
    return {"controller": str(destination.resolve()), "controller_sha256": identity,
            "controller_source_commit": head, "build_control_commit": build_commit, "installed": False}


def verify(root, expected_sha256):
    root = Path(root).absolute()
    if root.is_symlink() or root.is_junction():
        raise ValueError("frozen controller root is redirected")
    root = root.resolve(strict=True)
    manifest = root / "controller.json"
    if base.sha256(manifest) != expected_sha256:
        raise ValueError("frozen controller manifest identity differs")
    record = base.read_json(manifest)
    files = base.inventory(root)
    files.pop("controller.json", None)
    if (record.get("schema") != 1 or record.get("kind") != "frozen-controller-source"
            or not re.fullmatch(r"[0-9a-f]{40}", record.get("accepted_control_commit", ""))
            or not re.fullmatch(r"[0-9a-f]{40}", record.get("controller_source_commit", ""))
            or files != record.get("files")):
        raise ValueError("frozen controller source is incomplete or changed")
    return record
