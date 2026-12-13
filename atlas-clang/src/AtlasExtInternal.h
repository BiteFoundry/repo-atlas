#ifndef ATLAS_CLANG_EXT_INTERNAL_H
#define ATLAS_CLANG_EXT_INTERNAL_H

#include "llvm/ADT/STLFunctionalExtras.h"

#include <memory>
#include <optional>
#include <string>
#include <vector>

struct CXTranslationUnitImpl;

namespace clang {
class ASTConsumer;
class ASTUnit;
class Decl;
namespace cxcursor {
class CursorVisitor;
} // namespace cxcursor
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

/* Implemented in RootFilter.cpp: whether this thread has a filter set by
 * atlas_clang_set_root_filter. */
bool hasRootFilter();

/* The children of a translation unit cursor in libclang's order, without the system
 * declarations and preprocessing entities the filter's owner drops anyway. HandleDecl is
 * CursorVisitor::handleDeclForVisitation. Returns true when the visit was stopped. */
bool visitFilteredTranslationUnit(
    clang::cxcursor::CursorVisitor &Visitor, CXTranslationUnitImpl *TU,
    clang::ASTUnit &Unit, bool PreprocessorLast,
    llvm::function_ref<std::optional<bool>(const clang::Decl *)> HandleDecl);

} // namespace atlas_clang

#endif /* ATLAS_CLANG_EXT_INTERNAL_H */
