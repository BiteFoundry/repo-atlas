#!/usr/bin/env python3
"""Verify a staged libatlas_clang directory (layout, arch, ABI exports, CRT/glibc, optional ctypes smoke)."""

from __future__ import annotations

import argparse
import ctypes
import re
import shutil
import struct
import subprocess
import sys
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


def check_exports(text: str, prefix: str = "") -> None:
    missing = [s for s in EXPECTED_EXPORTS if f"{prefix}{s}" not in text]
    if missing:
        raise RuntimeError(f"Missing expected ABI exports: {', '.join(missing)}")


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


def run_native_smoke(lib_path: Path) -> None:
    lib = ctypes.CDLL(str(lib_path))
    lib.atlas_clang_abi_version.restype = ctypes.c_uint32
    lib.atlas_clang_resource_dir.restype = ctypes.c_char_p
    abi = lib.atlas_clang_abi_version()
    if abi != 2:
        raise RuntimeError(f"Expected atlas_clang_abi_version() == 2, got {abi}")
    res = lib.atlas_clang_resource_dir()
    if not res:
        raise RuntimeError("atlas_clang_resource_dir() returned null")
    res_dir = Path(res.decode("utf-8"))
    if not (res_dir / "include" / "stddef.h").is_file():
        raise RuntimeError(f"atlas_clang_resource_dir() missing include/stddef.h: {res_dir}")
    if sys.platform == "win32":
        probe = (
            "import ctypes, _ctypes, sys; "
            "lib = ctypes.CDLL(sys.argv[1]); "
            "assert lib.atlas_clang_abi_version() == 2; "
            "_ctypes.FreeLibrary(lib._handle)"
        )
        proc = subprocess.run([sys.executable, "-c", probe, str(lib_path)], check=False)
        if proc.returncode != 0:
            raise RuntimeError(
                f"Windows FreeLibrary + exit smoke failed (rc={proc.returncode & 0xFFFFFFFF:#x}): {lib_path}"
            )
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
