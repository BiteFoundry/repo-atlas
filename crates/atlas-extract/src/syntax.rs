//! What the extraction needs from a source file's syntax tree (syn): call sites with their argument
//! ranges, the conditions around code, match arms, clap subcommand enums, exported functions,
//! string literals and function signatures. Positions are in SCIP's terms (0-based line, UTF-8
//! byte column) so that they line up with the index.
use crate::cfg::{self, CfgExpr};
use crate::index::{Pos, Range};
use proc_macro2::{LineColumn, Span, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{HashMap, HashSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[derive(Debug, Clone)]
pub struct Call {
    /// the called name (last path segment or method)
    pub name: String,
    /// where the name is written
    pub at: Pos,
    pub range: Range,
    pub args: Vec<Range>,
    /// the type the first argument names: `T { .. }`, `T::new(..)`, `T::Variant`
    pub arg_type: Option<String>,
    /// `x.m(..)` rather than `p::m(..)`
    pub method: bool,
    /// a method call's receiver
    pub recv: Option<Shape>,
    /// per argument, what it is (for its type)
    pub shapes: Vec<Shape>,
    /// a path call's segment before the name: `T` in `T::m(..)`, `Self`, a trait or a type
    pub qual: Option<Box<Qual>>,
    /// generic arguments written on the called name: `f::<A, B>(..)`
    pub turbofish: Vec<TyRaw>,
}

/// The segment before the called name in a path call.
#[derive(Debug, Clone)]
pub struct Qual {
    pub name: String,
    pub at: Pos,
    /// generic arguments on that segment: `IdData::<Task>::new()`
    pub args: Vec<TyRaw>,
    /// `<X as Trait>::m`: X
    pub qself: Option<TyRaw>,
}

/// A type as written, names not resolved yet.
#[derive(Debug, Clone, PartialEq)]
pub enum TyRaw {
    /// a path: its first and last segment, how many segments, the last segment's type arguments
    /// and where the last segment is written; `qself` for `<X as Tr>::Y`
    Path {
        first: String,
        name: String,
        segs: usize,
        args: Vec<TyRaw>,
        at: Pos,
        qself: bool,
    },
    Ref(Box<TyRaw>),
    Tuple(Vec<TyRaw>),
    Slice(Box<TyRaw>),
    Array(Box<TyRaw>, Option<usize>),
    /// `dyn Trait`
    Dyn(Vec<TraitBound>),
    /// `impl Trait` and where `impl` is written
    Impl(Pos),
    /// anything else (function pointers, `!`, macros)
    Other,
}

/// A trait application as written.
#[derive(Debug, Clone, PartialEq)]
pub struct TraitBound {
    pub at: Pos,
    pub args: Vec<TyRaw>,
}

/// What an expression is, as far as its type or origin can be told without type inference.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// a single-segment path: a local, a parameter (also `self`), a constant or a unit struct
    Local(Pos),
    /// `base.field` and where the field's name (or index) is written
    Field(Box<Shape>, Pos),
    /// `&x`, `&mut x`
    Ref(Box<Shape>),
    /// `*x`
    Deref(Box<Shape>),
    /// a longer path or a struct literal: where its last segment is written
    Named(Pos),
    /// `f(..)`, `T::new(..)`: where the function's name is written, and the first argument
    CallPath(Pos, Option<Box<Shape>>),
    /// `recv.method(..)`: the receiver, method name, and where the method name is written
    MethodCall(Box<Shape>, String, Pos),
    /// `x as T`: the inner expression and target type
    Cast(Box<Shape>, Box<TyRaw>),
    /// `(a, b, ...)`
    Tuple(Vec<Shape>),
    /// a closure expression (`|| { ... }`), identified by its start position
    Closure(Pos),
    Other,
}

/// A 0-arg closure that constructs and returns a `std::process::Command` with constant leading
/// string-literal arguments (without calling `.spawn`/`.status`/`.output` inside the closure).
#[derive(Debug, Clone)]
pub struct CmdFactory {
    /// Where the closure expression starts (matches [`Shape::Closure`]).
    pub at: Pos,
    /// Where `Command::new` is written (verified via SCIP to be `std::process::Command::new`).
    pub cmd_new_at: Pos,
    /// Expression shape of the executable passed to `Command::new(exe)`.
    pub exe: Shape,
    /// Constant leading string-literal arguments.
    pub args: Vec<String>,
    /// Positions and names of command builder methods inside the factory (SCIP-verified later).
    pub method_ats: Vec<(Pos, String)>,
}

/// Pattern target of a local binding (`let x = ...`, `let (tx, rx) = ...`, `if let Some(x) = ...`).
#[derive(Debug, Clone)]
pub enum BindPat {
    Single(Pos),
    Tuple(Vec<Option<Pos>>),
}

/// A local variable binding with its initializer expression shape.
#[derive(Debug, Clone)]
pub struct LocalBind {
    pub pat: BindPat,
    pub init: Shape,
}

/// A write to a struct field (`Struct { tx, spawner: expr }` or `self.tx = expr`).
#[derive(Debug, Clone)]
pub struct FieldWrite {
    /// Where the field name is written.
    pub field_at: Pos,
    /// For struct literals: where the struct path's last segment is written.
    pub struct_at: Option<Pos>,
    /// For struct literals: the struct path's last segment (`Self`, `PipelineHandle`, ...).
    pub struct_name: Option<String>,
    /// The field's name (or tuple index).
    pub field_name: String,
    /// The expression written to the field.
    pub value: Shape,
}

/// An item with type parameters: a function, an `impl` block, a type, a trait.
#[derive(Debug, Clone)]
pub struct GenericOwner {
    pub range: Range,
    /// type parameters, in order, with where their names are written
    pub params: Vec<(String, Pos)>,
    pub const_params: Vec<String>,
    pub trait_bounds: Vec<(String, TraitBound)>,
}

/// A function a `#[serde(...)]` attribute names as a string: the code `#[derive(Serialize)]` or
/// `#[derive(Deserialize)]` writes calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerdeFn {
    pub key: String,
    /// the path as written: `is_zero`, `Note::is_blank`, `stamp::serialize` (from `with = "stamp"`)
    pub path: String,
    /// the derived `Serialize` calls it (`skip_serializing_if`, `serialize_with`); else
    /// `Deserialize` (`default`, `deserialize_with`)
    pub ser: bool,
}

/// Container-level `#[serde(default)]` or `#[serde(default = "path")]` on a
/// `#[derive(Deserialize)]` struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SerdeContainerDefault {
    /// `#[serde(default)]` without a path string: calls `<Self as Default>::default()`.
    Trait,
    /// `#[serde(default = "path")]`: calls the named function instead of `Default::default()`.
    Fn(String),
}

/// An `impl` block's self type and trait.
#[derive(Debug, Clone)]
pub struct ImplInfo {
    pub range: Range,
    /// where the `impl` keyword is written
    pub impl_at: Pos,
    pub self_ty: TyRaw,
    /// the trait's last path segment and where it is written
    pub trait_: Option<(String, Pos)>,
    /// the trait's last path segment with its written arguments, before SCIP expands defaults
    pub trait_spelling: Option<String>,
    /// the trait's type arguments: `From<E0>` → [E0]
    pub trait_args: Vec<TyRaw>,
}

/// A `?` and the call it is applied to (`f(x)?`, `x.m()?`, `f(x).await?`).
#[derive(Debug, Clone)]
pub struct Try {
    /// where the `?` is written
    pub at: Pos,
    /// where the called function's name is written
    pub call_at: Pos,
    /// inside a closure or an `async` block, whose own result the `?` returns from
    pub nested: bool,
}

/// A function's parameters and return type.
#[derive(Debug, Clone)]
pub struct FnSig {
    /// where the name is written
    pub at: Pos,
    /// Parameter returned unchanged by a single-expression identity helper.
    pub returned_param: Option<usize>,
    pub inputs: Vec<FnInput>,
    pub output: Option<TyRaw>,
    /// the function's own type parameters, in order (also in [`Syntax::generics`])
    pub generics: Vec<(String, Pos)>,
}

#[derive(Debug, Clone)]
pub struct FnInput {
    /// where the parameter's name (or `self`) is written, when it is one name
    pub at: Option<Pos>,
    pub ty: TyRaw,
    pub is_self: bool,
}

/// Code that runs only under a condition: an `if` branch or a `match` arm.
#[derive(Debug, Clone)]
pub struct Cond {
    pub range: Range,
    pub label: String,
    /// Full condition identity when the display omits a long match scrutinee.
    /// `None` means `label` itself is exact.
    pub full: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub scrutinee: String,
    /// the first string literal in the pattern: `Some(("build", m))` → `build`
    pub pat_str: Option<String>,
    /// the paths the pattern names, outermost first, one list per alternative of an or-pattern:
    /// `Cmd::Pip(Ns { command: PipCmd::Install(a) }) | Cmd::Install(a)` →
    /// `[[Cmd::Pip, Ns, PipCmd::Install], [Cmd::Install]]`
    pub alts: Vec<Vec<PatPath>>,
    pub body: Range,
    pub range: Range,
    /// the arm's code is written in place (a block of several statements, or a closure run on the
    /// spot) rather than handed to one function
    pub inline: bool,
    /// where the `match` expression the arm belongs to starts
    pub match_at: Pos,
    /// the names the pattern binds: `Cmd::Add(args)`, `Cmd::Remove { id, json }`
    pub binds: Vec<String>,
    /// in a block of several statements: its statements, in order (empty otherwise)
    pub stmts: Vec<ArmStmt>,
    /// the arm's pattern matches `None` (or `Option::None`)
    pub pat_none: bool,
    /// the arm's pattern wraps a value in `Some(…)` (or `Option::Some(…)`)
    pub pat_some: bool,
}

/// A statement of an arm's block (see [`Arm::stmts`]).
#[derive(Debug, Clone)]
pub struct ArmStmt {
    pub range: Range,
    /// for a statement that is a call (`f(x)?;`, `let y = c.m(x).await?;`, `Box::pin(g(y)).await`):
    /// where the names it calls are written, in source order. The called name, the receivers of a
    /// method chain and the calls in the arguments, not what is inside closures and blocks
    /// (`a.or_else(|| f())` gives `or_else` only)
    pub heads: Vec<Pos>,
    pub kind: StmtKind,
    /// the names the statement mentions
    pub uses: Vec<String>,
    /// a `let` whose value only shows other names: a macro (`json!({… executed …})`,
    /// `format!(…)`) or a method chain on a name (`executed.as_ref().map(…)`)
    pub shows: bool,
    /// the statement returns from the function with a value other than `Err(…)`
    /// (`if offline { …; return Ok(json!(…)); }`), not from a closure or `async` block in it
    pub returns: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    /// the block's last expression (the arm's value) or a `return`
    Value,
    /// `let` with the names it binds
    Let(Vec<String>),
    /// a statement whose value is dropped: `f(x)?;`, `let _ = f(x);`, an `if` in the middle
    Dropped,
}

/// A clap builder command: `Command::new("name")` (also `App::new`, `SubCommand::with_name`) and
/// what the calls on it add, through a method chain or a variable that holds it.
#[derive(Debug, Clone)]
pub struct BuilderCmd {
    /// where the `Command::new(…)` call starts: the command's key in its file
    pub at: Pos,
    /// the literal name, or the one `.name("…")` gives; none when it is not a literal
    /// (`Command::new(crate_name!())`)
    pub name: Option<String>,
    /// `.about("…")`
    pub about: Option<String>,
    /// what `.subcommand(…)` and `.subcommands([…])` add
    pub subs: Vec<BuilderSub>,
}

/// A subcommand a [`BuilderCmd`] adds.
#[derive(Debug, Clone, PartialEq)]
pub enum BuilderSub {
    /// a command built in the same file (its [`BuilderCmd::at`])
    Here(Pos),
    /// what a function returns: where its name is written in the call
    /// (`.subcommand(cmd::init::make_subcommand())`)
    Call(Pos),
}

/// A path in a pattern: `config::Cmd::Gen` and where its last segment is written.
#[derive(Debug, Clone, PartialEq)]
pub struct PatPath {
    pub segs: Vec<String>,
    pub at: Pos,
}

/// A variant of a `#[derive(Subcommand)]` enum.
#[derive(Debug, Clone)]
pub struct Variant {
    pub enum_name: String,
    pub ident: String,
    /// the name on the command line
    pub name: String,
    pub doc: Option<String>,
    /// `#[command(flatten)]`: the variants of the enum it holds are subcommands at this level
    pub flatten: bool,
    /// the types it holds that may bring subcommands of its own: a tuple variant's field type
    /// (`Pip(PipNamespace)`, `#[command(subcommand)] Tool(ToolCmd)`), a field marked
    /// `#[command(subcommand)]` or `#[command(flatten)]` (`Sites { #[command(subcommand)] action:
    /// Box<SitesCmd> }`). The last path segment, with `Box`, `Option`, `Arc` and `Rc` taken off
    pub holds: Vec<String>,
}

/// A `#[derive(Parser)]` or `#[derive(Args)]` struct, or a `#[derive(Parser)]` enum: where
/// subcommands hang from.
#[derive(Debug, Clone)]
pub struct ClapType {
    pub name: String,
    /// `#[derive(Parser)]`: a whole command line, the top of a subcommand tree
    pub parser: bool,
    /// an enum (its own variants are the subcommands)
    pub is_enum: bool,
    /// `#[command(name = "…")]`
    pub cmd_name: Option<String>,
    /// `#[command(about = "…")]`
    pub about: Option<String>,
    /// the types of its `#[command(subcommand)]` fields
    pub subs: Vec<String>,
    /// the types of its `#[command(flatten)]` fields
    pub flats: Vec<String>,
}

/// A function with a route attribute: `#[get("/items/{id}")]`, `#[route("/x", method = "PUT")]`.
#[derive(Debug, Clone)]
pub struct AttrRoute {
    /// where the attribute's name is written (its last path segment)
    pub attr_at: Pos,
    /// where the function's name is written
    pub at: Pos,
    pub verbs: Vec<String>,
    pub path: String,
}

/// An `impl Trait for Type` block.
#[derive(Debug, Clone)]
pub struct TraitImpl {
    /// where the trait's name is written (its last path segment)
    pub trait_at: Pos,
    pub range: Range,
    /// per method: where its name is written, the name, and its signature
    pub methods: Vec<(Pos, String, Range)>,
}

/// A function other programs call: `#[wasm_bindgen]`, `#[no_mangle]`.
#[derive(Debug, Clone)]
pub struct Export {
    pub at: Pos,
    pub label: String,
    pub verb: &'static str,
}

/// A `const` or `static` item with an initializer expression (including associated constants).
#[derive(Debug, Clone)]
pub struct ConstItem {
    /// where the item's name is written
    pub at: Pos,
    /// the initializer expression (`= <expr>;`)
    pub init: Range,
    /// the whole item range (attributes included)
    pub range: Range,
    /// `static` rather than `const`
    pub is_static: bool,
    /// the enclosing block range when declared inside a block (e.g. a function body)
    pub scope: Option<Range>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeItemKind {
    Struct,
    Enum,
    Union,
    Alias,
}

/// A `struct`, `enum`, `union` or `type` alias, for resolving `#[derive(...)]` field calls.
#[derive(Debug, Clone)]
pub struct TypeItem {
    pub serde: SerdeItem,
    /// where the type's name is written
    pub at: Pos,
    pub kind: TypeItemKind,
    /// type parameter names (`T`, `U`; lifetimes and consts omitted)
    pub type_params: Vec<String>,
    /// field types (`struct` fields or every variant's fields in an `enum`)
    pub fields: Vec<TyRaw>,
    /// for an `enum`: whether a `#[default]` unit variant is present
    pub default_unit_variant: bool,
    /// container-level `#[serde(default)]` / `#[serde(default = "…")]` on a `#[derive(Deserialize)]` struct
    pub serde_default: Option<SerdeContainerDefault>,
    /// field-level `#[serde(default = "…")]` named callback paths on a `#[derive(Deserialize)]` struct/enum
    pub serde_field_defaults: Vec<String>,
    /// for a `type Alias = Target;` item: the right-hand side type as written
    pub alias_target: Option<TyRaw>,
}

/// For each serde direction (deserialize, then serialize), the derived callbacks and fields.
#[derive(Debug, Clone, Default)]
pub struct SerdeItem {
    pub callbacks: [Vec<usize>; 2],
    pub fields: [Vec<usize>; 2],
}

/// A named module-level `pub use` re-export (`pub use a::Foo;` or `pub use a::Foo as Bar;`).
#[derive(Debug, Clone)]
pub struct Reexport {
    /// exported name (`Foo`, or `Bar` when renamed)
    pub name: String,
    /// position of the target identifier (`Foo`) where SCIP records the reference
    pub target_at: Pos,
    /// enclosing inline `mod` names from outermost to innermost
    pub inline_mods: Vec<String>,
}

/// Expression forms inside formatting macro arguments that can be typed without full inference.
#[derive(Debug, Clone, PartialEq)]
pub enum FmtExpr {
    /// Plain expression shape (`Shape::Local`, `Shape::Field`, `Shape::Named`, `Shape::CallPath`, …).
    Shape(Shape),
    /// Non-range indexing expression (`cmds[0]`).
    Index(Box<FmtExpr>),
    /// Reference (`&x` / `&mut x`).
    Ref(Box<FmtExpr>),
    /// Dereference (`*x`).
    Deref(Box<FmtExpr>),
    /// Any other expression (handled conservatively).
    Other,
}

/// One argument passed after the format string in a formatting macro call.
#[derive(Debug, Clone)]
pub struct FmtArg {
    /// Named argument key (`cmd` in `format!("{cmd:?}", cmd = expr)`), when written.
    pub name: Option<String>,
    /// Parsed argument expression shape.
    pub expr: FmtExpr,
}

/// A formatting macro invocation (`format!`, `format_args!`, `write!`, `writeln!`, `print!`,
/// `println!`, `eprint!`, `eprintln!`) observed in source, including when nested inside another
/// macro (e.g. `assert!(format!("{:?}", cmds[0]).contains(...))`).
#[derive(Debug, Clone)]
pub struct FormatMacro {
    /// Position of the macro's last path segment (`format`, `write`, …).
    pub at: Pos,
    /// Macro name (`format`, `format_args`, `write`, `writeln`, `print`, `println`, `eprint`, `eprintln`).
    pub name: String,
    /// Static format string literal.
    pub fmt_str: String,
    /// Arguments following the format string (positional and `name = expr`).
    pub args: Vec<FmtArg>,
}

/// A `let` statement binding a single identifier, with its optional type annotation and full span.
#[derive(Debug, Clone)]
pub struct LocalLet {
    /// Position of the bound identifier.
    pub at: Pos,
    /// Written type annotation (`let x: T = …`), if any.
    pub ty: Option<TyRaw>,
    /// Range of the entire `let` statement (annotation + initializer).
    pub range: Range,
}

/// An out-of-line module declaration (`mod name;`) with its `#[path]` override, enclosing inline
/// modules, and combined `#[cfg(...)]` predicates (from enclosing inline modules and this item).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutOfLineMod {
    pub name: String,
    pub path: Option<String>,
    /// Enclosing inline `mod` declarations from outermost to innermost: `(name, #[path])`.
    pub inline_parents: Vec<(String, Option<String>)>,
    /// `#[cfg(...)]` predicates gating this declaration (conjoined with `all`).
    pub cfgs: Vec<CfgExpr>,
    pub(crate) reach_gate: Option<ModuleGate>,
}

/// The cfg attributes relevant to walking cargo target module trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ModuleGate {
    Always,
    Conditional,
    Test,
}

/// A candidate file read from expression syntax or a macro token tree.
#[derive(Debug)]
pub struct IncludeInput {
    pub at: Pos,
    pub name: &'static str,
    pub path: Option<String>,
    pub direct: bool,
}

/// A closure expression recorded for callable execution analysis.
#[derive(Debug, Clone)]
pub struct ClosureInfo {
    /// Start position of the closure expression (`e.span().start()`).
    pub at: Pos,
    /// Full span of the closure expression.
    pub range: Range,
    /// Span of the closure body expression.
    pub body: Range,
    /// Binding positions for simple parameters, in argument order.
    pub params: Vec<Option<Pos>>,
}

/// Expression form relevant to tracking callable values (function items, function pointers,
/// closures) within a function body.
#[derive(Debug, Clone, PartialEq)]
pub enum CallableExpr {
    /// Single-segment identifier path (`f`, `invoked`, `check`).
    Local(Pos),
    /// Multi-segment or turbofish path (`Type::method`, `mod::func`, `func::<T>`).
    Path(Pos),
    /// Closure expression identified by its start position ([`ClosureInfo::at`]).
    Closure(Pos),
    /// Call expression whose return value may forward a callable (`black_box(f)`, `Some(f)`,
    /// `Box::new(c)`, `pass_only(c)`).
    Call { at: Pos, args: Vec<CallableExpr> },
    /// Method call whose return value may forward a callable (`x.clone()`, `x.as_ref()`,
    /// `x.unwrap()`).
    MethodCall {
        recv: Box<CallableExpr>,
        name: String,
        at: Pos,
    },
    /// Struct literal with fields holding callable-relevant expressions.
    Struct(Vec<(String, CallableExpr)>),
    /// Struct field read (`s.cb`, `self.handler`): `(base, field_name, field_at)`.
    Field(Box<CallableExpr>, String, Pos),
    /// Indexing into an array/slice/vec (`handlers[i]`).
    Index(Box<CallableExpr>),
    /// Tuple expression (`(a, b)`).
    Tuple(Vec<CallableExpr>),
    /// Collection or branch producing any of several candidate callables (`[a, b]`,
    /// `if c { a } else { b }`, `match x { ... }`).
    AnyOf(Vec<CallableExpr>),
    /// Expression that does not directly produce a tracked callable value.
    Other,
}

/// Local variable binding of a callable-relevant expression (`let`, `if let`, `while let`,
/// `for`, `match` arm, assignment).
#[derive(Debug, Clone)]
pub struct CallableBind {
    pub pat: BindPat,
    pub init: CallableExpr,
}

/// A call expression `callee(args)` whose callee is NOT a simple `Expr::Path` (already in
/// `Syntax::calls`), e.g. `(|| body())()`, `black_box(f)()`, `(*f)()`, `(s.cb)()`, `arr[0]()`.
#[derive(Debug, Clone)]
pub struct IndirectCall {
    /// Position of the call expression (`e.span().start()`).
    pub at: Pos,
    pub callee: CallableExpr,
}

/// A call site's receiver and arguments in [`CallableExpr`] form.
#[derive(Debug, Clone)]
pub struct CallArgs {
    pub at: Pos,
    pub method: bool,
    pub recv: Option<CallableExpr>,
    pub args: Vec<(usize, CallableExpr)>,
}

/// A field assignment (`s.cb = f`) within a function body.
#[derive(Debug, Clone)]
pub struct CallableFieldAssign {
    pub base_at: Pos,
    pub field_at: Pos,
    pub field: String,
    pub value: CallableExpr,
}

/// A struct-literal field initializer (`Deps { make_meter: Some(Box::new(|..| ..)) }`).
#[derive(Debug, Clone)]
pub struct CallableFieldWrite {
    pub field_at: Pos,
    pub value: CallableExpr,
}

/// A closure found inside a macro invocation token stream.
#[derive(Debug, Clone)]
pub struct MacroClosure {
    pub range: Range,
    /// Position of the enclosing call identifier if the closure is passed as a call argument
    /// (e.g. `cli.from.map(|l| l.tag())` inside `log::info!`).
    pub arg_of: Option<Pos>,
    /// True if the closure is immediately invoked inside the macro (e.g. `(|| f())()`).
    pub immediately_called: bool,
}

#[derive(Debug, Default)]
pub struct CallableSyntax {
    pub closures: Vec<ClosureInfo>,
    pub binds: Vec<CallableBind>,
    pub indirect_calls: Vec<IndirectCall>,
    pub call_args: Vec<CallArgs>,
    pub field_assigns: Vec<CallableFieldAssign>,
    pub field_writes: Vec<CallableFieldWrite>,
    pub returns: Vec<(Pos, CallableExpr)>,
    /// Direct call heads (`ident(...)` / `ident::<...>(...)`) found inside macro invocations.
    pub macro_call_heads: Vec<Pos>,
    /// Operator token start positions (`!`, `-`, `*`, `+`, `==`, `+=`, …) from `Expr::Unary` and
    /// `Expr::Binary`, matched strictly on the token start (ignoring surrounding whitespace).
    pub operator_calls: Vec<Pos>,
    /// `(callee_pos, arg_pos)` for bare function/path arguments passed to a call inside a macro
    /// (e.g. `assert!(items.iter().any(check))`).
    pub macro_callback_refs: Vec<(Pos, Pos)>,
    /// Closures found inside macro invocations.
    pub macro_closures: Vec<MacroClosure>,
    /// Outermost method-call position of an expression whose value is discarded:
    /// `None` for `;`-terminated expression statements and `let _ = …;`, or `Some(ident_pos)`
    /// for `let x = …;` (discarded when `x` is never referenced after definition).
    pub discarded_method_roots: Vec<(Pos, Option<Pos>)>,
}

impl CallableSyntax {
    fn shrink(&mut self) {
        let Self {
            closures,
            binds,
            indirect_calls,
            call_args,
            field_assigns,
            field_writes,
            returns,
            macro_call_heads,
            operator_calls,
            macro_callback_refs,
            macro_closures,
            discarded_method_roots,
        } = self;
        closures.shrink_to_fit();
        binds.shrink_to_fit();
        indirect_calls.shrink_to_fit();
        call_args.shrink_to_fit();
        field_assigns.shrink_to_fit();
        field_writes.shrink_to_fit();
        returns.shrink_to_fit();
        macro_call_heads.shrink_to_fit();
        operator_calls.shrink_to_fit();
        macro_callback_refs.shrink_to_fit();
        macro_closures.shrink_to_fit();
        discarded_method_roots.shrink_to_fit();
    }
}

/// A point lookup over possibly overlapping half-open ranges, retaining input indices.
#[derive(Debug, Default)]
pub(crate) struct RangeIndex {
    starts: Vec<(Pos, usize)>,
    max_end: Vec<Pos>,
}

impl RangeIndex {
    pub(crate) fn new(ranges: impl IntoIterator<Item = Range>) -> Self {
        let mut ranges: Vec<_> = ranges.into_iter().enumerate().collect();
        ranges.sort_by_key(|(_, r)| r.start);
        let leaves = ranges.len().next_power_of_two();
        let mut max_end = vec![Pos { line: 0, col: 0 }; 2 * leaves];
        for (i, (_, r)) in ranges.iter().enumerate() {
            max_end[leaves + i] = r.end;
        }
        for i in (1..leaves).rev() {
            max_end[i] = max_end[2 * i].max(max_end[2 * i + 1]);
        }
        let starts = ranges.into_iter().map(|(i, r)| (r.start, i)).collect();
        Self { starts, max_end }
    }

    /// Visits the latest starts first and stops at the first accepted index.
    pub(crate) fn find(&self, at: Pos, mut accept: impl FnMut(usize) -> bool) -> Option<usize> {
        fn visit(
            index: &RangeIndex,
            at: Pos,
            limit: usize,
            node: usize,
            first: usize,
            width: usize,
            accept: &mut impl FnMut(usize) -> bool,
        ) -> Option<usize> {
            if first >= limit || index.max_end[node] <= at {
                return None;
            }
            if width == 1 {
                let i = index.starts[first].1;
                return accept(i).then_some(i);
            }
            let half = width / 2;
            visit(index, at, limit, 2 * node + 1, first + half, half, accept)
                .or_else(|| visit(index, at, limit, 2 * node, first, half, accept))
        }
        let limit = self.starts.partition_point(|&(start, _)| start <= at);
        visit(self, at, limit, 1, 0, self.max_end.len() / 2, &mut accept)
    }

    pub(crate) fn matches(&self, at: Pos) -> Vec<usize> {
        let mut matches = Vec::new();
        self.find(at, |i| {
            matches.push(i);
            false
        });
        matches.sort_unstable();
        matches
    }
}

#[derive(Debug, Default)]
pub struct Syntax {
    pub(crate) mcp: crate::mcp::AstFacts,
    pub calls: Vec<Call>,
    pub conds: Vec<Cond>,
    pub(crate) cond_ranges: RangeIndex,
    cfg_ranges: RangeIndex,
    pub(crate) impl_ranges: RangeIndex,
    pub arms: Vec<Arm>,
    pub variants: Vec<Variant>,
    /// clap `Parser` and `Args` types
    pub clap_types: Vec<ClapType>,
    /// functions `#[serde(...)]` attributes name as strings
    pub serde_fns: Vec<SerdeFn>,
    pub exports: Vec<Export>,
    pub strings: Vec<(Pos, String)>,
    /// `Command::new("name").about("text")`
    pub abouts: Vec<(String, String)>,
    /// clap builder commands (`Command::new("name")`) with the subcommands they add
    pub builders: Vec<BuilderCmd>,
    /// `if let Some(m) = matches.subcommand_matches("name") { … }`, an `else if` chain of them
    /// sharing `match_at`: arms of a clap builder dispatch, kept apart from [`Syntax::arms`]
    pub sub_ifs: Vec<Arm>,
    /// function name position → signature text
    pub signatures: Vec<(Pos, String)>,
    /// function name position → the whole item, attributes and doc comments included
    pub fn_items: Vec<(Pos, Range)>,
    pub cfg_functions: HashMap<String, Vec<(Pos, Range)>>,
    pub attr_routes: Vec<AttrRoute>,
    pub trait_impls: Vec<TraitImpl>,
    /// every `impl` block
    pub impl_blocks: Vec<Range>,
    /// every `loop` and `while` expression (a `while` with its condition)
    pub loops: Vec<Range>,
    /// `Duration::from_secs(600)` and the like with a literal amount: the expression and its
    /// length in milliseconds
    pub durations: Vec<(Range, u64)>,
    /// modules declared `#[cfg(test)] mod name;` at the top of the file, whose code is in another
    /// file: the name and the `#[path]` it gives
    pub test_mods: Vec<(String, Option<String>)>,
    /// file-level inner `#![cfg(...)]` predicates
    pub file_cfgs: Vec<CfgExpr>,
    /// item/block ranges carrying `#[cfg(...)]` predicates (inline `mod`, `impl`, `trait`, `fn`, …)
    pub cfg_scopes: Vec<(Range, CfgExpr)>,
    /// every out-of-line `mod name;` declaration in the file
    pub out_of_line_mods: Vec<OutOfLineMod>,
    /// names a `use` brings in, with the path they stand for: `use uv::main as uv_main;` →
    /// `("uv_main", ["uv", "main"])`
    pub uses: Vec<(String, Vec<String>)>,
    /// module-level `pub use` re-exports with target reference positions
    pub reexports: Vec<Reexport>,
    /// every `use` item
    pub use_ranges: Vec<Range>,
    /// every item with type parameters (functions, `impl` blocks, types, traits), sorted by start
    pub generics: Vec<GenericOwner>,
    /// every `impl` block with its self type
    pub impls: Vec<ImplInfo>,
    /// every function's signature (also trait methods without a body)
    pub fn_sigs: Vec<FnSig>,
    /// every `?` on a call
    pub tries: Vec<Try>,
    /// every `const` and `static` item with an initializer expression
    pub consts: Vec<ConstItem>,
    /// every `struct`, `enum`, `union` and `type` alias
    pub type_items: Vec<TypeItem>,
    /// call arguments that are deferred closures or `async` blocks: `(call_at, arg_idx, body_range)`,
    /// sorted by `(call_at, arg_idx)`
    pub deferred_args: Vec<(Pos, usize, Range)>,
    /// simple `let lhs = rhs` or `let lhs = Wrap(rhs)` local bindings: `(lhs_pos, rhs_pos, wrap_pos)`
    pub local_aliases: Vec<(Pos, Pos, Option<Pos>)>,
    /// positions of single-ident locals directly awaited (`fut.await`)
    pub local_awaits: Vec<Pos>,
    /// expected result type of a call from an enclosing `let x: T = …` annotation or function
    /// return type, sorted by call position
    pub call_expected_types: Vec<(Pos, TyRaw)>,
    /// local variable bindings (`let`, `if let`, `while let`, local assignment) for value flow
    pub locals: Vec<LocalBind>,
    /// struct field initializers and field assignments for value flow
    pub field_writes: Vec<FieldWrite>,
    pub field_types: Vec<(Pos, TyRaw)>,
    /// return and trailing block expressions inside functions: `(pos, shape)`
    pub returns: Vec<(Pos, Shape)>,
    /// formatting macro calls (`format!`, `println!`, `write!`, …), including nested inside macros
    pub format_macros: Vec<FormatMacro>,
    /// File include macro candidates, checked against the macro identity in SCIP.
    pub include_inputs: Vec<IncludeInput>,
    /// single-identifier `let` bindings with optional written type and full statement range
    pub local_lets: Vec<LocalLet>,
    /// lexical scope ranges (blocks, match arms, loops, closures, `if` expressions)
    pub lexical_scopes: Vec<Range>,
    /// 0-arg closures that construct and return a `std::process::Command`
    pub cmd_factories: Vec<CmdFactory>,
    /// ranges of closures assigned directly to `let` bindings (not invoked at definition site)
    pub let_closure_ranges: Vec<Range>,
    /// positions of `mut` identifier bindings (`let mut x`, `fn f(mut x)`, tuple/destructuring `mut`)
    pub mut_bindings: Vec<Pos>,
    /// AST facts for Rust callable reference, closure, and indirect call execution evidence
    pub callable: CallableSyntax,
}

/// Route attribute names (actix-web, also rocket and others; the SCIP symbol tells them apart).
const ROUTE_ATTRS: [&str; 9] = [
    "get", "post", "put", "delete", "patch", "head", "options", "trace", "connect",
];

impl Syntax {
    /// The item range of the function named at `at` when `outer`, the range the index gives, covers
    /// the whole `impl` block around it. rust-analyzer does that for methods an attribute macro
    /// rewrites (`#[async_trait]`, which tonic's service traits use).
    pub fn narrow(&self, at: Pos, outer: Range) -> Option<Range> {
        let i = self.fn_items.partition_point(|(p, _)| *p < at);
        let &(_, item) = self.fn_items.get(i).filter(|(p, _)| *p == at)?;
        let covers_impl = self.impl_ranges.find(item.start, |i| {
            let b = self.impl_blocks[i];
            item.end <= b.end && outer.start <= b.start && b.end <= outer.end
        });
        (covers_impl.is_some() && item != outer).then_some(item)
    }

    pub(crate) fn fn_sig_at(&self, at: Pos) -> Option<&FnSig> {
        let i = self.fn_sigs.partition_point(|s| s.at < at);
        self.fn_sigs.get(i).filter(|s| s.at == at)
    }

    /// Whether a function item is named at this position.
    pub fn is_fn_at(&self, at: Pos) -> bool {
        self.fn_items.binary_search_by_key(&at, |(p, _)| *p).is_ok()
    }

    /// Conjunction of file-level cfg and every enclosing item/module/impl scope.
    pub fn cfgs_at(&self, at: Pos) -> Vec<CfgExpr> {
        let mut out = self.file_cfgs.clone();
        out.extend(
            self.cfg_ranges
                .matches(at)
                .into_iter()
                .map(|i| self.cfg_scopes[i].1.clone()),
        );
        out
    }

    pub(crate) fn cfg_active_at(&self, at: Pos, ctx: &cfg::CfgContext<'_>) -> bool {
        let inactive = |pred: &CfgExpr| pred.eval(ctx) == cfg::Tri::False;
        !self.file_cfgs.iter().any(inactive)
            && self
                .cfg_ranges
                .find(at, |i| inactive(&self.cfg_scopes[i].1))
                .is_none()
    }

    /// Lets go of the room the lists grew into past their length: every parsed file is kept
    /// until the extraction ends.
    fn shrink(&mut self) {
        let Syntax {
            calls,
            conds,
            arms,
            variants,
            clap_types,
            serde_fns,
            exports,
            strings,
            abouts,
            builders,
            sub_ifs,
            signatures,
            fn_items,
            cfg_functions,
            attr_routes,
            trait_impls,
            impl_blocks,
            loops,
            durations,
            test_mods,
            file_cfgs,
            cfg_scopes,
            out_of_line_mods,
            uses,
            reexports,
            use_ranges,
            generics,
            impls,
            fn_sigs,
            tries,
            consts,
            type_items,
            deferred_args,
            local_aliases,
            local_awaits,
            call_expected_types,
            locals,
            field_writes,
            field_types,
            returns,
            format_macros,
            include_inputs,
            local_lets,
            lexical_scopes,
            cmd_factories,
            let_closure_ranges,
            mut_bindings,
            callable,
            ..
        } = self;
        calls.shrink_to_fit();
        conds.shrink_to_fit();
        arms.shrink_to_fit();
        variants.shrink_to_fit();
        clap_types.shrink_to_fit();
        serde_fns.shrink_to_fit();
        exports.shrink_to_fit();
        strings.shrink_to_fit();
        abouts.shrink_to_fit();
        builders.shrink_to_fit();
        sub_ifs.shrink_to_fit();
        signatures.shrink_to_fit();
        fn_items.shrink_to_fit();
        cfg_functions.shrink_to_fit();
        attr_routes.shrink_to_fit();
        trait_impls.shrink_to_fit();
        impl_blocks.shrink_to_fit();
        loops.shrink_to_fit();
        durations.shrink_to_fit();
        test_mods.shrink_to_fit();
        file_cfgs.shrink_to_fit();
        cfg_scopes.shrink_to_fit();
        out_of_line_mods.shrink_to_fit();
        uses.shrink_to_fit();
        reexports.shrink_to_fit();
        use_ranges.shrink_to_fit();
        generics.shrink_to_fit();
        impls.shrink_to_fit();
        fn_sigs.shrink_to_fit();
        tries.shrink_to_fit();
        consts.shrink_to_fit();
        type_items.shrink_to_fit();
        deferred_args.shrink_to_fit();
        local_aliases.shrink_to_fit();
        local_awaits.shrink_to_fit();
        call_expected_types.shrink_to_fit();
        locals.shrink_to_fit();
        field_writes.shrink_to_fit();
        field_types.shrink_to_fit();
        returns.shrink_to_fit();
        format_macros.shrink_to_fit();
        include_inputs.shrink_to_fit();
        local_lets.shrink_to_fit();
        lexical_scopes.shrink_to_fit();
        cmd_factories.shrink_to_fit();
        let_closure_ranges.shrink_to_fit();
        mut_bindings.shrink_to_fit();
        callable.shrink();
    }
}

fn peel_parens(mut e: &syn::Expr) -> &syn::Expr {
    loop {
        match e {
            syn::Expr::Paren(p) => e = &p.expr,
            syn::Expr::Group(g) => e = &g.expr,
            _ => return e,
        }
    }
}

fn direct_closure_range(expr: &syn::Expr, range_of: &dyn Fn(Span) -> Range) -> Option<Range> {
    let mut cur = expr;
    loop {
        match cur {
            syn::Expr::Paren(p) => cur = &p.expr,
            syn::Expr::Group(g) => cur = &g.expr,
            syn::Expr::Reference(r) => cur = &r.expr,
            syn::Expr::Closure(c) => return Some(range_of(c.span())),
            _ => return None,
        }
    }
}

fn literal_str(e: &syn::Expr) -> Option<String> {
    match peel_parens(e) {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Reference(r) => literal_str(&r.expr),
        _ => None,
    }
}

fn literal_str_slice(e: &syn::Expr) -> Option<Vec<String>> {
    match peel_parens(e) {
        syn::Expr::Reference(r) => literal_str_slice(&r.expr),
        syn::Expr::Array(a) => a.elems.iter().map(literal_str).collect(),
        _ => None,
    }
}

fn apply_cmd_method(
    m: &syn::ExprMethodCall,
    args: &mut Vec<String>,
    method_ats: &mut Vec<(Pos, String)>,
    pos_of: &dyn Fn(Span) -> Pos,
) -> bool {
    let name = m.method.to_string();
    let at = pos_of(m.method.span());
    if matches!(name.as_str(), "arg" | "raw_arg") && m.args.len() == 1 {
        let Some(s) = literal_str(&m.args[0]) else {
            return false;
        };
        args.push(s);
        method_ats.push((at, name));
        true
    } else if name == "args" && m.args.len() == 1 {
        let Some(xs) = literal_str_slice(&m.args[0]) else {
            return false;
        };
        args.extend(xs);
        method_ats.push((at, name));
        true
    } else if matches!(
        name.as_str(),
        "env"
            | "envs"
            | "env_remove"
            | "env_clear"
            | "current_dir"
            | "stdin"
            | "stdout"
            | "stderr"
            | "uid"
            | "gid"
            | "groups"
            | "creation_flags"
    ) {
        method_ats.push((at, name));
        true
    } else {
        false
    }
}

fn apply_cmd_stmt(
    e: &syn::Expr,
    var: &str,
    args: &mut Vec<String>,
    method_ats: &mut Vec<(Pos, String)>,
    pos_of: &dyn Fn(Span) -> Pos,
) -> bool {
    let mut chain: Vec<&syn::ExprMethodCall> = Vec::new();
    let mut cur = peel_parens(e);
    while let syn::Expr::MethodCall(m) = cur {
        chain.push(m);
        cur = peel_parens(&m.receiver);
    }
    if chain.is_empty() || plain_ident(cur).as_deref() != Some(var) {
        return false;
    }
    for m in chain.into_iter().rev() {
        if !apply_cmd_method(m, args, method_ats, pos_of) {
            return false;
        }
    }
    true
}

/// A whole number written with literals only: `600`, `10 * 60`.
fn literal_number(e: &syn::Expr) -> Option<u64> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(i),
            ..
        }) => i.base10_parse().ok(),
        syn::Expr::Paren(p) => literal_number(&p.expr),
        syn::Expr::Group(g) => literal_number(&g.expr),
        syn::Expr::Binary(b) => {
            let (l, r) = (literal_number(&b.left)?, literal_number(&b.right)?);
            match b.op {
                syn::BinOp::Mul(_) => l.checked_mul(r),
                syn::BinOp::Add(_) => l.checked_add(r),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The length of `Duration::from_secs(n)` (also `from_millis`, `from_mins`, `from_hours` and
/// `Duration::new(s, ns)`) in milliseconds, when it is written with literals.
fn literal_duration(c: &syn::ExprCall) -> Option<u64> {
    let syn::Expr::Path(p) = &*c.func else {
        return None;
    };
    let segs = path_segments(&p.path);
    let [.., ty, f] = segs.as_slice() else {
        return None;
    };
    if ty != "Duration" {
        return None;
    }
    let args: Vec<u64> = c.args.iter().map(literal_number).collect::<Option<_>>()?;
    match (f.as_str(), args.as_slice()) {
        ("from_millis", [n]) => Some(*n),
        ("from_secs", [n]) => n.checked_mul(1_000),
        ("from_mins", [n]) => n.checked_mul(60_000),
        ("from_hours", [n]) => n.checked_mul(3_600_000),
        ("new", [s, ns]) if ns.is_multiple_of(1_000_000) => {
            s.checked_mul(1_000)?.checked_add(ns / 1_000_000)
        }
        _ => None,
    }
}

/// Longest condition label kept, in characters.
const LABEL_MAX: usize = 60;

struct Walker<'a> {
    lines: Vec<&'a str>,
    out: Syntax,
    /// the type of each `impl` block around the code being walked, innermost last
    self_types: Vec<String>,
    /// how many inline `mod x { … }` blocks are around the code being walked
    inline_mods: usize,
    /// enclosing inline `mod` names and optional `#[path]` attributes, outermost first
    inline_mod_stack: Vec<(String, Option<String>)>,
    /// enclosing `#[cfg(...)]` predicates around the current inline module/item
    inline_cfg_stack: Vec<CfgExpr>,
    module_gate: ModuleGate,
    /// how many closures and `async` blocks are around the code being walked, in this function
    closures: usize,
    /// [`Syntax::builders`] by where their `Command::new` is
    builder_at: HashMap<Pos, usize>,
    /// variables of this function that hold a builder command (`let mut app = Command::new(…)`),
    /// latest last
    builder_vars: Vec<(String, Pos)>,
    /// the `if` expressions that are the `else if` of a chain already read
    else_ifs: HashSet<Pos>,
    /// enclosing `{ ... }` blocks around the code being walked, innermost last
    blocks: Vec<Range>,
    /// return type of each enclosing function, innermost last
    fn_outputs: Vec<Option<TyRaw>>,
}

/// `Command::new(…)`, `clap::Command::new(…)`, `App::new(…)`, `SubCommand::with_name(…)`; not
/// `std::process::Command::new`
fn builder_new(c: &syn::ExprCall) -> bool {
    let syn::Expr::Path(p) = &*c.func else {
        return false;
    };
    let segs = path_segments(&p.path);
    let [.., t, f] = segs.as_slice() else {
        return false;
    };
    ((f == "new" && (t == "Command" || t == "App")) || (f == "with_name" && t == "SubCommand"))
        && !segs.iter().any(|s| s == "process")
}

/// The bottom of a method chain: `Command::new("a").about(…).arg(…)` → `Command::new("a")`
fn chain_base(mut e: &syn::Expr) -> &syn::Expr {
    loop {
        match e {
            syn::Expr::MethodCall(m) => e = &m.receiver,
            syn::Expr::Paren(p) => e = &p.expr,
            _ => return e,
        }
    }
}

fn lit_str(e: Option<&syn::Expr>) -> Option<String> {
    match e? {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        _ => None,
    }
}

/// A variable's name: `app`
fn plain_ident(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        _ => None,
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn clip(s: String) -> String {
    if s.chars().count() <= LABEL_MAX {
        return s;
    }
    let mut t: String = s.chars().take(LABEL_MAX - 1).collect();
    t.push('…');
    t
}

fn make_cond(range: Range, display: String, full: Option<String>) -> Cond {
    Cond {
        range,
        label: display,
        full,
    }
}

/// The name clap gives a variant: `GenProto` → `gen-proto`, `GenerateJSONSchema` →
/// `generate-json-schema` (a run of capitals is one word).
fn kebab(ident: &str) -> String {
    let chars: Vec<char> = ident.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let prev = i.checked_sub(1).map(|j| chars[j]);
            let next = chars.get(i + 1);
            let starts_word = prev.is_some_and(|p| {
                p.is_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_uppercase() && next.is_some_and(|n| n.is_lowercase()))
            });
            if starts_word && !out.ends_with('-') {
                out.push('-');
            }
            out.extend(c.to_lowercase());
        } else if c == '_' {
            out.push('-');
        } else {
            out.push(c);
        }
    }
    out.trim_matches('-').to_string()
}

/// A variant's name under `#[command(rename_all = "…")]` (clap's casing names, written any way:
/// `snake_case`, `SCREAMING_SNAKE_CASE`, `lower`, `verbatim`, …). Unknown styles give kebab-case,
/// clap's default.
fn renamed(ident: &str, style: Option<&str>) -> String {
    let norm: String = style
        .unwrap_or("kebab")
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect();
    let words: Vec<String> = kebab(ident).split('-').map(str::to_string).collect();
    let cap = |w: &String| {
        let mut c = w.chars();
        c.next()
            .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
    };
    match norm.trim_end_matches("case") {
        "snake" => words.join("_"),
        "screamingsnake" => words.join("_").to_uppercase(),
        "camel" => words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.clone() } else { cap(w) })
            .collect(),
        "pascal" => words.iter().map(cap).collect(),
        "lower" => ident.to_lowercase(),
        "upper" => ident.to_uppercase(),
        "verbatim" => ident.to_string(),
        _ => words.join("-"),
    }
}

/// The type a clap field holds: the last path segment, with `Box`, `Option`, `Arc` and `Rc`
/// taken off (`Option<Box<cli::SitesCmd>>` → `SitesCmd`).
fn held_type(t: &syn::Type) -> Option<String> {
    let syn::Type::Path(p) = t else {
        return None;
    };
    let last = p.path.segments.last()?;
    let name = last.ident.to_string();
    if matches!(name.as_str(), "Box" | "Option" | "Arc" | "Rc")
        && let syn::PathArguments::AngleBracketed(a) = &last.arguments
        && let Some(syn::GenericArgument::Type(inner)) = a.args.first()
    {
        return held_type(inner);
    }
    Some(name)
}

/// `#[command(…)]` or `#[clap(…)]`
fn clap_attr(a: &syn::Attribute) -> bool {
    attr_is(a, "command") || attr_is(a, "clap")
}

fn path_segments(p: &syn::Path) -> Vec<String> {
    p.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// Every `use` name with the path it stands for; a glob (`use a::*`) brings no name.
fn use_names(t: &syn::UseTree, prefix: &mut Vec<String>, out: &mut Vec<(String, Vec<String>)>) {
    match t {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            use_names(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let mut full = prefix.clone();
            full.push(n.ident.to_string());
            out.push((n.ident.to_string(), full));
        }
        syn::UseTree::Rename(r) => {
            let mut full = prefix.clone();
            full.push(r.ident.to_string());
            out.push((r.rename.to_string(), full));
        }
        syn::UseTree::Group(g) => {
            for t in &g.items {
                use_names(t, prefix, out);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

/// A statement or arm body that is a call, under `?`, `.await`, `return` and parentheses. A
/// constructor (`Ok(…)`, `Self::Query(…)`) builds a value around its arguments: it is a call only
/// when one of them is (`Ok(run(x)?)`).
fn is_call(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Call(c) if is_constructor(&c.func) => c.args.iter().any(is_call),
        syn::Expr::Call(_) | syn::Expr::MethodCall(_) => true,
        syn::Expr::Try(t) => is_call(&t.expr),
        syn::Expr::Await(a) => is_call(&a.base),
        syn::Expr::Paren(p) => is_call(&p.expr),
        syn::Expr::Return(r) => r.expr.as_deref().is_some_and(is_call),
        _ => false,
    }
}

/// The call a statement's value hangs on when the statement is not a call itself: the scrutinee
/// of `match c.create(&req).await { Ok(d) => d, Err(e) => … }` and of
/// `if let Err(e) = c.assign(&key).await { … }` (the call whose error the statement handles).
fn scrutinee_call(e: &syn::Expr) -> Option<&syn::Expr> {
    match e {
        syn::Expr::Match(m) if is_call(&m.expr) => Some(&m.expr),
        syn::Expr::If(i) => match &*i.cond {
            syn::Expr::Let(l)
                if is_call(&l.expr)
                    && matches!(&*l.pat, syn::Pat::TupleStruct(t)
                        if t.path.segments.last().is_some_and(|s| s.ident == "Err")) =>
            {
                Some(&l.expr)
            }
            _ => None,
        },
        _ => None,
    }
}

/// `x`, `x.y`, `&x`, `x.f().g(…)?`: a name, or a method chain on one.
fn on_name(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Path(_) => true,
        syn::Expr::Field(f) => on_name(&f.base),
        syn::Expr::Reference(r) => on_name(&r.expr),
        syn::Expr::Paren(p) => on_name(&p.expr),
        syn::Expr::Try(t) => on_name(&t.expr),
        syn::Expr::MethodCall(m) => on_name(&m.receiver),
        _ => false,
    }
}

/// See [`ArmStmt::returns`].
fn returns_value(s: &syn::Stmt) -> bool {
    struct Returns(bool);
    impl<'ast> Visit<'ast> for Returns {
        fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
            let err = matches!(r.expr.as_deref(), Some(syn::Expr::Call(c))
                if matches!(&*c.func, syn::Expr::Path(p) if p.path.is_ident("Err")));
            if !err {
                self.0 = true;
            }
            visit::visit_expr_return(self, r);
        }
        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
        fn visit_expr_async(&mut self, _: &'ast syn::ExprAsync) {}
        fn visit_item(&mut self, _: &'ast syn::Item) {}
    }
    let mut v = Returns(false);
    v.visit_stmt(s);
    v.0
}

/// Where the names a call statement calls are written (see [`ArmStmt::heads`]).
fn call_heads(e: &syn::Expr, out: &mut Vec<Span>) {
    match e {
        syn::Expr::Call(c) => {
            if let syn::Expr::Path(p) = &*c.func
                && let Some(s) = p.path.segments.last()
            {
                out.push(s.ident.span());
            }
            for a in &c.args {
                call_heads(a, out);
            }
        }
        syn::Expr::MethodCall(m) => {
            call_heads(&m.receiver, out);
            out.push(m.method.span());
            for a in &m.args {
                call_heads(a, out);
            }
        }
        syn::Expr::Try(t) => call_heads(&t.expr, out),
        syn::Expr::Await(a) => call_heads(&a.base, out),
        syn::Expr::Paren(p) => call_heads(&p.expr, out),
        syn::Expr::Reference(r) => call_heads(&r.expr, out),
        syn::Expr::Field(f) => call_heads(&f.base, out),
        syn::Expr::Return(r) => {
            if let Some(x) = &r.expr {
                call_heads(x, out);
            }
        }
        _ => {}
    }
}

/// The names a pattern binds (`x`, `ref mut y`, `v @ …`); a capitalized one is a constant.
fn pat_names(p: &syn::Pat) -> Vec<String> {
    struct Names(Vec<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
            let n = i.ident.to_string();
            if !n.starts_with(|c: char| c.is_ascii_uppercase()) {
                self.0.push(n);
            }
            visit::visit_pat_ident(self, i);
        }
    }
    let mut v = Names(Vec::new());
    v.visit_pat(p);
    v.0
}

/// Whether a pattern matches `None` (or `Option::None`).
fn is_none_pat(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::Ident(i) => i.subpat.is_none() && i.ident == "None",
        syn::Pat::Path(p) => {
            let segs = path_segments(&p.path);
            matches!(segs.as_slice(), [n] if n == "None")
                || matches!(segs.as_slice(), [.., o, n] if o == "Option" && n == "None")
        }
        syn::Pat::Reference(r) => is_none_pat(&r.pat),
        syn::Pat::Paren(p) => is_none_pat(&p.pat),
        syn::Pat::Or(o) => o.cases.iter().any(is_none_pat),
        _ => false,
    }
}

/// Whether a pattern wraps a value in `Some(…)` (or `Option::Some(…)`).
fn is_some_pat(p: &syn::Pat) -> bool {
    match p {
        syn::Pat::TupleStruct(t) => {
            let segs = path_segments(&t.path);
            t.elems.len() == 1
                && (matches!(segs.as_slice(), [w] if w == "Some")
                    || matches!(segs.as_slice(), [.., o, s] if o == "Option" && s == "Some"))
        }
        syn::Pat::Reference(r) => is_some_pat(&r.pat),
        syn::Pat::Paren(p) => is_some_pat(&p.pat),
        syn::Pat::Ident(i) => i.subpat.as_ref().is_some_and(|(_, sub)| is_some_pat(sub)),
        syn::Pat::Or(o) => o.cases.iter().any(is_some_pat),
        _ => false,
    }
}

/// Every identifier in some code, with the names a format string reads (`format!("{n} {key:?}")`).
fn idents(ts: TokenStream, out: &mut Vec<String>) {
    fn add(out: &mut Vec<String>, s: String) {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    for t in ts {
        match t {
            TokenTree::Group(g) => idents(g.stream(), out),
            TokenTree::Ident(i) => add(out, i.to_string()),
            TokenTree::Literal(l) => {
                let Some(s) = first_str(&TokenTree::Literal(l)) else {
                    continue;
                };
                for part in s.replace("{{", "").split('{').skip(1) {
                    let name: String = part
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty()
                        && !name.starts_with(|c: char| c.is_ascii_digit())
                        && part[name.len()..].starts_with(['}', ':'])
                    {
                        add(out, name);
                    }
                }
            }
            _ => {}
        }
    }
}

/// A path whose last segment is capitalized: a tuple struct or an enum variant.
fn is_constructor(f: &syn::Expr) -> bool {
    matches!(f, syn::Expr::Path(p) if p.path.segments.last().is_some_and(|s| {
        s.ident.to_string().starts_with(|c: char| c.is_ascii_uppercase())
    }))
}

/// Most alternatives kept for one pattern.
const ALTS_MAX: usize = 16;

/// Every pairing of one alternative from each part, the parts' paths joined in order.
fn product(parts: Vec<Vec<Vec<PatPath>>>) -> Vec<Vec<PatPath>> {
    let mut out: Vec<Vec<PatPath>> = vec![Vec::new()];
    for alts in parts {
        if alts.iter().all(Vec::is_empty) {
            continue;
        }
        let mut next = Vec::new();
        for a in &out {
            for b in &alts {
                if next.len() < ALTS_MAX {
                    next.push(a.iter().chain(b).cloned().collect());
                }
            }
        }
        out = next;
    }
    out
}

/// The type an expression names, for guessing what goes into a channel.
fn named_type(e: &syn::Expr) -> Option<String> {
    let upper = |s: &String| s.chars().next().is_some_and(char::is_uppercase);
    match e {
        syn::Expr::Struct(s) => {
            let segs = path_segments(&s.path);
            if segs.len() >= 2 && upper(&segs[segs.len() - 2]) && segs[segs.len() - 2] != "Self" {
                Some(segs[segs.len() - 2].clone())
            } else {
                segs.last().cloned()
            }
        }
        syn::Expr::Call(c) => match &*c.func {
            syn::Expr::Path(p) => {
                let segs = path_segments(&p.path);
                match segs.len() {
                    0 => None,
                    1 => segs.first().filter(|s| upper(s)).cloned(),
                    n => segs.get(n - 2).filter(|s| upper(s)).cloned(),
                }
            }
            _ => None,
        },
        syn::Expr::Path(p) => {
            let segs = path_segments(&p.path);
            (segs.len() >= 2)
                .then(|| segs[segs.len() - 2].clone())
                .filter(upper)
        }
        syn::Expr::Reference(r) => named_type(&r.expr),
        syn::Expr::Paren(p) => named_type(&p.expr),
        _ => None,
    }
}

/// The functions the `#[serde(...)]` attributes among `attrs` name: `skip_serializing_if`,
/// `serialize_with`, `deserialize_with`, `default = "…"`, and the `serialize` and `deserialize`
/// of `with = "module"`. Other keys, and values that are not strings, are passed over.
fn serde_fns(attrs: &[syn::Attribute], out: &mut Vec<SerdeFn>) {
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        // a malformed attribute only ends the reading of that attribute
        let _ = a.parse_nested_meta(|meta| {
            if meta.input.peek(syn::Token![=]) {
                let value: syn::Expr = meta.value()?.parse()?;
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = value
                else {
                    return Ok(());
                };
                let path = s.value().split_whitespace().collect::<String>();
                let Some(key) = meta.path.get_ident().map(ToString::to_string) else {
                    return Ok(());
                };
                match key.as_str() {
                    "skip_serializing_if" | "serialize_with" => {
                        out.push(SerdeFn {
                            key,
                            path,
                            ser: true,
                        });
                    }
                    "deserialize_with" | "default" => out.push(SerdeFn {
                        key,
                        path,
                        ser: false,
                    }),
                    "with" => {
                        out.push(SerdeFn {
                            key: key.clone(),
                            path: format!("{path}::serialize"),
                            ser: true,
                        });
                        out.push(SerdeFn {
                            key,
                            path: format!("{path}::deserialize"),
                            ser: false,
                        });
                    }
                    _ => {}
                }
            } else if meta.input.peek(syn::token::Paren) {
                // `rename(serialize = "a")`, `bound(…)`
                meta.parse_nested_meta(|inner| {
                    if inner.input.peek(syn::Token![=]) {
                        let _: syn::Expr = inner.value()?.parse()?;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        });
    }
}

/// Records field and variant delegation separately from callbacks used by the existing libTrait
/// marker. Custom serializers and skipped members do not delegate to the member's derived impl.
fn serde_item<'a>(
    attrs: &[syn::Attribute],
    variants: impl Iterator<Item = (&'a [syn::Attribute], &'a syn::Fields)>,
    out: &mut Vec<SerdeFn>,
) -> SerdeItem {
    let derives = [
        has_derive_deserialize(attrs),
        has_serde_derive(attrs, "Serialize"),
    ];
    let mut item = SerdeItem::default();
    serde_fns(attrs, out);
    let mut field_index = 0;
    let mut member = |attrs: &[syn::Attribute], parent: [bool; 2]| {
        let start = out.len();
        serde_fns(attrs, out);
        let mut delegates = parent;
        for (dir, (skip, custom)) in [
            ("skip_deserializing", "deserialize_with"),
            ("skip_serializing", "serialize_with"),
        ]
        .into_iter()
        .enumerate()
        {
            let skipped = attrs
                .iter()
                .filter(|a| attr_is(a, "serde"))
                .any(|a| has_flag(a, "skip") || has_flag(a, skip));
            if parent[dir] && !skipped {
                item.callbacks[dir].extend((start..out.len()).filter(|&i| {
                    let f = &out[i];
                    usize::from(f.ser) == dir && f.key != "default"
                }));
            }
            delegates[dir] &= !skipped
                && !out[start..]
                    .iter()
                    .any(|f| usize::from(f.ser) == dir && (f.key == custom || f.key == "with"));
        }
        delegates
    };
    for (variant, fields) in variants {
        let delegates = member(variant, derives);
        for field in fields {
            let directions = member(&field.attrs, delegates);
            for (keep, fields) in directions.into_iter().zip(&mut item.fields) {
                if keep {
                    fields.push(field_index);
                }
            }
            field_index += 1;
        }
    }
    item
}

/// Whether `attrs` derives `serde::Deserialize` (directly or under `#[cfg_attr(..., derive(...))]`).
fn has_derive_deserialize(attrs: &[syn::Attribute]) -> bool {
    has_serde_derive(attrs, "Deserialize")
}

fn has_serde_derive(attrs: &[syn::Attribute], name: &str) -> bool {
    let mut found = false;
    for attr in attrs {
        if attr.path().is_ident("derive") {
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.segments.last().is_some_and(|s| s.ident == name) {
                    found = true;
                }
                Ok(())
            });
        } else if attr.path().is_ident("cfg_attr") {
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("derive") {
                    let _ = meta.parse_nested_meta(|inner| {
                        if inner.path.segments.last().is_some_and(|s| s.ident == name) {
                            found = true;
                        }
                        Ok(())
                    });
                } else if meta.input.peek(syn::token::Paren) {
                    let content;
                    let _ = syn::parenthesized!(content in meta.input);
                    let _: TokenStream = content.parse()?;
                } else if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value()?.parse::<syn::Expr>();
                }
                Ok(())
            });
        }
        if found {
            return true;
        }
    }
    false
}

/// Container-level `#[serde(default)]` or `#[serde(default = "path")]` on a struct that derives
/// `Deserialize` (including under `#[cfg_attr(..., serde(...))]`).
fn serde_container_default(attrs: &[syn::Attribute]) -> Option<SerdeContainerDefault> {
    if !has_derive_deserialize(attrs) {
        return None;
    }
    fn parse_serde_meta(
        meta: syn::meta::ParseNestedMeta<'_>,
        out: &mut Option<SerdeContainerDefault>,
    ) -> syn::Result<()> {
        if meta.path.is_ident("default") {
            if meta.input.peek(syn::Token![=]) {
                let value: syn::Expr = meta.value()?.parse()?;
                if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = value
                {
                    let path = s.value().split_whitespace().collect::<String>();
                    if !path.is_empty() {
                        *out = Some(SerdeContainerDefault::Fn(path));
                    }
                }
            } else if out.is_none() {
                *out = Some(SerdeContainerDefault::Trait);
            }
        } else if meta.input.peek(syn::Token![=]) {
            let _: syn::Expr = meta.value()?.parse()?;
        } else if meta.input.peek(syn::token::Paren) {
            let content;
            let _ = syn::parenthesized!(content in meta.input);
            let _: TokenStream = content.parse()?;
        }
        Ok(())
    }

    let mut out = None;
    for a in attrs {
        if a.path().is_ident("serde") {
            let _ = a.parse_nested_meta(|meta| parse_serde_meta(meta, &mut out));
        } else if a.path().is_ident("cfg_attr") {
            let _ = a.parse_nested_meta(|meta| {
                if meta.path.is_ident("serde") {
                    let _ = meta.parse_nested_meta(|inner| parse_serde_meta(inner, &mut out));
                } else if meta.input.peek(syn::token::Paren) {
                    let content;
                    let _ = syn::parenthesized!(content in meta.input);
                    let _: TokenStream = content.parse()?;
                } else if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value()?.parse::<syn::Expr>();
                }
                Ok(())
            });
        }
    }
    out
}

/// Field-level `#[serde(default = "path")]` named callbacks on a `#[derive(Deserialize)]` struct
/// or enum (including under `#[cfg_attr(..., serde(...))]`). Bare field-level `#[serde(default)]`
/// without a path is intentionally excluded.
fn serde_field_defaults<'a>(
    item_attrs: &[syn::Attribute],
    fields: impl Iterator<Item = &'a syn::Field>,
) -> Vec<String> {
    if !has_derive_deserialize(item_attrs) {
        return Vec::new();
    }
    fn parse_field_serde_meta(
        meta: syn::meta::ParseNestedMeta<'_>,
        out: &mut Vec<String>,
    ) -> syn::Result<()> {
        if meta.path.is_ident("default") {
            if meta.input.peek(syn::Token![=]) {
                let value: syn::Expr = meta.value()?.parse()?;
                if let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = value
                {
                    let path = s.value().split_whitespace().collect::<String>();
                    if !path.is_empty() && !out.contains(&path) {
                        out.push(path);
                    }
                }
            }
        } else if meta.input.peek(syn::Token![=]) {
            let _: syn::Expr = meta.value()?.parse()?;
        } else if meta.input.peek(syn::token::Paren) {
            let content;
            let _ = syn::parenthesized!(content in meta.input);
            let _: TokenStream = content.parse()?;
        }
        Ok(())
    }

    let mut out = Vec::new();
    for f in fields {
        for a in &f.attrs {
            if a.path().is_ident("serde") {
                let _ = a.parse_nested_meta(|meta| parse_field_serde_meta(meta, &mut out));
            } else if a.path().is_ident("cfg_attr") {
                let _ = a.parse_nested_meta(|meta| {
                    if meta.path.is_ident("serde") {
                        let _ =
                            meta.parse_nested_meta(|inner| parse_field_serde_meta(inner, &mut out));
                    } else if meta.input.peek(syn::token::Paren) {
                        let content;
                        let _ = syn::parenthesized!(content in meta.input);
                        let _: TokenStream = content.parse()?;
                    } else if meta.input.peek(syn::Token![=]) {
                        let _ = meta.value()?.parse::<syn::Expr>();
                    }
                    Ok(())
                });
            }
        }
    }
    out
}

fn expression_macro(name: &str) -> bool {
    is_format_macro_name(name)
        || matches!(
            name,
            "assert"
                | "assert_eq"
                | "assert_ne"
                | "debug_assert"
                | "debug_assert_eq"
                | "debug_assert_ne"
                | "dbg"
                | "vec"
                | "matches"
                | "format_args"
        )
}

fn is_format_macro_name(name: &str) -> bool {
    matches!(
        name,
        "format"
            | "format_args"
            | "print"
            | "println"
            | "eprint"
            | "eprintln"
            | "write"
            | "writeln"
    ) || is_log_format_macro_name(name)
}

pub(crate) fn is_log_format_macro_name(name: &str) -> bool {
    matches!(name, "error" | "warn" | "info" | "debug" | "trace")
}

struct ParsedFmtMacro {
    fmt_str: String,
    args: Vec<(Option<String>, syn::Expr)>,
}

fn parse_format_macro_tokens(name: &str, tokens: TokenStream) -> Option<ParsedFmtMacro> {
    syn::custom_keyword!(target);

    let has_writer = matches!(name, "write" | "writeln");
    syn::parse::Parser::parse2(
        |input: syn::parse::ParseStream<'_>| -> syn::Result<ParsedFmtMacro> {
            if has_writer {
                let _: syn::Expr = input.parse()?;
                let _: syn::Token![,] = input.parse()?;
            } else if is_log_format_macro_name(name) && input.peek(target) {
                let _: target = input.parse()?;
                let _: syn::Token![:] = input.parse()?;
                let _: syn::Expr = input.parse()?;
                let _: syn::Token![,] = input.parse()?;
            }
            let fmt_lit: syn::LitStr = input.parse()?;
            let mut args = Vec::new();
            while !input.is_empty() {
                let _: syn::Token![,] = input.parse()?;
                if input.is_empty() {
                    break;
                }
                if input.peek(syn::Ident)
                    && input.peek2(syn::Token![=])
                    && !input.peek3(syn::Token![=])
                {
                    let ident: syn::Ident = input.parse()?;
                    let _: syn::Token![=] = input.parse()?;
                    let expr: syn::Expr = input.parse()?;
                    args.push((Some(ident.to_string()), expr));
                } else {
                    let expr: syn::Expr = input.parse()?;
                    args.push((None, expr));
                }
            }
            Ok(ParsedFmtMacro {
                fmt_str: fmt_lit.value(),
                args,
            })
        },
        tokens,
    )
    .ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultShape {
    Direct,
    Result,
    Option,
}

/// If `e` is a function call whose `Result<T, E>` return value reaches the outside through only
/// type-preserving `Result`/`Option` operations, returns the called function name's span and how
/// the outer type wraps `T`.
fn call_result_shape(e: &syn::Expr) -> Option<(Span, ResultShape)> {
    match e {
        syn::Expr::Paren(p) => call_result_shape(&p.expr),
        syn::Expr::Group(g) => call_result_shape(&g.expr),
        syn::Expr::Await(a) => call_result_shape(&a.base),
        syn::Expr::Try(t) => {
            let (span, shape) = call_result_shape(&t.expr)?;
            match shape {
                ResultShape::Result | ResultShape::Option => Some((span, ResultShape::Direct)),
                ResultShape::Direct => None,
            }
        }
        syn::Expr::Call(c) => {
            let syn::Expr::Path(p) = &*c.func else {
                return None;
            };
            let last = p.path.segments.last()?;
            let name = last.ident.to_string();
            if c.args.len() == 1
                && (name == "Ok" || name == "Some")
                && let Some((inner_span, ResultShape::Direct)) = call_result_shape(&c.args[0])
            {
                return Some((
                    inner_span,
                    if name == "Ok" {
                        ResultShape::Result
                    } else {
                        ResultShape::Option
                    },
                ));
            }
            Some((last.ident.span(), ResultShape::Result))
        }
        syn::Expr::MethodCall(m) => {
            let method = m.method.to_string();
            let (span, shape) = call_result_shape(&m.receiver)?;
            match (method.as_str(), shape) {
                (
                    "unwrap" | "expect" | "unwrap_or" | "unwrap_or_else" | "unwrap_or_default",
                    ResultShape::Result | ResultShape::Option,
                ) => Some((span, ResultShape::Direct)),
                (
                    "map_err" | "inspect" | "inspect_err" | "context" | "with_context" | "or_else",
                    ResultShape::Result,
                ) => Some((span, ResultShape::Result)),
                ("inspect" | "or_else", ResultShape::Option) => Some((span, ResultShape::Option)),
                ("ok", ResultShape::Result) => Some((span, ResultShape::Option)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn unwrap_expected_ty(ty: &TyRaw, shape: ResultShape) -> Option<TyRaw> {
    match shape {
        ResultShape::Direct => Some(ty.clone()),
        ResultShape::Result => match ty {
            TyRaw::Path { name, args, .. } if name == "Result" => args.first().cloned(),
            _ => None,
        },
        ResultShape::Option => match ty {
            TyRaw::Path { name, args, .. } if name == "Option" => args.first().cloned(),
            _ => None,
        },
    }
}

fn attr_is(a: &syn::Attribute, name: &str) -> bool {
    a.path().segments.last().is_some_and(|s| s.ident == name)
}

/// `name = "value"` (or `name = ident`, as `js_name` allows) inside an attribute's arguments.
fn attr_value(a: &syn::Attribute, key: &str) -> Option<String> {
    let syn::Meta::List(l) = &a.meta else {
        return None;
    };
    let toks: Vec<TokenTree> = l.tokens.clone().into_iter().collect();
    toks.windows(3).find_map(|w| match w {
        [TokenTree::Ident(k), TokenTree::Punct(p), v] if k == key && p.as_char() == '=' => {
            match v {
                TokenTree::Literal(v) => syn::parse_str::<syn::LitStr>(&v.to_string())
                    .ok()
                    .map(|s| s.value()),
                TokenTree::Ident(i) => Some(i.to_string()),
                _ => None,
            }
        }
        _ => None,
    })
}

/// Every `key = "value"` inside an attribute's arguments, in order.
fn attr_values(a: &syn::Attribute, key: &str) -> Vec<String> {
    let syn::Meta::List(l) = &a.meta else {
        return Vec::new();
    };
    let toks: Vec<TokenTree> = l.tokens.clone().into_iter().collect();
    toks.windows(3)
        .filter_map(|w| match w {
            [
                TokenTree::Ident(k),
                TokenTree::Punct(p),
                TokenTree::Literal(v),
            ] if k == key && p.as_char() == '=' => syn::parse_str::<syn::LitStr>(&v.to_string())
                .ok()
                .map(|s| s.value()),
            _ => None,
        })
        .collect()
}

fn has_flag(a: &syn::Attribute, flag: &str) -> bool {
    let syn::Meta::List(l) = &a.meta else {
        return false;
    };
    l.tokens
        .clone()
        .into_iter()
        .any(|t| matches!(t, TokenTree::Ident(i) if i == flag))
}

fn doc_of(attrs: &[syn::Attribute]) -> Option<String> {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|a| attr_is(a, "doc"))
        .filter_map(|a| match &a.meta {
            syn::Meta::NameValue(nv) => match &nv.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) => Some(s.value().trim().to_string()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    crate::source::first_sentence(&lines.join("\n"))
}

/// A type as written; `pos` turns a span into a position.
fn trait_bound(bound: &syn::TypeParamBound, pos: &dyn Fn(Span) -> Pos) -> Option<TraitBound> {
    let syn::TypeParamBound::Trait(t) = bound else {
        return None;
    };
    let segment = t.path.segments.last()?;
    Some(TraitBound {
        at: pos(segment.ident.span()),
        args: type_args(&segment.arguments, pos),
    })
}

fn ty_raw(t: &syn::Type, pos: &dyn Fn(Span) -> Pos) -> TyRaw {
    match t {
        syn::Type::Path(p) => {
            let segs = &p.path.segments;
            let (Some(first), Some(last)) = (segs.first(), segs.last()) else {
                return TyRaw::Other;
            };
            TyRaw::Path {
                first: first.ident.to_string(),
                name: last.ident.to_string(),
                segs: segs.len(),
                args: type_args(&last.arguments, pos),
                at: pos(last.ident.span()),
                qself: p.qself.is_some(),
            }
        }
        syn::Type::Reference(r) => TyRaw::Ref(Box::new(ty_raw(&r.elem, pos))),
        syn::Type::Ptr(r) => TyRaw::Ref(Box::new(ty_raw(&r.elem, pos))),
        syn::Type::Paren(p) => ty_raw(&p.elem, pos),
        syn::Type::Group(g) => ty_raw(&g.elem, pos),
        syn::Type::Tuple(t) => TyRaw::Tuple(t.elems.iter().map(|e| ty_raw(e, pos)).collect()),
        syn::Type::Slice(s) => TyRaw::Slice(Box::new(ty_raw(&s.elem, pos))),
        syn::Type::Array(a) => {
            let len = match &a.len {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(n),
                    ..
                }) => n.base10_parse::<usize>().ok(),
                _ => None,
            };
            TyRaw::Array(Box::new(ty_raw(&a.elem, pos)), len)
        }
        syn::Type::TraitObject(t) => TyRaw::Dyn(
            t.bounds
                .iter()
                .filter_map(|b| trait_bound(b, pos))
                .collect(),
        ),
        syn::Type::ImplTrait(i) => TyRaw::Impl(pos(i.impl_token.span)),
        _ => TyRaw::Other,
    }
}

/// The type arguments in `<…>` (lifetimes, constants and `Item = T` bindings left out).
fn type_args(a: &syn::PathArguments, pos: &dyn Fn(Span) -> Pos) -> Vec<TyRaw> {
    match a {
        syn::PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|g| match g {
                syn::GenericArgument::Type(t) => Some(ty_raw(t, pos)),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A type in the text rust-analyzer writes in a signature (`IdData<Arc<TaskStats, Global>>`).
/// Positions in it mean nothing.
pub fn parse_type(text: &str) -> Option<TyRaw> {
    thread_local! {
        // the same few signature types come back again and again; the answer depends on the text
        // alone (and each parse would keep a copy of the text in proc-macro2's span table)
        static SEEN: std::cell::RefCell<HashMap<String, Option<TyRaw>>> =
            std::cell::RefCell::new(HashMap::new());
    }
    if let Some(t) = SEEN.with(|s| s.borrow().get(text).cloned()) {
        return t;
    }
    let t = syn::parse_str::<syn::Type>(text)
        .ok()
        .map(|t| ty_raw(&t, &|_| Pos { line: 0, col: 0 }));
    SEEN.with(|s| s.borrow_mut().insert(text.to_string(), t.clone()));
    t
}

impl Walker<'_> {
    /// The builder command a `Command::new(…)` call makes (added on first sight).
    fn builder_node(&mut self, c: &syn::ExprCall) -> Pos {
        let at = self.pos(c.span().start());
        if !self.builder_at.contains_key(&at) {
            self.builder_at.insert(at, self.out.builders.len());
            self.out.builders.push(BuilderCmd {
                at,
                name: lit_str(c.args.first()),
                about: None,
                subs: Vec::new(),
            });
        }
        at
    }

    /// The builder command an expression stands for: a chain from `Command::new(…)` or a variable
    /// that holds one.
    fn builder_of(&mut self, e: &syn::Expr) -> Option<Pos> {
        match chain_base(e) {
            syn::Expr::Call(c) if builder_new(c) => Some(self.builder_node(c)),
            base => {
                let n = plain_ident(base)?;
                self.builder_vars
                    .iter()
                    .rev()
                    .find(|(v, _)| *v == n)
                    .map(|&(_, at)| at)
            }
        }
    }

    /// What `.subcommand(e)` adds.
    fn builder_sub(&mut self, e: &syn::Expr) -> Option<BuilderSub> {
        if let syn::Expr::Call(c) = chain_base(e)
            && !builder_new(c)
        {
            let syn::Expr::Path(p) = &*c.func else {
                return None;
            };
            let last = p.path.segments.last()?;
            return Some(BuilderSub::Call(self.pos(last.ident.span().start())));
        }
        self.builder_of(e).map(BuilderSub::Here)
    }

    /// What a method call adds to a builder command: `.subcommand`, `.subcommands`, `.name`,
    /// `.about`.
    fn builder_method(&mut self, e: &syn::ExprMethodCall) {
        match e.method.to_string().as_str() {
            "subcommand" | "subcommands" => {
                if let Some(parent) = self.builder_of(&e.receiver) {
                    let parsed: Vec<syn::Expr> = match e.args.first() {
                    Some(syn::Expr::Macro(m)) if e.method == "subcommands" => m
                        .mac
                        .parse_body_with(
                            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
                        )
                        .map(|p| p.into_iter().collect())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                    // the visitor does not walk a macro's body: `.name` and `.subcommand` there
                    for x in &parsed {
                        self.builder_chain(x);
                    }
                    let args: Vec<&syn::Expr> = match e.args.first() {
                        Some(syn::Expr::Array(a)) if e.method == "subcommands" => {
                            a.elems.iter().collect()
                        }
                        Some(syn::Expr::Macro(_)) if e.method == "subcommands" => {
                            parsed.iter().collect()
                        }
                        Some(a) => vec![a],
                        None => Vec::new(),
                    };
                    for a in args {
                        if let Some(s) = self.builder_sub(a) {
                            let k = self.builder_at[&parent];
                            if !self.out.builders[k].subs.contains(&s) {
                                self.out.builders[k].subs.push(s);
                            }
                        }
                    }
                }
            }
            m @ ("name" | "about") => {
                if let Some(v) = lit_str(e.args.first())
                    && let Some(at) = self.builder_of(&e.receiver)
                {
                    let b = &mut self.out.builders[self.builder_at[&at]];
                    if m == "name" {
                        b.name = Some(v);
                    } else {
                        b.about.get_or_insert_with(|| one_line(&v));
                    }
                }
            }
            _ => {}
        }
    }

    /// [`Walker::builder_method`] for every call of a chain and of the chains in its arguments.
    fn builder_chain(&mut self, e: &syn::Expr) {
        match e {
            syn::Expr::MethodCall(m) => {
                self.builder_method(m);
                self.builder_chain(&m.receiver);
                for a in &m.args {
                    self.builder_chain(a);
                }
            }
            syn::Expr::Paren(p) => self.builder_chain(&p.expr),
            _ => {}
        }
    }

    /// `if let Some(m) = x.subcommand_matches("name") { … } else if let …`: one arm per `if` of
    /// the chain
    fn sub_ifs(&mut self, e: &syn::ExprIf) {
        let start = self.pos(e.if_token.span.start());
        if self.else_ifs.contains(&start) {
            return;
        }
        let mut cur = e;
        loop {
            if let syn::Expr::Let(l) = &*cur.cond
                && let syn::Expr::MethodCall(m) = &*l.expr
                && m.method == "subcommand_matches"
                && let Some(name) = lit_str(m.args.first())
            {
                let stmts = &cur.then_branch.stmts;
                let n = stmts.len();
                let then = self.range(cur.then_branch.span());
                self.out.sub_ifs.push(Arm {
                    scrutinee: one_line(&self.text(l.expr.span())),
                    pat_str: Some(name),
                    alts: Vec::new(),
                    body: then,
                    range: Range {
                        start: self.pos(cur.if_token.span.start()),
                        end: then.end,
                    },
                    inline: n > 1,
                    match_at: start,
                    binds: pat_names(&l.pat),
                    stmts: if n > 1 {
                        stmts
                            .iter()
                            .enumerate()
                            .map(|(k, s)| self.arm_stmt(s, k + 1 == n))
                            .collect()
                    } else {
                        Vec::new()
                    },
                    pat_none: false,
                    pat_some: false,
                });
            }
            let Some((_, other)) = &cur.else_branch else {
                break;
            };
            let syn::Expr::If(next) = &**other else {
                break;
            };
            self.else_ifs.insert(self.pos(next.if_token.span.start()));
            cur = next;
        }
    }

    fn pat_path(&self, p: &syn::Path) -> PatPath {
        let mut segs = path_segments(p);
        // `Self::GenProto` inside `impl Command` names `Command::GenProto`
        if segs.len() > 1
            && segs[0] == "Self"
            && let Some(t) = self.self_types.last()
        {
            segs[0] = t.clone();
        }
        let at = p.segments.last().map_or(Pos { line: 0, col: 0 }, |s| {
            self.pos(s.ident.span().start())
        });
        PatPath { segs, at }
    }

    /// The paths a pattern names, one list per alternative (see [`Arm::alts`]). A pattern wrapped
    /// in `Some(…)` or `Ok(…)` gives the paths inside (`Some(Cmd::Gen)`, where the subcommand is
    /// optional).
    fn pat_alts(&self, p: &syn::Pat) -> Vec<Vec<PatPath>> {
        let parts = |head: Option<PatPath>, inner: Vec<&syn::Pat>| {
            let mut parts = vec![vec![head.into_iter().collect()]];
            parts.extend(inner.into_iter().map(|p| self.pat_alts(p)));
            product(parts)
        };
        match p {
            syn::Pat::Path(p) => vec![vec![self.pat_path(&p.path)]],
            syn::Pat::TupleStruct(t) => {
                let head = self.pat_path(&t.path);
                if let ([w], 1) = (head.segs.as_slice(), t.elems.len())
                    && (w == "Some" || w == "Ok")
                {
                    return self.pat_alts(&t.elems[0]);
                }
                parts(Some(head), t.elems.iter().collect())
            }
            syn::Pat::Struct(s) => parts(
                Some(self.pat_path(&s.path)),
                s.fields.iter().map(|f| &*f.pat).collect(),
            ),
            syn::Pat::Tuple(t) => parts(None, t.elems.iter().collect()),
            syn::Pat::Reference(r) => self.pat_alts(&r.pat),
            syn::Pat::Paren(p) => self.pat_alts(&p.pat),
            syn::Pat::Ident(i) => match &i.subpat {
                Some((_, sub)) => self.pat_alts(sub),
                None => vec![Vec::new()],
            },
            syn::Pat::Or(o) => {
                let mut out: Vec<Vec<PatPath>> = Vec::new();
                for c in &o.cases {
                    for a in self.pat_alts(c) {
                        if out.len() < ALTS_MAX {
                            out.push(a);
                        }
                    }
                }
                out
            }
            _ => vec![Vec::new()],
        }
    }

    fn arm_stmt(&self, s: &syn::Stmt, last: bool) -> ArmStmt {
        let mut heads = Vec::new();
        let mut uses = Vec::new();
        let mut shows = false;
        let kind = match s {
            syn::Stmt::Local(l) => {
                if let Some(init) = &l.init {
                    if is_call(&init.expr) {
                        call_heads(&init.expr, &mut heads);
                    } else if let Some(c) = scrutinee_call(&init.expr) {
                        call_heads(c, &mut heads);
                    }
                    shows = init.diverge.is_none()
                        && (matches!(&*init.expr, syn::Expr::Macro(_)) || on_name(&init.expr));
                    idents(init.expr.to_token_stream(), &mut uses);
                    if let Some((_, e)) = &init.diverge {
                        idents(e.to_token_stream(), &mut uses);
                    }
                }
                let names: Vec<String> = pat_names(&l.pat)
                    .into_iter()
                    .filter(|n| !n.starts_with('_'))
                    .collect();
                if names.is_empty() {
                    StmtKind::Dropped
                } else {
                    StmtKind::Let(names)
                }
            }
            syn::Stmt::Expr(e, semi) => {
                let value = matches!(e, syn::Expr::Return(_)) || (last && semi.is_none());
                if is_call(e) {
                    call_heads(e, &mut heads);
                } else if !value && let Some(c) = scrutinee_call(e) {
                    call_heads(c, &mut heads);
                }
                idents(e.to_token_stream(), &mut uses);
                if value {
                    StmtKind::Value
                } else {
                    StmtKind::Dropped
                }
            }
            syn::Stmt::Macro(m) => {
                idents(m.mac.tokens.clone(), &mut uses);
                StmtKind::Dropped
            }
            syn::Stmt::Item(_) => StmtKind::Dropped,
        };
        ArmStmt {
            range: self.range(s.span()),
            heads: heads.into_iter().map(|h| self.pos(h.start())).collect(),
            kind,
            uses,
            shows,
            returns: returns_value(s),
        }
    }

    fn record_expected_call(&mut self, expr: &syn::Expr, expected: &TyRaw) {
        if let Some((span, shape)) = call_result_shape(expr)
            && let Some(target) = unwrap_expected_ty(expected, shape)
            && !matches!(target, TyRaw::Other)
        {
            let at = self.pos(span.start());
            self.out.call_expected_types.push((at, target));
        }
    }

    fn visit_local_expected(&mut self, l: &syn::Local) {
        if let syn::Pat::Type(pt) = &l.pat
            && let Some(init) = &l.init
        {
            let ty = self.ty(&pt.ty);
            self.record_expected_call(&init.expr, &ty);
        }
    }

    fn visit_fn_tail_expected(&mut self, block: &syn::Block, ret: &Option<TyRaw>) {
        if let Some(ty) = ret
            && let Some(syn::Stmt::Expr(expr, None)) = block.stmts.last()
        {
            self.record_expected_call(expr, ty);
        }
    }

    fn pos(&self, lc: LineColumn) -> Pos {
        let line = lc.line.saturating_sub(1);
        let text = self.lines.get(line).copied().unwrap_or("");
        let col = text
            .char_indices()
            .nth(lc.column)
            .map_or(text.len(), |(b, _)| b);
        Pos {
            line: line as u32,
            col: col as u32,
        }
    }

    fn collect_reexports(&mut self, tree: &syn::UseTree, inline_mods: &[String]) {
        match tree {
            syn::UseTree::Path(p) => self.collect_reexports(&p.tree, inline_mods),
            syn::UseTree::Group(g) => {
                for item in &g.items {
                    self.collect_reexports(item, inline_mods);
                }
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                if name != "self" && name != "_" {
                    self.out.reexports.push(Reexport {
                        name,
                        target_at: self.pos(n.ident.span().start()),
                        inline_mods: inline_mods.to_vec(),
                    });
                }
            }
            syn::UseTree::Rename(r) => {
                let name = r.rename.to_string();
                if name != "_" && r.ident != "self" {
                    self.out.reexports.push(Reexport {
                        name,
                        target_at: self.pos(r.ident.span().start()),
                        inline_mods: inline_mods.to_vec(),
                    });
                }
            }
            syn::UseTree::Glob(_) => {}
        }
    }

    fn range(&self, s: Span) -> Range {
        Range {
            start: self.pos(s.start()),
            end: self.pos(s.end()),
        }
    }

    fn text(&self, s: Span) -> String {
        let r = self.range(s);
        let (a, b) = (r.start.line as usize, r.end.line as usize);
        if a >= self.lines.len() || b >= self.lines.len() {
            return String::new();
        }
        if a == b {
            let l = self.lines[a];
            return l
                .get(r.start.col as usize..r.end.col as usize)
                .unwrap_or("")
                .to_string();
        }
        let mut s = self.lines[a]
            .get(r.start.col as usize..)
            .unwrap_or("")
            .to_string();
        for l in &self.lines[a + 1..b] {
            s.push('\n');
            s.push_str(l);
        }
        s.push('\n');
        s.push_str(self.lines[b].get(..r.end.col as usize).unwrap_or(""));
        s
    }

    fn strings_in(&mut self, ts: TokenStream) {
        for t in ts {
            match t {
                TokenTree::Group(g) => self.strings_in(g.stream()),
                TokenTree::Literal(l) => {
                    if let Ok(s) = syn::parse_str::<syn::LitStr>(&l.to_string()) {
                        let at = self.pos(l.span().start());
                        self.out.strings.push((at, s.value()));
                    }
                }
                _ => {}
            }
        }
    }

    fn call(&mut self, name: &syn::Ident, whole: Span, args: Vec<&syn::Expr>) -> &mut Call {
        let at = self.pos(name.span().start());
        for (idx, arg) in args.iter().enumerate() {
            if let Some(body) = deferred_body(arg) {
                self.out.deferred_args.push((at, idx, self.range(body)));
            }
        }
        let arg_type = args.first().and_then(|e| named_type(e));
        let shapes = args.iter().map(|a| self.shape(a)).collect();
        let args = args.iter().map(|a| self.range(a.span())).collect();
        self.out.calls.push(Call {
            name: name.to_string(),
            at,
            range: self.range(whole),
            args,
            arg_type,
            method: false,
            recv: None,
            shapes,
            qual: None,
            turbofish: Vec::new(),
        });
        self.out.calls.last_mut().expect("just pushed")
    }

    /// A type as written (see [`TyRaw`]).
    fn ty(&self, t: &syn::Type) -> TyRaw {
        ty_raw(t, &|s| self.pos(s.start()))
    }

    fn type_args(&self, a: &syn::PathArguments) -> Vec<TyRaw> {
        type_args(a, &|s| self.pos(s.start()))
    }

    fn shape(&self, e: &syn::Expr) -> Shape {
        match e {
            syn::Expr::Path(p) if p.qself.is_none() => {
                let last = p.path.segments.last();
                match (p.path.segments.len(), last) {
                    (1, Some(s)) if s.arguments.is_none() => {
                        Shape::Local(self.pos(s.ident.span().start()))
                    }
                    (_, Some(s)) => Shape::Named(self.pos(s.ident.span().start())),
                    _ => Shape::Other,
                }
            }
            syn::Expr::Field(f) => {
                let at = match &f.member {
                    syn::Member::Named(i) => self.pos(i.span().start()),
                    syn::Member::Unnamed(i) => self.pos(i.span.start()),
                };
                Shape::Field(Box::new(self.shape(&f.base)), at)
            }
            syn::Expr::Reference(r) => Shape::Ref(Box::new(self.shape(&r.expr))),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                Shape::Deref(Box::new(self.shape(&u.expr)))
            }
            syn::Expr::Paren(p) => self.shape(&p.expr),
            syn::Expr::Group(g) => self.shape(&g.expr),
            syn::Expr::Try(t) => self.shape(&t.expr),
            syn::Expr::Await(a) => self.shape(&a.base),
            syn::Expr::Block(b) if b.label.is_none() && b.block.stmts.len() == 1 => {
                match b.block.stmts.first() {
                    Some(syn::Stmt::Expr(inner, None)) => self.shape(inner),
                    _ => Shape::Other,
                }
            }
            syn::Expr::Struct(s) if s.qself.is_none() => {
                s.path.segments.last().map_or(Shape::Other, |l| {
                    Shape::Named(self.pos(l.ident.span().start()))
                })
            }
            syn::Expr::Call(c) => match &*c.func {
                syn::Expr::Path(p) => p.path.segments.last().map_or(Shape::Other, |l| {
                    Shape::CallPath(
                        self.pos(l.ident.span().start()),
                        c.args.first().map(|a| Box::new(self.shape(a))),
                    )
                }),
                _ => Shape::Other,
            },
            syn::Expr::MethodCall(m) => Shape::MethodCall(
                Box::new(self.shape(&m.receiver)),
                m.method.to_string(),
                self.pos(m.method.span().start()),
            ),
            syn::Expr::Cast(c) => {
                Shape::Cast(Box::new(self.shape(&c.expr)), Box::new(self.ty(&c.ty)))
            }
            syn::Expr::Tuple(t) => Shape::Tuple(t.elems.iter().map(|x| self.shape(x)).collect()),
            syn::Expr::Closure(c) => Shape::Closure(self.pos(c.span().start())),
            _ => Shape::Other,
        }
    }

    fn callable_expr(&self, e: &syn::Expr) -> CallableExpr {
        match e {
            syn::Expr::Path(p) => {
                if p.qself.is_none()
                    && p.path.segments.len() == 1
                    && p.path.segments[0].arguments.is_none()
                {
                    CallableExpr::Local(self.pos(p.path.segments[0].ident.span().start()))
                } else if let Some(last) = p.path.segments.last() {
                    CallableExpr::Path(self.pos(last.ident.span().start()))
                } else {
                    CallableExpr::Other
                }
            }
            syn::Expr::Closure(c) => CallableExpr::Closure(self.pos(c.span().start())),
            syn::Expr::Paren(p) => self.callable_expr(&p.expr),
            syn::Expr::Group(g) => self.callable_expr(&g.expr),
            syn::Expr::Reference(r) => self.callable_expr(&r.expr),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                self.callable_expr(&u.expr)
            }
            syn::Expr::Try(t) => self.callable_expr(&t.expr),
            syn::Expr::Await(a) => self.callable_expr(&a.base),
            syn::Expr::Cast(c) => self.callable_expr(&c.expr),
            syn::Expr::Unsafe(u) => match u.block.stmts.last() {
                Some(syn::Stmt::Expr(inner, None)) => self.callable_expr(inner),
                _ => CallableExpr::Other,
            },
            syn::Expr::Block(b) => match b.block.stmts.last() {
                Some(syn::Stmt::Expr(inner, None)) => self.callable_expr(inner),
                _ => CallableExpr::Other,
            },
            syn::Expr::Call(c) => match peel_parens(&c.func) {
                syn::Expr::Path(p) => p.path.segments.last().map_or(CallableExpr::Other, |l| {
                    let args: Vec<CallableExpr> =
                        c.args.iter().map(|a| self.callable_expr(a)).collect();
                    if args.iter().all(|a| *a == CallableExpr::Other) {
                        CallableExpr::Other
                    } else {
                        CallableExpr::Call {
                            at: self.pos(l.ident.span().start()),
                            args,
                        }
                    }
                }),
                _ => CallableExpr::Other,
            },
            syn::Expr::MethodCall(m) => {
                let recv = self.callable_expr(&m.receiver);
                if recv == CallableExpr::Other {
                    CallableExpr::Other
                } else {
                    CallableExpr::MethodCall {
                        recv: Box::new(recv),
                        name: m.method.to_string(),
                        at: self.pos(m.method.span().start()),
                    }
                }
            }
            syn::Expr::Struct(s) => {
                let fields: Vec<(String, CallableExpr)> = s
                    .fields
                    .iter()
                    .filter_map(|fv| {
                        let val = self.callable_expr(&fv.expr);
                        if val == CallableExpr::Other {
                            return None;
                        }
                        let name = match &fv.member {
                            syn::Member::Named(i) => i.to_string(),
                            syn::Member::Unnamed(i) => i.index.to_string(),
                        };
                        Some((name, val))
                    })
                    .collect();
                if fields.is_empty() {
                    CallableExpr::Other
                } else {
                    CallableExpr::Struct(fields)
                }
            }
            syn::Expr::Field(f) => {
                let base = self.callable_expr(&f.base);
                let (name, field_at) = match &f.member {
                    syn::Member::Named(i) => (i.to_string(), self.pos(i.span().start())),
                    syn::Member::Unnamed(i) => (i.index.to_string(), self.pos(i.span().start())),
                };
                CallableExpr::Field(Box::new(base), name, field_at)
            }
            syn::Expr::Index(ix) if !matches!(&*ix.index, syn::Expr::Range(_)) => {
                let base = self.callable_expr(&ix.expr);
                if base == CallableExpr::Other {
                    CallableExpr::Other
                } else {
                    CallableExpr::Index(Box::new(base))
                }
            }
            syn::Expr::Tuple(t) => {
                let elems: Vec<CallableExpr> =
                    t.elems.iter().map(|x| self.callable_expr(x)).collect();
                if elems.iter().all(|e| *e == CallableExpr::Other) {
                    CallableExpr::Other
                } else {
                    CallableExpr::Tuple(elems)
                }
            }
            syn::Expr::Array(a) => {
                let elems: Vec<CallableExpr> = a
                    .elems
                    .iter()
                    .map(|x| self.callable_expr(x))
                    .filter(|x| *x != CallableExpr::Other)
                    .collect();
                match elems.len() {
                    0 => CallableExpr::Other,
                    1 => elems.into_iter().next().expect("one"),
                    _ => CallableExpr::AnyOf(elems),
                }
            }
            syn::Expr::Repeat(r) => self.callable_expr(&r.expr),
            syn::Expr::If(i) => {
                let mut opts = Vec::new();
                if let Some(syn::Stmt::Expr(inner, None)) = i.then_branch.stmts.last() {
                    let c = self.callable_expr(inner);
                    if c != CallableExpr::Other {
                        opts.push(c);
                    }
                }
                if let Some((_, else_expr)) = &i.else_branch {
                    let c = self.callable_expr(else_expr);
                    if c != CallableExpr::Other {
                        opts.push(c);
                    }
                }
                match opts.len() {
                    0 => CallableExpr::Other,
                    1 => opts.into_iter().next().expect("one"),
                    _ => CallableExpr::AnyOf(opts),
                }
            }
            syn::Expr::Match(m) => {
                let opts: Vec<CallableExpr> = m
                    .arms
                    .iter()
                    .map(|a| self.callable_expr(&a.body))
                    .filter(|c| *c != CallableExpr::Other)
                    .collect();
                match opts.len() {
                    0 => CallableExpr::Other,
                    1 => opts.into_iter().next().expect("one"),
                    _ => CallableExpr::AnyOf(opts),
                }
            }
            _ => CallableExpr::Other,
        }
    }

    fn callable_bind_pat(&self, pat: &syn::Pat) -> Option<BindPat> {
        match pat {
            syn::Pat::Type(t) => self.callable_bind_pat(&t.pat),
            syn::Pat::Reference(r) => self.callable_bind_pat(&r.pat),
            syn::Pat::Paren(p) => self.callable_bind_pat(&p.pat),
            syn::Pat::TupleStruct(ts) if ts.elems.len() == 1 => {
                self.callable_bind_pat(ts.elems.first()?)
            }
            syn::Pat::Tuple(t) => {
                let elems: Vec<Option<Pos>> =
                    t.elems.iter().map(|p| self.bind_pat_ident(p)).collect();
                elems
                    .iter()
                    .any(Option::is_some)
                    .then_some(BindPat::Tuple(elems))
            }
            _ => self.bind_pat_ident(pat).map(BindPat::Single),
        }
    }

    fn discarded_local_pat(&self, pat: &syn::Pat) -> Option<Option<Pos>> {
        match pat {
            syn::Pat::Wild(_) => Some(None),
            syn::Pat::Ident(i) if i.subpat.is_none() => {
                Some(Some(self.pos(i.ident.span().start())))
            }
            syn::Pat::Type(t) => self.discarded_local_pat(&t.pat),
            syn::Pat::Paren(p) => self.discarded_local_pat(&p.pat),
            _ => None,
        }
    }

    fn record_discarded_method_root(&mut self, expr: &syn::Expr, bind_ident: Option<Pos>) {
        if let syn::Expr::MethodCall(m) = peel_parens(expr) {
            self.out
                .callable
                .discarded_method_roots
                .push((self.pos(m.method.span().start()), bind_ident));
        }
    }

    fn record_call_args(
        &mut self,
        at: Pos,
        method: bool,
        recv: Option<&syn::Expr>,
        args: &[&syn::Expr],
    ) {
        let recv_expr = recv
            .map(|r| self.callable_expr(r))
            .filter(|e| *e != CallableExpr::Other);
        let arg_exprs: Vec<(usize, CallableExpr)> = args
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let ce = self.callable_expr(a);
                (ce != CallableExpr::Other).then_some((i, ce))
            })
            .collect();
        if recv_expr.is_some() || !arg_exprs.is_empty() {
            self.out.callable.call_args.push(CallArgs {
                at,
                method,
                recv: recv_expr,
                args: arg_exprs,
            });
        }
    }

    fn scan_macro_callables(
        &mut self,
        ts: TokenStream,
        enclosing_call: Option<Pos>,
        immediately_called: bool,
    ) {
        use proc_macro2::{Delimiter, Spacing};
        let trees: Vec<TokenTree> = ts.into_iter().collect();

        // If inside a call's parenthesized argument list, record bare path / cast / `Some(path)`
        // callback arguments (e.g. `assert!(items.iter().any(check))`).
        if let Some(callee_at) = enclosing_call {
            for arg in trees.split(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ',')) {
                if let Some(arg_pos) = self.macro_callback_arg_pos(arg) {
                    self.out
                        .callable
                        .macro_callback_refs
                        .push((callee_at, arg_pos));
                }
            }
        }

        let is_expr_start = |idx: usize| -> bool {
            if idx == 0 {
                return true;
            }
            match &trees[idx - 1] {
                TokenTree::Punct(p) => matches!(
                    p.as_char(),
                    ',' | '='
                        | ':'
                        | ';'
                        | '>'
                        | '&'
                        | '!'
                        | '+'
                        | '-'
                        | '*'
                        | '/'
                        | '%'
                        | '|'
                        | '^'
                ),
                TokenTree::Ident(id) => matches!(
                    id.to_string().as_str(),
                    "move" | "async" | "return" | "match" | "if" | "else" | "mut" | "ref" | "in"
                ),
                _ => false,
            }
        };

        let mut i = 0;
        while i < trees.len() {
            // Check for closure: `[async] [move] || body` or `[async] [move] |params| body`
            if is_expr_start(i) {
                let mut k = i;
                while let Some(TokenTree::Ident(id)) = trees.get(k) {
                    if id == "async" || id == "move" {
                        k += 1;
                    } else {
                        break;
                    }
                }
                if let Some(TokenTree::Punct(p1)) = trees.get(k)
                    && p1.as_char() == '|'
                {
                    let body_start = if let Some(TokenTree::Punct(p2)) = trees.get(k + 1)
                        && p2.as_char() == '|'
                    {
                        Some(k + 2)
                    } else {
                        // Scan for matching closing `|` of closure parameters.
                        let mut j = k + 1;
                        let mut angle = 0usize;
                        let mut found_end = None;
                        while j < trees.len() {
                            match &trees[j] {
                                TokenTree::Punct(p) if p.as_char() == '<' => angle += 1,
                                TokenTree::Punct(p) if p.as_char() == '>' => {
                                    angle = angle.saturating_sub(1);
                                }
                                TokenTree::Punct(p) if p.as_char() == ';' && angle == 0 => break,
                                TokenTree::Punct(p) if p.as_char() == '|' && angle == 0 => {
                                    found_end = Some(j + 1);
                                    break;
                                }
                                _ => {}
                            }
                            j += 1;
                        }
                        found_end
                    };
                    if let Some(mut bs) = body_start
                        && bs < trees.len()
                    {
                        // Skip optional `-> RetTy` before `{ ... }`
                        if let (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) =
                            (trees.get(bs), trees.get(bs + 1))
                            && a.as_char() == '-'
                            && a.spacing() == Spacing::Joint
                            && b.as_char() == '>'
                        {
                            let mut j = bs + 2;
                            while j < trees.len() {
                                if matches!(&trees[j], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
                                {
                                    bs = j;
                                    break;
                                }
                                j += 1;
                            }
                        }
                        let end_idx = if matches!(&trees[bs], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
                        {
                            bs
                        } else {
                            let mut j = bs;
                            while j + 1 < trees.len() {
                                if matches!(&trees[j + 1], TokenTree::Punct(p) if matches!(p.as_char(), ',' | ';'))
                                {
                                    break;
                                }
                                j += 1;
                            }
                            j
                        };
                        let range = Range {
                            start: self.pos(trees[i].span().start()),
                            end: self.pos(trees[end_idx].span().end()),
                        };
                        self.out.callable.macro_closures.push(MacroClosure {
                            range,
                            arg_of: enclosing_call,
                            immediately_called,
                        });
                        // Scan tokens of the closure body for direct calls / nested closures.
                        let body_stream: TokenStream =
                            trees[bs..=end_idx].iter().cloned().collect();
                        self.scan_macro_callables(body_stream, None, false);
                        i = end_idx + 1;
                        continue;
                    }
                }
            }

            // Direct call head: `ident(...)` or `ident::<...>(...)`
            if let TokenTree::Ident(ident) = &trees[i] {
                let prev_is_item_kw = i > 0
                    && matches!(
                        &trees[i - 1],
                        TokenTree::Ident(prev)
                            if matches!(
                                prev.to_string().as_str(),
                                "fn" | "struct" | "enum" | "trait" | "union" | "mod" | "type"
                            )
                    );
                if !prev_is_item_kw {
                    if let Some(TokenTree::Group(g)) = trees.get(i + 1)
                        && g.delimiter() == Delimiter::Parenthesis
                    {
                        let at = self.pos(ident.span().start());
                        self.out.callable.macro_call_heads.push(at);
                        self.scan_macro_callables(g.stream(), Some(at), false);
                        i += 2;
                        continue;
                    }
                    // Turbofish: `ident::<...>(...)`
                    if let (
                        Some(TokenTree::Punct(c1)),
                        Some(TokenTree::Punct(c2)),
                        Some(TokenTree::Punct(lt)),
                    ) = (trees.get(i + 1), trees.get(i + 2), trees.get(i + 3))
                        && c1.as_char() == ':'
                        && c1.spacing() == Spacing::Joint
                        && c2.as_char() == ':'
                        && lt.as_char() == '<'
                    {
                        let mut depth = 1usize;
                        let mut j = i + 4;
                        while j < trees.len() && depth > 0 {
                            if let TokenTree::Punct(p) = &trees[j] {
                                if p.as_char() == '<' {
                                    depth += 1;
                                } else if p.as_char() == '>' {
                                    depth -= 1;
                                }
                            }
                            j += 1;
                        }
                        if depth == 0
                            && let Some(TokenTree::Group(g)) = trees.get(j)
                            && g.delimiter() == Delimiter::Parenthesis
                        {
                            let at = self.pos(ident.span().start());
                            self.out.callable.macro_call_heads.push(at);
                            self.scan_macro_callables(g.stream(), Some(at), false);
                            i = j + 1;
                            continue;
                        }
                    }
                }
            }

            if let TokenTree::Group(g) = &trees[i] {
                let iife = g.delimiter() == Delimiter::Parenthesis
                    && matches!(
                        trees.get(i + 1),
                        Some(TokenTree::Group(next)) if next.delimiter() == Delimiter::Parenthesis
                    );
                self.scan_macro_callables(g.stream(), None, iife);
            }
            i += 1;
        }
    }

    fn macro_callback_arg_pos(&self, mut arg: &[TokenTree]) -> Option<Pos> {
        use proc_macro2::Delimiter;
        loop {
            // Strip leading `&` / `mut`
            if let Some(TokenTree::Punct(p)) = arg.first()
                && p.as_char() == '&'
            {
                arg = &arg[1..];
                if let Some(TokenTree::Ident(id)) = arg.first()
                    && id == "mut"
                {
                    arg = &arg[1..];
                }
                continue;
            }
            // Strip outer parens
            if arg.len() == 1
                && let TokenTree::Group(g) = &arg[0]
                && g.delimiter() == Delimiter::Parenthesis
            {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                return self.macro_callback_arg_pos(&inner);
            }
            // Strip `Some(inner)` / `Ok(inner)` / `black_box(inner)` wrapper
            if arg.len() == 2
                && let (TokenTree::Ident(id), TokenTree::Group(g)) = (&arg[0], &arg[1])
                && matches!(id.to_string().as_str(), "Some" | "Ok" | "black_box")
                && g.delimiter() == Delimiter::Parenthesis
            {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                return self.macro_callback_arg_pos(&inner);
            }
            break;
        }
        // Strip trailing `as ...` cast
        let path_part = match arg
            .iter()
            .position(|t| matches!(t, TokenTree::Ident(id) if id == "as"))
        {
            Some(as_idx) => &arg[..as_idx],
            None => arg,
        };
        if path_part.is_empty() {
            return None;
        }
        // Must be a pure path: `ident` or `a::b::ident` (no `(` call, no operators)
        let mut last_ident = None;
        let mut i = 0;
        while i < path_part.len() {
            match &path_part[i] {
                TokenTree::Ident(id) => {
                    last_ident = Some(self.pos(id.span().start()));
                    i += 1;
                }
                TokenTree::Punct(p1) if p1.as_char() == ':' => {
                    if let Some(TokenTree::Punct(p2)) = path_part.get(i + 1)
                        && p2.as_char() == ':'
                    {
                        i += 2;
                    } else {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        last_ident
    }

    fn fmt_expr(&self, e: &syn::Expr) -> FmtExpr {
        match e {
            syn::Expr::Paren(p) => self.fmt_expr(&p.expr),
            syn::Expr::Group(g) => self.fmt_expr(&g.expr),
            syn::Expr::Reference(r) => FmtExpr::Ref(Box::new(self.fmt_expr(&r.expr))),
            syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                FmtExpr::Deref(Box::new(self.fmt_expr(&u.expr)))
            }
            syn::Expr::Index(ix) if !matches!(&*ix.index, syn::Expr::Range(_)) => {
                FmtExpr::Index(Box::new(self.fmt_expr(&ix.expr)))
            }
            _ => {
                let s = self.shape(e);
                if s == Shape::Other {
                    FmtExpr::Other
                } else {
                    FmtExpr::Shape(s)
                }
            }
        }
    }

    fn record_macro(&mut self, name_ident: &syn::Ident, tokens: TokenStream, direct: bool) {
        let name = name_ident.to_string();
        if let Some(name) = match name.as_str() {
            "include_str" => Some("include_str"),
            "include_bytes" => Some("include_bytes"),
            _ => None,
        } {
            use syn::parse::Parser;
            let args = syn::punctuated::Punctuated::<syn::LitStr, syn::Token![,]>::parse_terminated;
            let path = args.parse2(tokens).ok().and_then(|literals| {
                let path = literals.first()?;
                (literals.len() == 1 && path.suffix().is_empty()).then(|| path.value())
            });
            self.out.include_inputs.push(IncludeInput {
                at: self.pos(name_ident.span().start()),
                name,
                path,
                direct,
            });
            return;
        }
        if !is_format_macro_name(&name) {
            return;
        }
        let Some(parsed) = parse_format_macro_tokens(&name, tokens) else {
            return;
        };
        let args = parsed
            .args
            .iter()
            .map(|(arg_name, expr)| FmtArg {
                name: arg_name.clone(),
                expr: self.fmt_expr(expr),
            })
            .collect();
        self.out.format_macros.push(FormatMacro {
            at: self.pos(name_ident.span().start()),
            name,
            fmt_str: parsed.fmt_str,
            args,
        });
    }

    fn scan_tokens_for_macros(&mut self, ts: TokenStream, evaluated: bool) {
        let trees: Vec<TokenTree> = ts.into_iter().collect();
        let mut i = 0;
        while i < trees.len() {
            if let Some(TokenTree::Ident(ident)) = trees.get(i)
                && let Some(TokenTree::Punct(p)) = trees.get(i + 1)
                && p.as_char() == '!'
                && let Some(TokenTree::Group(g)) = trees.get(i + 2)
            {
                let name = ident.to_string();
                if is_format_macro_name(&name)
                    || matches!(name.as_str(), "include_str" | "include_bytes")
                {
                    let syn_ident = syn::Ident::new(&name, ident.span());
                    self.record_macro(&syn_ident, g.stream(), evaluated);
                }
                self.scan_tokens_for_macros(g.stream(), evaluated && expression_macro(&name));
                i += 3;
                continue;
            }
            if let TokenTree::Group(g) = &trees[i] {
                self.scan_tokens_for_macros(g.stream(), evaluated);
            }
            i += 1;
        }
    }

    fn bind_pat_ident(&self, pat: &syn::Pat) -> Option<Pos> {
        match pat {
            syn::Pat::Ident(i) => Some(self.pos(i.ident.span().start())),
            syn::Pat::Type(t) => self.bind_pat_ident(&t.pat),
            syn::Pat::Reference(r) => self.bind_pat_ident(&r.pat),
            syn::Pat::Paren(p) => self.bind_pat_ident(&p.pat),
            syn::Pat::TupleStruct(ts) if ts.elems.len() == 1 => {
                self.bind_pat_ident(ts.elems.first()?)
            }
            _ => None,
        }
    }

    fn bind_pat(&self, pat: &syn::Pat) -> Option<BindPat> {
        match pat {
            syn::Pat::Type(t) => self.bind_pat(&t.pat),
            syn::Pat::Reference(r) => self.bind_pat(&r.pat),
            syn::Pat::Paren(p) => self.bind_pat(&p.pat),
            syn::Pat::Tuple(t) => {
                let elems: Vec<Option<Pos>> =
                    t.elems.iter().map(|p| self.bind_pat_ident(p)).collect();
                elems
                    .iter()
                    .any(Option::is_some)
                    .then_some(BindPat::Tuple(elems))
            }
            _ => self.bind_pat_ident(pat).map(BindPat::Single),
        }
    }

    fn record_let_cond(&mut self, cond: &syn::Expr) {
        match cond {
            syn::Expr::Let(el) => {
                if let Some(pat) = self.bind_pat(&el.pat) {
                    let init = self.shape(&el.expr);
                    self.out.locals.push(LocalBind { pat, init });
                }
                if let Some(pat) = self.callable_bind_pat(&el.pat) {
                    let init = self.callable_expr(&el.expr);
                    if init != CallableExpr::Other {
                        self.out.callable.binds.push(CallableBind { pat, init });
                    }
                }
            }
            syn::Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => {
                self.record_let_cond(&b.left);
                self.record_let_cond(&b.right);
            }
            syn::Expr::Paren(p) => self.record_let_cond(&p.expr),
            _ => {}
        }
    }

    fn record_block_tail(&mut self, block: &syn::Block) {
        if let Some(syn::Stmt::Expr(expr, None)) = block.stmts.last()
            && !matches!(expr, syn::Expr::Return(_))
        {
            let at = self.pos(expr.span().start());
            let sh = self.shape(expr);
            self.out.returns.push((at, sh));
            let ce = self.callable_expr(expr);
            if ce != CallableExpr::Other {
                self.out.callable.returns.push((at, ce));
            }
        }
    }

    /// Recognizes a strict straight-line 0-arg closure that builds and returns a `Command::new(exe)`
    /// with only verified literal `.arg(...)`/`.args([...])` and non-argv command statements.
    /// Any other statement, unknown side effect, dynamic arg, or execution inside the closure is
    /// rejected conservatively.
    fn cmd_factory_of(&self, e: &syn::ExprClosure) -> Option<CmdFactory> {
        if !e.inputs.is_empty() {
            return None;
        }
        let at = self.pos(e.span().start());
        let body = peel_parens(&e.body);
        if let syn::Expr::Block(b) = body {
            let stmts = &b.block.stmts;
            let (last_expr, prefix_stmts) = match stmts.last()? {
                syn::Stmt::Expr(ex, None) => (peel_parens(ex), &stmts[..stmts.len() - 1]),
                syn::Stmt::Expr(syn::Expr::Return(r), _) => {
                    (peel_parens(r.expr.as_deref()?), &stmts[..stmts.len() - 1])
                }
                _ => return None,
            };
            if prefix_stmts.is_empty() {
                return self.extract_cmd_chain(at, last_expr);
            }
            let var = plain_ident(last_expr)?;
            // First statement must bind `var = Command::new(exe)...`; every subsequent statement
            // before the returned `var` must be a plain whitelisted method call statement on `var`.
            let syn::Stmt::Local(first_local) = &prefix_stmts[0] else {
                return None;
            };
            let lhs = match &first_local.pat {
                syn::Pat::Ident(i) => Some(i.ident.to_string()),
                syn::Pat::Type(t) => match &*t.pat {
                    syn::Pat::Ident(i) => Some(i.ident.to_string()),
                    _ => None,
                },
                _ => None,
            };
            if lhs.as_deref() != Some(var.as_str()) {
                return None;
            }
            let init = first_local.init.as_ref()?;
            if init.diverge.is_some() {
                return None;
            }
            let mut cf = self.extract_cmd_chain(at, &init.expr)?;
            for stmt in &prefix_stmts[1..] {
                let syn::Stmt::Expr(ex, _) = stmt else {
                    return None;
                };
                if !apply_cmd_stmt(ex, &var, &mut cf.args, &mut cf.method_ats, &|s| {
                    self.pos(s.start())
                }) {
                    return None;
                }
            }
            return Some(cf);
        }
        self.extract_cmd_chain(at, body)
    }

    fn extract_cmd_chain(&self, at: Pos, expr: &syn::Expr) -> Option<CmdFactory> {
        let mut chain: Vec<&syn::ExprMethodCall> = Vec::new();
        let mut cur = peel_parens(expr);
        while let syn::Expr::MethodCall(m) = cur {
            chain.push(m);
            cur = peel_parens(&m.receiver);
        }
        let syn::Expr::Call(c) = cur else {
            return None;
        };
        if c.args.len() != 1 {
            return None;
        }
        let syn::Expr::Path(p) = &*c.func else {
            return None;
        };
        let last = p.path.segments.last()?;
        if last.ident != "new" {
            return None;
        }
        let cmd_new_at = self.pos(last.ident.span().start());
        let exe = self.shape(&c.args[0]);
        let mut args = Vec::new();
        let mut method_ats = Vec::new();
        for m in chain.into_iter().rev() {
            if !apply_cmd_method(m, &mut args, &mut method_ats, &|s| self.pos(s.start())) {
                return None;
            }
        }
        Some(CmdFactory {
            at,
            cmd_new_at,
            exe,
            args,
            method_ats,
        })
    }

    fn type_params(&self, g: &syn::Generics) -> Vec<(String, Pos)> {
        g.type_params()
            .map(|p| (p.ident.to_string(), self.pos(p.ident.span().start())))
            .collect()
    }

    fn generic_owner(&mut self, whole: Span, g: &syn::Generics) {
        let range = self.range(whole);
        let params = self.type_params(g);
        let const_params = g.const_params().map(|p| p.ident.to_string()).collect();
        let mut trait_bounds = Vec::new();
        let mut add_bounds = |name: String,
                              bounds: &syn::punctuated::Punctuated<
            syn::TypeParamBound,
            syn::Token![+],
        >| {
            trait_bounds.extend(bounds.iter().filter_map(|b| {
                trait_bound(b, &|s| self.pos(s.start())).map(|b| (name.clone(), b))
            }));
        };
        for p in g.type_params() {
            add_bounds(p.ident.to_string(), &p.bounds);
        }
        if let Some(clause) = &g.where_clause {
            for predicate in &clause.predicates {
                if let syn::WherePredicate::Type(t) = predicate
                    && let syn::Type::Path(p) = &t.bounded_ty
                    && let Some(ident) = p.path.get_ident()
                {
                    add_bounds(ident.to_string(), &t.bounds);
                }
            }
        }
        self.out.generics.push(GenericOwner {
            range,
            params,
            const_params,
            trait_bounds,
        });
    }

    fn fn_sig(&mut self, sig: &syn::Signature, body: Option<&syn::Block>) {
        let inputs = sig
            .inputs
            .iter()
            .map(|a| match a {
                syn::FnArg::Receiver(r) => FnInput {
                    at: Some(self.pos(r.self_token.span.start())),
                    ty: self.ty(&r.ty),
                    is_self: true,
                },
                syn::FnArg::Typed(t) => FnInput {
                    at: match &*t.pat {
                        syn::Pat::Ident(i) => Some(self.pos(i.ident.span().start())),
                        _ => None,
                    },
                    ty: self.ty(&t.ty),
                    is_self: false,
                },
            })
            .collect();
        let output = match &sig.output {
            syn::ReturnType::Default => None,
            syn::ReturnType::Type(_, t) => Some(self.ty(t)),
        };
        let generics = self.type_params(&sig.generics);
        let returned_param = body.and_then(|block| {
            let [syn::Stmt::Expr(expr, semi)] = &block.stmts[..] else { return None };
            let returned = match expr {
                syn::Expr::Return(ret) => ret.expr.as_deref()?,
                _ if semi.is_none() => expr,
                _ => return None,
            };
            let name = plain_ident(returned)?;
            sig.inputs.iter().position(|arg| match arg {
                syn::FnArg::Typed(t) => matches!(&*t.pat, syn::Pat::Ident(p) if p.subpat.is_none() && p.by_ref.is_none() && p.ident == name),
                syn::FnArg::Receiver(_) => name == "self",
            })
        });
        self.out.fn_sigs.push(FnSig {
            returned_param,
            at: self.pos(sig.ident.span().start()),
            inputs,
            output,
            generics,
        });
    }

    fn signature(&mut self, ident: &syn::Ident, sig: &syn::Signature) {
        let text = one_line(&self.text(sig.span()));
        self.out
            .signatures
            .push((self.pos(ident.span().start()), text));
    }

    fn fn_item(&mut self, ident: &syn::Ident, whole: Span) {
        let r = self.range(whole);
        self.out.fn_items.push((self.pos(ident.span().start()), r));
    }

    /// `#[get("/path")]` and `#[route("/path", method = "GET", method = "POST")]`.
    fn attr_route(&mut self, attrs: &[syn::Attribute], ident: &syn::Ident) {
        for a in attrs {
            let Some(last) = a.path().segments.last() else {
                continue;
            };
            let name = last.ident.to_string();
            let syn::Meta::List(l) = &a.meta else {
                continue;
            };
            let Some(TokenTree::Literal(lit)) = l.tokens.clone().into_iter().next() else {
                continue;
            };
            let Ok(path) = syn::parse_str::<syn::LitStr>(&lit.to_string()) else {
                continue;
            };
            let verbs = if name == "route" {
                attr_values(a, "method")
            } else if ROUTE_ATTRS.contains(&name.as_str()) {
                vec![name.to_uppercase()]
            } else {
                continue;
            };
            if verbs.is_empty() {
                continue;
            }
            self.out.attr_routes.push(AttrRoute {
                attr_at: self.pos(last.ident.span().start()),
                at: self.pos(ident.span().start()),
                verbs,
                path: path.value(),
            });
        }
    }

    /// `owner`: the type of a `#[wasm_bindgen] impl` block the function is in.
    fn exports(&mut self, attrs: &[syn::Attribute], ident: &syn::Ident, owner: Option<&str>) {
        let wasm = attrs.iter().find(|a| attr_is(a, "wasm_bindgen"));
        if wasm.is_some() || owner.is_some() {
            let name = wasm
                .and_then(|a| attr_value(a, "js_name"))
                .unwrap_or_else(|| ident.to_string());
            let label = match owner {
                Some(t) if wasm.is_some_and(|a| has_flag(a, "constructor")) => format!("new {t}"),
                Some(t) => format!("{t}.{name}"),
                None => name,
            };
            self.out.exports.push(Export {
                at: self.pos(ident.span().start()),
                label,
                verb: "WASM",
            });
        } else if attrs
            .iter()
            .any(|a| attr_is(a, "no_mangle") || (attr_is(a, "unsafe") && has_flag(a, "no_mangle")))
        {
            self.out.exports.push(Export {
                at: self.pos(ident.span().start()),
                label: ident.to_string(),
                verb: "C",
            });
        }
    }
    /// Parses `tokio::select!` / `futures::select!` branches (`biased;`, `else =>`, `complete =>`,
    /// `default =>`, `pat = future [, if guard] => body`) and visits their futures, guards and
    /// bodies so calls and conditions inside `select!` are extracted.
    fn visit_select(&mut self, m: &syn::Macro) -> bool {
        let Ok(arms) = parse_select_arms(m.tokens.clone()) else {
            return false;
        };
        for arm in arms {
            self.strings_in(arm.pat_tokens);
            let label = match (&arm.future, &arm.guard, &arm.fallback_kw) {
                (Some(fut), Some(guard), _) => format!(
                    "[select: {} if {}]",
                    one_line(&self.text(fut.span())),
                    one_line(&self.text(guard.span()))
                ),
                (Some(fut), None, _) => format!("[select: {}]", one_line(&self.text(fut.span()))),
                (None, _, Some(kw)) => format!("[select: {kw}]"),
                _ => "[select]".to_string(),
            };
            let body_range = self.range(arm.body.span());
            self.out.conds.push(make_cond(body_range, label, None));
            if let Some(fut) = &arm.future {
                self.visit_expr(fut);
            }
            if let Some(guard) = &arm.guard {
                self.visit_expr(guard);
            }
            self.visit_expr(&arm.body);
        }
        true
    }
}

struct SelectArm {
    pat_tokens: TokenStream,
    future: Option<syn::Expr>,
    guard: Option<syn::Expr>,
    fallback_kw: Option<String>,
    body: syn::Expr,
}

fn is_select_macro(m: &syn::Macro) -> bool {
    let segs = path_segments(&m.path);
    let Some(last) = segs.last() else {
        return false;
    };
    if !matches!(last.as_str(), "select" | "select_biased") {
        return false;
    }
    segs.len() == 1
        || segs
            .first()
            .is_some_and(|f| matches!(f.as_str(), "tokio" | "futures" | "futures_util"))
}

fn parse_select_body(input: syn::parse::ParseStream) -> syn::Result<syn::Expr> {
    let expr = if input.peek(syn::token::Brace) {
        syn::Expr::Block(input.parse()?)
    } else if input.peek(syn::Token![if]) {
        syn::Expr::If(input.parse()?)
    } else if input.peek(syn::Token![match]) {
        syn::Expr::Match(input.parse()?)
    } else if input.peek(syn::Token![loop]) {
        syn::Expr::Loop(input.parse()?)
    } else if input.peek(syn::Token![while]) {
        syn::Expr::While(input.parse()?)
    } else if input.peek(syn::Token![for]) {
        syn::Expr::ForLoop(input.parse()?)
    } else if input.peek(syn::Token![unsafe]) && input.peek2(syn::token::Brace) {
        syn::Expr::Unsafe(input.parse()?)
    } else if input.peek(syn::Token![async])
        && (input.peek2(syn::token::Brace) || input.peek2(syn::Token![move]))
    {
        syn::Expr::Async(input.parse()?)
    } else {
        input.parse()?
    };
    if input.peek(syn::Token![,]) {
        let _: syn::Token![,] = input.parse()?;
    }
    Ok(expr)
}

fn parse_select_arms(tokens: TokenStream) -> syn::Result<Vec<SelectArm>> {
    use syn::parse::Parser;
    let parser = |input: syn::parse::ParseStream| -> syn::Result<Vec<SelectArm>> {
        if input.peek(syn::Ident) && input.peek2(syn::Token![;]) {
            let kw: syn::Ident = input.parse()?;
            if kw != "biased" {
                return Err(syn::Error::new(kw.span(), "expected `biased;`"));
            }
            let _: syn::Token![;] = input.parse()?;
        }
        let mut arms = Vec::new();
        while !input.is_empty() {
            let _ = input.call(syn::Attribute::parse_outer)?;
            if input.peek(syn::Token![else]) && input.peek2(syn::Token![=>]) {
                let _: syn::Token![else] = input.parse()?;
                let _: syn::Token![=>] = input.parse()?;
                let body = parse_select_body(input)?;
                arms.push(SelectArm {
                    pat_tokens: TokenStream::new(),
                    future: None,
                    guard: None,
                    fallback_kw: Some("else".into()),
                    body,
                });
                continue;
            }
            if input.peek(syn::Ident) && input.peek2(syn::Token![=>]) {
                let kw: syn::Ident = input.parse()?;
                if kw != "complete" && kw != "default" {
                    return Err(syn::Error::new(kw.span(), "unexpected select branch"));
                }
                let _: syn::Token![=>] = input.parse()?;
                let body = parse_select_body(input)?;
                arms.push(SelectArm {
                    pat_tokens: TokenStream::new(),
                    future: None,
                    guard: None,
                    fallback_kw: Some(kw.to_string()),
                    body,
                });
                continue;
            }
            let pat = syn::Pat::parse_multi_with_leading_vert(input)?;
            let _: syn::Token![=] = input.parse()?;
            let future: syn::Expr = input.parse()?;
            let guard = if input.peek(syn::Token![,]) && input.peek2(syn::Token![if]) {
                let _: syn::Token![,] = input.parse()?;
                let _: syn::Token![if] = input.parse()?;
                Some(input.parse::<syn::Expr>()?)
            } else if input.peek(syn::Token![if]) {
                let _: syn::Token![if] = input.parse()?;
                Some(input.parse::<syn::Expr>()?)
            } else {
                if input.peek(syn::Token![,]) && input.peek2(syn::Token![=>]) {
                    let _: syn::Token![,] = input.parse()?;
                }
                None
            };
            let _: syn::Token![=>] = input.parse()?;
            let body = parse_select_body(input)?;
            arms.push(SelectArm {
                pat_tokens: pat.to_token_stream(),
                future: Some(future),
                guard,
                fallback_kw: None,
                body,
            });
        }
        Ok(arms)
    };
    parser.parse2(tokens)
}

impl<'ast> Visit<'ast> for Walker<'_> {
    fn visit_expr_unary(&mut self, e: &'ast syn::ExprUnary) {
        self.out
            .callable
            .operator_calls
            .push(self.pos(e.op.span().start()));
        visit::visit_expr_unary(self, e);
    }

    fn visit_expr_binary(&mut self, e: &'ast syn::ExprBinary) {
        if !matches!(e.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) {
            self.out
                .callable
                .operator_calls
                .push(self.pos(e.op.span().start()));
        }
        visit::visit_expr_binary(self, e);
    }

    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        let e_range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        let recv = self.shape(&e.receiver);
        let turbofish: Vec<TyRaw> = e
            .turbofish
            .iter()
            .flat_map(|t| t.args.iter())
            .filter_map(|g| match g {
                syn::GenericArgument::Type(t) => Some(self.ty(t)),
                _ => None,
            })
            .collect();
        let args_refs: Vec<&syn::Expr> = e.args.iter().collect();
        let c = self.call(&e.method, e.span(), args_refs.clone());
        let call_at = c.at;
        c.method = true;
        c.recv = Some(recv);
        c.turbofish = turbofish;
        self.record_call_args(call_at, true, Some(&e.receiver), &args_refs);
        self.builder_method(e);
        if e.method == "about"
            && let Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(about),
                ..
            })) = e.args.first()
        {
            // walk down the builder chain to Command::new("name")
            let mut r = &*e.receiver;
            while let syn::Expr::MethodCall(m) = r {
                r = &m.receiver;
            }
            if let syn::Expr::Call(c) = r
                && let syn::Expr::Path(p) = &*c.func
                && p.path.segments.last().is_some_and(|s| s.ident == "new")
                && let Some(syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(name),
                    ..
                })) = c.args.first()
            {
                self.out
                    .abouts
                    .push((name.value(), one_line(&about.value())));
            }
        }
        visit::visit_expr_method_call(self, e);
    }

    fn visit_expr_call(&mut self, e: &'ast syn::ExprCall) {
        let e_range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        if let Some(ms) = literal_duration(e) {
            let r = self.range(e.span());
            self.out.durations.push((r, ms));
        }
        let mut func = &*e.func;
        loop {
            match func {
                syn::Expr::Paren(p) => func = &p.expr,
                syn::Expr::Group(g) => func = &g.expr,
                _ => break,
            }
        }
        if let syn::Expr::Path(p) = func
            && let Some(last) = p.path.segments.last()
        {
            let ident = last.ident.clone();
            let n = p.path.segments.len();
            let qual = (n >= 2).then(|| {
                let q = &p.path.segments[n - 2];
                Box::new(Qual {
                    name: q.ident.to_string(),
                    at: self.pos(q.ident.span().start()),
                    args: self.type_args(&q.arguments),
                    qself: p.qself.as_ref().map(|q| self.ty(&q.ty)),
                })
            });
            let turbofish = self.type_args(&last.arguments);
            let args_refs: Vec<&syn::Expr> = e.args.iter().collect();
            let c = self.call(&ident, e.span(), args_refs.clone());
            let call_at = c.at;
            c.qual = qual;
            c.turbofish = turbofish;
            self.record_call_args(call_at, false, None, &args_refs);
        } else {
            let callee = self.callable_expr(func);
            if callee != CallableExpr::Other {
                self.out.callable.indirect_calls.push(IndirectCall {
                    at: self.pos(e.span().start()),
                    callee,
                });
            }
        }
        visit::visit_expr_call(self, e);
    }

    fn visit_expr_await(&mut self, e: &'ast syn::ExprAwait) {
        let mut base = &*e.base;
        loop {
            match base {
                syn::Expr::Paren(p) => base = &p.expr,
                syn::Expr::Group(g) => base = &g.expr,
                _ => break,
            }
        }
        if let syn::Expr::Path(p) = base
            && p.qself.is_none()
            && let Some(ident) = p.path.get_ident()
        {
            self.out.local_awaits.push(self.pos(ident.span().start()));
        }
        visit::visit_expr_await(self, e);
    }

    fn visit_expr_try(&mut self, e: &'ast syn::ExprTry) {
        let mut inner = &*e.expr;
        loop {
            match inner {
                syn::Expr::Await(a) => inner = &a.base,
                syn::Expr::Paren(p) => inner = &p.expr,
                _ => break,
            }
        }
        let call_at = match inner {
            syn::Expr::Call(c) => match &*c.func {
                syn::Expr::Path(p) => p.path.segments.last().map(|s| s.ident.span().start()),
                _ => None,
            },
            syn::Expr::MethodCall(m) => Some(m.method.span().start()),
            _ => None,
        };
        if let Some(lc) = call_at {
            let t = Try {
                at: self.pos(e.question_token.span.start()),
                call_at: self.pos(lc),
                nested: self.closures > 0,
            };
            self.out.tries.push(t);
        }
        visit::visit_expr_try(self, e);
    }

    fn visit_expr_closure(&mut self, e: &'ast syn::ExprClosure) {
        let range = self.range(e.span());
        self.out.lexical_scopes.push(range);
        self.out.callable.closures.push(ClosureInfo {
            at: self.pos(e.span().start()),
            range,
            body: self.range(e.body.span()),
            params: e
                .inputs
                .iter()
                .map(|pat| self.bind_pat_ident(pat))
                .collect(),
        });
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        if let Some(cf) = self.cmd_factory_of(e) {
            self.out.cmd_factories.push(cf);
        }
        self.closures += 1;
        visit::visit_expr_closure(self, e);
        self.closures -= 1;
    }

    fn visit_expr_async(&mut self, e: &'ast syn::ExprAsync) {
        let range = self.range(e.span());
        self.out.lexical_scopes.push(range);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.closures += 1;
        visit::visit_expr_async(self, e);
        self.closures -= 1;
    }

    fn visit_expr_block(&mut self, e: &'ast syn::ExprBlock) {
        let range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        visit::visit_expr_block(self, e);
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        let range = self.range(e.span());
        self.out.lexical_scopes.push(range);
        if let Some(pat) = self.callable_bind_pat(&e.pat) {
            let init = self.callable_expr(&e.expr);
            if init != CallableExpr::Other {
                self.out.callable.binds.push(CallableBind { pat, init });
            }
        }
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        visit::visit_expr_for_loop(self, e);
    }

    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        let r = self.range(e.span());
        self.out.loops.push(r);
        self.out.lexical_scopes.push(r);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((r, expr));
        }
        visit::visit_expr_loop(self, e);
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.record_let_cond(&e.cond);
        let r = self.range(e.span());
        self.out.loops.push(r);
        self.out.lexical_scopes.push(r);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((r, expr));
        }
        visit::visit_expr_while(self, e);
    }

    fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
        if i.mutability.is_some() {
            self.out.mut_bindings.push(self.pos(i.ident.span().start()));
        }
        visit::visit_pat_ident(self, i);
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        let l_range = self.range(l.span());
        for expr in cfg::from_syn_attrs(&l.attrs) {
            self.out.cfg_scopes.push((l_range, expr));
        }
        if let Some(init) = &l.init
            && let Some(pat) = self.bind_pat(&l.pat)
        {
            let sh = self.shape(&init.expr);
            self.out.locals.push(LocalBind { pat, init: sh });
        }
        if let Some(init) = &l.init
            && let Some(pat) = self.callable_bind_pat(&l.pat)
        {
            let ce = self.callable_expr(&init.expr);
            if ce != CallableExpr::Other {
                self.out.callable.binds.push(CallableBind { pat, init: ce });
            }
        }
        if let Some(init) = &l.init
            && init.diverge.is_none()
            && let Some(bind_ident) = self.discarded_local_pat(&l.pat)
        {
            self.record_discarded_method_root(&init.expr, bind_ident);
        }
        if let Some(init) = &l.init
            && let Some(cl_range) = direct_closure_range(&init.expr, &|s| self.range(s))
        {
            self.out.let_closure_ranges.push(cl_range);
        }
        self.visit_local_expected(l);
        let (ident, explicit_ty) = match &l.pat {
            syn::Pat::Ident(i) => (Some(&i.ident), None),
            syn::Pat::Type(t) => match &*t.pat {
                syn::Pat::Ident(i) => (Some(&i.ident), Some(self.ty(&t.ty))),
                _ => (None, None),
            },
            _ => (None, None),
        };
        if let Some(ident) = ident {
            self.out.local_lets.push(LocalLet {
                at: self.pos(ident.span().start()),
                ty: explicit_ty,
                range: l_range,
            });
        }
        if let (Some(ident), Some(init)) = (ident, &l.init) {
            if let Some(at) = self.builder_of(&init.expr) {
                self.builder_vars.push((ident.to_string(), at));
            }
            let lhs = self.pos(ident.span().start());
            match self.shape(&init.expr) {
                Shape::Local(rhs) => self.out.local_aliases.push((lhs, rhs, None)),
                Shape::CallPath(wrap, Some(inner)) => {
                    if let Shape::Local(rhs) = *inner {
                        self.out.local_aliases.push((lhs, rhs, Some(wrap)));
                    }
                }
                _ => {}
            }
        }
        visit::visit_local(self, l);
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        let at = field
            .ident
            .as_ref()
            .map_or_else(|| field.ty.span().start(), |ident| ident.span().start());
        self.out
            .field_types
            .push((self.pos(at), self.ty(&field.ty)));
        visit::visit_field(self, field);
    }

    fn visit_expr_struct(&mut self, s: &'ast syn::ExprStruct) {
        let (struct_at, struct_name) = if s.qself.is_none() {
            match s.path.segments.last() {
                Some(seg) => (
                    Some(self.pos(seg.ident.span().start())),
                    Some(seg.ident.to_string()),
                ),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        for fv in &s.fields {
            let (field_at, field_name) = match &fv.member {
                syn::Member::Named(i) => (self.pos(i.span().start()), i.to_string()),
                syn::Member::Unnamed(i) => (self.pos(i.span().start()), i.index.to_string()),
            };
            let value = self.shape(&fv.expr);
            let ce = self.callable_expr(&fv.expr);
            if ce != CallableExpr::Other {
                self.out.callable.field_writes.push(CallableFieldWrite {
                    field_at,
                    value: ce,
                });
            }
            self.out.field_writes.push(FieldWrite {
                field_at,
                struct_at,
                struct_name: struct_name.clone(),
                field_name,
                value,
            });
        }
        visit::visit_expr_struct(self, s);
    }

    fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
        if self.closures == 0
            && let Some(expr) = &r.expr
        {
            if let Some(Some(ret)) = self.fn_outputs.last().cloned() {
                self.record_expected_call(expr, &ret);
            }
            let at = self.pos(r.span().start());
            let sh = self.shape(expr);
            self.out.returns.push((at, sh));
            let ce = self.callable_expr(expr);
            if ce != CallableExpr::Other {
                self.out.callable.returns.push((at, ce));
            }
        }
        visit::visit_expr_return(self, r);
    }

    fn visit_expr_assign(&mut self, a: &'ast syn::ExprAssign) {
        let rhs = self.shape(&a.right);
        let rhs_callable = self.callable_expr(&a.right);
        match &*a.left {
            syn::Expr::Path(p)
                if p.qself.is_none()
                    && p.path.segments.len() == 1
                    && p.path.segments[0].arguments.is_none() =>
            {
                let at = self.pos(p.path.segments[0].ident.span().start());
                self.out.locals.push(LocalBind {
                    pat: BindPat::Single(at),
                    init: rhs,
                });
                if rhs_callable != CallableExpr::Other {
                    self.out.callable.binds.push(CallableBind {
                        pat: BindPat::Single(at),
                        init: rhs_callable,
                    });
                }
            }
            syn::Expr::Field(f) => {
                let (field_at, field_name) = match &f.member {
                    syn::Member::Named(i) => (self.pos(i.span().start()), i.to_string()),
                    syn::Member::Unnamed(i) => (self.pos(i.span().start()), i.index.to_string()),
                };
                if rhs_callable != CallableExpr::Other
                    && let syn::Expr::Path(base_p) = peel_parens(&f.base)
                    && base_p.qself.is_none()
                    && base_p.path.segments.len() == 1
                    && base_p.path.segments[0].arguments.is_none()
                {
                    self.out.callable.field_assigns.push(CallableFieldAssign {
                        base_at: self.pos(base_p.path.segments[0].ident.span().start()),
                        field_at,
                        field: field_name.clone(),
                        value: rhs_callable,
                    });
                }
                self.out.field_writes.push(FieldWrite {
                    field_at,
                    struct_at: None,
                    struct_name: None,
                    field_name,
                    value: rhs,
                });
            }
            _ => {}
        }
        if let Some(n) = plain_ident(&a.left)
            && let Some(at) = self.builder_of(&a.right)
        {
            self.builder_vars.push((n, at));
        }
        visit::visit_expr_assign(self, a);
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        let e_range = self.range(e.span());
        self.out.lexical_scopes.push(e_range);
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        self.record_let_cond(&e.cond);
        self.sub_ifs(e);
        let cond = one_line(&self.text(e.cond.span()));
        let then = self.range(e.then_branch.span());
        self.out
            .conds
            .push(make_cond(then, format!("[{cond}]"), None));
        if let Some((_, other)) = &e.else_branch
            && let syn::Expr::Block(b) = &**other
        {
            let r = self.range(b.span());
            self.out
                .conds
                .push(make_cond(r, format!("[{cond} 아님]"), None));
        }
        visit::visit_expr_if(self, e);
    }

    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        let e_range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((e_range, expr));
        }
        let scrutinee = one_line(&self.text(e.expr.span()));
        let scrutinee_callable = self.callable_expr(&e.expr);
        let match_at = self.pos(e.span().start());
        for arm in &e.arms {
            if scrutinee_callable != CallableExpr::Other
                && let Some(pat) = self.callable_bind_pat(&arm.pat)
            {
                self.out.callable.binds.push(CallableBind {
                    pat,
                    init: scrutinee_callable.clone(),
                });
            }
            let arm_range = self.range(arm.span());
            self.out.lexical_scopes.push(arm_range);
            for expr in cfg::from_syn_attrs(&arm.attrs) {
                self.out.cfg_scopes.push((arm_range, expr));
            }
            let mut pat = one_line(&self.text(arm.pat.span()));
            if let Some((_, g)) = &arm.guard {
                pat = format!("{pat} if {}", one_line(&self.text(g.span())));
            }
            let (label, full) = if scrutinee.chars().count() <= 24 {
                (format!("[{scrutinee} = {pat}]"), None)
            } else {
                (format!("[{pat}]"), Some(format!("[{scrutinee} = {pat}]")))
            };
            let body = self.range(arm.body.span());
            self.out.conds.push(make_cond(body, label, full));
            let pat_str = arm
                .pat
                .to_token_stream()
                .into_iter()
                .find_map(|t| first_str(&t));
            let alts = self.pat_alts(&arm.pat);
            let range = self.range(arm.span());
            let stmts = match &*arm.body {
                syn::Expr::Block(b) if b.block.stmts.len() > 1 => {
                    let n = b.block.stmts.len();
                    b.block
                        .stmts
                        .iter()
                        .enumerate()
                        .map(|(k, s)| self.arm_stmt(s, k + 1 == n))
                        .collect()
                }
                _ => Vec::new(),
            };
            let inline = match &*arm.body {
                syn::Expr::Closure(_) => true,
                syn::Expr::Block(b) => b.block.stmts.len() > 1,
                syn::Expr::Call(c) => {
                    matches!(&*c.func, syn::Expr::Closure(_))
                        || matches!(&*c.func, syn::Expr::Paren(p) if matches!(&*p.expr, syn::Expr::Closure(_)))
                }
                _ => false,
            };
            self.out.arms.push(Arm {
                scrutinee: scrutinee.clone(),
                pat_str,
                alts,
                body,
                range,
                inline,
                match_at,
                binds: pat_names(&arm.pat),
                stmts,
                pat_none: is_none_pat(&arm.pat),
                pat_some: is_some_pat(&arm.pat),
            });
        }
        visit::visit_expr_match(self, e);
    }

    fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
        let at = self.pos(l.span().start());
        self.out.strings.push((at, l.value()));
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if let Some(last) = m.path.segments.last() {
            self.record_macro(&last.ident, m.tokens.clone(), m.path.segments.len() == 1);
        }
        let evaluated = m
            .path
            .segments
            .last()
            .is_some_and(|s| expression_macro(&s.ident.to_string()));
        self.scan_tokens_for_macros(m.tokens.clone(), evaluated);
        if is_select_macro(m) && self.visit_select(m) {
            return;
        }
        if !m.path.is_ident("macro_rules") {
            self.scan_macro_callables(m.tokens.clone(), None, false);
        }
        self.strings_in(m.tokens.clone());
        visit::visit_macro(self, m);
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        let mod_cfgs = cfg::from_syn_attrs(&m.attrs);
        let path = m
            .attrs
            .iter()
            .find(|a| attr_is(a, "path"))
            .and_then(|a| match &a.meta {
                syn::Meta::NameValue(nv) => match &nv.value {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(s),
                        ..
                    }) => Some(s.value()),
                    _ => None,
                },
                _ => None,
            });
        let cfg_test = m.attrs.iter().any(|a| {
            attr_is(a, "cfg")
                && a.meta
                    .to_token_stream()
                    .to_string()
                    .split_whitespace()
                    .collect::<String>()
                    == "cfg(test)"
        });
        let gate = self.module_gate.max(if cfg_test {
            ModuleGate::Test
        } else if m.attrs.iter().any(|a| attr_is(a, "cfg")) {
            ModuleGate::Conditional
        } else {
            ModuleGate::Always
        });
        if m.content.is_none() {
            if cfg_test && self.inline_mods == 0 {
                self.out.test_mods.push((m.ident.to_string(), path.clone()));
            }
            let mut combined = self.inline_cfg_stack.clone();
            combined.extend(mod_cfgs);
            self.out.out_of_line_mods.push(OutOfLineMod {
                name: m.ident.to_string(),
                path,
                inline_parents: self.inline_mod_stack.clone(),
                cfgs: combined,
                reach_gate: self.blocks.is_empty().then_some(gate),
            });
            return;
        }
        let range = self.range(m.span());
        for expr in &mod_cfgs {
            self.out.cfg_scopes.push((range, expr.clone()));
        }
        let added = mod_cfgs.len();
        self.inline_cfg_stack.extend(mod_cfgs);
        self.inline_mod_stack.push((m.ident.to_string(), path));
        self.inline_mods += 1;
        let parent_gate = std::mem::replace(&mut self.module_gate, gate);
        visit::visit_item_mod(self, m);
        self.module_gate = parent_gate;
        self.inline_mods -= 1;
        self.inline_mod_stack.pop();
        self.inline_cfg_stack
            .truncate(self.inline_cfg_stack.len() - added);
    }

    fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
        let range = self.range(e.span());
        for expr in cfg::from_syn_attrs(&e.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(e.span(), &e.generics);
        let type_params = e
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        let fields = e
            .variants
            .iter()
            .flat_map(|v| v.fields.iter())
            .map(|f| self.ty(&f.ty))
            .collect();
        let default_unit_variant = e.variants.iter().any(|v| {
            matches!(v.fields, syn::Fields::Unit) && v.attrs.iter().any(|a| attr_is(a, "default"))
        });
        let serde_field_defaults =
            serde_field_defaults(&e.attrs, e.variants.iter().flat_map(|v| v.fields.iter()));
        let serde = serde_item(
            &e.attrs,
            e.variants.iter().map(|v| (v.attrs.as_slice(), &v.fields)),
            &mut self.out.serde_fns,
        );
        self.out.type_items.push(TypeItem {
            serde,
            at: self.pos(e.ident.span().start()),
            kind: TypeItemKind::Enum,
            type_params,
            fields,
            default_unit_variant,
            serde_default: None,
            serde_field_defaults,
            alias_target: None,
        });
        let sub = e
            .attrs
            .iter()
            .any(|a| attr_is(a, "derive") && (has_flag(a, "Subcommand") || has_flag(a, "Parser")));
        if sub {
            let rename_all = e
                .attrs
                .iter()
                .filter(|a| clap_attr(a))
                .find_map(|a| attr_value(a, "rename_all"));
            if e.attrs
                .iter()
                .any(|a| attr_is(a, "derive") && has_flag(a, "Parser"))
            {
                self.out.clap_types.push(ClapType {
                    name: e.ident.to_string(),
                    parser: true,
                    is_enum: true,
                    cmd_name: e
                        .attrs
                        .iter()
                        .filter(|a| clap_attr(a))
                        .find_map(|a| attr_value(a, "name")),
                    about: e
                        .attrs
                        .iter()
                        .filter(|a| clap_attr(a))
                        .find_map(|a| attr_value(a, "about"))
                        .map(|a| one_line(&a)),
                    subs: Vec::new(),
                    flats: Vec::new(),
                });
            }
            for v in &e.variants {
                // `#[command(external_subcommand)]` takes any name the others do not
                let external = v.attrs.iter().any(|a| {
                    (attr_is(a, "command") || attr_is(a, "clap"))
                        && has_flag(a, "external_subcommand")
                });
                if external {
                    continue;
                }
                let rename = v
                    .attrs
                    .iter()
                    .filter(|a| attr_is(a, "command") || attr_is(a, "clap"))
                    .find_map(|a| attr_value(a, "name"));
                let flatten = v.attrs.iter().any(|a| {
                    (attr_is(a, "command") || attr_is(a, "clap")) && has_flag(a, "flatten")
                });
                let holds = match &v.fields {
                    syn::Fields::Unnamed(f) if f.unnamed.len() == 1 => {
                        held_type(&f.unnamed[0].ty).into_iter().collect()
                    }
                    syn::Fields::Named(f) => f
                        .named
                        .iter()
                        .filter(|f| {
                            f.attrs.iter().any(|a| {
                                clap_attr(a)
                                    && (has_flag(a, "subcommand") || has_flag(a, "flatten"))
                            })
                        })
                        .filter_map(|f| held_type(&f.ty))
                        .collect(),
                    _ => Vec::new(),
                };
                self.out.variants.push(Variant {
                    enum_name: e.ident.to_string(),
                    ident: v.ident.to_string(),
                    name: rename
                        .unwrap_or_else(|| renamed(&v.ident.to_string(), rename_all.as_deref())),
                    doc: doc_of(&v.attrs),
                    flatten,
                    holds,
                });
            }
        }
        visit::visit_item_enum(self, e);
    }

    fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
        let r = self.range(u.span());
        self.out.use_ranges.push(r);
        use_names(&u.tree, &mut Vec::new(), &mut self.out.uses);
        if !matches!(u.vis, syn::Visibility::Inherited) && self.blocks.is_empty() {
            let inline_mods: Vec<String> = self
                .inline_mod_stack
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            self.collect_reexports(&u.tree, &inline_mods);
        }
        visit::visit_item_use(self, u);
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        let range = self.range(f.span());
        let cfgs = cfg::from_syn_attrs(&f.attrs);
        if !cfgs.is_empty() && self.blocks.is_empty() && self.self_types.is_empty() {
            let mut path: String = self
                .inline_mod_stack
                .iter()
                .map(|(name, _)| format!("{name}/"))
                .collect();
            path.push_str(&f.sig.ident.to_string());
            let at = self.pos(f.sig.ident.span().start());
            self.out
                .cfg_functions
                .entry(path)
                .or_default()
                .push((at, range));
        }
        self.out
            .cfg_scopes
            .extend(cfgs.into_iter().map(|expr| (range, expr)));
        self.generic_owner(f.span(), &f.sig.generics);
        self.fn_sig(&f.sig, Some(&f.block));
        self.signature(&f.sig.ident, &f.sig);
        self.fn_item(&f.sig.ident, f.span());
        self.exports(&f.attrs, &f.sig.ident, None);
        self.attr_route(&f.attrs, &f.sig.ident);
        let ret = match &f.sig.output {
            syn::ReturnType::Default => None,
            syn::ReturnType::Type(_, t) => Some(self.ty(t)),
        };
        self.visit_fn_tail_expected(&f.block, &ret);
        self.fn_outputs.push(ret);
        let closures = std::mem::take(&mut self.closures);
        let vars = std::mem::take(&mut self.builder_vars);
        self.record_block_tail(&f.block);
        visit::visit_item_fn(self, f);
        self.closures = closures;
        self.builder_vars = vars;
        self.fn_outputs.pop();
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        let range = self.range(i.span());
        for expr in cfg::from_syn_attrs(&i.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        if i.attrs.iter().any(|a| attr_is(a, "wasm_bindgen"))
            && let syn::Type::Path(tp) = &*i.self_ty
            && let Some(ty) = tp.path.segments.last().map(|s| s.ident.to_string())
        {
            for item in &i.items {
                if let syn::ImplItem::Fn(f) = item
                    && matches!(f.vis, syn::Visibility::Public(_))
                {
                    self.exports(&f.attrs, &f.sig.ident, Some(&ty));
                }
            }
        }
        let range = self.range(i.span());
        self.out.impl_blocks.push(range);
        self.generic_owner(i.span(), &i.generics);
        let trait_segment = i
            .trait_
            .as_ref()
            .and_then(|(_, path, _)| path.segments.last());
        let trait_ = trait_segment.map(|l| (l.ident.to_string(), self.pos(l.ident.span().start())));
        let self_ty = self.ty(&i.self_ty);
        let trait_args = trait_segment
            .map(|l| self.type_args(&l.arguments))
            .unwrap_or_default();
        self.out.impls.push(ImplInfo {
            range,
            impl_at: self.pos(i.impl_token.span().start()),
            self_ty,
            trait_,
            trait_spelling: trait_segment.map(|l| l.to_token_stream().to_string()),
            trait_args,
        });
        let self_type = match &*i.self_ty {
            syn::Type::Path(tp) => tp
                .path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        if let Some((_, path, _)) = &i.trait_
            && let Some(last) = path.segments.last()
        {
            let methods = i
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::ImplItem::Fn(f) => Some((
                        self.pos(f.sig.ident.span().start()),
                        f.sig.ident.to_string(),
                        self.range(f.sig.span()),
                    )),
                    _ => None,
                })
                .collect();
            self.out.trait_impls.push(TraitImpl {
                trait_at: self.pos(last.ident.span().start()),
                range,
                methods,
            });
        }
        self.self_types.push(self_type);
        visit::visit_item_impl(self, i);
        self.self_types.pop();
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        let range = self.range(f.span());
        for expr in cfg::from_syn_attrs(&f.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(f.span(), &f.sig.generics);
        self.fn_sig(&f.sig, Some(&f.block));
        self.signature(&f.sig.ident, &f.sig);
        self.fn_item(&f.sig.ident, f.span());
        let ret = match &f.sig.output {
            syn::ReturnType::Default => None,
            syn::ReturnType::Type(_, t) => Some(self.ty(t)),
        };
        self.visit_fn_tail_expected(&f.block, &ret);
        self.fn_outputs.push(ret);
        let closures = std::mem::take(&mut self.closures);
        let vars = std::mem::take(&mut self.builder_vars);
        self.record_block_tail(&f.block);
        visit::visit_impl_item_fn(self, f);
        self.closures = closures;
        self.builder_vars = vars;
        self.fn_outputs.pop();
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        let range = self.range(f.span());
        for expr in cfg::from_syn_attrs(&f.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(f.span(), &f.sig.generics);
        self.fn_sig(&f.sig, f.default.as_ref());
        self.signature(&f.sig.ident, &f.sig);
        let closures = std::mem::take(&mut self.closures);
        if let Some(block) = &f.default {
            self.record_block_tail(block);
        }
        visit::visit_trait_item_fn(self, f);
        self.closures = closures;
    }

    fn visit_item_struct(&mut self, s: &'ast syn::ItemStruct) {
        let range = self.range(s.span());
        for expr in cfg::from_syn_attrs(&s.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(s.span(), &s.generics);
        let type_params = s
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        let fields = s.fields.iter().map(|f| self.ty(&f.ty)).collect();
        let serde_default = serde_container_default(&s.attrs);
        let serde_field_defaults = serde_field_defaults(&s.attrs, s.fields.iter());
        let serde = serde_item(
            &s.attrs,
            std::iter::once((&[][..], &s.fields)),
            &mut self.out.serde_fns,
        );
        self.out.type_items.push(TypeItem {
            serde,
            at: self.pos(s.ident.span().start()),
            kind: TypeItemKind::Struct,
            type_params,
            fields,
            default_unit_variant: false,
            serde_default,
            serde_field_defaults,
            alias_target: None,
        });
        let derives = |flag: &str| {
            s.attrs
                .iter()
                .any(|a| attr_is(a, "derive") && has_flag(a, flag))
        };
        let (parser, args) = (derives("Parser"), derives("Args"));
        if parser || args {
            let marked = |flag: &str| -> Vec<String> {
                s.fields
                    .iter()
                    .filter(|f| f.attrs.iter().any(|a| clap_attr(a) && has_flag(a, flag)))
                    .filter_map(|f| held_type(&f.ty))
                    .collect()
            };
            self.out.clap_types.push(ClapType {
                name: s.ident.to_string(),
                parser,
                is_enum: false,
                cmd_name: s
                    .attrs
                    .iter()
                    .filter(|a| clap_attr(a))
                    .find_map(|a| attr_value(a, "name")),
                about: s
                    .attrs
                    .iter()
                    .filter(|a| clap_attr(a))
                    .find_map(|a| attr_value(a, "about"))
                    .map(|a| one_line(&a)),
                subs: marked("subcommand"),
                flats: marked("flatten"),
            });
        }
        visit::visit_item_struct(self, s);
    }

    fn visit_item_union(&mut self, s: &'ast syn::ItemUnion) {
        let range = self.range(s.span());
        for expr in cfg::from_syn_attrs(&s.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(s.span(), &s.generics);
        let type_params = s
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        self.out.type_items.push(TypeItem {
            at: self.pos(s.ident.span().start()),
            serde: SerdeItem::default(),
            kind: TypeItemKind::Union,
            type_params,
            fields: Vec::new(),
            default_unit_variant: false,
            serde_default: None,
            serde_field_defaults: Vec::new(),
            alias_target: None,
        });
        visit::visit_item_union(self, s);
    }

    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        let range = self.range(t.span());
        for expr in cfg::from_syn_attrs(&t.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(t.span(), &t.generics);
        visit::visit_item_trait(self, t);
    }

    fn visit_item_type(&mut self, t: &'ast syn::ItemType) {
        let range = self.range(t.span());
        for expr in cfg::from_syn_attrs(&t.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.generic_owner(t.span(), &t.generics);
        let type_params = t
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        let alias_target = Some(self.ty(&t.ty));
        self.out.type_items.push(TypeItem {
            at: self.pos(t.ident.span().start()),
            serde: SerdeItem::default(),
            kind: TypeItemKind::Alias,
            type_params,
            fields: Vec::new(),
            default_unit_variant: false,
            serde_default: None,
            serde_field_defaults: Vec::new(),
            alias_target,
        });
        visit::visit_item_type(self, t);
    }

    fn visit_block(&mut self, b: &'ast syn::Block) {
        let range = self.range(b.span());
        self.out.lexical_scopes.push(range);
        self.blocks.push(range);
        for stmt in &b.stmts {
            if let syn::Stmt::Expr(expr, Some(_)) = stmt {
                self.record_discarded_method_root(expr, None);
            }
        }
        visit::visit_block(self, b);
        self.blocks.pop();
    }

    fn visit_item_const(&mut self, c: &'ast syn::ItemConst) {
        let range = self.range(c.span());
        for expr in cfg::from_syn_attrs(&c.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.out.consts.push(ConstItem {
            at: self.pos(c.ident.span().start()),
            init: self.range(c.expr.span()),
            range: self.range(c.span()),
            is_static: false,
            scope: self.blocks.last().copied(),
        });
        visit::visit_item_const(self, c);
    }

    fn visit_item_static(&mut self, s: &'ast syn::ItemStatic) {
        let range = self.range(s.span());
        for expr in cfg::from_syn_attrs(&s.attrs) {
            self.out.cfg_scopes.push((range, expr));
        }
        self.out.consts.push(ConstItem {
            at: self.pos(s.ident.span().start()),
            init: self.range(s.expr.span()),
            range: self.range(s.span()),
            is_static: true,
            scope: self.blocks.last().copied(),
        });
        visit::visit_item_static(self, s);
    }

    fn visit_impl_item_const(&mut self, c: &'ast syn::ImplItemConst) {
        self.out.consts.push(ConstItem {
            at: self.pos(c.ident.span().start()),
            init: self.range(c.expr.span()),
            range: self.range(c.span()),
            is_static: false,
            scope: None,
        });
        visit::visit_impl_item_const(self, c);
    }

    fn visit_trait_item_const(&mut self, c: &'ast syn::TraitItemConst) {
        if let Some((_, expr)) = &c.default {
            self.out.consts.push(ConstItem {
                at: self.pos(c.ident.span().start()),
                init: self.range(expr.span()),
                range: self.range(c.span()),
                is_static: false,
                scope: None,
            });
        }
        visit::visit_trait_item_const(self, c);
    }
}

/// The body span of a deferred closure or `async` block expression, peeling parentheses, groups
/// and a block whose tail expression is such a closure or `async` block.
fn deferred_body(e: &syn::Expr) -> Option<Span> {
    match e {
        syn::Expr::Closure(c) => Some(c.body.span()),
        syn::Expr::Async(a) => Some(a.block.span()),
        syn::Expr::Paren(p) => deferred_body(&p.expr),
        syn::Expr::Group(g) => deferred_body(&g.expr),
        syn::Expr::Block(b) => match b.block.stmts.last() {
            Some(syn::Stmt::Expr(tail, None)) => deferred_body(tail),
            _ => None,
        },
        _ => None,
    }
}

fn first_str(t: &TokenTree) -> Option<String> {
    match t {
        TokenTree::Group(g) => g.stream().into_iter().find_map(|t| first_str(&t)),
        TokenTree::Literal(l) => syn::parse_str::<syn::LitStr>(&l.to_string())
            .ok()
            .map(|s| s.value()),
        _ => None,
    }
}

/// `None` when the file does not parse (syn's grammar is older or newer than the code).
pub fn parse(text: &str) -> Option<Syntax> {
    let file = syn::parse_file(text).ok()?;
    let file_cfgs = cfg::from_syn_attrs(&file.attrs);
    let lines: Vec<_> = text.lines().collect();
    let mcp = crate::mcp::ast_facts(&file, text, &lines);
    let mut w = Walker {
        lines,
        out: Syntax {
            mcp,
            file_cfgs,
            ..Syntax::default()
        },
        self_types: Vec::new(),
        inline_mods: 0,
        inline_mod_stack: Vec::new(),
        inline_cfg_stack: Vec::new(),
        module_gate: ModuleGate::Always,
        closures: 0,
        builder_at: HashMap::new(),
        builder_vars: Vec::new(),
        else_ifs: HashSet::new(),
        blocks: Vec::new(),
        fn_outputs: Vec::new(),
    };
    w.visit_file(&file);
    let mut out = w.out;
    out.fn_items.sort_by_key(|(at, _)| *at);
    out.fn_sigs.sort_by_key(|s| s.at);
    out.cond_ranges = RangeIndex::new(out.conds.iter().map(|cond| cond.range));
    out.cfg_ranges = RangeIndex::new(out.cfg_scopes.iter().map(|(range, _)| *range));
    out.impl_ranges = RangeIndex::new(out.impl_blocks.iter().copied());
    out.calls.sort_by_key(|c| c.at);
    out.strings.sort_by_key(|s| s.0);
    out.generics.sort_by_key(|g| g.range.start);
    out.deferred_args.sort_by_key(|&(at, idx, _)| (at, idx));
    out.call_expected_types.sort_by_key(|(at, _)| *at);
    out.field_types.sort_by_key(|(at, _)| *at);
    out.format_macros.sort_by_key(|m| m.at);
    out.include_inputs.sort_by_key(|input| input.at);
    out.local_lets.sort_by_key(|l| l.at);
    out.callable.closures.sort_by_key(|c| c.at);
    out.callable.call_args.sort_by_key(|c| c.at);
    out.callable.macro_call_heads.sort_unstable();
    out.callable.macro_call_heads.dedup();
    out.callable.operator_calls.sort_unstable();
    out.callable.operator_calls.dedup();
    out.shrink();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_conditions_and_arms() {
        let src = "fn f(x: u32) {\n    if x > 1 { g(Item { a: 1 }); } else { h(é, \"/v1\") }\n    match cmd.sub() {\n        Some((\"build\", m)) => b(m),\n        _ => {}\n    }\n}\n";
        let s = parse(src).expect("parse");
        let names: Vec<&str> = s.calls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["g", "h", "sub", "b"]);
        assert_eq!(s.calls[0].arg_type.as_deref(), Some("Item"));
        assert_eq!(s.calls[0].at, Pos { line: 1, col: 15 });
        let labels: Vec<&str> = s.conds.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "[x > 1]",
                "[x > 1 아님]",
                "[cmd.sub() = Some((\"build\", m))]",
                "[cmd.sub() = _]"
            ]
        );
        assert_eq!(s.arms[0].pat_str.as_deref(), Some("build"));
        assert_eq!(
            s.strings,
            [
                (Pos { line: 1, col: 48 }, "/v1".to_string()),
                (Pos { line: 3, col: 14 }, "build".to_string())
            ]
        );
        assert_eq!(s.signatures[0].1, "fn f(x: u32)");
    }

    #[test]
    fn route_attributes_and_trait_impls() {
        let src = "#[get(\"/a/{id}\")]\nasync fn a() {}\n#[route(\"/b\", method = \"GET\", method = \"POST\")]\nfn b() {}\n#[tonic::async_trait]\nimpl svc::Greeter for G {\n    async fn say_hi(&self) {}\n    async fn bye(&self) {}\n}\n";
        let s = parse(src).expect("parse");
        let r: Vec<(&str, Vec<&str>, Pos)> = s
            .attr_routes
            .iter()
            .map(|r| {
                (
                    r.path.as_str(),
                    r.verbs.iter().map(String::as_str).collect(),
                    r.at,
                )
            })
            .collect();
        assert_eq!(
            r,
            [
                ("/a/{id}", vec!["GET"], Pos { line: 1, col: 9 }),
                ("/b", vec!["GET", "POST"], Pos { line: 3, col: 3 })
            ]
        );
        assert_eq!(s.attr_routes[0].attr_at, Pos { line: 0, col: 2 });
        let t = &s.trait_impls[0];
        assert_eq!(t.trait_at, Pos { line: 5, col: 10 });
        let names: Vec<&str> = t.methods.iter().map(|m| m.1.as_str()).collect();
        assert_eq!(names, ["say_hi", "bye"]);
        // the index gives an async_trait method the impl block's range: narrowed to the method
        let whole = Range {
            start: Pos { line: 4, col: 0 },
            end: Pos { line: 8, col: 1 },
        };
        let say_hi = Pos { line: 6, col: 13 };
        assert_eq!(
            s.narrow(say_hi, whole),
            Some(Range {
                start: Pos { line: 6, col: 4 },
                end: Pos { line: 6, col: 29 }
            })
        );
        // a function's own range stays
        let a = s.fn_items[0];
        assert_eq!(s.narrow(a.0, a.1), None);
        assert!(s.is_fn_at(Pos { line: 1, col: 9 }) && !s.is_fn_at(Pos { line: 0, col: 2 }));
    }

    #[test]
    fn loops_and_literal_durations() {
        let src = "fn f() {\n    let t = interval(Duration::from_secs(10 * 60));\n    loop {\n        sleep(std::time::Duration::from_millis(500));\n    }\n    while go() { sleep(Duration::new(2, 0)); }\n    sleep(Duration::from_secs(N));\n    sleep(Duration::from_secs_f64(0.5));\n    sleep(Duration::from_mins(1) * 2);\n}\n";
        let s = parse(src).expect("parse");
        let at = |line, col| Pos { line, col };
        assert_eq!(
            s.loops,
            [
                Range {
                    start: at(2, 4),
                    end: at(4, 5)
                },
                Range {
                    start: at(5, 4),
                    end: at(5, 46)
                }
            ]
        );
        let d: Vec<(Pos, u64)> = s.durations.iter().map(|(r, ms)| (r.start, *ms)).collect();
        // from_mins(1) on its own still has a length; `* 2` is what the caller passes
        assert_eq!(
            d,
            [
                (at(1, 21), 600_000),
                (at(3, 14), 500),
                (at(5, 23), 2_000),
                (at(8, 10), 60_000)
            ]
        );
    }

    #[test]
    fn nested_patterns_calls_and_uses() {
        let src = "use a::{b::c as d, e};
fn f() {
    match x {
        A::B(N { c: v @ (C::D(_) | C::E { .. }), .. }) => {
            let y = g();
            h(y)?;
            Box::pin(k(y)).await
        }
        A::F(z) if z => {}
        A::G(w) => {
            let q = w.r()?;
            Ok(Self::Q(R { a: q, ..R::new(1) }))
        }
        A::H(w) => {
            log(w);
            Ok(run(w)?)
        }
    }
}
";
        let s = parse(src).expect("parse");
        let segs = |a: &Arm| -> Vec<Vec<String>> {
            a.alts
                .iter()
                .map(|alt| alt.iter().map(|p| p.segs.join("::")).collect())
                .collect()
        };
        assert_eq!(
            segs(&s.arms[0]),
            [vec!["A::B", "N", "C::D"], vec!["A::B", "N", "C::E"]]
        );
        assert_eq!(segs(&s.arms[1]), [vec!["A::F"]]);
        assert_eq!(s.arms[0].alts[0][2].at, Pos { line: 3, col: 28 });
        assert_eq!(s.arms[0].match_at, s.arms[1].match_at);
        let kinds = |a: &Arm| -> Vec<(u32, usize, StmtKind)> {
            a.stmts
                .iter()
                .map(|s| (s.range.start.line, s.heads.len(), s.kind.clone()))
                .collect()
        };
        let y = || StmtKind::Let(vec!["y".into()]);
        assert_eq!(
            kinds(&s.arms[0]),
            [
                (4, 1, y()),
                (5, 1, StmtKind::Dropped),
                (6, 2, StmtKind::Value)
            ]
        );
        // `Box::pin(k(y))`: the wrapper's name, then the call inside
        assert_eq!(
            s.arms[0].stmts[2].heads,
            [Pos { line: 6, col: 17 }, Pos { line: 6, col: 21 }]
        );
        assert!(s.arms[0].stmts[1].uses.contains(&"y".to_string()));
        let mut names = Vec::new();
        idents(
            quote::quote!(Ok(format!("{{x}} {n} {key:?} {0}", a.b))),
            &mut names,
        );
        assert_eq!(names, ["Ok", "format", "n", "key", "a", "b"]);
        assert_eq!(s.arms[0].binds, ["v"]);
        assert!(s.arms[1].stmts.is_empty());
        assert_eq!(s.arms[1].binds, ["z"]);
        // a value built with constructors is not a call; one around a call is
        let q = StmtKind::Let(vec!["q".into()]);
        assert_eq!(kinds(&s.arms[2]), [(10, 1, q), (11, 0, StmtKind::Value)]);
        assert_eq!(
            kinds(&s.arms[3]),
            [(14, 1, StmtKind::Dropped), (15, 2, StmtKind::Value)]
        );
        assert_eq!(
            s.uses,
            [
                (
                    "d".to_string(),
                    vec!["a".to_string(), "b".into(), "c".into()]
                ),
                ("e".to_string(), vec!["a".to_string(), "e".into()])
            ]
        );
    }

    #[test]
    fn clap_holders() {
        let src = "#[derive(Parser)]\n#[command(name = \"app\", about = \"Runs the app\", version)]\nstruct Cli {\n    #[command(subcommand)]\n    command: Option<Box<Cmd>>,\n    #[command(flatten)]\n    global: Globals,\n}\n#[derive(clap::Subcommand)]\n#[command(rename_all = \"snake_case\")]\nenum Cmd {\n    #[command(visible_alias = \"s\")]\n    SetUp { #[command(subcommand)] action: Box<SetCmd>, x: u8 },\n    Pip(PipNs),\n    #[command(flatten)]\n    More(MoreCmd),\n}\n#[derive(Args)]\nstruct PipNs {\n    #[command(subcommand)]\n    command: PipCmd,\n}\n";
        let s = parse(src).expect("parse");
        let v: Vec<(&str, bool, Vec<&str>)> = s
            .variants
            .iter()
            .map(|v| {
                (
                    v.name.as_str(),
                    v.flatten,
                    v.holds.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            v,
            [
                ("set_up", false, vec!["SetCmd"]),
                ("pip", false, vec!["PipNs"]),
                ("more", true, vec!["MoreCmd"]),
            ]
        );
        let t: Vec<String> = s
            .clap_types
            .iter()
            .map(|t| {
                format!(
                    "{} {} {:?} {:?} {:?} {:?}",
                    t.name, t.parser, t.cmd_name, t.about, t.subs, t.flats
                )
            })
            .collect();
        assert_eq!(
            t,
            [
                r#"Cli true Some("app") Some("Runs the app") ["Cmd"] ["Globals"]"#,
                r#"PipNs false None None ["PipCmd"] []"#,
            ]
        );
    }

    #[test]
    fn builder_commands() {
        let src = "fn cli() -> Command {\n    let mut app = clap::Command::new(\"app\").about(\"The app\")\n        .subcommand(Command::new(\"remote\").subcommand(Command::new(\"add\").alias(\"a\")))\n        .subcommands(vec![db::command(), Command::new(\"ls\").name(\"list\")]);\n    app = app.subcommand(App::new(crate_name!()));\n    std::process::Command::new(\"git\").arg(\"x\");\n    app\n}\nfn run(m: &ArgMatches) {\n    if let Some(s) = m.subcommand_matches(\"remote\") {\n        a(s);\n    } else if let Some(_) = m.subcommand_matches(\"list\") {\n        b();\n        c();\n    }\n}\n";
        let s = parse(src).expect("parse");
        let names: Vec<(Option<&str>, Option<&str>, usize)> = s
            .builders
            .iter()
            .map(|b| (b.name.as_deref(), b.about.as_deref(), b.subs.len()))
            .collect();
        assert_eq!(
            names,
            [
                (Some("app"), Some("The app"), 4),
                (Some("list"), None, 0),
                (Some("remote"), None, 1),
                (Some("add"), None, 0),
                (None, None, 0),
            ]
        );
        let app = &s.builders[0];
        // the remote chain, db::command() (where `command` is written), the renamed `ls`, the
        // `crate_name!()` one added through the variable
        assert!(app.subs.contains(&BuilderSub::Here(s.builders[2].at)));
        assert!(
            app.subs
                .contains(&BuilderSub::Call(Pos { line: 3, col: 30 }))
        );
        assert!(app.subs.contains(&BuilderSub::Here(s.builders[1].at)));
        assert!(app.subs.contains(&BuilderSub::Here(s.builders[4].at)));
        let ifs: Vec<(&str, &str, Vec<String>, bool, u32)> = s
            .sub_ifs
            .iter()
            .map(|a| {
                (
                    a.pat_str.as_deref().unwrap_or(""),
                    a.scrutinee.as_str(),
                    a.binds.clone(),
                    a.inline,
                    a.range.start.line,
                )
            })
            .collect();
        assert_eq!(
            ifs,
            [
                (
                    "remote",
                    "m.subcommand_matches(\"remote\")",
                    vec!["s".to_string()],
                    false,
                    9
                ),
                (
                    "list",
                    "m.subcommand_matches(\"list\")",
                    Vec::new(),
                    true,
                    11
                ),
            ]
        );
        assert_eq!(s.sub_ifs[0].match_at, s.sub_ifs[1].match_at);
    }

    #[test]
    fn subcommands_and_exports() {
        let src = "#[derive(Subcommand)]\nenum Cmd {\n    /// Lists items. More.\n    ListAll,\n    #[command(name = \"rm\")]\n    Remove,\n}\n#[wasm_bindgen]\nimpl S {\n    #[wasm_bindgen(constructor)]\n    pub fn new() -> S { S }\n    #[wasm_bindgen(js_name = reachAll)]\n    pub fn reach_all(&self) {}\n    fn private(&self) {}\n}\n#[unsafe(no_mangle)]\npub extern \"C\" fn ffi() {}\n";
        let s = parse(src).expect("parse");
        let v: Vec<(&str, Option<&str>)> = s
            .variants
            .iter()
            .map(|v| (v.name.as_str(), v.doc.as_deref()))
            .collect();
        assert_eq!(v, [("list-all", Some("Lists items.")), ("rm", None)]);
        assert_eq!(kebab("GenerateJSONSchema"), "generate-json-schema");
        assert_eq!(kebab("Self_"), "self");
        assert_eq!(kebab("GenProto"), "gen-proto");
        assert_eq!(kebab("UpdateShell"), "update-shell");
        assert_eq!(renamed("PutItem", Some("snake_case")), "put_item");
        assert_eq!(renamed("PutItem", Some("SCREAMING_SNAKE_CASE")), "PUT_ITEM");
        assert_eq!(renamed("PutItem", Some("camelCase")), "putItem");
        assert_eq!(renamed("put_item", Some("PascalCase")), "PutItem");
        assert_eq!(renamed("PutItem", Some("lower")), "putitem");
        assert_eq!(renamed("PutItem", Some("verbatim")), "PutItem");
        assert_eq!(renamed("PutItem", None), "put-item");
        let arms = "impl Cmd {\n    fn run(&self) {\n        match self {\n            Self::ListAll => a(),\n            _ => {}\n        }\n        match o {\n            Some(cli::Cmd::Remove { x }) => b(x),\n            Ok(&Cmd::ListAll) => {}\n            Some(x) => c(x),\n            Option::None => d(),\n            None => e(),\n        }\n    }\n}\n";
        let mods = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\n#[path = \"t/x.rs\"]\nmod x;\n#[cfg(not(test))]\nmod y;\nmod z { #[cfg(test)] mod w; }\n#[cfg(test)]\nmod inline {}\n";
        let m = parse(mods).expect("parse");
        assert_eq!(
            m.test_mods,
            [
                ("tests".to_string(), None),
                ("x".to_string(), Some("t/x.rs".to_string()))
            ]
        );
        let p = parse(arms).expect("parse");
        let paths: Vec<Vec<&str>> = p
            .arms
            .iter()
            .map(|a| {
                a.alts[0]
                    .iter()
                    .flat_map(|p| &p.segs)
                    .map(String::as_str)
                    .collect()
            })
            .collect();
        assert_eq!(
            paths,
            [
                vec!["Cmd", "ListAll"],
                vec![],
                vec!["cli", "Cmd", "Remove"],
                vec!["Cmd", "ListAll"],
                vec![],
                vec!["Option", "None"],
                vec![]
            ]
        );
        let opt_flags: Vec<(bool, bool)> =
            p.arms.iter().map(|a| (a.pat_none, a.pat_some)).collect();
        assert_eq!(
            opt_flags,
            [
                (false, false),
                (false, false),
                (false, true),
                (false, false),
                (false, true),
                (true, false),
                (true, false),
            ]
        );
        assert_eq!(p.arms[2].alts[0][0].at, Pos { line: 7, col: 27 });
        let e: Vec<(&str, &str)> = s
            .exports
            .iter()
            .map(|e| (e.label.as_str(), e.verb))
            .collect();
        assert_eq!(e, [("new S", "WASM"), ("S.reachAll", "WASM"), ("ffi", "C")]);
    }

    #[test]
    fn select_macros_extract_calls_and_conditions() {
        let src = r#"async fn run() {
    let x = tokio::select! {
        biased;
        _ = physics_tick.tick(), if graph_animating => {
            app.dispatch(Action::Tick);
            true
        }
        () = cancelled(&mut cancel) => {}
        Some(ev) = events_rx.recv() => handle(ev),
        else => fallback(),
    };
    futures::select! {
        msg = rx.next() => on_msg(msg),
        complete => on_done(),
        default => on_idle(),
    }
    let _ = tx.send(CoreEvent::VaultIndexed { stats });
}
"#;
        let s = parse(src).expect("parse");
        let names: Vec<&str> = s.calls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "tick",
                "dispatch",
                "cancelled",
                "recv",
                "handle",
                "fallback",
                "next",
                "on_msg",
                "on_done",
                "on_idle",
                "send",
            ]
        );
        let labels: Vec<&str> = s.conds.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "[select: physics_tick.tick() if graph_animating]",
                "[select: cancelled(&mut cancel)]",
                "[select: events_rx.recv()]",
                "[select: else]",
                "[select: rx.next()]",
                "[select: complete]",
                "[select: default]",
            ]
        );
        // CoreEvent::VaultIndexed { stats } names the enum `CoreEvent`, not the variant
        let send = s.calls.iter().find(|c| c.name == "send").expect("send");
        assert_eq!(send.arg_type.as_deref(), Some("CoreEvent"));
    }
}
