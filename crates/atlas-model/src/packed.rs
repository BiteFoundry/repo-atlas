//! The packed form of an atlas, what \`repo-atlas pack\` puts into the HTML instead of the JSON.
//!
//! Two parts:
//!
//! - the structure: a string table, the big record lists (functions, edges and commands of the
//!   base and of every commit) as columns of string numbers, and everything else as JSON
//! - the code bodies of those functions, one after another in record order, so that the page can
//!   show the map before it unpacks them. The page cuts them into chunks of [`CODE_CHUNK`]
//!   functions ([`code_chunks`]) and unpacks a chunk when a body in it is shown
//!
//! Record order: \`base.functions\`, then for each commit its \`delta.functions.added\` followed by
//! its \`modified\`. [\`decode\`] gives the atlas with empty code bodies and each function's code
//! length in that order; [\`decode_with_code\`] puts the bodies back.
//!
//! Numbers are unsigned LEB128. An optional string is 0 for none or its number + 1.

use crate::fx::{FxBuild, FxIndexSet};
use crate::schema::{
    Atlas, Base, Command, CommandDelta, Commit, Confidence, Delta, Edge, EdgeContext, EdgeDelta,
    EdgeKind, Function, FunctionDelta, Hub,
};

/// The second byte after the name counts format changes (2: functions got `doc`, 3: `libTrait`,
/// 4: edge `ctx`). A page holds its own engine, so it never reads another version, though `decode`
/// still reads version 3 for compatibility.
const MAGIC: &[u8; 8] = b"RATLAS\x04\x00";
const MAGIC_V3: &[u8; 8] = b"RATLAS\x03\x00";
const KINDS: [EdgeKind; 6] = [
    EdgeKind::Call,
    EdgeKind::Mw,
    EdgeKind::Dyn,
    EdgeKind::Chan,
    EdgeKind::Spawn,
    EdgeKind::Net,
];

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error("묶은 데이터가 아님 (머리글이 다름)")]
    Magic,
    #[error("묶은 데이터가 중간에 끊김")]
    Truncated,
    #[error("묶은 데이터가 잘못됨: {0}")]
    Bad(&'static str),
    #[error("묶은 데이터의 JSON 부분: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Load(#[from] crate::schema::LoadError),
}

/// Every function in record order.
pub fn functions_in_order(atlas: &Atlas) -> impl Iterator<Item = &Function> {
    atlas
        .base
        .functions
        .iter()
        .chain(atlas.commits().iter().flat_map(|c| {
            let fx = c.delta.as_ref().and_then(|d| d.functions.as_ref());
            fx.into_iter().flat_map(|fx| {
                fx.added
                    .iter()
                    .flatten()
                    .chain(fx.modified.iter().flatten())
            })
        }))
}

/// The string table is written in parts of about this many bytes.
const TABLE_PART: usize = 1 << 16;

struct Writer<'a> {
    out: Vec<u8>,
    strings: FxIndexSet<&'a str>,
}

impl<'a> Writer<'a> {
    /// Sized for the records of `atlas`: growing the table and the columns would leave as much
    /// memory behind as they take. A function brings about five strings: its id, symbol, name and
    /// hash, and a summary or the condition of a call.
    fn new(atlas: &Atlas) -> Self {
        let functions = functions_in_order(atlas).count();
        let edges = atlas.base.edges.len();
        Self {
            out: Vec::with_capacity(24 * functions + 12 * edges),
            strings: FxIndexSet::with_capacity_and_hasher(5 * functions, FxBuild::default()),
        }
    }
    fn num(&mut self, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.out.push(b);
                return;
            }
            self.out.push(b | 0x80);
        }
    }
    fn string(&mut self, s: &'a str) -> u64 {
        self.strings.insert_full(s).0 as u64
    }
    fn s(&mut self, s: &'a str) {
        let i = self.string(s);
        self.num(i);
    }
    fn opt(&mut self, s: Option<&'a str>) {
        match s {
            None => self.num(0),
            Some(s) => {
                let i = self.string(s);
                self.num(i + 1);
            }
        }
    }
    /// A string of every record. Neighbors often have the same one (a file, a caller), which is
    /// then looked up once.
    fn strs(&mut self, column: impl Iterator<Item = &'a str>) {
        let mut last = None;
        for s in column {
            let i = match last {
                Some((prev, i)) if prev == s => i,
                _ => self.string(s),
            };
            last = Some((s, i));
            self.num(i);
        }
    }
    fn function_column(&mut self, list: &'a [Function], write: impl Fn(&mut Self, &'a Function)) {
        for f in list {
            write(self, f);
        }
    }
    fn keywords(&mut self, f: &'a Function) {
        match &f.keywords {
            None => self.num(0),
            Some(k) => {
                self.num(k.len() as u64 + 1);
                for w in k {
                    self.s(w);
                }
            }
        }
    }
    fn functions(&mut self, list: &'a [Function]) {
        self.num(list.len() as u64);
        self.strs(list.iter().map(|f| f.id.as_str()));
        self.function_column(list, |w, f| w.opt(f.symbol.as_deref()));
        self.strs(list.iter().map(|f| f.krate.as_str()));
        self.strs(list.iter().map(|f| f.name.as_str()));
        self.strs(list.iter().map(|f| f.file.as_str()));
        self.function_column(list, |w, f| w.num(u64::from(f.line)));
        self.function_column(list, |w, f| w.opt(f.summary.as_deref()));
        self.function_column(list, Self::keywords);
        self.function_column(list, |w, f| w.num(f.code.len() as u64));
        self.strs(list.iter().map(|f| f.hash.as_str()));
        self.function_column(list, |w, f| {
            w.num(f.hub.as_ref().map_or(0, |h| h.callers + 1))
        });
        self.function_column(list, |w, f| w.opt(f.note.as_deref()));
        self.function_column(list, |w, f| w.opt(f.doc.as_deref()));
        self.function_column(list, |w, f| w.opt(f.lib_trait.as_deref()));
    }
    fn edges(&mut self, list: &'a [Edge]) {
        self.num(list.len() as u64);
        self.strs(list.iter().map(|e| e.from.as_str()));
        self.strs(list.iter().map(|e| e.to.as_str()));
        for e in list {
            let k = KINDS
                .iter()
                .position(|k| *k == e.kind)
                .expect("every kind listed");
            self.out.push(k as u8);
        }
        for e in list {
            self.opt(e.cond.as_deref());
        }
        for e in list {
            self.opt(e.via.as_deref());
        }
        for e in list {
            self.out.push(u8::from(e.conf.is_some()));
        }
        for e in list {
            match &e.ctx {
                None => self.num(0),
                Some(rules) => {
                    self.num(rules.len() as u64 + 1);
                    for r in rules {
                        self.opt(r.from.as_deref());
                        self.opt(r.to.as_deref());
                    }
                }
            }
        }
    }
    fn commands(&mut self, list: &'a [Command]) {
        self.num(list.len() as u64);
        for c in list {
            self.s(&c.id);
            self.s(&c.group);
            self.s(&c.verb);
            self.s(&c.label);
            self.s(&c.root);
            self.opt(c.desc.as_deref());
            self.opt(c.reg.as_deref());
        }
    }
    /// An optional list: 0 for none, else 1 and the list.
    fn maybe<T: 'a>(&mut self, list: Option<&'a Vec<T>>, each: fn(&mut Self, &'a [T])) {
        match list {
            None => self.out.push(0),
            Some(l) => {
                self.out.push(1);
                each(self, l);
            }
        }
    }
}

/// The structure and the code bodies.
pub fn encode(atlas: &Atlas) -> (Vec<u8>, Vec<u8>) {
    (structure(atlas), code(atlas))
}

/// The structure: the first part of [`encode`].
pub fn structure(atlas: &Atlas) -> Vec<u8> {
    structure_with(atlas, || rest(atlas))
}

/// The code bodies one after another in record order: the second part of [`encode`].
pub fn code(atlas: &Atlas) -> Vec<u8> {
    let mut code = Vec::new();
    for f in functions_in_order(atlas) {
        code.extend_from_slice(f.code.as_bytes());
    }
    code
}

/// The JSON part of the structure: the atlas without the lists the columns hold. Made apart so
/// that a caller can make it beside the columns ([`structure_with`]).
pub fn rest(atlas: &Atlas) -> Vec<u8> {
    serde_json::to_vec(&without_columns(atlas)).expect("an atlas serializes")
}

/// [`rest`] into an existing allocation, replacing its contents. The tests, most of what is
/// written, are lent to the copy meanwhile instead of being copied too.
pub fn rest_in(atlas: &mut Atlas, mut buffer: Vec<u8>) -> Vec<u8> {
    let tests = (atlas.tests.take(), atlas.base.tests.take());
    let mut rest = without_columns(atlas);
    (rest.tests, rest.base.tests) = tests;
    buffer.clear();
    serde_json::to_writer(&mut buffer, &rest).expect("an atlas serializes");
    (atlas.tests, atlas.base.tests) = (rest.tests, rest.base.tests);
    buffer
}

/// A copy of the atlas with the lists the columns hold emptied (their presence is in the
/// columns). The lists are left out of the copy rather than copied and cleared: they are most of
/// a large atlas, code bodies and all.
fn without_columns(atlas: &Atlas) -> Atlas {
    let Atlas {
        schema,
        repo,
        index,
        snapshot,
        compile_config,
        surfaces,
        refs: _,
        file_hashes: _,
        no_code,
        crates,
        base,
        commits,
        tests,
        couplings,
        policy,
        ui,
        statechart,
    } = atlas;
    let commit = |c: &Commit| {
        let Commit {
            sha,
            title,
            pr,
            merged_at,
            files,
            delta,
        } = c;
        Commit {
            sha: sha.clone(),
            title: title.clone(),
            pr: *pr,
            merged_at: merged_at.clone(),
            files: files.clone(),
            delta: delta.as_ref().map(|d| {
                let Delta {
                    test_coverage,
                    functions,
                    edges,
                    commands,
                    tests,
                } = d;
                Delta {
                    test_coverage: test_coverage.clone(),
                    functions: functions.as_ref().map(|fx| FunctionDelta {
                        added: None,
                        modified: None,
                        removed: fx.removed.clone(),
                    }),
                    edges: edges.as_ref().map(|ex| EdgeDelta {
                        added: None,
                        removed: ex.removed.clone(),
                    }),
                    commands: commands.as_ref().map(|cx| CommandDelta {
                        added: None,
                        removed: cx.removed.clone(),
                    }),
                    tests: tests.clone(),
                }
            }),
        }
    };
    Atlas {
        schema: schema.clone(),
        repo: repo.clone(),
        index: index.clone(),
        snapshot: snapshot.clone(),
        compile_config: compile_config.clone(),
        surfaces: surfaces.clone(),
        // Viewer-unused reference index and file hashes are omitted from packed offline HTML bundles.
        refs: None,
        file_hashes: None,
        no_code: *no_code,
        crates: crates.clone(),
        base: Base {
            test_coverage: base.test_coverage.clone(),
            commit: base.commit.clone(),
            functions: Vec::new(),
            edges: Vec::new(),
            commands: Vec::new(),
            tests: base.tests.clone(),
        },
        commits: commits.as_ref().map(|cs| cs.iter().map(commit).collect()),
        tests: tests.clone(),
        couplings: couplings.clone(),
        policy: policy.clone(),
        ui: ui.clone(),
        statechart: statechart.clone(),
    }
}

/// The structure, with its JSON part ([`rest`] of the same atlas) given by `json`, which is
/// called once the columns are made: a caller can make that part on another thread meanwhile.
pub fn structure_with(atlas: &Atlas, json: impl FnOnce() -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    structure_into(atlas, json, &mut out).expect("writing to memory");
    out
}

/// [`structure_with`] written to `out`: the string table goes out before `json` is called, so a
/// compressor behind `out` works on it while a caller makes the JSON part on another thread.
pub fn structure_into<J: AsRef<[u8]>>(
    atlas: &Atlas,
    json: impl FnOnce() -> J,
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    let mut w = Writer::new(atlas);
    w.functions(&atlas.base.functions);
    w.edges(&atlas.base.edges);
    w.commands(&atlas.base.commands);
    for c in atlas.commits() {
        let d = c.delta.as_ref();
        let fx = d.and_then(|d| d.functions.as_ref());
        w.maybe(fx.and_then(|f| f.added.as_ref()), Writer::functions);
        w.maybe(fx.and_then(|f| f.modified.as_ref()), Writer::functions);
        w.maybe(
            d.and_then(|d| d.edges.as_ref())
                .and_then(|e| e.added.as_ref()),
            Writer::edges,
        );
        w.maybe(
            d.and_then(|d| d.commands.as_ref())
                .and_then(|c| c.added.as_ref()),
            Writer::commands,
        );
    }
    let strings = std::mem::take(&mut w.strings);
    let columns = std::mem::replace(&mut w.out, Vec::with_capacity(2 * TABLE_PART));

    out.write_all(MAGIC)?;
    w.num(strings.len() as u64);
    for s in &strings {
        w.num(s.len() as u64);
        w.out.extend_from_slice(s.as_bytes());
        if w.out.len() >= TABLE_PART {
            out.write_all(&w.out)?;
            w.out.clear();
        }
    }
    out.write_all(&w.out)?;
    w.out.clear();
    drop(strings);
    let json = json();
    let json = json.as_ref();
    w.num(json.len() as u64);
    out.write_all(&w.out)?;
    out.write_all(json)?;
    out.write_all(&columns)
}

struct Reader<'b> {
    bytes: &'b [u8],
    at: usize,
    version: u8,
    strings: Vec<&'b str>,
    code_lens: Vec<u32>,
}

impl<'b> Reader<'b> {
    fn byte(&mut self) -> Result<u8, PackError> {
        let b = *self.bytes.get(self.at).ok_or(PackError::Truncated)?;
        self.at += 1;
        Ok(b)
    }
    fn num(&mut self) -> Result<u64, PackError> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(PackError::Bad("number too long"))
    }
    fn len(&mut self) -> Result<usize, PackError> {
        let n = usize::try_from(self.num()?).map_err(|_| PackError::Bad("length"))?;
        // every item takes a byte at least
        if n > self.bytes.len() - self.at.min(self.bytes.len()) + 1 {
            return Err(PackError::Truncated);
        }
        Ok(n)
    }
    fn take(&mut self, n: usize) -> Result<&'b [u8], PackError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&e| e <= self.bytes.len())
            .ok_or(PackError::Truncated)?;
        let s = &self.bytes[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn s(&mut self) -> Result<String, PackError> {
        let i = self.num()?;
        self.strings
            .get(usize::try_from(i).map_err(|_| PackError::Bad("string number"))?)
            .map(|s| (*s).to_string())
            .ok_or(PackError::Bad("string number"))
    }
    fn opt(&mut self) -> Result<Option<String>, PackError> {
        match self.num()? {
            0 => Ok(None),
            i => self
                .strings
                .get(usize::try_from(i - 1).map_err(|_| PackError::Bad("string number"))?)
                .map(|s| Some((*s).to_string()))
                .ok_or(PackError::Bad("string number")),
        }
    }
    fn column<T>(
        &mut self,
        n: usize,
        mut f: impl FnMut(&mut Self) -> Result<T, PackError>,
    ) -> Result<Vec<T>, PackError> {
        (0..n).map(|_| f(self)).collect()
    }
    fn keywords(&mut self) -> Result<Option<Vec<String>>, PackError> {
        match self.num()? {
            0 => Ok(None),
            k => self
                .column(
                    usize::try_from(k - 1).map_err(|_| PackError::Bad("keywords"))?,
                    Self::s,
                )
                .map(Some),
        }
    }
    fn code_lengths(&mut self, n: usize) -> Result<(), PackError> {
        let lens = self.column(n, |r| {
            u32::try_from(r.num()?).map_err(|_| PackError::Bad("code length"))
        })?;
        self.code_lens.extend(&lens);
        Ok(())
    }
    fn functions(&mut self) -> Result<Vec<Function>, PackError> {
        let n = self.len()?;
        let mut rows = self.function_headers(n)?;
        self.function_metadata(&mut rows)?;
        Ok(rows)
    }
    fn function_headers(&mut self, n: usize) -> Result<Vec<Function>, PackError> {
        let mut ids = self.column(n, Self::s)?.into_iter();
        let mut symbols = self.column(n, Self::opt)?.into_iter();
        let mut crates = self.column(n, Self::s)?.into_iter();
        let mut names = self.column(n, Self::s)?.into_iter();
        let mut files = self.column(n, Self::s)?.into_iter();
        let mut lines = self
            .column(n, |r| {
                u32::try_from(r.num()?).map_err(|_| PackError::Bad("line"))
            })?
            .into_iter();
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let next = || PackError::Bad("column");
            out.push(Function {
                id: ids.next().ok_or_else(next)?,
                symbol: symbols.next().ok_or_else(next)?,
                krate: crates.next().ok_or_else(next)?,
                name: names.next().ok_or_else(next)?,
                file: files.next().ok_or_else(next)?,
                line: lines.next().ok_or_else(next)?,
                summary: None,
                keywords: None,
                doc: None,
                code: String::new(),
                hash: String::new(),
                hub: None,
                note: None,
                lib_trait: None,
                // Viewer-unused refactoring metadata is intentionally omitted from packed bundles.
                end_line: None,
                unresolved_calls: None,
                indirect_calls: None,
                unindexed_calls: None,
                external_calls: None,
                meta: None,
                partial: None,
                sem_hash: None,
                sem_lines: None,
                dep_hash: None,
                signature: None,
                metrics: None,
            });
        }
        Ok(out)
    }
    fn function_metadata(&mut self, rows: &mut [Function]) -> Result<(), PackError> {
        for f in rows.iter_mut() {
            f.summary = self.opt()?;
        }
        for f in rows.iter_mut() {
            f.keywords = self.keywords()?;
        }
        self.code_lengths(rows.len())?;
        for f in rows.iter_mut() {
            f.hash = self.s()?;
        }
        for f in rows.iter_mut() {
            f.hub = self.num()?.checked_sub(1).map(|callers| Hub { callers });
        }
        for f in rows.iter_mut() {
            f.note = self.opt()?;
        }
        for f in rows.iter_mut() {
            f.doc = self.opt()?;
        }
        for f in rows {
            f.lib_trait = self.opt()?;
        }
        Ok(())
    }
    fn edges(&mut self) -> Result<Vec<Edge>, PackError> {
        let n = self.len()?;
        let from = self.column(n, Self::s)?;
        let to = self.column(n, Self::s)?;
        let kinds = self.column(n, |r| {
            KINDS
                .get(usize::from(r.byte()?))
                .copied()
                .ok_or(PackError::Bad("edge kind"))
        })?;
        let conds = self.column(n, Self::opt)?;
        let vias = self.column(n, Self::opt)?;
        let confs = self.column(n, |r| match r.byte()? {
            0 => Ok(None),
            1 => Ok(Some(Confidence::Inferred)),
            _ => Err(PackError::Bad("confidence")),
        })?;
        let ctxs = if self.version >= 4 {
            self.column(n, |r| match r.num()? {
                0 => Ok(None),
                k => {
                    let m = usize::try_from(k - 1).map_err(|_| PackError::Bad("edge ctx"))?;
                    let rules = r.column(m, |r| {
                        Ok(EdgeContext {
                            from: r.opt()?,
                            to: r.opt()?,
                        })
                    })?;
                    Ok(Some(rules))
                }
            })?
        } else {
            vec![None; n]
        };
        Ok(from
            .into_iter()
            .zip(to)
            .zip(kinds)
            .zip(conds)
            .zip(vias)
            .zip(confs)
            .zip(ctxs)
            .map(|((((((from, to), kind), cond), via), conf), ctx)| Edge {
                from,
                to,
                kind,
                cond,
                via,
                conf,
                ctx,
                sites: None,
                candidates: None,
            })
            .collect())
    }
    fn commands(&mut self) -> Result<Vec<Command>, PackError> {
        let n = self.len()?;
        self.column(n, |r| {
            Ok(Command {
                id: r.s()?,
                group: r.s()?,
                verb: r.s()?,
                label: r.s()?,
                root: r.s()?,
                desc: r.opt()?,
                reg: r.opt()?,
            })
        })
    }
    fn maybe<T>(
        &mut self,
        each: fn(&mut Self) -> Result<Vec<T>, PackError>,
    ) -> Result<Option<Vec<T>>, PackError> {
        match self.byte()? {
            0 => Ok(None),
            1 => each(self).map(Some),
            _ => Err(PackError::Bad("list flag")),
        }
    }
    fn commit_lists(&mut self, c: &mut Commit) -> Result<(), PackError> {
        let added = self.maybe(Self::functions)?;
        let modified = self.maybe(Self::functions)?;
        let edges = self.maybe(Self::edges)?;
        let commands = self.maybe(Self::commands)?;
        if added.is_none() && modified.is_none() && edges.is_none() && commands.is_none() {
            return Ok(());
        }
        // the JSON part kept each list's parent wherever a list was there
        let d = c
            .delta
            .as_mut()
            .ok_or(PackError::Bad("list without a delta"))?;
        if added.is_some() || modified.is_some() {
            let fx = d
                .functions
                .as_mut()
                .ok_or(PackError::Bad("functions without a delta"))?;
            fx.added = added;
            fx.modified = modified;
        }
        if edges.is_some() {
            d.edges
                .as_mut()
                .ok_or(PackError::Bad("edges without a delta"))?
                .added = edges;
        }
        if commands.is_some() {
            d.commands
                .as_mut()
                .ok_or(PackError::Bad("commands without a delta"))?
                .added = commands;
        }
        Ok(())
    }
}

/// The atlas from its structure part, with empty code bodies, and each function's code length in
/// record order.
pub fn decode(bytes: &[u8]) -> Result<(Atlas, Vec<u32>), PackError> {
    let version = if bytes.get(..MAGIC.len()) == Some(&MAGIC[..]) {
        4
    } else if bytes.get(..MAGIC_V3.len()) == Some(&MAGIC_V3[..]) {
        3
    } else {
        return Err(PackError::Magic);
    };
    let mut r = Reader {
        bytes,
        at: MAGIC.len(),
        version,
        strings: Vec::new(),
        code_lens: Vec::new(),
    };
    let n = r.len()?;
    let mut strings = Vec::with_capacity(n);
    for _ in 0..n {
        let len = r.len()?;
        let s =
            std::str::from_utf8(r.take(len)?).map_err(|_| PackError::Bad("string not UTF-8"))?;
        strings.push(s);
    }
    r.strings = strings;
    let len = r.len()?;
    let json = r.take(len)?;
    let mut atlas =
        Atlas::from_json(std::str::from_utf8(json).map_err(|_| PackError::Bad("JSON not UTF-8"))?)?;
    atlas.base.functions = r.functions()?;
    atlas.base.edges = r.edges()?;
    atlas.base.commands = r.commands()?;
    for c in atlas.commits.iter_mut().flatten() {
        r.commit_lists(c)?;
    }
    if r.at != bytes.len() {
        return Err(PackError::Bad("bytes left over"));
    }
    Ok((atlas, r.code_lens))
}

/// The atlas from both parts.
pub fn decode_with_code(bytes: &[u8], code: &[u8]) -> Result<Atlas, PackError> {
    let (mut atlas, lens) = decode(bytes)?;
    let spans = Code::spans(&lens, code.len())?;
    let text = std::str::from_utf8(code).map_err(|_| PackError::Bad("code not UTF-8"))?;
    let mut i = 0;
    let mut fill = |list: &mut Vec<Function>| -> Result<(), PackError> {
        for f in list {
            let (a, b) = spans[i];
            f.code = text
                .get(a..b)
                .ok_or(PackError::Bad("code span"))?
                .to_string();
            i += 1;
        }
        Ok(())
    };
    fill(&mut atlas.base.functions)?;
    for c in atlas.commits.iter_mut().flatten() {
        if let Some(fx) = c.delta.as_mut().and_then(|d| d.functions.as_mut()) {
            if let Some(l) = &mut fx.added {
                fill(l)?;
            }
            if let Some(l) = &mut fx.modified {
                fill(l)?;
            }
        }
    }
    Ok(atlas)
}

/// Functions per code chunk: the page keeps each chunk compressed apart and unpacks one when a
/// body in it is shown.
pub const CODE_CHUNK: usize = 256;

/// The code part cut into chunks of [`CODE_CHUNK`] functions in record order.
pub fn code_chunks<'c>(lens: &[u32], code: &'c [u8]) -> Result<Vec<&'c [u8]>, PackError> {
    let spans = Code::spans(lens, code.len())?;
    Ok(spans
        .chunks(CODE_CHUNK)
        .map(|c| &code[c[0].0..c[c.len() - 1].1])
        .collect())
}

/// The code bodies, read apart from the structure, one chunk at a time.
pub struct Code {
    /// each function's chunk and its span inside the chunk
    spans: Vec<(usize, usize)>,
    chunks: Vec<Option<String>>,
}

impl Code {
    fn spans(lens: &[u32], total: usize) -> Result<Vec<(usize, usize)>, PackError> {
        let mut at = 0usize;
        let spans: Vec<(usize, usize)> = lens
            .iter()
            .map(|&l| {
                let s = (at, at + l as usize);
                at += l as usize;
                s
            })
            .collect();
        if at != total {
            return Err(PackError::Bad("code length"));
        }
        Ok(spans)
    }

    /// No chunk in yet; `lens` are the code lengths [`decode`] gave.
    pub fn new(lens: &[u32]) -> Self {
        let mut spans = Vec::with_capacity(lens.len());
        for chunk in lens.chunks(CODE_CHUNK) {
            let mut at = 0usize;
            for &l in chunk {
                spans.push((at, at + l as usize));
                at += l as usize;
            }
        }
        Self {
            spans,
            chunks: vec![None; lens.len().div_ceil(CODE_CHUNK)],
        }
    }

    /// The whole code part at once.
    pub fn whole(lens: &[u32], code: &[u8]) -> Result<Self, PackError> {
        let mut c = Self::new(lens);
        for (k, chunk) in code_chunks(lens, code)?.into_iter().enumerate() {
            c.add(k, chunk.to_vec())?;
        }
        Ok(c)
    }

    /// The chunk the function at `i` (record order) is in.
    pub fn chunk_of(i: usize) -> usize {
        i / CODE_CHUNK
    }

    pub fn has(&self, k: usize) -> bool {
        self.chunks.get(k).is_some_and(Option::is_some)
    }

    /// Puts chunk `k` in, checked against the lengths.
    pub fn add(&mut self, k: usize, bytes: Vec<u8>) -> Result<(), PackError> {
        let first = k * CODE_CHUNK;
        let spans = self
            .spans
            .get(first..(first + CODE_CHUNK).min(self.spans.len()))
            .filter(|s| !s.is_empty())
            .ok_or(PackError::Bad("code chunk number"))?;
        if spans[spans.len() - 1].1 != bytes.len() {
            return Err(PackError::Bad("code chunk length"));
        }
        let text = String::from_utf8(bytes).map_err(|_| PackError::Bad("code not UTF-8"))?;
        if spans.iter().any(|&(a, b)| text.get(a..b).is_none()) {
            return Err(PackError::Bad("code span"));
        }
        self.chunks[k] = Some(text);
        Ok(())
    }

    /// The code of the function at `i` in record order, once its chunk is in.
    pub fn get(&self, i: usize) -> Option<&str> {
        let (a, b) = *self.spans.get(i)?;
        self.chunks.get(Self::chunk_of(i))?.as_deref()?.get(a..b)
    }
}
