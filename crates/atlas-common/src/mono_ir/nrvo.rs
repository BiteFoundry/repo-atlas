use super::raw::{callee, operation};

#[derive(Default)]
pub(super) struct ReturnSlot {
    entry: usize,
    slot: Option<(String, usize)>,
    body: String,
}

impl ReturnSlot {
    pub(super) fn begin(&mut self, header: &str, first: usize) {
        self.entry = first;
        self.slot = header
            .contains(" sret(")
            .then(|| (header.to_owned(), first));
        self.body.clear();
    }

    pub(super) fn consume(&mut self, bytes: &[u8], line_no: usize) {
        if line_no == self.entry && self.slot.is_none() {
            if bytes.starts_with(b"entry:") {
                self.entry += 1;
            } else if bytes.trim_ascii_start().starts_with(b"%retval = alloca ") {
                self.slot = Some((String::new(), line_no));
            }
        }
        if self.slot.is_some() {
            self.body.push_str(&String::from_utf8_lossy(bytes));
        }
    }

    pub(super) fn finish(&mut self) -> Option<usize> {
        let (header, first) = self.slot.take()?;
        if !self.body.contains("store i1 true,") {
            return None;
        }
        nrvo_cleanup(&header, &self.body, first)
    }
}

/// For a register return, follow the final load back to Clang's named return
/// alloca, optionally through the GEP used to coerce a small aggregate.
fn returns_named_alloca(body: &str) -> Option<bool> {
    let mut tail = body.lines().rev().map(str::trim).filter(|s| !s.is_empty());
    let value = tail
        .next()?
        .strip_prefix("ret ")?
        .split(',')
        .next()?
        .split_whitespace()
        .last()?;
    let (result, load) = tail.next()?.split_once(" = load ")?;
    let ptr = load.split_once(", ptr ")?.1.split(',').next()?;
    Some(
        value == result
            && (ptr == "%retval"
                || tail
                    .next()?
                    .split_once(" = getelementptr ")
                    .is_some_and(|(p, g)| p == ptr && g.contains(", ptr %retval,"))),
    )
}

fn cleanup_candidates(body: &str) -> impl Iterator<Item = regex::Captures<'_>> {
    // Match adjacent instructions in the guard block. The store therefore
    // dominates the load for every incoming path, even after an invoke.
    static GUARD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?m)^\s*store i1 true, ptr (%[-.$\w]+),[^\n]*\n",
            r"\s*(%[-.$\w]+) = load i1, ptr (%[-.$\w]+),[^\n]*\n",
            r"\s*br i1 (%[-.$\w]+), label (%[-.$\w]+), label %([-.$\w]+)[^\n]*\n",
            r"\s*([-.$\w]+):[^\n]*\n\s*([^\r\n]+)",
        ))
        .unwrap()
    });
    GUARD
        .captures_iter(body)
        .filter(|c| c[1] == c[3] && c[2] == c[4] && c[5][1..] != c[6] && c[6] == c[7])
}

fn unique_cleanup(body: &str, flag: &str, cleanup: &str) -> bool {
    let cleanup = format!("%{cleanup}");
    // Exactly four uses of the address: allocation, initialization, store and load.
    let operands = body
        .lines()
        .map(|l| l.split(';').next().unwrap())
        .flat_map(|l| l.split(|c: char| !c.is_ascii_alphanumeric() && !"%$._-".contains(c)));
    body.lines()
        .any(|l| l.trim_start().starts_with(&format!("{flag} = alloca i1,")))
        && body.lines().any(|l| {
            l.trim_start()
                .starts_with(&format!("store i1 false, ptr {flag},"))
        })
        && operands.clone().filter(|&word| word == flag).count() == 4
        && operands.filter(|&word| word == cleanup).count() == 1
}

fn return_slot<'a>(header: &'a str, body: &str) -> Option<&'a str> {
    if header.is_empty() {
        returns_named_alloca(body)?.then_some("%retval")
    } else {
        let param = header.split_once(" sret(")?.1.split_once(')')?.1;
        param.split([',', ')']).next()?.split_whitespace().last()
    }
}

/// Clang -O0 writes true immediately before loading its NRVO flag. The false
/// successor must have no other entry, and the cleanup must use the return slot.
fn nrvo_cleanup(header: &str, body: &str, first: usize) -> Option<usize> {
    let slot = return_slot(header, body)?;
    for c in cleanup_candidates(body) {
        let instruction = c.get(8)?;
        let (_, args) = operation(instruction.as_str())?;
        let (b'@', symbol) = callee(args)? else {
            continue;
        };
        let (_, arg) = args.split_once(symbol)?;
        if !(symbol.starts_with("??1")
            || symbol.starts_with("_Z") && (symbol.contains("D1E") || symbol.contains("D2E")))
            || !arg.split(',').next()?.contains(&format!(" {slot})"))
        {
            continue;
        }
        if unique_cleanup(body, &c[1], &c[6]) {
            return Some(
                first + memchr::memchr_iter(b'\n', &body.as_bytes()[..instruction.start()]).count(),
            );
        }
    }
    None
}
