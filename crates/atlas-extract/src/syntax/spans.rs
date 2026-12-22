//! Where a syntax tree node starts and ends, read off its outermost tokens.
//!
//! [`syn::spanned::Spanned`] prints the whole node to a token stream for its first and its last
//! token. The walker asks this of every block, call and item, so each expression was printed
//! again for every node around it.
use proc_macro2::Span;
use syn::spanned::Spanned as Printed;
use syn::{Expr, Visibility};

/// [`syn::spanned::Spanned`] for the nodes the walker meets, with the same answers.
pub(crate) trait Spanned {
    fn span(&self) -> Span;
}

/// The spans of the first and of the last token of a node as syn prints it. `None` when these
/// are not simply those of the source, as where syn puts parentheses around an operator that has
/// attributes.
trait Ends {
    fn first(&self) -> Option<Span>;
    fn last(&self) -> Option<Span>;
}

fn whole(node: &(impl Ends + Printed)) -> Span {
    match (node.first(), node.last()) {
        (Some(first), Some(last)) => first.join(last).unwrap_or(first),
        _ => Printed::span(node),
    }
}

fn attr(attrs: &[syn::Attribute]) -> Option<Span> {
    attrs
        .iter()
        .find(|a| matches!(a.style, syn::AttrStyle::Outer))
        .map(|a| a.pound_token.span)
}

fn vis(vis: &Visibility) -> Option<Span> {
    match vis {
        Visibility::Public(token) => Some(token.span),
        Visibility::Restricted(r) => Some(r.pub_token.span),
        Visibility::Inherited => None,
    }
}

fn label(label: Option<&syn::Label>) -> Option<Span> {
    label.map(|l| l.name.apostrophe)
}

fn path_first(qself: Option<&syn::QSelf>, path: &syn::Path) -> Option<Span> {
    match (qself, &path.leading_colon) {
        (Some(q), _) => Some(q.lt_token.span),
        (None, Some(colon)) => Some(colon.spans[0]),
        (None, None) => path.segments.first().map(|s| s.ident.span()),
    }
}

fn path_last(qself: Option<&syn::QSelf>, path: &syn::Path) -> Option<Span> {
    let last = path.segments.last()?;
    match &last.arguments {
        // `<T as Trait>::name` ends with a name too, `<T>` alone does not parse
        syn::PathArguments::None => {
            (qself.is_none_or(|q| q.position < path.segments.len())).then(|| last.ident.span())
        }
        syn::PathArguments::AngleBracketed(a) => Some(a.gt_token.span),
        syn::PathArguments::Parenthesized(_) => None,
    }
}

fn delimiter(mac: &syn::Macro) -> Span {
    match &mac.delimiter {
        syn::MacroDelimiter::Paren(t) => t.span.join(),
        syn::MacroDelimiter::Brace(t) => t.span.join(),
        syn::MacroDelimiter::Bracket(t) => t.span.join(),
    }
}

/// The span of an optional token.
macro_rules! token {
    ($node:ident.$token:ident) => {
        $node.$token.as_ref().map(|t| t.span)
    };
}

/// Expressions: `first` and `last` of one without attributes.
macro_rules! expressions {
    ($($variant:ident($node:ident: $ty:ident) $first:expr, $last:expr;)*) => {
        $(impl Ends for syn::$ty {
            fn first(&self) -> Option<Span> {
                let $node = self;
                if $node.attrs.is_empty() { $first } else { None }
            }

            fn last(&self) -> Option<Span> {
                let $node = self;
                if $node.attrs.is_empty() { $last } else { None }
            }
        }

        impl Spanned for syn::$ty {
            fn span(&self) -> Span {
                whole(self)
            }
        })*

        impl Ends for Expr {
            fn first(&self) -> Option<Span> {
                match self {
                    $(Expr::$variant(e) => e.first(),)*
                    _ => None,
                }
            }

            fn last(&self) -> Option<Span> {
                match self {
                    $(Expr::$variant(e) => e.last(),)*
                    _ => None,
                }
            }
        }
    };
}

expressions! {
    Array(e: ExprArray) Some(e.bracket_token.span.join()), Some(e.bracket_token.span.join());
    Assign(e: ExprAssign) e.left.first(), e.right.last();
    Async(e: ExprAsync) Some(e.async_token.span), e.block.last();
    Await(e: ExprAwait) e.base.first(), Some(e.await_token.span);
    Binary(e: ExprBinary) e.left.first(), e.right.last();
    Block(e: ExprBlock) label(e.label.as_ref()).or(e.block.first()), e.block.last();
    Break(e: ExprBreak) Some(e.break_token.span), match (&e.expr, &e.label) {
        (Some(value), _) => value.last(),
        (None, Some(label)) => Some(label.ident.span()),
        (None, None) => Some(e.break_token.span),
    };
    Call(e: ExprCall) e.func.first(), Some(e.paren_token.span.join());
    Cast(e: ExprCast) e.expr.first(), Some(Printed::span(&e.ty));
    Closure(e: ExprClosure) e.lifetimes.as_ref().map(|l| l.for_token.span)
        .or(token!(e.constness))
        .or(token!(e.movability))
        .or(token!(e.asyncness))
        .or(token!(e.capture))
        .or(Some(e.or1_token.span)), match (&e.output, &*e.body) {
        (syn::ReturnType::Default, body) => body.last(),
        (_, Expr::Block(body)) if body.label.is_none() => body.last(),
        _ => None,
    };
    Const(e: ExprConst) Some(e.const_token.span), e.block.last();
    Continue(e: ExprContinue) Some(e.continue_token.span), Some(match &e.label {
        Some(label) => label.ident.span(),
        None => e.continue_token.span,
    });
    Field(e: ExprField) e.base.first(), Some(match &e.member {
        syn::Member::Named(name) => name.span(),
        syn::Member::Unnamed(index) => index.span,
    });
    ForLoop(e: ExprForLoop) label(e.label.as_ref()).or(Some(e.for_token.span)), e.body.last();
    If(e: ExprIf) Some(e.if_token.span), match &e.else_branch {
        Some((_, other)) if matches!(&**other, Expr::If(_) | Expr::Block(_)) => other.last(),
        Some(_) => None,
        None => e.then_branch.last(),
    };
    Index(e: ExprIndex) e.expr.first(), Some(e.bracket_token.span.join());
    Infer(e: ExprInfer) Some(e.underscore_token.span), Some(e.underscore_token.span);
    Let(e: ExprLet) Some(e.let_token.span), e.expr.last();
    Lit(e: ExprLit) Some(e.lit.span()), Some(e.lit.span());
    Loop(e: ExprLoop) label(e.label.as_ref()).or(Some(e.loop_token.span)), e.body.last();
    Macro(e: ExprMacro) path_first(None, &e.mac.path), Some(delimiter(&e.mac));
    Match(e: ExprMatch) Some(e.match_token.span), Some(e.brace_token.span.join());
    MethodCall(e: ExprMethodCall) e.receiver.first(), Some(e.paren_token.span.join());
    Paren(e: ExprParen) Some(e.paren_token.span.join()), Some(e.paren_token.span.join());
    Path(e: ExprPath) path_first(e.qself.as_ref(), &e.path), path_last(e.qself.as_ref(), &e.path);
    Range(e: ExprRange) match (&e.start, &e.limits) {
        (Some(start), _) => start.first(),
        (None, syn::RangeLimits::HalfOpen(t)) => Some(t.spans[0]),
        (None, syn::RangeLimits::Closed(t)) => Some(t.spans[0]),
    }, match (&e.end, &e.limits) {
        (Some(end), _) => end.last(),
        (None, syn::RangeLimits::HalfOpen(t)) => Some(t.spans[1]),
        (None, syn::RangeLimits::Closed(t)) => Some(t.spans[2]),
    };
    RawAddr(e: ExprRawAddr) Some(e.and_token.span), e.expr.last();
    Reference(e: ExprReference) Some(e.and_token.span), e.expr.last();
    Repeat(e: ExprRepeat) Some(e.bracket_token.span.join()), Some(e.bracket_token.span.join());
    Return(e: ExprReturn) Some(e.return_token.span), match &e.expr {
        Some(value) => value.last(),
        None => Some(e.return_token.span),
    };
    Struct(e: ExprStruct) path_first(e.qself.as_ref(), &e.path), Some(e.brace_token.span.join());
    Try(e: ExprTry) e.expr.first(), Some(e.question_token.span);
    Tuple(e: ExprTuple) Some(e.paren_token.span.join()), Some(e.paren_token.span.join());
    Unary(e: ExprUnary) Some(match &e.op {
        syn::UnOp::Deref(t) => t.span,
        syn::UnOp::Not(t) => t.span,
        syn::UnOp::Neg(t) => t.span,
        _ => return None,
    }), e.expr.last();
    Unsafe(e: ExprUnsafe) Some(e.unsafe_token.span), e.block.last();
    While(e: ExprWhile) label(e.label.as_ref()).or(Some(e.while_token.span)), e.body.last();
}

impl Spanned for Expr {
    fn span(&self) -> Span {
        whole(self)
    }
}

/// The other nodes that hold code.
macro_rules! nodes {
    ($($node:ident: $ty:ident => $first:expr, $last:expr;)*) => {
        $(impl Ends for syn::$ty {
            fn first(&self) -> Option<Span> {
                let $node = self;
                $first
            }

            fn last(&self) -> Option<Span> {
                let $node = self;
                $last
            }
        }

        impl Spanned for syn::$ty {
            fn span(&self) -> Span {
                whole(self)
            }
        })*
    };
}

nodes! {
    b: Block => Some(b.brace_token.span.join()), Some(b.brace_token.span.join());
    l: Local => attr(&l.attrs).or(Some(l.let_token.span)), Some(l.semi_token.span);
    a: Arm => attr(&a.attrs).or_else(|| Some(Printed::span(&a.pat))), match &a.comma {
        Some(comma) => Some(comma.span),
        None => a.body.last(),
    };
    s: Signature => token!(s.constness)
        .or(token!(s.asyncness))
        .or(token!(s.unsafety))
        .or(s.abi.as_ref().map(|abi| abi.extern_token.span))
        .or(Some(s.fn_token.span)), Some(match (&s.generics.where_clause, &s.output) {
        (Some(w), _) if !w.predicates.is_empty() => Printed::span(w),
        (_, syn::ReturnType::Type(_, ty)) => Printed::span(ty),
        (_, syn::ReturnType::Default) => s.paren_token.span.join(),
    });
    f: ItemFn => attr(&f.attrs).or(vis(&f.vis)).or_else(|| f.sig.first()), f.block.last();
    f: ImplItemFn => attr(&f.attrs)
        .or(vis(&f.vis))
        .or(token!(f.defaultness))
        .or_else(|| f.sig.first()), f.block.last();
    f: TraitItemFn => attr(&f.attrs).or_else(|| f.sig.first()), match &f.default {
        Some(block) => block.last(),
        None => token!(f.semi_token),
    };
    i: ItemImpl => attr(&i.attrs)
        .or(token!(i.defaultness))
        .or(token!(i.unsafety))
        .or(Some(i.impl_token.span)), Some(i.brace_token.span.join());
    m: ItemMod => attr(&m.attrs)
        .or(vis(&m.vis))
        .or(token!(m.unsafety))
        .or(Some(m.mod_token.span)), match &m.content {
        Some((brace, _)) => Some(brace.span.join()),
        None => token!(m.semi),
    };
    t: ItemTrait => attr(&t.attrs)
        .or(vis(&t.vis))
        .or(token!(t.unsafety))
        .or(token!(t.auto_token))
        .or(Some(t.trait_token.span)), Some(t.brace_token.span.join());
    e: ItemEnum => attr(&e.attrs).or(vis(&e.vis)).or(Some(e.enum_token.span)),
        Some(e.brace_token.span.join());
    s: ItemStruct => attr(&s.attrs).or(vis(&s.vis)).or(Some(s.struct_token.span)), match &s.fields {
        syn::Fields::Named(fields) => Some(fields.brace_token.span.join()),
        _ => token!(s.semi_token),
    };
    u: ItemUnion => attr(&u.attrs).or(vis(&u.vis)).or(Some(u.union_token.span)),
        Some(u.fields.brace_token.span.join());
    u: ItemUse => attr(&u.attrs).or(vis(&u.vis)).or(Some(u.use_token.span)),
        Some(u.semi_token.span);
    t: ItemType => attr(&t.attrs).or(vis(&t.vis)).or(Some(t.type_token.span)),
        Some(t.semi_token.span);
    c: ItemConst => attr(&c.attrs).or(vis(&c.vis)).or(Some(c.const_token.span)),
        Some(c.semi_token.span);
    s: ItemStatic => attr(&s.attrs).or(vis(&s.vis)).or(Some(s.static_token.span)),
        Some(s.semi_token.span);
    c: ImplItemConst => attr(&c.attrs)
        .or(vis(&c.vis))
        .or(token!(c.defaultness))
        .or(Some(c.const_token.span)), Some(c.semi_token.span);
    c: TraitItemConst => attr(&c.attrs).or(Some(c.const_token.span)), Some(c.semi_token.span);
}

impl Ends for syn::Stmt {
    fn first(&self) -> Option<Span> {
        match self {
            Self::Local(local) => local.first(),
            Self::Expr(expr, _) => expr.first(),
            Self::Item(_) | Self::Macro(_) => None,
        }
    }

    fn last(&self) -> Option<Span> {
        match self {
            Self::Local(local) => local.last(),
            Self::Expr(_, Some(semi)) => Some(semi.span),
            Self::Expr(expr, None) => expr.last(),
            Self::Item(_) | Self::Macro(_) => None,
        }
    }
}

impl Spanned for syn::Stmt {
    fn span(&self) -> Span {
        whole(self)
    }
}

/// Small nodes, printed for their span.
macro_rules! printed {
    ($($ty:ident)*) => {
        $(impl Spanned for syn::$ty {
            fn span(&self) -> Span {
                Printed::span(self)
            }
        })*
    };
}

printed! { Attribute BinOp Field Member Pat Path Type UnOp }

#[cfg(test)]
mod tests {
    use super::*;
    use syn::visit::{self, Visit};

    /// Compares every node with what printing it gives.
    #[derive(Default)]
    struct Compare {
        seen: usize,
        wrong: Vec<String>,
    }

    impl Compare {
        fn node(&mut self, node: &(impl Spanned + Printed + quote::ToTokens)) {
            let (got, want) = (Spanned::span(node), Printed::span(node));
            self.seen += 1;
            if (got.start(), got.end()) != (want.start(), want.end()) {
                self.wrong.push(format!(
                    "{:?}..{:?} for {:?}..{:?}: {}",
                    got.start(),
                    got.end(),
                    want.start(),
                    want.end(),
                    node.to_token_stream()
                ));
            }
        }
    }

    macro_rules! compare {
        ($($visit:ident: $ty:ident)*) => {
            impl<'a> Visit<'a> for Compare {
                $(fn $visit(&mut self, node: &'a syn::$ty) {
                    self.node(node);
                    visit::$visit(self, node);
                })*

                fn visit_macro(&mut self, mac: &'a syn::Macro) {
                    let args = syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated;
                    for arg in mac.parse_body_with(args).iter().flatten() {
                        self.visit_expr(arg);
                    }
                }
            }
        };
    }

    compare! {
        visit_expr: Expr
        visit_stmt: Stmt
        visit_block: Block
        visit_local: Local
        visit_arm: Arm
        visit_signature: Signature
        visit_item_fn: ItemFn
        visit_impl_item_fn: ImplItemFn
        visit_trait_item_fn: TraitItemFn
        visit_item_impl: ItemImpl
        visit_item_mod: ItemMod
        visit_item_trait: ItemTrait
        visit_item_enum: ItemEnum
        visit_item_struct: ItemStruct
        visit_item_union: ItemUnion
        visit_item_use: ItemUse
        visit_item_type: ItemType
        visit_item_const: ItemConst
        visit_item_static: ItemStatic
        visit_impl_item_const: ImplItemConst
        visit_trait_item_const: TraitItemConst
        visit_expr_method_call: ExprMethodCall
        visit_expr_call: ExprCall
        visit_expr_closure: ExprClosure
        visit_expr_if: ExprIf
    }

    fn compare(text: &str) -> Option<Compare> {
        let mut compare = Compare::default();
        compare.visit_file(&syn::parse_file(text).ok()?);
        proc_macro2::extra::invalidate_current_thread_spans();
        Some(compare)
    }

    #[test]
    fn spans_are_those_of_the_printed_nodes() {
        let sample = r##"
            #![allow(unused)]
            /// 문서
            #[inline] pub(crate) const unsafe extern "C" fn f<T>(a: T) -> Vec<T> where T: Copy { a }
            fn w() where {} async fn g() -> fn(u8) -> u8 { h }
            pub trait A<T>: B where T: C { #[x] fn a(&self); fn b() -> u8 { 1 } const N: usize; }
            unsafe impl<T> A<T> for (T,) { pub const N: usize = 1; default fn a(&self) {} type X = u8; }
            pub struct U; struct V(u8) where u8: Copy; struct W { a: u8 } union Z { a: u8 }
            mod m; #[cfg(x)] pub mod n { #![y] use a::{b, c as d}; static S: &str = "가나"; type Y = u8; }
            enum E { A = 1, B }
            fn exprs() {
                let a = #[attr] x.y(); #[attr] let b = -1.5_f32.abs() as u8 as Vec<u8>;
                #[attr] a + b; #[attr] (a.b = c); let c = #[attr] { 1 };
                a = b = c..d; ..; ..=e; a..; &raw const a.b; &mut *a[1][2]; !&&b?;
                'l: loop { break 'l a.await; } 'm: for x in y { continue 'm } while let Some(x) = y {}
                'k: { break 'k } let d = loop { break; continue };
                let Some(e) = f else { return }; return a.b.0.1;
                let c = for<'a> move |x: &'a u8| -> u8 { x }; async move || {}; static || a::<B>::c;
                let i = if a { b } else if let C { .. } = d && e { f } else { g }.h();
                (match x { #[a] A | B if c => d, C => { e } _ => |a| b, }).c::<D>(1, 2);
                <A as B>::c(<D>::e, ::f::g, h::<I>, [1; 2], [3, 4], (5,), J::<K> { l, ..m });
                unsafe { a! { b } } const { 1 } async {}; println!("{}", a.b(c)[d]); vec![e, f.g()?];
                a < b || !c == d; x as fn() -> u8; "가" .나(); /* 다 */ 라.마 /* 바 */ ;
            }
        "##;
        let got = compare(sample).expect("the sample parses");
        assert_eq!(got.wrong, Vec::<String>::new());
        assert!(got.seen > 200, "{}", got.seen);
        for file in [
            "syntax.rs",
            "syntax/spans.rs",
            "syntax/visit.rs",
            "pipeline.rs",
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(file);
            let text = std::fs::read_to_string(&path).expect("source");
            assert_eq!(
                compare(&text).expect(file).wrong,
                Vec::<String>::new(),
                "{file}"
            );
        }
    }
}
