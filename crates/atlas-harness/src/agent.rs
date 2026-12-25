//! The agent's command: `--agent-cmd` as it was given, or a preset (`--agent`) whose command line
//! is assembled here and, for claude and codex, wired to this run's atlas over MCP.

use crate::{AgentPreset, RunArgs};
use serde_json::json;
use std::path::Path;

/// Goes into the prompt of an agent that was given the repo_atlas MCP server.
pub const MCP_GUIDE: &str = "\n\n## repo_atlas MCP tools\n\n\
    - The `repo_atlas` MCP server answers from the atlas of the last commit; ask it before reading many files.\n\
    - `atlas_trace`: a function's callers, callees and the command path to it; `direct_only: true` leaves inferred edges out.\n\
    - `atlas_impact`: what a rename, signature, body, delete or move of a function touches, with a risk score.\n\
    - `atlas_tests_for`: the tests that reach a function. `atlas_refs`: the functions that use a C/C++ type, field, global or macro.\n\
    - Caller and reference lists are lower bounds: a caller that is not listed may still exist.\n";

/// Whether the preset's agent gets the repo_atlas MCP server, and with it [`MCP_GUIDE`].
pub fn has_mcp(preset: Option<AgentPreset>) -> bool {
    matches!(preset, Some(AgentPreset::Claude | AgentPreset::Codex))
}

/// The shell command of the agent, and whether it reads the prompt on standard input. `state` (the
/// harness's folder, where `base.json` and `prompt.md` are) and `wt` are absolute.
pub fn command(a: &RunArgs, state: &Path, wt: &Path) -> std::io::Result<(String, bool)> {
    command_with_control(a, state, wt, None)
}

pub fn command_with_control(
    a: &RunArgs,
    state: &Path,
    wt: &Path,
    control_repo_atlas: Option<&Path>,
) -> std::io::Result<(String, bool)> {
    command_paths(a, state, wt, control_repo_atlas, state)
}
pub fn command_paths(
    a: &RunArgs,
    state: &Path,
    wt: &Path,
    control_repo_atlas: Option<&Path>,
    host: &Path,
) -> std::io::Result<(String, bool)> {
    command_paths_for_sandbox(a, state, wt, control_repo_atlas, host, false)
}
/// `inside_bwrap`: the stage's own bwrap confines the agent. Codex cannot nest its sandbox in it.
pub fn command_paths_for_sandbox(
    a: &RunArgs,
    state: &Path,
    wt: &Path,
    control_repo_atlas: Option<&Path>,
    host: &Path,
    inside_bwrap: bool,
) -> std::io::Result<(String, bool)> {
    let base = state.join("base.json");
    command_paths_for_sandbox_with_base(a, state, wt, control_repo_atlas, &base, host, inside_bwrap)
}
/// As [`command_paths_for_sandbox`], for an MCP server that reads the atlas at `base_json` where
/// it is, not a copy of it in `state`.
pub fn command_paths_for_sandbox_with_base(
    a: &RunArgs,
    state: &Path,
    wt: &Path,
    control_repo_atlas: Option<&Path>,
    base_json: &Path,
    host: &Path,
    inside_bwrap: bool,
) -> std::io::Result<(String, bool)> {
    let Some(preset) = a.agent else {
        // the command line has --agent-cmd whenever it has no --agent
        return Ok((a.agent_cmd.clone().unwrap_or_default(), true));
    };
    let control = control_repo_atlas.unwrap_or(Path::new("repo-atlas"));
    let model =
        |flag: &str| (a.model.as_ref()).map_or(String::new(), |m| format!(" {flag} \"{m}\""));
    // codex reads these as TOML literal strings ('...'), where a backslash would be kept as written
    // but a forward slash needs no thought at all, in cmd /S /C as in sh -c
    let slash = |p: &Path| p.display().to_string().replace('\\', "/");
    Ok(match preset {
        AgentPreset::Claude => {
            let cfg = state.join("mcp-config.json");
            let servers = json!({"mcpServers": {"repo_atlas":
                {"command": control, "args": ["mcp", base_json.display().to_string()]}}});
            std::fs::write(host.join("mcp-config.json"), servers.to_string())?;
            let cmd = format!(
                "claude -p --permission-mode bypassPermissions --no-session-persistence \
                 --strict-mcp-config --mcp-config \"{}\"{}",
                cfg.display(),
                model("--model")
            );
            (cmd, true)
        }
        AgentPreset::Codex => {
            let sandbox = if inside_bwrap {
                "danger-full-access"
            } else {
                "workspace-write"
            };
            let cmd = format!(
                "codex exec --sandbox {sandbox} --skip-git-repo-check -C \"{}\" \
                 -c \"mcp_servers.repo_atlas.command='{}'\" \
                 -c \"mcp_servers.repo_atlas.args=['mcp','{}']\"{} -",
                slash(wt),
                slash(control),
                slash(base_json),
                model("-m")
            );
            (cmd, true)
        }
        // the prompt can be longer than a Windows command line (8,191 characters): agy reads the file
        AgentPreset::Agy => {
            let cmd = format!(
                "agy -p \"Read {} and do exactly what it says\" --add-dir \"{}\" \
                 --dangerously-skip-permissions --disable-slash-commands{}",
                state.join("prompt.md").display(),
                state.display(),
                model("--model")
            );
            (cmd, false)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;
    use crate::{Cli, Cmd};
    use clap::Parser;

    fn args(extra: &[&str]) -> RunArgs {
        let base = ["atlas-harness", "run", ".", "--mode", "struct"];
        match Cli::try_parse_from(base.iter().chain(extra)).map(|c| c.command) {
            Ok(Cmd::Run(args)) => args,
            _ => panic!("{extra:?} is not a run command line"),
        }
    }

    #[test]
    fn claude_gets_an_mcp_config_of_the_base_atlas_and_the_prompt_on_stdin() {
        let state = temp("agent-claude");
        let cfg = state.join("mcp-config.json");
        let wt = state.join("wt-1");
        let (cmd, stdin) = command(&args(&["--agent", "claude"]), &state, &wt).unwrap();
        let want = format!(
            "claude -p --permission-mode bypassPermissions --no-session-persistence \
             --strict-mcp-config --mcp-config \"{}\"",
            cfg.display()
        );
        assert_eq!((cmd, stdin), (want.clone(), true));
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        let base = state.join("base.json").display().to_string();
        assert_eq!(
            written,
            json!({"mcpServers": {"repo_atlas": {"command": "repo-atlas", "args": ["mcp", base]}}})
        );
        let a = args(&["--agent", "claude", "--model", "opus"]);
        let (cmd, _) = command(&a, &state, &wt).unwrap();
        assert_eq!(cmd, format!("{want} --model \"opus\""));
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn codex_gets_the_mcp_server_as_toml_literals_with_forward_slashes() {
        let state = Path::new("/r").join(".atlas-harness");
        let wt = state.join("wt-1");
        let (cmd, stdin) = command(&args(&["--agent", "codex"]), &state, &wt).unwrap();
        let want = "codex exec --sandbox workspace-write --skip-git-repo-check \
            -C \"/r/.atlas-harness/wt-1\" -c \"mcp_servers.repo_atlas.command='repo-atlas'\" \
            -c \"mcp_servers.repo_atlas.args=['mcp','/r/.atlas-harness/base.json']\"";
        assert_eq!((cmd, stdin), (format!("{want} -"), true));
        let a = args(&["--agent", "codex", "--model", "gpt-5"]);
        let (cmd, _) = command(&a, &state, &wt).unwrap();
        assert_eq!(cmd, format!("{want} -m \"gpt-5\" -"));
        let codex = args(&["--agent", "codex"]);
        let (cmd, _) = command_paths_for_sandbox(&codex, &state, &wt, None, &state, true).unwrap();
        assert_eq!(
            cmd,
            format!("{want} -").replace("workspace-write", "danger-full-access")
        );
    }

    #[test]
    fn frozen_mcp_command_is_native_for_claude_and_slash_separated_for_codex() {
        let state = temp("agent-control");
        let bin = crate::gate::Gate::control_bin_exe(&state);
        let preset = |name| {
            command_with_control(&args(&["--agent", name]), &state, &state, Some(&bin)).unwrap()
        };
        preset("claude");
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state.join("mcp-config.json")).unwrap()).unwrap();
        assert_eq!(written["mcpServers"]["repo_atlas"]["command"], json!(bin));
        let (cmd, _) = preset("codex");
        let path = bin.display().to_string().replace('\\', "/");
        assert!(cmd.contains(&format!("mcp_servers.repo_atlas.command='{path}'")));
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn a_given_base_and_control_reach_the_mcp_server_where_they_are() {
        let state = temp("agent-base");
        let wt = state.join("wt-1");
        // A frozen control binary keeps its Windows suffix: the agent starts it by this name.
        let control = Path::new(r"C:\run\control-bin\repo-atlas.exe");
        let base = Path::new("/run/snapshots/s1").join("base.json");
        let preset = |name| {
            let a = args(&["--agent", name]);
            command_paths_for_sandbox_with_base(
                &a,
                &state,
                &wt,
                Some(control),
                &base,
                &state,
                false,
            )
            .unwrap()
        };
        let (cmd, stdin) = preset("claude");
        let cfg = state.join("mcp-config.json");
        assert!(stdin && cmd.contains(&format!("--mcp-config \"{}\"", cfg.display())));
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(cfg).unwrap()).unwrap();
        let args_of = json!(["mcp", base.display().to_string()]);
        assert_eq!(
            written,
            json!({"mcpServers": {"repo_atlas": {"command": control, "args": args_of}}})
        );
        let (cmd, stdin) = preset("codex");
        let slash = |p: &Path| p.display().to_string().replace('\\', "/");
        for part in [
            "mcp_servers.repo_atlas.command='C:/run/control-bin/repo-atlas.exe'".to_owned(),
            format!("mcp_servers.repo_atlas.args=['mcp','{}']", slash(&base)),
        ] {
            assert!(stdin && cmd.contains(&part), "{part}: {cmd}");
        }
        assert!(!cmd.contains(&slash(&state.join("base.json"))), "{cmd}");
        // agy has no MCP server: it reads its prompt in the state folder as before.
        let agy = args(&["--agent", "agy"]);
        assert_eq!(preset("agy"), command(&agy, &state, &wt).unwrap());
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn agy_is_pointed_at_the_prompt_file_and_reads_no_stdin() {
        let state = Path::new("/r").join(".atlas-harness");
        let wt = state.join("wt-1");
        let (cmd, stdin) = command(&args(&["--agent", "agy"]), &state, &wt).unwrap();
        let want = format!(
            "agy -p \"Read {} and do exactly what it says\" --add-dir \"{}\" \
             --dangerously-skip-permissions --disable-slash-commands",
            state.join("prompt.md").display(),
            state.display()
        );
        assert_eq!((cmd, stdin), (want.clone(), false));
        let a = args(&["--agent", "agy", "--model", "pro"]);
        let (cmd, _) = command(&a, &state, &wt).unwrap();
        assert_eq!(cmd, format!("{want} --model \"pro\""));
    }

    #[test]
    fn agent_cmd_runs_as_given_and_only_claude_and_codex_get_the_mcp_guide() {
        let a = args(&["--agent-cmd", "my-agent --flag"]);
        let (cmd, stdin) = command(&a, Path::new("s"), Path::new("w")).unwrap();
        assert_eq!((cmd.as_str(), stdin), ("my-agent --flag", true));
        assert!(!has_mcp(a.agent) && !has_mcp(Some(AgentPreset::Agy)));
        assert!(has_mcp(Some(AgentPreset::Claude)) && has_mcp(Some(AgentPreset::Codex)));
        for tool in [
            "atlas_trace",
            "atlas_impact",
            "atlas_tests_for",
            "atlas_refs",
            "direct_only: true",
            "lower bounds",
        ] {
            assert!(MCP_GUIDE.contains(tool), "{tool}");
        }
        // one of the two, never both, and --model only with a preset
        let parses = |extra: &[&str]| {
            let base = ["atlas-harness", "run", ".", "--mode", "struct"];
            Cli::try_parse_from(base.iter().chain(extra)).is_ok()
        };
        assert!(!parses(&[]));
        assert!(!parses(&["--agent", "claude", "--agent-cmd", "x"]));
        assert!(!parses(&["--agent-cmd", "x", "--model", "m"]));
    }
}
