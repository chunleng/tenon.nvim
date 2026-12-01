use crate::agent::worker::simple::SimpleTenonWorkerAgent;
use crate::clients::SelectedModel;
use crate::config::{WhitelistEntry, WhitelistMatch};
use crate::get_application_config;
use crate::utils::approval::{ApprovalResult, request_approval};
use crate::utils::format_yaml_block_scalars;
use futures::stream::{self, BoxStream, StreamExt};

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

/// Check if a command's argv matches any whitelist entry.
fn command_matches_whitelist(command_tokens: &[String], whitelist: &[WhitelistEntry]) -> bool {
    whitelist.iter().any(|entry| match entry.match_kind {
        WhitelistMatch::Exact => command_tokens == entry.argv,
        WhitelistMatch::Prefix => command_tokens.starts_with(&entry.argv),
    })
}

/// Context passed to the LLM safety check: only fields relevant to judging command safety
#[derive(Serialize)]
struct CommandSafetyContext<'a> {
    argv: &'a [String],
    path: String,
    env: Option<&'a HashMap<String, String>>,
}

/// Response from LLM command safety check.
#[derive(Debug, Deserialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
enum CommandSafetyResponse {
    Allow,
    Deny { reason: Option<String> },
}

/// Check command safety using the selected LLM and return its allow or deny decision.
async fn check_command_safety_with_llm(
    args_yaml: &str,
    model: &SelectedModel,
) -> Result<CommandSafetyResponse, ToolExecutionError> {
    let worker = SimpleTenonWorkerAgent::new(
        Some(model.clone()),
        r#"Judge command safety. Output YAML only.

Path context: `path` is relative to the current working directory; `.` means the current working directory itself.

Step 1 - Shell gate: if the command invokes a shell interpreter with inline code (bash -c, sh -c, zsh -c, dash -c, ...), deny immediately. Do not extract a subject or continue further.

Step 2 - Extract the subject:
- Default: the whole command.
- Inline code: command is an interpreter with an inline-code flag (python3 -c, node -e, ruby -e, perl -e, php -r, ...) → subject is the inline code only.
- Fallback: script files (python3 script.py), extra flags, or unrecognized forms → subject is the whole command.

Step 3 - Test the subject against the patterns. For code subjects, interpret patterns against code operations (open() read → read files; os.remove → delete; requests/urllib → network; eval/exec → code exec).

DENY patterns:
- Access to secrets: env vars (*KEY*, *SECRET*, *TOKEN*, *API*), files (.env, id_rsa, credentials, .pem)
- System modify: install packages, system config, services
- Delete: rm, rmdir, unlink, rmtree, shred
- Network: nc, netcat, http requests to arbitrary URLs (registry queries listed under ALLOW are exempt)
- Code exec: eval, exec, source untrusted scripts
- Permissions: chmod, chown, setuid
- Process kill: kill, pkill, killall
- Sensitive paths: /etc/passwd, /etc/shadow, ~/.ssh, /root

ALLOW patterns:
- Read files: cat, head, tail, grep (non-sensitive paths only)
- List directory: ls, tree, find
- VCS read-only: git status, git log, git diff
- Project tooling: build, test, format, lint (make, cargo build, stylua, etc.; path args within cwd only)
- Info: which, whereis, echo
- Registry queries (read-only, hit fixed trusted registry endpoints): cargo search, cargo info, npm view, npm search
- Pure utilities (no side effects): sleep, date, wc, sort, jq, stat, du, ps, basename, realpath, sha256sum, base64

Code subject gate: allow only if BOTH hold:
1. Fully traceable: you can enumerate every operation the code performs. Deny dynamic execution (eval, exec, getattr, compile, __import__), obfuscated payloads (base64/char-code), or code not straightforward to analyze
2. Stdlib imports only: no third-party imports (importing runs module-level code)

Judge by similarity to patterns above. Subject matching DENY patterns → deny. Subject matching ALLOW patterns → allow. When uncertain, deny.

Output (allow):
decision: allow

Output (deny):
decision: deny
reason: ..."#,
    )
    .map_err(|e| {
        ToolExecutionError::from_error(e)
    })?;

    let response = worker
        .chat(args_yaml.to_string())
        .await
        .map_err(|e| ToolExecutionError::other(format!("LLM safety check failed: {}", e)))?;

    serde_yaml::from_str(&response).map_err(|e| {
        ToolExecutionError::other(format!(
            "Failed to parse LLM response as YAML: {} (response: {})",
            e, response
        ))
    })
}

/// Check command safety using the configured models in parallel.
///
/// Returns the first received denial reason for user approval, or `None` if all
/// models allow the command. A failed check remains an error even if another
/// model denies the command; having no configured models is also an error.
async fn check_command_safety(args: &RunCommandArgs) -> Result<Option<String>, ToolExecutionError> {
    let config = get_application_config();

    let models = &config.tools.run_command.check_models;
    if models.is_empty() {
        return Err(ToolExecutionError::permission_denied(
            "Command not in whitelist and no check_models configured for LLM safety check",
        ));
    }

    let path = match &args.path {
        Some(p) => crate::utils::path::TenonPath::with_cwd(p).to_string(),
        None => ".".to_string(),
    };
    let safety_context = CommandSafetyContext {
        argv: &args.argv,
        path,
        env: args.env.as_ref(),
    };

    // Serialize once; reused across models and retries
    let args_yaml = serde_yaml::to_string(&safety_context).map_err(|e| {
        ToolExecutionError::other(format!("Failed to serialize command args: {}", e))
    })?;

    let checks: Vec<_> = models
        .iter()
        .map(|model| {
            let model = model.clone();
            let args_yaml = args_yaml.clone();
            async move {
                let mut last_error = None;
                for _ in 0..3 {
                    match check_command_safety_with_llm(&args_yaml, &model).await {
                        Ok(result) => return Ok(result),
                        Err(e) => last_error = Some(e),
                    }
                }
                Err(last_error.unwrap_or_else(|| {
                    ToolExecutionError::other("LLM safety check failed after 3 attempts")
                }))
            }
        })
        .collect();

    let mut stream = stream::iter(checks).buffer_unordered(models.len());

    // Approval can override a denial, but not a failed check from another model.
    let mut denial = None;
    while let Some(result) = stream.next().await {
        if let CommandSafetyResponse::Deny { reason } = result? {
            denial.get_or_insert_with(|| reason.unwrap_or_else(|| "Unknown reason".to_string()));
        }
    }

    Ok(denial)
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
mod tests {
    use super::*;
    use crate::chat::{EventChannel, PendingAction};
    use crate::clients::{OllamaProviderConfig, ProviderConfig, ProviderKind, SupportedModels};
    use crate::config::TenonConfig;
    use crate::utils::approval::deny_message;
    use rig::tool::ToolErrorKind;
    use tokio::time::timeout;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    fn entry(argv: &[&str], match_kind: WhitelistMatch) -> WhitelistEntry {
        WhitelistEntry {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            match_kind,
        }
    }

    #[test]
    fn test_command_matches_whitelist() {
        let whitelist = vec![
            entry(&["git", "log"], WhitelistMatch::Prefix),
            entry(&["make"], WhitelistMatch::Exact),
        ];

        // Prefix: argv starting with entry argv matches
        let argv = vec![
            "git".to_string(),
            "log".to_string(),
            "--oneline".to_string(),
        ];
        assert!(command_matches_whitelist(&argv, &whitelist));

        // Exact: argv equal to entry argv matches
        let argv = vec!["make".to_string()];
        assert!(command_matches_whitelist(&argv, &whitelist));

        // Exact: extra args do not match
        let argv = vec!["make".to_string(), "target".to_string()];
        assert!(!command_matches_whitelist(&argv, &whitelist));

        // Prefix: different subcommand does not match
        let argv = vec!["git".to_string(), "diff".to_string()];
        assert!(!command_matches_whitelist(&argv, &whitelist));

        // Empty argv with prefix matches every command
        let allow_all = vec![entry(&[], WhitelistMatch::Prefix)];
        let argv = vec![
            "cargo".to_string(),
            "build".to_string(),
            "--release".to_string(),
        ];
        assert!(command_matches_whitelist(&argv, &allow_all));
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

    async fn mock_safety_model(
        decision: &str,
        expected_requests: u64,
    ) -> (MockServer, crate::ConfigOverride) {
        let server = MockServer::start().await;
        let text = json!({"message": {"role": "assistant", "content": decision}, "done": false});
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                format!("{text}\n{{\"done\":true,\"done_reason\":\"stop\"}}\n"),
                "application/x-ndjson",
            ))
            .expect(expected_requests)
            .mount(&server)
            .await;

        let mut config = TenonConfig::default();
        let model = SupportedModels {
            connector_name: "test".into(),
            config: ProviderConfig {
                kind: ProviderKind::Ollama(OllamaProviderConfig {
                    base_url: server.uri(),
                    api_key: None,
                }),
                parameters: Default::default(),
            },
            model_name: "safety-test".into(),
            parameters: Default::default(),
            vision: false,
        };
        config.tools.run_command.check_models = vec![SelectedModel::select("safety-test", &model)];
        config.models.insert("safety-test".into(), model);
        (server, crate::ConfigOverride::set(config))
    }

    async fn command_output(
        mut call: RunCommandCall,
        context: &mut ToolContext,
    ) -> serde_yaml::Value {
        let _: Vec<_> = call.stream(context).unwrap().collect().await;
        serde_yaml::from_str(&call.result(context).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn test_command_denied_by_model_runs_only_after_user_approval() {
        let (_server, _config) = mock_safety_model("decision: deny\nreason: Test denial", 4).await;
        let marker = std::env::temp_dir().join(format!("tenon-command-{}", uuid::Uuid::new_v4()));
        let argv = json!(["touch", marker]);
        let args: RunCommandArgs =
            serde_json::from_value(json!({"argv": argv, "timeout": 5})).unwrap();
        let reason = "Command denied by safety check: Test denial";

        let err = timeout(
            TEST_TIMEOUT,
            RunCommand.init_call(&mut ToolContext::new(), args.clone()),
        )
        .await
        .expect("missing approval channel should not block")
        .unwrap_err();
        assert_eq!(err.kind(), ToolErrorKind::PermissionDenied);
        assert!(!marker.exists());

        let channel = Arc::new(EventChannel::<PendingAction>::new());
        let mut context = ToolContext::new().with_scope(Arc::new(Arc::downgrade(&channel)));
        let rejection = deny_message(reason);
        for (response, expected_error) in [
            (
                Some(ApprovalResult::Rejected(rejection.clone())),
                Some(rejection.as_str()),
            ),
            (None, Some(reason)),
            (Some(ApprovalResult::Approved), None),
        ] {
            let mut pending = channel.subscribe();
            let result = {
                let mut call = std::pin::pin!(RunCommand.init_call(&mut context, args.clone()));
                tokio::select! {
                    result = &mut call => panic!("command completed before approval: {result:?}"),
                    changed = timeout(TEST_TIMEOUT, pending.changed()) => {
                        changed.expect("approval should be requested").unwrap();
                    }
                }

                let Some(PendingAction::Approval(approval)) = pending.borrow_and_update().clone()
                else {
                    panic!("expected an approval request");
                };
                assert_eq!(approval.tool, "run_command");
                assert_eq!(approval.args["argv"], argv);
                assert_eq!(approval.args["timeout"], 5);
                assert_eq!(approval.reject_message, reason);
                assert!(!marker.exists(), "command ran before approval");

                let tx = approval.response_tx.lock().unwrap().take().unwrap();
                if let Some(response) = response {
                    tx.send(response).unwrap();
                } else {
                    drop(tx);
                }
                channel.mark_done();
                timeout(TEST_TIMEOUT, call)
                    .await
                    .expect("command should settle after the response")
            };

            if let Some(message) = expected_error {
                let err = result.unwrap_err();
                assert_eq!(err.kind(), ToolErrorKind::PermissionDenied);
                assert!(err.to_string().contains(message), "{err}");
                assert!(!marker.exists(), "command ran without approval");
            } else {
                let output = command_output(result.unwrap(), &mut context).await;
                assert_eq!(output["exit_code"].as_i64(), Some(0));
                std::fs::remove_file(&marker).expect("approved command should create the marker");
            }
        }
    }

    #[tokio::test]
    async fn test_command_allowed_by_model_runs_without_approval() {
        let (_server, _config) = mock_safety_model("decision: allow", 1).await;
        let channel = Arc::new(EventChannel::<PendingAction>::new());
        let mut context = ToolContext::new().with_scope(Arc::new(Arc::downgrade(&channel)));
        let args = serde_json::from_value(json!({"argv": ["echo", "model allowed"]})).unwrap();

        let call = timeout(TEST_TIMEOUT, RunCommand.init_call(&mut context, args))
            .await
            .expect("allowed command should not wait for approval")
            .unwrap();
        let output = command_output(call, &mut context).await;

        assert!(channel.peek().is_none());
        assert_eq!(output["exit_code"].as_i64(), Some(0));
        assert_eq!(output["stdout"].as_str(), Some("model allowed"));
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
