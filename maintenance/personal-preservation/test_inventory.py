"""Unknown personal changes must not silently disappear behind a passing todo gate."""
import copy
import json
from pathlib import Path
import unittest

from inventory import validate

RECORD = json.loads(Path(__file__).with_name("inventory.json").read_text(encoding="utf-8"))
PATHS = {name for feature in RECORD["features"] for name in feature["native_paths"]}


class Inventory(unittest.TestCase):
    def test_unknown_downstream_change_requires_explicit_feature_ownership(self):
        with self.assertRaisesRegex(ValueError, "unowned"):
            validate(RECORD, PATHS | {"codex-rs/tui/src/new_personal_feature.rs"})

    def test_removed_patch_requires_inventory_reconciliation(self):
        with self.assertRaisesRegex(ValueError, "no_longer_downstream"):
            validate(RECORD, PATHS - {"codex-rs/tui/src/history_cell/handoff_envelope.rs"})

    def test_todo_only_inventory_cannot_certify_the_personal_feature_set(self):
        record = copy.deepcopy(RECORD)
        record["features"] = [feature for feature in record["features"]
                              if feature["id"] != "quiet-handoff-and-audits"]
        with self.assertRaisesRegex(ValueError, "incomplete"):
            validate(record, PATHS)

    def test_every_feature_keeps_its_behavior_gate_and_honest_evidence_scope(self):
        record = copy.deepcopy(RECORD)
        record["features"][0]["gates"] = []
        with self.assertRaisesRegex(ValueError, "gates"):
            validate(record, PATHS)
        record = copy.deepcopy(RECORD)
        record["accepted_frontend"]["durable_continuity_qualified"] = True
        with self.assertRaisesRegex(ValueError, "cannot certify"):
            validate(record, PATHS)


if __name__ == "__main__":
    unittest.main()
