//! The ESTree-shaped tree the resolver walks, lowered from `oxc_ast` while the file's
//! `Allocator` is alive, so nothing from the arena outlives the parse.
//!
//! A node keeps its ESTree `type`, the field it sits in, its span and its child nodes in ESTree
//! field order. A list field is one `LIST` node holding the items, with `null` holes as nodes
//! of no kind. Only what the resolver reads is kept: string values, the flags below, and the
//! type shapes `ty()` reads; other types are `TSType` nodes over their nested types.
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};
use std::ops::Index;

const LIST: u8 = 1;
/// A computed `MemberExpression` (`a[b]`).
pub(crate) const COMPUTED: u8 = 2;
/// A static class member.
pub(crate) const STATIC: u8 = 4;
/// An arrow function whose body is an expression.
pub(crate) const EXPRESSION: u8 = 8;
/// A `get` method definition.
pub(crate) const GET: u8 = 16;
/// A `set` method definition.
pub(crate) const SET: u8 = 32;
/// An `instanceof` binary expression.
pub(crate) const INSTANCEOF: u8 = 64;

#[derive(Default)]
pub(crate) struct Node {
    kind: &'static str,
    field: &'static str,
    start: u32,
    pub end: u32,
    flags: u8,
    /// Identifier name, string literal value, or template element `cooked` value.
    text: Option<Box<str>>,
    kids: Vec<Node>,
}

pub(crate) static NULL: Node = Node {
    kind: "",
    field: "",
    start: 0,
    end: 0,
    flags: 0,
    text: None,
    kids: Vec::new(),
};

impl Index<&str> for Node {
    type Output = Node;
    fn index(&self, field: &str) -> &Node {
        self.get(field).unwrap_or(&NULL)
    }
}

impl Index<usize> for Node {
    type Output = Node;
    fn index(&self, i: usize) -> &Node {
        items(self).nth(i).unwrap_or(&NULL)
    }
}

impl Node {
    /// The child in `field`, `None` when the node has no such field.
    pub fn get(&self, field: &str) -> Option<&Node> {
        self.kids.iter().find(|kid| kid.field == field)
    }

    pub fn is_null(&self) -> bool {
        self.kind.is_empty() && !self.has(LIST)
    }

    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// The `value` of a string literal.
    pub fn string(&self) -> Option<&str> {
        self.text.as_deref().filter(|_| self.kind == "Literal")
    }

    /// The `cooked` value of a template element.
    pub fn cooked(&self) -> Option<&str> {
        self.text
            .as_deref()
            .filter(|_| self.kind == "TemplateElement")
    }

    fn with(mut self, field: &'static str, mut kid: Node) -> Self {
        kid.field = field;
        self.kids.push(kid);
        self
    }

    fn opt(self, field: &'static str, kid: Option<Node>) -> Self {
        match kid {
            Some(kid) => self.with(field, kid),
            None => self,
        }
    }

    fn list(self, field: &'static str, items: impl IntoIterator<Item = Node>) -> Self {
        let kids: Vec<_> = items.into_iter().collect();
        if kids.is_empty() {
            return self;
        }
        self.with(
            field,
            Node {
                flags: LIST,
                kids,
                ..Node::default()
            },
        )
    }

    fn flag(mut self, flag: u8, on: bool) -> Self {
        if on {
            self.flags |= flag;
        }
        self
    }
}

pub(crate) fn start(n: &Node) -> usize {
    n.start as usize
}
pub(crate) fn kind(n: &Node) -> &str {
    n.kind
}
/// An identifier's `name` or a string literal's `value`.
pub(crate) fn name(n: &Node) -> &str {
    match n.kind {
        "TemplateElement" => "",
        _ => n.text.as_deref().unwrap_or(""),
    }
}
pub(crate) fn items(n: &Node) -> std::slice::Iter<'_, Node> {
    if n.has(LIST) {
        n.kids.iter()
    } else {
        [].iter()
    }
}
/// The child nodes in field order, list items in place.
pub(crate) fn children(n: &Node) -> impl Iterator<Item = &Node> {
    n.kids
        .iter()
        .flat_map(|kid| {
            if kid.has(LIST) {
                kid.kids.as_slice()
            } else {
                std::slice::from_ref(kid)
            }
        })
        .filter(|kid| !kid.kind.is_empty())
}

fn node(kind: &'static str, span: Span) -> Node {
    Node {
        kind,
        start: span.start,
        end: span.end,
        ..Node::default()
    }
}

fn ident(kind: &'static str, span: Span, name: &str) -> Node {
    Node {
        text: Some(name.into()),
        ..node(kind, span)
    }
}

fn identifier(span: Span, name: &str) -> Node {
    ident("Identifier", span, name)
}

/// A JS string as UTF-8, each lone surrogate as U+FFFD.
fn lossy(text: Option<&str>, chars: impl Iterator<Item = Option<char>>) -> Box<str> {
    text.map_or_else(
        || chars.map(|c| c.unwrap_or('\u{FFFD}')).collect(),
        Box::from,
    )
}

fn string(s: &StringLiteral) -> Node {
    Node {
        text: Some(lossy(
            s.value.as_str(),
            s.value.chars().map(|c| c.to_char()),
        )),
        ..node("Literal", s.span)
    }
}

pub(crate) fn program(p: &Program) -> Node {
    node("Program", p.span).list("body", statements(&p.directives, &p.body))
}

fn statements<'b>(
    directives: &'b [Directive],
    body: &'b [Statement],
) -> impl Iterator<Item = Node> + 'b {
    directives
        .iter()
        .map(|d| node("ExpressionStatement", d.span).with("expression", string(&d.expression)))
        .chain(body.iter().map(statement))
}

fn block(b: &BlockStatement) -> Node {
    node("BlockStatement", b.span).list("body", b.body.iter().map(statement))
}

fn statement(s: &Statement) -> Node {
    // Each arm is a single call, so a deep tree costs one small frame here per level.
    match s {
        Statement::BlockStatement(b) => block(b),
        Statement::BreakStatement(b) => node("BreakStatement", b.span),
        Statement::ContinueStatement(c) => node("ContinueStatement", c.span),
        Statement::DebuggerStatement(d) => node("DebuggerStatement", d.span),
        Statement::EmptyStatement(e) => node("EmptyStatement", e.span),
        Statement::DoWhileStatement(d) => do_while(d),
        Statement::ExpressionStatement(e) => wrapper("ExpressionStatement", e.span, &e.expression),
        Statement::ForInStatement(f) => {
            for_in("ForInStatement", f.span, &f.left, &f.right, &f.body)
        }
        Statement::ForOfStatement(f) => {
            for_in("ForOfStatement", f.span, &f.left, &f.right, &f.body)
        }
        Statement::ForStatement(f) => for_statement(f),
        Statement::IfStatement(i) => if_statement(i),
        Statement::LabeledStatement(l) => body("LabeledStatement", l.span, &l.body),
        Statement::ReturnStatement(r) => {
            argument_of("ReturnStatement", r.span, r.argument.as_ref())
        }
        Statement::SwitchStatement(s) => switch(s),
        Statement::ThrowStatement(t) => unary("ThrowStatement", t.span, &t.argument),
        Statement::TryStatement(t) => try_statement(t),
        Statement::WhileStatement(w) => guarded("WhileStatement", w.span, "test", &w.test, &w.body),
        Statement::WithStatement(w) => {
            guarded("WithStatement", w.span, "object", &w.object, &w.body)
        }
        oxc_ast::match_declaration!(Statement) => declaration(s.to_declaration()),
        oxc_ast::match_module_declaration!(Statement) => {
            module_declaration(s.to_module_declaration())
        }
    }
}

fn body(kind: &'static str, span: Span, body: &Statement) -> Node {
    node(kind, span).with("body", statement(body))
}

fn guarded(
    kind: &'static str,
    span: Span,
    field: &'static str,
    test: &Expression,
    body: &Statement,
) -> Node {
    node(kind, span)
        .with(field, expression(test))
        .with("body", statement(body))
}

fn do_while(d: &DoWhileStatement) -> Node {
    body("DoWhileStatement", d.span, &d.body).with("test", expression(&d.test))
}

fn for_in(
    kind: &'static str,
    span: Span,
    left: &ForStatementLeft,
    right: &Expression,
    body: &Statement,
) -> Node {
    node(kind, span)
        .with("left", for_left(left))
        .with("right", expression(right))
        .with("body", statement(body))
}

fn for_statement(f: &ForStatement) -> Node {
    node("ForStatement", f.span)
        .opt("init", f.init.as_ref().map(for_init))
        .opt("test", f.test.as_ref().map(expression))
        .opt("update", f.update.as_ref().map(expression))
        .with("body", statement(&f.body))
}

fn if_statement(i: &IfStatement) -> Node {
    node("IfStatement", i.span)
        .with("test", expression(&i.test))
        .with("consequent", statement(&i.consequent))
        .opt("alternate", i.alternate.as_ref().map(statement))
}

fn argument_of(kind: &'static str, span: Span, argument: Option<&Expression>) -> Node {
    node(kind, span).opt("argument", argument.map(expression))
}

fn switch(s: &SwitchStatement) -> Node {
    node("SwitchStatement", s.span)
        .with("discriminant", expression(&s.discriminant))
        .list("cases", s.cases.iter().map(switch_case))
}

fn try_statement(t: &TryStatement) -> Node {
    node("TryStatement", t.span)
        .with("block", block(&t.block))
        .opt("handler", t.handler.as_deref().map(catch_clause))
        .opt("finalizer", t.finalizer.as_deref().map(block))
}

fn switch_case(c: &SwitchCase) -> Node {
    node("SwitchCase", c.span)
        .opt("test", c.test.as_ref().map(expression))
        .list("consequent", c.consequent.iter().map(statement))
}

fn catch_clause(c: &CatchClause) -> Node {
    let param = c.param.as_ref().map(|p| {
        pattern(&p.pattern).opt(
            "typeAnnotation",
            p.type_annotation.as_deref().map(annotation),
        )
    });
    node("CatchClause", c.span)
        .opt("param", param)
        .with("body", block(&c.body))
}

fn for_init(i: &ForStatementInit) -> Node {
    match i {
        ForStatementInit::VariableDeclaration(v) => variables(v),
        oxc_ast::match_expression!(ForStatementInit) => expression(i.to_expression()),
    }
}

fn for_left(l: &ForStatementLeft) -> Node {
    match l {
        ForStatementLeft::VariableDeclaration(v) => variables(v),
        oxc_ast::match_assignment_target!(ForStatementLeft) => target(l.to_assignment_target()),
    }
}

fn variables(v: &VariableDeclaration) -> Node {
    let declarator = |d: &VariableDeclarator| {
        let id = pattern(&d.id).opt(
            "typeAnnotation",
            d.type_annotation.as_deref().map(annotation),
        );
        node("VariableDeclarator", d.span)
            .with("id", id)
            .opt("init", d.init.as_ref().map(expression))
    };
    node("VariableDeclaration", v.span).list("declarations", v.declarations.iter().map(declarator))
}

fn declaration(d: &Declaration) -> Node {
    match d {
        Declaration::VariableDeclaration(v) => variables(v),
        Declaration::FunctionDeclaration(f) => function(f),
        Declaration::ClassDeclaration(c) => class(c),
        Declaration::TSTypeAliasDeclaration(t) => node("TSTypeAliasDeclaration", t.span)
            .with("id", identifier(t.id.span, &t.id.name))
            .opt(
                "typeParameters",
                t.type_parameters.as_deref().map(type_parameters),
            )
            .with("typeAnnotation", ts_type(&t.type_annotation)),
        Declaration::TSInterfaceDeclaration(i) => interface(i),
        Declaration::TSEnumDeclaration(e) => node("TSEnumDeclaration", e.span)
            .with("id", identifier(e.id.span, &e.id.name))
            .with(
                "body",
                node("TSEnumBody", e.body.span)
                    .list("members", e.body.members.iter().map(enum_member)),
            ),
        Declaration::TSExternalModuleDeclaration(m) => node("TSModuleDeclaration", m.span)
            .with("id", string(&m.id))
            .opt("body", m.body.as_deref().map(module_block)),
        Declaration::TSNamespaceDeclaration(n) => namespace(n),
        Declaration::TSGlobalDeclaration(g) => node("TSModuleDeclaration", g.span)
            .with("id", identifier(g.global_span, "global"))
            .with("body", module_block(&g.body)),
        Declaration::TSImportEqualsDeclaration(i) => {
            node("TSImportEqualsDeclaration", i.span).with("id", identifier(i.id.span, &i.id.name))
        }
    }
}

fn enum_member(m: &TSEnumMember) -> Node {
    let id = match &m.id {
        TSEnumMemberName::Identifier(i) => identifier(i.span, &i.name),
        TSEnumMemberName::String(s) | TSEnumMemberName::ComputedString(s) => string(s),
        TSEnumMemberName::ComputedTemplateString(t) => template(t),
    };
    node("TSEnumMember", m.span)
        .with("id", id)
        .opt("initializer", m.initializer.as_ref().map(expression))
}

fn module_block(b: &TSModuleBlock) -> Node {
    node("TSModuleBlock", b.span).list("body", statements(&b.directives, &b.body))
}

/// `namespace A.B.C {}` is one declaration with a qualified name and the innermost block.
fn namespace(n: &TSNamespaceDeclaration) -> Node {
    fn innermost<'b, 'a>(body: &'b TSNamespaceDeclarationBody<'a>) -> &'b TSModuleBlock<'a> {
        match body {
            TSNamespaceDeclarationBody::TSModuleBlock(b) => b,
            TSNamespaceDeclarationBody::TSNamespaceDeclaration(n) => innermost(&n.body),
        }
    }
    let id = match &n.body {
        TSNamespaceDeclarationBody::TSModuleBlock(_) => identifier(n.id.span, &n.id.name),
        TSNamespaceDeclarationBody::TSNamespaceDeclaration(_) => node("TSQualifiedName", n.id.span),
    };
    node("TSModuleDeclaration", n.span)
        .with("id", id)
        .with("body", module_block(innermost(&n.body)))
}

fn interface(i: &TSInterfaceDeclaration) -> Node {
    let extends = i.extends.iter().map(|h| {
        node("TSInterfaceHeritage", h.span)
            .with("expression", heritage_name(&h.type_name))
            .opt(
                "typeArguments",
                h.type_arguments.as_deref().map(type_arguments),
            )
    });
    node("TSInterfaceDeclaration", i.span)
        .with("id", identifier(i.id.span, &i.id.name))
        .opt(
            "typeParameters",
            i.type_parameters.as_deref().map(type_parameters),
        )
        .list("extends", extends)
        .with(
            "body",
            node("TSInterfaceBody", i.body.span).list("body", i.body.body.iter().map(signature)),
        )
}

fn module_declaration(m: &ModuleDeclaration) -> Node {
    match m {
        ModuleDeclaration::ImportDeclaration(i) => node("ImportDeclaration", i.span)
            .list(
                "specifiers",
                i.specifiers.iter().flatten().map(import_specifier),
            )
            .with("source", string(&i.source)),
        ModuleDeclaration::ExportAllDeclaration(e) => node("ExportAllDeclaration", e.span)
            .opt("exported", e.exported.as_ref().map(export_name))
            .with("source", string(&e.source)),
        ModuleDeclaration::ExportDefaultDeclaration(e) => node("ExportDefaultDeclaration", e.span)
            .with("declaration", default_declaration(&e.declaration)),
        ModuleDeclaration::ExportDeclaration(e) => {
            node("ExportNamedDeclaration", e.span).with("declaration", declaration(&e.declaration))
        }
        ModuleDeclaration::ExportNamedDeclaration(e) => node("ExportNamedDeclaration", e.span)
            .list("specifiers", e.specifiers.iter().map(export_specifier)),
        ModuleDeclaration::ExportFromDeclaration(e) => node("ExportNamedDeclaration", e.span)
            .list("specifiers", e.specifiers.iter().map(export_specifier))
            .with("source", string(&e.source)),
        ModuleDeclaration::TSExportAssignment(e) => {
            node("TSExportAssignment", e.span).with("expression", expression(&e.expression))
        }
        ModuleDeclaration::TSNamespaceExportDeclaration(e) => {
            node("TSNamespaceExportDeclaration", e.span)
        }
    }
}

fn import_specifier(s: &ImportDeclarationSpecifier) -> Node {
    match s {
        ImportDeclarationSpecifier::ImportSpecifier(s) => node("ImportSpecifier", s.span)
            .with("imported", export_name(&s.imported))
            .with("local", identifier(s.local.span, &s.local.name)),
        ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
            node("ImportDefaultSpecifier", s.span)
                .with("local", identifier(s.local.span, &s.local.name))
        }
        ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
            node("ImportNamespaceSpecifier", s.span)
                .with("local", identifier(s.local.span, &s.local.name))
        }
    }
}

fn export_specifier(s: &ExportSpecifier) -> Node {
    node("ExportSpecifier", s.span)
        .with("local", export_name(&s.local))
        .with("exported", export_name(&s.exported))
}

fn export_name(n: &ModuleExportName) -> Node {
    match n {
        ModuleExportName::IdentifierName(i) => identifier(i.span, &i.name),
        ModuleExportName::IdentifierReference(i) => identifier(i.span, &i.name),
        ModuleExportName::StringLiteral(s) => string(s),
    }
}

fn default_declaration(d: &ExportDefaultDeclarationKind) -> Node {
    match d {
        ExportDefaultDeclarationKind::FunctionDeclaration(f) => function(f),
        ExportDefaultDeclarationKind::ClassDeclaration(c) => class(c),
        ExportDefaultDeclarationKind::TSInterfaceDeclaration(i) => interface(i),
        oxc_ast::match_expression!(ExportDefaultDeclarationKind) => expression(d.to_expression()),
    }
}

fn expression(e: &Expression) -> Node {
    // Each arm is a single call, so a deep tree costs one small frame here per level.
    match e {
        Expression::BooleanLiteral(l) => node("Literal", l.span),
        Expression::NullLiteral(l) => node("Literal", l.span),
        Expression::NumericLiteral(l) => node("Literal", l.span),
        Expression::BigIntLiteral(l) => node("Literal", l.span),
        Expression::RegExpLiteral(l) => node("Literal", l.span),
        Expression::StringLiteral(s) => string(s),
        Expression::TemplateLiteral(t) => template(t),
        Expression::Identifier(i) => identifier(i.span, &i.name),
        Expression::Super(s) => node("Super", s.span),
        Expression::ThisExpression(t) => node("ThisExpression", t.span),
        Expression::ArrayExpression(a) => array(a),
        Expression::ObjectExpression(o) => object(o),
        Expression::ArrowFunctionExpression(a) => arrow(a),
        Expression::FunctionExpression(f) => function(f),
        Expression::ClassExpression(c) => class(c),
        Expression::CallExpression(c) => call(c),
        Expression::NewExpression(n) => new_expression(n),
        Expression::ChainExpression(c) => chain(c),
        Expression::TaggedTemplateExpression(t) => tagged_template(t),
        Expression::ImportExpression(i) => import_expression(i),
        Expression::ImportMeta(m) => meta(m.span, "import", "meta"),
        Expression::NewTarget(m) => meta(m.span, "new", "target"),
        Expression::JSXElement(j) => jsx_element(j),
        Expression::JSXFragment(f) => jsx_fragment(f),
        Expression::V8IntrinsicExpression(v) => intrinsic(v),
        oxc_ast::match_member_expression!(Expression) => member(e.to_member_expression()),
        Expression::AssignmentExpression(a) => assignment(a),
        Expression::BinaryExpression(b) => binary_expression(b),
        Expression::PrivateInExpression(p) => private_in(p),
        Expression::LogicalExpression(l) => logical(l),
        Expression::ConditionalExpression(c) => conditional(c),
        Expression::SequenceExpression(s) => sequence(s),
        Expression::UnaryExpression(u) => unary("UnaryExpression", u.span, &u.argument),
        Expression::AwaitExpression(a) => unary("AwaitExpression", a.span, &a.argument),
        Expression::UpdateExpression(u) => update(u),
        Expression::YieldExpression(y) => {
            argument_of("YieldExpression", y.span, y.argument.as_ref())
        }
        Expression::ParenthesizedExpression(p) => {
            wrapper("ParenthesizedExpression", p.span, &p.expression)
        }
        Expression::TSNonNullExpression(t) => wrapper("TSNonNullExpression", t.span, &t.expression),
        Expression::TSAsExpression(t) => {
            ts_as("TSAsExpression", t.span, &t.expression, &t.type_annotation)
        }
        Expression::TSSatisfiesExpression(t) => ts_as(
            "TSSatisfiesExpression",
            t.span,
            &t.expression,
            &t.type_annotation,
        ),
        Expression::TSTypeAssertion(t) => assertion(t),
        Expression::TSInstantiationExpression(t) => instantiation(t),
    }
}

fn array(a: &ArrayExpression) -> Node {
    node("ArrayExpression", a.span).list("elements", a.elements.iter().map(array_element))
}

fn new_expression(n: &NewExpression) -> Node {
    node("NewExpression", n.span)
        .with("callee", expression(&n.callee))
        .opt(
            "typeArguments",
            n.type_arguments.as_deref().map(type_arguments),
        )
        .list("arguments", n.arguments.iter().map(argument))
}

fn chain(c: &ChainExpression) -> Node {
    node("ChainExpression", c.span).with("expression", chain_element(&c.expression))
}

fn tagged_template(t: &TaggedTemplateExpression) -> Node {
    node("TaggedTemplateExpression", t.span)
        .with("tag", expression(&t.tag))
        .opt(
            "typeArguments",
            t.type_arguments.as_deref().map(type_arguments),
        )
        .with("quasi", template(&t.quasi))
}

fn import_expression(i: &ImportExpression) -> Node {
    node("ImportExpression", i.span)
        .with("source", expression(&i.source))
        .opt("options", i.options.as_ref().map(expression))
}

fn intrinsic(v: &V8IntrinsicExpression) -> Node {
    node("V8IntrinsicExpression", v.span).list("arguments", v.arguments.iter().map(argument))
}

fn assignment(a: &AssignmentExpression) -> Node {
    binary("AssignmentExpression", a.span, target(&a.left), &a.right)
}

fn binary_expression(b: &BinaryExpression) -> Node {
    binary("BinaryExpression", b.span, expression(&b.left), &b.right)
        .flag(INSTANCEOF, b.operator == BinaryOperator::Instanceof)
}

fn private_in(p: &PrivateInExpression) -> Node {
    let left = ident("PrivateIdentifier", p.left.span, &p.left.name);
    binary("BinaryExpression", p.span, left, &p.right)
}

fn logical(l: &LogicalExpression) -> Node {
    binary("LogicalExpression", l.span, expression(&l.left), &l.right)
}

fn conditional(c: &ConditionalExpression) -> Node {
    node("ConditionalExpression", c.span)
        .with("test", expression(&c.test))
        .with("consequent", expression(&c.consequent))
        .with("alternate", expression(&c.alternate))
}

fn sequence(s: &SequenceExpression) -> Node {
    node("SequenceExpression", s.span).list("expressions", s.expressions.iter().map(expression))
}

fn update(u: &UpdateExpression) -> Node {
    node("UpdateExpression", u.span).with("argument", simple_target(&u.argument))
}

fn assertion(t: &TSTypeAssertion) -> Node {
    node("TSTypeAssertion", t.span)
        .with("typeAnnotation", ts_type(&t.type_annotation))
        .with("expression", expression(&t.expression))
}

fn instantiation(t: &TSInstantiationExpression) -> Node {
    wrapper("TSInstantiationExpression", t.span, &t.expression)
        .with("typeArguments", type_arguments(&t.type_arguments))
}

fn unary(kind: &'static str, span: Span, argument: &Expression) -> Node {
    node(kind, span).with("argument", expression(argument))
}

fn binary(kind: &'static str, span: Span, left: Node, right: &Expression) -> Node {
    node(kind, span)
        .with("left", left)
        .with("right", expression(right))
}

fn wrapper(kind: &'static str, span: Span, inner: &Expression) -> Node {
    node(kind, span).with("expression", expression(inner))
}

fn ts_as(kind: &'static str, span: Span, inner: &Expression, ty: &TSType) -> Node {
    wrapper(kind, span, inner).with("typeAnnotation", ts_type(ty))
}

fn meta(span: Span, meta: &str, property: &str) -> Node {
    node("MetaProperty", span)
        .with("meta", identifier(span, meta))
        .with("property", identifier(span, property))
}

fn template(t: &TemplateLiteral) -> Node {
    let quasi = |q: &TemplateElement| Node {
        text: q
            .value
            .cooked
            .map(|c| lossy(c.as_str(), c.chars().map(|c| c.to_char()))),
        ..node("TemplateElement", q.span)
    };
    node("TemplateLiteral", t.span)
        .list("quasis", t.quasis.iter().map(quasi))
        .list("expressions", t.expressions.iter().map(expression))
}

fn member(m: &MemberExpression) -> Node {
    let (span, object, property) = match m {
        MemberExpression::ComputedMemberExpression(c) => {
            (c.span, &c.object, expression(&c.expression))
        }
        MemberExpression::StaticMemberExpression(s) => (
            s.span,
            &s.object,
            identifier(s.property.span, &s.property.name),
        ),
        MemberExpression::PrivateFieldExpression(p) => (
            p.span,
            &p.object,
            ident("PrivateIdentifier", p.field.span, &p.field.name),
        ),
    };
    node("MemberExpression", span)
        .with("object", expression(object))
        .with("property", property)
        .flag(COMPUTED, m.is_computed())
}

fn call(c: &CallExpression) -> Node {
    node("CallExpression", c.span)
        .with("callee", expression(&c.callee))
        .opt(
            "typeArguments",
            c.type_arguments.as_deref().map(type_arguments),
        )
        .list("arguments", c.arguments.iter().map(argument))
}

fn chain_element(c: &ChainElement) -> Node {
    match c {
        ChainElement::CallExpression(c) => call(c),
        ChainElement::TSNonNullExpression(t) => {
            wrapper("TSNonNullExpression", t.span, &t.expression)
        }
        oxc_ast::match_member_expression!(ChainElement) => member(c.to_member_expression()),
    }
}

fn spread(s: &SpreadElement) -> Node {
    node("SpreadElement", s.span).with("argument", expression(&s.argument))
}

fn argument(a: &Argument) -> Node {
    match a {
        Argument::SpreadElement(s) => spread(s),
        oxc_ast::match_expression!(Argument) => expression(a.to_expression()),
    }
}

fn array_element(e: &ArrayExpressionElement) -> Node {
    match e {
        ArrayExpressionElement::SpreadElement(s) => spread(s),
        ArrayExpressionElement::Elision(_) => Node::default(),
        oxc_ast::match_expression!(ArrayExpressionElement) => expression(e.to_expression()),
    }
}

fn object(o: &ObjectExpression) -> Node {
    let property = |p: &ObjectPropertyKind| match p {
        ObjectPropertyKind::ObjectProperty(p) => node("Property", p.span)
            .with("key", key(&p.key))
            .with("value", expression(&p.value)),
        ObjectPropertyKind::SpreadProperty(s) => spread(s),
    };
    node("ObjectExpression", o.span).list("properties", o.properties.iter().map(property))
}

fn key(k: &PropertyKey) -> Node {
    match k {
        PropertyKey::StaticIdentifier(i) => identifier(i.span, &i.name),
        PropertyKey::StaticStringLiteral(s) => string(s),
        PropertyKey::StaticNumericLiteral(n) => node("Literal", n.span),
        PropertyKey::StaticBigIntLiteral(b) => node("Literal", b.span),
        PropertyKey::PrivateIdentifier(p) => ident("PrivateIdentifier", p.span, &p.name),
        oxc_ast::match_expression!(PropertyKey) => expression(k.to_expression()),
    }
}

fn pattern(p: &BindingPattern) -> Node {
    match p {
        BindingPattern::BindingIdentifier(i) => identifier(i.span, &i.name),
        BindingPattern::ObjectPattern(o) => {
            let property = |p: &BindingProperty| {
                node("Property", p.span)
                    .with("key", key(&p.key))
                    .with("value", pattern(&p.value))
            };
            node("ObjectPattern", o.span).list(
                "properties",
                o.properties
                    .iter()
                    .map(property)
                    .chain(o.rest.as_deref().map(rest)),
            )
        }
        BindingPattern::ArrayPattern(a) => {
            let elements = a
                .elements
                .iter()
                .map(|e| e.as_ref().map_or_else(Node::default, pattern));
            node("ArrayPattern", a.span)
                .list("elements", elements.chain(a.rest.as_deref().map(rest)))
        }
        BindingPattern::AssignmentPattern(a) => node("AssignmentPattern", a.span)
            .with("left", pattern(&a.left))
            .with("right", expression(&a.right)),
    }
}

fn rest(r: &BindingRestElement) -> Node {
    node("RestElement", r.span).with("argument", pattern(&r.argument))
}

fn target(t: &AssignmentTarget) -> Node {
    match t {
        oxc_ast::match_simple_assignment_target!(AssignmentTarget) => {
            simple_target(t.to_simple_assignment_target())
        }
        AssignmentTarget::ArrayAssignmentTarget(a) => {
            let elements = a
                .elements
                .iter()
                .map(|e| e.as_ref().map_or_else(Node::default, maybe_default));
            let rest = a
                .rest
                .as_deref()
                .map(|r| node("RestElement", r.span).with("argument", target(&r.target)));
            node("ArrayPattern", a.span).list("elements", elements.chain(rest))
        }
        AssignmentTarget::ObjectAssignmentTarget(o) => {
            let rest = o
                .rest
                .as_deref()
                .map(|r| node("RestElement", r.span).with("argument", target(&r.target)));
            node("ObjectPattern", o.span).list(
                "properties",
                o.properties.iter().map(target_property).chain(rest),
            )
        }
    }
}

fn simple_target(t: &SimpleAssignmentTarget) -> Node {
    match t {
        SimpleAssignmentTarget::AssignmentTargetIdentifier(i) => identifier(i.span, &i.name),
        SimpleAssignmentTarget::TSAsExpression(t) => {
            ts_as("TSAsExpression", t.span, &t.expression, &t.type_annotation)
        }
        SimpleAssignmentTarget::TSSatisfiesExpression(t) => ts_as(
            "TSSatisfiesExpression",
            t.span,
            &t.expression,
            &t.type_annotation,
        ),
        SimpleAssignmentTarget::TSNonNullExpression(t) => {
            wrapper("TSNonNullExpression", t.span, &t.expression)
        }
        SimpleAssignmentTarget::TSTypeAssertion(t) => assertion(t),
        oxc_ast::match_member_expression!(SimpleAssignmentTarget) => {
            member(t.to_member_expression())
        }
    }
}

fn maybe_default(m: &AssignmentTargetMaybeDefault) -> Node {
    match m {
        AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
            node("AssignmentPattern", d.span)
                .with("left", target(&d.binding))
                .with("right", expression(&d.init))
        }
        oxc_ast::match_assignment_target!(AssignmentTargetMaybeDefault) => {
            target(m.to_assignment_target())
        }
    }
}

fn target_property(p: &AssignmentTargetProperty) -> Node {
    match p {
        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
            let binding = || identifier(p.binding.span, &p.binding.name);
            let value = p.init.as_ref().map_or_else(binding, |init| {
                node("AssignmentPattern", p.span)
                    .with("left", binding())
                    .with("right", expression(init))
            });
            node("Property", p.span)
                .with("key", binding())
                .with("value", value)
        }
        AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => node("Property", p.span)
            .with("key", key(&p.name))
            .with("value", maybe_default(&p.binding)),
    }
}

fn decorators<'b>(d: &'b [Decorator]) -> impl Iterator<Item = Node> + 'b {
    d.iter()
        .map(|d| wrapper("Decorator", d.span, &d.expression))
}

/// Function parameters as ESTree lists them: `this`, each parameter, then the rest element.
fn params<'b>(
    this: Option<&'b TSThisParameter>,
    p: &'b FormalParameters,
) -> impl Iterator<Item = Node> + 'b {
    let this = this.map(|t| {
        identifier(t.span, "this").opt(
            "typeAnnotation",
            t.type_annotation.as_deref().map(annotation),
        )
    });
    let rest = p.rest.as_deref().map(|r| {
        node("RestElement", r.span)
            .list("decorators", decorators(&r.decorators))
            .with("argument", pattern(&r.rest.argument))
            .opt(
                "typeAnnotation",
                r.type_annotation.as_deref().map(annotation),
            )
    });
    this.into_iter()
        .chain(p.items.iter().map(param))
        .chain(rest)
}

/// A parameter with modifiers is a `TSParameterProperty`; one with a default is an
/// `AssignmentPattern`. Decorators come first either way.
fn param(p: &FormalParameter) -> Node {
    let binding = pattern(&p.pattern).opt(
        "typeAnnotation",
        p.type_annotation.as_deref().map(annotation),
    );
    let binding = match &p.initializer {
        Some(init) => node("AssignmentPattern", p.span)
            .with("left", binding)
            .with("right", expression(init)),
        None => binding,
    };
    if p.has_modifier() {
        return node("TSParameterProperty", p.span)
            .list("decorators", decorators(&p.decorators))
            .with("parameter", binding);
    }
    let mut param = binding;
    let kids = std::mem::take(&mut param.kids);
    param = param.list("decorators", decorators(&p.decorators));
    param.kids.extend(kids);
    param
}

fn function(f: &Function) -> Node {
    let kind = match f.r#type {
        FunctionType::FunctionDeclaration => "FunctionDeclaration",
        FunctionType::FunctionExpression => "FunctionExpression",
        FunctionType::TSDeclareFunction => "TSDeclareFunction",
        FunctionType::TSEmptyBodyFunctionExpression => "TSEmptyBodyFunctionExpression",
    };
    let body = |b: &FunctionBody| {
        node("BlockStatement", b.span).list("body", statements(&b.directives, &b.statements))
    };
    node(kind, f.span)
        .opt("id", f.id.as_ref().map(|i| identifier(i.span, &i.name)))
        .opt(
            "typeParameters",
            f.type_parameters.as_deref().map(type_parameters),
        )
        .list("params", params(f.this_param.as_deref(), &f.params))
        .opt("returnType", f.return_type.as_deref().map(annotation))
        .opt("body", f.body.as_deref().map(body))
}

fn arrow(a: &ArrowFunctionExpression) -> Node {
    let body = match &a.body {
        ArrowFunctionBody::FunctionBody(b) => {
            node("BlockStatement", b.span).list("body", statements(&b.directives, &b.statements))
        }
        oxc_ast::match_expression!(ArrowFunctionBody) => expression(a.body.to_expression()),
    };
    node("ArrowFunctionExpression", a.span)
        .flag(EXPRESSION, a.is_expression())
        .opt(
            "typeParameters",
            a.type_parameters.as_deref().map(type_parameters),
        )
        .list("params", params(None, &a.params))
        .opt("returnType", a.return_type.as_deref().map(annotation))
        .with("body", body)
}

fn class(c: &Class) -> Node {
    let kind = match c.r#type {
        ClassType::ClassDeclaration => "ClassDeclaration",
        ClassType::ClassExpression => "ClassExpression",
    };
    let implements = c.implements.iter().map(|i| {
        node("TSClassImplements", i.span)
            .with("expression", heritage_name(&i.expression))
            .opt(
                "typeArguments",
                i.type_arguments.as_deref().map(type_arguments),
            )
    });
    let heritage = c.heritage.as_ref();
    node(kind, c.span)
        .list("decorators", decorators(&c.decorators))
        .opt("id", c.id.as_ref().map(|i| identifier(i.span, &i.name)))
        .opt(
            "typeParameters",
            c.type_parameters.as_deref().map(type_parameters),
        )
        .opt("superClass", heritage.map(|h| expression(&h.expression)))
        .opt(
            "superTypeArguments",
            heritage
                .and_then(|h| h.type_arguments.as_deref())
                .map(type_arguments),
        )
        .list("implements", implements)
        .with(
            "body",
            node("ClassBody", c.body.span).list("body", c.body.body.iter().map(class_element)),
        )
}

fn class_element(e: &ClassElement) -> Node {
    match e {
        ClassElement::StaticBlock(b) => {
            node("StaticBlock", b.span).list("body", b.body.iter().map(statement))
        }
        ClassElement::MethodDefinition(m) => {
            let kind = match m.r#type {
                MethodDefinitionType::MethodDefinition => "MethodDefinition",
                MethodDefinitionType::TSAbstractMethodDefinition => "TSAbstractMethodDefinition",
            };
            node(kind, m.span)
                .list("decorators", decorators(&m.decorators))
                .with("key", key(&m.key))
                .with("value", function(&m.value))
                .flag(GET, m.kind == MethodDefinitionKind::Get)
                .flag(SET, m.kind == MethodDefinitionKind::Set)
                .flag(STATIC, m.r#static)
        }
        ClassElement::PropertyDefinition(p) => {
            let kind = match p.r#type {
                PropertyDefinitionType::PropertyDefinition => "PropertyDefinition",
                PropertyDefinitionType::TSAbstractPropertyDefinition => {
                    "TSAbstractPropertyDefinition"
                }
            };
            field(
                kind,
                p.span,
                &p.decorators,
                &p.key,
                p.type_annotation.as_deref(),
                p.value.as_ref(),
            )
            .flag(STATIC, p.r#static)
        }
        ClassElement::AccessorProperty(p) => {
            let kind = match p.r#type {
                AccessorPropertyType::AccessorProperty => "AccessorProperty",
                AccessorPropertyType::TSAbstractAccessorProperty => "TSAbstractAccessorProperty",
            };
            field(
                kind,
                p.span,
                &p.decorators,
                &p.key,
                p.type_annotation.as_deref(),
                p.value.as_ref(),
            )
            .flag(STATIC, p.r#static)
        }
        ClassElement::TSIndexSignature(s) => index_signature(s),
    }
}

fn field(
    kind: &'static str,
    span: Span,
    decorated: &[Decorator],
    name: &PropertyKey,
    ty: Option<&TSTypeAnnotation>,
    value: Option<&Expression>,
) -> Node {
    node(kind, span)
        .list("decorators", decorators(decorated))
        .with("key", key(name))
        .opt("typeAnnotation", ty.map(annotation))
        .opt("value", value.map(expression))
}

fn jsx_element(e: &JSXElement) -> Node {
    let o = &e.opening_element;
    let opening = node("JSXOpeningElement", o.span)
        .with("name", jsx_name(&o.name))
        .opt(
            "typeArguments",
            o.type_arguments.as_deref().map(type_arguments),
        )
        .list("attributes", o.attributes.iter().map(jsx_attribute));
    node("JSXElement", e.span)
        .with("openingElement", opening)
        .list("children", e.children.iter().map(jsx_child))
}

fn jsx_fragment(f: &JSXFragment) -> Node {
    node("JSXFragment", f.span).list("children", f.children.iter().map(jsx_child))
}

fn jsx_ident(span: Span, name: &str) -> Node {
    ident("JSXIdentifier", span, name)
}

fn jsx_name(n: &JSXElementName) -> Node {
    match n {
        JSXElementName::Identifier(i) => jsx_ident(i.span, &i.name),
        JSXElementName::IdentifierReference(i) => jsx_ident(i.span, &i.name),
        JSXElementName::NamespacedName(n) => node("JSXNamespacedName", n.span)
            .with("namespace", jsx_ident(n.namespace.span, &n.namespace.name))
            .with("name", jsx_ident(n.name.span, &n.name.name)),
        JSXElementName::MemberExpression(m) => jsx_member(m),
        JSXElementName::ThisExpression(t) => jsx_ident(t.span, "this"),
    }
}

fn jsx_member(m: &JSXMemberExpression) -> Node {
    let object = match &m.object {
        JSXMemberExpressionObject::IdentifierReference(i) => jsx_ident(i.span, &i.name),
        JSXMemberExpressionObject::MemberExpression(m) => jsx_member(m),
        JSXMemberExpressionObject::ThisExpression(t) => jsx_ident(t.span, "this"),
    };
    node("JSXMemberExpression", m.span)
        .with("object", object)
        .with("property", jsx_ident(m.property.span, &m.property.name))
}

fn jsx_attribute(a: &JSXAttributeItem) -> Node {
    match a {
        JSXAttributeItem::Attribute(a) => {
            node("JSXAttribute", a.span).opt("value", a.value.as_ref().map(jsx_value))
        }
        JSXAttributeItem::SpreadAttribute(s) => {
            node("JSXSpreadAttribute", s.span).with("argument", expression(&s.argument))
        }
    }
}

fn jsx_value(v: &JSXAttributeValue) -> Node {
    match v {
        JSXAttributeValue::StringLiteral(s) => string(s),
        JSXAttributeValue::ExpressionContainer(c) => jsx_container(c),
        JSXAttributeValue::Element(e) => jsx_element(e),
        JSXAttributeValue::Fragment(f) => jsx_fragment(f),
    }
}

fn jsx_container(c: &JSXExpressionContainer) -> Node {
    let inner = match &c.expression {
        JSXExpression::EmptyExpression(e) => node("JSXEmptyExpression", e.span),
        oxc_ast::match_expression!(JSXExpression) => expression(c.expression.to_expression()),
    };
    node("JSXExpressionContainer", c.span).with("expression", inner)
}

fn jsx_child(c: &JSXChild) -> Node {
    match c {
        JSXChild::Text(t) => node("JSXText", t.span),
        JSXChild::Element(e) => jsx_element(e),
        JSXChild::Fragment(f) => jsx_fragment(f),
        JSXChild::ExpressionContainer(c) => jsx_container(c),
        JSXChild::Spread(s) => wrapper("JSXSpreadChild", s.span, &s.expression),
    }
}

fn annotation(a: &TSTypeAnnotation) -> Node {
    node("TSTypeAnnotation", a.span).with("typeAnnotation", ts_type(&a.type_annotation))
}

fn type_arguments(t: &TSTypeParameterInstantiation) -> Node {
    node("TSTypeParameterInstantiation", t.span).list("params", t.params.iter().map(ts_type))
}

fn type_parameters(d: &TSTypeParameterDeclaration) -> Node {
    node("TSTypeParameterDeclaration", d.span).list("params", d.params.iter().map(type_parameter))
}

fn type_parameter(p: &TSTypeParameter) -> Node {
    types(p.span, p.constraint.iter().chain(&p.default).map(ts_type))
}

/// A type `ty()` does not read, kept for the nested types and signature keys inside it.
fn types(span: Span, kids: impl IntoIterator<Item = Node>) -> Node {
    node("TSType", span).list("types", kids)
}

fn ts_type(t: &TSType) -> Node {
    match t {
        TSType::TSArrayType(a) => {
            node("TSArrayType", a.span).with("elementType", ts_type(&a.element_type))
        }
        TSType::TSUnionType(u) => {
            node("TSUnionType", u.span).list("types", u.types.iter().map(ts_type))
        }
        TSType::TSTypeReference(r) => node("TSTypeReference", r.span)
            .with("typeName", type_name(&r.type_name))
            .opt(
                "typeArguments",
                r.type_arguments.as_deref().map(type_arguments),
            ),
        TSType::TSIntersectionType(i) => types(i.span, i.types.iter().map(ts_type)),
        TSType::TSConditionalType(c) => types(
            c.span,
            [&c.check_type, &c.extends_type, &c.true_type, &c.false_type].map(ts_type),
        ),
        TSType::TSIndexedAccessType(i) => {
            types(i.span, [&i.object_type, &i.index_type].map(ts_type))
        }
        TSType::TSParenthesizedType(p) => types(p.span, [ts_type(&p.type_annotation)]),
        TSType::TSTypeOperatorType(o) => types(o.span, [ts_type(&o.type_annotation)]),
        TSType::TSTupleType(t) => types(t.span, t.element_types.iter().map(tuple_element)),
        TSType::TSNamedTupleMember(m) => types(m.span, [tuple_element(&m.element_type)]),
        TSType::TSTypeLiteral(l) => types(l.span, l.members.iter().map(signature)),
        TSType::TSFunctionType(f) => types(
            f.span,
            signature_parts(
                f.type_parameters.as_deref(),
                f.this_param.as_deref(),
                &f.params,
                Some(&f.return_type),
            ),
        ),
        TSType::TSConstructorType(c) => types(
            c.span,
            signature_parts(
                c.type_parameters.as_deref(),
                None,
                &c.params,
                Some(&c.return_type),
            ),
        ),
        TSType::TSMappedType(m) => types(
            m.span,
            std::iter::once(&m.constraint)
                .chain(&m.name_type)
                .chain(&m.type_annotation)
                .map(ts_type),
        ),
        TSType::TSInferType(i) => types(i.span, [type_parameter(&i.type_parameter)]),
        TSType::TSTypeQuery(q) => types(q.span, q.type_arguments.as_deref().map(type_arguments)),
        TSType::TSImportType(i) => types(i.span, i.type_arguments.as_deref().map(type_arguments)),
        TSType::TSTemplateLiteralType(l) => types(l.span, l.types.iter().map(ts_type)),
        TSType::TSTypePredicate(p) => types(p.span, p.type_annotation.as_deref().map(annotation)),
        TSType::JSDocNullableType(j) => types(j.span, [ts_type(&j.type_annotation)]),
        TSType::JSDocNonNullableType(j) => types(j.span, [ts_type(&j.type_annotation)]),
        _ => node("TSType", t.span()),
    }
}

fn tuple_element(e: &TSTupleElement) -> Node {
    match e {
        TSTupleElement::TSOptionalType(o) => types(o.span, [ts_type(&o.type_annotation)]),
        TSTupleElement::TSRestType(r) => types(r.span, [ts_type(&r.type_annotation)]),
        oxc_ast::match_ts_type!(TSTupleElement) => ts_type(e.to_ts_type()),
    }
}

fn type_name(n: &TSTypeName) -> Node {
    match n {
        TSTypeName::IdentifierReference(i) => identifier(i.span, &i.name),
        TSTypeName::QualifiedName(q) => node("TSQualifiedName", q.span)
            .with("left", type_name(&q.left))
            .with("right", identifier(q.right.span, &q.right.name)),
        TSTypeName::ThisExpression(t) => node("ThisExpression", t.span),
    }
}

/// The name in `implements` or interface `extends`, where `a.B` is a `MemberExpression`.
fn heritage_name(n: &TSTypeName) -> Node {
    match n {
        TSTypeName::QualifiedName(q) => node("MemberExpression", q.span)
            .with("object", heritage_name(&q.left))
            .with("property", identifier(q.right.span, &q.right.name)),
        _ => type_name(n),
    }
}

fn signature_parts<'b>(
    type_params: Option<&'b TSTypeParameterDeclaration>,
    this: Option<&'b TSThisParameter>,
    p: &'b FormalParameters,
    returns: Option<&'b TSTypeAnnotation>,
) -> impl Iterator<Item = Node> + 'b {
    type_params
        .map(type_parameters)
        .into_iter()
        .chain(params(this, p))
        .chain(returns.map(annotation))
}

fn signature(s: &TSSignature) -> Node {
    match s {
        TSSignature::TSIndexSignature(i) => index_signature(i),
        TSSignature::TSPropertySignature(p) => types(
            p.span,
            std::iter::once(key(&p.key)).chain(p.type_annotation.as_deref().map(annotation)),
        ),
        TSSignature::TSCallSignatureDeclaration(c) => types(
            c.span,
            signature_parts(
                c.type_parameters.as_deref(),
                c.this_param.as_deref(),
                &c.params,
                c.return_type.as_deref(),
            ),
        ),
        TSSignature::TSConstructSignatureDeclaration(c) => types(
            c.span,
            signature_parts(
                c.type_parameters.as_deref(),
                None,
                &c.params,
                c.return_type.as_deref(),
            ),
        ),
        TSSignature::TSMethodSignature(m) => types(
            m.span,
            std::iter::once(key(&m.key)).chain(signature_parts(
                m.type_parameters.as_deref(),
                m.this_param.as_deref(),
                &m.params,
                m.return_type.as_deref(),
            )),
        ),
    }
}

fn index_signature(i: &TSIndexSignature) -> Node {
    types(
        i.span,
        [&i.parameter.type_annotation, &i.type_annotation].map(|a| annotation(a)),
    )
}
