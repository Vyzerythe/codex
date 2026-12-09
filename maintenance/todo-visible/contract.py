"""The accepted validator inputs, independent of an incoming upstream candidate."""
from pathlib import Path
import hashlib
import re
import subprocess
from maintain import sha256, read_json

ROOT = Path(__file__).resolve().parents[2]
INPUTS = {
    "fixture": "codex-rs/tui/src/transcript_view/todo_visibility_tests.rs",
    "notification_fixture": "codex-rs/tui/src/chatwidget/tests/maintained_pair_check.rs",
    "scenarios": "maintenance/todo-visible/scenarios.json",
    "qualification": "maintenance/todo-visible/qualification.py",
    "registration": "maintenance/todo-visible/test-registration.patch",
    "presentation": "maintenance/todo-visible/presentation.patch",
    "installer_check": "maintenance/todo-visible/check-installer-boundary.ps1",
    "builder": "maintenance/todo-visible/build.py",
    "local_builder": "maintenance/todo-install/local_build.py",
    "local_qualification": "maintenance/todo-install/local_qualification.py",
    "native_recipe": "maintenance/todo-continuity/recipe.json",
    "native_materializer": "maintenance/todo-continuity/materialize.py",
    "component_checks": "maintenance/todo-continuity/check_core.py",
    "packaged_cold_checks": "maintenance/todo-continuity/package_reads.py",
    "packaged_runtime_checks": "maintenance/todo-continuity/package_runtime.py",
    "connected_continuity_probe": "codex-rs/tui/src/chatwidget/todo_pairing_tests.rs",
    "handoff_parser": "codex-rs/tui/src/history_cell/handoff_envelope.rs",
    "hook_prompt": "codex-rs/tui/src/history_cell/handoff_feedback.rs",
    "hook_live": "codex-rs/tui/src/history_cell/hook_cell.rs",
    "audit_parser": "codex-rs/tui/src/history_cell/hook_instructions.rs",
    "hook_replay": "codex-rs/tui/src/thread_transcript/other_items.rs",
    "hook_replay_tests": "codex-rs/tui/src/thread_transcript/other_items_tests.rs",
    "hook_view_tests": "codex-rs/tui/src/transcript_view/layout_tests.rs",
    "personal_inventory": "maintenance/personal-preservation/inventory.json",
    "inventory_validator": "maintenance/personal-preservation/inventory.py",
    "backend_activation_cli": "codex-rs/cli/src/main.rs",
    "backend_activation_policy": "codex-rs/cli/src/daemon_install.rs",
    "backend_activation_tests": "codex-rs/cli/src/daemon_install_tests.rs",
}
OWNERSHIP_SOURCES = (
    "codex-rs/install-context/src/lib.rs",
    "codex-rs/tui/src/update_action.rs",
    "codex-rs/app-server-daemon/src/managed_install.rs",
    "codex-rs/app-server-daemon/src/prepare_install.rs",
)


def gate_inputs():
    return {name: source_digest(ROOT / relative) for name, relative in INPUTS.items()}


def ownership_inputs():
    return {relative: source_digest(ROOT / relative) for relative in OWNERSHIP_SOURCES}


def source_digest(path):
    # These are declared UTF-8 source inputs. Git's Windows checkout convention
    # must not change the accepted revision; executable/evidence hashes stay exact.
    return hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n")).hexdigest()


def control_commit():
    deployed = ROOT / "controller.json"
    if deployed.is_file():
        value = read_json(deployed)["accepted_control_commit"]
    else:
        value = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True,
                               text=True, check=True, timeout=10).stdout.strip()
    if not re.fullmatch(r"[0-9a-f]{40}", value):
        raise ValueError("accepted controller identity is unavailable")
    return value
