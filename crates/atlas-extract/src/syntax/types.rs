use super::*;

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
    /// `x?`, whose success value can have a different type than `x`.
    Try(Box<Shape>),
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
    /// Value-producing match arms. A diverging expression has no alternatives.
    Alternatives(Vec<Shape>),
    /// a closure expression (`|| { ... }`), identified by its start position
    Closure(Pos),
    Other,
}

impl Shape {
    pub(crate) fn without_try(&self) -> &Self {
        match self {
            Self::Try(inner) => inner.without_try(),
            _ => self,
        }
    }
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
    /// The callable walker's flat tuple bindings.
    Tuple(Vec<Option<Pos>>),
    Destructure(Vec<(BindProjection, BindPat)>),
}

#[derive(Debug, Clone, Copy)]
pub enum BindProjection {
    Tuple(usize),
    Variant(Pos, usize),
    Field(Pos),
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

#[derive(Debug, Clone)]
pub(crate) struct ClapFields {
    pub owner: Pos,
    pub children: Vec<Pos>,
    pub parsers: Vec<(Pos, Pos)>,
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
    Alias,
}

/// A `struct`, `enum`, `union` or `type` alias, for resolving `#[derive(...)]` field calls.
#[derive(Debug, Clone)]
pub struct TypeItem {
    /// where the type's name is written
    pub at: Pos,
    pub kind: TypeItemKind,
    /// type parameter names (`T`, `U`; lifetimes and consts omitted)
    pub type_params: Vec<String>,
    /// field types (`struct` fields or every variant's fields in an `enum`)
    pub fields: Vec<TyRaw>,
    pub field_ats: Vec<Pos>,
    /// for a `type Alias = Target;` item: the right-hand side type as written
    pub alias_target: Option<TyRaw>,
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
