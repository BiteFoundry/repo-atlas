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
#include "clang/Serialization/ASTRecordReader.h"
#include "clang/Serialization/ModuleFile.h"
#include "llvm/ADT/BitVector.h"
#include "llvm/ADT/DenseMap.h"
#include "llvm/ADT/DenseSet.h"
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
enum FileState : uint8_t {
  NoFile = 0,
  OutsideFile = 1,
  RepoFile = 2,
  SkipPchFile = 3,
  Unclassified = 4, /* remembered outside system headers, never asked about */
};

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
      Decl::UnresolvedUsingValue, Decl::UnresolvedUsingTypename,
      Decl::TemplateTypeParm,  Decl::NonTypeTemplateParm,
      Decl::TemplateTemplateParm, Decl::ObjCTypeParam,
      Decl::ObjCProtocol,      Decl::ObjCInterface,
      Decl::ObjCCategory,      Decl::ObjCCategoryImpl,
      Decl::ObjCImplementation, Decl::ObjCIvar,
      Decl::ObjCProperty,      Decl::ObjCPropertyImpl,
  };
  static constexpr auto Table = [] {
    std::array<bool, Decl::lastDecl + 1> IsClosed{};
    for (Decl::Kind C : Closed)
      IsClosed[C] = true;
    return IsClosed;
  }();
  return Table[K];
}

/* The ID of a FileID: >= 0 for a local SLocEntry, -2 - index for a loaded one. */
int slocID(FileID FID) { return static_cast<int>(FID.getHashValue()); }

/* The code of the record at Bit, read through a saved cursor without the record itself. */
unsigned peekRecordCode(llvm::BitstreamCursor &Cursor, uint64_t Bit, unsigned Flags) {
  SavedStreamPosition Saved(Cursor);
  if (llvm::Error Err = Cursor.JumpToBit(Bit)) {
    llvm::consumeError(std::move(Err));
    return ~0u;
  }
  llvm::Expected<llvm::BitstreamEntry> Entry = Cursor.advance(Flags);
  if (!Entry) {
    llvm::consumeError(Entry.takeError());
    return ~0u;
  }
  if (Entry->Kind != llvm::BitstreamEntry::Record)
    return ~0u;
  llvm::Expected<unsigned> Code = Cursor.skipRecord(Entry->ID);
  if (!Code) {
    llvm::consumeError(Code.takeError());
    return ~0u;
  }
  return *Code;
}

/* A filter and what it has learned about one ASTUnit: the state of each file, the pinned
 * namespaces and the files a repository file is included from. */
struct FilterState {
  AtlasDeclFilter Filter = {};
  ASTUnit *Unit = nullptr;
  llvm::DenseMap<int, uint8_t> Files;
  SourceLocation::UIntTy LastBegin = 0;
  SourceLocation::UIntTy LastEnd = 0;
  uint8_t LastState = NoFile;
  bool LastSystem = false;
  bool Aborted = false;
  bool PinsReady = false;
  llvm::DenseSet<const Decl *> Pinned;
  llvm::DenseSet<GlobalDeclID> PinnedIDs;
  bool AncestorsReady = false;
  llvm::BitVector LocalAncestors;
  llvm::BitVector LoadedAncestors;

  void start(ASTUnit &U) {
    AtlasDeclFilter Kept = Filter;
    *this = FilterState();
    Filter = Kept;
    Unit = &U;
  }

  bool has(uint32_t Flag) const { return (Filter.flags & Flag) != 0; }
  SourceManager &sm() const { return Unit->getSourceManager(); }

  bool inLast(SourceLocation Loc) const {
    SourceLocation::UIntTy Off = Loc.getRawEncoding();
    return Loc.isFileID() && Off >= LastBegin && Off < LastEnd;
  }

  void rememberFile(FileID FID, uint8_t State) {
    bool Invalid = false;
    const SrcMgr::SLocEntry &Entry = sm().getSLocEntry(FID, &Invalid);
    if (Invalid || !Entry.isFile() || Entry.getFile().hasLineDirectives())
      return;
    SourceLocation::UIntTy Begin = sm().getLocForStartOfFile(FID).getRawEncoding();
    LastBegin = Begin;
    LastEnd = Begin + sm().getFileIDSize(FID);
    LastState = State;
    LastSystem = SrcMgr::isSystem(Entry.getFile().getFileCharacteristic());
  }

  uint8_t classify(const SrcMgr::SLocEntry &Entry) {
    if (!Entry.isFile())
      return NoFile;
    OptionalFileEntryRef File = Entry.getFile().getContentCache().OrigEntry;
    if (!File)
      return NoFile;
    std::string Name(File->getName());
    int Answer = Filter.classify(Name.c_str(), Filter.user_data);
    if (Answer < 0) {
      Aborted = true;
      return NoFile;
    }
    /* without ATLAS_DF_SKIP_PCH_FILES a SkipPchFile is a repository file like any other */
    if (Answer == 2 && has(ATLAS_DF_SKIP_PCH_FILES))
      return SkipPchFile;
    return Answer > 0 ? RepoFile : OutsideFile;
  }

  /* The state of the file with this ID, asked about once. */
  uint8_t stateOf(int ID, const SrcMgr::SLocEntry &Entry) {
    auto Known = Files.find(ID);
    if (Known != Files.end())
      return Known->second;
    uint8_t State = classify(Entry);
    if (!Aborted)
      Files[ID] = State;
    return State;
  }

  /* The file of Loc's expansion location, as clang_getExpansionLocation finds it. */
  uint8_t fileState(SourceLocation Loc) {
    if (Loc.isInvalid())
      return NoFile;
    if (inLast(Loc) && LastState != Unclassified)
      return LastState;
    FileID FID = sm().getFileID(sm().getExpansionLoc(Loc));
    bool Invalid = false;
    const SrcMgr::SLocEntry &Entry = sm().getSLocEntry(FID, &Invalid);
    if (Invalid)
      return NoFile;
    uint8_t State = stateOf(slocID(FID), Entry);
    if (Aborted)
      return NoFile;
    rememberFile(FID, State);
    return State;
  }

  /* 1: in a system header that is a file outside the repository, 0: not, <0: stop. */
  int outsideSystem(SourceLocation Loc) {
    if (Loc.isInvalid())
      return 0;
    if (inLast(Loc))
      return LastSystem && LastState == OutsideFile;
    if (!sm().isInSystemHeader(Loc)) {
      rememberFile(sm().getFileID(sm().getExpansionLoc(Loc)), Unclassified);
      return 0;
    }
    uint8_t State = fileState(Loc);
    if (Aborted)
      return -1;
    return State == OutsideFile;
  }

  /* Each redeclaration of the pinned top-level namespaces and what it is written in. The
   * lookups can read the PCH's declarations, so they come before any snapshot. */
  void computePins() {
    if (PinsReady)
      return;
    PinsReady = true;
    ASTContext &Ctx = Unit->getASTContext();
    TranslationUnitDecl *TUDecl = Ctx.getTranslationUnitDecl();
    for (size_t I = 0; I != Filter.pinned_namespace_count; ++I)
      for (NamedDecl *ND : TUDecl->lookup(&Ctx.Idents.get(Filter.pinned_namespaces[I])))
        if (auto *NS = dyn_cast<NamespaceDecl>(ND))
          for (NamespaceDecl *R : NS->getCanonicalDecl()->redecls())
            pin(R);
  }

  void pin(Decl *D) {
    for (; D && !isa<TranslationUnitDecl>(D); D = cast<Decl>(D->getLexicalDeclContext())) {
      Pinned.insert(D);
      if (D->isFromASTFile())
        PinnedIDs.insert(D->getGlobalID());
    }
  }

  /* In a pinned namespace, declarations are visited as libclang visits them. */
  bool insidePinned(DeclContext *DC) {
    computePins();
    for (DeclContext *P = DC; !P->isTranslationUnit(); P = P->getLexicalParent())
      if (Pinned.contains(cast<Decl>(P)))
        return true;
    return false;
  }

  /* Sets the ancestor bit of ID; false when it was set already. */
  bool setAncestor(int ID) {
    llvm::BitVector &Bits = ID >= 0 ? LocalAncestors : LoadedAncestors;
    unsigned I = ID >= 0 ? ID : -ID - 2;
    if (I >= Bits.size() || Bits.test(I))
      return false;
    Bits.set(I);
    return true;
  }

  bool isAncestor(int ID) const {
    const llvm::BitVector &Bits = ID >= 0 ? LocalAncestors : LoadedAncestors;
    unsigned I = ID >= 0 ? ID : -ID - 2;
    return I < Bits.size() && Bits.test(I);
  }

  /* Sets the ancestor bit of each file a repository file is included from. */
  void markIncluders(int ID, const SrcMgr::SLocEntry &Entry) {
    if (!Entry.isFile())
      return;
    uint8_t State = stateOf(ID, Entry);
    if (State != RepoFile && State != SkipPchFile)
      return;
    for (SourceLocation Inc = Entry.getFile().getIncludeLoc(); Inc.isValid();) {
      FileID Parent = sm().getFileID(sm().getExpansionLoc(Inc));
      if (!setAncestor(slocID(Parent)))
        return;
      bool Invalid = false;
      const SrcMgr::SLocEntry &P = sm().getSLocEntry(Parent, &Invalid);
      if (Invalid || !P.isFile())
        return;
      Inc = P.getFile().getIncludeLoc();
    }
  }

  /* A loaded entry is read only when the code of its record says it is a file. */
  void markLoadedIncluders(serialization::ModuleFile &M) {
    for (unsigned J = 0; J != M.LocalNumSLocEntries && !Aborted; ++J) {
      uint64_t Bit = M.SLocEntryOffsetsBase + M.SLocEntryOffsets[J];
      if (peekRecordCode(M.SLocEntryCursor, Bit, 0) != serialization::SM_SLOC_FILE_ENTRY)
        continue;
      int ID = M.SLocEntryBaseID + static_cast<int>(J);
      bool Invalid = false;
      const SrcMgr::SLocEntry &Entry =
          sm().getLoadedSLocEntry(static_cast<unsigned>(-ID - 2), &Invalid);
      if (!Invalid)
        markIncluders(ID, Entry);
    }
  }

  void computeAncestors() {
    if (AncestorsReady)
      return;
    AncestorsReady = true;
    SourceManager &SM = sm();
    LocalAncestors.resize(SM.local_sloc_entry_size());
    LoadedAncestors.resize(SM.loaded_sloc_entry_size());
    for (unsigned I = 1, N = SM.local_sloc_entry_size(); I < N && !Aborted; ++I)
      markIncluders(static_cast<int>(I), SM.getLocalSLocEntry(I));
    if (IntrusiveRefCntPtr<ASTReader> Reader = Unit->getASTReader())
      for (serialization::ModuleFile &M : Reader->getModuleManager())
        markLoadedIncluders(M);
  }

  /* A file a repository file is included from, or one whose #line directives can place
   * what it holds anywhere. */
  bool preserved(SourceLocation Loc) {
    FileID FID = sm().getFileID(sm().getExpansionLoc(Loc));
    bool Invalid = false;
    const SrcMgr::SLocEntry &Entry = sm().getSLocEntry(FID, &Invalid);
    if (Invalid || !Entry.isFile() || Entry.getFile().hasLineDirectives())
      return true;
    computeAncestors();
    return isAncestor(slocID(FID));
  }

  /* Under ATLAS_DF_SKIP_PCH_FILES, a declaration read from a PCH at Loc: 1 left out,
   * 0 kept, <0 stop. An open one stays in a file a repository file is included from. */
  int skipPch(SourceLocation Loc, bool Open) {
    uint8_t State = fileState(Loc);
    if (Aborted)
      return -1;
    if (State != SkipPchFile)
      return 0;
    bool Keep = Open && preserved(Loc);
    return Aborted ? -1 : !Keep;
  }

  /* A declaration at the top of the translation unit: 1 left out, 0 kept, <0 stop. */
  int skipAtRoot(SourceLocation Loc, bool Open, bool Loaded, bool Namespace) {
    if (!Open)
      if (int Skip = outsideSystem(Loc))
        return Skip;
    if (Loaded && has(ATLAS_DF_SKIP_PCH_FILES))
      if (int Skip = skipPch(Loc, Open))
        return Skip;
    if (!Namespace || !has(ATLAS_DF_SKIP_NON_ANCESTOR_SYS_NS))
      return 0;
    int Skip = outsideSystem(Loc);
    if (Skip <= 0)
      return Skip;
    bool Keep = preserved(Loc);
    return Aborted ? -1 : !Keep;
  }
};

thread_local FilterState g_declState;

class RootVisit {
  cxcursor::CursorVisitor &Visitor;
  CXTranslationUnit TU;
  ASTUnit &Unit;
  FilterState &S;
  llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl;

public:
  RootVisit(cxcursor::CursorVisitor &Visitor, CXTranslationUnit TU, ASTUnit &Unit,
            FilterState &S,
            llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl)
      : Visitor(Visitor), TU(TU), Unit(Unit), S(S), HandleDecl(HandleDecl) {}

  /* A value ends the declarations: true stops the whole visit. */
  std::optional<bool> visitDecl(const Decl *D) {
    if (!S.Pinned.contains(D)) {
      CXCursorKind K = getCursorKindForDecl(D);
      bool Open = K == CXCursor_Namespace || K == CXCursor_LinkageSpec ||
                  K == CXCursor_UnexposedDecl || isa<ObjCMethodDecl>(D);
      int Skip = S.skipAtRoot(D->getLocation(), Open, D->isFromASTFile(),
                              isa<NamespaceDecl, LinkageSpecDecl>(D));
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
   * declarations are read one at a time and those left out are not read at all. */
  bool visitDecls() {
    S.computePins();
    if (!Unit.isMainFileAST() && Unit.getOnlyLocalDecls())
      return visitTopLevelDecls();
    TranslationUnitDecl *TUDecl = Unit.getASTContext().getTranslationUnitDecl();
    IntrusiveRefCntPtr<ASTReader> Reader = Unit.getASTReader();
    bool Lazy = TUDecl->hasExternalLexicalStorage() && Reader;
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
    /* the location is in the declaration offset table: nothing is deserialized */
    auto Skip = [&](Decl::Kind K, GlobalDeclID ID) {
      if (S.PinnedIDs.contains(ID))
        return 0;
      return S.skipAtRoot(Reader->getSourceLocationForDeclID(ID), !isClosedKind(K), true,
                          K == Decl::Namespace || K == Decl::LinkageSpec);
    };
    if (Lazy)
      Unit.visitAtlasExternalLexicalDecls(TUDecl, Skip, OnDecl);
    if (S.Aborted)
      return true;
    for (auto I = Local.begin(), E = Local.end(); I != E && !Ended; ++I)
      OnDecl(*I);
    return Ended.value_or(false);
  }

  bool visitEntity(PreprocessedEntity *PPE) {
    if (!PPE)
      return false;
    if (auto *ME = dyn_cast<MacroExpansion>(PPE)) {
      uint8_t State = S.fileState(ME->getSourceRange().getBegin());
      if (S.Aborted)
        return true;
      return State == RepoFile &&
             Visitor.Visit(cxcursor::MakeMacroExpansionCursor(ME, TU));
    }
    if (auto *ID = dyn_cast<InclusionDirective>(PPE))
      return Visitor.Visit(cxcursor::MakeInclusionDirectiveCursor(ID, TU));
    return false;
  }

  /* What visitEntity drops anyway, macro definitions and expansions outside the
   * repository, is passed over by the record's code: 1 pass over, 0 read, <0 stop. */
  int skipUnread(serialization::ModuleFile &M, const serialization::PPEntityOffset &Offs,
                 SourceLocation Begin) {
    unsigned Code = peekRecordCode(M.PreprocessorDetailCursor,
                                   M.MacroOffsetsBase + Offs.getOffset(),
                                   llvm::BitstreamCursor::AF_DontPopBlockAtEnd);
    if (Code == serialization::PPD_MACRO_DEFINITION)
      return 1;
    if (Code != serialization::PPD_MACRO_EXPANSION)
      return 0;
    uint8_t State = S.fileState(Begin);
    return S.Aborted ? -1 : State != RepoFile;
  }

  /* One PCH's entities: the place of each is in the offset table, so those that begin in
   * an outside system header are passed over before the record is read. */
  bool visitModuleEntities(ASTReader &Reader, serialization::ModuleFile &M,
                           PreprocessingRecord &PPRec) {
    bool SkipSystem = S.Filter.loaded_pp_mode == ATLAS_LOADED_PP_SKIP_SYSTEM;
    bool Peek = S.has(ATLAS_DF_PEEK_PP_DETAIL);
    for (unsigned I = 0; I != M.NumPreprocessedEntities; ++I) {
      const serialization::PPEntityOffset &Offs = M.PreprocessedEntityOffsets[I];
      SourceLocation Begin = Reader.ReadSourceLocation(M, Offs.getBegin());
      int Skip = SkipSystem ? S.outsideSystem(Begin) : 0;
      if (Skip == 0 && Peek)
        Skip = skipUnread(M, Offs, Begin);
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
    int Mode = S.Filter.loaded_pp_mode;
    if (Mode == ATLAS_LOADED_PP_SKIP_ALL)
      return false;
    IntrusiveRefCntPtr<ASTReader> Reader = Unit.getASTReader();
    bool ByModule = Mode == ATLAS_LOADED_PP_SKIP_SYSTEM || S.has(ATLAS_DF_PEEK_PP_DETAIL);
    if (!ByModule || !Reader) {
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

/* DeclContext::decls() of DC in the same order, the PCH's declarations of SkipPchFile
 * files left out before they are read. */
bool visitContextDecls(FilterState &S, ASTUnit &Unit, ASTReader &Reader, DeclContext *DC,
                       llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl) {
  /* taken first: a callback may make the context load the PCH's declarations */
  SmallVector<Decl *, 64> Local(DC->noload_decls().begin(), DC->noload_decls().end());
  std::optional<bool> Ended;
  auto OnDecl = [&](Decl *D) {
    if (D->getLexicalDeclContext() != DC)
      return false;
    int Skip = D->isFromASTFile()
                   ? S.skipPch(D->getLocation(), !isClosedKind(D->getKind()))
                   : 0;
    if (Skip < 0)
      Ended = true;
    else if (Skip == 0)
      Ended = HandleDecl(D);
    return Ended.has_value();
  };
  auto Skip = [&](Decl::Kind K, GlobalDeclID ID) {
    return S.skipPch(Reader.getSourceLocationForDeclID(ID), !isClosedKind(K));
  };
  if (DC->hasExternalLexicalStorage())
    Unit.visitAtlasExternalLexicalDecls(DC, Skip, OnDecl);
  if (S.Aborted)
    return true;
  for (auto I = Local.begin(), E = Local.end(); I != E && !Ended; ++I)
    OnDecl(*I);
  return Ended.value_or(false);
}

} // namespace

bool hasRootFilter() {
  return g_rootFilter.classify != nullptr || g_declState.Filter.classify != nullptr;
}

bool visitFilteredTranslationUnit(
    cxcursor::CursorVisitor &Visitor, CXTranslationUnitImpl *TU, ASTUnit &Unit,
    bool PreprocessorLast,
    llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl) {
  /* no root filter while the callbacks run: a visit they start is libclang's own */
  llvm::SaveAndRestore<AtlasRootFilter> Cleared(g_rootFilter,
                                                AtlasRootFilter{nullptr, nullptr, 0});
  FilterState Own;
  FilterState *S = &g_declState;
  if (S->Filter.classify) {
    S->start(Unit); /* cleared on re-walk */
  } else {
    const AtlasRootFilter &Root = Cleared.get();
    Own.Filter = AtlasDeclFilter{Root.classify, Root.user_data, Root.loaded_pp_mode, 0,
                                 nullptr, 0};
    Own.Unit = &Unit;
    S = &Own;
  }
  RootVisit Visit(Visitor, TU, Unit, *S, HandleDecl);
  if (PreprocessorLast)
    return Visit.visitDecls() || Visit.visitPreprocessor();
  return Visit.visitPreprocessor() || Visit.visitDecls();
}

std::optional<bool> visitFilteredDeclContext(
    ASTUnit &Unit, DeclContext *DC,
    llvm::function_ref<std::optional<bool>(const Decl *)> HandleDecl) {
  FilterState &S = g_declState;
  if (!S.Filter.classify || !S.has(ATLAS_DF_SKIP_PCH_FILES) ||
      isa<TranslationUnitDecl, ObjCContainerDecl>(DC))
    return std::nullopt;
  IntrusiveRefCntPtr<ASTReader> Reader = Unit.getASTReader();
  if (!Reader)
    return std::nullopt;
  if (S.Unit != &Unit)
    S.start(Unit);
  if (S.insidePinned(DC))
    return std::nullopt;
  return visitContextDecls(S, Unit, *Reader, DC, HandleDecl);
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

void atlas_clang_set_decl_filter(const AtlasDeclFilter *next, AtlasDeclFilter *out_prev) {
  atlas_clang::FilterState &S = atlas_clang::g_declState;
  if (out_prev)
    *out_prev = S.Filter;
  AtlasDeclFilter Next = next && next->classify ? *next : AtlasDeclFilter{};
  S = atlas_clang::FilterState();
  S.Filter = Next;
}

} // extern "C"
