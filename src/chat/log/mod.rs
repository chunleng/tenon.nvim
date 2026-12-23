pub mod handler;
pub mod indexer;
pub mod window;

use chrono::{DateTime, TimeZone, Utc};
use rig::message::{
    AssistantContent, AssistantMessage, CallId, Image, Message, ToolCall, ToolFunction, ToolName,
    ToolResultContent, UserContent,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::utils::{estimate_tokens, format_yaml_block_scalars};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TenonUserMessage {
    Text(String),
}

impl From<&TenonUserMessage> for Message {
    fn from(value: &TenonUserMessage) -> Self {
        match value {
            TenonUserMessage::Text(msg) => Message::User {
                content: vec![UserContent::text(msg.clone())],
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TenonAssistantMessageContent {
    Text(String),
}

impl From<&TenonAssistantMessageContent> for AssistantContent {
    fn from(value: &TenonAssistantMessageContent) -> Self {
        match value {
            TenonAssistantMessageContent::Text(s) => AssistantContent::text(s.clone()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenonAssistantMessage {
    pub reasoning: Option<String>,
    pub content: Vec<TenonAssistantMessageContent>,
    /// Streaming finished for this message
    #[serde(default)]
    pub complete: bool,
}

impl TenonAssistantMessage {
    /// Chat counts as empty when missing or whitespace-only, so reasoning can be shown instead.
    pub fn chat_is_empty(&self) -> bool {
        self.content.iter().all(|c| match c {
            TenonAssistantMessageContent::Text(s) => s.trim().is_empty(),
        })
    }
}

impl From<&TenonAssistantMessage> for Option<Message> {
    fn from(value: &TenonAssistantMessage) -> Self {
        // reasoning is not return to consciously reduce context
        if value.content.is_empty() {
            return None;
        }
        Some(Message::Assistant(AssistantMessage::new(
            value.content.iter().map(Into::into).collect(),
        )))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TenonToolCall {
    pub id: String,
    pub internal_call_id: String,
    /// Provider-issued output-item id (OpenAI Responses `fc_...`), if any.
    #[serde(default)]
    pub item_id: Option<String>,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TenonToolResult {
    Text(rig::agent::Text),
    Image(Image),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenonToolError(pub String);

impl TenonToolError {
    /// Strip rig's internal wrapping prefix for display.
    /// E.g. "ToolCallError: read_file ..." → "read_file ..."
    pub fn display_message(&self) -> &str {
        let mut s = self.0.as_str();
        while let Some(stripped) = s.strip_prefix("ToolCallError: ") {
            s = stripped;
        }
        s
    }
}

fn serialize_progress<S: serde::Serializer>(
    lines: &[String],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&lines.join("\n"))
}

fn deserialize_progress<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    let joined = String::deserialize(deserializer)?;
    Ok(joined.lines().map(str::to_string).collect())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TenonToolLog {
    pub tool_call: TenonToolCall,
    pub tool_result: Option<Result<TenonToolResult, TenonToolError>>,
    /// Streaming progress lines collected while the tool is still running.
    /// Persisted as a single string joined by newlines to keep history compact.
    #[serde(
        default,
        serialize_with = "serialize_progress",
        deserialize_with = "deserialize_progress"
    )]
    pub progress: Vec<String>,
}

impl From<&TenonToolLog> for Vec<Message> {
    fn from(value: &TenonToolLog) -> Self {
        // An empty name (corrupt log) cannot form a valid call/result pair,
        // so the log yields no history rather than an unpaired message.
        let Ok(name) = ToolName::new(value.tool_call.name.clone()) else {
            return vec![];
        };
        // One call id shared by the call and its result; rig 0.44 carries a
        // single wire id (the dual item-handle/correlator pair is gone).
        // Built once so an empty log id cannot fork into two rig-issued ids.
        let call_id = CallId::from_wire(value.tool_call.id.clone());
        let mut messages = vec![Message::Assistant(AssistantMessage::new(vec![
            AssistantContent::ToolCall(ToolCall::new(
                call_id.clone(),
                ToolFunction::new(name.clone(), value.tool_call.args.clone()),
            )),
        ]))];
        if let Some(res) = &value.tool_result {
            let tool_result_content = match res {
                Ok(TenonToolResult::Text(text)) => vec![ToolResultContent::Text(text.clone())],
                Ok(TenonToolResult::Image(img)) => vec![ToolResultContent::Image(img.clone())],
                Err(err) => vec![ToolResultContent::text(&err.0)],
            };
            messages.push(Message::User {
                content: vec![UserContent::tool_result(call_id, name, tool_result_content)],
            });
        }

        messages
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenonChoreoLog {
    pub id: String,
    pub content: String,
    /// Move number within the choreo. `None` for end-of-choreo logs.
    pub r#move: Option<usize>,
    /// The tool log (call + result) that navigated to this choreo move.
    #[serde(default)]
    pub tool_log: TenonToolLog,
}

impl TenonChoreoLog {
    pub fn new(
        id: impl ToString,
        content: impl ToString,
        move_number: Option<usize>,
        tool_log: TenonToolLog,
    ) -> Self {
        Self {
            id: id.to_string(),
            content: content.to_string(),
            r#move: move_number,
            tool_log,
        }
    }

    /// Extracts the artifact passed from the previous step, if any.
    /// `navigate_choreo` carries it in the result YAML; `end_choreo` in the call args.
    fn previous_step_artifact(&self) -> Option<String> {
        match self.tool_log.tool_call.name.as_str() {
            "navigate_choreo" => {
                if let Some(Ok(TenonToolResult::Text(text))) = &self.tool_log.tool_result {
                    serde_yaml::from_str::<serde_yaml::Value>(&text.text)
                        .ok()
                        .and_then(|parsed| {
                            parsed
                                .get("artifact")
                                .and_then(|v| v.as_str())
                                .map(String::from)
                        })
                } else {
                    None
                }
            }
            "end_choreo" => self
                .tool_log
                .tool_call
                .args
                .get("move_artifact")
                .and_then(|v| v.as_str())
                .map(String::from),
            _ => None,
        }
    }

    /// Builds the `<context type="choreo">` system content replayed into LLM history.
    pub fn system_content(&self) -> String {
        let header = match self.tool_log.tool_call.name.as_str() {
            "use_choreo" => format!("Choreo started: \"{}\"", self.content),
            "navigate_choreo" => format!("Choreo move changed: \"{}\"", self.content),
            _ => "The choreo has ended".to_string(),
        };
        let mut content = format!("<context type=\"choreo\">\n{header}\n");
        if let Some(artifact) = self.previous_step_artifact()
            && !artifact.is_empty()
        {
            content.push_str(&format!(
                "The following information has been passed from the previous step:\n\
                 ```yaml\n\
                 {artifact}\n\
                 ```\n"
            ));
        }
        content.push_str("</context>\n");
        content
    }
}

/// A tool-asked question answered by the user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenonQuestionLog {
    pub tool_log: TenonToolLog,
}

impl TenonQuestionLog {
    /// Question text from the tool call args, empty when the args lack it.
    pub fn question(&self) -> &str {
        self.tool_log
            .tool_call
            .args
            .get("question")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
    }

    /// Answer text from the tool result, empty when the result is absent or not a text result.
    pub fn answer(&self) -> &str {
        match &self.tool_log.tool_result {
            Some(Ok(TenonToolResult::Text(text))) => &text.text,
            _ => "",
        }
    }

    /// The question as a chat [Message].
    pub fn question_message(&self) -> Vec<Message> {
        vec![Message::Assistant(AssistantMessage::new(vec![
            AssistantContent::text(self.question().to_string()),
        ]))]
    }

    /// The question and answer as a chat [Vec<Message>].
    pub fn all_messages(&self) -> Vec<Message> {
        let mut messages = self.question_message();
        messages.push(Message::User {
            content: vec![UserContent::text(self.answer().to_string())],
        });
        messages
    }
}

/// Source of an image log entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TenonImageLog {
    /// Image loaded via the `read_image` tool. Carries the original tool log
    /// so history conversion can reuse the in-memory image from the tool
    /// result instead of re-reading the file from disk.
    Tool(TenonToolLog),
}

impl TenonImageLog {
    /// Filepath of the image, extracted from the source log.
    pub fn filepath(&self) -> Option<&str> {
        match self {
            TenonImageLog::Tool(tool_log) => tool_log
                .tool_call
                .args
                .get("filepath")
                .and_then(|v| v.as_str()),
        }
    }

    /// Display text for a user image log entry.
    pub fn loaded_text(&self) -> String {
        format!("image loaded: {}", self.filepath().unwrap_or(""))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TenonLogData {
    User(TenonUserMessage),
    Assistant(TenonAssistantMessage),
    Tool(TenonToolLog),
    Choreo(TenonChoreoLog),
    Image(TenonImageLog),
    Question(TenonQuestionLog),
}

fn zero() -> usize {
    0
}

fn datetime_min() -> DateTime<Utc> {
    Utc.timestamp_nanos(0)
}

/// Properties of a chat log, used to classify it for RAG and context truncation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogProperties {
    /// Rerunning is safe, because it has no side effects
    pub idempotent: bool,
    /// Tenon system logs (choreo management, work queue).
    pub important: bool,
}

impl LogProperties {
    /// Properties for logs whose classification is undeterminable: unknown
    /// tools and invalid tool calls take the least important role.
    pub const UNKNOWN: Self = Self {
        idempotent: true,
        important: false,
    };
}

/// Serde fallback for persisted logs predating the `properties` field. No default trait on
/// LogProperties to ensure explicit setting of the properties
fn default_log_properties() -> LogProperties {
    LogProperties {
        idempotent: false,
        important: false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenonLog {
    #[serde(default = "zero")]
    pub token_count: usize,
    #[serde(default = "datetime_min")]
    pub last_updated_at: DateTime<Utc>,
    #[serde(default = "default_log_properties")]
    pub properties: LogProperties,
    #[serde(flatten)]
    pub data: TenonLogData,
}

impl TenonLog {
    pub fn new(data: TenonLogData) -> Self {
        Self::new_with_properties(
            data,
            LogProperties {
                idempotent: false,
                important: true,
            },
        )
    }

    pub fn new_with_properties(data: TenonLogData, properties: LogProperties) -> Self {
        let token_count = data.count_tokens();

        Self {
            data,
            token_count,
            properties,
            last_updated_at: Utc::now(),
        }
    }

    pub fn data(&self) -> &TenonLogData {
        &self.data
    }

    /// Converts the log to a string for embedding.
    pub fn to_embeddable_text(&self) -> String {
        match &self.data {
            TenonLogData::User(msg) => match msg {
                TenonUserMessage::Text(text) => text.clone(),
            },
            TenonLogData::Image(image_log) => image_log.filepath().unwrap_or("").to_string(),
            TenonLogData::Assistant(msg) => msg
                .content
                .iter()
                .map(|c| match c {
                    TenonAssistantMessageContent::Text(t) => t.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            TenonLogData::Tool(tool_log) => {
                let mut text = format!(
                    "Tool: {}\nArgs: {}",
                    tool_log.tool_call.name, tool_log.tool_call.args
                );
                if let Some(result) = &tool_log.tool_result {
                    match result {
                        Ok(TenonToolResult::Text(t)) => {
                            text.push_str(&format!("\nResult: {}", t.text));
                        }
                        Ok(TenonToolResult::Image(_)) => {
                            text.push_str("\nResult: [Image]");
                        }
                        Err(e) => {
                            text.push_str(&format!("\nError: {}", e.0));
                        }
                    }
                }
                text
            }
            TenonLogData::Question(question_log) => format!(
                "Question: {}\nAnswer: {}",
                question_log.question(),
                question_log.answer()
            ),
            TenonLogData::Choreo(choreo_log) => choreo_log.id.clone(),
        }
    }

    /// Recalculates the token count and updates last_updated_at.
    pub fn refresh(&mut self) {
        self.token_count = self.data.count_tokens();
        self.last_updated_at = Utc::now();
    }

    /// Updates the tool result and recalculates token count.
    /// Panics if this is not a Tool log.
    pub fn set_tool_result(&mut self, result: Option<Result<TenonToolResult, TenonToolError>>) {
        match &mut self.data {
            TenonLogData::Tool(tool_log) => tool_log.tool_result = result,
            _ => panic!("set_tool_result called on non-Tool TenonLog"),
        }
        self.refresh();
    }

    /// Appends streaming progress text to a Tool log. As in-progress text is
    /// display-only (not part of LLM history), there's no need to count_tokens.
    /// No-op if this is not a Tool log.
    pub fn append_tool_progress(&mut self, text: &str) {
        if let TenonLogData::Tool(tool_log) = &mut self.data {
            tool_log.progress.extend(text.lines().map(str::to_string));
            self.last_updated_at = Utc::now();
        }
    }

    /// Appends reasoning text. As reasoning is omitted from token count, there's no need to
    /// count_tokens
    /// Returns true if an existing Assistant message was updated, false if a new one was created.
    pub fn append_reasoning(&mut self, reasoning: &str) -> bool {
        match &mut self.data {
            TenonLogData::Assistant(msg) => {
                match &mut msg.reasoning {
                    Some(text) => text.push_str(reasoning),
                    None => msg.reasoning = Some(reasoning.to_string()),
                }
                self.last_updated_at = Utc::now();
                true
            }
            _ => false,
        }
    }

    /// Appends text content and recalculates token count.
    /// Returns true if an existing Assistant message was updated, false if a new one was created.
    pub fn append_text(&mut self, text: &str) -> bool {
        match &mut self.data {
            TenonLogData::Assistant(msg) => {
                if let Some(TenonAssistantMessageContent::Text(last_text)) = msg.content.last_mut()
                {
                    last_text.push_str(text);
                    self.token_count += estimate_tokens(text);
                } else {
                    msg.content
                        .push(TenonAssistantMessageContent::Text(text.to_string()));
                    self.token_count = self.data.count_tokens();
                }
                self.last_updated_at = Utc::now();
                true
            }
            _ => false,
        }
    }

    /// Returns the token count for this log entry.
    pub fn token_count(&self) -> usize {
        self.token_count
    }
}

impl TenonLogData {
    /// Returns the role string for this log, used in the `<chat-history role="...">` tag.
    pub fn role(&self) -> &'static str {
        match self {
            TenonLogData::User(_) => "user",
            TenonLogData::Image(_) => "user",
            TenonLogData::Assistant(_) => "assistant",
            TenonLogData::Tool(_) => "tool",
            TenonLogData::Choreo(_) => "choreo",
            TenonLogData::Question(_) => "question",
        }
    }

    /// Formats this log's content for detail display using level 3 markdown headers
    /// for categories and plain text for content.
    pub fn detail_lines(&self) -> Vec<String> {
        fn plain(text: &str) -> Vec<String> {
            text.lines().map(|l| l.to_string()).collect()
        }

        fn tool_call_section(name: &str, args: &serde_json::Value) -> Vec<String> {
            let call = serde_json::json!({
                "name": name,
                "args": args,
            });
            let call_yaml = serde_yaml::to_string(&call).unwrap_or_else(|_| args.to_string());
            let mut lines = vec!["### Tool Call".to_string(), String::new()];
            lines.extend(plain(&format_yaml_block_scalars(&call_yaml)));
            lines.push(String::new());
            lines
        }

        match self {
            TenonLogData::User(TenonUserMessage::Text(text)) => plain(text),
            TenonLogData::Image(image_log) => {
                let TenonImageLog::Tool(tool_log) = image_log;
                let mut lines = vec!["## Content".to_string(), String::new()];
                lines.extend(plain(&image_log.loaded_text()));
                lines.push(String::new());
                lines.extend(tool_call_section(
                    &tool_log.tool_call.name,
                    &tool_log.tool_call.args,
                ));
                lines
            }
            TenonLogData::Assistant(msg) => {
                let mut lines = Vec::new();
                if let Some(reasoning) = &msg.reasoning {
                    lines.push("### Reasoning".to_string());
                    lines.push(String::new());
                    lines.extend(plain(reasoning));
                    lines.push(String::new());
                }
                lines.push("### Text".to_string());
                lines.push(String::new());
                for content in &msg.content {
                    match content {
                        TenonAssistantMessageContent::Text(text) => lines.extend(plain(text)),
                    }
                }
                lines
            }
            TenonLogData::Tool(log) => {
                let mut lines = vec![
                    "### Tool".to_string(),
                    String::new(),
                    log.tool_call.name.clone(),
                ];
                lines.push(String::new());
                lines.push("### Args".to_string());
                lines.push(String::new());
                let args_yaml = serde_yaml::to_string(&log.tool_call.args)
                    .unwrap_or_else(|_| log.tool_call.args.to_string());
                lines.extend(plain(&format_yaml_block_scalars(&args_yaml)));
                lines.push(String::new());
                if !log.progress.is_empty() {
                    lines.push("### Progress".to_string());
                    lines.push(String::new());
                    lines.extend(log.progress.iter().cloned());
                    lines.push(String::new());
                }
                match &log.tool_result {
                    None => {
                        lines.push("### Result".to_string());
                        lines.push(String::new());
                        lines.push("(pending)".to_string());
                    }
                    Some(Ok(TenonToolResult::Text(text))) => {
                        lines.push("### Result".to_string());
                        lines.push(String::new());
                        lines.extend(plain(&text.text));
                    }
                    Some(Ok(TenonToolResult::Image(_))) => {
                        lines.push("### Result".to_string());
                        lines.push(String::new());
                        lines.push("[Image]".to_string());
                    }
                    Some(Err(err)) => {
                        lines.push("### Error".to_string());
                        lines.push(String::new());
                        lines.extend(plain(&err.0));
                    }
                }
                lines
            }
            TenonLogData::Choreo(log) => {
                let move_display = log
                    .r#move
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "(end)".to_string());
                let mut lines = vec![
                    "### ID".to_string(),
                    String::new(),
                    log.id.clone(),
                    String::new(),
                ];
                lines.extend(tool_call_section(
                    &log.tool_log.tool_call.name,
                    &log.tool_log.tool_call.args,
                ));
                lines.push("### Move".to_string());
                lines.push(String::new());
                lines.push(move_display);
                lines.push(String::new());
                lines.push("### Choreo Title".to_string());
                lines.push(String::new());
                lines.extend(plain(&log.content));
                if log.tool_log.tool_call.name == "navigate_choreo" {
                    if let Some(Ok(TenonToolResult::Text(text))) = &log.tool_log.tool_result {
                        let output_text = serde_yaml::from_str::<serde_yaml::Value>(&text.text)
                            .ok()
                            .and_then(|parsed| {
                                parsed
                                    .get("artifact")
                                    .and_then(|v| v.as_str())
                                    .map(String::from)
                            })
                            .unwrap_or_else(|| text.text.clone());
                        lines.push(String::new());
                        lines.push("### Artifact (Previous Move)".to_string());
                        lines.push(String::new());
                        lines.extend(plain(&output_text));
                    }
                } else if log.tool_log.tool_call.name == "end_choreo" {
                    // end_choreo carries its artifact in the call args, not the result
                    let artifact = log
                        .tool_log
                        .tool_call
                        .args
                        .get("move_artifact")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(none)");
                    lines.push(String::new());
                    lines.push("### Artifact (Final)".to_string());
                    lines.push(String::new());
                    lines.extend(plain(artifact));
                }
                lines
            }
            TenonLogData::Question(log) => {
                let mut lines =
                    tool_call_section(&log.tool_log.tool_call.name, &log.tool_log.tool_call.args);
                lines.push("### Question".to_string());
                lines.extend(plain(log.question()));
                lines.push(String::new());
                lines.push("### Answer".to_string());
                lines.push(String::new());
                lines.extend(plain(log.answer()));
                lines
            }
        }
    }

    fn count_tokens(&self) -> usize {
        match self {
            TenonLogData::User(msg) => match msg {
                TenonUserMessage::Text(text) => estimate_tokens(text),
            },
            TenonLogData::Image(image_log) => match image_log {
                // Mirrors the Tool arm: the call reaches the model, while image
                // payloads have no simple token count
                TenonImageLog::Tool(tool_log) => {
                    estimate_tokens(&tool_log.tool_call.name)
                        + estimate_tokens(&tool_log.tool_call.args.to_string())
                }
            },
            TenonLogData::Assistant(msg) => {
                // Reasoning is not counted because it's not used for sending request

                msg.content
                    .iter()
                    .map(|c| match c {
                        TenonAssistantMessageContent::Text(text) => estimate_tokens(text),
                    })
                    .sum::<usize>()
            }
            TenonLogData::Tool(log) => {
                let call_tokens = estimate_tokens(&log.tool_call.name)
                    + estimate_tokens(&log.tool_call.args.to_string());
                let result_tokens = match &log.tool_result {
                    None => 0,
                    Some(Ok(res)) => match res {
                        TenonToolResult::Text(text) => estimate_tokens(&text.text),
                        TenonToolResult::Image(_) => 0, // Images don't have simple token count
                    },
                    Some(Err(err)) => estimate_tokens(&err.0),
                };
                call_tokens + result_tokens
            }
            TenonLogData::Choreo(log) => estimate_tokens(&log.system_content()),
            TenonLogData::Question(log) => {
                estimate_tokens(log.question()) + estimate_tokens(log.answer())
            }
        }
    }
}

impl From<&TenonLog> for Vec<Message> {
    fn from(value: &TenonLog) -> Self {
        match &value.data {
            TenonLogData::User(user_message) => vec![user_message.into()],
            // Replayed as a tool call and result so the model can tell that
            // read_image was called; the display text is not sent
            TenonLogData::Image(image_log) => match image_log {
                TenonImageLog::Tool(tool_log) => tool_log.into(),
            },
            TenonLogData::Assistant(assistant_message) => {
                match Option::<Message>::from(assistant_message) {
                    Some(x) => vec![x],
                    None => vec![],
                }
            }
            TenonLogData::Tool(tool_log) => tool_log.into(),
            TenonLogData::Question(question_log) => question_log.all_messages(),
            TenonLogData::Choreo(choreo_log) => {
                vec![Message::System {
                    content: choreo_log.system_content(),
                }]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::path::TenonPath;
    use chrono::{TimeZone, Utc};

    #[test]
    fn test_last_updated_at_set_on_creation() {
        let before = Utc::now();
        let log = TenonLog::new(TenonLogData::User(TenonUserMessage::Text(
            "test".to_string(),
        )));
        let after = Utc::now();

        assert!(log.last_updated_at >= before);
        assert!(log.last_updated_at <= after);
    }

    #[test]
    fn test_log_initializers_set_properties() {
        let log = TenonLog::new(TenonLogData::User(TenonUserMessage::Text(
            "test".to_string(),
        )));
        assert!(
            !log.properties.idempotent && log.properties.important,
            "new() defaults to non-idempotent, important"
        );

        let log = TenonLog::new_with_properties(
            TenonLogData::User(TenonUserMessage::Text("test".to_string())),
            LogProperties {
                idempotent: true,
                important: false,
            },
        );
        assert!(
            log.properties.idempotent && !log.properties.important,
            "new_with_properties() honors the given properties"
        );
    }

    #[test]
    fn test_last_updated_at_defaults_to_min_when_missing() {
        let json = r#"{"token_count":5,"User":{"Text":"hello"}}"#;
        let log: TenonLog = serde_json::from_str(json).unwrap();
        assert_eq!(log.last_updated_at, Utc.timestamp_nanos(0));
        // Logs persisted before idempotent/important existed deserialize
        // with default properties
        assert!(!log.properties.idempotent);
        assert!(!log.properties.important);
    }

    #[test]
    fn test_set_tool_result_updates_last_updated_at() {
        let mut log = TenonLog::new(TenonLogData::Tool(TenonToolLog {
            tool_call: TenonToolCall {
                id: "1".into(),
                internal_call_id: "1".into(),
                item_id: None,
                name: "test".into(),
                args: serde_json::json!({}),
            },
            tool_result: None,
            progress: vec![],
        }));
        std::thread::sleep(std::time::Duration::from_millis(10));
        let before = Utc::now();
        log.set_tool_result(Some(Ok(TenonToolResult::Text(rig::agent::Text::new(
            "result",
        )))));
        let after = Utc::now();

        assert!(log.last_updated_at >= before);
        assert!(log.last_updated_at <= after);
    }

    #[test]
    fn test_tool_progress_persisted_as_joined_string() {
        let log = TenonLog::new(TenonLogData::Tool(TenonToolLog {
            tool_call: TenonToolCall {
                id: "1".into(),
                internal_call_id: "1".into(),
                item_id: None,
                name: "test".into(),
                args: serde_json::json!({}),
            },
            tool_result: None,
            progress: vec!["step 1".to_string(), "step 2".to_string()],
        }));

        let json = serde_json::to_string(&log).unwrap();
        assert!(
            json.contains(r#""progress":"step 1\nstep 2""#),
            "progress must be persisted as a single joined string, got: {json}"
        );

        let round_tripped: TenonLog = serde_json::from_str(&json).unwrap();
        let TenonLogData::Tool(tool_log) = round_tripped.data() else {
            panic!("expected tool log")
        };
        assert_eq!(
            tool_log.progress,
            vec!["step 1".to_string(), "step 2".to_string()],
            "deserialized progress should split back into lines"
        );
    }

    #[test]
    fn test_tool_progress_empty_round_trips_to_empty() {
        let log = TenonLog::new(TenonLogData::Tool(TenonToolLog {
            tool_call: TenonToolCall {
                id: "1".into(),
                internal_call_id: "1".into(),
                item_id: None,
                name: "test".into(),
                args: serde_json::json!({}),
            },
            tool_result: None,
            progress: vec![],
        }));

        let json = serde_json::to_string(&log).unwrap();
        let round_tripped: TenonLog = serde_json::from_str(&json).unwrap();
        let TenonLogData::Tool(tool_log) = round_tripped.data() else {
            panic!("expected tool log")
        };
        assert!(
            tool_log.progress.is_empty(),
            "empty progress should round-trip to empty vec"
        );
    }

    #[test]
    fn test_assistant_message_complete_defaults_false_when_field_absent() {
        let message: TenonAssistantMessage =
            serde_json::from_str("{\"reasoning\":null,\"content\":[]}").expect("deserializes");
        assert!(
            !message.complete,
            "histories saved before the complete field must still deserialize"
        );
    }

    #[test]
    fn test_append_reasoning_updates_last_updated_at() {
        let mut log = TenonLog::new(TenonLogData::Assistant(TenonAssistantMessage {
            reasoning: None,
            content: vec![],
            complete: false,
        }));
        std::thread::sleep(std::time::Duration::from_millis(10));
        let before = Utc::now();
        log.append_reasoning("thinking");
        let after = Utc::now();

        assert!(log.last_updated_at >= before);
        assert!(log.last_updated_at <= after);
    }

    #[test]
    fn test_choreo_detail_lines_extracts_artifact_from_navigate_choreo() {
        let choreo_log = TenonChoreoLog {
            id: "c-1".to_string(),
            content: "Test Choreo".to_string(),
            r#move: Some(2),
            tool_log: TenonToolLog {
                tool_call: TenonToolCall {
                    id: "call-1".to_string(),
                    internal_call_id: "call-1".to_string(),
                    item_id: None,
                    name: "navigate_choreo".to_string(),
                    args: serde_json::json!({"move": 2, "move_artifact": "scope analysis done"}),
                },
                tool_result: Some(Ok(TenonToolResult::Text(rig::agent::Text::new(
                    "output:\n  move: 2\n  artifact: scope analysis done".to_string(),
                )))),
                progress: vec![],
            },
        };

        let log = TenonLog::new(TenonLogData::Choreo(choreo_log));
        let lines = log.data().detail_lines();

        let joined = lines.join("\n");
        assert!(
            joined.contains("### Tool Call"),
            "should have Tool Call header, got: {joined}"
        );
        assert!(
            joined.contains("name: navigate_choreo")
                && joined.contains("args:\n  move: 2")
                && joined.contains("  move_artifact: scope analysis done"),
            "should print tool name and args in yaml, got: {joined}"
        );
        assert!(
            joined.contains("### Artifact (Previous Move)"),
            "should have Artifact header, got: {joined}"
        );
        assert!(
            joined.contains("scope analysis done"),
            "should extract artifact value from YAML, got: {joined}"
        );
    }

    #[test]
    fn test_choreo_detail_lines_extracts_artifact_from_end_choreo() {
        let choreo_log = TenonChoreoLog {
            id: "c-1".to_string(),
            content: "Test Choreo".to_string(),
            r#move: None,
            tool_log: TenonToolLog {
                tool_call: TenonToolCall {
                    id: "call-1".to_string(),
                    internal_call_id: "call-1".to_string(),
                    item_id: None,
                    name: "end_choreo".to_string(),
                    args: serde_json::json!({"move_artifact": "final summary of work"}),
                },
                tool_result: Some(Ok(TenonToolResult::Text(rig::agent::Text::new(
                    "choreo completed. output: final summary of work".to_string(),
                )))),
                progress: vec![],
            },
        };

        let log = TenonLog::new(TenonLogData::Choreo(choreo_log));
        let lines = log.data().detail_lines();

        let joined = lines.join("\n");
        assert!(
            joined.contains("### Artifact (Final)"),
            "should have Artifact (Final) header, got: {joined}"
        );
        assert!(
            joined.contains("final summary of work"),
            "should extract move_artifact value from args, got: {joined}"
        );
    }

    fn image_tool_log(filepath: &str, tool_result: TenonToolResult) -> TenonToolLog {
        TenonToolLog {
            tool_call: TenonToolCall {
                id: "call-1".to_string(),
                internal_call_id: "call-1".to_string(),
                item_id: None,
                name: "read_image".to_string(),
                args: serde_json::json!({ "filepath": filepath }),
            },
            // convert_log only runs after set_tool_result, so an image log
            // always carries a result
            tool_result: Some(Ok(tool_result)),
            progress: vec![],
        }
    }

    fn choreo_tool_log(name: &str, args: serde_json::Value, result_text: &str) -> TenonToolLog {
        TenonToolLog {
            tool_call: TenonToolCall {
                id: "call-1".to_string(),
                internal_call_id: "call-1".to_string(),
                item_id: None,
                name: name.to_string(),
                args,
            },
            tool_result: Some(Ok(TenonToolResult::Text(rig::agent::Text::new(
                result_text.to_string(),
            )))),
            progress: vec![],
        }
    }

    #[test]
    fn test_errored_choreo_tool_returns_messages() {
        // Errored choreo results enter LLM history like any other tool error.
        // Successful choreo ToolLogs are transient: TenonTool::call converts them
        // into Choreo logs before the engine ever sees them.
        for name in ["use_choreo", "navigate_choreo", "end_choreo"] {
            let mut tool_log = choreo_tool_log(name, serde_json::json!({}), "");
            tool_log.tool_result = Some(Err(TenonToolError(
                "ToolCallError: Invalid navigation from move 1 to move 5".to_string(),
            )));
            let log = TenonLog::new(TenonLogData::Tool(tool_log));
            let messages = Vec::<Message>::from(&log);
            assert!(
                !messages.is_empty(),
                "errored {name} should emit history messages"
            );
        }
    }

    #[test]
    fn test_errored_choreo_tool_counts_tokens() {
        let mut tool_log = choreo_tool_log("navigate_choreo", serde_json::json!({"move": 5}), "");
        tool_log.tool_result = Some(Err(TenonToolError(
            "ToolCallError: Invalid navigation from move 1 to move 5".to_string(),
        )));
        let log = TenonLog::new(TenonLogData::Tool(tool_log));
        assert!(
            log.token_count > 0,
            "errored choreo tool log should count tokens like any tool log"
        );
    }

    #[test]
    fn test_other_tools_still_return_messages() {
        let log = TenonLog::new(TenonLogData::Tool(choreo_tool_log(
            "read_file",
            serde_json::json!({"filepath": "./src/lib.rs"}),
            "file contents",
        )));
        let messages = Vec::<Message>::from(&log);
        assert!(
            !messages.is_empty(),
            "read_file should emit history messages"
        );
    }

    #[test]
    fn test_refresh_recalculates_token_count_and_timestamp() {
        let mut log = TenonLog::new(TenonLogData::Tool(choreo_tool_log(
            "read_file",
            serde_json::json!({"filepath": "./src/lib.rs"}),
            "",
        )));
        let before = log.last_updated_at;
        if let TenonLogData::Tool(tool_log) = &mut log.data {
            tool_log.tool_result = Some(Ok(TenonToolResult::Text(rig::agent::Text::new(
                "file contents".to_string(),
            ))));
        }
        log.refresh();

        let expected = TenonLog::new(TenonLogData::Tool(choreo_tool_log(
            "read_file",
            serde_json::json!({"filepath": "./src/lib.rs"}),
            "file contents",
        )));
        assert_eq!(log.token_count, expected.token_count);
        assert_ne!(log.last_updated_at, before);
    }

    fn question_tool_log(question: &str, answer: &str) -> TenonToolLog {
        TenonToolLog {
            tool_call: TenonToolCall {
                id: "call-1".to_string(),
                internal_call_id: "call-1".to_string(),
                item_id: None,
                name: "ask_question".to_string(),
                args: serde_json::json!({ "question": question }),
            },
            tool_result: Some(Ok(TenonToolResult::Text(rig::agent::Text::new(
                answer.to_string(),
            )))),
            progress: vec![],
        }
    }

    #[test]
    fn test_question_log_converts_to_assistant_and_user_messages() {
        let question_log = TenonQuestionLog {
            tool_log: question_tool_log("Which module owns truncation?", "window.rs"),
        };

        // Question-only conversion: used when the answer doubles as the prompt
        let messages = question_log.question_message();
        assert_eq!(
            messages.len(),
            1,
            "question-only conversion emits one message"
        );
        match &messages[0] {
            Message::Assistant(msg) => {
                let content = format!("{:?}", msg.content);
                assert!(
                    content.contains("Which module owns truncation?"),
                    "message should carry the question, got {content}"
                );
            }
            other => panic!("expected Assistant message, got {other:?}"),
        }

        let log = TenonLog::new(TenonLogData::Question(question_log));

        let messages = Vec::<Message>::from(&log);
        assert_eq!(messages.len(), 2, "question log emits two messages");
        match &messages[0] {
            Message::Assistant(msg) => {
                let content = format!("{:?}", msg.content);
                assert!(
                    content.contains("Which module owns truncation?"),
                    "first message should carry the question, got {content}"
                );
            }
            other => panic!("expected Assistant message, got {other:?}"),
        }
        match &messages[1] {
            Message::User { content } => {
                let content = format!("{:?}", content);
                assert!(
                    content.contains("window.rs"),
                    "second message should carry the answer, got {content}"
                );
            }
            other => panic!("expected User message, got {other:?}"),
        }

        // Externally tagged serialization round-trips the new variant
        let json = serde_json::to_string(&log).unwrap();
        let round_tripped: TenonLog = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            round_tripped.data(),
            TenonLogData::Question(q) if q.question() == "Which module owns truncation?"
        ));
    }

    #[test]
    fn test_choreo_log_system_content_includes_non_empty_artifact() {
        let log_with_artifact = TenonChoreoLog {
            id: "c-1".to_string(),
            content: "Test Choreo".to_string(),
            r#move: Some(2),
            tool_log: choreo_tool_log(
                "navigate_choreo",
                serde_json::json!({"move": 2}),
                "artifact: scope analysis done",
            ),
        };
        let content = log_with_artifact.system_content();
        assert!(
            content.contains("passed from the previous step"),
            "non-empty artifact must be replayed, got:\n{content}"
        );
        assert!(
            content.contains("scope analysis done"),
            "artifact text must be replayed, got:\n{content}"
        );

        let log_no_artifact = TenonChoreoLog {
            id: "c-1".to_string(),
            content: "Test Choreo".to_string(),
            r#move: Some(2),
            tool_log: choreo_tool_log("navigate_choreo", serde_json::json!({"move": 2}), "move: 2"),
        };
        let content = log_no_artifact.system_content();
        assert!(
            !content.contains("passed from the previous step"),
            "no artifact must not replay the block, got:\n{content}"
        );
    }

    #[test]
    fn test_choreo_log_converts_to_system_context() {
        let choreo_log = TenonChoreoLog {
            id: "c-1".to_string(),
            content: "Test Choreo".to_string(),
            r#move: Some(2),
            tool_log: choreo_tool_log(
                "navigate_choreo",
                serde_json::json!({"move": 2}),
                "artifact: scope analysis done",
            ),
        };
        let log = TenonLog::new(TenonLogData::Choreo(choreo_log));
        let messages = Vec::<Message>::from(&log);

        assert_eq!(messages.len(), 1, "expected single system message");
        let _ = match &messages[0] {
            Message::System { content } => content,
            other => panic!("expected System message, got {other:?}"),
        };
    }

    #[test]
    fn test_choreo_log_deserializes_choreo_json() {
        let json = r#"{"token_count":5,"Choreo":{"id":"c-1","content":"Test Choreo","move":2,"tool_log":{"tool_call":{"id":"1","internal_call_id":"1","name":"navigate_choreo","args":{}},"tool_result":null}}}"#;
        let log: TenonLog = serde_json::from_str(json).unwrap();
        assert!(matches!(log.data(), TenonLogData::Choreo(c) if c.r#move == Some(2)));
    }

    #[test]
    fn test_image_log_converts_to_tool_call_and_result_with_image() {
        // 1x1 PNG
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let dir = std::env::temp_dir().join("tenon_test_image_log");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pixel.png");
        std::fs::write(&path, png).unwrap();
        let image =
            crate::utils::load_image_file(TenonPath::with_cwd(path.to_str().unwrap())).unwrap();
        // The file is removed before conversion: history conversion must use
        // the in-memory image from the tool result, not re-read the file.
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).ok();

        let tool_log = image_tool_log(path.to_str().unwrap(), TenonToolResult::Image(image));
        let log = TenonLog::new(TenonLogData::Image(TenonImageLog::Tool(tool_log)));
        let messages = Vec::<Message>::from(&log);
        assert_eq!(
            messages.len(),
            2,
            "image log must replay the tool call and its result, got {messages:?}"
        );

        let call_id = match &messages[0] {
            Message::Assistant(msg) => match msg.content.as_slice() {
                [AssistantContent::ToolCall(call)] => {
                    assert_eq!(call.function.name, "read_image");
                    assert_eq!(
                        call.function
                            .arguments
                            .get("filepath")
                            .and_then(|v| v.as_str()),
                        Some(path.to_str().unwrap())
                    );
                    call.id.clone()
                }
                other => panic!("expected a single tool call, got {other:?}"),
            },
            other => panic!("expected Assistant message, got {other:?}"),
        };

        match &messages[1] {
            Message::User { content } => match content.as_slice() {
                [UserContent::ToolResult(result)] => {
                    assert_eq!(result.call, call_id);
                    assert_eq!(result.name, "read_image");
                    assert!(
                        matches!(result.content.as_slice(), [ToolResultContent::Image(_)]),
                        "expected the image in the tool result, got {:?}",
                        result.content
                    );
                }
                other => panic!("expected a single tool result, got {other:?}"),
            },
            other => panic!("expected User message, got {other:?}"),
        }

        // The display-only "image loaded" line must not reach the model: seeing it
        // as plain user text makes the model think read_image was never called
        assert!(
            !format!("{messages:?}").contains("image loaded"),
            "display text leaked into history: {messages:?}"
        );

        std::fs::remove_file(&path).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn test_image_detail_lines_shows_tool_call() {
        let log = TenonLog::new(TenonLogData::Image(TenonImageLog::Tool(image_tool_log(
            "./img/diagram.png",
            TenonToolResult::Text(rig::agent::Text::default()),
        ))));
        let lines = log.data().detail_lines();

        let joined = lines.join("\n");
        assert!(
            joined.contains("## Content"),
            "should have Content header, got: {joined}"
        );
        assert!(
            joined.contains("image loaded: ./img/diagram.png"),
            "should still show the loaded text, got: {joined}"
        );
        assert!(
            joined.contains("### Tool Call"),
            "should have Tool Call header, got: {joined}"
        );
        assert!(
            joined.contains("name: read_image")
                && joined.contains("args:\n  filepath: ./img/diagram.png"),
            "should print tool name and args in yaml, got: {joined}"
        );
        let content_pos = joined.find("## Content").unwrap();
        let tool_call_pos = joined.find("### Tool Call").unwrap();
        assert!(
            content_pos < tool_call_pos,
            "Content section should come before Tool Call, got: {joined}"
        );
    }

    #[test]
    fn test_question_detail_lines_shows_tool_call() {
        let log = TenonLog::new(TenonLogData::Question(TenonQuestionLog {
            tool_log: question_tool_log("Which module owns truncation?", "window.rs"),
        }));
        let lines = log.data().detail_lines();

        let joined = lines.join("\n");
        assert!(
            joined.contains("### Tool Call"),
            "should have Tool Call header, got: {joined}"
        );
        assert!(
            joined.contains("name: ask_question")
                && joined.contains("args:\n  question: Which module owns truncation?"),
            "should print tool name and args in yaml, got: {joined}"
        );
        assert!(
            joined.contains("### Question"),
            "should still show the question, got: {joined}"
        );
        assert!(
            joined.contains("### Answer"),
            "should still show the answer, got: {joined}"
        );
    }

    #[test]
    fn test_to_embeddable_text() {
        // User text
        let log = TenonLog::new(TenonLogData::User(TenonUserMessage::Text(
            "hello".to_string(),
        )));
        assert_eq!(log.to_embeddable_text(), "hello");

        // Image
        let log = TenonLog::new(TenonLogData::Image(TenonImageLog::Tool(image_tool_log(
            "./img/diagram.png",
            TenonToolResult::Text(rig::agent::Text::default()),
        ))));
        assert_eq!(log.to_embeddable_text(), "./img/diagram.png");

        // Assistant text
        let log = TenonLog::new(TenonLogData::Assistant(TenonAssistantMessage {
            reasoning: None,
            content: vec![TenonAssistantMessageContent::Text("reply".to_string())],
            complete: false,
        }));
        assert_eq!(log.to_embeddable_text(), "reply");

        // Choreo returns its id
        let log = TenonLog::new(TenonLogData::Choreo(TenonChoreoLog::new(
            "c-1",
            "Test Choreo",
            Some(2),
            TenonToolLog::default(),
        )));
        assert_eq!(log.to_embeddable_text(), "c-1");
    }
}
