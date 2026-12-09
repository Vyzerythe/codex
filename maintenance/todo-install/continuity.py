"""Accept complete continuity evidence from an authenticated frozen build.

Acquisition authenticates the workflow and archive; command.py verifies package,
log and probe inventories before calling this consumer. Package qualification
does not certify the backend used by any existing terminal.
"""
import hashlib
import re
import tarfile

import contract
import maintain as base

REQUIREMENT = "personal-codex-preservation/v3"
OFFICIAL_ARCHIVE = "codex-package-x86_64-pc-windows-msvc.tar.gz"
CASES = {"legacy-direct", "legacy-nested", "paginated-direct", "paginated-nested"}
COMPONENTS = {
    ("codex-core", "todo_continuity"): 4,
    ("codex-core", "todo_children"): 4,
    ("codex-cli", "daemon_install::tests::no_restart_"): 4,
    ("codex-protocol", "todo_snapshot::tests"): 4,
    ("codex-uds", "implicit_peer_validation_rejects_elevated_listener"): 1,
    ("codex-thread-store", "todo_history"): 14,
    ("codex-core", "todo_snapshot_tests"): 2,
    ("codex-core", "todo_producer_tests"): 3,
    ("codex-core", "todo_context_tests"): 5,
    ("codex-core", "todo_inheritance_tests"): 3,
    ("codex-core", "context::world_state::tests::"): None,
    ("codex-tui", "todo_presentation_tests"): 14,
    ("codex-tui", "todo_native_reader_tests"): 3,
    ("codex-tui", "todo_peer_identity_check"): 1,
    ("codex-tui", "quiet_handoff_"): 5,
    ("codex-tui", "history_cell::hook_instructions::tests::quiet_hook_audit_"): 2,
}


def require(condition, message):
    if not condition:
        raise ValueError("continuity evidence: " + message)


def bound_json(directory, name, expected):
    path = directory / base.relative(name)
    require(isinstance(expected, str) and re.fullmatch(r"[0-9a-f]{64}", expected),
            "missing digest for " + name)
    try:
        require(base.sha256(path) == expected, "changed " + name)
        return base.read_json(path)
    except OSError as error:
        raise ValueError("continuity evidence: unavailable " + name) from error


def cases(rows, label):
    require(isinstance(rows, list) and len(rows) == len(CASES), label + " inventory incomplete")
    mapped = {row.get("case"): row for row in rows if isinstance(row, dict)}
    require(set(mapped) == CASES, label + " cases missing or duplicated")
    return mapped


def producer_kind(record):
    """Only a pinned local producer or an authenticated remote run may claim provenance."""
    producer = record.get("producer")
    if producer is None:
        run_id = record.get("run_id")
        require(run_id is not None and str(run_id).isdigit(), "remote build has no authenticated run")
        return "remote"
    require(isinstance(producer, dict) and producer.get("kind") == "local"
            and isinstance(producer.get("request_sha256"), str)
            and re.fullmatch(r"[0-9a-f]{64}", producer["request_sha256"])
            and isinstance(producer.get("build_id"), str) and re.fullmatch(r"[0-9a-f]{32}", producer["build_id"])
            and record.get("run_id") is None, "unknown or inconsistent build producer")
    return "local"


def archive_executable_sha256(archive):
    """Hash the unique regular bin/codex.exe member of an official package archive."""
    try:
        with tarfile.open(archive, "r:gz") as bundle:
            members = [m for m in bundle.getmembers()
                       if m.name.removeprefix("./") == "bin/codex.exe"]
            require(len(members) == 1 and members[0].isreg(), "official archive executable is missing or ambiguous")
            digest = hashlib.sha256()
            with bundle.extractfile(members[0]) as stream:
                for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                    digest.update(chunk)
            return digest.hexdigest()
    except (OSError, tarfile.TarError) as error:
        raise ValueError("continuity evidence: unreadable official archive " + str(archive)) from error


def verify_stock_peers(directory, record, provenance, peers):
    """Require the candidate's full peer matrix; derive stock identities from anchored official archives."""
    target = base.read_json(contract.ROOT / "maintenance/todo-visible/target.json")
    newer = record.get("upstream_version") != target["upstream_version"]
    expected = {"custom", "stock", "current-stock"} if newer else {"custom", "stock"}
    require(set(peers) == expected, "runtime peer roles differ from the candidate's required matrix")
    anchors = {"stock": ("historical-stock-inputs" if newer else "stock-inputs",
                         record.get("historical_stock_inputs", {}).get("archive_sha256"))}
    if newer:
        anchors["current-stock"] = ("stock-inputs", provenance.get("official_inputs", {}).get("archive_sha256"))
    for role, (folder, anchored) in anchors.items():
        archive = directory / folder / OFFICIAL_ARCHIVE
        require(isinstance(anchored, str) and re.fullmatch(r"[0-9a-f]{64}", anchored),
                "missing anchored official archive digest for " + role)
        try:
            require(base.sha256(archive) == anchored, "official archive differs from its anchor: " + role)
        except OSError as error:
            raise ValueError("continuity evidence: unavailable official archive for " + role) from error
        require(archive_executable_sha256(archive) == peers[role],
                "runtime peer is not the anchored official executable: " + role)


def verify_probe(directory, relative, entry, backend, probe, control_commit, capture=False):
    require(isinstance(entry, dict) and entry.get("backend_sha256") == backend
            and entry.get("probe_sha256") == probe, "probe binary identity differs")
    proof = bound_json(directory, "logs/packaged-runtime/" + relative + "/restoration.json",
                       entry.get("evidence_sha256"))
    frame = directory / base.relative("logs/packaged-runtime/" + relative + "/restoration.frame.txt")
    require(base.sha256(frame) == entry.get("frame_sha256") == proof.get("frame_sha256"),
            "rendered frame differs")
    require(proof.get("server_executable_sha256" if capture else "server_sha256") == backend,
            "observed socket peer differs")
    require(proof.get("probe_control_commit") == control_commit, "compiled probe revision differs")
    if capture:
        require(proof.get("schema") == 2 and proof.get("kind") == "connected-todo-continuity"
                and proof.get("todo_snapshot_version") == 1
                and all(proof.get(key) is True for key in ("canonical_capture", "plan_rendered",
                    "tools_collapsed", "canonical_legacy_deduplicated", "ephemeral_acknowledged")),
                "connected canonical capture/rendering incomplete")
    else:
        require(proof.get("schema") == 1 and proof.get("kind") == "connected-todo-restoration"
                and all(proof.get(key) is True for key in
                    ("normal_reader", "restored_rendered", "capture_coverage_honest")),
                "normal terminal restoration incomplete")
    return proof


def verify_build(directory, record):
    require(record.get("requirement") == REQUIREMENT, "unsupported requirement")
    inventory = bound_json(directory, "personal-inventory.json", record.get("personal_inventory_sha256"))
    require(inventory == base.read_json(contract.ROOT / "maintenance/personal-preservation/inventory.json"),
            "personal feature inventory differs from the accepted controller")
    coverage = bound_json(directory, "inventory-coverage.json", record.get("inventory_coverage_sha256"))
    require(coverage.get("source_commit") == record["control_commit"]
            and coverage.get("requirement") == REQUIREMENT
            and coverage.get("kind") == "personal-native-inventory-coverage"
            and set(coverage.get("features", [])) == {row["id"] for row in inventory["features"]},
            "source inventory coverage incomplete")
    provenance = base.read_json(directory / "build-provenance.json")
    require(provenance.get("control_commit") == record["control_commit"]
            and provenance.get("upstream_commit") == record["upstream_commit"]
            and provenance.get("gate_inputs") == record["gate_inputs"], "build provenance differs")
    feature = record.get("native_feature", {})
    recipe = base.read_json(contract.ROOT / "maintenance/todo-continuity/recipe.json")
    require(feature == provenance.get("native_feature") and feature.get("requirement") == REQUIREMENT
            and feature.get("base_commit") == recipe["native_base_commit"]
            and feature.get("control_commit") == record["control_commit"]
            and feature.get("recipe_sha256") == contract.source_digest(
                contract.ROOT / "maintenance/todo-continuity/recipe.json")
            and base.sha256(directory / "native-feature.patch") == feature.get("patch_sha256"),
            "native feature recipe or patch differs")
    components = record.get("continuity_components", [])
    require(components == provenance.get("continuity_components")
            and isinstance(components, list) and len(components) == len(COMPONENTS),
            "native component inventory incomplete")
    found = set()
    for row in components:
        identity = (row.get("package"), row.get("target", row.get("filter")))
        require(identity in COMPONENTS and identity not in found, "unknown or duplicated native component")
        found.add(identity)
        passed = row.get("passed")
        require(type(passed) is int and passed > 0 and row.get("ignored") == 0
                and (COMPONENTS[identity] is None or passed == COMPONENTS[identity]),
                "required native component did not pass")
    require(found == set(COMPONENTS), "native component missing")
    binaries = {name: record["files"][name]["sha256"] for name in
                ("bin/codex.exe", "bin/codex-exec-server.exe", "bin/codex-code-mode-host.exe")}
    require(provenance.get("runtime_binaries") == binaries
            and provenance.get("cli_sha256") == binaries["bin/codex.exe"], "packaged helper identity differs")
    cold = bound_json(directory, "packaged-cold.json", record.get("packaged_cold_sha256"))
    require(cold.get("kind") == "packaged-persistent-todo-restoration"
            and cold.get("backend_sha256") == binaries["bin/codex.exe"], "cold package identity differs")
    for name, row in cases(cold.get("cases"), "cold restoration").items():
        require(row.get("restored") is True and row.get("backend_sha256") == binaries["bin/codex.exe"]
                and isinstance(row.get("native_acceptance_item"), str) and row["native_acceptance_item"]
                and row.get("bounded_page_excluded_plan") == name.startswith("paginated"),
                "cold restoration incomplete")
    return binaries


def verify(directory, record):
    binaries = verify_build(directory, record)
    require(record.get("runtime_qualification") == "complete-local-runtime",
            "normal-user runtime qualification is pending")
    build = bound_json(directory, "build-qualification.json", record.get("build_manifest_sha256"))
    require(build.get("runtime_qualification") == "pending-local-runtime", "remote build stage differs")
    for name in ("schema", "kind", "requirement", "repository", "render_requirement", "upstream_version", "upstream_commit",
                 "control_commit", "gate_inputs", "ownership_inputs", "package_kind", "controls", "native_feature",
                 "continuity_components", "personal_inventory_sha256", "inventory_coverage_sha256",
                 "packaged_cold_sha256", "stock_backend_control", "historical_stock_inputs", "provenance_sha256",
                 "installer_ownership_boundary_qualified", "files", "probes", "licenses", "run_id", "producer"):
        require(build.get(name) == record.get(name), "local bundle changed remote evidence: " + name)
    require(all(record["logs"].get(name) == entry for name, entry in build.get("logs", {}).items()),
            "local bundle changed original logs")
    acquisition = bound_json(directory, "build-acquisition.json", record.get("build_acquisition_sha256"))
    require(acquisition.get("control_commit") == record["control_commit"], "build acquisition revision differs")
    if producer_kind(record) == "local":
        request = bound_json(directory, "local-build-request.json", record["producer"].get("request_sha256"))
        require(acquisition.get("kind") == "local-build"
                and acquisition.get("request_sha256") == record["producer"]["request_sha256"]
                and acquisition.get("build_manifest_sha256") == record["build_manifest_sha256"]
                and request.get("control_commit") == record["control_commit"]
                and request.get("build_id") == record["producer"].get("build_id")
                and request.get("gate_inputs") == record["gate_inputs"]
                and record.get("run_id") is None, "local build acquisition differs")
    else:
        require(int(acquisition.get("run_id", -1)) == int(record["run_id"])
                and isinstance(acquisition.get("artifact_sha256"), str)
                and re.fullmatch(r"[0-9a-f]{64}", acquisition["artifact_sha256"]),
                "authenticated remote acquisition differs")
    runtime = bound_json(directory, "runtime-comparison.json", record.get("runtime_comparison_sha256"))
    require(runtime.get("schema") == 1 and runtime.get("kind") == "packaged-stock-custom-runtime-comparison"
            and runtime.get("connected_render_qualified") is True, "runtime comparison incomplete")
    peers = runtime.get("executables", {})
    require(peers.get("custom") == binaries["bin/codex.exe"]
            and all(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value) for value in peers.values()),
            "runtime peer inventory differs")
    verify_stock_peers(directory, record, base.read_json(directory / "build-provenance.json"), peers)
    probe = record["probes"]["connected-check.exe"]["sha256"]
    for name, row in cases(runtime.get("cases"), "runtime comparison").items():
        require(row.get("canonical_retained") is True and row.get("custom_context_reentry") is True
                and row.get("future_capture_coverage") == "unverified"
                and row.get("foreign_update_provenance") == ("recorded" if name.endswith("nested") else "reconstructed"),
                "mixed-writer context or provenance incomplete")
        capture_control = row.get("stock_capture_control", {})
        require(capture_control.get("accepted") is True
                and capture_control.get("legacy_operation_completed") is True
                and capture_control.get("canonical_records") == 0
                and row.get("stock_context_control", {}).get("accepted") is True,
                "actual capture/context controls incomplete")
        restorations = row.get("terminal_restoration", {})
        require(set(restorations) == set(peers), "terminal/server combinations incomplete")
        items = set()
        for role, identity in peers.items():
            proof = verify_probe(directory, name + "/" + role + "-restore", restorations[role], identity, probe, record["control_commit"])
            require(proof.get("thread_id") == row.get("thread_id")
                    and isinstance(proof.get("item_id"), str) and proof["item_id"], "restored owner/item differs")
            items.add(proof["item_id"])
        require(len(items) == 1, "stock/custom terminal readers disagree")
        if name == "legacy-direct":
            verify_probe(directory, name + "/connected-capture", row.get("connected_capture"), peers["custom"], probe,
                         record["control_commit"], True)
        clients = row.get("stock_frontends", {})
        expected_clients = set(peers) - {"custom"} if name.startswith("legacy") else set()
        require(set(clients) == expected_clients, "stock frontend combinations incomplete")
        for role in clients:
            proof = base.read_json(directory / base.relative(
                "logs/packaged-runtime/" + name + "/" + role + "-frontend/compatibility.json"))
            require(proof == clients[role] and proof.get("kind") == "stock-frontend-compatible"
                    and proof.get("executables") == {"frontend": peers[role], "backend": peers["custom"]}
                    and proof.get("nested") == name.endswith("nested")
                    and proof.get("plan_delivered_once") is True and proof.get("turn_completed") is True
                    and proof.get("durability_claimed") is False, "stock frontend evidence incomplete")
    return {"kind": "continuity-package-qualified", "requirement": REQUIREMENT,
            "installed_pairing_qualified": False}
