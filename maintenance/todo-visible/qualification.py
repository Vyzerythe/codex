"""Fail-closed interpretation of the native Rust feature gate."""
import re


def strip_terminal_controls(output):
    # Production color detection can write OSC queries inside a harness result
    # line even with CARGO_TERM_COLOR=never. Remove transport styling only.
    return re.sub(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))", "", output)


def results(output, expected):
    output = strip_terminal_controls(output)
    found = {}
    for line in output.splitlines():
        match = re.match(r"^test \S*::(todo_visibility_\w+) \.\.\. (ok|FAILED|ignored)\s*$", line)
        if match:
            name, outcome = match.groups()
            if name in found:
                raise ValueError(f"duplicate scenario result: {name}")
            found[name] = outcome
    if set(found) != set(expected) or len(expected) != len(set(expected)):
        raise ValueError("scenario inventory differs: missing, renamed or unexpected tests")
    if "ignored" in found.values():
        raise ValueError("a required scenario was ignored")
    return found


def assess(output, exit_code, expected, control):
    found = results(output, expected)
    if control == "patched":
        if exit_code != 0 or any(value != "ok" for value in found.values()):
            raise ValueError("patched feature scenarios did not all pass")
    elif control == "unpatched":
        if exit_code == 0 or found.get("todo_visibility_native_steps_and_statuses") != "FAILED":
            raise ValueError("historical hidden-checklist control did not detect the defect")
        if found.get("todo_visibility_no_plan_keeps_normal_tool_behavior") != "ok":
            raise ValueError("unpatched control failed outside its intended defect")
    elif control == "uncollapsed":
        if exit_code == 0 or found.get("todo_visibility_ordinary_tools_stay_collapsed") != "FAILED":
            raise ValueError("disabled-collapsing control did not detect the defect")
    else:
        raise ValueError("unknown gate control")
    return {"control": control, "exit_code": exit_code, "scenarios": found, "accepted": True}
