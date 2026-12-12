use super::{
    Problem,
    dot_lexer::{Tok, dot_tokens},
    problem,
};

/// The attributes of one DOT statement, as (name, value) in file order.
pub type Attrs = Vec<(String, String)>;

/// A DOT graph as statements: nodes and edges in file order, each with its own attributes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dot {
    /// node ids in first-appearance order, with the attributes of their node statements
    pub nodes: Vec<(String, Attrs)>,
    /// (from, to, attributes)
    pub edges: Vec<(String, String, Attrs)>,
}

struct DotParser {
    toks: Vec<(Tok, usize)>,
    at: usize,
    dot: Dot,
}

impl DotParser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at).map(|t| &t.0)
    }

    fn line(&self) -> usize {
        self.toks
            .get(self.at)
            .or(self.toks.last())
            .map_or(1, |t| t.1)
    }

    fn bad(&self, why: &str) -> Problem {
        problem(
            "dot_syntax",
            format!("graph.dot {}번째 줄: {why}", self.line()),
        )
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.at).map(|t| t.0.clone());
        self.at += 1;
        t
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Punct(c)) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn id(&mut self) -> Result<String, Problem> {
        match self.next() {
            Some(Tok::Id(s)) => Ok(s),
            _ => {
                self.at -= 1;
                Err(self.bad("이름이 와야 함"))
            }
        }
    }

    fn keyword(t: Option<&Tok>, k: &str) -> bool {
        matches!(t, Some(Tok::Id(s)) if s.eq_ignore_ascii_case(k))
    }
    /// `[a=b, c=d] [e=f]`, as many lists as there are
    fn attrs(&mut self) -> Result<Vec<(String, String)>, Problem> {
        let mut out = Vec::new();
        while self.eat('[') {
            loop {
                if self.eat(']') {
                    break;
                }
                let k = self.id()?;
                let v = if self.eat('=') {
                    self.id()?
                } else {
                    "true".into()
                };
                out.push((k, v));
                let _ = self.eat(',') || self.eat(';');
            }
        }
        Ok(out)
    }

    fn node(&mut self, id: &str, attrs: Vec<(String, String)>, legend: bool) {
        if legend {
            return;
        }
        match self.dot.nodes.iter_mut().find(|(n, _)| n == id) {
            Some((_, a)) => a.extend(attrs),
            None => self.dot.nodes.push((id.to_string(), attrs)),
        }
    }
    /// statements up to the closing brace
    fn stmts(&mut self, legend: bool) -> Result<(), Problem> {
        loop {
            match self.peek() {
                None => return Err(self.bad("닫는 } 가 없음")),
                Some(Tok::Punct('}')) => {
                    self.at += 1;
                    return Ok(());
                }
                Some(Tok::Punct(';')) => {
                    self.at += 1;
                }
                Some(Tok::Punct('{')) => {
                    self.at += 1;
                    self.stmts(legend)?;
                }
                t if Self::keyword(t, "subgraph") => {
                    self.at += 1;
                    let mut inner = legend;
                    if let Some(Tok::Id(name)) = self.peek() {
                        inner |= name.starts_with("cluster_legend");
                        self.at += 1;
                    }
                    if !self.eat('{') {
                        return Err(self.bad("subgraph 뒤에 { 가 와야 함"));
                    }
                    self.stmts(inner)?;
                }
                t if Self::keyword(t, "graph")
                    || Self::keyword(t, "node")
                    || Self::keyword(t, "edge") =>
                {
                    self.at += 1;
                    self.attrs()?;
                }
                Some(Tok::Id(_)) => self.node_or_edge(legend)?,
                _ => return Err(self.bad("문장이 와야 함")),
            }
        }
    }

    fn node_or_edge(&mut self, legend: bool) -> Result<(), Problem> {
        let first = self.id()?;
        if self.eat('=') {
            self.id()?;
            return Ok(());
        }
        let mut chain = vec![first];
        self.port()?;
        while self.peek() == Some(&Tok::Arrow) {
            self.at += 1;
            if self.peek() == Some(&Tok::Punct('{')) || Self::keyword(self.peek(), "subgraph") {
                return Err(self.bad("엣지 끝에 subgraph는 읽지 않음"));
            }
            chain.push(self.id()?);
            self.port()?;
        }
        let attrs = self.attrs()?;
        if chain.len() == 1 {
            self.node(&chain[0], attrs, legend);
        } else {
            for n in &chain {
                self.node(n, Vec::new(), legend);
            }
            if !legend {
                for w in chain.windows(2) {
                    self.dot
                        .edges
                        .push((w[0].clone(), w[1].clone(), attrs.clone()));
                }
            }
        }

        Ok(())
    }
    /// `:port` or `:port:compass` after a node id, ignored
    fn port(&mut self) -> Result<(), Problem> {
        while self.eat(':') {
            self.id()?;
        }
        Ok(())
    }
}

/// Reads a DOT graph: `[strict] (graph|digraph) [name] { … }`.
pub fn parse_dot(text: &str) -> Result<Dot, Problem> {
    let toks = dot_tokens(text)?;
    let mut p = DotParser {
        toks,
        at: 0,
        dot: Dot::default(),
    };
    if DotParser::keyword(p.peek(), "strict") {
        p.at += 1;
    }
    if !(DotParser::keyword(p.peek(), "digraph") || DotParser::keyword(p.peek(), "graph")) {
        return Err(p.bad("digraph로 시작해야 함"));
    }
    p.at += 1;
    if let Some(Tok::Id(_)) = p.peek() {
        p.at += 1;
    }
    if !p.eat('{') {
        return Err(p.bad("{ 가 와야 함"));
    }
    p.stmts(false)?;
    if p.at < p.toks.len() {
        return Err(p.bad("그래프가 끝난 뒤에 글자가 더 있음"));
    }
    Ok(p.dot)
}
