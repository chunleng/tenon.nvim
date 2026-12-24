use crate::chat::TenonAgent;
use crate::chat::choreo::{Choreo, GotoMove, Instruction, Move, MoveGotoInstruction};
use crate::chat::log::window::LogWindow;
use crate::directive::{DirectiveBody, DirectiveSource};
use crate::tools::{
    McpClient, ToolCore, ToolCoreCall, UnmatchedReason, lookup_mcp_tools, select_tools,
};

use rig::tool::{ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;
use std::sync::{Arc, RwLock};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewAgentArgs {
    pub agent_name: String,
}

/// Reports the configuration of a configured agent. Read-only.
pub struct ViewAgent;

pub struct ViewAgentCall {
    agent_name: String,
    agent: TenonAgent,
}

impl ToolCore for ViewAgent {
    fn name(&self) -> String {
        "view_agent".to_string()
    }
    type Error = ToolExecutionError;
    type Args = ViewAgentArgs;
    type Output = String;
    type Call = ViewAgentCall;

    fn description(&self) -> String {
        "Show the configuration of a configured agent as one YAML document: its \
         project-skills flag, every directive configured for it with its condition and \
         full content, every choreo configured for it with each move's instruction and \
         goto rules, and every tool its tool selectors resolve to with its description \
         and parameter schema."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "agent_name": {
                    "type": "string",
                    "description": "Name of the agent to view"
                }
            },
            "required": ["agent_name"]
        })
    }

    /// Read-only, no side effects
    fn properties(&self, _args: &ViewAgentArgs) -> crate::chat::log::LogProperties {
        crate::chat::log::LogProperties {
            idempotent: true,
            important: false,
        }
    }

    async fn init_call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Call, Self::Error> {
        let config = crate::get_application_config();
        let agent = config
            .agents
            .get(&args.agent_name)
            .cloned()
            .ok_or_else(|| {
                let mut names: Vec<&str> = config.agents.keys().map(String::as_str).collect();
                names.sort_unstable();
                ToolExecutionError::invalid_args(format!(
                    "Agent '{}' is not configured. Configured agents: {}",
                    args.agent_name,
                    names.join(", ")
                ))
            })?;
        Ok(ViewAgentCall {
            agent_name: args.agent_name,
            agent,
        })
    }
}

impl ToolCoreCall for ViewAgentCall {
    type Output = String;
    type Error = ToolExecutionError;

    async fn result(self, _context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        Ok(render_report(
            &self.agent_name,
            &self.agent,
            lookup_mcp_tools(),
        ))
    }
}

fn render_report(
    agent_name: &str,
    agent: &TenonAgent,
    mcp_tools: Result<Vec<McpClient>, String>,
) -> String {
    let directives: Vec<serde_json::Value> = agent
        .directive
        .iter()
        .flat_map(|directive| {
            render_source_entries(&directive.source, directive.condition.as_deref())
        })
        .collect();
    let choreos: Vec<serde_json::Value> = agent
        .choreos
        .iter()
        .map(|choreo| render_choreo(choreo))
        .collect();
    let report = json!({
        "agent": agent_name,
        "project_skills": agent.project_skills,
        "directives": directives,
        "choreos": choreos,
        "tools": render_tools(&agent.tool_names, mcp_tools),
    });
    serde_yaml::to_string(&report).expect("report should serialize to YAML")
}

/// The agent's tools as the chat engine registers them, then the selectors
/// that resolve to no tool.
fn render_tools(
    tool_names: &[String],
    mcp_tools: Result<Vec<McpClient>, String>,
) -> Vec<serde_json::Value> {
    if tool_names.is_empty() {
        return vec![];
    }
    // Resolving builds the registered tool definitions, each of which carries
    // a log window. No tool is called here, so the window stays empty.
    let log_window = Arc::new(RwLock::new(LogWindow { logs: vec![] }));
    let selection = select_tools(tool_names, mcp_tools, log_window);
    let mut tools: Vec<serde_json::Value> = vec![];
    for tool in selection.tools {
        let definition = tool.definition();
        tools.push(json!({
            "name": definition.name,
            "description": definition.description,
            "parameters": definition.parameters,
        }));
    }
    tools.extend(selection.unmatched.iter().map(|unmatched| {
        json!({
            "selector": unmatched.selector,
            "note": unmatched_note(&unmatched.reason),
        })
    }));
    tools
}

fn unmatched_note(reason: &UnmatchedReason) -> String {
    match reason {
        UnmatchedReason::NoMatch => "No configured tool matches this selector.".to_string(),
        UnmatchedReason::McpLookupFailed(error) => {
            format!("MCP tools could not be resolved: {error}")
        }
    }
}

fn render_choreo(choreo: &Choreo) -> serde_json::Value {
    let total = choreo.moves.len();
    let moves: Vec<serde_json::Value> = choreo
        .moves
        .iter()
        .enumerate()
        .map(|(index, choreo_move)| render_move(index + 1, total, choreo_move))
        .collect();
    json!({
        "id": choreo.id,
        "title": choreo.title,
        "description": choreo.description,
        "moves": moves,
    })
}

fn render_move(number: usize, total: usize, choreo_move: &Move) -> serde_json::Value {
    let mut item = json!({ "title": choreo_move.title });
    set_instruction_outcome(&mut item, &choreo_move.instruction);
    item["goto_rules"] = render_goto_rules(number, total, &choreo_move.goto_instructions);
    item
}

/// Sets `instruction` to the resolved body, or the `status` or `error` that
/// explains why no instruction applies.
pub(crate) fn set_instruction_outcome(item: &mut serde_json::Value, instruction: &Instruction) {
    match instruction.resolve() {
        Ok(text) if text.trim().is_empty() => {
            item["status"] = json!("empty, not applied");
        }
        Ok(text) => item["instruction"] = json!(text),
        Err(error) => item["error"] = json!(format!("{error:#}")),
    }
}

pub(crate) fn render_goto_rules(
    number: usize,
    total: usize,
    rules: &[MoveGotoInstruction],
) -> serde_json::Value {
    json!(
        rules
            .iter()
            .map(|rule| render_goto_rule(rule, number, total))
            .collect::<Vec<_>>()
    )
}

/// A target past the last move ends the choreo, as the engine's choreo prompt
/// resolves it.
fn render_goto_rule(rule: &MoveGotoInstruction, number: usize, total: usize) -> serde_json::Value {
    let mut item = json!({
        "condition": rule.condition.as_deref().unwrap_or("any"),
    });
    let target = match rule.to.resolve_move_index(number) {
        None => "end choreo".to_string(),
        Some(target) if target > total => "end choreo".to_string(),
        Some(_) if matches!(rule.to, GotoMove::Next) => "next move".to_string(),
        Some(target) => format!("move {target}"),
    };
    item["to"] = json!(target);
    if let Some(memory) = &rule.output_to_choreo_memory {
        item["memory"] = json!(memory);
    }
    item
}

/// One entry per resolved piece, each carrying `condition` when given, or a
/// single entry carrying the error when the source could not be resolved as
/// a whole.
pub(crate) fn render_source_entries(
    source: &DirectiveSource,
    condition: Option<&str>,
) -> Vec<serde_json::Value> {
    let set_condition = |item: &mut serde_json::Value| {
        if let Some(condition) = condition {
            item["condition"] = json!(condition);
        }
    };
    match source.resolve_entries() {
        Ok(entries) => entries
            .iter()
            .map(|entry| {
                let mut item = json!({ "id": entry.id });
                set_condition(&mut item);
                match &entry.body {
                    DirectiveBody::Content(body) => item["body"] = json!(body),
                    DirectiveBody::Missing => item["status"] = json!("missing, not applied"),
                    DirectiveBody::Empty => item["status"] = json!("empty, not applied"),
                }
                item
            })
            .collect(),
        Err(error) => {
            let mut item = json!({ "id": label(source) });
            set_condition(&mut item);
            item["error"] = json!(format!("{error:#}"));
            vec![item]
        }
    }
}

/// The preset id, or the configured paths, of a directive.
fn label(source: &DirectiveSource) -> String {
    match source {
        DirectiveSource::Preset { id, .. } => id.clone(),
        DirectiveSource::File { paths } => paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::log::LogProperties;
    use crate::clients::SelectedModel;
    use crate::config::TenonConfig;
    use crate::directive::{Directive, DirectiveSource, PresetContent};
    use crate::tools::{EditFile, ReadFile, resolve_tools, tool_display_summary};
    use crate::utils::markdown::TenonMarkdown;
    use std::path::PathBuf;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("tenon-view-agent-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text_preset(id: &str, condition: Option<&str>, value: &str) -> Directive {
        Directive {
            condition: condition.map(str::to_string),
            source: DirectiveSource::Preset {
                id: id.into(),
                content: PresetContent::Text(value.into()),
            },
        }
    }

    fn file_preset(id: &str, condition: Option<&str>, path: PathBuf) -> Directive {
        Directive {
            condition: condition.map(str::to_string),
            source: DirectiveSource::Preset {
                id: id.into(),
                content: PresetContent::File(path),
            },
        }
    }

    /// An agent whose directives cover every outcome the report distinguishes.
    fn add_configured_agent(config: &mut TenonConfig, work: &Workspace) {
        let model = SelectedModel::select("default", &config.models["default"]);
        let agents_md = work.write(
            "AGENTS.md",
            "---\ntitle: Project\n---\n# Project <!-- internal --> rules\n\n```sh\nmake build\n```\n",
        );
        let missing_relative = format!("./tenon_view_agent_missing_{}.md", std::process::id());
        let empty = work.write("empty.md", "<!-- only a comment -->\n");
        let preset_file = work.write("preset.md", "preset content\n");
        let invalid = work.write("invalid.md", "---\ntitle: [broken\n---\nBody\n");
        config.agents.insert(
            "configured".into(),
            TenonAgent::new(
                model,
                vec![
                    Directive {
                        condition: None,
                        source: DirectiveSource::File {
                            paths: vec![
                                agents_md.clone(),
                                PathBuf::from(missing_relative.clone()),
                                empty.clone(),
                            ],
                        },
                    },
                    text_preset(
                        "House Rules",
                        Some("when coding"),
                        "---\ntitle: Internal\n---\n## House <!-- draft -->rules\n\n1. Be kind.\n\n````\nfour\n````\n",
                    ),
                    file_preset("Preset From File", None, preset_file.clone()),
                    file_preset(
                        "Broken Preset",
                        Some("when testing"),
                        work.0.join("nonexistent.md"),
                    ),
                    Directive {
                        condition: None,
                        source: DirectiveSource::File {
                            paths: vec![invalid.clone()],
                        },
                    },
                    text_preset("Empty Preset", None, "<!-- nothing -->\n"),
                    text_preset("Last Preset", None, "still listed\n"),
                ],
                &[] as &[&str],
                vec![],
                true,
            ),
        );
    }

    async fn view(agent_name: &str) -> String {
        let mut context = ToolContext::new();
        ViewAgent
            .init_call(
                &mut context,
                ViewAgentArgs {
                    agent_name: agent_name.into(),
                },
            )
            .await
            .expect("agent lookup should succeed")
            .result(&mut context)
            .await
            .expect("report should render")
    }

    #[tokio::test]
    async fn report_lists_flag_and_every_directive_entry_in_configured_order() {
        let work = Workspace::new();
        let mut config = TenonConfig::default();
        add_configured_agent(&mut config, &work);
        let before = format!("{:?}", config.agents);
        let _config = crate::ConfigOverride::set(config);

        let agents_md = work.0.join("AGENTS.md");
        let missing_relative = format!("./tenon_view_agent_missing_{}.md", std::process::id());
        let empty = work.0.join("empty.md");
        let invalid = work.0.join("invalid.md");
        let parse_error = format!("{:#}", TenonMarkdown::parse_file(&invalid).unwrap_err());
        let expected = json!({
            "agent": "configured",
            "project_skills": true,
            "directives": [
                {
                    "id": agents_md.display().to_string(),
                    "body": "# Project rules\n\n```sh\nmake build\n```\n",
                },
                {
                    "id": missing_relative,
                    "status": "missing, not applied",
                },
                {
                    "id": empty.display().to_string(),
                    "status": "empty, not applied",
                },
                {
                    "id": "House Rules",
                    "condition": "when coding",
                    "body": "## House rules\n\n1. Be kind.\n\n````\nfour\n````\n",
                },
                {
                    "id": "Preset From File",
                    "body": "preset content\n",
                },
                {
                    "id": "Broken Preset",
                    "condition": "when testing",
                    "error": format!(
                        "Preset file not found or empty: {}",
                        work.0.join("nonexistent.md").display()
                    ),
                },
                {
                    "id": invalid.display().to_string(),
                    "error": parse_error,
                },
                {
                    "id": "Empty Preset",
                    "status": "empty, not applied",
                },
                {
                    "id": "Last Preset",
                    "body": "still listed\n",
                },
            ],
            "choreos": [],
            "tools": [],
        });
        let report = view("configured").await;
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(actual, expected);
        assert_eq!(
            format!("{:?}", crate::get_application_config().agents),
            before
        );
    }

    #[tokio::test]
    async fn associate_agent_reports_flag_off_and_no_directives() {
        let mut config = TenonConfig::default();
        let model = SelectedModel::select("default", &config.models["default"]);
        config.agents.insert(
            "associate".into(),
            TenonAgent::new(model, vec![], &[] as &[&str], vec![], false),
        );
        let _config = crate::ConfigOverride::set(config);
        let report = view("associate").await;
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(
            actual,
            json!({
                "agent": "associate",
                "project_skills": false,
                "directives": [],
                "choreos": [],
                "tools": [],
            })
        );
    }

    #[tokio::test]
    async fn report_lists_every_choreo_with_its_moves_and_goto_rules() {
        let work = Workspace::new();
        let make_file = work.write("make.md", "Run:\n\n```sh\nmake build\n```\n");
        let missing = work.0.join("missing_move.md");
        let goto =
            |to: GotoMove, condition: Option<&str>, memory: Option<&str>| MoveGotoInstruction {
                to,
                condition: condition.map(str::to_string),
                output_to_choreo_memory: memory.map(str::to_string),
            };
        let choreo = |id: &str, moves: Vec<Move>| {
            Arc::new(Choreo {
                id: id.into(),
                title: format!("{id} title"),
                description: format!("{id} description"),
                moves,
            })
        };
        let mut config = TenonConfig::default();
        let model = SelectedModel::select("default", &config.models["default"]);
        config.agents.insert(
            "choreographed".into(),
            TenonAgent::new(
                model,
                vec![],
                &[] as &[&str],
                vec![
                    choreo(
                        "first",
                        vec![
                            Move {
                                title: "Start".into(),
                                instruction: Instruction::Text(
                                    "---\ntitle: Hidden\n---\nStep <!-- hidden --> body\n".into(),
                                ),
                                goto_instructions: vec![goto(GotoMove::Next, None, Some("goal"))],
                            },
                            Move {
                                title: "Check".into(),
                                instruction: Instruction::File {
                                    file: make_file.clone(),
                                },
                                goto_instructions: vec![
                                    goto(GotoMove::Move(1), Some("retry needed"), None),
                                    goto(GotoMove::EndChoreo, Some("done"), Some("result")),
                                ],
                            },
                            Move {
                                title: "Broken".into(),
                                instruction: Instruction::File {
                                    file: missing.clone(),
                                },
                                goto_instructions: vec![goto(GotoMove::Next, None, None)],
                            },
                        ],
                    ),
                    choreo(
                        "second",
                        vec![
                            Move {
                                title: "Empty".into(),
                                instruction: Instruction::Text("<!-- nothing -->\n".into()),
                                goto_instructions: vec![goto(
                                    GotoMove::Move(5),
                                    Some("out of range"),
                                    None,
                                )],
                            },
                            Move {
                                title: "Done".into(),
                                instruction: Instruction::Text("Last body\n".into()),
                                goto_instructions: vec![],
                            },
                        ],
                    ),
                ],
                false,
            ),
        );
        let _config = crate::ConfigOverride::set(config);

        let missing_error = format!(
            "failed to read Markdown file {}: No such file or directory (os error 2)",
            missing.display()
        );
        let expected = json!({
            "agent": "choreographed",
            "project_skills": false,
            "directives": [],
            "choreos": [
                {
                    "id": "first",
                    "title": "first title",
                    "description": "first description",
                    "moves": [
                        {
                            "title": "Start",
                            "instruction": "Step body\n",
                            "goto_rules": [
                                {
                                    "condition": "any",
                                    "to": "next move",
                                    "memory": "goal",
                                },
                            ],
                        },
                        {
                            "title": "Check",
                            "instruction": "Run:\n\n```sh\nmake build\n```\n",
                            "goto_rules": [
                                {
                                    "condition": "retry needed",
                                    "to": "move 1",
                                },
                                {
                                    "condition": "done",
                                    "to": "end choreo",
                                    "memory": "result",
                                },
                            ],
                        },
                        {
                            "title": "Broken",
                            "error": missing_error,
                            "goto_rules": [
                                {
                                    "condition": "any",
                                    "to": "end choreo",
                                },
                            ],
                        },
                    ],
                },
                {
                    "id": "second",
                    "title": "second title",
                    "description": "second description",
                    "moves": [
                        {
                            "title": "Empty",
                            "status": "empty, not applied",
                            "goto_rules": [
                                {
                                    "condition": "out of range",
                                    "to": "end choreo",
                                },
                            ],
                        },
                        {
                            "title": "Done",
                            "instruction": "Last body\n",
                            "goto_rules": [],
                        },
                    ],
                },
            ],
            "tools": [],
        });
        let report = view("choreographed").await;
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn report_lists_resolved_tools_as_registered_and_notes_selectors_matching_no_tool() {
        let mut config = TenonConfig::default();
        let model = SelectedModel::select("default", &config.models["default"]);
        config.agents.insert(
            "tooled".into(),
            TenonAgent::new(
                model,
                vec![],
                &["read_file", "nope", "read_file", "edit_file"] as &[&str],
                vec![],
                false,
            ),
        );
        let _config = crate::ConfigOverride::set(config);

        let expected = json!({
            "agent": "tooled",
            "project_skills": false,
            "directives": [],
            "choreos": [],
            "tools": [
                {
                    "name": "read_file",
                    "description": ReadFile::default().description(),
                    "parameters": ReadFile::default().parameters(),
                },
                {
                    "name": "edit_file",
                    "description": EditFile.description(),
                    "parameters": EditFile.parameters(),
                },
                {
                    "selector": "nope",
                    "note": "No configured tool matches this selector.",
                },
            ],
        });
        let report = view("tooled").await;
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(actual, expected);
    }

    #[test]
    fn report_expands_mcp_server_selectors_into_that_servers_tools() {
        let config = TenonConfig::default();
        let model = SelectedModel::select("default", &config.models["default"]);
        let schema = json!({"type": "object", "properties": {"city": {"type": "string"}}});
        let agent = TenonAgent::new(
            model,
            vec![],
            &["weather", "other____ping", "other"] as &[&str],
            vec![],
            false,
        );
        let _config = crate::ConfigOverride::set(config);

        let mcp_tools = Ok(vec![
            McpClient::new(
                "weather",
                "forecast",
                "Forecast for a city.",
                schema.clone(),
            ),
            McpClient::new("weather", "alerts", "Active alerts.", schema.clone()),
            McpClient::new("other", "ping", "Ping.", schema.clone()),
        ]);
        let expected = json!({
            "agent": "mcp",
            "project_skills": false,
            "directives": [],
            "choreos": [],
            "tools": [
                {
                    "name": "weather____forecast",
                    "description": "Forecast for a city.",
                    "parameters": schema.clone(),
                },
                {
                    "name": "weather____alerts",
                    "description": "Active alerts.",
                    "parameters": schema.clone(),
                },
                {
                    "name": "other____ping",
                    "description": "Ping.",
                    "parameters": schema,
                },
            ],
        });
        let report = render_report("mcp", &agent, mcp_tools);
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(actual, expected);
    }

    #[test]
    fn report_keeps_builtin_tools_and_notes_mcp_selectors_when_the_lookup_fails() {
        let config = TenonConfig::default();
        let model = SelectedModel::select("default", &config.models["default"]);
        let agent = TenonAgent::new(
            model,
            vec![],
            &["read_file", "weather", "nope"] as &[&str],
            vec![],
            false,
        );
        let _config = crate::ConfigOverride::set(config);

        let expected = json!({
            "agent": "fallback",
            "project_skills": false,
            "directives": [],
            "choreos": [],
            "tools": [
                {
                    "name": "read_file",
                    "description": ReadFile::default().description(),
                    "parameters": ReadFile::default().parameters(),
                },
                {
                    "selector": "weather",
                    "note": "MCP tools could not be resolved: hub offline",
                },
                {
                    "selector": "nope",
                    "note": "MCP tools could not be resolved: hub offline",
                },
            ],
        });
        let report = render_report("fallback", &agent, Err("hub offline".into()));
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn unknown_agent_fails_with_invalid_argument_listing_configured_agents() {
        let work = Workspace::new();
        let mut config = TenonConfig::default();
        add_configured_agent(&mut config, &work);
        let _config = crate::ConfigOverride::set(config);

        let mut context = ToolContext::new();
        let error = ViewAgent
            .init_call(
                &mut context,
                ViewAgentArgs {
                    agent_name: "nope".into(),
                },
            )
            .await
            .err()
            .expect("unknown agent should fail");
        assert_eq!(
            error.to_string(),
            "Agent 'nope' is not configured. Configured agents: configured, default"
        );
    }

    #[test]
    fn registered_tool_rejects_bad_args_and_classifies_its_log() {
        assert!(serde_json::from_value::<ViewAgentArgs>(json!({})).is_err());
        assert!(
            serde_json::from_value::<ViewAgentArgs>(json!({"agent_name": "associate", "extra": 1}))
                .is_err()
        );
        let args = ViewAgentArgs {
            agent_name: "associate".into(),
        };
        assert_eq!(
            ViewAgent.properties(&args),
            LogProperties {
                idempotent: true,
                important: false,
            }
        );
        assert_eq!(
            tool_display_summary("view_agent", &json!({"agent_name": "associate"}), None),
            Some("agent_name: associate".to_string())
        );
    }

    #[test]
    fn resolve_tools_selects_view_agent() {
        let _config = crate::ConfigOverride::set(TenonConfig::default());
        let log_window = Arc::new(RwLock::new(LogWindow { logs: vec![] }));
        let tools = resolve_tools(&["view_agent"], log_window);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name(), "view_agent");
    }
}
