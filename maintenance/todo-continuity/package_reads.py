"""Check the final packaged backend in fresh private processes over native persisted cases."""
import hashlib
import json
import os
from pathlib import Path
import queue
import subprocess
import threading
import time
import uuid

CASES = {"legacy-direct", "legacy-nested", "paginated-direct", "paginated-nested"}


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


class Backend:
    def __init__(self, executable, home, log):
        env = {**os.environ, "CODEX_HOME": str(home), "GIT_TERMINAL_PROMPT": "0", "GCM_INTERACTIVE": "0"}
        for name in ("CODEX_API_KEY", "OPENAI_API_KEY"):
            env.pop(name, None)
        self.stderr = log.open("xb")
        try:
            self.process = subprocess.Popen(
                [str(executable), "app-server", "--listen", "stdio://"], cwd=home, env=env,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.stderr,
                text=True, encoding="utf-8", bufsize=1,
                creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
            )
        except OSError:
            self.stderr.close()
            raise
        self.messages = queue.Queue()
        self.next_id = 1
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        try:
            for line in self.process.stdout:
                self.messages.put(json.loads(line))
        except (OSError, ValueError) as error:
            self.messages.put(error)
        finally:
            self.messages.put(None)

    def send(self, message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def request(self, method, params):
        request_id = self.next_id
        self.next_id += 1
        self.send({"id": request_id, "method": method, "params": params})
        deadline = time.monotonic() + 65
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"packaged backend timed out: {method}")
            try:
                message = self.messages.get(timeout=remaining)
            except queue.Empty as error:
                raise TimeoutError(f"packaged backend timed out: {method}") from error
            if message is None:
                raise RuntimeError(f"packaged backend ended during {method}")
            if isinstance(message, Exception):
                raise RuntimeError("packaged backend emitted invalid protocol output") from message
            if "method" in message and "id" in message:
                self.send({"id": message["id"], "error": {"code": -32000, "message": "read-only qualification rejects interactive requests"}})
            elif message.get("id") == request_id:
                if "error" in message:
                    raise RuntimeError(f"{method} failed: {message['error']}")
                if not isinstance(message.get("result"), dict):
                    raise ValueError(f"{method} returned no structured result")
                return message["result"]

    def close(self, successful):
        try:
            try:
                self.process.stdin.close()
            except BrokenPipeError:
                pass
            try:
                code = self.process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                # This is only the private process created above, never the
                # selected shared daemon or a terminal belonging to the user.
                self.process.terminate()
                self.process.wait(timeout=10)
                if successful:
                    raise RuntimeError("private packaged backend did not shut down after EOF")
                return
            if successful and code:
                raise RuntimeError(f"private packaged backend exited {code}")
        finally:
            self.reader.join(timeout=2)
            self.process.stdout.close()
            self.stderr.close()


def qualify_packaged_reads(package, fixture_root, output):
    package, fixture_root, output = map(lambda value: Path(value).resolve(), (package, fixture_root, output))
    manifests = {path.stem: path for path in fixture_root.glob("*.json")}
    if set(manifests) != CASES:
        raise ValueError("persistent native fixture inventory is incomplete or unexpected")
    executable = package / "bin/codex.exe"
    identity = digest(executable)
    output.mkdir(parents=True, exist_ok=False)
    results = []
    for case in sorted(CASES):
        fixture = json.loads(manifests[case].read_text(encoding="utf-8"))
        home = Path(fixture["home"])
        if (fixture.get("schema") != 1 or fixture.get("case") != case
                or home.is_symlink() or home.is_junction() or not home.parent.samefile(fixture_root)):
            raise ValueError("synthetic fixture has an unexpected owner or home")
        uuid.UUID(fixture["thread_id"])
        backend = Backend(executable, home, output / f"{case}.stderr.log")
        successful = False
        try:
            initialized = backend.request("initialize", {"clientInfo": {"name": "todo_cold_package_gate", "version": "1"},
                                                         "capabilities": {"experimentalApi": True}})
            if initialized.get("todoSnapshotVersion") != 1:
                raise ValueError("packaged backend does not advertise native todo snapshot version 1")
            backend.send({"method": "initialized"})
            if fixture["paginated"]:
                page = backend.request("thread/items/list", {"threadId": fixture["thread_id"], "limit": 1,
                                                            "sortDirection": "desc"})
                if len(page.get("data", [])) != 1 or "TODO_COLD_NATIVE_CONTINUITY_SENTINEL" in json.dumps(page):
                    raise ValueError("bounded first page did not independently exclude the older plan")
            state = backend.request("thread/todo/read", {"threadId": fixture["thread_id"]})
            latest = state.get("latest") or {}
            if (state.get("threadId") != fixture["thread_id"] or state.get("snapshotVersion") != 1
                    or state.get("coverage") != "recordedHistoryUnverified" or state.get("readError") is not None
                    or latest.get("ownerThreadId") != fixture["thread_id"]
                    or latest.get("itemId") != fixture["item_id"] or latest.get("args") != fixture["args"]
                    or latest.get("provenance") != "recorded"):
                raise ValueError(f"packaged cold todo read differs from native acceptance: {case}: {state}")
            successful = True
            results.append({"case": case, "backend_sha256": identity, "native_acceptance_item": fixture["item_id"],
                            "bounded_page_excluded_plan": bool(fixture["paginated"]), "restored": True})
        finally:
            backend.close(successful)
    if digest(executable) != identity:
        raise ValueError("packaged backend identity changed during qualification")
    return {"kind": "packaged-persistent-todo-restoration", "backend_sha256": identity, "cases": results}
