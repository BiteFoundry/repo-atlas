#!/usr/bin/env python3
"""PGO training driver: runs libatlas_clang over the bundled corpus the way repo-atlas does.

Per iteration: parse train.cc with IR recording and a root-filtered visit, build a PCH of train_hdr.h
in-process, then parse train.cc with -include-pch, visited under each AtlasLoadedPpMode. An instrumented
library writes its .profraw when this process exits, to LLVM_PROFILE_FILE (set by --profraw-dir).
"""

from __future__ import annotations

import argparse
import ctypes as C
import json
import os
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE, HEADER = HERE / "train.cc", HERE / "train_hdr.h"
# DetailedPreprocessingRecord | KeepGoing | IgnoreNonErrorsFromIncludedFiles, as repo-atlas parses units
PARSE_OPTIONS = 0x1 | 0x200 | 0x4000
PP_FULL, PP_SKIP_SYSTEM, PP_SKIP_ALL = 0, 1, 2  # AtlasLoadedPpMode
CHILD_VISIT_CONTINUE, CHILD_VISIT_RECURSE = 1, 2
VP, INT, UINT, STR = C.c_void_p, C.c_int, C.c_uint, C.c_char_p


class Cursor(C.Structure):
    _fields_ = [("kind", INT), ("xdata", INT), ("data", VP * 3)]


class Location(C.Structure):
    _fields_ = [("ptr_data", VP * 2), ("int_data", UINT)]


VISITOR = C.CFUNCTYPE(INT, Cursor, Cursor, VP)
CLASSIFY = C.CFUNCTYPE(INT, STR, VP)


class RootFilter(C.Structure):
    _fields_ = [("classify", CLASSIFY), ("user_data", VP), ("loaded_pp_mode", INT)]


OUT = [C.POINTER(VP), C.POINTER(C.c_size_t), C.POINTER(VP)]
SIGNATURES = {
    "atlas_clang_abi_version": (C.c_uint32, []),
    "atlas_clang_resource_dir": (STR, []),
    "atlas_clang_set_record_ir": (INT, [INT]),
    "atlas_clang_emit_active_ir": (INT, OUT),
    "atlas_clang_build_pch": (INT, [INT, C.POINTER(STR), STR, INT, STR, *OUT]),
    "atlas_clang_free_string": (None, [VP]),
    "atlas_clang_set_root_filter": (None, [C.POINTER(RootFilter), C.POINTER(RootFilter)]),
    "clang_createIndex": (VP, [INT, INT]),
    "clang_disposeIndex": (None, [VP]),
    "clang_parseTranslationUnit2": (INT, [VP, STR, C.POINTER(STR), INT, VP, UINT, UINT, C.POINTER(VP)]),
    "clang_getNumDiagnostics": (UINT, [VP]),
    "clang_getTranslationUnitCursor": (Cursor, [VP]),
    "clang_getCursorLocation": (Location, [Cursor]),
    "clang_Location_isInSystemHeader": (INT, [Location]),
    "clang_visitChildren": (UINT, [Cursor, VISITOR, VP]),
    "clang_disposeTranslationUnit": (None, [VP]),
}


def load(lib_path: Path) -> C.CDLL:
    lib = C.CDLL(str(lib_path))
    for name, (restype, argtypes) in SIGNATURES.items():
        fn = getattr(lib, name)
        fn.restype, fn.argtypes = restype, argtypes
    return lib


def c_argv(args: list[str]) -> C.Array:
    return (C.c_char_p * len(args))(*(a.encode() for a in args))


def call_json(lib: C.CDLL, fn, *args) -> dict:
    """Calls an atlas_clang_* function that answers JSON through out-pointers; a failure ends the run."""
    out, size, err = VP(), C.c_size_t(), VP()
    rc = fn(*args, C.byref(out), C.byref(size), C.byref(err))
    text = C.string_at(out.value, size.value).decode() if out.value else ""
    msg = C.string_at(err.value).decode(errors="replace") if err.value else "no JSON"
    for ptr in (out, err):
        if ptr.value:
            lib.atlas_clang_free_string(ptr)
    data = json.loads(text) if rc == 0 and text else None
    if not data:
        raise SystemExit(f"{fn.__name__} failed (rc={rc}): {msg}")
    return data


def visit(lib: C.CDLL, tu: VP, mode: int) -> int:
    """Visits the unit under a root filter that keeps this folder's files, skipping system entities as repo-atlas does."""
    root = str(HERE).encode()
    classify = CLASSIFY(lambda path, _data: int(path.startswith(root)))
    seen = 0

    def on_cursor(cursor: Cursor, _parent: Cursor, _data: int) -> int:
        nonlocal seen
        if lib.clang_Location_isInSystemHeader(lib.clang_getCursorLocation(cursor)):
            return CHILD_VISIT_CONTINUE
        seen += 1
        return CHILD_VISIT_RECURSE

    prev = RootFilter()
    lib.atlas_clang_set_root_filter(C.byref(RootFilter(classify, None, mode)), C.byref(prev))
    try:
        lib.clang_visitChildren(lib.clang_getTranslationUnitCursor(tu), VISITOR(on_cursor), None)
    finally:
        lib.atlas_clang_set_root_filter(C.byref(prev), None)
    if not seen:
        raise SystemExit(f"root-filtered visit (loaded_pp_mode={mode}) saw no cursor")
    return seen


def parse_unit(lib: C.CDLL, args: list[str], modes: tuple[int, ...]) -> str:
    """One unit as repo-atlas handles a C++ unit: IR recording on, parse, root-filtered visits, then the IR."""
    index = lib.clang_createIndex(0, 0)
    tu = VP()
    lib.atlas_clang_set_record_ir(1)
    rc = lib.clang_parseTranslationUnit2(
        index, str(SOURCE).encode(), c_argv(args), len(args), None, 0, PARSE_OPTIONS, C.byref(tu))
    if rc != 0 or not tu.value:
        raise SystemExit(f"clang_parseTranslationUnit2 failed (CXErrorCode {rc}) with {args}")
    diags = lib.clang_getNumDiagnostics(tu)
    if diags:
        raise SystemExit(f"{SOURCE.name}: {diags} diagnostic(s) with {args}")
    cursors = [visit(lib, tu, mode) for mode in modes]
    ir = call_json(lib, lib.atlas_clang_emit_active_ir)
    lib.clang_disposeTranslationUnit(tu)
    lib.clang_disposeIndex(index)
    return f"{cursors} cursors, {len(json.dumps(ir))} B IR"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--dist-dir", required=True, type=Path, help="staged sidecar holding lib/libclang.so")
    ap.add_argument("--iterations", type=int, default=8)
    ap.add_argument("--profraw-dir", type=Path, help="sets LLVM_PROFILE_FILE=<dir>/atlas-%%p-%%m.profraw")
    args = ap.parse_args()
    if args.profraw_dir:
        args.profraw_dir.mkdir(parents=True, exist_ok=True)
        # read by the profile runtime when the library loads, so it is set before that
        os.environ["LLVM_PROFILE_FILE"] = str(args.profraw_dir.resolve() / "atlas-%p-%m.profraw")

    lib = load(args.dist_dir / "lib" / "libclang.so")
    abi = lib.atlas_clang_abi_version()
    if abi != 2:
        raise SystemExit(f"atlas_clang_abi_version() is {abi}, expected 2")
    flags = ["-std=c++17", f"-resource-dir={lib.atlas_clang_resource_dir().decode()}"]
    with tempfile.TemporaryDirectory(prefix="atlas-pgo-") as tmp:
        pch = Path(tmp) / "train_hdr.pch"
        pch_argv = ["clang++", *flags, "-Xclang", "-detailed-preprocessing-record", "-xc++-header", str(HEADER), "-o", str(pch)]
        for i in range(args.iterations):
            plain = parse_unit(lib, flags, (PP_FULL,))
            meta = call_json(lib, lib.atlas_clang_build_pch, len(pch_argv), c_argv(pch_argv), str(HERE).encode(), 1, tmp.encode())
            with_pch = parse_unit(lib, [*flags, "-include-pch", str(pch)], (PP_FULL, PP_SKIP_SYSTEM, PP_SKIP_ALL))
            print(f"[train] {i + 1}/{args.iterations} plain: {plain}; pch: {len(meta['deps'])} deps; with pch: {with_pch}", flush=True)
    print(f"[train] OK; LLVM_PROFILE_FILE={os.environ.get('LLVM_PROFILE_FILE', '(unset)')}")


if __name__ == "__main__":
    main()
