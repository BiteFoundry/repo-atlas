#include "AtlasExt.h"
#include "AtlasExtInternal.h"
#include "CXCursor.h"
#include "CursorVisitor.h"

#include "clang/AST/ASTContext.h"
#include "clang/AST/Decl.h"
#include "clang/AST/DeclObjC.h"
#include "clang/Basic/SourceManager.h"
#include "clang/Frontend/ASTUnit.h"
#include "clang/Lex/PreprocessingRecord.h"
#include "clang/Lex/Preprocessor.h"
#include "clang/Sema/CodeCompleteConsumer.h"
#include "clang/Serialization/ASTReader.h"
#include "clang/Serialization/ModuleFile.h"
#include "llvm/ADT/DenseMap.h"
#include "llvm/ADT/STLExtras.h"
#include "llvm/ADT/SmallVector.h"
#include "llvm/Support/SaveAndRestore.h"

#include <array>
#include <string>

using namespace clang;

namespace atlas_clang {
namespace {

thread_local AtlasRootFilter g_rootFilter = {nullptr, nullptr, 0};

/* What a location's file is to the filter. A location without a file is never taken for
 * a file outside the repository. */
enum FileState : uint8_t { NoFile = 0, OutsideFile = 1, RepoFile = 2 };

/* Declaration kinds whose cursor is never a namespace, a linkage specification or an
 * unexposed declaration (getCursorKindForDecl), and is placed at Decl::getLocation(). */
bool isClosedKind(Decl::Kind K) {
  static constexpr Decl::Kind Closed[] = {
      Decl::Function,          Decl::Var,
      Decl::Typedef,           Decl::TypeAlias,
      Decl::TypeAliasTemplate, Decl::Record,
      Decl::CXXRecord,         Decl::ClassTemplateSpecialization,
      Decl::Enum,              Decl::ClassTemplatePartialSpecialization,
      Decl::EnumConstant,      Decl::FunctionTemplate,
      Decl::ClassTemplate,     Decl::Using,
      Decl::UsingDirective,    Decl::UsingEnum,
      Decl::NamespaceAlias,    Decl::StaticAssert,
      Decl::Friend,            Decl::Concept,
      Decl::CXXMethod,         Decl::CXXConstructor,
      Decl::CXXDestructor,     Decl::CXXConversion,
      Decl::Field,             Decl::ParmVar,
      Decl::AccessSpec,        Decl::Import,
  };
  static constexpr auto Table = [] {
    std::array<bool, Decl::lastDecl + 1> IsClosed{};
    for (Decl::Kind C : Closed)
      IsClosed[C] = true;
    return IsClosed;
  }();
  return Table[K];
}

class RootVisit {
  cxcursor::CursorVisitor &Visitor;
  CXTranslationUnit TU;
  ASTUnit &Unit;
  SourceManager &SM;
  AtlasRootFilter Filter;
  llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl;
  llvm::DenseMap<FileID, uint8_t> Files;
  SourceLocation::UIntTy LastBegin = 0;
  SourceLocation::UIntTy LastEnd = 0;
  uint8_t LastState = NoFile;
  bool LastSystem = false;
  bool Aborted = false;

public:
  RootVisit(cxcursor::CursorVisitor &Visitor, CXTranslationUnit TU, ASTUnit &Unit,
            const AtlasRootFilter &Filter,
            llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl)
      : Visitor(Visitor), TU(TU), Unit(Unit), SM(Unit.getSourceManager()),
        Filter(Filter), HandleDecl(HandleDecl) {}

  void rememberFile(FileID FID, uint8_t State) {
    bool Invalid = false;
    const SrcMgr::SLocEntry &Entry = SM.getSLocEntry(FID, &Invalid);
    if (Invalid || !Entry.isFile() || Entry.getFile().hasLineDirectives())
      return;
    SourceLocation::UIntTy Begin = SM.getLocForStartOfFile(FID).getRawEncoding();
    LastBegin = Begin;
    LastEnd = Begin + SM.getFileIDSize(FID);
    LastState = State;
    LastSystem = SrcMgr::isSystem(Entry.getFile().getFileCharacteristic());
  }

  /* The file of Loc's expansion location, as clang_getExpansionLocation finds it. */
  uint8_t fileState(SourceLocation Loc) {
    if (Loc.isInvalid())
      return NoFile;
    if (Loc.isFileID()) {
      SourceLocation::UIntTy Off = Loc.getRawEncoding();
      if (Off >= LastBegin && Off < LastEnd)
        return LastState;
    }
    FileID FID = SM.getFileID(SM.getExpansionLoc(Loc));
    auto Known = Files.find(FID);
    uint8_t State = Known != Files.end() ? Known->second : classify(FID);
    if (Aborted)
      return NoFile;
    if (Known == Files.end())
      Files[FID] = State;
    rememberFile(FID, State);
    return State;
  }

  uint8_t classify(FileID FID) {
    bool Invalid = false;
    const SrcMgr::SLocEntry &Entry = SM.getSLocEntry(FID, &Invalid);
    if (Invalid || !Entry.isFile())
      return NoFile;
    OptionalFileEntryRef File = SM.getFileEntryRefForID(FID);
    if (!File)
      return NoFile;
    std::string Name(File->getName());
    int Answer = Filter.classify(Name.c_str(), Filter.user_data);
    if (Answer < 0) {
      Aborted = true;
      return NoFile;
    }
    return Answer > 0 ? RepoFile : OutsideFile;
  }

  /* 1: in a system header that is a file outside the repository, 0: not, <0: stop. */
  int outsideSystem(SourceLocation Loc) {
    if (Loc.isInvalid())
      return 0;
    if (Loc.isFileID()) {
      SourceLocation::UIntTy Off = Loc.getRawEncoding();
      if (Off >= LastBegin && Off < LastEnd)
        return LastSystem && LastState == OutsideFile;
    }
    if (!SM.isInSystemHeader(Loc))
      return 0;
    uint8_t State = fileState(Loc);
    if (Aborted)
      return -1;
    return State == OutsideFile;
  }

  /* A value ends the declarations: true stops the whole visit. */
  std::optional<bool> visitDecl(const Decl *D) {
    CXCursorKind K = getCursorKindForDecl(D);
    bool Open = K == CXCursor_Namespace || K == CXCursor_LinkageSpec ||
                K == CXCursor_UnexposedDecl || isa<ObjCMethodDecl>(D);
    if (!Open) {
      int Skip = outsideSystem(D->getLocation());
      if (Skip < 0)
        return true;
      if (Skip > 0)
        return std::nullopt;
    }
    return HandleDecl(D);
  }

  bool visitTopLevelDecls() {
    for (auto I = Unit.top_level_begin(), E = Unit.top_level_end(); I != E; ++I)
      if (std::optional<bool> V = visitDecl(*I))
        return *V;
    return false;
  }

  /* DeclContext::decls() of the translation unit in the same order, but a PCH's
   * declarations are read one at a time and the closed ones in outside system headers
   * are not read at all. */
  bool visitDecls() {
    if (!Unit.isMainFileAST() && Unit.getOnlyLocalDecls())
      return visitTopLevelDecls();
    TranslationUnitDecl *TUDecl = Unit.getASTContext().getTranslationUnitDecl();
    bool Lazy = TUDecl->hasExternalLexicalStorage() && Unit.getASTReader();
    auto Listed = Lazy || !TUDecl->hasExternalLexicalStorage()
                      ? TUDecl->noload_decls()
                      : TUDecl->decls();
    /* taken first: a callback may make the context load the PCH's declarations */
    SmallVector<Decl *, 256> Local(Listed.begin(), Listed.end());
    std::optional<bool> Ended;
    auto OnDecl = [&](Decl *D) {
      if (D->getLexicalDeclContext() == TUDecl)
        Ended = visitDecl(D);
      return Ended.has_value();
    };
    if (Lazy)
      Unit.visitAtlasExternalTULexicalDecls(
          isClosedKind, [this](SourceLocation Loc) { return outsideSystem(Loc); },
          OnDecl);
    if (Aborted)
      return true;
    for (auto I = Local.begin(), E = Local.end(); I != E && !Ended; ++I)
      OnDecl(*I);
    return Ended.value_or(false);
  }

  bool visitEntity(PreprocessedEntity *PPE) {
    if (!PPE)
      return false;
    if (auto *ME = dyn_cast<MacroExpansion>(PPE)) {
      uint8_t State = fileState(ME->getSourceRange().getBegin());
      if (Aborted)
        return true;
      return State == RepoFile &&
             Visitor.Visit(cxcursor::MakeMacroExpansionCursor(ME, TU));
    }
    if (auto *ID = dyn_cast<InclusionDirective>(PPE))
      return Visitor.Visit(cxcursor::MakeInclusionDirectiveCursor(ID, TU));
    return false;
  }

  /* One PCH's entities: the place of each is in the offset table, so those that begin in
   * an outside system header are passed over before the record is read. */
  bool visitModuleEntities(ASTReader &Reader, serialization::ModuleFile &M,
                           PreprocessingRecord &PPRec) {
    for (unsigned I = 0; I != M.NumPreprocessedEntities; ++I) {
      int Skip = outsideSystem(
          Reader.ReadSourceLocation(M, M.PreprocessedEntityOffsets[I].getBegin()));
      if (Skip < 0)
        return true;
      if (Skip > 0)
        continue;
      for (PreprocessedEntity *PPE :
           PPRec.getIteratorsForLoadedRange(M.BasePreprocessedEntityID + I, 1))
        if (visitEntity(PPE))
          return true;
    }
    return false;
  }

  bool visitLoadedEntities(PreprocessingRecord &PPRec) {
    if (Filter.loaded_pp_mode == ATLAS_LOADED_PP_SKIP_ALL)
      return false;
    IntrusiveRefCntPtr<ASTReader> Reader = Unit.getASTReader();
    if (Filter.loaded_pp_mode != ATLAS_LOADED_PP_SKIP_SYSTEM || !Reader) {
      for (auto I = PPRec.begin(), E = PPRec.local_begin(); I != E; ++I)
        if (visitEntity(*I))
          return true;
      return false;
    }
    SmallVector<serialization::ModuleFile *, 4> Modules;
    for (serialization::ModuleFile &M : Reader->getModuleManager())
      if (M.NumPreprocessedEntities > 0 && M.PreprocessedEntityOffsets)
        Modules.push_back(&M);
    llvm::sort(Modules, [](const auto *A, const auto *B) {
      return A->BasePreprocessedEntityID < B->BasePreprocessedEntityID;
    });
    for (serialization::ModuleFile *M : Modules)
      if (visitModuleEntities(*Reader, *M, PPRec))
        return true;
    return false;
  }

  bool visitPreprocessor() {
    PreprocessingRecord *PPRec = Unit.getPreprocessor().getPreprocessingRecord();
    if (!PPRec)
      return false;
    bool OnlyLocal = !Unit.isMainFileAST() && Unit.getOnlyLocalDecls();
    if (!OnlyLocal && visitLoadedEntities(*PPRec))
      return true;
    for (auto I = PPRec->local_begin(), E = PPRec->local_end(); I != E; ++I)
      if (visitEntity(*I))
        return true;
    return false;
  }
};

} // namespace

bool hasRootFilter() { return g_rootFilter.classify != nullptr; }

bool visitFilteredTranslationUnit(
    cxcursor::CursorVisitor &Visitor, CXTranslationUnitImpl *TU, ASTUnit &Unit,
    bool PreprocessorLast,
    llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl) {
  /* no filter while the callbacks run: a visit they start is libclang's own */
  llvm::SaveAndRestore<AtlasRootFilter> Cleared(g_rootFilter,
                                                AtlasRootFilter{nullptr, nullptr, 0});
  RootVisit Visit(Visitor, TU, Unit, Cleared.get(), HandleDecl);
  if (PreprocessorLast)
    return Visit.visitDecls() || Visit.visitPreprocessor();
  return Visit.visitPreprocessor() || Visit.visitDecls();
}

} // namespace atlas_clang

extern "C" {

void atlas_clang_set_root_filter(const AtlasRootFilter *next, AtlasRootFilter *out_prev) {
  if (out_prev)
    *out_prev = atlas_clang::g_rootFilter;
  if (next && next->classify)
    atlas_clang::g_rootFilter = *next;
  else
    atlas_clang::g_rootFilter = AtlasRootFilter{nullptr, nullptr, 0};
}

} // extern "C"
