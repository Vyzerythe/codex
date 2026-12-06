"""Complete a successful remote build's runtime evidence without selecting it."""
import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import shutil
import sys

import contract
import maintain as base


def require_normal_user():
    if os.name != "nt":
        raise ValueError("runtime qualification requires Windows")
    if sys.version_info < (3, 14):
        raise ValueError("runtime qualification requires current Python 3.14 or newer")
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    security = ctypes.WinDLL("advapi32", use_last_error=True)
    kernel.GetCurrentProcess.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    security.OpenProcessToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)]
    security.OpenProcessToken.restype = wintypes.BOOL
    security.GetTokenInformation.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                             wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
    security.GetTokenInformation.restype = wintypes.BOOL
    security.IsTokenRestricted.argtypes = [wintypes.HANDLE]
    security.IsTokenRestricted.restype = wintypes.BOOL
    token = wintypes.HANDLE()
    if not security.OpenProcessToken(kernel.GetCurrentProcess(), 0x0008, ctypes.byref(token)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        elevation = wintypes.DWORD()
        size = wintypes.DWORD()
        # TOKEN_INFORMATION_CLASS::TokenElevation; TOKEN_ELEVATION is one DWORD.
        if not security.GetTokenInformation(token, 20, ctypes.byref(elevation),
                                            ctypes.sizeof(elevation), ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        if elevation.value or security.IsTokenRestricted(token):
            raise ValueError("runtime qualification requires a normal non-elevated, non-restricted user token")
    finally:
        kernel.CloseHandle(token)


def qualify(build, acquisition, output, version, upstream, verify_build, verify_final, socket_root):
    require_normal_user()
    from build import official_package
    from package_runtime import qualify_runtime_matrix

    build, output = Path(build).resolve(strict=True), Path(output).resolve()
    if output.is_relative_to(build):
        raise ValueError("qualification output must be outside original build evidence")
    original_manifest = build / "qualification.json"
    original_digest = base.sha256(original_manifest)
    record, _ = verify_build(build, original_digest, acquisition["control_commit"], version, upstream)
    if output.exists() or output.is_symlink() or output.is_junction():
        raise ValueError("qualification output already exists or is redirected")
    output.mkdir(parents=True, exist_ok=False)
    for entry in sorted(build.iterdir()):
        if entry.is_symlink() or entry.is_junction():
            raise ValueError("build evidence contains a redirected entry")
        destination = output / ("build-qualification.json" if entry.name == "qualification.json" else entry.name)
        if entry.is_dir():
            shutil.copytree(entry, destination)
        else:
            with destination.open("xb") as stream:
                stream.write(entry.read_bytes())
    if (base.inventory(output / "package") != record["files"]
            or base.inventory(output / "probes") != record["probes"]
            or base.inventory(output / "logs") != record["logs"]
            or base.inventory(output / "licenses") != record["licenses"]
            or base.sha256(output / "build-qualification.json") != original_digest):
        raise ValueError("copied build evidence differs; original retained unchanged")
    base.new_json(output / "build-acquisition.json", acquisition)
    stock_output = output / "stock-inputs"
    stock_output.mkdir()
    official, official_inputs = official_package(version, stock_output)
    if official_inputs != base.read_json(build / "build-provenance.json").get("official_inputs"):
        raise ValueError("official package inputs changed since the authenticated build")
    target = base.read_json(contract.ROOT / "maintenance/todo-visible/target.json")
    historical = official
    if version != target["upstream_version"]:
        historical_output = output / "historical-stock-inputs"
        historical_output.mkdir()
        historical, historical_inputs = official_package(target["upstream_version"], historical_output)
    else:
        historical_inputs = official_inputs
    if historical_inputs != record.get("historical_stock_inputs"):
        raise ValueError("historical control inputs changed since the authenticated build")
    runtime = qualify_runtime_matrix(output / "package", historical, output / "probes/connected-check.exe",
        output / "logs/packaged-runtime", socket_root, official)
    base.new_json(output / "runtime-comparison.json", runtime)
    completed = {**record, "runtime_qualification": "complete-local-runtime",
                 "build_manifest_sha256": original_digest,
                 "build_acquisition_sha256": base.sha256(output / "build-acquisition.json"),
                 "runtime_comparison_sha256": base.sha256(output / "runtime-comparison.json"),
                 "logs": base.inventory(output / "logs")}
    base.new_json(output / "qualification.json", completed)
    verify_final(output, base.sha256(output / "qualification.json"), acquisition["control_commit"], version, upstream)
    if base.sha256(original_manifest) != original_digest:
        raise ValueError("original build evidence changed during runtime qualification")
    return output
