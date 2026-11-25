//! repo-atlas: checks atlas data and packs it with the viewer into one offline HTML file.
#![forbid(unsafe_code)]

mod pack;

use anyhow::Context;
use atlas_model::{Report, validate};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "repo-atlas",
    version,
    about = "Repo Atlas 데이터 검사와 오프라인 HTML 패킹"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// atlas-data 파일을 검사한다. 오류가 있으면 종료 코드 1
    Validate {
        /// atlas-data JSON 파일
        file: PathBuf,
        /// 출력 형식
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
    },
    /// 검사를 통과한 데이터를 뷰어, dagre, 글꼴과 함께 HTML 한 파일로 묶는다
    Pack {
        /// atlas-data JSON 파일
        file: PathBuf,
        /// 출력 파일
        #[arg(long, default_value = "repo-atlas.html")]
        out: PathBuf,
        /// 데이터를 넣는 방식
        #[arg(long, value_enum, default_value_t = pack::Encoding::Gzip)]
        encoding: pack::Encoding,
        /// 실행 파일에 들어 있는 뷰어 대신 쓸 템플릿. 같은 폴더의 engine.js를 함께 읽는다
        #[arg(long)]
        template: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

/// Exit codes: 0 ok, 1 the data has errors, 2 usage or I/O problem.
enum Failure {
    Data,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

fn read_json(path: &Path) -> anyhow::Result<Value> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("{} JSON 형식 오류", path.display()))
}

/// The text report, line for line what the Node validator printed before it was retired.
fn text_report(r: &Report) -> String {
    let mut s = r
        .stats
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    s.push('\n');
    for w in &r.warnings {
        s.push_str(&format!("WARN  {}  {}\n", w.code, w.message));
    }
    for e in &r.errors {
        s.push_str(&format!("ERROR {}  {}\n", e.code, e.message));
    }
    if r.errors.is_empty() {
        s.push_str(&format!("PASS (경고 {})\n", r.warnings.len()));
    } else {
        s.push_str(&format!(
            "FAIL (오류 {}, 경고 {})\n",
            r.errors.len(),
            r.warnings.len()
        ));
    }
    s
}

/// JSON with one-space indentation, like `JSON.stringify(v, null, 1)`.
fn json_pretty(r: &Report) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    serde::Serialize::serialize(r, &mut ser).expect("serializing to memory");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

fn run(cli: Cli) -> Result<(), Failure> {
    let mut stdout = std::io::stdout().lock();
    match cli.command {
        Command::Validate { file, format } => {
            let data = read_json(&file)?;
            let report = validate(&data);
            let text = match format {
                Format::Text => text_report(&report),
                Format::Json => json_pretty(&report) + "\n",
            };
            stdout.write_all(text.as_bytes()).context("출력 실패")?;
            if report.ok() {
                Ok(())
            } else {
                Err(Failure::Data)
            }
        }
        Command::Pack {
            file,
            out,
            encoding,
            template,
        } => {
            let data = read_json(&file)?;
            let report = validate(&data);
            for w in &report.warnings {
                writeln!(stdout, "WARN  {}  {}", w.code, w.message).context("출력 실패")?;
            }
            if !report.ok() {
                for e in &report.errors {
                    eprintln!("ERROR {}  {}", e.code, e.message);
                }
                eprintln!(
                    "데이터 오류 {}건. repo-atlas validate로 확인하세요.",
                    report.errors.len()
                );
                return Err(Failure::Data);
            }
            let viewer = match &template {
                Some(t) => pack::Viewer::from_file(t)?,
                None => pack::Viewer::embedded(),
            };
            let built = pack::pack(&viewer, &data, encoding)?;
            std::fs::write(&out, &built.html)
                .with_context(|| format!("{} 쓰기 실패", out.display()))?;
            let shown = std::path::absolute(&out).unwrap_or(out);
            writeln!(stdout, "{}  {}", shown.display(), built.summary(encoding))
                .context("출력 실패")?;
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Data) => ExitCode::from(1),
        Err(Failure::Other(e)) => {
            eprintln!("repo-atlas: {e:#}");
            ExitCode::from(2)
        }
    }
}
