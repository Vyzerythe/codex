"""Maintain the downstream Windows package without controlling running terminals.

Runtime records are immutable, newly created files. Existing packages are never
overwritten or removed; selection changes share the stock installer's file lock.
"""
import argparse
from contextlib import contextmanager
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import struct
import sys
import time
import uuid

OVERRIDES = ("CODEX_MANAGED_BY_NPM", "CODEX_MANAGED_BY_BUN",
             "CODEX_MANAGED_BY_PNPM", "CODEX_MANAGED_BY_VITE_PLUS")


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def new_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    staged = path.with_name("." + path.name + "." + uuid.uuid4().hex + ".partial")
    with staged.open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(value, stream, indent=2, sort_keys=True)
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    # Windows rename does not overwrite an existing destination. Partial files
    # never have a public .json name and remain inspectable after an interruption.
    staged.rename(path)


def relative(value):
    if not isinstance(value, str) or not value or "\\" in value or ":" in value:
        raise ValueError("invalid package path")
    path = PurePosixPath(value)
    if path.is_absolute() or any(p in ("", ".", "..") for p in value.split("/")):
        raise ValueError("package path escapes its root")
    return Path(*path.parts)


def package_metadata(package):
    metadata = read_json(package / "codex-package.json")
    if metadata.get("layoutVersion") != 1 or metadata.get("variant") != "codex":
        raise ValueError("unsupported package layout")
    if metadata.get("target") != "x86_64-pc-windows-msvc":
        raise ValueError("unsupported package target")
    version = metadata.get("version", "")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+[0-9A-Za-z.+-]*", version):
        raise ValueError("invalid package version")
    if metadata.get("entrypoint") != "bin/codex.exe":
        raise ValueError("unexpected CLI entrypoint")
    required = [metadata["entrypoint"], metadata.get("execServer", "bin/codex-exec-server.exe"),
                "bin/codex-code-mode-host.exe", "codex-path/rg.exe"]
    for name in required:
        if not (package / relative(name)).is_file():
            raise ValueError(f"incomplete package: {name}")
    for name in ("resourcesDir", "pathDir"):
        if not (package / relative(metadata.get(name))).is_dir():
            raise ValueError(f"incomplete package: {name}")
    return metadata


def inventory(package):
    if package.is_symlink() or package.is_junction():
        raise ValueError("package root is redirected")
    result = {}
    for path in sorted(package.rglob("*")):
        if path.is_symlink() or path.is_junction():
            raise ValueError(f"package contains a link: {path.relative_to(package)}")
        if path.is_file():
            result[path.relative_to(package).as_posix()] = {
                "sha256": sha256(path), "bytes": path.stat().st_size,
            }
    return result


def environment_conflicts():
    conflicts = [f"{name}@process" for name in OVERRIDES if name in os.environ]
    if os.name == "nt":
        import winreg
        scopes = (("user", winreg.HKEY_CURRENT_USER, "Environment"),
                  ("machine", winreg.HKEY_LOCAL_MACHINE,
                   r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"))
        for scope, hive, key in scopes:
            try:
                with winreg.OpenKey(hive, key) as handle:
                    for name in OVERRIDES:
                        try:
                            winreg.QueryValueEx(handle, name)
                            conflicts.append(f"{name}@{scope}")
                        except FileNotFoundError:
                            pass
            except FileNotFoundError:
                pass
            except PermissionError:
                conflicts.append(f"environment@{scope}: unreadable")
    return conflicts


def kernel32():
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32,
                                  ctypes.c_void_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
    kernel.CreateFileW.restype = ctypes.c_void_p
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    kernel.DeviceIoControl.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p,
                                      ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32,
                                      ctypes.POINTER(ctypes.c_uint32), ctypes.c_void_p]
    kernel.DeviceIoControl.restype = ctypes.c_int
    return kernel


@contextmanager
def install_lock(root, timeout):
    if os.name != "nt":
        raise ValueError("package selection requires Windows")
    kernel = kernel32()
    deadline = time.monotonic() + timeout
    while True:
        handle = kernel.CreateFileW(str(root / "install.lock"), 0xC0000000, 0, None, 4, 0x80, None)
        if handle != ctypes.c_void_p(-1).value:
            break
        error = ctypes.get_last_error()
        if error != 32:
            raise ctypes.WinError(error)
        if time.monotonic() >= deadline:
            raise ValueError("timed out waiting for install lock")
        time.sleep(0.05)
    try:
        yield
    finally:
        kernel.CloseHandle(handle)


def retarget(current, destination):
    if not current.is_junction():
        raise ValueError("current is not a junction; selection left unchanged")
    set_junction_target(current, destination)


def create_junction(current, destination):
    staged = current.with_name(".selection-" + uuid.uuid4().hex + ".staging")
    staged.mkdir(exist_ok=False)
    set_junction_target(staged, destination)
    staged.rename(current)


def set_junction_target(current, destination):
    substitute = ("\\??\\" + str(destination.resolve(strict=True))).encode("utf-16-le")
    # MOUNT_POINT_REPARSE_BUFFER: header, substitute name, two UTF-16 NULs.
    data = struct.pack("<IHHHHHH", 0xA0000003, len(substitute) + 12, 0,
                       0, len(substitute), len(substitute) + 2, 0) + substitute + b"\0\0\0\0"
    buffer = ctypes.create_string_buffer(data)
    kernel = kernel32()
    handle = kernel.CreateFileW(str(current), 0x40000000, 7, None, 3, 0x02200000, None)
    if handle == ctypes.c_void_p(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        returned = ctypes.c_uint32()
        if not kernel.DeviceIoControl(handle, 0x900A4, buffer, len(data), None, 0,
                                      ctypes.byref(returned), None):
            raise ctypes.WinError(ctypes.get_last_error())
    finally:
        kernel.CloseHandle(handle)
    if current.resolve(strict=True) != destination.resolve(strict=True):
        raise ValueError("selection readback differs; inspect status before retrying")


def daemon_status(home):
    root = home / "packages" / "app-server-daemon"
    current = root / "current"
    if not current.exists():
        return {"state": "not selected", "identity": None, "auto_update": False}
    selected = current.resolve(strict=True)
    metadata_path = selected / "codex-package.json"
    metadata = read_json(metadata_path) if metadata_path.is_file() else {}
    executable = selected / relative(metadata.get("entrypoint", "bin/codex.exe"))
    marker = root / "auto-update-version"
    opted_in = marker.is_file() and marker.read_text(encoding="utf-8") == selected.name
    stable_name = re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+-(?:aarch64|x86_64)-(?:apple-darwin|pc-windows-msvc|unknown-linux-(?:gnu|musl))", selected.name)
    return {"state": "selected (connection not observed)", "selected": str(selected),
            "version": metadata.get("version", "unknown"),
            "identity": sha256(executable) if executable.is_file() else None,
            "auto_update": opted_in and selected.parent == (root / "releases").resolve()
            and stable_name is not None and executable.is_file()
            and executable.resolve().is_relative_to(selected)}


def status(home):
    root = home / "packages" / "standalone"
    current = root / "current"
    client = {"state": "missing", "protected": False}
    if current.is_junction() and not current.exists():
        client = {"state": "dangling selection", "protected": False}
    elif current.exists() and not current.is_junction():
        client = {"state": "invalid selection", "protected": False, "reason": "current is not a junction"}
    elif current.exists():
        selected = current.resolve(strict=True)
        metadata = package_metadata(selected)
        client = {"state": "selected", "selected": str(selected),
                  "version": metadata["version"], "identity": sha256(selected / "bin/codex.exe"),
                  "protected": selected.parent == (root / "custom").resolve()}
    return {"schema": 1, "client": client, "daemon": daemon_status(home),
            "freshness": "unknown: no tracked channel", "overrides": environment_conflicts(),
            "pairing": {"qualified": False, "reason": "no connected visibility evidence"}}


def protect(home, expected_sha256, expected_current, timeout):
    root = home / "packages" / "standalone"
    current = root / "current"
    if not current.is_junction():
        raise ValueError("current is not a junction; selection left unchanged")
    with install_lock(root, timeout):
        source = current.resolve(strict=True)
        if expected_current and source != Path(expected_current).resolve(strict=True):
            raise ValueError("selection changed since inspection; refusing stale operation")
        conflicts = environment_conflicts()
        if conflicts:
            raise ValueError("package-manager environment conflict: " + ", ".join(conflicts))
        metadata = package_metadata(source)
        actual = sha256(source / "bin/codex.exe")
        if actual.lower() != expected_sha256.lower():
            raise ValueError("CLI identity mismatch; selection left unchanged")
        provenance = read_json(source / "todo-visible-build.json")
        if provenance.get("cli_sha256", "").lower() != actual:
            raise ValueError("build provenance identity mismatch")
        if "+todo-visible." not in metadata["version"]:
            raise ValueError("protect accepts only the already accepted downstream baseline")
        custom = root / "custom"
        if custom.is_symlink() or custom.is_junction():
            raise ValueError("custom package root is redirected; selection left unchanged")
        if source.parent == custom.resolve():
            # Recover acceptance after an older protection process switched but
            # stopped before its receipt. The preserved source is an independent oracle.
            original = root / "releases" / source.name
            before = inventory(source)
            if not original.is_dir() or inventory(original) != before:
                raise ValueError("protected baseline cannot be reconciled with its preserved original")
            new_json(root / "todo-visible-receipts" / f"{time.time_ns()}-{uuid.uuid4().hex}.json", {
                "schema": 1, "kind": "director-accepted-baseline", "previous": str(original),
                "selected": str(source), "cli_sha256": actual, "files": before,
                "pairing_qualified": False,
            })
            return status(home)
        if source.parent != (root / "releases").resolve():
            raise ValueError("selection is outside the expected releases tree")
        before = inventory(source)
        custom.mkdir(exist_ok=True)
        destination = custom / f"{metadata['version']}-{metadata['target']}"
        if destination.is_symlink() or destination.is_junction() or destination.resolve().parent != custom.resolve():
            raise ValueError("protected package destination is redirected")
        if destination.exists():
            if inventory(destination) != before:
                raise ValueError("existing protected package differs; it was not overwritten")
        else:
            staged = custom / (".staging-" + uuid.uuid4().hex)
            shutil.copytree(source, staged)
            if inventory(staged) != before:
                raise ValueError(f"copied package differs; retained for inspection at {staged}")
            # Both fully resolved targets are inside the explicitly owned custom root.
            if staged.resolve().parent != custom.resolve() or destination.resolve().parent != custom.resolve():
                raise ValueError("staging target escaped custom root")
            staged.rename(destination)
        new_json(root / "todo-visible-receipts" / f"{time.time_ns()}-{uuid.uuid4().hex}.json", {
            "schema": 1, "kind": "director-accepted-baseline", "previous": str(source),
            "selected": str(destination.resolve()), "cli_sha256": actual, "files": before,
            "pairing_qualified": False,
        })
        retarget(current, destination)
        return status(home)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", type=Path, default=Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")))
    parser.add_argument("--lock-timeout", type=float, default=30.0)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("status")
    protection = commands.add_parser("protect", help="protect the already accepted installed baseline")
    protection.add_argument("--expected-sha256", required=True)
    protection.add_argument("--expected-current")
    args = parser.parse_args()
    try:
        if not math.isfinite(args.lock_timeout) or not 0 <= args.lock_timeout <= 60:
            raise ValueError("lock timeout must be finite and between 0 and 60 seconds")
        if args.command == "protect":
            if not re.fullmatch(r"[0-9a-fA-F]{64}", args.expected_sha256):
                raise ValueError("expected SHA256 must contain exactly 64 hexadecimal characters")
            result = protect(args.home.resolve(), args.expected_sha256, args.expected_current, args.lock_timeout)
        else:
            result = status(args.home.resolve())
        print(json.dumps(result, indent=2, sort_keys=True))
    except (OSError, ValueError, KeyError) as error:
        print(f"codex maintenance: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
