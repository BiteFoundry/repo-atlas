//! Typed records of schema `repo-atlas/1` (docs/DATA-SCHEMA.md 2~7장).
//!
//! Read these only after [`crate::validate`] passed: the validator explains what is wrong, while
//! deserialization only says where it stopped. Unknown fields are rejected here too, with the same
//! field table as the validator's `field_unknown`. Optional fields stay `Option` so that reading
//! and writing a file gives back the same JSON.

use crate::json::read::{Reader, SKIPPED};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::thread::LocalKey;

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("JSON 읽기 실패: {0}")]
    Json(#[from] serde_json::Error),
    #[error("schema가 {expected}가 아님: {found}")]
    Schema {
        expected: &'static str,
        found: String,
    },
}

pub type Atlas = AtlasOf<Base>;

/// `B` is how the base is read: [`crate::CallGraph`] has its own way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, expecting = "struct Atlas")]
pub struct AtlasOf<B> {
    pub schema: String,
    pub repo: Repo,
    /// the cargo features the index was made with, when not the default ones
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<IndexSettings>,
    /// explicit snapshot identity (e.g. Perforce CL), written only when requested
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SnapshotMeta>,
    /// compile configuration derived from compile commands (C/C++)
    #[serde(
        rename = "compileConfig",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub compile_config: Option<CompileConfig>,
    /// external contracts / public surfaces (Tcl commands, app vars, messages) (C8)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surfaces: Option<Vec<PublicSurface>>,
    /// non-call repository symbol reference index (types, fields, globals, enumerators, macros) (C1)
    #[serde(
        default,
        deserialize_with = "read_refs",
        skip_serializing_if = "Option::is_none"
    )]
    pub refs: Option<RefIndex>,
    /// raw-file SHA-256 prefixes (32 hex chars) of the tip snapshot for `mcp --repo` drift checks
    #[serde(
        rename = "fileHashes",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub file_hashes: Option<BTreeMap<String, String>>,
    /// true when `--no-code` stripped `Function.code` bodies (B8)
    #[serde(rename = "noCode", default, skip_serializing_if = "Option::is_none")]
    pub no_code: Option<bool>,
    pub crates: Vec<Crate>,
    pub base: B,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<Vec<Commit>>,
    #[serde(
        default,
        deserialize_with = "read_tests",
        skip_serializing_if = "Option::is_none"
    )]
    pub tests: Option<Vec<Test>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub couplings: Option<Vec<Coupling>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<Ui>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statechart: Option<Statechart>,
}

impl Atlas {
    pub fn from_json(text: &str) -> Result<Self, LoadError> {
        Self::read(text, false)
    }

    /// [`Self::from_json`] for a comparison of call graphs, which looks at neither the bodies nor
    /// the tests: every `code` is empty, and `tests` and `base.tests` are absent. What is left out
    /// is still checked while it is read, so the same texts are refused.
    pub fn graph_from_json(text: &str) -> Result<Self, LoadError> {
        Self::read(text, true)
    }

    fn read(text: &str, graph_only: bool) -> Result<Self, LoadError> {
        let _guard = Reading {
            text_len: text.len(),
            options: ReadOptions {
                skip_refs: false,
                skip_code: graph_only,
                skip_tests: graph_only,
            },
        }
        .enter();
        // This is faster than serde_json, which reads what it refuses. The engine in the page does
        // without: it should be small, and has no vector instructions that would make it worth it.
        if cfg!(not(target_family = "wasm"))
            && let Ok(atlas) = Reader::new(&mut text.as_bytes()).read()
        {
            return Self::check(atlas);
        }
        Self::check(serde_json::from_str(text)?)
    }

    /// The atlas whose `len` bytes of text are in `input`, which are read piece by piece and never
    /// in memory together. With `skip_refs`, `refs` is absent. `None` when the text is not a
    /// plain atlas: [`Self::from_json`] may still read it as one, or says what is wrong.
    pub fn from_reader(input: &mut dyn std::io::Read, len: usize, skip_refs: bool) -> Option<Self> {
        let options = ReadOptions {
            skip_refs,
            ..ReadOptions::default()
        };
        Self::from_reader_opts(input, len, options)
    }

    /// [`Self::from_reader`] without what `options` name.
    pub fn from_reader_opts(
        input: &mut dyn std::io::Read,
        len: usize,
        options: ReadOptions,
    ) -> Option<Self> {
        let _guard = Reading {
            text_len: len,
            options,
        }
        .enter();
        let atlas = Reader::new(input).read::<Self>();
        atlas.ok().filter(|atlas| atlas.schema == crate::SCHEMA)
    }

    pub fn from_value(value: serde_json::Value) -> Result<Self, LoadError> {
        Self::check(serde_json::from_value(value)?)
    }

    fn check(atlas: Atlas) -> Result<Self, LoadError> {
        if atlas.schema != crate::SCHEMA {
            return Err(LoadError::Schema {
                expected: crate::SCHEMA,
                found: atlas.schema,
            });
        }
        Ok(atlas)
    }

    pub fn commits(&self) -> &[Commit] {
        self.commits.as_deref().unwrap_or_default()
    }
}

/// What a read leaves out. It is still checked as the records it would have become, so the same
/// texts are refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadOptions {
    /// `refs` is absent
    pub skip_refs: bool,
    /// every `code` is empty
    pub skip_code: bool,
    /// `tests` is absent, in the atlas, its base and the deltas of its commits
    pub skip_tests: bool,
}

/// What [`Atlas::read`] tells the field readers below, which serde calls with the field alone.
/// Records read any other way find no text length and keep every field.
#[derive(Clone, Copy)]
pub(crate) struct Reading {
    pub text_len: usize,
    pub options: ReadOptions,
}

thread_local! {
    static READING: Cell<Reading> = const {
        Cell::new(Reading {
            text_len: 0,
            options: ReadOptions { skip_refs: false, skip_code: false, skip_tests: false },
        })
    };
}

impl Reading {
    /// This thread reads this way until the guard is dropped.
    pub fn enter(self) -> ReadingGuard {
        ReadingGuard(READING.replace(self))
    }
}

pub(crate) struct ReadingGuard(Reading);

impl Drop for ReadingGuard {
    fn drop(&mut self) {
        READING.set(self.0);
    }
}

/// A list of `base`, starting with space for a record in every `bytes` of the text. JSON does not
/// say how long a list is, and growing the longest two step by step leaves more than their size
/// behind in outgrown blocks. The guess need not be right, but should be a little too long: a
/// longer list still grows, by a quarter and not to twice its size, while the allocator may keep
/// the space that a shorter one leaves, and where memory comes in huge pages that takes up memory
/// without being touched.
fn read_records<'de, D, T>(de: D, bytes: usize) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Visitor<T>(usize, PhantomData<T>);

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a sequence")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut records = Vec::with_capacity(self.0);
            while let Some(record) = seq.next_element()? {
                if records.len() == records.capacity() {
                    records.reserve_exact((records.len() / 4).max(16));
                }
                records.push(record);
            }
            // a block that is nearly full is not worth another one
            if records.capacity() - records.len() > records.len() / 8 {
                records.shrink_to_fit();
            }
            Ok(records)
        }
    }

    de.deserialize_seq(Visitor(READING.get().text_len / bytes, PhantomData))
}

/// A built file has about 2 KB for each function, counting its body, its edges and the tests.
fn read_functions<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Function>, D::Error> {
    read_records(de, 2048)
}

/// A built file has an edge for every 600 to 1200 bytes, the fewest without bodies (`--no-code`).
fn read_edges<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Edge>, D::Error> {
    read_records(de, 576)
}

/// A short list, of which a file has very many. It is read into a buffer that the thread keeps, and
/// then gets one block of just its size: growing from nothing takes several, and leaves the last
/// one half empty for as long as the records live.
struct Exact<T>(Vec<T>);

trait Buffered: Sized + 'static {
    fn buffer() -> &'static LocalKey<Cell<Vec<Self>>>;
}

macro_rules! buffered {
    ($($of:ty),*) => {$(
        impl Buffered for $of {
            fn buffer() -> &'static LocalKey<Cell<Vec<Self>>> {
                thread_local! {
                    static BUFFER: Cell<Vec<$of>> = const { Cell::new(Vec::new()) };
                }
                &BUFFER
            }
        }
    )*};
}

buffered!(u32, CallSite, EdgeContext, RefUse);

impl<'de, T: Buffered + Deserialize<'de>> Deserialize<'de> for Exact<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let mut buffer = T::buffer().take();
        Vec::deserialize_in_place(de, &mut buffer)?;
        let mut list = Vec::with_capacity(buffer.len());
        list.append(&mut buffer);
        T::buffer().set(buffer);
        Ok(Self(list))
    }
}

fn read_list<'de, D, T>(de: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Buffered + Deserialize<'de>,
{
    Ok(Exact::deserialize(de)?.0)
}

fn read_some_list<'de, D, T>(de: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Buffered + Deserialize<'de>,
{
    Ok(Option::<Exact<T>>::deserialize(de)?.map(|list| list.0))
}

/// [`RefIndex::by_fn`]. The map is made of all its entries at once: they are in order in a built
/// file, and putting them in one by one would leave its nodes half empty.
fn read_uses<'de, D>(de: D) -> Result<BTreeMap<String, Vec<RefUse>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Visitor;

    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<String, Vec<RefUse>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some((id, uses)) = map.next_entry::<String, Exact<RefUse>>()? {
                entries.push((id, uses.0));
            }
            // of a repeated key this keeps the last, as inserting does
            Ok(entries.into_iter().collect())
        }
    }

    de.deserialize_map(Visitor)
}

fn read_code<'de, D: serde::Deserializer<'de>>(de: D) -> Result<String, D::Error> {
    if READING.get().options.skip_code {
        SkipStr::deserialize(de)?;
        return Ok(String::new());
    }
    String::deserialize(de)
}

fn read_refs<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<RefIndex>, D::Error> {
    if READING.get().options.skip_refs {
        Option::<SkipRefIndex>::deserialize(de)?;
        return Ok(None);
    }
    Option::deserialize(de)
}

fn read_tests<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Vec<Test>>, D::Error> {
    if READING.get().options.skip_tests {
        Option::<SkipList<SkipTest>>::deserialize(de)?;
        return Ok(None);
    }
    Option::deserialize(de)
}

fn read_test_delta<'de, D>(de: D) -> Result<Option<TestDelta>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    if READING.get().options.skip_tests {
        Option::<SkipTestDelta>::deserialize(de)?;
        return Ok(None);
    }
    Option::deserialize(de)
}

/// A string that is read like any other and not kept.
#[derive(Debug)]
pub(crate) struct SkipStr;

impl<'de> Deserialize<'de> for SkipStr {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = SkipStr;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string")
            }
            fn visit_str<E>(self, _: &str) -> Result<SkipStr, E> {
                Ok(SkipStr)
            }
            fn visit_newtype_struct<D: serde::Deserializer<'de>>(
                self,
                de: D,
            ) -> Result<SkipStr, D::Error> {
                de.deserialize_str(self)
            }
        }

        // By this name the reader of this crate knows that it need not put the string together.
        de.deserialize_newtype_struct(SKIPPED, Visitor)
    }
}

/// A list whose items are read as `T` one after another and not kept.
#[derive(Debug)]
pub(crate) struct SkipList<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for SkipList<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Visitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
            type Value = SkipList<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a sequence")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<SkipList<T>, A::Error> {
                while seq.next_element::<T>()?.is_some() {}
                Ok(SkipList(self.0))
            }
        }

        de.deserialize_seq(Visitor(PhantomData))
    }
}

/// A list that is absent or has items read as `T`, none of them kept.
fn skip_items<'de, D, T>(de: D) -> Result<(), D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    SkipList::<T>::deserialize(de).map(drop)
}

/// [`RefIndex::by_fn`], not kept.
fn skip_uses<'de, D: serde::Deserializer<'de>>(de: D) -> Result<(), D::Error> {
    struct Visitor;

    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while map.next_entry::<SkipStr, SkipList<SkipRefUse>>()?.is_some() {}
            Ok(())
        }
    }

    de.deserialize_map(Visitor)
}

macro_rules! record {
    ($(#[$m:meta])* $name:ident { $($body:tt)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        pub struct $name { $($body)* }
    };
}

record!(Repo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The source language (`rust`, `c`, `cpp`, `python`, `tcl`); absent for Rust data, so Rust
    /// data is written as before. Read it with [`Repo::lang`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// True when this repository is indexed as a library without required external commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<bool>,
});

/// What `repo.lang` says, for the screens: a C or C++ repository calls its crates targets and
/// highlights code as C/C++.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    Rust,
    C,
    Cpp,
    Python,
    Tcl,
    TypeScript,
    JavaScript,
    Go,
}

impl Lang {
    /// C and C++ data: CMake targets in `crates`, C/C++ code bodies.
    pub fn is_c_family(self) -> bool {
        matches!(self, Lang::C | Lang::Cpp)
    }

    /// TypeScript and JavaScript data.
    pub fn is_js_family(self) -> bool {
        matches!(self, Lang::TypeScript | Lang::JavaScript)
    }
}

impl Repo {
    /// The language, Rust when `lang` is absent. Validated data has no other value; one that got
    /// past it anyway reads as Rust.
    pub fn lang(&self) -> Lang {
        match self.lang.as_deref() {
            Some("c") => Lang::C,
            Some("cpp") => Lang::Cpp,
            Some("python") => Lang::Python,
            Some("tcl") => Lang::Tcl,
            Some("typescript") => Lang::TypeScript,
            Some("javascript") => Lang::JavaScript,
            Some("go") => Lang::Go,
            _ => Lang::Rust,
        }
    }
}

record!(
    /// How `repo-atlas build` indexed the workspace (docs/DATA-SCHEMA.md 2장): the cargo feature
    /// options given to rust-analyzer. Absent for the default features.
    IndexSettings {
        /// `--features`, sorted, each once (`self-update`, `uv-dev/render`)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub features: Option<Vec<String>>,
        /// `--all-features`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub all_features: Option<bool>,
        /// `--no-default-features`
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub no_default_features: Option<bool>,
    }
);

record!(
    /// Explicit snapshot metadata for VCS-neutral builds (e.g. `--snapshot-id P4:14679153`).
    /// Written only when `--snapshot-id` is provided so default builds stay byte-identical.
    SnapshotMeta {
        pub id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub tool_version: Option<String>,
    }
);

record!(
    /// Deterministic C/C++ compile configuration derived from compile-command arguments only.
    #[derive(Default)]
    CompileConfig {
        /// Sorted translation units, one entry per selected compile command.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub units: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub target: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub stds: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub defines: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub define_sets: Option<u32>,
    }
);

record!(
    /// External contract / public surface entry (C8: Tcl command, app variable, or message).
    PublicSurface {
        /// Surface category: `"tcl_command"`, `"app_var"`, or `"message"`.
        pub kind: String,
        /// Public command name, variable name, or message identifier.
        pub name: String,
        /// Graph function IDs associated with this surface (handlers, write_check callbacks,
        /// readers, or emitters).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub handlers: Vec<String>,
        /// Registration or definition location (`file:line`), when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub reg: Option<String>,
        /// Optional human-readable detail (e.g. role or registration context).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub detail: Option<String>,
    }
);

/// Category of a non-call repository symbol in [`RefIndex`] (C1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefKind {
    Type,
    Field,
    Global,
    Enumerator,
    Macro,
}

impl RefKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Field => "field",
            Self::Global => "global",
            Self::Enumerator => "enumerator",
            Self::Macro => "macro",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "type" => Some(Self::Type),
            "field" => Some(Self::Field),
            "global" => Some(Self::Global),
            "enumerator" => Some(Self::Enumerator),
            "macro" => Some(Self::Macro),
            _ => None,
        }
    }
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

record!(
    /// Non-call repository symbol referenced by functions (C1).
    #[derive(Eq)]
    RefSymbol {
        /// Stable identifier (Clang USR, or macro key `macro:<file>:<line>:<name>`).
        pub symbol: String,
        /// Human-readable qualified name (e.g. `Foo::bar`, `g_flag`, `LOG_ERR`).
        pub name: String,
        pub kind: RefKind,
        pub file: String,
        pub line: u32,
    }
);

/// Access bitmask flags stored on [`RefUse::access`] for fields and globals.
pub const REF_READ: u8 = 1;
pub const REF_WRITE: u8 = 2;
pub const REF_MAY_WRITE: u8 = 4;

record!(
    /// One function's reference to a symbol in [`RefIndex::symbols`] (C1).
    #[derive(Eq)]
    RefUse {
        /// Index into [`RefIndex::symbols`].
        pub sym: u32,
        /// Access bitmask for value symbols (`field`/`global`): `0` = non-value, `1` = read,
        /// `2` = write, `4` = may_write (non-const pointer/ref argument or address-taken).
        #[serde(default, skip_serializing_if = "is_zero_u8")]
        pub access: u8,
        /// Sorted, deduplicated 1-based expansion line numbers inside the function body.
        #[serde(
            default,
            deserialize_with = "read_list",
            skip_serializing_if = "Vec::is_empty"
        )]
        pub lines: Vec<u32>,
    }
);

record!(
    /// Compact interned reference index stored on [`Atlas::refs`] (C1).
    #[derive(Default, Eq)]
    RefIndex {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub symbols: Vec<RefSymbol>,
        /// Function ID -> sorted list of [`RefUse`] entries.
        #[serde(
            default,
            deserialize_with = "read_uses",
            skip_serializing_if = "std::collections::BTreeMap::is_empty"
        )]
        pub by_fn: std::collections::BTreeMap<String, Vec<RefUse>>,
    }
);

/// The fields of a [`RefIndex`], as a read that leaves it out checks them. This and the two below
/// must agree with the records: a test compares what they take.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SkipRefIndex {
    #[serde(default, deserialize_with = "skip_items::<_, SkipRefSymbol>")]
    symbols: (),
    #[serde(default, deserialize_with = "skip_uses")]
    by_fn: (),
}

/// The fields of a [`RefSymbol`].
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipRefSymbol {
    symbol: SkipStr,
    name: SkipStr,
    kind: RefKind,
    file: SkipStr,
    line: u32,
}

/// The fields of a [`RefUse`].
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipRefUse {
    sym: u32,
    #[serde(default)]
    access: u8,
    #[serde(default, deserialize_with = "skip_items::<_, u32>")]
    lines: (),
}

record!(Crate { pub id: String, pub name: String });

record!(Base {
    /// Package roots and dependencies used for widening. Absent in legacy snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_coverage: Option<Vec<TestPackage>>,
    pub commit: BaseCommit,
    #[serde(deserialize_with = "read_functions")]
    pub functions: Vec<Function>,
    #[serde(deserialize_with = "read_edges")]
    pub edges: Vec<Edge>,
    pub commands: Vec<Command>,
    /// Commit-0 tests when history records per-commit test deltas (absent for single snapshots
    /// and legacy atlases without commit-scoped test history).
    #[serde(
        default,
        deserialize_with = "read_tests",
        skip_serializing_if = "Option::is_none"
    )]
    pub tests: Option<Vec<Test>>,
});

record!(BaseCommit {
    pub sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<String>,
});

record!(Function {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(rename = "crate")]
    pub krate: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    /// the first paragraph of the doc comment, when it says more than `summary`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    #[serde(deserialize_with = "read_code")]
    pub code: String,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<Hub>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// the trait from outside the workspace this method implements (`core::fmt::Display`): library
    /// code calls it, so no edge of the graph has to reach it (DATA-SCHEMA 3장)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lib_trait: Option<String>,
    /// 1-based inclusive ending line of the function definition
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    /// unresolved call sites remaining in this function after IR recovery
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_calls: Option<u32>,
    /// indirect call sites in this function with zero resolved targets
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indirect_calls: Option<u32>,
    /// repo-declared non-inferred call sites with no indexed graph definition
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unindexed_calls: Option<u32>,
    /// call sites targeting functions declared outside repository scope (excluding repo-overridden virtual calls)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_calls: Option<u32>,
    /// optional language symbol metadata (access, qualifiers, canonical declaration, overrides)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<SymbolMeta>,
    /// true when every translation unit defining this function had compile errors or missing headers
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<bool>,
    /// post-preprocessing normalized AST hash (C5)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sem_hash: Option<String>,
    /// distinct active source lines in the post-preprocessing function body (C10 duplicate filter)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sem_lines: Option<u32>,
    /// hash of merged callees and referenced non-call symbol signatures (C5)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dep_hash: Option<String>,
    /// Pre-extracted one-line declaration signature (populated under `--no-code`, B8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Pre-computed static complexity metrics (populated under `--no-code`, B8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<FunctionMetrics>,
});

record!(
    /// Static complexity metrics stored on [`Function::metrics`] when code bodies are stripped (B8).
    #[derive(Eq)]
    FunctionMetrics {
        pub cyclomatic: u32,
        pub max_nesting: u32,
        pub params: u32,
        /// Deepest nesting of loop statements; absent when the body has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub loop_depth: Option<u32>,
    }
);

record!(DeclSite {
    pub file: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
});

record!(OverrideRef {
    /// stable Clang USR of the overridden base method
    pub symbol: String,
    /// human-readable qualified name (e.g. `Base::predict`)
    pub name: String,
});

record!(SymbolMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualifiers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_site: Option<DeclSite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<Vec<OverrideRef>>,
});

record!(Hub { pub callers: u64 });

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeKind {
    Call,
    Mw,
    Dyn,
    Chan,
    Spawn,
    Net,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Mw => "mw",
            Self::Dyn => "dyn",
            Self::Chan => "chan",
            Self::Spawn => "spawn",
            Self::Net => "net",
        }
    }

    /// Crossing one of these counts as an indirect step in kinship.
    pub fn is_indirect(self) -> bool {
        matches!(self, Self::Chan | Self::Spawn | Self::Net)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    Inferred,
}

record!(EdgeContext {
    /// Incoming call context on `from` (`None` matches any incoming context).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Outgoing call context entered on `to` (`None` enters the unconstrained base state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
});

record!(CallSite {
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
    /// How many loops of the calling function enclose the call; absent outside any loop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_depth: Option<u32>,
    /// Enclosing syntactic branch guards at this call site (`[outer] && [inner]`); absent when unguarded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<String>,
});

record!(Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conf: Option<Confidence>,
    /// Optional call-context transition/guard rules (absent for normal context-free edges).
    #[serde(
        default,
        deserialize_with = "read_some_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub ctx: Option<Vec<EdgeContext>>,
    /// Call-site locations inside `from`'s file (sorted, deduped); absent when location is unknown.
    #[serde(
        default,
        deserialize_with = "read_some_list",
        skip_serializing_if = "Option::is_none"
    )]
    pub sites: Option<Vec<CallSite>>,
    /// Number of dynamic dispatch targets sharing this call site (minimum across sites when merged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<u32>,
});

impl Edge {
    /// Outgoing call context(s) entered on `self.to` when traversing this edge from `(self.from, cur)`.
    /// An empty vector means this edge is not permitted in context `cur`.
    /// `None` in the returned list means the unconstrained base state of `self.to`.
    pub fn step_ctx<'a>(&'a self, cur: Option<&str>) -> Vec<Option<&'a str>> {
        let Some(rules) = self.ctx.as_deref() else {
            return vec![None];
        };
        let mut out = Vec::new();
        let pairs = rules.iter().map(|r| (r.from.as_deref(), r.to.as_deref()));
        visit_edge_contexts(pairs, cur, |target| {
            if !out.contains(&target) {
                out.push(target);
            }
        });
        out
    }

    /// [`Self::step_ctx`]'s contexts, in its order and each once, handed to `visit` without a
    /// list: for a walk that takes an edge many times.
    pub fn visit_step_ctx<'a>(&'a self, cur: Option<&str>, mut visit: impl FnMut(Option<&'a str>)) {
        let Some(rules) = self.ctx.as_deref() else {
            return visit(None);
        };
        let any = cur.is_some() && rules.iter().all(|r| r.from.is_none());
        let hit = |r: &EdgeContext| any || r.from.as_deref() == cur;
        let mut matched = false;
        for (i, r) in rules.iter().enumerate() {
            if hit(r) {
                matched = true;
                if !rules[..i].iter().any(|p| p.to == r.to && hit(p)) {
                    visit(r.to.as_deref());
                }
            }
        }
        if cur.is_none() && !matched {
            visit(None);
        }
    }
}

/// Apply the same transition rules to typed edges and to raw JSON during validation.
pub(crate) fn visit_edge_contexts<'a>(
    rules: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)> + Clone,
    incoming: Option<&str>,
    mut visit: impl FnMut(Option<&'a str>),
) {
    let has_specific = rules.clone().any(|(from, _)| from.is_some());
    let mut matched = false;
    for (from, to) in rules {
        if from == incoming || (incoming.is_some() && !has_specific) {
            visit(to);
            matched = true;
        }
    }
    if incoming.is_none() && !matched {
        visit(None);
    }
}

record!(Command {
    pub id: String,
    pub group: String,
    pub verb: String,
    pub label: String,
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reg: Option<String>,
});

record!(Commit {
    pub sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<FileChange>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<Delta>,
});

record!(FileChange { pub path: String, pub add: u64, pub del: u64 });

record!(Delta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_coverage: Option<Vec<TestPackage>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functions: Option<FunctionDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edges: Option<EdgeDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<CommandDelta>,
    #[serde(
        default,
        deserialize_with = "read_test_delta",
        skip_serializing_if = "Option::is_none"
    )]
    pub tests: Option<TestDelta>,
});

record!(FunctionDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<Vec<Function>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<Vec<Function>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<String>>,
});

record!(EdgeDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<Vec<Edge>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<EdgeRef>>,
});

record!(EdgeRef { pub from: String, pub to: String });

record!(CommandDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<Vec<Command>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<String>>,
});

record!(TestDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<Vec<Test>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<Vec<Test>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<String>>,
});

/// Kind of non-graph dependency tracked for test impact selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestDepKind {
    Const,
    Type,
    Helper,
}

impl TestDepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Const => "const",
            Self::Type => "type",
            Self::Helper => "helper",
        }
    }
}

record!(TestDep {
    pub id: String,
    pub kind: TestDepKind,
    pub hash: String,
});

record!(TestEntryCtx {
    pub entry: String,
    pub ctx: Vec<String>,
});

record!(TestPackage {
    pub name: String,
    pub dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps: Option<Vec<String>>,
});

record!(Test {
    /// Target-scoped stable identifier distinguishing same-name tests across crates/targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    #[serde(rename = "crate", default, skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// the test framework of a C/C++ test (`gtest`, `Catch2`, `doctest`, `ctest`, or a
    /// `[cpp] test_macros` name)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<Vec<String>>,
    /// Compact non-graph impact dependencies (constants/statics, serde types, test-only helpers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deps: Option<Vec<TestDep>>,
    /// Optional per-entry call contexts entered by this test (absent means unconstrained base state).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_ctx: Option<Vec<TestEntryCtx>>,
    /// Analysis gaps in this test and its helpers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<Vec<String>>,
    /// Repository-relative paths read by the test or its helpers.
    /// `None` means uncollected; `Some(vec![])` means collected with no input files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_files: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
});

/// The fields of a [`Test`], as [`Atlas::graph_from_json`] checks them. The two must agree:
/// tests/schema.rs compares what they take.
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct SkipTest {
    id: Option<SkipStr>,
    name: SkipStr,
    #[serde(rename = "crate")]
    krate: Option<SkipStr>,
    kind: Option<SkipStr>,
    framework: Option<SkipStr>,
    entry: Option<SkipList<SkipStr>>,
    deps: Option<SkipList<SkipTestDep>>,
    entry_ctx: Option<SkipList<SkipTestEntryCtx>>,
    unresolved: Option<SkipList<SkipStr>>,
    input_files: Option<SkipList<SkipStr>>,
    since: Option<SkipStr>,
}

/// The fields of a [`TestDep`].
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipTestDep {
    id: SkipStr,
    kind: TestDepKind,
    hash: SkipStr,
}

/// The fields of a [`TestEntryCtx`].
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipTestEntryCtx {
    entry: SkipStr,
    ctx: SkipList<SkipStr>,
}

/// The fields of a [`TestDelta`].
#[allow(dead_code)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkipTestDelta {
    added: Option<SkipList<SkipTest>>,
    modified: Option<SkipList<SkipTest>>,
    removed: Option<SkipList<SkipStr>>,
}

impl Test {
    /// Stable identity key for matching the same test across commits and targets.
    /// Prefers `id`; otherwise falls back to `(crate, kind, framework, name)` so legacy
    /// records without `id` still separate same-name tests across crates or test kinds.
    pub fn identity_key(&self) -> Cow<'_, str> {
        if let Some(id) = self.id.as_deref().filter(|s| !s.is_empty()) {
            return Cow::Borrowed(id);
        }
        match (
            self.krate.as_deref().unwrap_or(""),
            self.kind.as_deref().unwrap_or(""),
            self.framework.as_deref().unwrap_or(""),
        ) {
            ("", "", "") => Cow::Borrowed(&self.name),
            (k, kind, fw) => {
                let mut out = String::new();
                if !k.is_empty() {
                    out.push_str(k);
                    out.push_str("::");
                }
                if !kind.is_empty() {
                    out.push_str(kind);
                    out.push(':');
                }
                if !fw.is_empty() {
                    out.push_str(fw);
                    out.push(':');
                }
                out.push_str(&self.name);
                Cow::Owned(out)
            }
        }
    }
}

record!(Coupling {
    pub id: String,
    pub label: String,
    pub functions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
});

record!(Policy {
    pub full_run_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_run_label: Option<String>,
});

record!(Ui {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<UiStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_note: Option<String>,
});

record!(UiStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
});

// The state chart (docs/DATA-SCHEMA.md 11장): states and transitions of a TLA+ spec's state
// graph, the functions implementing each action, and what checks each invariant.
record!(Statechart {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<ScVariable>>,
    pub states: Vec<ScState>,
    pub transitions: Vec<ScTransition>,
    pub actions: Vec<ScAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariants: Option<Vec<ScInvariant>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bug: Option<ScBug>,
});

record!(ScVariable {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maps: Option<Vec<String>>,
});

record!(ScState {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init: Option<bool>,
});

record!(ScTransition { pub from: String, pub to: String, pub action: String });

record!(ScAction {
    pub name: String,
    pub functions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
});

record!(ScInvariant {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functions: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<Vec<String>>,
});

record!(ScBug {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariant: Option<String>,
    pub states: Vec<String>,
    pub actions: Vec<String>,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_gives_the_same_atlas_and_can_leave_refs_out() {
        let text = include_str!("../../../fixtures/strata/atlas-data.json");
        let refs = r#"{"symbols": [{"symbol": "s\"]", "name": "s", "kind": "global",
            "file": "a.c", "line": 3}], "byFn": {"f}": [{"sym": 0, "access": 3, "lines": [4, 9]}]}}"#;
        let with = |refs: &str| text.replacen('{', &format!("{{\"refs\": {refs},"), 1);
        let read = |text: &str, skip| Atlas::from_reader(&mut text.as_bytes(), text.len(), skip);

        let whole = Atlas::from_json(&with(refs)).unwrap();
        assert_eq!(whole.refs.as_ref().unwrap().by_fn["f}"][0].lines, [4, 9]);
        let mut without = whole.clone();
        without.refs = None;
        assert!(read(&with(refs), true).as_ref() == Some(&without));
        // the next read keeps them
        assert!(read(&with(refs), false).as_ref() == Some(&whole));
        assert!(read(text, true).as_ref() == Some(&without));
        assert!(read(&with("null"), true).as_ref() == Some(&without));

        // what is passed over is still JSON, not nested without an end
        let deep = "[".repeat(99) + &"]".repeat(99);
        for bad in [
            "", "[1,]", "[1 2]", "{\"a\"}", "{1: 2}", "[}", "tru", "\"\\x\"", &deep,
        ] {
            assert!(read(&with(bad), true).is_none(), "{bad}");
        }
        assert!(read(&text.replacen(crate::SCHEMA, "other/1", 1), true).is_none());
        assert!(read(&text[..text.len() / 2], true).is_none());
    }

    /// Each option leaves out its own part and refuses what the whole read does, and the next read
    /// on the thread has everything again.
    #[test]
    fn what_is_left_out_is_checked_as_its_records() {
        let text = include_str!("../../../fixtures/strata/atlas-data.json");
        let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
        v["refs"] = serde_json::json!({
            "symbols": [{"symbol": "s", "name": "s", "kind": "global", "file": "a.c", "line": 3}],
            "byFn": {"f": [{"sym": 0, "access": 3, "lines": [4, 9]}]},
        });
        let test = v["tests"][0].clone();
        v["commits"][0]["delta"]["tests"] =
            serde_json::json!({"added": [test], "modified": [test], "removed": ["t"]});
        let read = |v: &serde_json::Value, options| {
            let text = v.to_string();
            Atlas::from_reader_opts(&mut text.as_bytes(), text.len(), options)
        };
        let none = ReadOptions::default();
        let refs = ReadOptions {
            skip_refs: true,
            ..none
        };
        let code = ReadOptions {
            skip_code: true,
            ..none
        };
        let tests = ReadOptions {
            skip_tests: true,
            ..none
        };

        let whole = read(&v, none).unwrap();
        let mut want = whole.clone();
        want.refs = None;
        assert!(read(&v, refs).unwrap() == want);
        let mut want = whole.clone();
        want.tests = None;
        want.commits.as_mut().unwrap()[0]
            .delta
            .as_mut()
            .unwrap()
            .tests = None;
        assert!(read(&v, tests).unwrap() == want);
        let got = read(&v, code).unwrap();
        assert!(got.base.functions.iter().all(|f| f.code.is_empty()));
        assert!(got.refs == whole.refs && got.tests == whole.tests);

        let mut refused = 0;
        for (at, options) in [
            ("/refs", refs),
            ("/refs/symbols/0", refs),
            ("/refs/byFn", refs),
            ("/refs/byFn/f/0", refs),
            ("/commits/0/delta/tests", tests),
            ("/commits/0/delta/tests/added/0", tests),
        ] {
            let record = v.pointer(at).unwrap().as_object().unwrap().clone();
            for key in record.keys() {
                let mut variants = vec![record.clone(), record.clone()];
                variants[0].shift_remove(key);
                let moved = variants[1].shift_remove(key).unwrap();
                variants[1].insert(format!("{key}2"), moved);
                for bad in [
                    "null",
                    "7",
                    "300",
                    "true",
                    "\"x\"",
                    "[]",
                    "[7]",
                    "[\"x\"]",
                    "{}",
                    "[{}]",
                    "[{\"sym\": \"bad\"}]",
                ] {
                    let mut other = record.clone();
                    other[key] = serde_json::from_str(bad).unwrap();
                    variants.push(other);
                }
                for record in variants {
                    let mut w = v.clone();
                    *w.pointer_mut(at).unwrap() = record.into();
                    let whole = read(&w, none).is_some();
                    assert_eq!(read(&w, options).is_some(), whole, "{at} {key}: {w}");
                    if options.skip_refs {
                        let text = w.to_string();
                        let graph = crate::CallGraph::read(&mut text.as_bytes(), text.len());
                        assert_eq!(graph.is_some(), whole, "{at} {key}");
                    }
                    refused += usize::from(!whole);
                }
            }
        }
        assert!(refused > 100, "{refused}");
        assert!(read(&v, none).unwrap() == whole);
    }
}
