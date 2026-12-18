#include "AtlasExt.h"
#include "AtlasExtInternal.h"
#include "CIndexer.h"

#include "clang/AST/ASTConsumer.h"
#include "clang/AST/ASTContext.h"
#include "clang/AST/Decl.h"
#include "clang/AST/DeclCXX.h"
#include "clang/Basic/Diagnostic.h"
#include "clang/Basic/FileManager.h"
#include "clang/Basic/SourceManager.h"
#include "clang/Frontend/ASTUnit.h"
#include "clang/Frontend/CompilerInstance.h"
#include "clang/Frontend/CompilerInvocation.h"
#include "clang/Frontend/FrontendActions.h"
#include "clang/Frontend/TextDiagnosticBuffer.h"
#include "llvm/ADT/SmallString.h"
#include "llvm/Support/JSON.h"
#include "llvm/Support/Path.h"
#include "llvm/Support/VirtualFileSystem.h"
#include "llvm/Support/raw_ostream.h"

#include <atomic>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <set>
#include <string>
#include <unordered_map>
#include <vector>

namespace atlas_clang {
namespace {

std::atomic<bool> g_recordIr{false};
thread_local clang::ASTUnit *g_activeUnit = nullptr;

std::mutex g_eventsMutex;
std::unordered_map<const clang::ASTUnit *, std::vector<SemaEvent>> g_unitEvents;

class AtlasRecorderConsumer final : public clang::ASTConsumer {
  const clang::ASTUnit *Unit;
  std::vector<SemaEvent> Events;
  bool Finished = false;

  void appendLate(SemaEvent Ev) {
    std::lock_guard<std::mutex> Lock(g_eventsMutex);
    auto It = g_unitEvents.find(Unit);
    if (It != g_unitEvents.end())
      It->second.push_back(Ev);
  }

public:
  explicit AtlasRecorderConsumer(const clang::ASTUnit &U) : Unit(&U) {}

  void HandleTranslationUnit(clang::ASTContext &) override {
    Finished = true;
    std::lock_guard<std::mutex> Lock(g_eventsMutex);
    g_unitEvents[Unit] = std::move(Events);
  }

  void HandleInterestingDecl(clang::DeclGroupRef D) override {
    if (!Finished) {
      HandleTopLevelDecl(D);
      return;
    }
    std::lock_guard<std::mutex> Lock(g_eventsMutex);
    auto It = g_unitEvents.find(Unit);
    if (It == g_unitEvents.end())
      return;
    for (clang::Decl *Decl : D)
      It->second.push_back(SemaEvent{EventKind::TopLevel, Decl});
  }

  bool HandleTopLevelDecl(clang::DeclGroupRef D) override {
    for (clang::Decl *Decl : D)
      Events.push_back(SemaEvent{EventKind::TopLevel, Decl});
    return true;
  }

  void HandleInlineFunctionDefinition(clang::FunctionDecl *D) override {
    Events.push_back(SemaEvent{EventKind::InlineFn, D});
  }

  void HandleTagDeclDefinition(clang::TagDecl *D) override {
    Events.push_back(SemaEvent{EventKind::TagDef, D});
  }

  void HandleCXXImplicitFunctionInstantiation(clang::FunctionDecl *D) override {
    Events.push_back(SemaEvent{EventKind::ImplicitInst, D});
  }

  void HandleCXXStaticMemberVarInstantiation(clang::VarDecl *D) override {
    Events.push_back(SemaEvent{EventKind::StaticVarInst, D});
  }

  void CompleteTentativeDefinition(clang::VarDecl *D) override {
    Events.push_back(SemaEvent{EventKind::TentativeDef, D});
  }

  void HandleVTable(clang::CXXRecordDecl *RD) override {
    if (!Finished)
      Events.push_back(SemaEvent{EventKind::VTable, RD});
    else
      appendLate(SemaEvent{EventKind::VTable, RD});
  }
};

std::unique_ptr<clang::ASTConsumer> createRecorderConsumer(clang::ASTUnit &U) {
  if (!g_recordIr.load(std::memory_order_acquire))
    return nullptr;
  return std::make_unique<AtlasRecorderConsumer>(U);
}

struct HookRegistrar {
  HookRegistrar() {
    clang::ASTUnit::setAtlasConsumerHook(&createRecorderConsumer);
  }
} g_hookRegistrar;

char *dupString(const std::string &S, size_t *OutLen) {
  char *Buf = static_cast<char *>(std::malloc(S.size() + 1));
  if (!Buf)
    return nullptr;
  std::memcpy(Buf, S.data(), S.size());
  Buf[S.size()] = '\0';
  if (OutLen)
    *OutLen = S.size();
  return Buf;
}

const std::string &cachedResourceDir() {
  static std::string Dir = [] {
    clang::CIndexer Idx;
    return Idx.getClangResourcesPath();
  }();
  return Dir;
}

class AtlasGeneratePCHAction final : public clang::GeneratePCHAction {
  bool AllowProject;
  llvm::SmallString<256> TempDirNorm;

public:
  bool HasProjectHeader = false;
  std::set<std::string> Deps;

  AtlasGeneratePCHAction(bool AllowProj, llvm::StringRef TempDir)
      : AllowProject(AllowProj) {
    if (!TempDir.empty()) {
      TempDirNorm = TempDir;
      llvm::sys::path::native(TempDirNorm);
    }
  }

protected:
  void EndSourceFileAction() override {
    auto &SM = getCompilerInstance().getSourceManager();
    auto MainFID = SM.getMainFileID();
    for (unsigned I = 0, N = SM.local_sloc_entry_size(); I < N; ++I) {
      const clang::SrcMgr::SLocEntry &Entry = SM.getLocalSLocEntry(I);
      if (!Entry.isFile())
        continue;
      const auto &FI = Entry.getFile();
      auto Orig = FI.getContentCache().OrigEntry;
      if (!Orig)
        continue;
      auto FID = SM.translateFile(*Orig);
      if (FID == MainFID)
        continue;
      llvm::StringRef Name = Orig->getName();
      if (Name.empty())
        continue;
      llvm::SmallString<256> Abs(Name);
      if (llvm::sys::path::is_relative(Abs))
        getCompilerInstance().getFileManager().makeAbsolutePath(Abs);
      llvm::sys::path::remove_dots(Abs, /*remove_dot_dot=*/false);
      llvm::sys::path::native(Abs);
      if (!TempDirNorm.empty() && Abs.starts_with(TempDirNorm))
        continue;
      if (!AllowProject && FI.getFileCharacteristic() == clang::SrcMgr::C_User)
        HasProjectHeader = true;
      Deps.insert(std::string(Abs.str()));
    }
    clang::GeneratePCHAction::EndSourceFileAction();
  }
};

void setOutErr(char **OutErr, const std::string &Msg) {
  if (OutErr)
    *OutErr = dupString(Msg, nullptr);
}

std::string firstDiagError(const clang::TextDiagnosticBuffer &Buf,
                           const char *Fallback) {
  if (Buf.err_begin() != Buf.err_end())
    return Buf.err_begin()->second;
  return Fallback;
}

bool parsePchArgs(int Argc, const char *const *Argv, const std::string &ResDir,
                  std::vector<std::string> &OwnedArgs, std::string &OutputFile,
                  std::string &OutErr) {
  OwnedArgs.reserve(static_cast<size_t>(Argc) + 2);
  bool HasResDir = false;
  for (int I = 0; I < Argc; ++I) {
    std::string A = Argv[I] ? Argv[I] : "";
    if (A == "-o" && I + 1 < Argc && Argv[I + 1]) {
      OutputFile = Argv[++I];
      continue;
    }
    if (llvm::StringRef(A).starts_with("-o") && A.size() > 2) {
      OutputFile = A.substr(2);
      continue;
    }
    if (A == "-resource-dir" || llvm::StringRef(A).starts_with("-resource-dir="))
      HasResDir = true;
    OwnedArgs.push_back(std::move(A));
  }
  if (OutputFile.empty()) {
    OutErr = "missing -o output path for PCH";
    return false;
  }
  if (!HasResDir && !ResDir.empty())
    OwnedArgs.insert(OwnedArgs.begin() + 1, "-resource-dir=" + ResDir);
  return true;
}

std::string serializePchMetadata(const std::string &EffectiveRes,
                                 const std::set<std::string> &Deps) {
  std::string Json;
  llvm::raw_string_ostream OS(Json);
  llvm::json::OStream J(OS);
  J.object([&] {
    if (!EffectiveRes.empty())
      J.attribute("resource", EffectiveRes);
    J.attributeArray("deps", [&] {
      for (const auto &Dep : Deps)
        J.value(Dep);
    });
  });
  OS.flush();
  return Json;
}

llvm::IntrusiveRefCntPtr<llvm::vfs::FileSystem>
createPchVfs(const char *Cwd, std::string &OutErr) {
  llvm::IntrusiveRefCntPtr<llvm::vfs::FileSystem> VFS(
      llvm::vfs::createPhysicalFileSystem());
  if (Cwd && Cwd[0] != '\0') {
    if (auto EC = VFS->setCurrentWorkingDirectory(Cwd)) {
      OutErr = EC.message();
      return nullptr;
    }
  }
  return VFS;
}

int runBuildPch(int argc, const char *const *argv, const char *cwd,
                int allow_project, const char *temp_dir, std::string &OutJson,
                std::string &OutErr) {
  if (argc <= 0 || !argv) {
    OutErr = "empty argv";
    return 1;
  }
  auto VFS = createPchVfs(cwd, OutErr);
  if (!VFS)
    return 1;
  const std::string &ResDir = cachedResourceDir();
  std::vector<std::string> OwnedArgs;
  std::string OutputFile;
  if (!parsePchArgs(argc, argv, ResDir, OwnedArgs, OutputFile, OutErr))
    return 1;

  std::vector<const char *> ArgPtrs;
  ArgPtrs.reserve(OwnedArgs.size());
  for (const auto &S : OwnedArgs)
    ArgPtrs.push_back(S.c_str());

  auto DiagOpts = std::make_shared<clang::DiagnosticOptions>();
  auto *DiagBuf = new clang::TextDiagnosticBuffer();
  auto Diags = clang::CompilerInstance::createDiagnostics(*VFS, *DiagOpts,
                                                          DiagBuf, true);
  clang::CreateInvocationOptions CIOpts;
  CIOpts.VFS = VFS;
  CIOpts.Diags = Diags;
  auto CI = clang::createInvocation(ArgPtrs, std::move(CIOpts));
  if (!CI) {
    OutErr = firstDiagError(*DiagBuf, "createInvocation failed");
    return 2;
  }
  CI->getFrontendOpts().ProgramAction = clang::frontend::GeneratePCH;
  CI->getFrontendOpts().OutputFile = OutputFile;
  std::string EffectiveRes = CI->getHeaderSearchOpts().ResourceDir;
  if (EffectiveRes.empty())
    EffectiveRes = ResDir;

  std::shared_ptr<clang::CompilerInvocation> SharedCI(CI.release());
  auto OverlayVFS =
      clang::createVFSFromCompilerInvocation(*SharedCI, *Diags, VFS);
  clang::CompilerInstance Clang(SharedCI);
  Clang.setDiagnostics(Diags.get());
  Clang.createFileManager(OverlayVFS);
  Clang.createSourceManager(Clang.getFileManager());

  AtlasGeneratePCHAction Act(allow_project != 0, temp_dir ? temp_dir : "");
  bool Ok = Clang.ExecuteAction(Act);
  if (!Ok || Diags->hasErrorOccurred()) {
    OutErr = firstDiagError(*DiagBuf, "PCH compilation failed");
    return 3;
  }
  if (!allow_project && Act.HasProjectHeader) {
    OutErr = "project header exposed in system PCH";
    return 4;
  }
  OutJson = serializePchMetadata(EffectiveRes, Act.Deps);
  return 0;
}

} // namespace

/* The recorded events of this thread's live ASTUnit, copied when Keep (0 on success). */
int activeEvents(bool Keep, clang::ASTUnit *&Unit, std::vector<SemaEvent> &Events,
                 char **OutErr) {
  Unit = g_activeUnit;
  if (!Unit) {
    setOutErr(OutErr, "no active ASTUnit on thread");
    return 1;
  }
  std::lock_guard<std::mutex> Lock(g_eventsMutex);
  auto It = g_unitEvents.find(Unit);
  if (It == g_unitEvents.end()) {
    setOutErr(OutErr, "IR recording was not enabled for active ASTUnit");
    return 2;
  }
  if (Keep) {
    Events = It->second;
    return 0;
  }
  Events = std::move(It->second);
  g_unitEvents.erase(It);
  return 0;
}

void onTuCreated(clang::ASTUnit *Unit) { g_activeUnit = Unit; }

void onTuDisposed(clang::ASTUnit *Unit) {
  if (g_activeUnit == Unit)
    g_activeUnit = nullptr;
  if (Unit) {
    std::lock_guard<std::mutex> Lock(g_eventsMutex);
    g_unitEvents.erase(Unit);
  }
}

} // namespace atlas_clang

extern "C" {

uint32_t atlas_clang_abi_version(void) { return ATLAS_CLANG_ABI_VERSION; }

const char *atlas_clang_resource_dir(void) {
  return atlas_clang::cachedResourceDir().c_str();
}

int atlas_clang_set_record_ir(int enable) {
  clang::ASTUnit::setAtlasConsumerHook(&atlas_clang::createRecorderConsumer);
  bool Prev = atlas_clang::g_recordIr.exchange(enable != 0,
                                               std::memory_order_acq_rel);
  return Prev ? 1 : 0;
}

int atlas_clang_emit_active_ir(char **out_json, size_t *out_len,
                               char **out_err) {
  if (out_json)
    *out_json = nullptr;
  if (out_len)
    *out_len = 0;
  if (out_err)
    *out_err = nullptr;

  clang::ASTUnit *Unit = nullptr;
  std::vector<atlas_clang::SemaEvent> Events;
  if (int Rc = atlas_clang::activeEvents(false, Unit, Events, out_err))
    return Rc;

  std::string Json;
  std::string Err;
  if (!atlas_clang::emitUnitIrJson(*Unit, Events, Json, Err)) {
    atlas_clang::setOutErr(out_err, Err.empty() ? "IR emission failed" : Err);
    return 3;
  }
  if (out_json) {
    *out_json = atlas_clang::dupString(Json, out_len);
    if (!*out_json)
      return 4;
  }
  return 0;
}

int atlas_clang_build_pch(int argc, const char *const *argv, const char *cwd,
                          int allow_project, const char *temp_dir,
                          char **out_json, size_t *out_len, char **out_err) {
  if (out_json)
    *out_json = nullptr;
  if (out_len)
    *out_len = 0;
  if (out_err)
    *out_err = nullptr;

  std::string Json;
  std::string Err;
  int Rc = atlas_clang::runBuildPch(argc, argv, cwd, allow_project, temp_dir,
                                    Json, Err);
  if (Rc != 0) {
    atlas_clang::setOutErr(out_err, Err);
    return Rc;
  }
  if (out_json) {
    *out_json = atlas_clang::dupString(Json, out_len);
    if (!*out_json)
      return 5;
  }
  return 0;
}

void atlas_clang_free_string(char *ptr) { std::free(ptr); }

void atlas_clang_set_parse_opts(const AtlasParseOpts *next, AtlasParseOpts *out_prev) {
  bool Prev = clang::ASTUnit::setAtlasSkipFileDecls(next && next->skip_file_decls != 0);
  if (out_prev)
    out_prev->skip_file_decls = Prev ? 1 : 0;
}

int atlas_clang_emit_active_ir_bin(const AtlasIrEmitOpts *opts, AtlasBytesCallback cb,
                                   void *user_data, char **out_err) {
  if (out_err)
    *out_err = nullptr;
  int Engine = opts ? opts->engine : ATLAS_IR_ENGINE_CODEGEN;
  if (Engine != ATLAS_IR_ENGINE_CODEGEN) {
    atlas_clang::setOutErr(out_err, Engine == ATLAS_IR_ENGINE_DIRECT_AST
                                        ? "direct-ast engine not implemented"
                                        : "unknown IR engine");
    return 5;
  }
  clang::ASTUnit *Unit = nullptr;
  std::vector<atlas_clang::SemaEvent> Events;
  bool Keep = opts && opts->keep_events != 0;
  if (int Rc = atlas_clang::activeEvents(Keep, Unit, Events, out_err))
    return Rc;

  std::string Bytes;
  std::string Err;
  if (!atlas_clang::emitUnitIrAir1(*Unit, Events, Bytes, Err)) {
    atlas_clang::setOutErr(out_err, Err.empty() ? "IR emission failed" : Err);
    return 3;
  }
  if (cb(reinterpret_cast<const uint8_t *>(Bytes.data()), Bytes.size(), user_data) != 0) {
    atlas_clang::setOutErr(out_err, "AIR1 callback failed");
    return 4;
  }
  return 0;
}

} // extern "C"
