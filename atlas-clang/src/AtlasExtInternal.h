#ifndef ATLAS_CLANG_EXT_INTERNAL_H
#define ATLAS_CLANG_EXT_INTERNAL_H

#include <memory>
#include <string>
#include <vector>

namespace clang {
class ASTConsumer;
class ASTUnit;
class Decl;
} // namespace clang

namespace atlas_clang {

enum class EventKind : unsigned char {
  TopLevel,
  InlineFn,
  TagDef,
  ImplicitInst,
  StaticVarInst,
  TentativeDef,
  VTable,
};

struct SemaEvent {
  EventKind kind;
  clang::Decl *decl = nullptr;
};

/* Called from CIndex.cpp right after MakeCXTranslationUnit succeeds. */
void onTuCreated(clang::ASTUnit *unit);

/* Called from CIndex.cpp right before deleting the ASTUnit in clang_disposeTranslationUnit. */
void onTuDisposed(clang::ASTUnit *unit);

/* Implemented in UnitIrEmitter.cpp: replays recorded Sema events into CreateLLVMCodeGen
 * and serializes the resulting llvm::Module into raw UnitIr JSON. */
bool emitUnitIrJson(clang::ASTUnit &unit, const std::vector<SemaEvent> &events,
                    std::string &outJson, std::string &outErr);

} // namespace atlas_clang

#endif /* ATLAS_CLANG_EXT_INTERNAL_H */
