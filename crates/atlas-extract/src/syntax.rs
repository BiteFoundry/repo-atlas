//! What the extraction needs from a source file's syntax tree (syn): call sites with their argument
//! ranges, the conditions around code, match arms, clap subcommand enums, exported functions,
//! string literals and function signatures. Positions are in SCIP's terms (0-based line, UTF-8
//! byte column) so that they line up with the index.
use crate::cfg::{self, CfgExpr};
use crate::index::{Pos, Range};
use proc_macro2::{LineColumn, Span, TokenStream, TokenTree};
use quote::ToTokens;
use spans::Spanned;
use std::collections::{HashMap, HashSet};
use syn::visit::Visit;

mod attrs;
mod callables;
mod commands;
mod expressions;
mod items;
mod macros;
mod patterns;
mod ranges;
mod select;
mod shapes;
mod signatures;
pub(crate) mod spans;
#[cfg(test)]
mod tests;
mod types;
mod visit;

use attrs::{attr_is, attr_value, clap_attr, doc_of, has_flag, held_type, renamed};
pub use callables::*;
use commands::plain_ident;
use expressions::{
    builtin_cfg_macro, deadline_condition, first_str, has_deadline_exit, literal_duration,
};
use macros::expression_macro;
use patterns::{is_none_pat, is_some_pat, pat_names};
pub(crate) use ranges::RangeIndex;
use select::is_select_macro;
use shapes::{direct_closure_range, named_type, peel_parens};
pub use signatures::parse_type;
pub use types::*;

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
    pub(crate) clap_fields: Vec<ClapFields>,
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
    /// Every loop expression, including its condition or iterator.
    pub loops: Vec<Range>,
    /// Loops with an iteration bound or a deadline exit.
    pub(crate) bounded_sleep_loops: Vec<Range>,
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
    /// local variable bindings (`let`, `if let`, `while let`, local assignment) for value flow
    pub locals: Vec<LocalBind>,
    /// struct field initializers and field assignments for value flow
    pub field_writes: Vec<FieldWrite>,
    pub field_types: Vec<(Pos, TyRaw)>,
    /// return and trailing block expressions inside functions: `(pos, shape)`
    pub returns: Vec<(Pos, Shape)>,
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

impl Syntax {
    /// The item range of the function named at `at` when `outer`, the range the index gives, covers
    /// the whole `impl` block around it. rust-analyzer does that for methods an attribute macro
    /// rewrites (`#[async_trait]`, which tonic's service traits use).
    pub fn narrow(&self, at: Pos, outer: Range) -> Option<Range> {
        let item = self.fn_item_at(at)?;
        let covers_impl = self.impl_ranges.find(item.start, |i| {
            let b = self.impl_blocks[i];
            item.end <= b.end && outer.start <= b.start && b.end <= outer.end
        });
        (covers_impl.is_some() && item != outer).then_some(item)
    }

    /// The item range of the function named at `at`.
    pub(crate) fn fn_item_at(&self, at: Pos) -> Option<Range> {
        let i = self.fn_items.partition_point(|(p, _)| *p < at);
        let (_, item) = self.fn_items.get(i).filter(|(p, _)| *p == at)?;
        Some(*item)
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

    /// Where the local closure named by the bare call argument at `at` is bound.
    pub(crate) fn local_closure_bind(&self, at: Pos) -> Option<Pos> {
        let args = &self.callable.local_closure_args;
        let i = args.binary_search_by_key(&at, |&(arg, _)| arg).ok()?;
        Some(args[i].1)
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
            clap_fields,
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
            locals,
            field_writes,
            field_types,
            returns,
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
        clap_fields.shrink_to_fit();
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
        locals.shrink_to_fit();
        field_writes.shrink_to_fit();
        field_types.shrink_to_fit();
        returns.shrink_to_fit();
        include_inputs.shrink_to_fit();
        local_lets.shrink_to_fit();
        lexical_scopes.shrink_to_fit();
        cmd_factories.shrink_to_fit();
        let_closure_ranges.shrink_to_fit();
        mut_bindings.shrink_to_fit();
        callable.shrink();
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
    /// names bound in the enclosing blocks of this function, latest last: where a
    /// `let name = |…| …;` binds its name and the closure body, `None` for any other binding
    local_names: Vec<(String, Option<(Pos, Range)>)>,
}

pub(crate) fn is_log_format_macro_name(name: &str) -> bool {
    matches!(name, "error" | "warn" | "info" | "debug" | "trace")
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn clip(s: String) -> String {
    if s.chars().count() <= LABEL_MAX {
        return s;
    }
    let suffix = if s.ends_with(" 아님]") {
        "… 아님]"
    } else if s.starts_with('[') && s.ends_with(']') {
        "…]"
    } else {
        "…"
    };
    let mut t: String = s.chars().take(LABEL_MAX - suffix.chars().count()).collect();
    t.push_str(suffix);
    t
}

fn make_cond(range: Range, display: String, full: Option<String>) -> Cond {
    Cond {
        range,
        label: display,
        full,
    }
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
        local_names: Vec::new(),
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
    out.field_types.sort_by_key(|(at, _)| *at);
    out.include_inputs.sort_by_key(|input| input.at);
    out.local_lets.sort_by_key(|l| l.at);
    out.callable.closures.sort_by_key(|c| c.at);
    out.callable.call_args.sort_by_key(|c| c.at);
    out.callable.local_closure_args.sort_unstable();
    out.callable.macro_call_heads.sort_unstable();
    out.callable.macro_call_heads.dedup();
    out.callable.operator_calls.sort_unstable();
    out.callable.operator_calls.dedup();
    out.shrink();
    Some(out)
}
