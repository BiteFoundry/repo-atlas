use std::borrow::Cow;

#[derive(Clone, Copy)]
pub(crate) struct At {
    pub line: u32,
    pub col: u32,
}
#[derive(Clone, Copy)]
pub(crate) struct Text<'a> {
    pub raw: &'a str,
    pub at: At,
}

pub(crate) struct Word<'a> {
    pub text: Text<'a>,
    pub value: Option<Cow<'a, str>>,
    pub var: Option<&'a str>,
    pub subs: Vec<Call<'a>>,
    pub bracket: bool,
    pub quoted: bool,
}
pub(crate) struct Call<'a> {
    pub code: Text<'a>,
    pub words: Vec<Word<'a>>,
    pub comment: Option<&'a str>,
}

impl Word<'_> {
    pub fn literal(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

impl<'a> Text<'a> {
    pub fn script(mut self) -> Vec<Call<'a>> {
        self.commands(None)
    }

    pub fn list(mut self) -> Vec<Word<'a>> {
        let mut words = Vec::new();
        while self.peek().is_some() {
            if !self.space(true) {
                words.push(self.word(None, true));
            }
        }
        words
    }

    pub fn expr_subs(mut self) -> Vec<Call<'a>> {
        let mut subs = Vec::new();
        while let Some(ch) = self.peek() {
            match ch {
                '{' => {
                    self.word(None, true);
                }
                '"' => subs.extend(self.word(None, false).subs),
                '[' => self.substitution(&mut subs),
                '$' => {
                    self.variable(&mut subs);
                }
                _ => self.escape_or_bump(),
            }
        }
        subs
    }

    fn peek(&self) -> Option<char> {
        self.raw.chars().next()
    }
    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.raw = &self.raw[ch.len_utf8()..];
        if ch == '\n' {
            self.at.line += 1;
            self.at.col = 1;
        } else {
            self.at.col += ch.len_utf8() as u32;
        }
        Some(ch)
    }
    fn since(&self, start: Text<'a>) -> Text<'a> {
        let len = start.raw.len() - self.raw.len();
        Text {
            raw: &start.raw[..len],
            ..start
        }
    }

    fn continuation(&self) -> bool {
        self.raw.starts_with("\\\n") || self.raw.starts_with("\\\r\n")
    }
    fn space(&mut self, list: bool) -> bool {
        if self.continuation() {
            self.escape();
            return true;
        }
        self.peek()
            .is_some_and(|ch| ch.is_ascii_whitespace() && (list || ch != '\n'))
            && self.bump().is_some()
    }

    fn commands(&mut self, end: Option<char>) -> Vec<Call<'a>> {
        let mut calls = Vec::new();
        let mut comment = None;
        while self.peek() != end && self.peek().is_some() {
            if self.space(false) {
                continue;
            }
            if matches!(self.peek(), Some('\n' | ';')) {
                self.bump();
                continue;
            }
            if self.peek() == Some('#') {
                self.bump();
                let start = *self;
                while !matches!(self.peek(), None | Some('\n')) {
                    self.escape_or_bump();
                }
                comment = self.since(start).raw.lines().next().map(str::trim);
                continue;
            }
            let start = *self;
            let mut words = Vec::new();
            while self.peek() != end && !matches!(self.peek(), None | Some('\n' | ';')) {
                if self.space(false) {
                    continue;
                }
                let expand = self.expansion(end);
                let word = self.word(end, false);
                if expand && word.literal() == Some(word.text.raw) {
                    words.extend(word.text.list());
                } else {
                    words.push(word);
                }
            }
            if !words.is_empty() {
                calls.push(Call {
                    code: self.since(start),
                    words,
                    comment: comment.take(),
                });
            }
        }
        calls
    }

    fn expansion(&mut self, end: Option<char>) -> bool {
        let Some(rest) = self.raw.strip_prefix("{*}") else {
            return false;
        };
        let next = Self { raw: rest, ..*self };
        if next.boundary(end, false) {
            return false;
        }
        self.raw = rest;
        self.at.col += 3;
        true
    }

    fn boundary(&self, end: Option<char>, list: bool) -> bool {
        self.peek()
            .is_none_or(|ch| ch.is_ascii_whitespace() || (!list && (ch == ';' || Some(ch) == end)))
            || self.continuation()
    }

    fn word(&mut self, end: Option<char>, list: bool) -> Word<'a> {
        let delimiter = self.peek().filter(|ch| matches!(ch, '{' | '"'));
        delimiter.map(|_| self.bump());
        let braced = delimiter == Some('{');
        let start = *self;
        let mut word = Word {
            text: start,
            value: None,
            var: None,
            subs: Vec::new(),
            bracket: false,
            quoted: delimiter == Some('"'),
        };

        word.value = if braced {
            Some(self.braced_value())
        } else {
            self.word_value(&mut word, end, list).map(Cow::Owned)
        };
        word.text = self.since(start);
        delimiter.map(|_| self.bump());
        word
    }

    /// The text up to the closing brace as written, but for backslash-newlines, which become one
    /// space; borrowed when there are none.
    fn braced_value(&mut self) -> Cow<'a, str> {
        let start = *self;
        let mut value: Option<String> = None;
        let mut copied = start;
        let mut depth = 1;
        while let Some(ch) = self.peek() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                '\\' if self.continuation() => {
                    let value = value.get_or_insert_default();
                    value.push_str(self.since(copied).raw);
                    value.push(self.escape());
                    copied = *self;
                    continue;
                }
                '\\' => {
                    self.bump();
                }
                _ => {}
            }
            self.bump();
        }
        match value {
            None => Cow::Borrowed(self.since(start).raw),
            Some(mut value) => {
                value.push_str(self.since(copied).raw);
                Cow::Owned(value)
            }
        }
    }

    fn word_value(&mut self, word: &mut Word<'a>, end: Option<char>, list: bool) -> Option<String> {
        let mut value = String::new();
        let mut dynamic = false;
        while let Some(ch) = self.peek() {
            if (word.quoted && ch == '"') || (!word.quoted && self.boundary(end, list)) {
                break;
            }
            let first = self.raw.len() == word.text.raw.len();
            word.var = None;
            word.bracket = false;
            match ch {
                '\\' => value.push(self.escape()),
                '[' if !list => {
                    self.substitution(&mut word.subs);
                    dynamic = true;
                    word.bracket = first;
                }
                '$' if !list => {
                    let var = self.variable(&mut word.subs);
                    dynamic |= var.is_some();
                    word.var = var.filter(|_| first);
                    if var.is_none() {
                        value.push('$');
                    }
                }
                _ => {
                    self.bump();
                    value.push(ch);
                }
            }
        }

        (!dynamic).then_some(value)
    }

    fn substitution(&mut self, subs: &mut Vec<Call<'a>>) {
        self.bump();
        subs.extend(self.commands(Some(']')));
        self.bump();
    }
    fn variable(&mut self, subs: &mut Vec<Call<'a>>) -> Option<&'a str> {
        self.bump();
        let start = *self;
        if self.peek() == Some('{') {
            self.bump();
            let start = *self;
            while !matches!(self.peek(), None | Some('}')) {
                self.bump();
            }
            let name = self.since(start).raw;
            self.bump();
            return Some(name);
        }
        while self
            .peek()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            || self.raw.starts_with("::")
        {
            if self.bump() == Some(':') {
                self.bump();
            }
        }
        let scalar = self.since(start).raw;
        if !scalar.is_empty() && self.peek() == Some('(') {
            self.bump();
            while !matches!(self.peek(), None | Some(')')) {
                if self.peek() == Some('[') {
                    self.substitution(subs);
                } else {
                    self.escape_or_bump();
                }
            }
            self.bump();
        }
        let name = self.since(start).raw;
        (!name.is_empty()).then_some(name)
    }

    fn escape_or_bump(&mut self) {
        if self.peek() == Some('\\') {
            self.escape();
        } else {
            self.bump();
        }
    }

    fn escape(&mut self) -> char {
        let continuation = self.continuation();
        self.bump();
        if continuation {
            while self.bump() != Some('\n') {}
            while matches!(self.peek(), Some(' ' | '\t')) {
                self.bump();
            }
            return ' ';
        }
        let ch = self.bump().unwrap_or('\\');
        match ch {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            _ => ch,
        }
    }
}

pub(crate) fn parse(raw: &str) -> Vec<Call<'_>> {
    let at = At { line: 1, col: 1 };
    Text { raw, at }.script()
}

#[cfg(test)]
mod tests;
