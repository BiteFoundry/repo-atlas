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
class DeclContext;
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

/* The same UnitIr as one little-endian AIR1 payload. */
bool emitUnitIrAir1(clang::ASTUnit &unit, const std::vector<SemaEvent> &events,
                    std::string &outBytes, std::string &outErr);

/* Implemented in RootFilter.cpp: whether this thread has a filter set by
 * atlas_clang_set_root_filter or atlas_clang_set_decl_filter. */
bool hasRootFilter();

/* The children of a translation unit cursor in libclang's order, without the system
 * declarations and preprocessing entities the filter's owner drops anyway. HandleDecl is
 * CursorVisitor::handleDeclForVisitation. Returns true when the visit was stopped. */
bool visitFilteredTranslationUnit(
    clang::cxcursor::CursorVisitor &Visitor, CXTranslationUnitImpl *TU,
    clang::ASTUnit &Unit, bool PreprocessorLast,
    llvm::function_ref<std::optional<bool>(const clang::Decl *)> HandleDecl);

/* CursorVisitor::VisitDeclContext before decls_begin(): under ATLAS_DF_SKIP_PCH_FILES the
 * children of DC in libclang's order, the PCH's read one at a time and those of
 * SkipPchFile files not read. std::nullopt: no filter applies, the caller visits DC. */
std::optional<bool> visitFilteredDeclContext(
    clang::ASTUnit &Unit, clang::DeclContext *DC,
    llvm::function_ref<std::optional<bool>(const clang::Decl *)> HandleDecl);

} // namespace atlas_clang

#endif /* ATLAS_CLANG_EXT_INTERNAL_H */
