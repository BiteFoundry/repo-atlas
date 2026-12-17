#!/usr/bin/env python3
"""Build libatlas_clang (libclang + single-pass IR & in-process PCH) from llvmorg-21.1.8."""

from __future__ import annotations

import argparse
import os
import platform
import shutil
import subprocess
import tarfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
ATLAS_CLANG_DIR = REPO_ROOT / "atlas-clang"
SRC_DIR = ATLAS_CLANG_DIR / "src"

COPIED_SOURCES = [
    "AtlasExt.h",
    "AtlasExtInternal.h",
    "AtlasExt.cpp",
    "UnitIrEmitter.cpp",
    "RootFilter.cpp",
]


# ASTReader::FindExternalLexicalDecls for the translation unit, one declaration at a time:
# ASTUnit is a friend of ASTReader, so the reader itself stays unpatched.
ATLAS_TU_LEXICAL_DECLS = """\
bool ASTUnit::visitAtlasExternalTULexicalDecls(
    llvm::function_ref<bool(Decl::Kind)> IsClosedKind,
    llvm::function_ref<int(SourceLocation)> FilterLoc,
    llvm::function_ref<bool(Decl *)> OnDecl) const {
  if (!Reader)
    return false;
  const TranslationUnitDecl *TUDecl = getASTContext().getTranslationUnitDecl();
  bool PredefsVisited[NUM_PREDEF_DECL_IDS] = {};
  for (const auto &Lexical : Reader->TULexicalDecls) {
    auto *M = Lexical.first;
    auto Contents = Lexical.second;
    for (size_t I = 0, N = Contents.size(); I + 1 < N; I += 2) {
      auto K = (Decl::Kind)+Contents[I];
      auto RawID = (uint64_t)+Contents[I + 1];
      if (RawID < NUM_PREDEF_DECL_IDS) {
        if (PredefsVisited[RawID])
          continue;
        PredefsVisited[RawID] = true;
      }
      GlobalDeclID GID =
          Reader->getGlobalDeclID(*M, LocalDeclID::get(*Reader, *M, RawID));
      if (IsClosedKind(K)) {
        // the location is in the declaration offset table: nothing is deserialized
        int Decision = FilterLoc(Reader->getSourceLocationForDeclID(GID));
        if (Decision < 0)
          return true;
        if (Decision > 0)
          continue;
      }
      Decl *D = Reader->GetDecl(GID);
      if (D && !TUDecl->isDeclInLexicalTraversal(D) && OnDecl(D))
        return true;
    }
  }
  return false;
}

"""


def write_if_changed(path: Path, content: str) -> None:
    if path.is_file() and path.read_text(encoding="utf-8") == content:
        return
    path.write_text(content, encoding="utf-8", newline="\n")


def patch_text(text: str, path: Path, target: str, replacement: str) -> str:
    count = text.count(target)
    if count != 1:
        raise RuntimeError(f"{path}: expected 1 match for patch anchor, found {count}:\n{target[:200]}")
    return text.replace(target, replacement, 1)


def git_head_text(llvm_src: Path, rel: str) -> str:
    out = subprocess.check_output(
        ["git", "-C", str(llvm_src), "show", f"HEAD:{rel}"],
        text=True,
        encoding="utf-8",
    )
    return out.replace("\r\n", "\n")


def patch_ast_unit(llvm_src: Path) -> None:
    rel = "clang/include/clang/Frontend/ASTUnit.h"
    text = git_head_text(llvm_src, rel)
    text = patch_text(
        text,
        llvm_src / rel,
        "class CompilerInvocation;",
        "class CodeGenOptions;\nclass CompilerInvocation;",
    )
    text = patch_text(
        text,
        llvm_src / rel,
        "  const PreprocessorOptions &getPreprocessorOpts() const {",
        "  using AtlasConsumerHook = std::unique_ptr<ASTConsumer> (*)(ASTUnit &);\n"
        "  static void setAtlasConsumerHook(AtlasConsumerHook Hook);\n"
        "  static std::unique_ptr<ASTConsumer> createAtlasHookConsumer(ASTUnit &Unit);\n"
        "  const CodeGenOptions &getCodeGenOpts() const;\n"
        "  bool visitAtlasExternalTULexicalDecls(\n"
        "      llvm::function_ref<bool(Decl::Kind)> IsClosedKind,\n"
        "      llvm::function_ref<int(SourceLocation)> FilterLoc,\n"
        "      llvm::function_ref<bool(Decl *)> OnDecl) const;\n\n"
        "  const PreprocessorOptions &getPreprocessorOpts() const {",
    )
    write_if_changed(llvm_src / rel, text)

    rel = "clang/lib/Frontend/ASTUnit.cpp"
    text = git_head_text(llvm_src, rel)
    text = patch_text(
        text,
        llvm_src / rel,
        '#include "clang/Frontend/MultiplexConsumer.h"',
        '#include "clang/Basic/CodeGenOptions.h"\n#include "clang/Frontend/MultiplexConsumer.h"',
    )
    text = patch_text(
        text,
        llvm_src / rel,
        "    return std::make_unique<TopLevelDeclTrackerConsumer>(\n"
        "        Unit, Unit.getCurrentTopLevelHashValue());",
        "    auto Tracker = std::make_unique<TopLevelDeclTrackerConsumer>(\n"
        "        Unit, Unit.getCurrentTopLevelHashValue());\n"
        "    if (auto Extra = ASTUnit::createAtlasHookConsumer(Unit)) {\n"
        "      std::vector<std::unique_ptr<ASTConsumer>> Consumers;\n"
        "      Consumers.push_back(std::move(Tracker));\n"
        "      Consumers.push_back(std::move(Extra));\n"
        "      return std::make_unique<MultiplexConsumer>(std::move(Consumers));\n"
        "    }\n"
        "    return Tracker;",
    )
    text = patch_text(
        text,
        llvm_src / rel,
        "StringRef ASTUnit::getMainFileName() const {",
        "static std::atomic<ASTUnit::AtlasConsumerHook> AtlasHook{nullptr};\n\n"
        "void ASTUnit::setAtlasConsumerHook(AtlasConsumerHook Hook) {\n"
        "  AtlasHook.store(Hook, std::memory_order_release);\n"
        "}\n\n"
        "std::unique_ptr<ASTConsumer> ASTUnit::createAtlasHookConsumer(ASTUnit &Unit) {\n"
        "  if (auto Hook = AtlasHook.load(std::memory_order_acquire))\n"
        "    return Hook(Unit);\n"
        "  return nullptr;\n"
        "}\n\n"
        "const CodeGenOptions &ASTUnit::getCodeGenOpts() const {\n"
        "  return Invocation->getCodeGenOpts();\n"
        "}\n\n"
        + ATLAS_TU_LEXICAL_DECLS
        + "StringRef ASTUnit::getMainFileName() const {",
    )
    write_if_changed(llvm_src / rel, text)


def patch_libclang(llvm_src: Path) -> None:
    rel = "clang/tools/libclang/CMakeLists.txt"
    text = git_head_text(llvm_src, rel)
    text = patch_text(
        text,
        llvm_src / rel,
        "  Obsolete.cpp\n",
        "  Obsolete.cpp\n  AtlasExt.cpp\n  UnitIrEmitter.cpp\n  RootFilter.cpp\n",
    )
    text = patch_text(
        text,
        llvm_src / rel,
        "  clangBasic\n",
        "  clangBasic\n  clangCodeGen\n",
    )
    write_if_changed(llvm_src / rel, text)

    rel = "clang/tools/libclang/CIndex.cpp"
    text = git_head_text(llvm_src, rel)
    text = patch_text(
        text,
        llvm_src / rel,
        '#include "CIndexer.h"',
        '#include "AtlasExtInternal.h"\n#include "CIndexer.h"',
    )
    text = patch_text(
        text,
        llvm_src / rel,
        "  } else if (getenv(\"LIBCLANG_RESOURCE_USAGE\")) {\n"
        "    if (CXTranslationUnit *TU = out_TU)\n"
        "      PrintLibclangResourceUsage(*TU);\n"
        "  }\n\n"
        "  return result;",
        "  } else if (getenv(\"LIBCLANG_RESOURCE_USAGE\")) {\n"
        "    if (CXTranslationUnit *TU = out_TU)\n"
        "      PrintLibclangResourceUsage(*TU);\n"
        "  }\n\n"
        "  if (result == CXError_Success && out_TU && *out_TU)\n"
        "    atlas_clang::onTuCreated(cxtu::getASTUnit(*out_TU));\n\n"
        "  return result;",
    )
    text = patch_text(
        text,
        llvm_src / rel,
        "    delete cxtu::getASTUnit(CTUnit);",
        "    atlas_clang::onTuDisposed(Unit);\n    delete cxtu::getASTUnit(CTUnit);",
    )
    visit_order = "    int VisitOrder[2] = {VisitPreprocessorLast, !VisitPreprocessorLast};"
    text = patch_text(
        text,
        llvm_src / rel,
        visit_order,
        "    if (RegionOfInterest.isInvalid() && !VisitDeclsOnly &&\n"
        "        atlas_clang::hasRootFilter())\n"
        "      return atlas_clang::visitFilteredTranslationUnit(\n"
        "          *this, TU, *CXXUnit, VisitPreprocessorLast,\n"
        "          [this](const Decl *D) { return handleDeclForVisitation(D); });\n\n"
        + visit_order,
    )
    write_if_changed(llvm_src / rel, text)

    rel = "clang/tools/libclang/libclang.map"
    map_text = git_head_text(llvm_src, rel)
    if "ATLAS_1 {" not in map_text:
        map_text += (
            "\nATLAS_1 {\n"
            "  global:\n"
            "    atlas_clang_abi_version;\n"
            "    atlas_clang_resource_dir;\n"
            "    atlas_clang_set_record_ir;\n"
            "    atlas_clang_emit_active_ir;\n"
            "    atlas_clang_build_pch;\n"
            "    atlas_clang_free_string;\n"
            "    atlas_clang_set_root_filter;\n"
            "};\n"
        )
    write_if_changed(llvm_src / rel, map_text)

    rel = "clang/tools/libclang/linker-script-to-export-list.py"
    export_py = git_head_text(llvm_src, rel)
    export_py = patch_text(
        export_py,
        llvm_src / rel,
        'r"^\\s+(clang_[^;]+)"',
        'r"^\\s+((?:clang|atlas_clang)_[^;]+)"',
    )
    write_if_changed(llvm_src / rel, export_py)


def apply_patches(llvm_src: Path) -> None:
    libclang_dir = llvm_src / "clang" / "tools" / "libclang"
    for name in COPIED_SOURCES:
        src = (SRC_DIR / name).read_text(encoding="utf-8")
        write_if_changed(libclang_dir / name, src)
    patch_ast_unit(llvm_src)
    patch_libclang(llvm_src)


def postprocess_unix_binary(main_bin: Path, dst_name: str) -> None:
    if dst_name == "libclang.so":
        strip_tool = shutil.which("llvm-strip") or shutil.which("strip")
        if strip_tool:
            subprocess.run([strip_tool, "--strip-unneeded", str(main_bin)], check=False)
        return
    if dst_name == "libclang.dylib":
        if shutil.which("install_name_tool"):
            subprocess.run(["install_name_tool", "-id", "@rpath/libclang.dylib", str(main_bin)], check=True)
        if shutil.which("codesign"):
            subprocess.run(["codesign", "--force", "--sign", "-", str(main_bin)], check=True)


def stage_binary(build_dir: Path, out_dir: Path, is_windows: bool) -> Path:
    if is_windows:
        dll = build_dir / "bin" / "libclang.dll"
        if not dll.is_file():
            raise RuntimeError(f"Expected {dll} not found")
        (out_dir / "bin").mkdir(parents=True, exist_ok=True)
        main_bin = out_dir / "bin" / "libclang.dll"
        shutil.copy2(dll, main_bin)
        return main_bin

    lib_dir = build_dir / "lib"
    candidates = sorted(
        [p for p in lib_dir.glob("libclang.so*") if not p.is_symlink()]
        + [p for p in lib_dir.glob("libclang*.dylib") if not p.is_symlink()],
        key=lambda p: p.stat().st_size,
        reverse=True,
    )
    if not candidates:
        raise RuntimeError(f"No built libclang shared library found in {lib_dir}")
    src_lib = candidates[0]
    dst_name = "libclang.dylib" if src_lib.suffix == ".dylib" else "libclang.so"
    (out_dir / "lib").mkdir(parents=True, exist_ok=True)
    main_bin = out_dir / "lib" / dst_name
    shutil.copy2(src_lib, main_bin)
    postprocess_unix_binary(main_bin, dst_name)
    return main_bin


def stage_output(llvm_src: Path, build_dir: Path, out_dir: Path, is_windows: bool, archive: Path | None) -> None:
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    main_bin = stage_binary(build_dir, out_dir, is_windows)
    res_roots = sorted((build_dir / "lib" / "clang").glob("*/include"))
    if not res_roots:
        raise RuntimeError(f"No Clang resource headers found under {build_dir / 'lib' / 'clang'}")
    res_inc = res_roots[0]
    ver_name = res_inc.parent.name
    shutil.copytree(res_inc, out_dir / "lib" / "clang" / ver_name / "include")

    llvm_license = llvm_src / "llvm" / "LICENSE.TXT"
    if llvm_license.is_file():
        shutil.copy2(llvm_license, out_dir / "LLVM-LICENSE.txt")

    size_mb = main_bin.stat().st_size / (1024 * 1024)
    tar_path = archive if archive is not None else out_dir.parent / f"{out_dir.name}.tar.gz"
    tar_path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(tar_path, "w:gz", compresslevel=6) as tf:
        tf.add(out_dir, arcname=".")
    tar_mb = tar_path.stat().st_size / (1024 * 1024)
    print(f"Staged {main_bin} ({size_mb:.2f} MB uncompressed) + resource headers -> {tar_path} ({tar_mb:.2f} MB .tar.gz)")


def default_target_triple() -> str:
    sys_name = platform.system()
    mach = platform.machine().lower()
    is_arm64 = mach in ("arm64", "aarch64")
    if sys_name == "Windows":
        return "aarch64-pc-windows-msvc" if is_arm64 else "x86_64-pc-windows-msvc"
    if sys_name == "Darwin":
        return "arm64-apple-darwin" if is_arm64 else "x86_64-apple-darwin"
    return "aarch64-unknown-linux-gnu" if is_arm64 else "x86_64-unknown-linux-gnu"


def append_windows_flags(cmake_args: list[str], args: argparse.Namespace) -> None:
    cmake_args += [
        "-DCMAKE_C_COMPILER=clang-cl",
        "-DCMAKE_CXX_COMPILER=clang-cl",
        "-DCMAKE_LINKER=lld-link",
        "-DLLVM_USE_CRT_RELEASE=MT",
    ]
    if args.static_crt:
        # Keep the default /MT CRT allocator: LLVM 21.1.8's LLVM_ENABLE_RPMALLOC compiles
        # LLVMSupport with ENABLE_OVERRIDE/ENABLE_PRELOAD and no BUILD_DYNAMIC_LINK, so
        # FlsAlloc(&_rpmalloc_thread_destructor) outlives FreeLibrary(libclang.dll) -> 0xC0000005.
        cmake_args.append("-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded")
    if args.target_triple.startswith("aarch64") and platform.machine().lower() not in ("arm64", "aarch64"):
        cmake_args += [
            "-DCMAKE_SYSTEM_NAME=Windows",
            "-DCMAKE_SYSTEM_PROCESSOR=ARM64",
            f"-DCMAKE_C_COMPILER_TARGET={args.target_triple}",
            f"-DCMAKE_CXX_COMPILER_TARGET={args.target_triple}",
            "-DCMAKE_EXE_LINKER_FLAGS=/machine:arm64",
            "-DCMAKE_SHARED_LINKER_FLAGS=/machine:arm64",
        ]


def append_linux_flags(cmake_args: list[str], args: argparse.Namespace) -> None:
    c_flags = ["-ffunction-sections", "-fdata-sections"]
    exe_link_flags: list[str] = []
    shared_link_flags = ["-Wl,--gc-sections"]
    if args.static_crt:
        shared_link_flags += ["-static-libstdc++", "-static-libgcc", "-Wl,--exclude-libs,ALL"]
    if args.use_lld:
        cmake_args.append("-DLLVM_USE_LINKER=lld")
        exe_link_flags.append("-fuse-ld=lld")
        shared_link_flags.append("-fuse-ld=lld")
    if args.pgo_gen:
        # HandleLLVMOptions adds -fprofile-generate to compile and link flags: the profile runtime goes into libclang.so
        cmake_args += ["-DLLVM_BUILD_INSTRUMENTED=IR", f"-DLLVM_PROFILE_DATA_DIR={args.pgo_gen.resolve()}"]
    if args.pgo_use:
        cmake_args.append(f"-DLLVM_PROFDATA_FILE={args.pgo_use.resolve()}")
    if args.sysroot or args.use_lld or args.pgo_gen or args.pgo_use:
        cmake_args += ["-DCMAKE_C_COMPILER=clang", "-DCMAKE_CXX_COMPILER=clang++"]
    if args.sysroot:
        sysroot = str(args.sysroot.resolve())
        proc = "aarch64" if args.target_triple.startswith("aarch64") else "x86_64"
        cmake_args += [
            "-DCMAKE_SYSTEM_NAME=Linux",
            f"-DCMAKE_SYSTEM_PROCESSOR={proc}",
            f"-DCMAKE_SYSROOT={sysroot}",
            f"-DCMAKE_C_COMPILER_TARGET={args.target_triple}",
            f"-DCMAKE_CXX_COMPILER_TARGET={args.target_triple}",
        ]
        if args.gcc_install_dir:
            gcc_flag = f"--gcc-install-dir={args.gcc_install_dir.resolve()}"
            c_flags.append(gcc_flag)
            exe_link_flags.append(gcc_flag)
            shared_link_flags.append(gcc_flag)
    flag_str = " ".join(c_flags)
    cmake_args += [
        f"-DCMAKE_C_FLAGS={flag_str}",
        f"-DCMAKE_CXX_FLAGS={flag_str}",
        f"-DCMAKE_SHARED_LINKER_FLAGS={' '.join(shared_link_flags)}",
    ]
    if exe_link_flags:
        cmake_args.append(f"-DCMAKE_EXE_LINKER_FLAGS={' '.join(exe_link_flags)}")


def append_macos_flags(cmake_args: list[str], args: argparse.Namespace) -> None:
    arch = args.osx_arch or ("x86_64" if args.target_triple.startswith("x86_64") else "arm64")
    cmake_args += [
        f"-DCMAKE_OSX_ARCHITECTURES={arch}",
        f"-DCMAKE_OSX_DEPLOYMENT_TARGET={args.osx_deployment_target}",
    ]


def build_cmake_args(args: argparse.Namespace, sys_name: str) -> list[str]:
    cmake_args = [
        "cmake",
        "-G", "Ninja",
        "-S", str(args.llvm_src / "llvm"),
        "-B", str(args.build_dir),
        "-DCMAKE_BUILD_TYPE=Release",
        "-DLLVM_ENABLE_PROJECTS=clang",
        "-DLLVM_TARGETS_TO_BUILD=",
        f"-DLLVM_DEFAULT_TARGET_TRIPLE={args.target_triple}",
        f"-DLLVM_HOST_TRIPLE={args.target_triple}",
        "-DBUILD_SHARED_LIBS=OFF",
        "-DLLVM_ENABLE_ASSERTIONS=OFF",
        "-DLLVM_INCLUDE_TESTS=OFF",
        "-DLLVM_INCLUDE_EXAMPLES=OFF",
        "-DLLVM_INCLUDE_BENCHMARKS=OFF",
        "-DLLVM_INCLUDE_DOCS=OFF",
        "-DLLVM_INCLUDE_UTILS=OFF",
        "-DCLANG_INCLUDE_TESTS=OFF",
        "-DCLANG_INCLUDE_DOCS=OFF",
        "-DCLANG_ENABLE_ARCMT=OFF",
        "-DCLANG_ENABLE_STATIC_ANALYZER=OFF",
        "-DCLANG_BUILD_TOOLS=ON",
        "-DLLVM_ENABLE_ZLIB=OFF",
        "-DLLVM_ENABLE_ZSTD=OFF",
        "-DLLVM_ENABLE_LIBXML2=OFF",
        "-DLLVM_ENABLE_TERMINFO=OFF",
        "-DLLVM_ENABLE_LIBEDIT=OFF",
        "-DLLVM_ENABLE_CURL=OFF",
    ]
    if args.lto:
        cmake_args.append("-DLLVM_ENABLE_LTO=Thin")
    if args.native_tool_dir:
        exe = ".exe" if sys_name == "Windows" else ""
        ndir = args.native_tool_dir.resolve()
        cmake_args += [
            f"-DLLVM_NATIVE_TOOL_DIR={ndir}",
            f"-DLLVM_TABLEGEN={ndir / f'llvm-tblgen{exe}'}",
            f"-DCLANG_TABLEGEN={ndir / f'clang-tblgen{exe}'}",
        ]
    if sys_name == "Windows":
        append_windows_flags(cmake_args, args)
    elif sys_name == "Linux":
        append_linux_flags(cmake_args, args)
    elif sys_name == "Darwin":
        append_macos_flags(cmake_args, args)
    return cmake_args


def parse_args() -> argparse.Namespace:
    ap = argparse.ArgumentParser()
    ap.add_argument("--llvm-src", required=True, type=Path)
    ap.add_argument("--build-dir", required=True, type=Path)
    ap.add_argument("--out-dir", type=Path)
    ap.add_argument("--archive", type=Path)
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 8)
    ap.add_argument("--target-triple", default=default_target_triple())
    ap.add_argument("--static-crt", action="store_true")
    ap.add_argument("--pgo-gen", type=Path, metavar="PROFRAW_DIR", help="Linux only: IR-instrumented build")
    ap.add_argument("--pgo-use", type=Path, metavar="PROFDATA", help="Linux only: build with a merged .profdata")
    ap.add_argument("--lto", action="store_true")
    ap.add_argument("--use-lld", action="store_true")
    ap.add_argument("--sysroot", type=Path)
    ap.add_argument("--gcc-install-dir", type=Path)
    ap.add_argument("--osx-arch", choices=["arm64", "x86_64"])
    ap.add_argument("--osx-deployment-target", default="11.0")
    ap.add_argument("--native-tool-dir", type=Path)
    ap.add_argument("--tblgen-only", action="store_true")
    ap.add_argument("--skip-patch", action="store_true")
    ap.add_argument("--reconfigure", action="store_true")
    ap.add_argument("--configure-only", action="store_true")
    return ap.parse_args()


def check_options(args: argparse.Namespace, sys_name: str) -> None:
    if args.pgo_gen and args.pgo_use:
        raise SystemExit("--pgo-gen and --pgo-use are two separate builds: pass one of them")
    if (args.pgo_gen or args.pgo_use) and (sys_name != "Linux" or args.tblgen_only):
        raise SystemExit("--pgo-gen / --pgo-use are Linux-only libclang builds (not with --tblgen-only)")
    if args.pgo_use and not (args.pgo_use.is_file() and args.pgo_use.stat().st_size > 0):
        raise SystemExit(f"--pgo-use {args.pgo_use}: no such non-empty .profdata file")


def main() -> None:
    args = parse_args()
    if not args.tblgen_only and not args.configure_only and not args.out_dir:
        raise SystemExit("--out-dir is required unless --tblgen-only or --configure-only is set")

    sys_name = platform.system()
    check_options(args, sys_name)
    if args.pgo_gen:
        args.pgo_gen.mkdir(parents=True, exist_ok=True)
    if not args.skip_patch:
        print("Applying minimal AtlasExt patches to llvm-project ...", flush=True)
        apply_patches(args.llvm_src)

    cmake_args = build_cmake_args(args, sys_name)
    if args.reconfigure or not (args.build_dir / "build.ninja").is_file():
        print("Configuring CMake ...", flush=True)
        subprocess.run(cmake_args, check=True)
    if args.configure_only:
        return

    targets = ["llvm-min-tblgen", "llvm-tblgen", "clang-tblgen"] if args.tblgen_only else ["libclang", "clang-resource-headers"]
    print(f"Building {' + '.join(targets)} with -j {args.jobs} ...", flush=True)
    subprocess.run(
        ["cmake", "--build", str(args.build_dir), "--target", *targets, "-j", str(args.jobs)],
        check=True,
    )
    if not args.tblgen_only:
        stage_output(args.llvm_src, args.build_dir, args.out_dir, sys_name == "Windows", args.archive)


if __name__ == "__main__":
    main()
