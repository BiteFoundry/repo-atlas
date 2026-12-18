#!/usr/bin/env python3
"""PGO training driver: runs libatlas_clang over a corpus the way repo-atlas parses C and C++ units.

Per iteration, with repo-atlas's flags and the cursor queries it makes while visiting a unit: train.cc
without a PCH (root filter, JSON IR); a chained PCH of train_hdr.h and train_ext.h, built in-process;
train.cc on that PCH once per AtlasLoadedPpMode (decl filter, skip_file_decls, AIR1 IR); train.c as C11;
units that do not compile (missing #include, syntax error, incomplete type), which must still parse and
visit; and, with --llvm-src, a fixed slice of llvm/lib/Support. An instrumented library writes its
.profraw when this process exits, to LLVM_PROFILE_FILE (set by --profraw-dir).
"""

from __future__ import annotations

import argparse
import ctypes as C
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE, C_SOURCE = HERE / "train.cc", HERE / "train.c"
HEADER, EXT_HEADER = HERE / "train_hdr.h", HERE / "train_ext.h"
LIBRARY = {"win32": "bin/libclang.dll", "darwin": "lib/libclang.dylib"}.get(sys.platform, "lib/libclang.so")
# DetailedPreprocessingRecord | KeepGoing | IgnoreNonErrorsFromIncludedFiles, as repo-atlas parses units
PARSE_OPTIONS = 0x1 | 0x200 | 0x4000
PP_FULL, PP_SKIP_SYSTEM, PP_SKIP_ALL = 0, 1, 2  # AtlasLoadedPpMode
DF_SYS_NS, DF_PEEK_PP, DF_SKIP_PCH = 1, 2, 4  # AtlasDeclFilterFlags
# train.cc on the chained PCH, one unit per loaded_pp_mode: decl filter flags, class of the PCH headers, pins
PCH_VISITS = (
    (PP_FULL, 0, 1, ()),
    (PP_SKIP_SYSTEM, DF_SYS_NS | DF_PEEK_PP, 1, (b"std",)),
    (PP_SKIP_ALL, DF_SYS_NS | DF_PEEK_PP | DF_SKIP_PCH, 2, ()),
)
CHILD_VISIT_CONTINUE, CHILD_VISIT_RECURSE = 1, 2
CURSOR_NAMESPACE, CURSOR_TRANSLATION_UNIT = 22, 300
SEVERITY_ERROR = 3
# units with errors repo-atlas still parses and visits (and emits no IR for)
RECOVERY = {
    "missing_include.cc": '#include "atlas_pgo_absent.h"\n#include <vector>\n'
    "std::vector<Absent> xs;\nint use() { return absent(xs.size()); }\n",
    "syntax_error.cc": "struct S { int a; };\nint broken( { return 1 }\nint fine() { return 2; }\n"
    "struct T : S { void m() { a = ; } };\n",
    "incomplete_type.cc": "struct Fwd;\nint size(Fwd &f) { return sizeof(f); }\n"
    "struct Has { Fwd member; };\nFwd make() { return {}; }\n",
}
# --llvm-src: llvm/lib/Support files, parsed against stand-ins for the CMake-generated llvm/Config headers
SUPPORT_SLICE = ("StringRef.cpp", "StringMap.cpp", "SmallVector.cpp", "FormatVariadic.cpp", "JSON.cpp",
                 "SourceMgr.cpp", "YAMLParser.cpp", "APInt.cpp", "regexec.c", "regerror.c")
LLVM_CONFIG = {
    "llvm-config.h": "#define LLVM_ENABLE_THREADS 1\n#define LLVM_HAS_ATOMICS 1\n#define LLVM_UNREACHABLE_OPTIMIZE 1\n"
    "#ifndef _WIN32\n#define LLVM_ON_UNIX 1\n#endif\n",
    "abi-breaking.h": "#define LLVM_ENABLE_ABI_BREAKING_CHECKS 0\n#define LLVM_ENABLE_REVERSE_ITERATION 0\n",
}
VP, INT, UINT, STR = C.c_void_p, C.c_int, C.c_uint, C.c_char_p


class Cursor(C.Structure):
    _fields_ = [("kind", INT), ("xdata", INT), ("data", VP * 3)]


class Location(C.Structure):
    _fields_ = [("ptr_data", VP * 2), ("int_data", UINT)]


class String(C.Structure):
    _fields_ = [("data", VP), ("private_flags", UINT)]


class Type(C.Structure):
    _fields_ = [("kind", INT), ("data", VP * 2)]


class Range(C.Structure):
    _fields_ = [("ptr_data", VP * 2), ("begin_int_data", UINT), ("end_int_data", UINT)]


class Token(C.Structure):
    _fields_ = [("int_data", UINT * 4), ("ptr_data", VP)]


class FileId(C.Structure):
    _fields_ = [("data", C.c_ulonglong * 3)]


VISITOR = C.CFUNCTYPE(INT, Cursor, Cursor, VP)
CLASSIFY = C.CFUNCTYPE(INT, STR, VP)
ON_BYTES = C.CFUNCTYPE(INT, C.POINTER(C.c_uint8), C.c_size_t, VP)


class RootFilter(C.Structure):
    _fields_ = [("classify", CLASSIFY), ("user_data", VP), ("loaded_pp_mode", INT)]


class DeclFilter(C.Structure):
    _fields_ = [("classify", CLASSIFY), ("user_data", VP), ("loaded_pp_mode", INT), ("flags", C.c_uint32),
                ("pinned_namespaces", C.POINTER(STR)), ("pinned_namespace_count", C.c_size_t)]


class ParseOpts(C.Structure):
    _fields_ = [("skip_file_decls", INT)]


class IrEmitOpts(C.Structure):
    _fields_ = [("engine", INT), ("keep_events", INT)]


OUT = [C.POINTER(VP), C.POINTER(C.c_size_t), C.POINTER(VP)]
LOCATION_OUT = [Location, C.POINTER(VP), C.POINTER(UINT), C.POINTER(UINT), C.POINTER(UINT)]
SIGNATURES = {
    "atlas_clang_abi_version": (C.c_uint32, []),
    "atlas_clang_resource_dir": (STR, []),
    "atlas_clang_set_record_ir": (INT, [INT]),
    "atlas_clang_emit_active_ir": (INT, OUT),
    "atlas_clang_emit_active_ir_bin": (INT, [C.POINTER(IrEmitOpts), ON_BYTES, VP, C.POINTER(VP)]),
    "atlas_clang_build_pch": (INT, [INT, C.POINTER(STR), STR, INT, STR, *OUT]),
    "atlas_clang_free_string": (None, [VP]),
    "atlas_clang_set_root_filter": (None, [C.POINTER(RootFilter), C.POINTER(RootFilter)]),
    "atlas_clang_set_decl_filter": (None, [C.POINTER(DeclFilter), C.POINTER(DeclFilter)]),
    "atlas_clang_set_parse_opts": (None, [C.POINTER(ParseOpts), C.POINTER(ParseOpts)]),
    "clang_createIndex": (VP, [INT, INT]),
    "clang_disposeIndex": (None, [VP]),
    "clang_parseTranslationUnit2": (INT, [VP, STR, C.POINTER(STR), INT, VP, UINT, UINT, C.POINTER(VP)]),
    "clang_disposeTranslationUnit": (None, [VP]),
    "clang_getNumDiagnostics": (UINT, [VP]),
    "clang_getDiagnostic": (VP, [VP, UINT]),
    "clang_getDiagnosticSeverity": (INT, [VP]),
    "clang_getDiagnosticSpelling": (String, [VP]),
    "clang_getDiagnosticLocation": (Location, [VP]),
    "clang_disposeDiagnostic": (None, [VP]),
    "clang_getCString": (STR, [String]),
    "clang_disposeString": (None, [String]),
    "clang_getTranslationUnitCursor": (Cursor, [VP]),
    "clang_visitChildren": (UINT, [Cursor, VISITOR, VP]),
    "clang_getCursorKind": (INT, [Cursor]),
    "clang_isDeclaration": (UINT, [INT]),
    "clang_getCursorLocation": (Location, [Cursor]),
    "clang_Location_isInSystemHeader": (INT, [Location]),
    "clang_getExpansionLocation": (None, LOCATION_OUT),
    "clang_getSpellingLocation": (None, LOCATION_OUT),
    "clang_getFileLocation": (None, LOCATION_OUT),
    "clang_getFileUniqueID": (INT, [VP, C.POINTER(FileId)]),
    "clang_getCursorSpelling": (String, [Cursor]),
    "clang_getCursorDisplayName": (String, [Cursor]),
    "clang_getCursorUSR": (String, [Cursor]),
    "clang_Cursor_getRawCommentText": (String, [Cursor]),
    "clang_getCanonicalCursor": (Cursor, [Cursor]),
    "clang_getCursorReferenced": (Cursor, [Cursor]),
    "clang_getCursorSemanticParent": (Cursor, [Cursor]),
    "clang_getCursorType": (Type, [Cursor]),
    "clang_getCanonicalType": (Type, [Type]),
    "clang_getTypeSpelling": (String, [Type]),
    "clang_getCursorExtent": (Range, [Cursor]),
    "clang_tokenize": (None, [VP, Range, C.POINTER(C.POINTER(Token)), C.POINTER(UINT)]),
    "clang_getTokenSpelling": (String, [VP, Token]),
    "clang_disposeTokens": (None, [VP, C.POINTER(Token), UINT]),
}


def load(dist_dir: Path) -> C.CDLL:
    lib = C.CDLL(str(dist_dir / LIBRARY))
    for name, (restype, argtypes) in SIGNATURES.items():
        fn = getattr(lib, name)
        fn.restype, fn.argtypes = restype, argtypes
    return lib


def c_argv(args: list[str]) -> C.Array:
    return (C.c_char_p * len(args))(*(a.encode() for a in args))


def text(lib: C.CDLL, s: String) -> str:
    """The text of a CXString, which is disposed."""
    raw = lib.clang_getCString(s)
    lib.clang_disposeString(s)
    return raw.decode(errors="replace") if raw else ""


def take_error(lib: C.CDLL, err: VP) -> str:
    msg = C.string_at(err.value).decode(errors="replace") if err.value else "no message"
    if err.value:
        lib.atlas_clang_free_string(err)
    return msg


def call_json(lib: C.CDLL, fn, *args) -> dict:
    """Calls an atlas_clang_* function that answers JSON through out-pointers; a failure ends the run."""
    out, size, err = VP(), C.c_size_t(), VP()
    rc = fn(*args, C.byref(out), C.byref(size), C.byref(err))
    text_ = C.string_at(out.value, size.value).decode() if out.value else ""
    if out.value:
        lib.atlas_clang_free_string(out)
    msg = take_error(lib, err)
    data = json.loads(text_) if rc == 0 and text_ else None
    if not data:
        raise SystemExit(f"{fn.__name__} failed (rc={rc}): {msg}")
    return data


def emit_json(lib: C.CDLL) -> int:
    return len(json.dumps(call_json(lib, lib.atlas_clang_emit_active_ir)))


def emit_bin(lib: C.CDLL) -> int:
    """The unit's AIR1 payload from the CodeGen engine, as repo-atlas reads it; returns its size."""
    payload: list[bytes] = []
    on_bytes = ON_BYTES(lambda data, size, _user: payload.append(C.string_at(data, size)) or 0)
    err = VP()
    rc = lib.atlas_clang_emit_active_ir_bin(C.byref(IrEmitOpts(0, 0)), on_bytes, None, C.byref(err))
    msg = take_error(lib, err)
    if rc != 0 or not payload or not payload[0].startswith(b"AIR1"):
        raise SystemExit(f"atlas_clang_emit_active_ir_bin failed (rc={rc}): {msg}")
    return len(payload[0])


def classifier(root: Path, pch_headers: tuple[Path, ...] = (), pch_class: int = 1) -> CLASSIFY:
    """1 for files under root (pch_class for the precompiled headers), 0 for the rest."""
    prefix = os.path.normcase(str(root))
    headers = {os.path.normcase(str(p)) for p in pch_headers}

    def classify(path: bytes, _data: int) -> int:
        p = os.path.normcase(os.path.normpath(path.decode(errors="replace")))
        return pch_class if p in headers else int(p.startswith(prefix))

    return CLASSIFY(classify)


def decl_filter(root: Path, mode: int, flags: int, pch_class: int = 1, pins: tuple[bytes, ...] = ()) -> DeclFilter:
    pinned = (STR * len(pins))(*pins)
    return DeclFilter(classifier(root, (HEADER, EXT_HEADER), pch_class), None, mode, flags, pinned, len(pins))


def tokens(lib: C.CDLL, tu: VP, cursor: Cursor) -> None:
    toks, count = C.POINTER(Token)(), UINT()
    lib.clang_tokenize(tu, lib.clang_getCursorExtent(cursor), C.byref(toks), C.byref(count))
    for i in range(count.value):
        text(lib, lib.clang_getTokenSpelling(tu, toks[i]))
    lib.clang_disposeTokens(tu, toks, count)


def declaration(lib: C.CDLL, tu: VP, cursor: Cursor, parent: Cursor) -> None:
    for fn in (lib.clang_getCursorUSR, lib.clang_getCursorDisplayName, lib.clang_Cursor_getRawCommentText):
        text(lib, fn(cursor))
    lib.clang_getCanonicalCursor(cursor)
    lib.clang_getCursorSemanticParent(cursor)
    text(lib, lib.clang_getTypeSpelling(lib.clang_getCanonicalType(lib.clang_getCursorType(cursor))))
    if lib.clang_getCursorKind(parent) in (CURSOR_TRANSLATION_UNIT, CURSOR_NAMESPACE):
        tokens(lib, tu, cursor)


def query(lib: C.CDLL, tu: VP, cursor: Cursor, parent: Cursor) -> int:
    """What repo-atlas asks of a cursor while collecting facts; cursors in system headers are passed over."""
    loc = lib.clang_getCursorLocation(cursor)
    if lib.clang_Location_isInSystemHeader(loc):
        return CHILD_VISIT_CONTINUE
    file, line, col, offset = VP(), UINT(), UINT(), UINT()
    lib.clang_getSpellingLocation(loc, C.byref(file), C.byref(line), C.byref(col), C.byref(offset))
    lib.clang_getExpansionLocation(loc, C.byref(file), C.byref(line), C.byref(col), C.byref(offset))
    if file.value:
        lib.clang_getFileUniqueID(file, C.byref(FileId()))
    text(lib, lib.clang_getCursorSpelling(cursor))
    lib.clang_getCursorReferenced(cursor)
    if lib.clang_isDeclaration(lib.clang_getCursorKind(cursor)):
        declaration(lib, tu, cursor, parent)
    return CHILD_VISIT_RECURSE


def visit(lib: C.CDLL, tu: VP, unit_filter: RootFilter | DeclFilter) -> int:
    """Visits the unit under a root or decl filter, as repo-atlas collects its facts; returns the cursors kept."""
    kept = 0

    def on_cursor(cursor: Cursor, parent: Cursor, _data: int) -> int:
        nonlocal kept
        answer = query(lib, tu, cursor, parent)
        kept += answer == CHILD_VISIT_RECURSE
        return answer

    is_decl = isinstance(unit_filter, DeclFilter)
    set_filter = lib.atlas_clang_set_decl_filter if is_decl else lib.atlas_clang_set_root_filter
    prev = type(unit_filter)()
    set_filter(C.byref(unit_filter), C.byref(prev))
    try:
        lib.clang_visitChildren(lib.clang_getTranslationUnitCursor(tu), VISITOR(on_cursor), None)
    finally:
        set_filter(C.byref(prev), None)
    if not kept:
        raise SystemExit(f"filtered visit (loaded_pp_mode={unit_filter.loaded_pp_mode}) kept no cursor")
    return kept


def errors(lib: C.CDLL, tu: VP) -> tuple[int, list[str]]:
    """Counts the error diagnostics, reading each one as repo-atlas does."""
    count, samples = 0, []
    for i in range(lib.clang_getNumDiagnostics(tu)):
        diag = lib.clang_getDiagnostic(tu, i)
        if lib.clang_getDiagnosticSeverity(diag) >= SEVERITY_ERROR:
            count += 1
            msg = text(lib, lib.clang_getDiagnosticSpelling(diag))
            line = UINT()
            lib.clang_getFileLocation(lib.clang_getDiagnosticLocation(diag), C.byref(VP()), C.byref(line), None, None)
            if len(samples) < 5:
                samples.append(f"line {line.value}: {msg}")
        lib.clang_disposeDiagnostic(diag)
    return count, samples


def parse_unit(lib: C.CDLL, source: Path, args: list[str], unit_filter, emit=None,
               skip_file_decls: int = 0, require_clean: bool = False) -> list[int]:
    """One unit as repo-atlas handles it: IR recording on, parse, diagnostics, a filtered visit, then its IR
    when it compiled. Returns [errors, cursors kept, IR bytes]."""
    index, tu, prev = lib.clang_createIndex(0, 0), VP(), ParseOpts()
    lib.atlas_clang_set_record_ir(1)
    lib.atlas_clang_set_parse_opts(C.byref(ParseOpts(skip_file_decls)), C.byref(prev))
    rc = lib.clang_parseTranslationUnit2(
        index, str(source).encode(), c_argv(args), len(args), None, 0, PARSE_OPTIONS, C.byref(tu))
    lib.atlas_clang_set_parse_opts(C.byref(prev), None)
    if rc != 0 or not tu.value:
        raise SystemExit(f"{source.name}: clang_parseTranslationUnit2 failed (CXErrorCode {rc}) with {args}")
    errs, samples = errors(lib, tu)
    if require_clean and errs:
        detail = "; ".join(samples)
        raise SystemExit(f"{source.name}: {errs} error(s); the training corpus must compile ({detail})")
    cursors = visit(lib, tu, unit_filter)
    ir = emit(lib) if emit and not errs else 0
    lib.clang_disposeTranslationUnit(tu)
    lib.clang_disposeIndex(index)
    return [errs, cursors, ir]


def build_pch(lib: C.CDLL, header: Path, args: list[str], pch: Path, tmp: Path) -> int:
    """Builds a PCH in-process with the arguments repo-atlas passes; returns its dependency count."""
    argv = ["clang++", *args, "-fpch-instantiate-templates", "-Xclang", "-detailed-preprocessing-record",
            "-x", "c++-header", str(header), "-Wno-error", "-o", str(pch)]
    meta = call_json(lib, lib.atlas_clang_build_pch, len(argv), c_argv(argv), str(HERE).encode(), 1, str(tmp).encode())
    return len(meta["deps"])


def unit_flags(lib: C.CDLL, std: str) -> list[str]:
    """The flags repo-atlas parses a unit with (atlas-cpp parse/args.rs) plus a typical -O2 build."""
    flags = [f"-std={std}", "-O2", "-w", "-fparse-all-comments", f"-resource-dir={lib.atlas_clang_resource_dir().decode()}"]
    if sys.platform == "darwin":
        flags += ["-isysroot", subprocess.check_output(["xcrun", "--show-sdk-path"], text=True).strip()]
    if sys.platform == "win32" and std.startswith("c++"):
        # LLVM 21.1.8 libclang parses newer runner MSVC STL headers (e.g. VS 18 / 14.52) that otherwise emit STL1000
        flags += ["-fno-delayed-template-parsing", "-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"]
    return flags


def support_slice(llvm_src: Path, tmp: Path, cc: list[str], c: list[str]) -> list[tuple[Path, list[str]]]:
    """SUPPORT_SLICE with its arguments: llvm/include, then the llvm/Config stand-ins written under tmp."""
    config = tmp / "include" / "llvm" / "Config"
    config.mkdir(parents=True)
    for name, body in LLVM_CONFIG.items():
        (config / name).write_text(body)
    includes = [f"-I{llvm_src / 'llvm' / 'include'}", f"-I{tmp / 'include'}"]
    support = llvm_src / "llvm" / "lib" / "Support"
    return [(support / name, [*(c if name.endswith(".c") else cc), *includes]) for name in SUPPORT_SLICE]


def iteration(lib: C.CDLL, tmp: Path, cc: list[str], c: list[str], llvm: list[tuple[Path, list[str]]]) -> str:
    totals = [0, 0, 0]

    def add(result: list[int]) -> list[int]:
        totals[:] = [a + b for a, b in zip(totals, result)]
        return result

    add(parse_unit(lib, SOURCE, cc, RootFilter(classifier(HERE), None, PP_FULL), emit_json, require_clean=True))
    hdr_pch, ext_pch = tmp / "train_hdr.pch", tmp / "train_ext.pch"
    deps = build_pch(lib, HEADER, cc, hdr_pch, tmp)
    deps += build_pch(lib, EXT_HEADER, [*cc, "-include-pch", str(hdr_pch)], ext_pch, tmp)
    for mode, flags, pch_class, pins in PCH_VISITS:
        unit_filter = decl_filter(HERE, mode, flags, pch_class, pins)
        add(parse_unit(lib, SOURCE, [*cc, "-include-pch", str(ext_pch)], unit_filter, emit_bin, 1, require_clean=True))
    add(parse_unit(lib, C_SOURCE, c, decl_filter(HERE, PP_FULL, DF_SYS_NS), emit_bin, require_clean=True))
    recovered = [0, 0, 0]
    for name in RECOVERY:
        filter_tmp = RootFilter(classifier(tmp), None, PP_FULL)
        recovered = [a + b for a, b in zip(recovered, add(parse_unit(lib, tmp / name, cc, filter_tmp, emit_bin)))]
    llvm_errors = 0
    for source, args in llvm:
        root = source.parents[2]
        llvm_errors += add(parse_unit(lib, source, args, decl_filter(root, PP_FULL, DF_SYS_NS | DF_PEEK_PP), emit_bin))[0]
    units = 2 + len(PCH_VISITS) + len(RECOVERY) + len(llvm)
    return (f"{units} units, {totals[1]} cursors, {totals[2]} B IR, PCH chain {deps} deps; "
            f"recovery: {recovered[0]} expected errors; llvm slice: {llvm_errors} errors")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--dist-dir", required=True, type=Path, help=f"staged sidecar holding {LIBRARY}")
    ap.add_argument("--iterations", type=int, default=8)
    ap.add_argument("--llvm-src", type=Path, help="llvm-project checkout: adds a slice of llvm/lib/Support")
    ap.add_argument("--profraw-dir", type=Path, help="sets LLVM_PROFILE_FILE=<dir>/atlas-%%p-%%m.profraw")
    args = ap.parse_args()
    if args.profraw_dir:
        args.profraw_dir.mkdir(parents=True, exist_ok=True)
        # read by the profile runtime when the library loads, so it is set before that
        os.environ["LLVM_PROFILE_FILE"] = str(args.profraw_dir.resolve() / "atlas-%p-%m.profraw")

    lib = load(args.dist_dir)
    abi = lib.atlas_clang_abi_version()
    if abi != 3:
        raise SystemExit(f"atlas_clang_abi_version() is {abi}, expected 3")
    cc, c = unit_flags(lib, "c++17"), unit_flags(lib, "c11")
    start = time.monotonic()
    tmp = Path(tempfile.mkdtemp(prefix="atlas-pgo-"))
    try:
        for name, body in RECOVERY.items():
            (tmp / name).write_text(body)
        llvm = support_slice(args.llvm_src.resolve(), tmp, cc, c) if args.llvm_src else []
        for i in range(args.iterations):
            print(f"[train] {i + 1}/{args.iterations} {iteration(lib, tmp, cc, c, llvm)} "
                  f"({time.monotonic() - start:.1f} s)", flush=True)
    finally:
        # Python 3.12's TemporaryDirectory._rmtree still raises PermissionError inside _resetperms on Windows
        shutil.rmtree(tmp, ignore_errors=True)
    print(f"[train] OK in {time.monotonic() - start:.1f} s; LLVM_PROFILE_FILE={os.environ.get('LLVM_PROFILE_FILE', '(unset)')}")


if __name__ == "__main__":
    main()
