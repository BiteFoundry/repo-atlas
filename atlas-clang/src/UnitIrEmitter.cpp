#include "AtlasExtInternal.h"

#include "clang/AST/ASTContext.h"
#include "clang/AST/Decl.h"
#include "clang/AST/DeclCXX.h"
#include "clang/Basic/CodeGenOptions.h"
#include "clang/Basic/FileManager.h"
#include "clang/Basic/TargetInfo.h"
#include "clang/CodeGen/ModuleBuilder.h"
#include "clang/Frontend/ASTUnit.h"
#include "clang/Frontend/CompilerInvocation.h"
#include "clang/Sema/Sema.h"
#include "clang/Serialization/ASTReader.h"
#include "llvm/ADT/DenseMap.h"
#include "llvm/ADT/STLExtras.h"
#include "llvm/ADT/StringMap.h"
#include "llvm/ADT/StringRef.h"
#include "llvm/IR/Constants.h"
#include "llvm/IR/DebugInfoMetadata.h"
#include "llvm/IR/Function.h"
#include "llvm/IR/GlobalAlias.h"
#include "llvm/IR/GlobalVariable.h"
#include "llvm/IR/Instructions.h"
#include "llvm/IR/LLVMContext.h"
#include "llvm/IR/Module.h"
#include "llvm/Support/JSON.h"
#include "llvm/Support/raw_ostream.h"

#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace atlas_clang {
namespace {

bool isCppVtableMethod(llvm::StringRef Sym) {
  if (Sym.starts_with("_ZTI") || Sym.starts_with("_ZTS") ||
      Sym.starts_with("??_R") || Sym.starts_with("alloc_"))
    return false;
  return Sym != "__cxa_pure_virtual" && Sym != "_purecall";
}

void collectConstantFunctions(const llvm::Constant *C,
                              std::vector<llvm::StringRef> &Slots) {
  if (!C)
    return;
  if (const auto *F = llvm::dyn_cast<llvm::Function>(C)) {
    llvm::StringRef Name = F->getName();
    if (isCppVtableMethod(Name))
      Slots.push_back(Name);
    return;
  }
  if (const auto *GA = llvm::dyn_cast<llvm::GlobalAlias>(C)) {
    llvm::StringRef Name = GA->getName();
    if (isCppVtableMethod(Name))
      Slots.push_back(Name);
    return;
  }
  if (const auto *CE = llvm::dyn_cast<llvm::ConstantExpr>(C)) {
    if (CE->getNumOperands() > 0)
      collectConstantFunctions(CE->getOperand(0), Slots);
    return;
  }
  if (const auto *CA = llvm::dyn_cast<llvm::ConstantAggregate>(C)) {
    for (unsigned I = 0, N = CA->getNumOperands(); I < N; ++I)
      collectConstantFunctions(CA->getOperand(I), Slots);
  }
}

bool containsMsvcRttiLocator(const llvm::Constant *C) {
  if (!C)
    return false;
  if (const auto *GV = llvm::dyn_cast<llvm::GlobalValue>(C))
    return GV->getName().starts_with("??_R4");
  if (const auto *CE = llvm::dyn_cast<llvm::ConstantExpr>(C)) {
    for (unsigned I = 0, N = CE->getNumOperands(); I < N; ++I)
      if (containsMsvcRttiLocator(CE->getOperand(I)))
        return true;
    return false;
  }
  if (const auto *CA = llvm::dyn_cast<llvm::ConstantAggregate>(C)) {
    for (unsigned I = 0, N = CA->getNumOperands(); I < N; ++I)
      if (containsMsvcRttiLocator(CA->getOperand(I)))
        return true;
  }
  return false;
}

bool isDestructorSymbol(llvm::StringRef Sym) {
  return Sym.starts_with("??1") ||
         (Sym.starts_with("_Z") &&
          (Sym.contains("D1E") || Sym.contains("D2E")));
}

const llvm::Value *findReturnAllocaSlot(const llvm::Function &F,
                                        const llvm::AllocaInst *RetAlloca) {
  const llvm::BasicBlock &LastBB = F.back();
  const auto *RI = llvm::dyn_cast_or_null<llvm::ReturnInst>(LastBB.getTerminator());
  if (!RI || !RI->getReturnValue())
    return nullptr;
  const auto *LI = llvm::dyn_cast<llvm::LoadInst>(RI->getReturnValue());
  if (!LI || LI->getParent() != &LastBB)
    return nullptr;
  const llvm::Value *Ptr = LI->getPointerOperand();
  if (Ptr == RetAlloca)
    return RetAlloca;
  const auto *GEP = llvm::dyn_cast<llvm::GetElementPtrInst>(Ptr);
  if (GEP && GEP->getParent() == &LastBB && GEP->getPointerOperand() == RetAlloca)
    return RetAlloca;
  return nullptr;
}

const llvm::Value *findReturnSlot(const llvm::Function &F) {
  for (const llvm::Argument &Arg : F.args()) {
    if (Arg.hasStructRetAttr())
      return &Arg;
  }
  if (F.empty() || F.getEntryBlock().empty())
    return nullptr;
  const auto *RetAlloca = llvm::dyn_cast<llvm::AllocaInst>(&F.getEntryBlock().front());
  if (!RetAlloca || RetAlloca->getName() != "retval")
    return nullptr;
  return findReturnAllocaSlot(F, RetAlloca);
}

bool hasUniqueNrvoFlag(const llvm::AllocaInst *Flag) {
  if (!Flag || !Flag->getAllocatedType()->isIntegerTy(1))
    return false;
  // Exactly three IR uses: store false, store true, load (4 text tokens with alloca).
  if (Flag->getNumUses() != 3)
    return false;
  bool HasInitFalse = false;
  for (const llvm::User *U : Flag->users()) {
    if (const auto *SI = llvm::dyn_cast<llvm::StoreInst>(U)) {
      if (SI->getPointerOperand() == Flag) {
        if (const auto *CI = llvm::dyn_cast<llvm::ConstantInt>(SI->getValueOperand())) {
          if (CI->isZero())
            HasInitFalse = true;
        }
      }
    }
  }
  return HasInitFalse;
}

const llvm::AllocaInst *matchNrvoFlagStore(const llvm::Instruction &Inst) {
  const auto *SI = llvm::dyn_cast<llvm::StoreInst>(&Inst);
  if (!SI)
    return nullptr;
  const auto *CI = llvm::dyn_cast<llvm::ConstantInt>(SI->getValueOperand());
  if (!CI || !CI->getType()->isIntegerTy(1) || !CI->isOne())
    return nullptr;
  const auto *Flag = llvm::dyn_cast<llvm::AllocaInst>(SI->getPointerOperand());
  return hasUniqueNrvoFlag(Flag) ? Flag : nullptr;
}

const llvm::CallBase *matchCleanupInFalseSucc(const llvm::BasicBlock &BB,
                                              const llvm::BranchInst &BI,
                                              const llvm::Value *Slot) {
  const llvm::BasicBlock *TrueBB = BI.getSuccessor(0);
  const llvm::BasicBlock *FalseBB = BI.getSuccessor(1);
  if (TrueBB == FalseBB || FalseBB->getUniquePredecessor() != &BB || FalseBB->empty())
    return nullptr;
  const auto *CB = llvm::dyn_cast<llvm::CallBase>(&FalseBB->front());
  if (!CB || CB->arg_size() < 1 || CB->getArgOperand(0) != Slot)
    return nullptr;
  const llvm::Function *Callee = CB->getCalledFunction();
  return (Callee && isDestructorSymbol(Callee->getName())) ? CB : nullptr;
}

// The flag store, its load and the conditional branch on it end a block, so only the
// three instructions before each conditional terminator are looked at.
const llvm::CallBase *findDeadNrvoCleanup(const llvm::Function &F) {
  const llvm::Value *Slot = findReturnSlot(F);
  if (!Slot)
    return nullptr;
  for (const llvm::BasicBlock &BB : F) {
    const auto *BI = llvm::dyn_cast_or_null<llvm::BranchInst>(BB.getTerminator());
    if (!BI || !BI->isConditional())
      continue;
    const auto *LI = llvm::dyn_cast_or_null<llvm::LoadInst>(BI->getPrevNode());
    if (!LI || BI->getCondition() != LI || !LI->getType()->isIntegerTy(1))
      continue;
    const llvm::Instruction *Store = LI->getPrevNode();
    const llvm::AllocaInst *Flag = Store ? matchNrvoFlagStore(*Store) : nullptr;
    if (!Flag || LI->getPointerOperand() != Flag)
      continue;
    if (const auto *CB = matchCleanupInFalseSucc(BB, *BI, Slot))
      return CB;
  }
  return nullptr;
}

struct MetaTable {
  uint32_t NextId = 1;
  llvm::DenseMap<const llvm::MDNode *, uint32_t> Ids;

  struct RawFile {
    uint32_t Id;
    llvm::StringRef Filename;
    llvm::StringRef Directory;
  };
  struct RawSubprogram {
    uint32_t Id;
    std::optional<uint32_t> File;
    uint32_t Line;
    llvm::StringRef Name;
  };
  struct RawLocation {
    uint32_t Id;
    uint32_t Scope;
    std::optional<uint32_t> Parent;
    uint32_t Line;
  };

  std::vector<RawFile> Files;
  std::optional<uint32_t> UnitFile;
  std::vector<RawSubprogram> Subprograms;
  std::vector<std::pair<uint32_t, uint32_t>> Scopes;
  std::vector<std::pair<uint32_t, uint32_t>> ScopeFiles;
  std::vector<RawLocation> Locations;

  // Id of N; the next free one (and New) when N is first seen.
  uint32_t intern(const llvm::MDNode *N, bool &New) {
    auto [It, Inserted] = Ids.try_emplace(N, NextId);
    New = Inserted;
    if (Inserted)
      ++NextId;
    return It->second;
  }

  uint32_t internFile(const llvm::DIFile *F) {
    if (!F)
      return 0;
    bool New;
    uint32_t Id = intern(F, New);
    if (New)
      Files.push_back(RawFile{Id, F->getFilename(), F->getDirectory()});
    return Id;
  }

  uint32_t internSubprogram(const llvm::DISubprogram *SP) {
    if (!SP)
      return 0;
    bool New;
    uint32_t Id = intern(SP, New);
    if (!New)
      return Id;
    std::optional<uint32_t> FileId;
    if (const llvm::DIFile *F = SP->getFile())
      FileId = internFile(F);
    Subprograms.push_back(RawSubprogram{Id, FileId, SP->getLine(), SP->getName()});
    return Id;
  }

  uint32_t internScope(const llvm::DIScope *S) {
    if (!S)
      return 0;
    if (const auto *SP = llvm::dyn_cast<llvm::DISubprogram>(S))
      return internSubprogram(SP);
    if (const auto *LB = llvm::dyn_cast<llvm::DILexicalBlockBase>(S)) {
      bool New;
      uint32_t Id = intern(LB, New);
      if (!New)
        return Id;
      if (uint32_t Parent = internScope(LB->getScope()))
        Scopes.emplace_back(Id, Parent);
      if (const llvm::DIFile *F = LB->getFile())
        ScopeFiles.emplace_back(Id, internFile(F));
      return Id;
    }
    if (const auto *F = llvm::dyn_cast<llvm::DIFile>(S))
      return internFile(F);
    if (const auto *CU = llvm::dyn_cast<llvm::DICompileUnit>(S))
      return internFile(CU->getFile());
    return internScope(S->getScope());
  }

  uint32_t internLocation(const llvm::DILocation *Loc) {
    if (!Loc)
      return 0;
    bool New;
    uint32_t Id = intern(Loc, New);
    if (!New)
      return Id;
    uint32_t ScopeId = internScope(Loc->getScope());
    std::optional<uint32_t> Parent;
    if (const llvm::DILocation *Inlined = Loc->getInlinedAt()) {
      if (uint32_t P = internLocation(Inlined))
        Parent = P;
    }
    if (ScopeId != 0)
      Locations.push_back(RawLocation{Id, ScopeId, Parent, Loc->getLine()});
    return Id;
  }
};

struct RawCallRec {
  std::optional<llvm::StringRef> Symbol;
  std::optional<uint32_t> Debug;
  size_t Line;
};

struct RawDefRec {
  llvm::StringRef Symbol;
  bool Local;
  std::optional<uint32_t> Debug;
  std::vector<RawCallRec> Calls;
};

class ScopedReaderConsumer {
  llvm::IntrusiveRefCntPtr<clang::ASTReader> Reader;
  clang::ASTConsumer *Prev = nullptr;

public:
  ScopedReaderConsumer(clang::ASTUnit &Unit, clang::ASTConsumer *Next)
      : Reader(Unit.getASTReader()) {
    if (Reader) {
      Prev = Unit.hasSema() ? &Unit.getSema().getASTConsumer() : nullptr;
      Reader->StartTranslationUnit(Next);
    }
  }

  ~ScopedReaderConsumer() {
    if (Reader)
      Reader->StartTranslationUnit(Prev);
  }
};

void replayEvents(clang::CodeGenerator &Gen, clang::ASTContext &Ctx,
                  const std::vector<SemaEvent> &Events) {
  for (const auto &Ev : Events) {
    switch (Ev.kind) {
    case EventKind::TopLevel:
      Gen.HandleTopLevelDecl(clang::DeclGroupRef(Ev.decl));
      break;
    case EventKind::InlineFn:
      Gen.HandleInlineFunctionDefinition(llvm::cast<clang::FunctionDecl>(Ev.decl));
      break;
    case EventKind::TagDef:
      Gen.HandleTagDeclDefinition(llvm::cast<clang::TagDecl>(Ev.decl));
      break;
    case EventKind::ImplicitInst:
      Gen.HandleCXXImplicitFunctionInstantiation(
          llvm::cast<clang::FunctionDecl>(Ev.decl));
      break;
    case EventKind::StaticVarInst:
      Gen.HandleCXXStaticMemberVarInstantiation(
          llvm::cast<clang::VarDecl>(Ev.decl));
      break;
    case EventKind::TentativeDef:
      Gen.CompleteTentativeDefinition(llvm::cast<clang::VarDecl>(Ev.decl));
      break;
    case EventKind::VTable:
      Gen.HandleVTable(llvm::cast<clang::CXXRecordDecl>(Ev.decl));
      break;
    }
  }
  Gen.HandleTranslationUnit(Ctx);
}

// Vtable symbol to its method slots, sorted by symbol. Names point into the module.
using CppTableList =
    std::vector<std::pair<llvm::StringRef, std::vector<llvm::StringRef>>>;

void collectVtables(const llvm::Module &M, bool Microsoft, CppTableList &CppTables) {
  llvm::DenseMap<const llvm::GlobalValue *, std::vector<llvm::StringRef>> Storage;
  for (const llvm::GlobalVariable &GV : M.globals()) {
    if (!GV.hasInitializer())
      continue;
    llvm::StringRef Name = GV.getName();
    if (Name.starts_with("??_7") || Name.starts_with("_ZTV")) {
      CppTables.emplace_back(Name, std::vector<llvm::StringRef>());
      collectConstantFunctions(GV.getInitializer(), CppTables.back().second);
    } else if (Microsoft && containsMsvcRttiLocator(GV.getInitializer())) {
      collectConstantFunctions(GV.getInitializer(), Storage[&GV]);
    }
  }
  for (const llvm::GlobalAlias &GA : M.aliases()) {
    llvm::StringRef Name = GA.getName();
    if (!Name.starts_with("??_7") && !Name.starts_with("_ZTV"))
      continue;
    const llvm::Constant *Aliasee = GA.getAliasee();
    if (!Aliasee)
      continue;
    const llvm::Value *Base = Aliasee->stripInBoundsOffsets();
    if (const auto *GV = llvm::dyn_cast<llvm::GlobalValue>(Base)) {
      auto It = Storage.find(GV);
      if (It != Storage.end())
        CppTables.emplace_back(Name, It->second);
    }
  }
  // Module symbol names are unique, so sorting reproduces std::map order.
  llvm::sort(CppTables, llvm::less_first());
}

void writeOptU32(llvm::json::OStream &J, llvm::StringRef Key,
                 const std::optional<uint32_t> &Val) {
  if (Val)
    J.attribute(Key, static_cast<int64_t>(*Val));
  else
    J.attribute(Key, nullptr);
}

void writeOptStr(llvm::json::OStream &J, llvm::StringRef Key,
                 const std::optional<llvm::StringRef> &Val) {
  if (Val)
    J.attribute(Key, *Val);
  else
    J.attribute(Key, nullptr);
}

void serializeDefinitions(llvm::json::OStream &J,
                          const std::vector<RawDefRec> &Defs) {
  J.attributeArray("definitions", [&] {
    for (const auto &D : Defs) {
      J.object([&] {
        J.attribute("symbol", D.Symbol);
        J.attribute("local", D.Local);
        writeOptU32(J, "debug", D.Debug);
        J.attributeArray("calls", [&] {
          for (const auto &C : D.Calls) {
            J.object([&] {
              writeOptStr(J, "symbol", C.Symbol);
              writeOptU32(J, "debug", C.Debug);
              J.attribute("line", static_cast<int64_t>(C.Line));
            });
          }
        });
      });
    }
  });
}

void serializeMetadata(llvm::json::OStream &J, const MetaTable &Meta) {
  J.attributeObject("metadata", [&] {
    J.attributeArray("files", [&] {
      for (const auto &F : Meta.Files) {
        J.object([&] {
          J.attribute("id", static_cast<int64_t>(F.Id));
          J.attribute("filename", F.Filename);
          J.attribute("directory", F.Directory);
        });
      }
    });
    writeOptU32(J, "unit", Meta.UnitFile);
    J.attributeArray("subprograms", [&] {
      for (const auto &SP : Meta.Subprograms) {
        J.array([&] {
          J.value(static_cast<int64_t>(SP.Id));
          if (SP.File)
            J.value(static_cast<int64_t>(*SP.File));
          else
            J.value(nullptr);
          J.value(static_cast<int64_t>(SP.Line));
          J.value(SP.Name);
        });
      }
    });
    J.attributeObject("scopes", [&] {
      for (const auto &KV : Meta.Scopes)
        J.attribute(std::to_string(KV.first), static_cast<int64_t>(KV.second));
    });
    J.attributeObject("scope_files", [&] {
      for (const auto &KV : Meta.ScopeFiles)
        J.attribute(std::to_string(KV.first), static_cast<int64_t>(KV.second));
    });
    J.attributeObject("locations", [&] {
      for (const auto &L : Meta.Locations) {
        J.attributeObject(std::to_string(L.Id), [&] {
          J.attribute("scope", static_cast<int64_t>(L.Scope));
          writeOptU32(J, "parent", L.Parent);
          J.attribute("line", static_cast<int64_t>(L.Line));
        });
      }
    });
  });
}

void serializeRawUnitIr(const std::vector<RawDefRec> &Defs,
                        const CppTableList &CppTables,
                        const std::vector<size_t> &DeadCleanups,
                        const MetaTable &Meta, size_t SsaCount,
                        std::string &OutJson) {
  llvm::raw_string_ostream OS(OutJson);
  llvm::json::OStream J(OS);
  J.object([&] {
    serializeDefinitions(J, Defs);
    // atlas-common derives the vtable target set from cpp_tables.
    J.attributeObject("cpp_tables", [&] {
      for (const auto &KV : CppTables) {
        J.attributeArray(KV.first, [&] {
          for (llvm::StringRef S : KV.second)
            J.value(S);
        });
      }
    });
    J.attributeArray("dead_cleanups", [&] {
      for (size_t Id : DeadCleanups)
        J.value(static_cast<int64_t>(Id));
    });
    serializeMetadata(J, Meta);
    J.attribute("ssa", static_cast<int64_t>(SsaCount));
  });
  OS.flush();
}

void recordCallInst(const llvm::CallBase &CB, const llvm::CallBase *DeadCB,
                    MetaTable &Meta, size_t &NextCallLine, size_t &SsaCount,
                    std::vector<size_t> &DeadCleanups,
                    std::vector<RawCallRec> &Calls) {
  if (CB.isInlineAsm())
    return;
  const llvm::Value *CalleeOp = CB.getCalledOperand();
  const llvm::GlobalValue *CalleeGV =
      CalleeOp ? llvm::dyn_cast<llvm::GlobalValue>(CalleeOp->stripPointerCasts())
               : nullptr;
  if (const auto *CalleeFn = llvm::dyn_cast_or_null<llvm::Function>(CalleeGV)) {
    if (CalleeFn->isIntrinsic() || CalleeFn->getName().starts_with("llvm."))
      return;
  }
  size_t LineId = NextCallLine++;
  RawCallRec Call;
  if (CalleeGV)
    Call.Symbol = CalleeGV->getName();
  else
    SsaCount++;
  if (const llvm::DILocation *DL = CB.getDebugLoc().get()) {
    if (uint32_t Id = Meta.internLocation(DL))
      Call.Debug = Id;
  }
  Call.Line = LineId;
  if (&CB == DeadCB)
    DeadCleanups.push_back(LineId);
  Calls.push_back(std::move(Call));
}

RawDefRec extractFunctionDef(const llvm::Function &F, MetaTable &Meta,
                             size_t &NextCallLine, size_t &SsaCount,
                             std::vector<size_t> &DeadCleanups) {
  RawDefRec Def;
  Def.Symbol = F.getName();
  Def.Local = F.hasLocalLinkage();
  if (const llvm::DISubprogram *SP = F.getSubprogram()) {
    if (uint32_t Id = Meta.internSubprogram(SP))
      Def.Debug = Id;
  }
  const llvm::CallBase *DeadCB = findDeadNrvoCleanup(F);
  for (const llvm::BasicBlock &BB : F) {
    for (const llvm::Instruction &I : BB) {
      if (const auto *CB = llvm::dyn_cast<llvm::CallBase>(&I))
        recordCallInst(*CB, DeadCB, Meta, NextCallLine, SsaCount, DeadCleanups,
                       Def.Calls);
    }
  }
  return Def;
}

struct RawUnit {
  MetaTable Meta;
  std::vector<RawDefRec> Defs;
  std::vector<size_t> DeadCleanups;
  CppTableList CppTables;
  size_t Ssa = 0;
};

void putU32(std::string &Out, uint32_t V) {
  const char Bytes[4] = {static_cast<char>(V), static_cast<char>(V >> 8),
                         static_cast<char>(V >> 16), static_cast<char>(V >> 24)};
  Out.append(Bytes, 4);
}

// AIR1 writes an absent u32 as u32::MAX.
void putOpt(std::string &Out, const std::optional<uint32_t> &V) {
  putU32(Out, V ? *V : UINT32_MAX);
}

// The AIR1 string table: each string once, by first use.
struct Air1Strings {
  llvm::StringMap<uint32_t> Ids;
  std::string Table;

  uint32_t intern(llvm::StringRef S) {
    auto [It, New] = Ids.try_emplace(S, static_cast<uint32_t>(Ids.size()));
    if (New) {
      putU32(Table, static_cast<uint32_t>(S.size()));
      Table.append(S.data(), S.size());
    }
    return It->second;
  }
};

void writeAir1Code(const RawUnit &R, Air1Strings &Str, std::string &Out) {
  putU32(Out, static_cast<uint32_t>(R.Defs.size()));
  for (const RawDefRec &D : R.Defs) {
    putU32(Out, Str.intern(D.Symbol));
    Out.push_back(D.Local ? 1 : 0);
    putOpt(Out, D.Debug);
    putU32(Out, static_cast<uint32_t>(D.Calls.size()));
    for (const RawCallRec &C : D.Calls) {
      putOpt(Out, C.Symbol ? std::optional<uint32_t>(Str.intern(*C.Symbol))
                           : std::nullopt);
      putOpt(Out, C.Debug);
      putU32(Out, static_cast<uint32_t>(C.Line));
    }
  }
  putU32(Out, static_cast<uint32_t>(R.CppTables.size()));
  for (const auto &Table : R.CppTables) {
    putU32(Out, Str.intern(Table.first));
    putU32(Out, static_cast<uint32_t>(Table.second.size()));
    for (llvm::StringRef Slot : Table.second)
      putU32(Out, Str.intern(Slot));
  }
  putU32(Out, static_cast<uint32_t>(R.DeadCleanups.size()));
  for (size_t Line : R.DeadCleanups)
    putU32(Out, static_cast<uint32_t>(Line));
}

void writeAir1Pairs(const std::vector<std::pair<uint32_t, uint32_t>> &Pairs,
                    std::string &Out) {
  putU32(Out, static_cast<uint32_t>(Pairs.size()));
  for (const auto &KV : Pairs) {
    putU32(Out, KV.first);
    putU32(Out, KV.second);
  }
}

void writeAir1Metadata(const MetaTable &Meta, Air1Strings &Str, std::string &Out) {
  putU32(Out, static_cast<uint32_t>(Meta.Files.size()));
  for (const auto &F : Meta.Files) {
    putU32(Out, F.Id);
    putU32(Out, Str.intern(F.Filename));
    putU32(Out, Str.intern(F.Directory));
  }
  putOpt(Out, Meta.UnitFile);
  putU32(Out, static_cast<uint32_t>(Meta.Subprograms.size()));
  for (const auto &SP : Meta.Subprograms) {
    putU32(Out, SP.Id);
    putOpt(Out, SP.File);
    putU32(Out, SP.Line);
    putU32(Out, Str.intern(SP.Name));
  }
  writeAir1Pairs(Meta.Scopes, Out);
  writeAir1Pairs(Meta.ScopeFiles, Out);
  putU32(Out, static_cast<uint32_t>(Meta.Locations.size()));
  for (const auto &L : Meta.Locations) {
    putU32(Out, L.Id);
    putU32(Out, L.Scope);
    putOpt(Out, L.Parent);
    putU32(Out, L.Line);
  }
}

// [4B "AIR1"][u32 str_count][(u32 len, bytes)...][definitions][cpp_tables]
// [dead_cleanups][metadata][u64 ssa], little-endian; strings are table indexes.
void serializeAir1(const RawUnit &R, std::string &Out) {
  Air1Strings Str;
  std::string Body;
  writeAir1Code(R, Str, Body);
  writeAir1Metadata(R.Meta, Str, Body);
  putU32(Body, static_cast<uint32_t>(R.Ssa));
  putU32(Body, static_cast<uint32_t>(static_cast<uint64_t>(R.Ssa) >> 32));
  Out.assign("AIR1");
  putU32(Out, static_cast<uint32_t>(Str.Ids.size()));
  Out += Str.Table;
  Out += Body;
}

std::unique_ptr<llvm::Module> generateModule(clang::ASTUnit &Unit,
                                             const std::vector<SemaEvent> &Events,
                                             llvm::LLVMContext &VM, std::string &OutErr) {
  clang::ASTContext &Ctx = Unit.getASTContext();
  clang::CodeGenOptions CGOpts = Unit.getCodeGenOpts();
  CGOpts.setDebugInfo(llvm::codegenoptions::DebugLineTablesOnly);
  CGOpts.DisableLLVMPasses = 1;
  CGOpts.DisableLifetimeMarkers = 1;
  CGOpts.CXXCtorDtorAliases = 0;
  // The JSON reads no profile counters, coverage regions, columns or TBAA.
  CGOpts.setProfileInstr(llvm::driver::ProfileInstrKind::ProfileNone);
  CGOpts.CoverageMapping = 0;
  CGOpts.DebugColumnInfo = 0;
  CGOpts.RelaxedAliasing = 1;
  // Nor profile use, gcov files, profiling debug info, linker options, llvm.ident or the
  // producer's flags.
  CGOpts.setProfileUse(llvm::driver::ProfileInstrKind::ProfileNone);
  CGOpts.CoverageNotesFile.clear();
  CGOpts.CoverageDataFile.clear();
  CGOpts.DebugInfoForProfiling = 0;
  CGOpts.PseudoProbeForProfiling = 0;
  CGOpts.Autolink = 0;
  CGOpts.EmitVersionIdentMetadata = 0;
  CGOpts.DwarfDebugFlags.clear();

  std::unique_ptr<clang::CodeGenerator> Gen(clang::CreateLLVMCodeGen(
      Unit.getDiagnostics(), Unit.getMainFileName(),
      Unit.getFileManager().getVirtualFileSystemPtr(),
      Unit.getAtlasHeaderSearchOpts(), Unit.getAtlasPreprocessorOpts(), CGOpts, VM));
  if (!Gen) {
    OutErr = "CreateLLVMCodeGen returned null";
    return nullptr;
  }

  Gen->Initialize(Ctx);
  {
    ScopedReaderConsumer ReaderGuard(Unit, Gen.get());
    replayEvents(*Gen, Ctx, Events);
  }
  std::unique_ptr<llvm::Module> M(Gen->ReleaseModule());
  if (!M)
    OutErr = "CodeGenerator::ReleaseModule returned null";
  return M;
}

void collectRawUnit(const llvm::Module &M, bool Microsoft, RawUnit &R) {
  for (const llvm::DICompileUnit *CU : M.debug_compile_units()) {
    if (const llvm::DIFile *F = CU->getFile()) {
      R.Meta.UnitFile = R.Meta.internFile(F);
      break;
    }
  }
  size_t NextCallLine = 1;
  for (const llvm::Function &F : M) {
    if (!F.isDeclaration())
      R.Defs.push_back(
          extractFunctionDef(F, R.Meta, NextCallLine, R.Ssa, R.DeadCleanups));
  }
  collectVtables(M, Microsoft, R.CppTables);
}

template <typename Serialize>
bool emitUnitIr(clang::ASTUnit &Unit, const std::vector<SemaEvent> &Events,
                std::string &Out, std::string &OutErr, Serialize Write) {
  llvm::LLVMContext VM;
  std::unique_ptr<llvm::Module> M = generateModule(Unit, Events, VM, OutErr);
  if (!M)
    return false;
  RawUnit R;
  collectRawUnit(*M,
                 Unit.getASTContext().getTargetInfo().getCXXABI().isMicrosoft(), R);
  Write(R, Out);
  return true;
}

} // namespace

bool emitUnitIrJson(clang::ASTUnit &Unit, const std::vector<SemaEvent> &Events,
                    std::string &OutJson, std::string &OutErr) {
  return emitUnitIr(Unit, Events, OutJson, OutErr,
                    [](const RawUnit &R, std::string &Out) {
                      serializeRawUnitIr(R.Defs, R.CppTables, R.DeadCleanups, R.Meta,
                                         R.Ssa, Out);
                    });
}

bool emitUnitIrAir1(clang::ASTUnit &Unit, const std::vector<SemaEvent> &Events,
                    std::string &OutBytes, std::string &OutErr) {
  return emitUnitIr(Unit, Events, OutBytes, OutErr, serializeAir1);
}

} // namespace atlas_clang
