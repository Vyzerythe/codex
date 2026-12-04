"""Protect against accepting a compilation failure or missing tests as a red control."""
import unittest
from qualification import assess

EXPECTED = ["todo_visibility_native_steps_and_statuses",
            "todo_visibility_ordinary_tools_stay_collapsed",
            "todo_visibility_no_plan_keeps_normal_tool_behavior"]


def output(statuses):
    return "\n".join(f"test transcript_view::todo_visibility_tests::{name} ... {status}"
                     for name, status in zip(EXPECTED, statuses))


class Qualification(unittest.TestCase):
    def test_valid_green_and_discriminating_controls(self):
        self.assertTrue(assess(output(["ok", "ok", "ok"]), 0, EXPECTED, "patched")["accepted"])
        self.assertTrue(assess(output(["FAILED", "FAILED", "ok"]), 101, EXPECTED, "unpatched")["accepted"])
        self.assertTrue(assess(output(["ok", "FAILED", "FAILED"]), 101, EXPECTED, "uncollapsed")["accepted"])

    def test_compile_error_is_not_a_successful_negative_control(self):
        with self.assertRaisesRegex(ValueError, "inventory"):
            assess("error[E0432]: unresolved import", 101, EXPECTED, "unpatched")

    def test_terminal_color_queries_do_not_hide_a_real_test_result(self):
        native = output(["FAILED", "FAILED", "ok"]).replace("... FAILED", "... \x1b]10;?\x1b\\\x1b]11;?\x1b\\FAILED", 1)
        self.assertTrue(assess(native, 101, EXPECTED, "unpatched")["accepted"])

    def test_missing_or_ignored_scenario_cannot_pass(self):
        for data in (output(["ok", "ok"]), output(["ok", "ignored", "ok"])):
            with self.assertRaises(ValueError):
                assess(data, 0, EXPECTED, "patched")

    def test_green_negative_control_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "did not detect"):
            assess(output(["ok", "ok", "ok"]), 0, EXPECTED, "unpatched")

    def test_stale_duplicate_or_renamed_result_is_rejected(self):
        green = output(["ok", "ok", "ok"])
        for data in (green + "\n" + green.splitlines()[0], green.replace(EXPECTED[1], "todo_visibility_renamed")):
            with self.assertRaises(ValueError):
                assess(data, 0, EXPECTED, "patched")


if __name__ == "__main__":
    unittest.main()
