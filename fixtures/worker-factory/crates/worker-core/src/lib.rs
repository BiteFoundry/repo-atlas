//! Cross-crate worker execution library: takes an optional command factory in `Plan` and spawns
//! child worker processes only when `jobs > 1`.
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

/// Factory creating a fresh worker `Command` (same shape as `dyn Fn() -> Command + Sync`).
pub type CmdFactory = dyn Fn() -> Command + Sync;

/// Execution options crossing crate boundaries with an optional worker factory.
pub struct Plan<'a> {
    pub jobs: usize,
    pub worker: Option<&'a CmdFactory>,
}

/// Processes `items` serially (`jobs == 1` or `worker: None`) or in parallel worker processes.
pub fn execute(plan: &Plan<'_>, items: &[&str]) -> std::io::Result<Vec<String>> {
    dispatch_units(items, plan.jobs, plan.worker)
}

/// Processes all items in-process without spawning child processes.
pub fn run_serial(items: &[&str]) -> Vec<String> {
    items.iter().map(|it| format!("ok:{it}")).collect()
}

/// Decides between in-process execution and spawning child workers.
fn dispatch_units(
    items: &[&str],
    jobs: usize,
    worker: Option<&CmdFactory>,
) -> std::io::Result<Vec<String>> {
    let jobs = jobs.clamp(1, items.len().max(1));
    let Some(start) = worker.filter(|_| jobs > 1) else {
        return Ok(run_serial(items));
    };
    let results: Vec<std::io::Result<String>> = std::thread::scope(|s| {
        let handles: Vec<_> = items
            .iter()
            .map(|item| {
                let (start, item) = (start, *item);
                s.spawn(move || spawn_unit(start, item))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("worker thread"))
            .collect()
    });
    results.into_iter().collect()
}

/// Spawns one child worker process using the supplied factory and exchanges one line over stdio.
fn spawn_unit(start: &CmdFactory, item: &str) -> std::io::Result<String> {
    let mut child = start()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "{item}")?;
        stdin.flush()?;
    }
    let mut line = String::new();
    if let Some(stdout) = child.stdout.take() {
        BufReader::new(stdout).read_line(&mut line)?;
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "worker exited with {status}"
        )));
    }
    Ok(line.trim().to_string())
}

/// Entry point of the hidden child worker subcommand: reads lines from `input`, writes results.
pub fn handle_worker(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    if let Ok(path) = std::env::var("BATCH_TOOL_WORKER_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        // Append the PID and its newline together when workers share this test log.
        let _ = f.write_all(format!("{}\n", std::process::id()).as_bytes());
    }
    for line in input.lines() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        writeln!(output, "ok:{line}")?;
        output.flush()?;
    }
    Ok(())
}

/// Negative control: receives a factory but never invokes or spawns it.
pub fn ignore_factory(_factory: &CmdFactory) -> usize {
    0
}
