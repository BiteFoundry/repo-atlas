use super::{
    BuildArgs, Failure, Lang, build, head_commit, load_config, merge, output_guard::StagedSet,
};
use atlas_model::schema::{Base, Command};
use atlas_model::validate::validate_atlas;
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

/// `build` of a Tcl, TS/JS, Go or Python repository.
pub(super) fn build_script_lang(
    lang: Lang,
    dir: &Path,
    args: BuildArgs,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let config = load_config(dir, args.config.as_deref())?;
    let (configured, policy) = (config.commands(), config.policy());
    let (couplings, ui) = (config.couplings(), config.ui());
    let out = args.output().to_owned();
    let (display, language) = match lang {
        Lang::Tcl => ("Tcl", "tcl"),
        Lang::Ts => ("TS/JS", "typescript"),
        Lang::Go => ("Go", "go"),
        _ => ("Python", "python"),
    };
    let name = args
        .name
        .or_else(|| config.repo.name.clone())
        .or_else(|| {
            std::path::absolute(dir)
                .ok()
                .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| language.into());
    let commit = head_commit(dir);
    let repo = atlas_model::schema::Repo {
        name,
        badge: config.repo.badge,
        example: None,
        version: config.repo.version,
        lang: Some(language.into()),
        library: (args.library || config.repo.library).then_some(true),
    };
    let (mut atlas, files) = match lang {
        Lang::Tcl => {
            let test_globs = config
                .tcl
                .as_ref()
                .map(|t| t.test_globs.clone())
                .unwrap_or_default();
            let mut built = atlas_tcl::build(&atlas_tcl::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude,
                test_globs,
            })?;
            merge::ensure_tcl_commands(&mut built.atlas, &built.export);
            (built.atlas, built.files)
        }
        Lang::Ts => {
            let mut built = atlas_ts::build(&atlas_ts::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude,
            })?;
            merge::ensure_ts_commands(&mut built.atlas);
            (built.atlas, built.files)
        }
        Lang::Go => {
            let mut built = atlas_go::build(&atlas_go::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude.clone(),
            })?;
            merge::ensure_go_commands(&mut built.atlas);
            merge::build_and_merge_ts(&mut built.atlas, dir, &config.exclude)?;
            (built.atlas, built.files)
        }
        _ => {
            let mut built = atlas_py::build(&atlas_py::Options {
                dir: dir.to_path_buf(),
                repo,
                commit,
                exclude: config.exclude.clone(),
            })?;
            merge::ensure_py_commands(&mut built.atlas);
            merge::build_and_merge_ts(&mut built.atlas, dir, &config.exclude)?;
            (built.atlas, built.files)
        }
    };
    let missing = add_commands(&mut atlas.base, configured);
    (atlas.policy, atlas.couplings, atlas.ui) = (policy, couplings, ui);
    write_script(
        atlas,
        files,
        display,
        args.no_code,
        args.bin_cache,
        &missing,
        &out,
        stdout,
    )
}

/// Adds atlas.toml's commands after the ones found, whose ids win. Gives those whose root function
/// is not in the data, which are left out.
fn add_commands(base: &mut Base, configured: Vec<Command>) -> Vec<String> {
    let ids: HashSet<&str> = base.functions.iter().map(|f| f.id.as_str()).collect();
    let (found, missing): (Vec<_>, Vec<_>) =
        (configured.into_iter()).partition(|c| ids.contains(c.root.as_str()));
    base.commands.extend(found);
    let mut seen = HashSet::new();
    base.commands.retain(|c| seen.insert(c.id.clone()));
    let shown = missing.iter().map(|c| format!("{} → {}", c.id, c.root));
    shown.collect()
}

#[allow(clippy::too_many_arguments)]
fn write_script(
    mut atlas: atlas_model::Atlas,
    files: usize,
    display: &str,
    no_code: bool,
    bin_cache: bool,
    missing: &[String],
    out: &Path,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    if no_code {
        build::strip_code(&mut atlas);
    }
    let b = &atlas.base;
    let (functions, edges, commands) = (b.functions.len(), b.edges.len(), b.commands.len());
    let checked = validate_atlas(&atlas);
    let mut staged = StagedSet::default();
    let written_source = staged.atlas(out, &atlas)?;
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let mut s = format!(
        "{}\n{display} 파일 {files}개, 함수 {functions}개, 엣지 {edges}개, 커맨드 {commands}개\n",
        shown.display(),
    );
    if !missing.is_empty() {
        s.push_str(&format!(
            "atlas.toml 커맨드 중 시작 함수가 없어 뺀 것: {}\n",
            missing.join(", ")
        ));
    }
    staged.finish(&checked, s, stdout)?;
    if bin_cache {
        crate::format::publish_bin_cache(out, &mut atlas, &written_source);
    }
    Ok(())
}

#[test]
fn script_build_applies_the_common_config_sections() {
    use clap::Parser;
    let dir = std::env::temp_dir().join(format!("atlas-script-config-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("app.tcl"), "proc greet {} { puts hi }\ngreet\n").unwrap();
    let out = dir.join("atlas-data.json");
    let build = || {
        let (dir, out) = (dir.to_str().unwrap(), out.to_str().unwrap());
        let cli = [
            "repo-atlas",
            "build",
            dir,
            "--lang",
            "tcl",
            "--overwrite",
            "--out",
            out,
        ];
        let super::Command::Build(args) = super::Cli::try_parse_from(cli).unwrap().command else {
            panic!("build");
        };
        let mut stdout = Vec::new();
        let built = build_script_lang(Lang::Tcl, Path::new(dir), args, &mut stdout);
        assert!(built.is_ok(), "{}", String::from_utf8_lossy(&stdout));
        let atlas = super::read_atlas(Path::new(out)).unwrap();
        (atlas, String::from_utf8(stdout).unwrap())
    };
    let (plain, text) = build();
    assert!(!text.contains("atlas.toml"), "{text}");
    let found = plain.base.commands[0].clone();
    let greet = plain
        .base
        .functions
        .iter()
        .find(|f| f.name.contains("greet"));
    let greet = &greet.unwrap().id;
    let command = |id: &str, root: &str| {
        format!(
            "[[commands]]\nid = {id:?}\ngroup = \"g\"\nverb = \"RUN\"\nlabel = \"mine\"\nroot = {root:?}\n"
        )
    };
    let toml = [
        command("mine", greet),
        command("gone", "no::such"),
        command(&found.id, greet),
        "[policy]\nfull_run_paths = ['^ci/']\n".into(),
        format!("[[couplings]]\nid = \"c\"\nlabel = \"l\"\nfunctions = [{greet:?}]\n"),
        "[ui]\nstart = { command = \"mine\" }\n".into(),
    ];
    std::fs::write(dir.join("atlas.toml"), toml.concat()).unwrap();
    let (atlas, text) = build();
    assert!(text.contains("뺀 것: gone → no::such\n"), "{text}");
    let commands = &atlas.base.commands;
    assert_eq!(commands.len(), plain.base.commands.len() + 1);
    assert_eq!(commands[0], found);
    let mine = commands.last().unwrap();
    assert_eq!((&*mine.id, &mine.root), ("mine", greet));
    assert_eq!(atlas.policy.unwrap().full_run_paths, ["^ci/"]);
    assert_eq!(atlas.couplings.unwrap()[0].functions, [greet.as_str()]);
    assert_eq!(
        atlas.ui.unwrap().start.unwrap().command.as_deref(),
        Some("mine")
    );
    std::fs::remove_dir_all(dir).unwrap();
}
