"""Resolve an explicitly selected upstream release stream; never select a package."""
import re
import time

from github_artifact import api, credential, upstream_commit

CHANNELS = ("alpha", "stable")
VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?")


def version_key(version):
    match = VERSION.fullmatch(version)
    if not match:
        return None
    major, minor, patch, pre = match.groups()
    parts = pre.split(".") if pre is not None else []
    if any(part.isdigit() and len(part) > 1 and part.startswith("0") for part in parts):
        return None
    return (int(major), int(minor), int(patch), int(pre is None),
            tuple((0, int(part)) if part.isdigit() else (1, part) for part in parts))


def discover(channel):
    if channel not in CHANNELS:
        raise ValueError("an explicit alpha or stable release stream is required")
    observed = time.time_ns()
    token = credential()
    page = 1
    seen = set()
    latest = None
    while True:
        batch = api(f"releases?per_page=100&page={page}", token, "openai/codex")
        if not isinstance(batch, list):
            raise ValueError("upstream release listing is unavailable")
        identities = tuple(item.get("id") for item in batch)
        if batch and identities in seen:
            raise ValueError("upstream release pagination repeated a page")
        seen.add(identities)
        for release in batch:
            if release.get("draft") is not False:
                continue
            if channel == "stable" and release.get("prerelease") is not False:
                continue
            tag = release.get("tag_name", "")
            if not isinstance(tag, str) or not tag.startswith("rust-v"):
                continue
            version = tag[len("rust-v"):]
            key = version_key(version)
            if key is None:
                continue
            stream = "stable" if key[3] else version.split("-", 1)[1].split(".", 1)[0]
            if stream == channel and (latest is None or key > latest[0]):
                latest = (key, version, tag)
        if len(batch) < 100:
            break
        page += 1
    if latest is None:
        raise ValueError(f"no published Codex release observed in the explicit {channel} stream")
    _, version, tag = latest
    return {"schema": 1, "channel": channel, "observed_at_ns": observed,
            "upstream_version": version, "upstream_commit": upstream_commit(version),
            "release_url": "https://github.com/openai/codex/releases/tag/" + tag}
