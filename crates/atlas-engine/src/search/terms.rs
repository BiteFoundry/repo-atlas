const SUFFIX: [&str; 21] = [
    "에서는",
    "에서",
    "으로",
    "하면",
    "되는",
    "하는",
    "어디야",
    "어디서",
    "까지",
    "부터",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "에",
    "의",
    "도",
    "로",
    "야",
];

pub(super) const STOP: [&str; 44] = [
    "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how", "if",
    "in", "into", "is", "it", "its", "me", "my", "of", "on", "or", "our", "rs", "so", "that",
    "the", "their", "them", "then", "there", "this", "to", "was", "we", "what", "when", "where",
    "which", "who", "why", "with",
];

fn hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// A Hangul run without one particle or ending, when at least two syllables are left. Every
/// syllable takes three bytes, so lengths are compared in bytes.
fn strip_particle(run: &str) -> &str {
    for s in SUFFIX {
        if run.len() > s.len() + 3 && run.ends_with(s) {
            return &run[..run.len() - s.len()];
        }
    }
    run
}

/// Cuts a plural `s` from the lowercase ASCII word in `buf` (`chapters` → `chapter`,
/// `entries` → `entry`; `class`, `status`, `analysis` stay).
fn stem(buf: &mut String) {
    let n = buf.len();
    if n > 3 && buf.bytes().all(|b| b.is_ascii_lowercase()) && buf.ends_with('s') {
        if buf.ends_with("ies") && n > 4 {
            buf.truncate(n - 3);
            buf.push('y');
        } else if !(buf.ends_with("ss") || buf.ends_with("us") || buf.ends_with("is")) {
            buf.truncate(n - 1);
        }
    }
}

fn push_ascii(word: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    if word.len() < 2 {
        return;
    }
    buf.clear();
    buf.push_str(word);
    buf.make_ascii_lowercase();
    if STOP.binary_search(&buf.as_str()).is_ok() {
        return;
    }
    stem(buf);
    emit(buf);
}

/// One ASCII word (letters, digits, `_`): its `_` and CamelCase parts, then, when it has more than
/// one part, the whole word. A destructor or operator name ([`runs`]) is first one term as it is
/// written (`~foo`, `operator|=`), then its word.
pub(super) fn ascii_terms(word: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let word = match word.find(|c| !plain(c)) {
        None => word,
        Some(at) => {
            buf.clear();
            buf.push_str(word);
            buf.make_ascii_lowercase();
            emit(buf);
            if at == 0 { &word[1..] } else { &word[..at] }
        }
    };
    let mut parts = 0;
    for piece in word.split('_').filter(|p| !p.is_empty()) {
        let c = piece.as_bytes();
        let mut start = 0;
        for i in 1..c.len() {
            let lower_to_upper = !c[i - 1].is_ascii_uppercase() && c[i].is_ascii_uppercase();
            let acronym_end = c[i - 1].is_ascii_uppercase()
                && c[i].is_ascii_uppercase()
                && c.get(i + 1).is_some_and(u8::is_ascii_lowercase);
            if lower_to_upper || acronym_end {
                push_ascii(&piece[start..i], buf, emit);
                parts += 1;
                start = i;
            }
        }
        push_ascii(&piece[start..], buf, emit);
        parts += 1;
    }
    if parts > 1 {
        push_ascii(word.trim_matches('_'), buf, emit);
    }
}

/// One Hangul run without its particle: character bigrams, or the syllable when one is left (unless
/// it is a particle itself, as in `WAL은`).
pub(super) fn hangul_terms(run: &str, emit: &mut impl FnMut(&str)) {
    let run = strip_particle(run);
    if run.len() == 3 && !SUFFIX.contains(&run) {
        emit(run);
    }
    for at in (0..run.len().saturating_sub(3)).step_by(3) {
        emit(&run[at..at + 6]);
    }
}

/// Every term of `text` in order, repeats kept. `buf` is scratch space for lowercase words.
fn analyze(text: &str, buf: &mut String, emit: &mut impl FnMut(&str)) {
    runs(text, &mut |run, korean| {
        if korean {
            hangul_terms(run, emit);
        } else {
            ascii_terms(run, buf, emit);
        }
    });
}

/// The operator symbols that stay in one run with the word `operator` before them, longest first.
pub(super) const OPERATORS: [&str; 26] = [
    "<=>", "|=", "==", "!=", "<=", ">=", "<<", ">>", "+=", "-=", "*=", "/=", "()", "[]", "->", "+",
    "-", "*", "/", "<", ">", "=", "!", "&", "|", "^",
];

/// The runs of `text` that [`analyze`] makes terms of, in order: an ASCII word (letters, digits,
/// `_`) or a Hangul run (`true`). A `~` right before a word is part of it (`~Foo`), and so is an
/// operator symbol right after the word `operator` (`operator|=`). A run's terms depend on the run
/// alone.
pub(super) fn runs<'t>(text: &'t str, each: &mut impl FnMut(&'t str, bool)) {
    // the current run: its start, and whether it is Hangul
    let mut run: Option<(usize, bool)> = None;
    let mut flush = |from: Option<(usize, bool)>, to: usize| {
        if let Some((s, korean)) = from {
            each(&text[s..to], korean);
        }
    };
    // where the operator symbol that ended the last run ends
    let mut symbol_end = 0;
    for (i, ch) in text.char_indices() {
        if i < symbol_end {
            continue;
        }
        let rest = &text[i..];
        let word_next = |at: usize| {
            (rest[at..].bytes().next()).is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        };
        let k = if ch.is_ascii_alphanumeric() || ch == '_' {
            Some(false)
        } else if hangul(ch) {
            Some(true)
        } else if ch == '~' && word_next(1) {
            flush(run, i);
            run = Some((i, false));
            continue;
        } else {
            if let Some((s, false)) = run
                && &text[s..i] == "operator"
                && let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op))
            {
                symbol_end = i + op.len();
                flush(run.take(), symbol_end);
                continue;
            }
            None
        };
        match (run, k) {
            (Some((_, a)), Some(b)) if a == b => {}
            _ => {
                flush(run, i);
                run = k.map(|k| (i, k));
            }
        }
    }
    flush(run, text.len());
}

/// The query's words, each as its terms (each once in a word), and whether it is a Hangul word.
pub(super) fn query_words(query: &str) -> Vec<(Vec<String>, bool)> {
    let mut words: Vec<(Vec<String>, bool)> = Vec::new();
    let mut buf = String::new();
    // each run is a word: `fsync한다` is an ASCII word and a Hangul one
    runs(query, &mut |w, korean| {
        let mut terms: Vec<String> = Vec::new();
        analyze(w, &mut buf, &mut |t| {
            if !terms.iter().any(|o| o == t) {
                terms.push(t.to_string());
            }
        });
        if !terms.is_empty() {
            words.push((terms, korean));
        }
    });
    words
}

/// The query's terms, each once, in order of first appearance.
pub fn tokens(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    analyze(query, &mut String::new(), &mut |t| {
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    });
    out
}
