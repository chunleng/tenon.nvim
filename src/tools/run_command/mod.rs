mod checker;

use crate::get_application_config;
use crate::utils::approval::{ApprovalResult, request_approval};
use crate::utils::format_yaml_block_scalars;
use futures::stream::{self, BoxStream};

use crate::tools::{ToolCore, ToolCoreCall};
use rig::tool::{ToolContext, ToolExecutionError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};

use checker::{check_command_safety, command_matches_whitelist};

/// Hard cap on combined stdout+stderr output size (bytes).
const OUTPUT_CAP: usize = 32 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunCommandArgs {
    pub argv: Vec<String>,
    pub path: Option<String>,
    pub timeout: Option<u64>,
    pub filter: Option<String>,
    pub head: Option<usize>,
    pub tail: Option<usize>,
    pub env: Option<HashMap<String, String>>,
}

pub struct RunCommand;

/// Collected raw output from a running command, shared between the output
/// stream and the call instance.
#[derive(Default, Clone, Debug)]
struct CollectedOutput {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    timed_out: bool,
}

/// Per-call execution state for `run_command`.
#[derive(Debug)]
pub struct RunCommandCall {
    child: Option<Child>,
    filter: Option<String>,
    head: Option<usize>,
    tail: Option<usize>,
    timeout: u64,
    deadline: tokio::time::Instant,
    collected: Arc<Mutex<CollectedOutput>>,
}

#[derive(Serialize)]
struct RunCommandOutput {
    exit_code: i32,
    stdout: String,
    stderr: String,
    truncated: bool,
}

/// Apply filter, head, and tail to output lines.
fn apply_output_filters(
    output: &str,
    filter: Option<&str>,
    head: Option<usize>,
    tail: Option<usize>,
) -> String {
    let mut lines: Vec<&str> = output.lines().collect();

    if let Some(f) = filter {
        lines.retain(|line| line.contains(f));
    }

    if let Some(n) = head {
        lines.truncate(n);
    } else if let Some(n) = tail {
        // Keep last n lines
        let start = if lines.len() > n { lines.len() - n } else { 0 };
        lines = lines.drain(start..).collect();
    }

    lines.join("\n")
}

/// Truncate output to OUTPUT_CAP bytes.
/// Returns (truncated_output, was_truncated).
fn truncate_output(output: &str) -> (String, bool) {
    if output.len() <= OUTPUT_CAP {
        return (output.to_string(), false);
    }

    (output[..OUTPUT_CAP].to_string(), true)
}

impl ToolCore for RunCommand {
    fn name(&self) -> String {
        "run_command".to_string()
    }
    type Error = ToolExecutionError;
    type Args = RunCommandArgs;
    type Output = String;
    type Call = RunCommandCall;

    fn description(&self) -> String {
        "Run command (exec form). Tool outputs yaml with both stdout and stderr\n
         Use filter, head, or tail (mutually exclusive, stdout only) to reduce output\n
         Unbuffer any command whose output can be unbuffered (e.g. env PYTHONUNBUFFERED=1 for python, `stdbuf -oL` for other commands)\n
         E.g.\n
         `git log` → argv=['git', 'log']\n
         `make 2>&1` → argv=['make'] (drop `2>&1`)\n
         `cat ./in.txt|grep foo` → argv=['cat', './in.txt'], filter='foo'\n
         `cargo build && cargo fmt` → Split into 2 sequential calls: `cargo build` first, then `cargo fmt` after it succeeds"
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "argv": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Exec-form argv. First element is the executable, rest are its args"
                },
                "path": {
                    "type": "string",
                    "description": "Working dir. cwd if omitted"
                },
                "timeout": {
                    "type": "integer",
                    "description": "Timeout (sec)",
                    "default": 30
                },
                "filter": {
                    "type": "string",
                    "description": "Keep stdout lines containing substring"
                },
                "head": {
                    "type": "integer",
                    "description": "Keep first N stdout lines"
                },
                "tail": {
                    "type": "integer",
                    "description": "Keep last N stdout lines"
                },
                "env": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Env vars"
                }
            },
            "required": ["argv"]
        })
    }

    fn properties(&self, _args: &RunCommandArgs) -> crate::chat::log::LogProperties {
        crate::chat::log::LogProperties {
            idempotent: false,
            important: false,
        }
    }

    async fn init_call(
        &self,
        context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Call, Self::Error> {
        // filter, head, and tail are mutually exclusive
        let set_count = args.filter.is_some() as usize
            + args.head.is_some() as usize
            + args.tail.is_some() as usize;
        if set_count > 1 {
            return Err(ToolExecutionError::invalid_args(
                "filter, head, and tail are mutually exclusive. Use only one.",
            ));
        }

        // argv is required and must contain the executable
        if args.argv.is_empty() || args.argv[0].trim().is_empty() {
            return Err(ToolExecutionError::invalid_args("Empty argv"));
        }

        let command_tokens = args.argv.clone();

        // Check whitelist
        let config = get_application_config();
        let whitelist = &config.tools.run_command.whitelist;

        if !command_matches_whitelist(&command_tokens, whitelist)
            && let Some(reason) = check_command_safety(&args).await?
        {
            let args_value = serde_json::to_value(&args)
                .map_err(|e| ToolExecutionError::other(format!("failed to serialize args: {e}")))?;
            if let ApprovalResult::Rejected(message) =
                request_approval(context, "run_command", args_value, reason).await
            {
                return Err(ToolExecutionError::permission_denied(message));
            }
        }

        // Build the process
        let program = &args.argv[0];
        let program_args = &args.argv[1..];

        let mut cmd = Command::new(program);
        cmd.args(program_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(ref path) = args.path {
            cmd.current_dir(path);
        }

        if let Some(ref env) = args.env {
            cmd.envs(env);
        }

        let timeout = args.timeout.unwrap_or(30);
        let child = cmd.spawn().map_err(|e| {
            ToolExecutionError::other(format!("Failed to spawn '{}': {}", program, e))
        })?;

        Ok(RunCommandCall {
            child: Some(child),
            filter: args.filter,
            head: args.head,
            tail: args.tail,
            timeout,
            deadline: tokio::time::Instant::now() + Duration::from_secs(timeout),
            collected: Arc::new(Mutex::new(CollectedOutput::default())),
        })
    }
}

/// State for the output stream of a running command.
struct RunStreamState {
    stdout: tokio::io::Lines<BufReader<ChildStdout>>,
    stderr: tokio::io::Lines<BufReader<ChildStderr>>,
    stdout_done: bool,
    stderr_done: bool,
    child: Option<Child>,
    collected: Arc<Mutex<CollectedOutput>>,
}

impl ToolCoreCall for RunCommandCall {
    type Output = String;
    type Error = ToolExecutionError;

    fn stream(&mut self, _context: &mut ToolContext) -> Option<BoxStream<'_, String>> {
        let mut child = self.child.take()?;
        let stdout = child.stdout.take()?;
        let stderr = child.stderr.take()?;

        let state = RunStreamState {
            stdout: BufReader::new(stdout).lines(),
            stderr: BufReader::new(stderr).lines(),
            stdout_done: false,
            stderr_done: false,
            child: Some(child),
            collected: Arc::clone(&self.collected),
        };

        // One step of the command output stream: yield the next stdout/stderr
        // line, then finish. Errors (e.g. timeout) are not streamed; they
        // surface through `result`.
        let deadline = self.deadline;
        Some(Box::pin(stream::unfold(
            state,
            move |mut state| async move {
                loop {
                    // Timed out, or both pipes closed: settle the process
                    // and record the collected output
                    let mut timed_out = state
                        .collected
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .timed_out;
                    if timed_out || (state.stdout_done && state.stderr_done) {
                        let mut exit_code = None;
                        if let Some(mut child) = state.child.take() {
                            if timed_out {
                                let _ = child.kill().await;
                            } else {
                                tokio::select! {
                                    _ = tokio::time::sleep_until(deadline) => {
                                        let _ = child.kill().await;
                                        timed_out = true;
                                    }
                                    status = child.wait() => {
                                        exit_code =
                                            Some(status.ok().and_then(|s| s.code()).unwrap_or(-1));
                                    }
                                }
                            }
                        }
                        let mut collected =
                            state.collected.lock().unwrap_or_else(|e| e.into_inner());
                        collected.exit_code = exit_code;
                        collected.timed_out = timed_out;
                        return None;
                    }

                    tokio::select! {
                        _ = tokio::time::sleep_until(deadline) => {
                            state
                                .collected
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .timed_out = true;
                        }
                        line = state.stdout.next_line(), if !state.stdout_done => {
                            match line {
                                Ok(Some(line)) => {
                                    {
                                        let mut collected = state
                                            .collected
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        collected.stdout.push_str(&line);
                                        collected.stdout.push('\n');
                                    }
                                    return Some((line, state));
                                }
                                Ok(None) | Err(_) => {
                                    state.stdout_done = true;
                                }
                            }
                        }
                        line = state.stderr.next_line(), if !state.stderr_done => {
                            match line {
                                Ok(Some(line)) => {
                                    {
                                        let mut collected = state
                                            .collected
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        collected.stderr.push_str(&line);
                                        collected.stderr.push('\n');
                                    }
                                    return Some((line, state));
                                }
                                Ok(None) | Err(_) => {
                                    state.stderr_done = true;
                                }
                            }
                        }
                    }
                }
            },
        )))
    }

    async fn result(self, _context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        // Return whatever the stream collected; if the stream was never
        // consumed this is simply empty
        let collected = self
            .collected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if collected.timed_out {
            return Err(ToolExecutionError::timeout(format!(
                "Command timed out after {}s",
                self.timeout
            )));
        }
        Ok(format_result(
            collected.exit_code.unwrap_or(-1),
            &collected.stdout,
            &collected.stderr,
            self.filter.as_deref(),
            self.head,
            self.tail,
        ))
    }
}

/// Apply filters and truncation, then format the yaml result block.
fn format_result(
    exit_code: i32,
    raw_stdout: &str,
    raw_stderr: &str,
    filter: Option<&str>,
    head: Option<usize>,
    tail: Option<usize>,
) -> String {
    // Output filters apply to stdout only; stderr passes through raw
    let filtered_stdout = apply_output_filters(raw_stdout, filter, head, tail);

    // Truncate each stream individually to OUTPUT_CAP
    let (truncated_stdout, stdout_was_truncated) = truncate_output(&filtered_stdout);
    let (truncated_stderr, stderr_was_truncated) = truncate_output(raw_stderr);
    let truncated = stdout_was_truncated || stderr_was_truncated;

    let result = RunCommandOutput {
        exit_code,
        stdout: truncated_stdout,
        stderr: truncated_stderr,
        truncated,
    };

    format_yaml_block_scalars(&serde_yaml::to_string(&result).unwrap_or_else(|_| {
        "exit_code: -1\nstdout: \"\"\nstderr: \"\"\ntruncated: false\n".to_string()
    }))
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use crate::config::{WhitelistEntry, WhitelistMatch};

    pub(crate) fn entry(argv: &[&str], match_kind: WhitelistMatch) -> WhitelistEntry {
        WhitelistEntry {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            match_kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{TenonConfig, WhitelistMatch};
    use crate::tools::run_command::test_helpers::entry;
    use futures::StreamExt;
    use rig::tool::ToolErrorKind;

    /// Install a thread-local config override with a run_command whitelist
    /// that allows all commands, so commands run without the LLM safety check.
    /// The returned guard must be bound for the test's lifetime; dropping it
    /// reverts the override. The global OnceLock CONFIG is never touched, so
    /// this works regardless of which test initialized it first.
    fn setup_whitelist_all() -> crate::ConfigOverride {
        let mut config = TenonConfig::default();
        config.tools.run_command.whitelist = vec![entry(&[], WhitelistMatch::Prefix)];
        crate::ConfigOverride::set(config)
    }

    #[tokio::test]
    async fn test_filter_head_tail_mutually_exclusive() {
        let _whitelist = setup_whitelist_all();
        let tool = RunCommand;
        let mut context = ToolContext::new();

        // filter + head
        let args = RunCommandArgs {
            argv: vec!["echo".to_string()],
            path: None,
            timeout: None,
            filter: Some("a".to_string()),
            head: Some(1),
            tail: None,
            env: None,
        };
        let err = tool.init_call(&mut context, args).await.unwrap_err();
        assert_eq!(err.kind(), ToolErrorKind::InvalidArgs);

        // filter + tail
        let args = RunCommandArgs {
            argv: vec!["echo".to_string()],
            path: None,
            timeout: None,
            filter: Some("a".to_string()),
            head: None,
            tail: Some(1),
            env: None,
        };
        let err = tool.init_call(&mut context, args).await.unwrap_err();
        assert_eq!(err.kind(), ToolErrorKind::InvalidArgs);

        // all three
        let args = RunCommandArgs {
            argv: vec!["echo".to_string()],
            path: None,
            timeout: None,
            filter: Some("a".to_string()),
            head: Some(1),
            tail: Some(1),
            env: None,
        };
        let err = tool.init_call(&mut context, args).await.unwrap_err();
        assert_eq!(err.kind(), ToolErrorKind::InvalidArgs);
    }

    #[tokio::test]
    async fn test_filter_applies_to_stdout() {
        let _whitelist = setup_whitelist_all();

        let tool = RunCommand;
        let mut context = ToolContext::new();
        let args = RunCommandArgs {
            argv: vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo alpha-out; echo beta-err >&2".to_string(),
            ],
            path: None,
            timeout: None,
            filter: Some("alpha".to_string()),
            head: None,
            tail: None,
            env: None,
        };

        let mut call = tool.init_call(&mut context, args).await.unwrap();
        {
            let mut stream = call.stream(&mut context).unwrap();
            while stream.next().await.is_some() {}
        }
        let output = call.result(&mut context).await.unwrap();

        // stdout filtered: keeps matching line
        assert!(
            output.contains("alpha-out"),
            "stdout should keep 'alpha-out': {output}"
        );
    }

    #[test]
    fn test_head_keeps_first_n_lines() {
        let stdout = "line1\nline2\nline3\nline4\nline5";
        let result = apply_output_filters(stdout, None, Some(3), None);
        assert_eq!(result, "line1\nline2\nline3");
    }

    #[test]
    fn test_tail_keeps_last_n_lines() {
        let stdout = "line1\nline2\nline3\nline4\nline5";
        let result = apply_output_filters(stdout, None, None, Some(3));
        assert_eq!(result, "line3\nline4\nline5");
    }

    #[test]
    fn test_truncate_output_under_cap() {
        let output = "line1\nline2\nline3";
        let (result, truncated) = truncate_output(output);
        assert_eq!(result, "line1\nline2\nline3");
        assert!(!truncated);
    }

    #[test]
    fn test_truncate_output_over_cap() {
        let output = "x".repeat(100_000);
        let (result, truncated) = truncate_output(&output);
        assert!(truncated);
        assert_eq!(result.len(), OUTPUT_CAP);
    }
}
