#!/usr/bin/env python3
"""Verify a staged libatlas_clang directory (layout, arch, ABI exports, CRT/glibc, optional ctypes smoke)."""

from __future__ import annotations

import _ctypes
import argparse
import ctypes
import re
import shutil
import struct
import subprocess
import sys
import threading
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]

EXPECTED_EXPORTS = [
    "atlas_clang_abi_version",
    "atlas_clang_resource_dir",
    "atlas_clang_set_record_ir",
    "atlas_clang_emit_active_ir",
    "atlas_clang_build_pch",
    "atlas_clang_free_string",
    "atlas_clang_set_root_filter",
    "atlas_clang_set_parse_opts",
    "atlas_clang_set_decl_filter",
    "atlas_clang_emit_active_ir_bin",
]

TARGETS = {
    "linux-x64": ("linux", "x64", "lib/libclang.so"),
    "linux-arm64": ("linux", "arm64", "lib/libclang.so"),
    "win32-x64": ("win32", "x64", "bin/libclang.dll"),
    "win32-arm64": ("win32", "arm64", "bin/libclang.dll"),
    "darwin-arm64": ("darwin", "arm64", "lib/libclang.dylib"),
    "darwin-x64": ("darwin", "x64", "lib/libclang.dylib"),
}


def run_text(cmd: list[str]) -> str:
    return subprocess.check_output(cmd, text=True, encoding="utf-8", errors="replace")


def exported_atlas_symbols(text: str, prefix: str = "") -> set[str]:
    """atlas_clang_* names in a symbol listing, without the Mach-O `_` or an ELF `@ATLAS_n`."""
    names = set()
    for token in text.split():
        name = token.removeprefix(prefix).split("@", 1)[0]
        if name.startswith("atlas_clang_"):
            names.add(name)
    return names


def check_exports(text: str, prefix: str = "") -> None:
    found = exported_atlas_symbols(text, prefix)
    expected = set(EXPECTED_EXPORTS)
    if found != expected:
        raise RuntimeError(
            f"ABI exports differ: missing {sorted(expected - found)}, unexpected {sorted(found - expected)}"
        )


def check_layout(dist_dir: Path, lib_rel: str) -> Path:
    lib_path = dist_dir / lib_rel
    if not lib_path.is_file() or lib_path.stat().st_size == 0:
        raise RuntimeError(f"Missing non-empty library: {lib_path}")
    headers = list(dist_dir.glob("lib/clang/*/include/stddef.h"))
    if not headers:
        raise RuntimeError(f"Missing bundled Clang resource headers (stddef.h) under {dist_dir / 'lib/clang'}")
    lic = dist_dir / "LLVM-LICENSE.txt"
    if not lic.is_file():
        raise RuntimeError(f"Missing LLVM license notice: {lic}")
    return lib_path


def verify_windows(lib_path: Path, cpu: str, require_static_crt: bool) -> None:
    data = lib_path.read_bytes()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    machine = struct.unpack_from("<H", data, pe + 4)[0]
    want = 0xAA64 if cpu == "arm64" else 0x8664
    if machine != want:
        raise RuntimeError(f"Expected PE machine 0x{want:04x}, got 0x{machine:04x}")

    readobj = shutil.which("llvm-readobj")
    dumpbin = shutil.which("dumpbin")
    if readobj:
        check_exports(run_text([readobj, "--coff-exports", str(lib_path)]))
        if require_static_crt:
            imports = run_text([readobj, "--coff-imports", str(lib_path)]).lower()
            bad = [dll for dll in ("vcruntime140", "msvcp140") if dll in imports]
            if bad:
                raise RuntimeError(f"Dynamic MSVC CRT dependency found despite --require-static-crt: {bad}")
    elif dumpbin:
        check_exports(run_text([dumpbin, "/EXPORTS", str(lib_path)]))
        if require_static_crt:
            deps = run_text([dumpbin, "/DEPENDENTS", str(lib_path)]).lower()
            bad = [dll for dll in ("vcruntime140", "msvcp140") if dll in deps]
            if bad:
                raise RuntimeError(f"Dynamic MSVC CRT dependency found despite --require-static-crt: {bad}")
    else:
        raise RuntimeError("Neither llvm-readobj nor dumpbin found to inspect PE exports")


def parse_ver(raw: str) -> tuple[int, int, int]:
    parts = [int(x) for x in raw.strip().removeprefix("GLIBC_").split(".")]
    while len(parts) < 3:
        parts.append(0)
    return (parts[0], parts[1], parts[2])


def format_ver(v: tuple[int, int, int]) -> str:
    return f"{v[0]}.{v[1]}.{v[2]}" if v[2] else f"{v[0]}.{v[1]}"


def verify_linux_glibc(readelf: str, lib_path: Path, max_glibc: str) -> None:
    ver_out = run_text([readelf, "--version-info", "-W", str(lib_path)])
    max_tuple = parse_ver(max_glibc)
    found = sorted({parse_ver(m) for m in re.findall(r"\bGLIBC_(\d+\.\d+(?:\.\d+)?)\b", ver_out)})
    offending = [v for v in found if v > max_tuple]
    if offending:
        labels = ", ".join(f"GLIBC_{format_ver(v)}" for v in offending)
        raise RuntimeError(f"ELF requires glibc newer than {max_glibc}: {labels}")
    if found:
        print(f"[verify] glibc OK: highest GLIBC_{format_ver(found[-1])} (max {max_glibc})")


def verify_linux(lib_path: Path, cpu: str, require_static_crt: bool, max_glibc: str) -> None:
    hdr = lib_path.read_bytes()[:64]
    if hdr[:4] != b"\x7fELF":
        raise RuntimeError(f"Not an ELF file: {lib_path}")
    machine = struct.unpack_from("<H", hdr, 18)[0]
    want = 183 if cpu == "arm64" else 62
    if machine != want:
        raise RuntimeError(f"Expected ELF e_machine {want}, got {machine}")

    nm = shutil.which("llvm-nm") or shutil.which("nm")
    if not nm:
        raise RuntimeError("Neither llvm-nm nor nm found to inspect ELF exports")
    check_exports(run_text([nm, "-D", "--defined-only", str(lib_path)]))

    readelf = shutil.which("llvm-readelf") or shutil.which("readelf")
    if not readelf:
        raise RuntimeError("Neither llvm-readelf nor readelf found to inspect ELF metadata")
    if require_static_crt:
        dyn = run_text([readelf, "-d", str(lib_path)])
        needed = re.findall(r"\(NEEDED\).*\[([^\]]+)\]", dyn)
        bad = [lib for lib in needed if lib.startswith(("libstdc++.so", "libgcc_s.so"))]
        if bad:
            raise RuntimeError(f"Unexpected dynamic C++/GCC runtime dependency: {bad} (all NEEDED: {needed})")
    verify_linux_glibc(readelf, lib_path, max_glibc)


def verify_macos(lib_path: Path, cpu: str) -> None:
    want = "arm64" if cpu == "arm64" else "x86_64"
    lipo = run_text(["lipo", "-info", str(lib_path)])
    if want not in lipo:
        raise RuntimeError(f"Expected macOS arch {want}, lipo reported: {lipo.strip()}")
    check_exports(run_text(["nm", "-gU", str(lib_path)]), prefix="_")
    otool = run_text(["otool", "-L", str(lib_path)])
    for line in otool.splitlines()[1:]:
        dep = line.strip().split(" ", 1)[0]
        if dep.startswith(("/opt/homebrew", "/usr/local", "/opt/local")):
            raise RuntimeError(f"Non-system macOS dependency found: {dep}")


# --native-smoke on Windows: each scenario runs in a process of its own (smoke_child), so a crash in CRT, FLS or TLS
# teardown after FreeLibrary (0xC0000005) is that process's exit code. repo-atlas loads libclang per clang::Clang and
# frees it on drop, on a thread that lives on, then loads it again.
SMOKE_SCENARIOS = {
    "exit-free": "4 threads parse + emit AIR1 and exit, then FreeLibrary",
    "no-free": "4 threads parse + emit AIR1 and exit, then the process exits with libclang loaded",
    "alive-free": "FreeLibrary while the 4 threads that parsed are alive, then they exit",
    "reload": "parse + AIR1, FreeLibrary, load again, parse + AIR1, FreeLibrary on one thread",
}
SMOKE_THREADS = 4
SMOKE_SOURCE = (
    b"struct Point { int x, y; int sum() const { return x + y; } };\n"
    b"int twice(Point p) { return p.sum() * 2; }\n"
)
SMOKE_CHILD = "import sys; sys.path.insert(0, sys.argv[1]); import verify; verify.smoke_child(sys.argv[2], sys.argv[3])"
VP = ctypes.c_void_p


class UnsavedFile(ctypes.Structure):
    _fields_ = [("filename", ctypes.c_char_p), ("contents", ctypes.c_char_p), ("length", ctypes.c_ulong)]


class IrEmitOpts(ctypes.Structure):
    _fields_ = [("engine", ctypes.c_int), ("keep_events", ctypes.c_int)]


ON_BYTES = ctypes.CFUNCTYPE(ctypes.c_int, ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t, VP)


def load_smoke_lib(lib_path: str) -> ctypes.CDLL:
    lib = ctypes.CDLL(lib_path)
    lib.atlas_clang_abi_version.restype = ctypes.c_uint32
    abi = lib.atlas_clang_abi_version()
    if abi != 3:
        raise RuntimeError(f"Expected atlas_clang_abi_version() == 3, got {abi}")
    lib.clang_createIndex.restype = VP
    lib.clang_disposeIndex.argtypes = [VP]
    lib.clang_parseTranslationUnit2.argtypes = [
        VP, ctypes.c_char_p, VP, ctypes.c_int, ctypes.POINTER(UnsavedFile), ctypes.c_uint, ctypes.c_uint,
        ctypes.POINTER(VP),
    ]
    lib.clang_disposeTranslationUnit.argtypes = [VP]
    lib.atlas_clang_set_record_ir.argtypes = [ctypes.c_int]
    lib.atlas_clang_emit_active_ir_bin.argtypes = [ctypes.POINTER(IrEmitOpts), ON_BYTES, VP, ctypes.POINTER(VP)]
    lib.atlas_clang_free_string.argtypes = [VP]
    return lib


def parse_and_emit(lib: ctypes.CDLL) -> None:
    """Parses SMOKE_SOURCE with IR recording on and checks its AIR1 payload, as repo-atlas parses a unit."""
    index, tu, err, payload = lib.clang_createIndex(0, 0), VP(), VP(), []
    unsaved = UnsavedFile(b"smoke.cc", SMOKE_SOURCE, len(SMOKE_SOURCE))
    lib.atlas_clang_set_record_ir(1)
    rc = lib.clang_parseTranslationUnit2(index, b"smoke.cc", None, 0, ctypes.byref(unsaved), 1, 0, ctypes.byref(tu))
    if rc == 0 and tu.value:
        on_bytes = ON_BYTES(lambda data, size, _user: payload.append(ctypes.string_at(data, size)) or 0)
        rc = lib.atlas_clang_emit_active_ir_bin(ctypes.byref(IrEmitOpts(0, 0)), on_bytes, None, ctypes.byref(err))
        if err.value:
            lib.atlas_clang_free_string(err)
        lib.clang_disposeTranslationUnit(tu)
    lib.clang_disposeIndex(index)
    if rc != 0 or not payload or not payload[0].startswith(b"AIR1"):
        head = payload[0][:4] if payload else None
        raise RuntimeError(f"smoke.cc: parse or AIR1 emission failed (rc={rc}, payload starts {head})")


def smoke_child(lib_path: str, scenario: str) -> None:
    """Runs one SMOKE_SCENARIOS entry in this process."""
    lib = load_smoke_lib(lib_path)
    if scenario == "reload":
        parse_and_emit(lib)
        _ctypes.FreeLibrary(lib._handle)
        lib = load_smoke_lib(lib_path)
        parse_and_emit(lib)
        _ctypes.FreeLibrary(lib._handle)
        return
    errors: list[Exception] = []
    parsed, release = threading.Barrier(SMOKE_THREADS + 1), threading.Event()

    def work() -> None:
        try:
            parse_and_emit(lib)
        except Exception as exc:  # raised again on the main thread
            errors.append(exc)
        parsed.wait()
        release.wait()

    threads = [threading.Thread(target=work) for _ in range(SMOKE_THREADS)]

    def finish() -> None:
        release.set()
        for thread in threads:
            thread.join()

    for thread in threads:
        thread.start()
    parsed.wait()
    if scenario != "alive-free":
        finish()
    if scenario != "no-free":
        _ctypes.FreeLibrary(lib._handle)
    finish()
    if errors:
        raise errors[0]


def run_windows_smoke(lib_path: Path) -> None:
    for scenario, what in SMOKE_SCENARIOS.items():
        child = [sys.executable, "-c", SMOKE_CHILD, str(Path(__file__).resolve().parent), str(lib_path), scenario]
        rc = subprocess.run(child, check=False).returncode
        if rc != 0:
            raise RuntimeError(
                f"Windows native smoke '{scenario}' ({what}) failed (rc={rc & 0xFFFFFFFF:#x}): {lib_path}"
            )
    print(f"[verify] Windows load/parse/FreeLibrary smoke OK: {', '.join(SMOKE_SCENARIOS)}")


def run_native_smoke(lib_path: Path) -> None:
    lib = ctypes.CDLL(str(lib_path))
    lib.atlas_clang_abi_version.restype = ctypes.c_uint32
    lib.atlas_clang_resource_dir.restype = ctypes.c_char_p
    abi = lib.atlas_clang_abi_version()
    if abi != 3:
        raise RuntimeError(f"Expected atlas_clang_abi_version() == 3, got {abi}")
    res = lib.atlas_clang_resource_dir()
    if not res:
        raise RuntimeError("atlas_clang_resource_dir() returned null")
    res_dir = Path(res.decode("utf-8"))
    if not (res_dir / "include" / "stddef.h").is_file():
        raise RuntimeError(f"atlas_clang_resource_dir() missing include/stddef.h: {res_dir}")
    if sys.platform == "win32":
        run_windows_smoke(lib_path)
    else:
        parse_and_emit(load_smoke_lib(str(lib_path)))
    print(f"[verify] native smoke OK: abi={abi} resource_dir={res_dir}")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--dist-dir", required=True, type=Path)
    ap.add_argument("--target", required=True, choices=sorted(TARGETS))
    ap.add_argument("--require-static-crt", action="store_true")
    ap.add_argument("--max-glibc", default="2.28")
    ap.add_argument("--native-smoke", action="store_true")
    args = ap.parse_args()

    os_name, cpu, lib_rel = TARGETS[args.target]
    lib_path = check_layout(args.dist_dir, lib_rel)
    if os_name == "win32":
        verify_windows(lib_path, cpu, args.require_static_crt)
    elif os_name == "linux":
        verify_linux(lib_path, cpu, args.require_static_crt, args.max_glibc)
    else:
        verify_macos(lib_path, cpu)

    if args.native_smoke:
        run_native_smoke(lib_path)
    print(f"[verify] PASS ({args.target}): {lib_path}")


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(f"[verify] FAIL: {exc}", file=sys.stderr)
        sys.exit(1)
