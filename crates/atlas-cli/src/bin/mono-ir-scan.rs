use anyhow::{Context, Result, bail};
use atlas_common::mono_ir::{DebugIndex, scan_ir_files};
use serde::Deserialize;
use std::ffi::OsString;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{self, Command},
};

fn rustc(compiler: OsString, mut args: Vec<OsString>) -> io::Result<i32> {
    if let Some(emit) = args
        .iter_mut()
        .find(|arg| arg.as_encoded_bytes().starts_with(b"--emit="))
    {
        emit.push(",llvm-ir");
        args.extend(
            [
                "-Copt-level=0",
                "-Cdebuginfo=1",
                "-Csymbol-mangling-version=v0",
            ]
            .map(OsString::from),
        );
    }
    Ok(Command::new(compiler)
        .args(args)
        .status()?
        .code()
        .unwrap_or(1))
}

#[derive(Deserialize)]
struct Atlas {
    base: Base,
    repo: Option<Repo>,
}

#[derive(Deserialize)]
struct Repo {
    lang: Option<String>,
}

#[derive(Deserialize)]
struct Base {
    functions: Vec<Function>,
}

#[derive(Deserialize)]
struct Function {
    id: String,
    #[serde(default)]
    name: String,
    file: String,
    line: u32,
    #[serde(default)]
    code: String,
}

fn ir_files(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            ir_files(&path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "ll") {
            files.push(path);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mut workspace = None;
    let mut atlas = None;
    let mut ir_dir = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--workspace") => workspace = args.next().map(PathBuf::from),
            Some("--atlas") => atlas = args.next().map(PathBuf::from),
            Some("--ir-dir") => ir_dir = args.next().map(PathBuf::from),
            Some(_)
                if workspace.is_none()
                    && atlas.is_none()
                    && ir_dir.is_none()
                    && Path::new(&arg)
                        .file_stem()
                        .is_some_and(|stem| stem == "rustc") =>
            {
                process::exit(rustc(arg, args.collect())?);
            }
            _ => bail!("Unexpected argument: {arg:?}"),
        }
    }
    let (Some(workspace), Some(atlas), Some(ir_dir)) = (workspace, atlas, ir_dir) else {
        bail!("Usage: mono-ir-scan --workspace DIR --atlas ATLAS.JSON --ir-dir DIR");
    };
    let input = fs::read(&atlas).with_context(|| atlas.display().to_string())?;
    let atlas: Atlas =
        serde_json::from_slice(input.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&input))?;
    let functions = atlas.base.functions.iter();
    let index = if matches!(
        atlas.repo.and_then(|r| r.lang).as_deref(),
        Some("c" | "cpp")
    ) {
        DebugIndex::new_cpp(functions.map(|f| {
            (
                f.file.as_str(),
                f.line,
                f.id.as_str(),
                f.name.as_str(),
                f.code.as_str(),
            )
        }))
    } else {
        atlas_extract::rust_debug_index(
            functions.map(|f| (f.file.as_str(), f.line, f.id.as_str(), f.code.as_str())),
        )
    };
    let mut files = Vec::new();
    ir_files(&ir_dir, &mut files).with_context(|| ir_dir.display().to_string())?;
    if files.is_empty() {
        bail!("No LLVM IR files under {}", ir_dir.display());
    }
    files.sort();
    let report = scan_ir_files(&workspace, &files, &index)?;
    serde_json::to_writer(io::stdout().lock(), &report)?;
    Ok(())
}
