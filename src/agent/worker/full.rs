use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use rig::tool::{DynamicTool, ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;

use crate::agent::engine::AgenticStreamEngine;
use crate::agent::engine::agentic::ContinueSignal;
use crate::chat::ChatLogHandler;
use crate::chat::log::window::LogWindow;
use crate::tools::{TenonTool, ToolCore, ToolCoreCall};
use crate::{chat::choreo::Choreo, clients::SelectedModel, directive::Directive};

#[derive(Debug, Clone)]
pub struct TenonAgent {
    pub model: SelectedModel,
    pub directive: Vec<Directive>,
    pub tool_names: Vec<String>,
    pub choreos: Vec<Arc<Choreo>>,
    pub project_skills: bool,
}

impl TenonAgent {
    pub fn new(
        model: SelectedModel,
        directive: Vec<Directive>,
        tools: &[impl AsRef<str>],
        choreos: Vec<Arc<Choreo>>,
        project_skills: bool,
    ) -> Self {
        Self {
            model,
            directive,
            tool_names: tools.iter().map(|t| t.as_ref().to_string()).collect(),
            choreos,
            project_skills,
        }
    }
}

/// Result of a goal-oriented task execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalResult {
    /// The agent found and submitted an answer.
    Answer(String),
    /// The agent could not find an answer. Contains an explanation if provided.
    NoAnswer(Option<String>),
}

#[derive(Deserialize)]
struct AnswerToolArgs {
    prompt: String,
    is_answer: bool,
}

/// Tool that lets the goal-oriented agent signal task completion.
/// Writes the result to shared state checked by the agent's loop after each round.
#[derive(Clone)]
struct AnswerTool {
    result: Arc<RwLock<Option<GoalResult>>>,
}

impl ToolCore for AnswerTool {
    fn name(&self) -> String {
        "submit_answer".to_string()
    }
    type Error = ToolExecutionError;
    type Args = AnswerToolArgs;
    type Output = String;
    type Call = AnswerToolCall;

    fn description(&self) -> String {
        "Submit your final answer or indicate no answer was found. \
         Call this when you have completed the task."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "The answer or explanation"
                },
                "is_answer": {
                    "type": "boolean",
                    "description": "true if this is the answer, false if no answer was found"
                }
            },
            "required": ["prompt", "is_answer"]
        })
    }

    fn properties(&self, _args: &AnswerToolArgs) -> crate::chat::log::LogProperties {
        crate::chat::log::LogProperties {
            idempotent: false,
            important: false,
        }
    }

    async fn init_call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Call, Self::Error> {
        Ok(AnswerToolCall {
            result: Arc::clone(&self.result),
            args,
        })
    }
}

pub struct AnswerToolCall {
    result: Arc<RwLock<Option<GoalResult>>>,
    args: AnswerToolArgs,
}

impl ToolCoreCall for AnswerToolCall {
    type Output = String;
    type Error = ToolExecutionError;

    async fn result(self, context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        let result = if self.args.is_answer {
            GoalResult::Answer(self.args.prompt.clone())
        } else if !self.args.prompt.is_empty() {
            GoalResult::NoAnswer(Some(self.args.prompt))
        } else {
            GoalResult::NoAnswer(None)
        };

        if let Ok(mut guard) = self.result.write() {
            *guard = Some(result);
        }

        // Without this signal the engine continues the run after the tool
        // result, and a later submission would overwrite the stored answer.
        if let Some(signal) = context.scope::<ContinueSignal>() {
            signal.0.store(true, Ordering::Release);
        }

        Ok(json!({
            "submitted": true,
            "is_answer": self.args.is_answer,
        })
        .to_string())
    }
}

/// Autonomous agent that pursues a goal until it calls the answer tool.
/// Uses AgenticStreamEngine for history management (RAG, context truncation).
pub struct GoalOrientedWorker {
    engine: AgenticStreamEngine,
    result_slot: Arc<RwLock<Option<GoalResult>>>,
    rounds: usize,
    overtime_rounds: usize,
    max_turns: usize,
}

impl GoalOrientedWorker {
    pub fn new(
        model: SelectedModel,
        directive: Vec<Directive>,
        tools: Vec<DynamicTool>,
        log_handler: ChatLogHandler,
    ) -> Self {
        let result_slot: Arc<RwLock<Option<GoalResult>>> = Arc::new(RwLock::new(None));

        let mut engine = AgenticStreamEngine::with_log_handler(
            model,
            directive,
            tools,
            vec![],
            ToolContext::new(),
            log_handler,
        );
        engine.system_tools.push(
            TenonTool::new(
                AnswerTool {
                    result: Arc::clone(&result_slot),
                },
                engine.log_handler.log_window.clone(),
            )
            .into(),
        );

        Self {
            engine,
            result_slot,
            rounds: 5,
            overtime_rounds: 3,
            max_turns: 5,
        }
    }

    /// The worker's log window, exposing its activity (tool calls, assistant
    /// messages) for live observation while a task runs.
    pub fn log_window(&self) -> Arc<RwLock<LogWindow>> {
        self.engine.log_handler.log_window.clone()
    }

    #[allow(unused)]
    pub fn rounds(mut self, rounds: usize) -> Self {
        self.rounds = rounds;
        self
    }

    #[allow(unused)]
    pub fn overtime_rounds(mut self, overtime_rounds: usize) -> Self {
        self.overtime_rounds = overtime_rounds;
        self
    }

    #[allow(unused)]
    pub fn max_turns(mut self, max_turns: usize) -> Self {
        self.max_turns = max_turns;
        self
    }

    /// Runs the task through normal rounds then overtime rounds until the
    /// answer tool is called or all rounds are exhausted.
    pub async fn perform_task(&mut self, task: &str) -> GoalResult {
        if let Ok(mut guard) = self.result_slot.write() {
            *guard = None;
        }

        let task_with_instruction = format!(
            "{task}\n\n\
             Once you have the answer, submit it using the `submit_answer` tool \
             with `is_answer` set to true."
        );

        let cancel_token = AtomicBool::new(false);

        for _ in 0..self.rounds {
            self.engine
                .process_turn(
                    task_with_instruction.clone(),
                    &cancel_token,
                    |_| {},
                    self.max_turns,
                )
                .await;

            if let Some(result) = self.result_slot.read().ok().and_then(|g| g.clone()) {
                return result;
            }
        }

        let overtime_prompt = format!(
            "{task}\n\n\
             Time is up. Do not call any tool other than `submit_answer`. \
             Call `submit_answer` now: with `is_answer` set to true and the best answer \
             you found so far, or with `is_answer` set to false and an explanation \
             of why there is no answer."
        );

        for _ in 0..self.overtime_rounds {
            self.engine
                .process_turn(
                    overtime_prompt.clone(),
                    &cancel_token,
                    |_| {},
                    self.max_turns,
                )
                .await;

            if let Some(result) = self.result_slot.read().ok().and_then(|g| g.clone()) {
                return result;
            }
        }

        GoalResult::NoAnswer(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_answer_tool_is_answer_true() {
        let result_slot = Arc::new(RwLock::new(None));
        let tool = AnswerTool {
            result: Arc::clone(&result_slot),
        };
        let mut context = ToolContext::new();

        let call = tool
            .init_call(
                &mut context,
                AnswerToolArgs {
                    prompt: "The answer is 42".to_string(),
                    is_answer: true,
                },
            )
            .await
            .unwrap();
        let output = call.result(&mut context).await.unwrap();

        assert_eq!(
            output,
            json!({
                "submitted": true,
                "is_answer": true,
            })
            .to_string()
        );
        let result = result_slot.read().unwrap().clone().unwrap();
        assert_eq!(result, GoalResult::Answer("The answer is 42".to_string()));
    }

    #[tokio::test]
    async fn test_answer_tool_is_answer_false_with_prompt() {
        let result_slot = Arc::new(RwLock::new(None));
        let tool = AnswerTool {
            result: Arc::clone(&result_slot),
        };
        let mut context = ToolContext::new();

        let call = tool
            .init_call(
                &mut context,
                AnswerToolArgs {
                    prompt: "Could not find the answer".to_string(),
                    is_answer: false,
                },
            )
            .await
            .unwrap();
        let output = call.result(&mut context).await.unwrap();

        assert_eq!(
            output,
            json!({
                "submitted": true,
                "is_answer": false,
            })
            .to_string()
        );
        let result = result_slot.read().unwrap().clone().unwrap();
        assert_eq!(
            result,
            GoalResult::NoAnswer(Some("Could not find the answer".to_string()))
        );
    }

    #[tokio::test]
    async fn test_answer_tool_is_answer_false_empty_prompt() {
        let result_slot = Arc::new(RwLock::new(None));
        let tool = AnswerTool {
            result: Arc::clone(&result_slot),
        };
        let mut context = ToolContext::new();

        let call = tool
            .init_call(
                &mut context,
                AnswerToolArgs {
                    prompt: "".to_string(),
                    is_answer: false,
                },
            )
            .await
            .unwrap();
        let output = call.result(&mut context).await.unwrap();

        assert_eq!(
            output,
            json!({
                "submitted": true,
                "is_answer": false,
            })
            .to_string()
        );
        let result = result_slot.read().unwrap().clone().unwrap();
        assert_eq!(result, GoalResult::NoAnswer(None));
    }
}
