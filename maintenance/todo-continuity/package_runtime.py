"""Actual packaged executor comparisons over synthetic native conversations.

The HTTP peer controls inference only. Tool execution, persistence, compaction,
history reads and prompt assembly remain in the executing packaged binaries.
"""
from collections import deque
from compression import zstd
from contextlib import contextmanager
import copy
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import subprocess
import threading
import time
import uuid

from package_reads import Backend, CASES, digest, private_environment


def write_json(path, value):
    with Path(path).open("x", encoding="utf-8") as stream:
        json.dump(value, stream, ensure_ascii=False, indent=2)


def completed(identity):
    return {"type": "response.completed", "response": {"id": identity, "usage": {
        "input_tokens": 0, "input_tokens_details": None, "output_tokens": 0,
        "output_tokens_details": None, "total_tokens": 0}}}


def assistant(text="Done"):
    return {"type": "response.output_item.done", "item": {"type": "message",
            "role": "assistant", "id": "message-" + uuid.uuid4().hex,
            "content": [{"type": "output_text", "text": text}]}}


def plan_call(args, nested):
    item = {"type": "custom_tool_call" if nested else "function_call",
            "call_id": "plan-" + uuid.uuid4().hex, "name": "exec" if nested else "update_plan"}
    item["input" if nested else "arguments"] = (
        "await tools.update_plan(" + json.dumps(args) + ");" if nested else json.dumps(args))
    return {"type": "response.output_item.done", "item": item}


class Provider:
    def __init__(self, output):
        self.output = Path(output)
        self.script = deque()
        self.requests = []
        self.errors = []
        self.start = 0
        self.lock = threading.Lock()
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                # Native tests use the same empty models response and immediate
                # HTTP fallback when a client probes a WebSocket transport.
                self.send_response(426 if self.path.split("?")[0].endswith("/responses") else 200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"models":[]}')

            def do_POST(self):
                try:
                    if not self.path.endswith("/responses"):
                        raise ValueError("unexpected provider endpoint: " + self.path)
                    if self.headers.get("Authorization"):
                        raise ValueError("synthetic provider received an authentication header")
                    raw = self.rfile.read(int(self.headers["Content-Length"]))
                    encoding = self.headers.get("Content-Encoding", "identity")
                    if encoding == "zstd":
                        raw = zstd.decompress(raw)
                    elif encoding == "gzip":
                        raw = gzip.decompress(raw)
                    elif encoding != "identity":
                        raise ValueError("unsupported provider request encoding")
                    request = json.loads(raw)
                    if not isinstance(request.get("input"), list):
                        raise ValueError("provider request has no native input array")
                    with owner.lock:
                        owner.requests.append(request)
                        if not owner.script:
                            raise ValueError("native executor made an unscripted provider request")
                        events = owner.script.popleft()
                    body = "".join("event: " + event["type"] + "\ndata: " + json.dumps(event)
                                   + "\n\n" for event in events).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    self.wfile.flush()
                except Exception as error:
                    with owner.lock:
                        owner.errors.append(str(error))
                    self.send_response(500)
                    self.end_headers()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_port}/v1"

    def arm(self, batches):
        if self.script or self.errors:
            raise ValueError("previous native provider phase is incomplete: " + str(self.errors))
        self.start = len(self.requests)
        self.script.extend(batches)

    def finish(self, phase):
        if self.script or self.errors:
            raise ValueError(f"native provider phase {phase} did not finish: {self.errors}")
        requests = self.requests[self.start:]
        write_json(self.output / (phase + ".requests.json"), requests)
        return requests

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)
        if self.thread.is_alive():
            raise RuntimeError("private provider did not stop")


def runtime_config(executable, home, provider, nested, role):
    # Preserve a complete native model entry, changing only the fixture's tool
    # mode. This is the native model_catalog_json seam used by upstream tests.
    result = subprocess.run([str(executable), "debug", "models", "--bundled"],
                            cwd=home, env=private_environment(home), capture_output=True,
                            text=True, encoding="utf-8", check=True, timeout=20)
    catalog = json.loads(result.stdout)
    matches = [model for model in catalog["models"] if model["slug"] == "gpt-5.5"]
    if len(matches) != 1:
        raise ValueError("native bundled catalog has no unique controlled model")
    model = copy.deepcopy(matches[0])
    model["tool_mode"] = "code_mode_only" if nested else "direct"
    model_path = home / (role + "-models.json")
    write_json(model_path, {"models": [model]})
    return {"model": "gpt-5.5", "model_provider": "todo_control",
            "model_catalog_json": str(model_path),
            "model_providers.todo_control.name": "Todo continuity controlled provider",
            "model_providers.todo_control.base_url": provider.url,
            "model_providers.todo_control.wire_api": "responses",
            "model_providers.todo_control.requires_openai_auth": False,
            "model_providers.todo_control.supports_websockets": False,
            "tools.update_plan.enabled": True, "features.code_mode_only": nested,
            "features.code_mode_host": nested, "analytics.enabled": False,
            "tui.collapse_turn_details": True}


@contextmanager
def opened(executable, home, output, config, role, capture):
    backend = Backend(executable, home, output / (role + ".stderr.log"), config)
    successful = False
    try:
        initialized = backend.request("initialize", {"clientInfo": {
            "name": "todo_packaged_runtime_gate", "version": "1"},
            "capabilities": {"experimentalApi": True}})
        if not Path(initialized["codexHome"]).samefile(home):
            raise ValueError("private executor reported a foreign home")
        version = initialized.get("todoSnapshotVersion")
        if (capture is True and version != 1) or (capture is False and version is not None):
            raise ValueError("executor capability differs from its declared qualification role")
        backend.send({"method": "initialized"})
        yield backend
        if backend.rejected_requests:
            raise ValueError("native runtime requested an unrelated interactive action")
        successful = True
    finally:
        backend.close(successful)


def snapshots(value):
    if isinstance(value, str):
        try:
            yield from snapshots(json.loads(value))
        except (ValueError, TypeError):
            pass
    elif isinstance(value, dict):
        if value.get("type") == "codex.todo_snapshot" and value.get("version") == 1:
            yield value
        for child in value.values():
            yield from snapshots(child)
    elif isinstance(value, list):
        for child in value:
            yield from snapshots(child)


def turn(backend, owner, provider, phase, args=None, nested=False):
    call = plan_call(args, nested) if args is not None else None
    batches = [[call, completed(phase + "-tool")], [assistant(), completed(phase + "-done")]] if call else [[assistant(), completed(phase + "-done")]]
    provider.arm(batches)
    after = len(backend.notifications)
    started = backend.request("turn/start", {"threadId": owner, "input": [
        {"type": "text", "text": "Record the controlled checklist" if call else "Continue the controlled conversation"}]})
    turn_id = started["turn"]["id"]
    done = backend.wait_notification(lambda item: item.get("method") == "turn/completed"
        and item["params"].get("threadId") == owner
        and item["params"]["turn"]["id"] == turn_id, after)
    if done["params"]["turn"]["status"] != "completed":
        raise ValueError("native qualification turn failed: " + str(done))
    requests = provider.finish(phase)
    observed = [item for item in backend.notifications[after:]
                if item.get("params", {}).get("threadId") == owner
                and item.get("params", {}).get("turnId") == turn_id]
    legacy = [item["params"] for item in observed if item["method"] == "turn/plan/updated"]
    records = [snapshot for item in observed if item["method"] == "item/completed"
               for snapshot in snapshots(item["params"]["item"])]
    if args is not None:
        if len(legacy) != 1 or legacy[0]["explanation"] != args["explanation"]:
            raise ValueError("real plan operation has no unique matching legacy notification")
        steps = [{"step": step["step"], "status": step["status"].replace("inProgress", "in_progress")}
                 for step in legacy[0]["plan"]]
        if steps != args["plan"]:
            raise ValueError("native legacy plan differs from the controlled operation")
    return records, requests


def compact(backend, owner, provider, phase):
    provider.arm([[assistant("Controlled summary that omits all checklist contents"), completed(phase)]])
    after = len(backend.notifications)
    backend.request("thread/compact/start", {"threadId": owner})
    done = backend.wait_notification(lambda item: item.get("method") == "turn/completed"
        and item["params"].get("threadId") == owner, after)
    if done["params"]["turn"]["status"] != "completed":
        raise ValueError("native stock compaction did not complete")
    provider.finish(phase)


def context_view(requests):
    developer = "\n".join(span.get("text", "") for request in requests
        for item in request["input"] if item.get("type") == "message" and item.get("role") == "developer"
        for span in item.get("content", []) if span.get("type") == "input_text")
    fragments = re.findall(r"<todo_plan>(.*?)</todo_plan>", developer, re.S)
    if not fragments:
        return None
    values = [json.loads(line) for line in fragments[-1].splitlines() if line.startswith("{")]
    if len(values) != 1:
        raise ValueError("native todo context has no unique structured state")
    return values[0]


def context_matches(value, args):
    return (isinstance(value, dict)
            and value.get("currency") == "latest_recorded_historical_coverage_unverified"
            and value.get("omitted_steps") == 0
            and [{"step": step.get("step"), "status": step.get("status")} for step in value.get("plan", [])] == args["plan"])


def read_state(backend, owner):
    state = backend.request("thread/todo/read", {"threadId": owner})
    if (state.get("threadId") != owner or state.get("snapshotVersion") != 1
            or state.get("coverage") != "recordedHistoryUnverified" or state.get("readError") is not None):
        raise ValueError("custom executor could not establish complete recorded history")
    return state


def read_latest(backend, owner):
    return read_state(backend, owner).get("latest")


def resume(backend, owner):
    result = backend.request("thread/resume", {"threadId": owner, "excludeTurns": True,
        "model": "gpt-5.5", "modelProvider": "todo_control"})
    if result["thread"]["id"] != owner:
        raise ValueError("executor resumed a different native thread")


@contextmanager
def socket_backend(executable, home, output, socket_root, config=None):
    """Own a private socket process; never operate the user's selected daemon."""
    socket_path = Path(socket_root) / (uuid.uuid4().hex[:12] + ".sock")
    if len(os.fsencode(socket_path)) >= 104:
        raise ValueError("private qualification socket path exceeds the native local-socket limit")
    address = "unix://" + str(socket_path)
    env = private_environment(home)
    command = [str(executable)]
    for key, value in (config or {}).items():
        command.extend(["-c", key + "=" + json.dumps(value)])
    command.extend(["app-server", "--listen", address])
    with (output / "server.stderr.log").open("xb") as stderr:
        process = subprocess.Popen(command,
            cwd=home, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
        try:
            deadline = time.monotonic() + 20
            while True:
                if process.poll() is not None:
                    raise ValueError("private packaged socket server exited before qualification")
                try:
                    # Windows Python does not expose AF_UNIX. Observe the
                    # private native bind path; the actual Rust client below
                    # still establishes and validates the real connection.
                    socket_path.lstat()
                    break
                except FileNotFoundError:
                    if time.monotonic() >= deadline:
                        raise TimeoutError("private packaged socket server did not become ready")
                    time.sleep(0.05)
            yield address, process
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=10)


def qualify_terminal_probe(executable, home, probe, expected, output, socket_root, config=None, capture=False):
    """Render real native state; persistent writers already closed normally.

    Only the owned socket process is terminated; live capture is ephemeral.
    """
    output = Path(output)
    output.mkdir(parents=True, exist_ok=False)
    expected_path = output / "expected.json"
    write_json(expected_path, expected)
    evidence = output / "restoration.json"
    with socket_backend(executable, home, output, socket_root, config) as (address, process):
        env = private_environment(home)
        env.update({"TODO_PAIR_HOME": str(home), "TODO_PAIR_SERVER_EXECUTABLE": str(executable),
                    "TODO_PAIR_SERVER_SHA256": digest(executable), "TODO_PAIR_EVIDENCE": str(evidence),
                    "TODO_RESTORE_EXPECTED": str(expected_path), "TODO_RESTORE_SOCKET": address,
                    "TODO_PAIR_SOCKET": address})
        selection = "connected_todo_continuity_smoke" if capture else "connected_todo_restoration_smoke"
        command = [str(probe), selection, "--ignored", "--test-threads=1"]
        result = subprocess.run(command, cwd=home, env=env, capture_output=True,
            text=True, encoding="utf-8", timeout=60)
        with (output / "probe.log").open("x", encoding="utf-8") as log:
            log.write(result.stdout + result.stderr)
        if result.returncode or not re.search(r"test result: ok\. 1 passed; 0 failed; 0 ignored;", result.stdout):
            raise ValueError("normal terminal reader/render qualification failed: " + str(output))
        report = json.loads(evidence.read_text(encoding="utf-8"))
        observed_sha = report.get("server_executable_sha256" if capture else "server_sha256")
        accepted = (report.get("canonical_capture") is True and report.get("plan_rendered") is True
                    if capture else report.get("item_id") == expected["latest"]["itemId"]
                    and report.get("restored_rendered") is True)
        if report.get("server_pid") != process.pid or observed_sha != digest(executable) or not accepted:
            raise ValueError("terminal restoration evidence differs from the private packaged peer")
        return {"backend_sha256": digest(executable), "probe_sha256": digest(probe),
                "evidence_sha256": digest(evidence), "frame_sha256": digest(evidence.with_suffix(".frame.txt"))}


def qualify_stock_frontend(frontend, backend, home, provider, config, args, nested, output, socket_root, phase="stock-frontend"):
    """Actual stock command client against the chosen packaged executor.

    This isolated operation proves compatible event delivery, not durability.
    """
    output = Path(output)
    output.mkdir(parents=True, exist_ok=False)
    identities = {"frontend": digest(frontend), "backend": digest(backend)}
    provider.arm([[plan_call(args, nested), completed("stock-client-tool")],
                  [assistant(), completed("stock-client-done")]])
    server_config = {**config, "sandbox_mode": "read-only"}
    with socket_backend(backend, home, output, socket_root, server_config) as (address, process):
        command = [str(frontend), "exec", "--remote", address, "--json", "--color", "never",
                   "--skip-git-repo-check", "Record the controlled checklist"]
        result = subprocess.run(command, cwd=home, env=private_environment(home),
            input="", capture_output=True, text=True, encoding="utf-8", timeout=90)
        with (output / "client.stdout.jsonl").open("x", encoding="utf-8") as stream:
            stream.write(result.stdout)
        with (output / "client.stderr.log").open("x", encoding="utf-8") as stream:
            stream.write(result.stderr)
        events = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
        if (result.returncode or process.poll() is not None
                or any(event.get("type") in ("error", "turn.failed") for event in events)
                or sum(event.get("type") == "turn.completed" for event in events) != 1):
            raise ValueError("stock frontend did not complete against the packaged executor")
        owners = [event["thread_id"] for event in events if event.get("type") == "thread.started"]
        if len(owners) != 1:
            raise ValueError("stock frontend did not identify its synthetic conversation")
        uuid.UUID(owners[0])
        plans = [event["item"] for event in events if event.get("type") == "item.completed"
                 and event.get("item", {}).get("type") == "todo_list"]
        expected = [{"text": step["step"], "completed": step["status"] == "completed"} for step in args["plan"]]
        if len(plans) != 1 or plans[0].get("items") != expected:
            raise ValueError("stock frontend lost or duplicated the accepted plan's legacy delivery")
        provider.finish(phase)
        if digest(frontend) != identities["frontend"] or digest(backend) != identities["backend"]:
            raise ValueError("stock frontend or custom backend changed during qualification")
        report = {"schema": 1, "kind": "stock-frontend-compatible", "executables": identities,
                  "thread_id": owners[0], "backend_pid": process.pid, "nested": nested,
                  "plan_delivered_once": True, "turn_completed": True, "durability_claimed": False}
        write_json(output / "compatibility.json", report)
        return report


def qualify_runtime_matrix(package, historical_stock, probe, output, socket_root, current_stock=None):
    package = Path(package).resolve(strict=True)
    historical_stock = Path(historical_stock).resolve(strict=True)
    output = Path(output).resolve()
    output.mkdir(parents=True, exist_ok=False)
    executables = {"custom": package / "bin/codex.exe", "stock": historical_stock / "bin/codex.exe"}
    readers = dict(executables)
    if current_stock is not None and not Path(current_stock).samefile(historical_stock):
        readers["current-stock"] = Path(current_stock).resolve(strict=True) / "bin/codex.exe"
    identities = {role: digest(executable) for role, executable in readers.items()}
    rows = []
    for case in sorted(CASES):
        directory = output / case
        directory.mkdir()
        home = directory / "home"
        home.mkdir()
        provider = Provider(directory)
        nested = case.endswith("nested")
        args = {"explanation": "Private packaged continuity fixture", "plan": [
            {"step": "PACKAGED_ACCEPTED_" + case, "status": "in_progress"}]}
        foreign = {"explanation": "Accepted by a historical stock executor", "plan": [
            {"step": "PACKAGED_FOREIGN_" + case, "status": "pending"}]}
        try:
            configs = {role: runtime_config(executable, home, provider, nested, role)
                       for role, executable in executables.items()}
            with opened(executables["custom"], home, directory, configs["custom"], "capture", True) as backend:
                started = backend.request("thread/start", {"cwd": str(home), "ephemeral": False,
                    "historyMode": "paginated" if case.startswith("paginated") else "legacy",
                    "model": "gpt-5.5", "modelProvider": "todo_control", "sandbox": "read-only",
                    "approvalPolicy": "untrusted", "baseInstructions": "Synthetic plan qualification.",
                    "developerInstructions": "Use only the controlled plan operation."})
                owner = started["thread"]["id"]
                uuid.UUID(owner)
                records, _ = turn(backend, owner, provider, "custom-capture", args, nested)
                if len(records) != 1 or records[0]["plan"] != args["plan"]:
                    raise ValueError("packaged custom executor did not capture the accepted operation once")
                turn(backend, owner, provider, "custom-after-capture")
                initial_state = read_state(backend, owner)
                initial = initial_state.get("latest")
                if initial is None or initial["args"] != args or initial["provenance"] != "recorded":
                    raise ValueError("accepted plan was not saved by the packaged executor")
            terminal_reads = {role: qualify_terminal_probe(executable, home, probe, initial_state,
                directory / (role + "-restore"), socket_root) for role, executable in readers.items()}
            stock_frontends = {}
            if case.startswith("legacy"):
                client_args = {"explanation": "Private stock frontend compatibility", "plan": [
                    {"step": "PACKAGED_STOCK_CLIENT_" + case, "status": "in_progress"}]}
                for role, frontend in readers.items():
                    if role == "custom":
                        continue
                    stock_frontends[role] = qualify_stock_frontend(frontend, executables["custom"],
                        home, provider, configs["custom"], client_args, nested,
                        directory / (role + "-frontend"), socket_root, phase=role + "-frontend")
            connected_capture = None
            if case == "legacy-direct":
                diagnostic = {"plan": [{"step": "TODO_CONNECTED_CANONICAL_CAPTURE_SENTINEL", "status": "in_progress"}]}
                provider.arm([[plan_call(diagnostic, False), completed("connected-tool")],
                              [assistant(), completed("connected-done")]])
                connected_capture = qualify_terminal_probe(executables["custom"], home, probe, initial_state,
                    directory / "connected-capture", socket_root, configs["custom"], capture=True)
                provider.finish("connected-capture")
            with opened(executables["stock"], home, directory, configs["stock"], "stock-context", False) as backend:
                resume(backend, owner)
                turn(backend, owner, provider, "stock-ordinary")
                compact(backend, owner, provider, "stock-compaction")
                _, requests = turn(backend, owner, provider, "stock-after-compaction")
                stock_view = context_view(requests)
                if context_matches(stock_view, args):
                    raise ValueError("historical context control unexpectedly satisfied full reconstruction")
            with opened(executables["custom"], home, directory, configs["custom"], "custom-reentry", True) as backend:
                resume(backend, owner)
                latest = read_latest(backend, owner)
                if latest is None or latest["args"] != args or latest["itemId"] != initial["itemId"]:
                    raise ValueError("stock interval lost the canonical native plan")
                _, requests = turn(backend, owner, provider, "custom-after-stock")
                if not context_matches(context_view(requests), args):
                    raise ValueError("custom re-entry did not reconstruct context after stock turns/compaction")
            with opened(executables["stock"], home, directory, configs["stock"], "stock-writer", False) as backend:
                resume(backend, owner)
                records, _ = turn(backend, owner, provider, "stock-update", foreign, nested)
                if records:
                    raise ValueError("historical capture control unexpectedly saved canonical snapshots")
            with opened(executables["custom"], home, directory, configs["custom"], "custom-final", True) as backend:
                resume(backend, owner)
                latest = read_latest(backend, owner)
                expected = args if nested else foreign
                provenance = "recorded" if nested else "reconstructed"
                if latest is None or latest["args"] != expected or latest["provenance"] != provenance:
                    raise ValueError("foreign update coverage or reconstructed provenance is incorrect")
                _, requests = turn(backend, owner, provider, "custom-final-context")
                if not context_matches(context_view(requests), expected):
                    raise ValueError("final custom context falsely promoted or lost foreign-writer state")
            rows.append({"case": case, "thread_id": owner, "canonical_retained": True,
                "terminal_restoration": terminal_reads,
                "stock_frontends": stock_frontends,
                "connected_capture": connected_capture,
                "custom_context_reentry": True, "stock_context_control": {"accepted": True, "observed": stock_view},
                "stock_capture_control": {"accepted": True, "legacy_operation_completed": True, "canonical_records": 0},
                "foreign_update_provenance": provenance, "future_capture_coverage": "unverified"})
        finally:
            provider.close()
    if any(digest(executable) != identities[role] for role, executable in readers.items()):
        raise ValueError("packaged executor identity changed during runtime qualification")
    result = {"schema": 1, "kind": "packaged-stock-custom-runtime-comparison",
              "executables": identities, "cases": rows, "connected_render_qualified": True}
    write_json(output / "runtime-comparison.json", result)
    return result
