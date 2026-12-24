use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, Weak};

use crate::tools::use_choreo::ChoreoCatalog;
use nvim_oxi::api::types::LogLevel;
use rig::completion::Usage;
use rig::message::ToolResultContent;
use rig::prelude::Message;
use rig::tool::{DynamicTool, ToolContext};

use crate::agent::provider::{ChatStream, StreamItem, get_agent};
use crate::agent::worker::full::TenonAgent;
use crate::chat::choreo::ChoreoId;
use crate::chat::project_skills;
use crate::chat::prompt::build_choreo_messages;
use crate::chat::{
    ActiveChoreo, ChatLogHandler, EventChannel, PendingAction, TenonAssistantMessage,
    TenonAssistantMessageContent, TenonLog, TenonLogData, TenonToolCall, TenonToolError,
    TenonToolLog, WorkQueue,
};
use crate::clients::SelectedModel;
use crate::directive::{Directive, tenon_constitution};
use crate::tools::{AskQuestion, TenonTool, resolve_tools};
use crate::utils::GLOBAL_EXECUTION_HANDLER;
use rig::agent::Agent;

/// Signals the engine to end the current stream early. A tool sets it when its
/// result must be the last item of the stream.
/// Shared via `ToolContext` as `Arc<ContinueSignal>` so the flag survives
/// context clones; setters write it, `process_turn` reads and resets it.
pub struct ContinueSignal(pub AtomicBool);

/// Enforcement keyword that must never reach the user in assistant chat.
const TENON_CHAT_KEYWORD: &str = "::tenon-chat::";

/// User message sent when there is no user prompt, so the request still carries one.
/// The keyword marks the entry as carrying no request (Strict Enforcement Keywords in
/// the Tenon Constitution): the agent resumes from the past chat log instead of
/// answering this entry.
pub const CONTINUE_MESSAGE: &str = "::tenon-null::";

/// Realtime filter that drops `::tenon-chat::` from streamed assistant text. Only line-start
/// occurrences (message start or after a newline) are filtered; mid-line occurrences are legitimate
/// content and pass through.
enum ChatKeywordFilter {
    /// At a line start, accumulating text whose fate is not yet decidable.
    Checking(String),
    /// Mid-line: no match possible until the next line start.
    MidLine,
}

impl Default for ChatKeywordFilter {
    fn default() -> Self {
        Self::Checking(String::new())
    }
}

/// Strips the keyword and one following space, returning the remainder.
fn keyword_remainder(line: &str) -> Option<&str> {
    line.strip_prefix(TENON_CHAT_KEYWORD)
        .map(|remainder| remainder.strip_prefix(' ').unwrap_or(remainder))
}

impl ChatKeywordFilter {
    fn new() -> Self {
        Self::default()
    }

    /// Consumes streamed text and returns the part that is safe to display.
    fn feed(&mut self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while !rest.is_empty() {
            // Take the state out so every branch can reassign it freely.
            match std::mem::take(self) {
                Self::Checking(mut held) => match rest.find('\n') {
                    Some(pos) => {
                        // A newline-terminated line's fate is decidable now.
                        held.push_str(&rest[..pos]);
                        rest = &rest[pos + 1..];
                        let line = std::mem::take(&mut held);
                        match keyword_remainder(&line) {
                            Some(remainder) => out.push_str(remainder),
                            None => out.push_str(&line),
                        }
                        out.push('\n');
                        // The next character starts a new line to check.
                        *self = Self::Checking(held);
                    }
                    None => {
                        // No newline yet: the line may still become the keyword, so hold and wait
                        // for more text.
                        held.push_str(rest);
                        rest = "";
                        if TENON_CHAT_KEYWORD.starts_with(held.as_str()) {
                            // Still a potential prefix (including the
                            // complete keyword): keep holding.
                            *self = Self::Checking(held);
                        } else if let Some(remainder) = keyword_remainder(&held) {
                            out.push_str(remainder);
                            *self = Self::MidLine;
                        } else {
                            out.push_str(&held);
                            *self = Self::MidLine;
                        }
                    }
                },
                Self::MidLine => {
                    // Mid-line text is safe up to the first newline; after it a
                    // new line starts and must be checked.
                    match rest.find('\n') {
                        Some(pos) => {
                            let (safe, pending) = rest.split_at(pos + 1);
                            out.push_str(safe);
                            *self = Self::Checking(String::new());
                            rest = pending;
                        }
                        None => {
                            out.push_str(rest);
                            rest = "";
                            *self = Self::MidLine;
                        }
                    }
                }
            }
        }
        out
    }

    /// Resolves text still held when the stream ends: a confirmed keyword is dropped, anything else
    /// is released.
    fn flush(&mut self) -> String {
        match std::mem::take(self) {
            Self::Checking(held) => match keyword_remainder(&held) {
                Some(remainder) => remainder.to_string(),
                None => held,
            },
            Self::MidLine => String::new(),
        }
    }
}

/// Streaming engine for agentic chat with tools, choreos, and multi-turn loops.
/// Session-state interfaces (log handler, usage, cancel token, etc.) are injected per request.
#[derive(Clone)]
pub struct AgenticStreamEngine {
    pub model: SelectedModel,
    pub directive: Vec<Directive>,
    pub tools: Vec<DynamicTool>,
    agent_choreos: Arc<[Arc<crate::chat::choreo::Choreo>]>,
    project_skills_enabled: bool,
    pub active_choreo: Arc<RwLock<Option<ActiveChoreo>>>,
    pub log_handler: ChatLogHandler,
    pub system_tools: Vec<DynamicTool>,
    /// Session state passed to tools each turn
    pub tool_context: ToolContext,
}

impl AgenticStreamEngine {
    pub fn new(
        model: SelectedModel,
        directive: Vec<Directive>,
        tools: Vec<DynamicTool>,
        choreos: Vec<Arc<crate::chat::choreo::Choreo>>,
        tool_context: ToolContext,
    ) -> Self {
        Self::with_log_handler(
            model,
            directive,
            tools,
            choreos,
            tool_context,
            ChatLogHandler::new(),
        )
    }

    pub fn from_agent(agent: &TenonAgent, tool_context: ToolContext) -> Self {
        let mut engine = Self::new(agent.model.clone(), vec![], vec![], vec![], tool_context);
        engine.switch_agent(agent);
        engine
    }

    pub fn with_log_handler(
        model: SelectedModel,
        directive: Vec<Directive>,
        tools: Vec<DynamicTool>,
        choreos: Vec<Arc<crate::chat::choreo::Choreo>>,
        mut tool_context: ToolContext,
        log_handler: ChatLogHandler,
    ) -> Self {
        let mut system_tools: Vec<DynamicTool> = Vec::new();

        // Chat relies on this flag to end the stream and start a new request after a
        // tool changed session state (e.g. a choreo move), so the next request is built
        // from the new state. A worker relies on it to stop once its tool has submitted
        // the result.
        tool_context = tool_context.with_scope(Arc::new(ContinueSignal(AtomicBool::new(false))));

        if tool_context.scope::<RwLock<WorkQueue>>().is_some() {
            system_tools.insert(
                0,
                TenonTool::new(crate::tools::PushTasks, log_handler.log_window.clone()).into(),
            );
            system_tools.insert(
                0,
                TenonTool::new(crate::tools::PopTask, log_handler.log_window.clone()).into(),
            );
        }

        if tool_context
            .scope::<Weak<EventChannel<PendingAction>>>()
            .is_some()
        {
            system_tools.insert(
                0,
                TenonTool::new(AskQuestion, log_handler.log_window.clone()).into(),
            );
        }

        Self {
            model,
            directive,
            tools,
            agent_choreos: choreos.into(),
            project_skills_enabled: false,
            active_choreo: Arc::new(RwLock::new(None)),
            log_handler,
            system_tools,
            tool_context,
        }
    }

    pub fn choreos(&self) -> ChoreoCatalog {
        ChoreoCatalog {
            project: self
                .project_skills_enabled
                .then(project_skills::cached)
                .unwrap_or_default(),
            agent: self.agent_choreos.clone(),
        }
    }

    pub fn switch_agent(&mut self, agent: &TenonAgent) {
        self.model = agent.model.clone();
        self.directive = agent.directive.clone();
        self.tools = resolve_tools(&agent.tool_names, self.log_handler.log_window.clone());
        self.project_skills_enabled = agent.project_skills;
        self.agent_choreos = agent.choreos.as_slice().into();
        if self.project_skills_enabled {
            project_skills::cached();
        }
    }

    /// Replaces the current tool set with caller-resolved tools.
    pub fn set_tools(&mut self, tools: Vec<DynamicTool>) {
        self.tools = tools;
    }

    /// Restores session state from history without restricting the active choreo to the agent's
    /// catalog.
    pub fn load(&mut self, logs: Vec<TenonLog>) {
        let active = logs
            .iter()
            .rev()
            .find_map(|log| match log.data() {
                TenonLogData::Choreo(log) => Some(log),
                _ => None,
            })
            .and_then(|log| {
                let move_number = log.r#move?;
                let id = log.id.clone();
                let choreo = self
                    .choreos()
                    .resolve(&id)
                    // Look beyond the current agent's catalog so an active choreo can
                    // resume after an agent switch, even if the new agent doesn't offer it.
                    .or_else(|| crate::get_choreo_registry().get(&id).cloned())
                    .or_else(|| crate::get_application_config().choreos.get(&id).cloned())
                    .or_else(|| {
                        project_skills::cached()
                            .iter()
                            .find(|skill| ChoreoId::from(skill.name.as_str()).as_str() == id)
                            .map(|skill| Arc::new(skill.clone().into()))
                    })
                    .unwrap_or_else(|| {
                        Arc::new(crate::chat::choreo::Choreo {
                            id: id.clone(),
                            title: id,
                            description: String::new(),
                            moves: vec![],
                        })
                    });
                Some(ActiveChoreo::new(choreo, move_number))
            });
        self.log_handler.load(logs);
        if let Ok(mut active_choreo) = self.active_choreo.write() {
            *active_choreo = active;
        }
    }

    /// Appends streamed assistant text to the log, creating a new Assistant
    /// log when the last log cannot be appended to. Empty text is skipped so
    /// no empty log is created.
    fn append_stream_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Ok(mut log_window) = self.log_handler.log_window.write() {
            let mut updated = false;
            if let Some(indexed_log) = log_window.logs.last_mut()
                && let Ok(mut log) = indexed_log.log.write()
            {
                updated = log.append_text(text);
            }
            if !updated {
                log_window.add_log(crate::chat::log::indexer::IndexedLog {
                    log: Arc::new(RwLock::new(TenonLog::new(TenonLogData::Assistant(
                        TenonAssistantMessage {
                            reasoning: None,
                            content: vec![TenonAssistantMessageContent::Text(text.to_string())],
                            complete: false,
                        },
                    )))),
                    active: true,
                });
            }
        }
    }

    fn build_chat_adapter(&mut self) -> Agent {
        let mut combined = vec![tenon_constitution()];
        combined.extend(self.directive.iter().cloned());

        // System tools must be resolved first
        let mut tools = self.system_tools.clone();
        if self.model.definition().vision {
            tools.push(
                TenonTool::new(
                    crate::tools::ReadImage::Vision {
                        model: self.model.clone(),
                    },
                    self.log_handler.log_window.clone(),
                )
                .into(),
            );
        } else if let Some(fallback_model) = crate::get_application_config()
            .tools
            .read_image
            .fallback_model
            .clone()
        {
            tools.push(
                TenonTool::new(
                    crate::tools::ReadImage::NonVision { fallback_model },
                    self.log_handler.log_window.clone(),
                )
                .into(),
            );
        }
        tools.extend(self.tools.clone());

        let has_active = self
            .active_choreo
            .read()
            .map(|g| g.is_some())
            .unwrap_or(false);

        if has_active {
            use crate::tools::end_choreo::EndChoreo;
            use crate::tools::navigate_choreo::NavigateChoreo;
            tools.insert(
                0,
                TenonTool::new(
                    NavigateChoreo {
                        active_choreo: self.active_choreo.clone(),
                    },
                    self.log_handler.log_window.clone(),
                )
                .into(),
            );
            tools.insert(
                0,
                TenonTool::new(
                    EndChoreo {
                        active_choreo: self.active_choreo.clone(),
                    },
                    self.log_handler.log_window.clone(),
                )
                .into(),
            );
        } else if let choreos = self.choreos()
            && !choreos.is_empty()
        {
            use crate::tools::use_choreo::UseChoreo;
            tools.insert(
                0,
                TenonTool::new(
                    UseChoreo {
                        choreos,
                        active_choreo: self.active_choreo.clone(),
                    },
                    self.log_handler.log_window.clone(),
                )
                .into(),
            );
        }

        get_agent(&self.model, combined, tools)
    }

    pub async fn request_messages(&mut self, prompt: String) -> (Vec<Message>, Message) {
        let mut history = self.log_handler.get_chat_history(&prompt);
        let result = build_choreo_messages(
            &self.active_choreo,
            self.tool_context.scope::<RwLock<WorkQueue>>().as_ref(),
            prompt.clone(),
        )
        .await;
        let mut messages = match result {
            Ok(messages) => messages,
            Err(error) => {
                if let Ok(mut active) = self.active_choreo.write()
                    && let Some(active) = active.take()
                {
                    let artifact = format!(
                        "Choreo '{}' was forced to end because Tenon could not retrieve the instruction for move {}: {error}",
                        active.choreo.id, active.r#move
                    );
                    let log =
                        TenonLog::new(TenonLogData::Choreo(crate::chat::TenonChoreoLog::new(
                            &active.choreo.id,
                            "Choreo ended",
                            None,
                            TenonToolLog {
                                tool_call: TenonToolCall {
                                    name: "end_choreo".into(),
                                    args: serde_json::json!({"move_artifact": artifact}),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        )));
                    history.extend(Vec::<Message>::from(&log));
                    if let Ok(mut window) = self.log_handler.log_window.write() {
                        window.add_log(crate::chat::log::indexer::IndexedLog {
                            log: Arc::new(RwLock::new(log)),
                            active: true,
                        });
                    }
                }
                build_choreo_messages(
                    &self.active_choreo,
                    self.tool_context.scope::<RwLock<WorkQueue>>().as_ref(),
                    prompt.clone(),
                )
                .await
                .unwrap_or_default()
            }
        };
        let message = if prompt.is_empty() {
            Message::user(CONTINUE_MESSAGE)
        } else {
            messages.pop().unwrap_or_else(|| Message::user(prompt))
        };
        history.extend(messages);
        (history, message)
    }

    /// Process one turn of streaming chat.
    /// Text/Reasoning/ToolCall/ToolResult items are handled internally.
    /// `CompletionCall` is forwarded to `on_completion_call`; the caller owns
    /// usage tracking and history saving.
    /// Returns `true` when a tool set the stream-end signal during this turn (the chat
    /// loop then starts a new request), `false` otherwise.
    pub async fn process_turn(
        &mut self,
        prompt: String,
        cancel_token: &AtomicBool,
        on_completion_call: impl Fn(Usage),
        max_turns: usize,
    ) -> bool {
        const MAX_STREAM_ATTEMPTS: usize = 3;

        'attempts: for attempt in 0..MAX_STREAM_ATTEMPTS {
            // Filter state is per attempt: a retry prunes the incomplete
            // messages, so held text from a failed attempt is discarded.
            let mut keyword_filter = ChatKeywordFilter::new();
            let (chat_history, message) = self.request_messages(prompt.clone()).await;
            let agent = self.build_chat_adapter();
            let mut stream = ChatStream::new(
                &agent,
                message,
                chat_history,
                max_turns,
                self.tool_context.clone(),
            );

            while let Some(result) = stream.next().await {
                if cancel_token.load(Ordering::SeqCst) {
                    break;
                }
                match result {
                    Ok(StreamItem::Text { text }) => {
                        let text = keyword_filter.feed(&text);
                        self.append_stream_text(&text);
                    }
                    Ok(StreamItem::ReasoningDelta { reasoning }) => {
                        if let Ok(mut log_window) = self.log_handler.log_window.write() {
                            let mut updated = false;
                            if let Some(indexed_log) = log_window.logs.last_mut()
                                && let Ok(mut log) = indexed_log.log.write()
                            {
                                updated = log.append_reasoning(&reasoning);
                            }
                            if !updated {
                                log_window.add_log(crate::chat::log::indexer::IndexedLog {
                                    log: Arc::new(RwLock::new(TenonLog::new(
                                        TenonLogData::Assistant(TenonAssistantMessage {
                                            reasoning: Some(reasoning),
                                            content: vec![],
                                            complete: false,
                                        }),
                                    ))),
                                    active: true,
                                });
                            }
                        }
                    }
                    Ok(StreamItem::ToolCall { .. }) => {}
                    Ok(StreamItem::ToolResult { tool_result }) => {
                        // A tool set the flag: end this stream early
                        if let Some(signal) = self.tool_context.scope::<ContinueSignal>()
                            && signal.0.load(Ordering::SeqCst)
                        {
                            break;
                        }

                        if let Ok(mut log_window) = self.log_handler.log_window.write() {
                            // No matching Tool log → the tool call was invalid and skipped by
                            // InvalidToolCallHook.
                            let content = tool_result.content.first();
                            if let Some(ToolResultContent::Text(text)) = content
                                && text.text.starts_with("ToolCallError: ")
                            {
                                // Fake the tool call so the log is displayable and produces valid
                                // LLM history (matching tool_call.id + tool_result.id).
                                let tool_name = text
                                    .text
                                    .strip_prefix("ToolCallError: `")
                                    .and_then(|s| s.split('`').next())
                                    .unwrap_or("unknown")
                                    .to_string();
                                let call_id = tool_result.call.to_string();
                                let mut fake_log =
                                    TenonLog::new(TenonLogData::Tool(TenonToolLog {
                                        tool_call: TenonToolCall {
                                            id: call_id.clone(),
                                            // rig 0.44 collapsed the dual-wire call id
                                            // (item handle + correlator) into one, so
                                            // there is no separate item id to record.
                                            item_id: None,
                                            internal_call_id: call_id,
                                            name: tool_name,
                                            args: serde_json::Value::Null,
                                        },
                                        tool_result: Some(Err(TenonToolError(text.text.clone()))),
                                        progress: vec![],
                                    }));
                                // The tool never ran, so its properties are undeterminable
                                fake_log.properties = crate::chat::log::LogProperties::UNKNOWN;
                                log_window.add_log(crate::chat::log::indexer::IndexedLog {
                                    log: Arc::new(RwLock::new(fake_log)),
                                    active: true,
                                });
                            }
                        }
                    }
                    Ok(StreamItem::Other) => {}
                    Ok(StreamItem::CompletionCall { usage }) => {
                        // The model call just finished, so its assistant message is complete.
                        // Release any held prefix text and reset line-start checking: whatever
                        // streams next (a new message after tool items, or a retry) begins at a
                        // fresh line.
                        let flushed = keyword_filter.flush();
                        self.append_stream_text(&flushed);

                        if let Ok(mut log_window) = self.log_handler.log_window.write()
                            && let Some(indexed_log) = log_window.logs.last_mut()
                            && let Ok(mut log) = indexed_log.log.write()
                            && let TenonLogData::Assistant(message) = &mut log.data
                        {
                            message.complete = true;
                        }

                        // on_completion_call persists the history snapshot, so it must run
                        // after the tail text is appended and the message is marked complete.
                        on_completion_call(usage);
                    }
                    Err(e) => {
                        // Mid-stream failures (e.g. "error decoding response body") surface here
                        // after partial content was delivered;
                        if attempt + 1 < MAX_STREAM_ATTEMPTS
                            && let Ok(mut log_window) = self.log_handler.log_window.write()
                        {
                            log_window.prune_incomplete_messages();
                            continue 'attempts;
                        }
                        GLOBAL_EXECUTION_HANDLER.notify_on_main_thread(
                            format!("error occurred while streaming response from LLM: {}", e),
                            LogLevel::Error,
                        );
                    }
                }
            }

            // The stream ended: resolve whatever the filter still holds.
            let flushed = keyword_filter.flush();
            self.append_stream_text(&flushed);

            break;
        }

        self.tool_context
            .scope::<ContinueSignal>()
            .is_some_and(|signal| signal.0.swap(false, Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::TenonChoreoLog;
    use crate::clients::{OllamaProviderConfig, ProviderConfig, ProviderKind, SupportedModels};
    use crate::tools::resolve_tools;
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::panic::AssertUnwindSafe;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use futures::FutureExt;

    fn test_model(vision: bool) -> SupportedModels {
        SupportedModels {
            connector_name: "test".to_string(),
            config: ProviderConfig {
                kind: ProviderKind::Ollama(OllamaProviderConfig::default()),
                parameters: HashMap::new(),
            },
            model_name: "test".to_string(),
            parameters: serde_json::Map::new(),
            vision,
        }
    }

    fn test_model_with_base_url(base_url: String, vision: bool) -> SupportedModels {
        SupportedModels {
            connector_name: "test".to_string(),
            config: ProviderConfig {
                kind: ProviderKind::Ollama(OllamaProviderConfig {
                    base_url,
                    api_key: None,
                }),
                parameters: HashMap::new(),
            },
            model_name: "test".to_string(),
            parameters: serde_json::Map::new(),
            vision,
        }
    }

    /// Registers models in the application config so the engine-side
    /// definition lookup (`SelectedModel::definition`) resolves during the test.
    fn register_models(entries: Vec<(&str, SupportedModels)>) -> crate::ConfigOverride {
        let mut config = crate::config::TenonConfig::default();
        for (id, model) in entries {
            config.models.insert(id.to_string(), model);
        }
        crate::ConfigOverride::set(config)
    }

    #[tokio::test]
    async fn test_engine_uses_caller_resolved_tools() {
        // The caller resolves tool names into DynamicTools before passing them in.
        let _override = register_models(vec![("test", test_model(false))]);
        let log_handler = ChatLogHandler::new();
        let tools = resolve_tools(
            &["read_file".to_string(), "edit_file".to_string()],
            log_handler.log_window.clone(),
        );
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            tools,
            vec![],
            ToolContext::new(),
        );
        let names: Vec<String> = engine.tools.iter().map(|t| t.name().to_string()).collect();
        assert_eq!(names, vec!["read_file", "edit_file"]);
        // Caller-provided tools must be wired into the chat adapter.
        let adapter_names = agent_tool_names(&mut engine).await;
        assert!(adapter_names.iter().any(|name| name == "read_file"));
        assert!(adapter_names.iter().any(|name| name == "edit_file"));
    }

    #[tokio::test]
    async fn default_preamble_uses_registered_constitution() {
        let _override = register_models(vec![("test", test_model(false))]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        let registered = crate::get_directive_registry()["Tenon Constitution"]
            .resolve()
            .unwrap();

        let agent = engine.build_chat_adapter();

        assert_eq!(
            agent.run_spec().preamble.as_deref(),
            Some(registered.as_str())
        );
    }

    async fn agent_tool_names(engine: &mut AgenticStreamEngine) -> Vec<String> {
        let defs = engine
            .build_chat_adapter()
            .tool_server_handle()
            .tool_defs(None)
            .await
            .expect("tool_defs with no prompt never runs retrieval");
        defs.into_iter().map(|def| def.name.to_string()).collect()
    }

    #[tokio::test]
    async fn test_vision_model_auto_enables_read_image() {
        let _override = register_models(vec![("vision", test_model(true))]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("vision"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        assert!(
            agent_tool_names(&mut engine)
                .await
                .iter()
                .any(|name| name == "read_image"),
            "vision model should have read_image as a system tool"
        );
    }

    #[tokio::test]
    async fn test_non_vision_model_does_not_enable_read_image() {
        let _override = register_models(vec![("test", test_model(false))]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        assert!(
            !agent_tool_names(&mut engine)
                .await
                .iter()
                .any(|name| name == "read_image"),
            "non-vision model should not have read_image"
        );
    }

    #[tokio::test]
    async fn test_non_vision_model_enables_read_image_with_fallback_model() {
        let mut config = crate::config::TenonConfig::default();
        config.models.insert("test".to_string(), test_model(false));
        config.tools.read_image.fallback_model =
            Some(SelectedModel::select("test", &test_model(true)));
        let _config = crate::ConfigOverride::set(config);

        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        assert!(
            agent_tool_names(&mut engine)
                .await
                .iter()
                .any(|name| name == "read_image"),
            "non-vision model with a fallback vision model should have read_image"
        );
    }

    #[tokio::test]
    async fn test_switching_model_updates_read_image_availability() {
        let _override = register_models(vec![
            ("vision", test_model(true)),
            ("plain", test_model(false)),
        ]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("vision"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        assert!(
            agent_tool_names(&mut engine)
                .await
                .iter()
                .any(|name| name == "read_image"),
            "vision model should have read_image as a system tool"
        );

        // Simulate a model switch to a non-vision model
        engine.model = SelectedModel::new("plain");
        assert!(
            !agent_tool_names(&mut engine)
                .await
                .iter()
                .any(|name| name == "read_image"),
            "switching to a non-vision model should drop read_image"
        );

        // And back to a vision model
        engine.model = SelectedModel::new("vision");
        assert!(
            agent_tool_names(&mut engine)
                .await
                .iter()
                .any(|name| name == "read_image"),
            "switching back to a vision model should restore read_image"
        );
    }

    #[test]
    fn test_load_reconstructs_active_choreo_from_logs() {
        // SelectedModel::new resolves the definition from the registry.
        let _override = register_models(vec![("test", test_model(false))]);

        let log_handler = ChatLogHandler::new();
        let tools = resolve_tools(
            &["read_file".to_string(), "edit_file".to_string()],
            log_handler.log_window.clone(),
        );
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            tools,
            vec![],
            ToolContext::new(),
        );

        // Navigate to move 2
        let move1_log = TenonLog::new(TenonLogData::Choreo(TenonChoreoLog {
            id: "find_software_bug_root_cause".to_string(),
            content: "Move 1".to_string(),
            r#move: Some(1),
            tool_log: TenonToolLog::default(),
        }));
        let move2_log = TenonLog::new(TenonLogData::Choreo(TenonChoreoLog {
            id: "find_software_bug_root_cause".to_string(),
            content: "Move 2".to_string(),
            r#move: Some(2),
            tool_log: TenonToolLog::default(),
        }));

        engine.load(vec![move1_log, move2_log]);

        {
            let active_choreo = engine.active_choreo.read().unwrap();
            assert!(active_choreo.is_some());
            assert_eq!(active_choreo.as_ref().unwrap().r#move, 2);
            assert_eq!(
                active_choreo.as_ref().unwrap().choreo.id,
                "find_software_bug_root_cause"
            );
        }

        // End choreo clears active_choreo
        let end_log = TenonLog::new(TenonLogData::Choreo(TenonChoreoLog {
            id: "find_software_bug_root_cause".to_string(),
            content: "End".to_string(),
            r#move: None,
            tool_log: TenonToolLog::default(),
        }));

        engine.load(vec![end_log]);

        {
            let active_choreo = engine.active_choreo.read().unwrap();
            assert!(active_choreo.is_none());
        }
    }

    fn engine_with_work_queue(queue: Arc<RwLock<WorkQueue>>) -> AgenticStreamEngine {
        AgenticStreamEngine::new(
            SelectedModel::select("test", &test_model(false)),
            vec![],
            vec![],
            vec![],
            ToolContext::new().with_scope(queue),
        )
    }

    #[tokio::test]
    async fn empty_prompt_keeps_choreo_and_work_queue_in_system_history() {
        use crate::chat::choreo::{Choreo, Instruction, Move};

        let queue = Arc::new(RwLock::new(WorkQueue::default()));
        let mut engine = engine_with_work_queue(queue.clone());

        queue.write().unwrap().push(
            "review".into(),
            "check_tests".into(),
            "Check the new tests".into(),
        );
        let choreo = Arc::new(Choreo {
            id: "review".into(),
            title: "Review".into(),
            description: String::new(),
            moves: vec![Move {
                title: "Verify".into(),
                instruction: Instruction::Text("Check the test results".into()),
                goto_instructions: vec![],
            }],
        });
        *engine.active_choreo.write().unwrap() = Some(ActiveChoreo::new(choreo, 1));

        let (history, prompt) = engine.request_messages(String::new()).await;
        assert!(
            history.iter().any(|message| matches!(
                message, Message::System { content } if content.contains("Check the test results")
            )),
            "choreo instructions must stay in system history on continuation"
        );
        assert!(history.iter().any(|message| matches!(
            message, Message::System { content } if content.contains("- group: review\n    - check_tests")
        )));
        assert_eq!(prompt, Message::user("::tenon-null::"));

        *engine.active_choreo.write().unwrap() = None;
        let (history, prompt) = engine.request_messages(String::new()).await;
        assert!(
            history.iter().any(|message| matches!(
                message, Message::System { content } if content.contains("- group: review\n    - check_tests")
            )),
            "work queue context must stay in system history even without an active choreo"
        );
        assert_eq!(prompt, Message::user("::tenon-null::"));
    }

    #[tokio::test]
    async fn unreadable_choreo_instruction_ends_the_choreo_with_an_artifact() {
        use crate::chat::choreo::{Choreo, Instruction, Move};

        let _override = register_models(vec![("test", test_model(false))]);
        let path = std::env::temp_dir().join(format!("tenon-instruction-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, [0xff]).unwrap();
        let choreo = Arc::new(Choreo {
            id: "broken".into(),
            title: "Broken".into(),
            description: "Broken instruction".into(),
            moves: vec![Move {
                title: "Run".into(),
                instruction: Instruction::File { file: path.clone() },
                goto_instructions: vec![],
            }],
        });
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        *engine.active_choreo.write().unwrap() = Some(ActiveChoreo::new(choreo, 1));

        let (messages, _) = engine.request_messages("Continue".into()).await;
        std::fs::remove_file(path).unwrap();

        assert!(engine.active_choreo.read().unwrap().is_none());
        let window = engine.log_handler.log_window.read().unwrap();
        assert_eq!(window.logs.len(), 1);
        let log = window.logs[0].log.read().unwrap();
        let TenonLogData::Choreo(end) = log.data() else {
            panic!("expected a choreo end event");
        };
        assert_eq!(end.id, "broken");
        assert_eq!(end.r#move, None);
        let artifact = end.tool_log.tool_call.args["move_artifact"]
            .as_str()
            .unwrap();
        assert!(artifact.to_lowercase().contains("instruction"));
        assert!(messages.iter().any(|message| matches!(
            message, Message::System { content } if content.contains(artifact)
        )));
    }

    /// Minimal Ollama /api/chat mock over raw TCP. The first `fail_times`
    /// connections serve a valid response head plus a truncated ndjson body
    /// (partial content reaches the chat, then the connection drops
    /// mid-body); every later connection serves the full body. Pass 0 for a
    /// stable mock that always serves the full body.
    async fn spawn_ollama_mock(
        body: &'static str,
        fail_times: usize,
    ) -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("mock binds");
        let addr = listener.local_addr().expect("mock address");
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    if !drain_http_request(&mut socket).await {
                        return;
                    }
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    if count <= fail_times {
                        // Cut mid-body after the first complete line so partial
                        // content is delivered before the failure.
                        let cut = body.find('\n').map_or(body.len(), |i| i + 1 + 10);
                        let _ = socket.write_all(&body.as_bytes()[..cut]).await;
                    } else {
                        let _ = socket.write_all(body.as_bytes()).await;
                    }
                });
            }
        });
        (addr, connections)
    }

    /// Mock that serves a different body per connection: connection `i` gets
    /// `bodies[i]`; later connections repeat the last body.
    async fn spawn_ollama_mock_bodies(bodies: Vec<&'static str>) -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("mock binds");
        let addr = listener.local_addr().expect("mock address");
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
                let bodies = bodies.clone();
                tokio::spawn(async move {
                    if !drain_http_request(&mut socket).await {
                        return;
                    }
                    let body = bodies[(count - 1).min(bodies.len() - 1)];
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                });
            }
        });
        (addr, connections)
    }

    /// Reads one HTTP request (head + Content-Length body) off the socket.
    async fn drain_http_request(socket: &mut TcpStream) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            match socket.read(&mut chunk).await {
                Ok(0) => return false,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return false,
            }
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let content_length = String::from_utf8_lossy(&buf[..head_end])
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.trim().eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while buf.len() < head_end + content_length {
            match socket.read(&mut chunk).await {
                Ok(0) => return false,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return false,
            }
        }
        true
    }

    #[tokio::test]
    async fn mid_stream_failure_is_retried_with_complete_response() {
        let body = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Hello \"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"world\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let (addr, connections) = spawn_ollama_mock(body, 1).await;

        let model = test_model_with_base_url(format!("http://{addr}"), false);
        let _override = register_models(vec![("test", model)]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );

        let cancel = AtomicBool::new(false);
        engine
            .process_turn("Say hello".to_string(), &cancel, |_| {}, 1)
            .await;

        let assistant_text = engine
            .log_handler
            .log_window
            .read()
            .expect("log window readable")
            .logs
            .iter()
            .filter_map(|indexed| {
                let log = indexed.log.read().ok()?;
                let TenonLogData::Assistant(message) = log.data() else {
                    return None;
                };
                Some(
                    message
                        .content
                        .iter()
                        .map(|content| match content {
                            TenonAssistantMessageContent::Text(text) => text.as_str(),
                        })
                        .collect::<String>(),
                )
            })
            .collect::<String>();
        assert_eq!(
            assistant_text, "Hello world",
            "the partial response must be pruned before the retry delivers the complete one"
        );
        assert_eq!(
            connections.load(Ordering::SeqCst),
            2,
            "a transient mid-stream failure must be retried"
        );
    }

    #[tokio::test]
    async fn completion_call_marks_last_assistant_message_complete() {
        // The trailing ":" starts a line, so the keyword filter holds it until the
        // CompletionCall flush.
        let body = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Hello \"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"world\\n\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\":\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let (addr, _connections) = spawn_ollama_mock(body, 0).await;

        let model = test_model_with_base_url(format!("http://{addr}"), false);
        let _override = register_models(vec![("test", model)]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );

        let cancel = AtomicBool::new(false);
        // Capture the assistant state inside on_completion_call: production saves
        // the history snapshot here.
        let log_window = engine.log_handler.log_window.clone();
        let saved_state: Arc<RwLock<Option<(bool, String)>>> = Arc::new(RwLock::new(None));
        let capture = Arc::clone(&saved_state);
        engine
            .process_turn(
                "Say hello".to_string(),
                &cancel,
                move |_| {
                    let window = log_window.read().expect("log window readable");
                    let Some(last) = window.logs.last() else {
                        return;
                    };
                    let log = last.log.read().expect("log readable");
                    let TenonLogData::Assistant(message) = log.data() else {
                        return;
                    };
                    let text = message
                        .content
                        .iter()
                        .map(|content| match content {
                            TenonAssistantMessageContent::Text(text) => text.as_str(),
                        })
                        .collect::<String>();
                    *capture.write().expect("capture lock") = Some((message.complete, text));
                },
                1,
            )
            .await;

        let (complete_at_save, text_at_save) = saved_state
            .write()
            .expect("capture lock")
            .take()
            .expect("on_completion_call must observe the assistant log");
        assert!(
            complete_at_save,
            "the assistant message must be complete when the history snapshot is written"
        );
        assert_eq!(
            text_at_save, "Hello world\n:",
            "text held by the keyword filter must be appended before the history snapshot is written"
        );

        let log_window = engine
            .log_handler
            .log_window
            .read()
            .expect("log window readable");
        let last = log_window.logs.last().expect("assistant log exists");
        let log = last.log.read().expect("log readable");
        let TenonLogData::Assistant(message) = log.data() else {
            panic!("last log should be the assistant message");
        };
        assert!(
            message.complete,
            "CompletionCall must mark the assistant message as complete"
        );
    }

    #[tokio::test]
    async fn persistent_mid_stream_failure_is_bounded_and_surfaces_error() {
        let body = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Hello \"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"world\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        // Every connection truncates mid-body, so every attempt fails.
        let (addr, connections) = spawn_ollama_mock(body, usize::MAX).await;

        let model = test_model_with_base_url(format!("http://{addr}"), false);
        let _override = register_models(vec![("test", model)]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );

        let cancel = AtomicBool::new(false);
        // The surfaced error notifies through the Neovim execution handler,
        // whose initialization panics outside Neovim. Catch the unwind so the
        // assertions below report the bounded-retry behavior instead of the
        // environment panic.
        let _ = AssertUnwindSafe(engine.process_turn("Say hello".to_string(), &cancel, |_| {}, 1))
            .catch_unwind()
            .await;

        let assistant_text = engine
            .log_handler
            .log_window
            .read()
            .expect("log window readable")
            .logs
            .iter()
            .filter_map(|indexed| {
                let log = indexed.log.read().ok()?;
                let TenonLogData::Assistant(message) = log.data() else {
                    return None;
                };
                Some(
                    message
                        .content
                        .iter()
                        .map(|content| match content {
                            TenonAssistantMessageContent::Text(text) => text.as_str(),
                        })
                        .collect::<String>(),
                )
            })
            .collect::<String>();
        assert_eq!(
            assistant_text, "Hello ",
            "each attempt's partial response is pruned, leaving only the last attempt's"
        );
        assert_eq!(
            connections.load(Ordering::SeqCst),
            3,
            "persistent mid-stream failures must stop after the attempt bound"
        );
    }

    /// Concatenates the text content of every assistant log into one string.
    fn assistant_text_of(engine: &AgenticStreamEngine) -> String {
        engine
            .log_handler
            .log_window
            .read()
            .expect("log window readable")
            .logs
            .iter()
            .filter_map(|indexed| {
                let log = indexed.log.read().ok()?;
                let TenonLogData::Assistant(message) = log.data() else {
                    return None;
                };
                Some(
                    message
                        .content
                        .iter()
                        .map(|content| match content {
                            TenonAssistantMessageContent::Text(text) => text.as_str(),
                        })
                        .collect::<String>(),
                )
            })
            .collect()
    }

    async fn engine_streaming(body: &'static str) -> AgenticStreamEngine {
        let (addr, _connections) = spawn_ollama_mock(body, 0).await;
        let model = test_model_with_base_url(format!("http://{addr}"), false);
        let _override = register_models(vec![("test", model)]);
        let mut engine = AgenticStreamEngine::new(
            SelectedModel::new("test"),
            vec![],
            vec![],
            vec![],
            ToolContext::new(),
        );
        let cancel = AtomicBool::new(false);
        engine
            .process_turn("Say hello".to_string(), &cancel, |_| {}, 1)
            .await;
        engine
    }

    #[tokio::test]
    async fn tenon_chat_keyword_is_filtered_from_streamed_text() {
        // The keyword is only filtered at line starts: message start and
        // after a newline. Mid-line occurrences are legitimate content and
        // pass through untouched.
        let body = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"::tenon\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"-chat:: \"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"::tenon-chat::\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\\n\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"::tenon\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"-chat::Bye\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let engine = engine_streaming(body).await;
        assert_eq!(
            assistant_text_of(&engine),
            "Hello::tenon-chat::\nBye",
            "line-start ::tenon-chat:: must be dropped (with one trailing space); mid-line occurrences pass through"
        );
    }

    #[tokio::test]
    async fn keyword_prefix_that_never_completes_is_released() {
        let body = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"::tenon\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"-chat is fine\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let engine = engine_streaming(body).await;
        assert_eq!(
            assistant_text_of(&engine),
            "::tenon-chat is fine",
            "held text that turns out not to be the keyword must be released"
        );
    }

    #[tokio::test]
    async fn held_text_is_released_when_turn_ends() {
        let body = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"::tenon\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let engine = engine_streaming(body).await;
        assert_eq!(
            assistant_text_of(&engine),
            "::tenon",
            "text still held when the turn ends must be resolved instead of dropped"
        );
    }

    #[tokio::test]
    async fn keyword_in_message_after_tool_call_is_filtered() {
        // A multi-turn stream: turn 1 ends its message without a newline and
        // makes a tool call; turn 2's message starts with the keyword. The
        // tool boundary must reset the filter to line-start checking, so the
        // turn-2 leading keyword is dropped instead of leaking through as
        // mid-line text.
        let turn1 = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Checking\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"id\":\"call_1\",\"function\":{\"index\":0,\"name\":\"read_file\",\"arguments\":{\"filepath\":\"Cargo.toml\"}}}]},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let turn2 = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"::tenon-chat:: \"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Done\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let (addr, connections) = spawn_ollama_mock_bodies(vec![turn1, turn2]).await;

        let model = test_model_with_base_url(format!("http://{addr}"), false);
        let _override = register_models(vec![("test", model)]);

        let log_handler = ChatLogHandler::new();
        let tools = resolve_tools(&["read_file".to_string()], log_handler.log_window.clone());
        let mut engine = AgenticStreamEngine::with_log_handler(
            SelectedModel::new("test"),
            vec![],
            tools,
            vec![],
            ToolContext::new(),
            log_handler,
        );

        let cancel = AtomicBool::new(false);
        engine
            .process_turn("Say hello".to_string(), &cancel, |_| {}, 2)
            .await;

        assert_eq!(
            assistant_text_of(&engine),
            "CheckingDone",
            "the message after a tool call must be treated as a fresh line start, so its leading keyword is dropped"
        );
        assert_eq!(
            connections.load(Ordering::SeqCst),
            2,
            "turn 1's tool call must trigger the turn 2 model call"
        );
    }

    #[tokio::test]
    async fn search_dependency_code_submits_answer_once() {
        use crate::tools::search_dependency_code::{
            SearchDependencyCode, SearchDependencyCodeArgs, SupportedLanguages,
        };
        use crate::tools::{ToolCore, ToolCoreCall};
        use futures::StreamExt;

        // The mock answers the request that would follow the first submission
        // with a second submission, then plain text. A correct run never
        // issues that request, so only the first body is served.
        let turn1 = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Found it.\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"id\":\"call_1\",\"function\":{\"index\":0,\"name\":\"submit_answer\",\"arguments\":{\"prompt\":\"first answer\",\"is_answer\":true}}}]},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let turn2 = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"id\":\"call_2\",\"function\":{\"index\":0,\"name\":\"submit_answer\",\"arguments\":{\"prompt\":\"second answer\",\"is_answer\":true}}}]},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let turn3 = concat!(
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"Submitted.\"},\"done\":false}\n",
            "{\"model\":\"test\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":1,\"eval_count\":2}\n",
        );
        let (addr, connections) = spawn_ollama_mock_bodies(vec![turn1, turn2, turn3]).await;

        let mut config = crate::config::TenonConfig::default();
        config.models.insert(
            "default".to_string(),
            test_model_with_base_url(format!("http://{addr}"), false),
        );
        let _override = crate::ConfigOverride::set(config);

        let args = SearchDependencyCodeArgs {
            prompt: "How does it parse?".to_string(),
            language: SupportedLanguages::Rust,
            dependency: "toml".to_string(),
            version: None,
        };
        let mut context = ToolContext::new();
        let mut call = SearchDependencyCode
            .init_call(&mut context, args)
            .await
            .unwrap();
        let mut lines = Vec::new();
        if let Some(mut stream) = call.stream(&mut context) {
            while let Some(line) = stream.next().await {
                lines.push(line);
            }
        }
        let result = call.result(&mut context).await;

        let submit_count = lines
            .iter()
            .filter(|line| line.contains("submit_answer"))
            .count();
        assert_eq!(
            submit_count, 1,
            "submit_answer must be called once, progress lines: {lines:#?}"
        );
        assert_eq!(
            connections.load(Ordering::SeqCst),
            1,
            "the model must not be called again after submit_answer"
        );
        assert_eq!(
            result.unwrap(),
            "first answer",
            "the returned answer must be the submitted one, not a later submission"
        );
    }
}
