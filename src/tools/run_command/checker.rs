use super::RunCommandArgs;
use crate::agent::worker::simple::SimpleTenonWorkerAgent;
use crate::clients::SelectedModel;
use crate::config::{WhitelistEntry, WhitelistMatch};
use crate::get_application_config;
use futures::stream::{self, StreamExt};
use rig::tool::ToolExecutionError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Check if a command's argv matches any whitelist entry.
pub(super) fn command_matches_whitelist(
    command_tokens: &[String],
    whitelist: &[WhitelistEntry],
) -> bool {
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
    let worker = SimpleTenonWorkerAgent::new(Some(model.clone()), include_str!(
        "../../../markdown/tool/run_command/checker.md"
    ))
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
pub(super) async fn check_command_safety(
    args: &RunCommandArgs,
) -> Result<Option<String>, ToolExecutionError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{EventChannel, PendingAction};
    use crate::clients::{OllamaProviderConfig, ProviderConfig, ProviderKind, SupportedModels};
    use crate::config::TenonConfig;
    use crate::tools::run_command::{
        RunCommand, RunCommandArgs, RunCommandCall, test_helpers::entry,
    };
    use crate::tools::{ToolCore, ToolCoreCall};
    use crate::utils::approval::{ApprovalResult, deny_message};
    use rig::tool::{ToolContext, ToolErrorKind};
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::timeout;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    async fn command_output(
        mut call: RunCommandCall,
        context: &mut ToolContext,
    ) -> serde_yaml::Value {
        let _: Vec<_> = call.stream(context).unwrap().collect().await;
        serde_yaml::from_str(&call.result(context).await.unwrap()).unwrap()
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

    #[tokio::test]
    async fn test_command_denied_by_model_runs_only_after_user_approval() {
        let (_server, _config) = mock_safety_model("decision: deny\nreason: Test denial", 4).await;
        let marker = std::env::temp_dir().join(format!("tenon-command-{}", uuid::Uuid::new_v4()));
        let argv = json!(["touch", marker]);
        let args: RunCommandArgs =
            serde_json::from_value(json!({"argv": argv, "timeout": 5})).unwrap();
        let reason = "Test denial";

        let err = timeout(
            TEST_TIMEOUT,
            RunCommand.init_call(&mut ToolContext::new(), args.clone()),
        )
        .await
        .expect("missing approval channel should not block")
        .unwrap_err();
        assert_eq!(err.kind(), ToolErrorKind::PermissionDenied);
        assert_eq!(err.message(), reason);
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
                assert_eq!(err.message(), message);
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
}
