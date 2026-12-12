use super::{Problem, problem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tok {
    /// an identifier, number or quoted string (unquoted, escapes kept)
    Id(String),
    Punct(char),
    /// `->` or `--`
    Arrow,
}

fn bad(line: usize, why: &str) -> Problem {
    problem("dot_syntax", format!("graph.dot {line}번째 줄: {why}"))
}

struct Lexer {
    cs: Vec<char>,
    i: usize,
    line: usize,
    start_of_line: bool,
}

impl Lexer {
    fn skip_layout(&mut self, c: char) -> Result<bool, Problem> {
        if c == '\n' {
            self.line += 1;
            self.i += 1;
            self.start_of_line = true;
            return Ok(true);
        }
        if c.is_whitespace() {
            self.i += 1;
            return Ok(true);
        }
        // a line starting with # is a preprocessor line
        if c == '#' && self.start_of_line {
            self.skip_line();
            return Ok(true);
        }
        self.start_of_line = false;
        if c == '/' && self.cs.get(self.i + 1) == Some(&'/') {
            self.skip_line();
            return Ok(true);
        }
        if c == '/' && self.cs.get(self.i + 1) == Some(&'*') {
            self.block_comment()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn skip_line(&mut self) {
        while self.i < self.cs.len() && self.cs[self.i] != '\n' {
            self.i += 1;
        }
    }

    fn block_comment(&mut self) -> Result<(), Problem> {
        self.i += 2;
        while self.i < self.cs.len()
            && !(self.cs[self.i] == '*' && self.cs.get(self.i + 1) == Some(&'/'))
        {
            if self.cs[self.i] == '\n' {
                self.line += 1;
            }
            self.i += 1;
        }
        if self.i >= self.cs.len() {
            return Err(bad(self.line, "닫히지 않은 주석"));
        }
        self.i += 2;
        Ok(())
    }

    fn quoted(&mut self, out: &mut Vec<(Tok, usize)>) -> Result<(), Problem> {
        let at = self.line;
        let mut s = String::new();
        self.i += 1;
        loop {
            let Some(&d) = self.cs.get(self.i) else {
                return Err(bad(at, "닫히지 않은 문자열"));
            };
            self.i += 1;
            match d {
                '"' => break,
                '\\' => {
                    // a backslash before a line break continues the string
                    match self.cs.get(self.i) {
                        Some('\n') => {
                            self.line += 1;
                            self.i += 1;
                        }
                        Some(&e) => {
                            s.push('\\');
                            s.push(e);
                            self.i += 1;
                        }
                        None => {}
                    }
                }
                '\n' => {
                    self.line += 1;
                    s.push('\n');
                }
                _ => s.push(d),
            }
        }
        // "a" + "b" is one string
        match out.last_mut() {
            Some((Tok::Punct('+'), _)) => {
                out.pop();
                match out.last_mut() {
                    Some((Tok::Id(prev), _)) => prev.push_str(&s),
                    _ => return Err(bad(at, "+ 앞에 문자열이 없음")),
                }
            }
            _ => out.push((Tok::Id(s), at)),
        }

        Ok(())
    }

    fn html(&mut self) -> Result<Tok, Problem> {
        // an HTML string: kept as written, without the outer brackets
        let at = self.line;
        let mut depth = 0usize;
        let mut s = String::new();
        loop {
            let Some(&d) = self.cs.get(self.i) else {
                return Err(bad(at, "닫히지 않은 HTML 문자열"));
            };
            self.i += 1;
            match d {
                '<' => depth += 1,
                '>' => depth -= 1,
                '\n' => self.line += 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
            if !(d == '<' && depth == 1) {
                s.push(d);
            }
        }

        Ok(Tok::Id(s))
    }

    fn id(&mut self) -> Tok {
        let mut s = String::new();
        while self.i < self.cs.len() {
            let d = self.cs[self.i];
            let ok = d.is_alphanumeric()
                || d == '_'
                || d == '.'
                || !d.is_ascii()
                || (d == '-' && s.is_empty());
            if !ok {
                break;
            }
            s.push(d);
            self.i += 1;
        }

        Tok::Id(s)
    }

    fn token(&mut self, c: char) -> Result<Tok, Problem> {
        match c {
            '-' if matches!(self.cs.get(self.i + 1), Some('>' | '-')) => {
                self.i += 2;
                Ok(Tok::Arrow)
            }
            '<' => self.html(),
            c if c.is_alphanumeric() || matches!(c, '_' | '.' | '-') || !c.is_ascii() => {
                Ok(self.id())
            }
            c if "{}[]=;,:+".contains(c) => {
                self.i += 1;
                Ok(Tok::Punct(c))
            }
            _ => Err(bad(self.line, &format!("알 수 없는 글자 {c:?}"))),
        }
    }
}

pub(super) fn dot_tokens(text: &str) -> Result<Vec<(Tok, usize)>, Problem> {
    let mut lexer = Lexer {
        cs: text.chars().collect(),
        i: 0,
        line: 1,
        start_of_line: true,
    };
    let mut out = Vec::new();
    while let Some(&c) = lexer.cs.get(lexer.i) {
        if lexer.skip_layout(c)? {
            continue;
        }
        if c == '"' {
            lexer.quoted(&mut out)?;
        } else {
            let at = lexer.line;
            out.push((lexer.token(c)?, at));
        }
    }
    Ok(out)
}
