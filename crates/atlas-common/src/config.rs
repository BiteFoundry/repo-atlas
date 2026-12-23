//! `atlas.toml`: what extraction cannot find out by itself. Every part is optional.
//!
//! ```toml
//! [repo]
//! name = "mdbook"
//! badge = "내부 문서용"
//!
//! exclude = ["crates/xtask/"]          # path prefixes left out of the map
//!
//! [policy]                             # default: Cargo.lock, Cargo.toml, build.rs, .proto, migrations
//! full_run_paths = ['(^|/)Cargo\.lock$', '^theme/']
//! full_run_label = "Cargo.lock, theme/"
//!
//! [[couplings]]                        # functions that share data the call graph does not show
//! id = "config"
//! label = "book.toml 설정"
//! functions = ["mdbook_core::config::Config::from_str", "mdbook_driver::mdbook::MDBook::load"]
//!
//! [[commands]]                         # entry points no adapter finds
//! id = "reload"
//! group = "내부 트리거"
//! verb = "TIMER"
//! label = "reload loop"
//! root = "mdbook::cmd::watch::poller::rebuild_on_change"
//!
//! [ui]
//! samples = ["책을 빌드하면 무엇이 실행되나?"]
//! start = { command = "mdbook build" }
//!
//! [index]                              # cargo features rust-analyzer indexes with; build's
//! features = ["self-update"]           # --features, --all-features, --no-default-features win
//! all_features = false
//! no_default_features = false
//!
//! [cpp]                                # C and C++ repositories (BUILD-GUIDE 2.8); build's
//! compile_commands = "out/compile_commands.json"   # --compile-commands wins
//! cmake_args = ["-DWITH_TESTS=OFF"]    # given to the CMake configure
//! build_dir = "/tmp/proj-build"        # where CMake configures (default: the temporary folder)
//! exclude = ["third_party/"]           # more path prefixes left out, for C and C++ only
//! test_macros = ["MY_TEST"]            # the repository's own macros that register a test
//!
//! [[cpp.command_registrars]]           # functions that register a command; first match wins
//! function = "app::Registry::add"      # `*` matches any run; without `::`, the bare name
//! name_arg = 0                         # 0-based, not counting `this`: a string literal
//! handler_arg = 2                      # 0-based: a function of the repository
//! ```
use atlas_model::schema::{Command, Coupling, Policy, Ui, UiStart};
use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub repo: RepoConfig,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub policy: Option<PolicyConfig>,
    #[serde(default)]
    pub couplings: Vec<CouplingConfig>,
    #[serde(default)]
    pub commands: Vec<CommandConfig>,
    pub ui: Option<UiConfig>,
    pub index: Option<IndexConfig>,
    pub cpp: Option<CppConfig>,
    pub tcl: Option<TclConfig>,
}

/// `[tcl]`: Tcl indexing and static test discovery options (C7).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct TclConfig {
    /// Glob patterns matching Tcl test scripts whose command invocations map directly into
    /// `Test.entry` handler IDs instead of creating graph function nodes.
    #[serde(default)]
    pub test_globs: Vec<String>,
}

/// Custom C/C++ command registrar pattern for `[cpp.command_registrars]` (C8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRegistrar {
    /// Function name or glob pattern (e.g. `"register_cmd"`, `"*_register_command"`).
    pub function: String,
    /// 0-based argument index carrying the literal command name string.
    pub name_arg: usize,
    /// 0-based argument index carrying the C/C++ handler function pointer/reference.
    pub handler_arg: usize,
}

/// Application variable registration and read patterns for `[cpp.app_vars]` (C8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppVarConfig {
    /// Function names or glob patterns that define/register an app variable.
    #[serde(default)]
    pub define_fns: Vec<String>,
    /// Function names or glob patterns that read an app variable.
    #[serde(default)]
    pub read_fns: Vec<String>,
    /// 0-based argument index of the variable name literal (default: 0).
    #[serde(default)]
    pub name_arg: Option<usize>,
    /// Optional 0-based argument index of a write-check callback handler on `define_fns`.
    #[serde(default)]
    pub check_arg: Option<usize>,
}

/// Message emission patterns for `[cpp.messages]` (C8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct MessageConfig {
    /// Function names or glob patterns that emit a diagnostic/user message.
    #[serde(default)]
    pub emit_fns: Vec<String>,
    /// 0-based argument index of the message ID literal (default: 0).
    #[serde(default)]
    pub id_arg: Option<usize>,
}

/// `[cpp]`: how a C or C++ repository is indexed. Rust builds do not read it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CppConfig {
    /// the compile commands file, relative to the repository
    pub compile_commands: Option<String>,
    /// arguments for the CMake configure
    #[serde(default)]
    pub cmake_args: Vec<String>,
    /// the folder CMake configures into
    pub build_dir: Option<String>,
    /// path prefixes left out of the map, besides the top-level `exclude`
    #[serde(default)]
    pub exclude: Vec<String>,
    /// file name endings of generated code, parsed but left out of the map like a library;
    /// `None`: protobuf and gRPC output (`.pb.h`, `.pb.cc`), `[]`: none
    pub generated: Option<Vec<String>>,
    /// macros of the repository's own that define a test the gtest way: a namespace-scope
    /// variable registering a function (gtest, Catch2 and doctest are found without it)
    #[serde(default)]
    pub test_macros: Vec<String>,
    /// how symlinks are handled during path normalization: `"resolve"` (default) or `"keep"`
    pub symlinks: Option<String>,
    /// additional source roots outside the repository (`"dir"` or `"label=dir"`)
    #[serde(default)]
    pub include_roots: Vec<String>,
    /// prefix rewrites applied to compile_commands paths (`"from=to"`)
    #[serde(default)]
    pub path_map: Vec<String>,
    /// explicit Clang builtin resource directory (`-resource-dir`)
    pub clang_resource_dir: Option<String>,
    /// optional comment labels prioritized for function summaries (e.g. `["ABSTRACT:", "PURPOSE:"]`)
    pub summary_labels: Option<Vec<String>>,
    /// custom command registrar patterns for external surfaces (C8)
    #[serde(default)]
    pub command_registrars: Vec<CommandRegistrar>,
    /// application variable definition/read patterns for external surfaces (C8)
    pub app_vars: Option<AppVarConfig>,
    /// message emission patterns for external surfaces (C8)
    pub messages: Option<MessageConfig>,
    /// treat `.c` files without explicit `-x` as C++ even for non-C++ driver names
    #[serde(default)]
    pub force_cpp: bool,
    /// opt-in macro-isolated cluster PCH for faster cold C/C++ indexing (`--fast-pch`)
    #[serde(default)]
    pub fast_pch: bool,
}

/// `[index]`: the cargo feature options for indexing, as on cargo's command line.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexConfig {
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub all_features: bool,
    #[serde(default)]
    pub no_default_features: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    pub name: Option<String>,
    pub badge: Option<String>,
    pub version: Option<String>,
    #[serde(default)]
    pub library: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    pub full_run_paths: Vec<String>,
    pub full_run_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CouplingConfig {
    pub id: String,
    pub label: String,
    pub functions: Vec<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandConfig {
    pub id: String,
    pub group: String,
    pub verb: String,
    pub label: String,
    pub root: String,
    pub desc: Option<String>,
    /// Cargo binary name, paired with argv to identify a process entry.
    pub bin: Option<String>,
    /// Exact arguments after the executable name.
    pub argv: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    pub start: Option<StartConfig>,
    pub samples: Option<Vec<String>>,
    pub search_placeholder: Option<String>,
    pub catalog_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartConfig {
    pub command: Option<String>,
    pub function: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("atlas.toml: {0}")]
pub struct ConfigError(#[from] toml::de::Error);

impl Config {
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(text)?)
    }

    pub fn excluded(&self, path: &str) -> bool {
        fn norm(s: &str) -> std::borrow::Cow<'_, str> {
            if s.contains('\\') {
                std::borrow::Cow::Owned(s.replace('\\', "/"))
            } else {
                std::borrow::Cow::Borrowed(s)
            }
        }
        let path = norm(path);
        self.exclude.iter().any(|p| path.starts_with(&*norm(p)))
    }

    pub fn policy(&self) -> Option<Policy> {
        self.policy.as_ref().map(|p| Policy {
            full_run_paths: p.full_run_paths.clone(),
            full_run_label: p.full_run_label.clone(),
        })
    }

    pub fn couplings(&self) -> Option<Vec<Coupling>> {
        (!self.couplings.is_empty()).then(|| {
            self.couplings
                .iter()
                .map(|c| Coupling {
                    id: c.id.clone(),
                    label: c.label.clone(),
                    functions: c.functions.clone(),
                    note: c.note.clone(),
                })
                .collect()
        })
    }

    pub fn commands(&self) -> Vec<Command> {
        self.commands
            .iter()
            .map(|c| Command {
                id: c.id.clone(),
                group: c.group.clone(),
                verb: c.verb.clone(),
                label: c.label.clone(),
                root: c.root.clone(),
                desc: c.desc.clone(),
                reg: Some("atlas.toml".into()),
            })
            .collect()
    }

    pub fn ui(&self) -> Option<Ui> {
        self.ui.as_ref().map(|u| Ui {
            start: u.start.as_ref().map(|s| UiStart {
                command: s.command.clone(),
                function: s.function.clone(),
            }),
            samples: u.samples.clone(),
            search_placeholder: u.search_placeholder.clone(),
            catalog_note: u.catalog_note.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_part_and_rejects_typos() {
        let c = Config::from_toml(
            "exclude = [\"crates/xtask/\"]\n[repo]\nname = \"x\"\n[policy]\nfull_run_paths = ['^a$']\n[[couplings]]\nid = \"c\"\nlabel = \"l\"\nfunctions = [\"f\"]\n[[commands]]\nid = \"t\"\ngroup = \"g\"\nverb = \"TIMER\"\nlabel = \"t\"\nroot = \"f\"\n[ui]\nstart = { command = \"t\" }\n",
        )
        .expect("config");
        assert!(c.excluded("crates/xtask/src/main.rs") && !c.excluded("src/main.rs"));
        assert_eq!(c.repo.name.as_deref(), Some("x"));
        assert_eq!(
            c.policy().map(|p| p.full_run_paths),
            Some(vec!["^a$".to_string()])
        );
        assert_eq!(c.commands()[0].reg.as_deref(), Some("atlas.toml"));
        assert!(Config::from_toml("[repo]\nnmae = \"x\"\n").is_err());
        assert_eq!(Config::from_toml("").expect("empty"), Config::default());
        let i =
            Config::from_toml("[index]\nfeatures = [\"a\", \"p/b\"]\nno_default_features = true\n")
                .expect("index")
                .index
                .expect("[index]");
        assert_eq!(i.features, ["a", "p/b"]);
        assert!(i.no_default_features && !i.all_features);
        assert!(Config::from_toml("[index]\nfeature = [\"a\"]\n").is_err());
        let c = Config::from_toml(
            "[cpp]\ncompile_commands = \"out/cc.json\"\ncmake_args = [\"-DX=1\"]\nexclude = [\"third_party/\"]\n",
        )
        .expect("cpp")
        .cpp
        .expect("[cpp]");
        assert_eq!(c.compile_commands.as_deref(), Some("out/cc.json"));
        assert_eq!(
            (c.cmake_args.len(), c.exclude.len(), c.build_dir),
            (1, 1, None)
        );
        assert!(Config::from_toml("[cpp]\ncmake_arg = []\n").is_err());
    }

    #[test]
    fn excluded_accepts_windows_backslashes() {
        let c =
            Config::from_toml(r#"exclude = ["crates\\xtask\\", "examples\\"]"#).expect("config");
        assert!(c.excluded("crates/xtask/src/main.rs"));
        assert!(c.excluded(r"crates\xtask\src\main.rs"));
        assert!(c.excluded("examples/demo.rs"));
        assert!(!c.excluded("crates/app/src/main.rs"));
    }
}
