use super::{
    BuildArgs, Failure, Lang, build, head_commit, load_config, merge, text_report, write_json_file,
};
use anyhow::Context;
use atlas_model::validate;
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
    let out = args.out.as_deref().unwrap_or(Path::new("atlas-data.json"));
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
    let (atlas, files) = match lang {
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
    write_script(atlas, files, display, args.no_code, out, stdout)
}

fn write_script(
    mut atlas: atlas_model::Atlas,
    files: usize,
    display: &str,
    no_code: bool,
    out: &Path,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    if no_code {
        build::strip_code(&mut atlas);
    }
    let data = serde_json::to_value(&atlas).context("데이터 직렬화")?;
    let b = &atlas.base;
    let (functions, edges, commands) = (b.functions.len(), b.edges.len(), b.commands.len());
    drop(atlas);
    let checked = validate(&data);
    write_json_file(out, &data)?;
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let s = format!(
        "{}\n{display} 파일 {files}개, 함수 {functions}개, 엣지 {edges}개, 커맨드 {commands}개\n{}",
        shown.display(),
        text_report(&checked)
    );
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}
