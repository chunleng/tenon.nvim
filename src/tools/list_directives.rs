use std::collections::HashMap;

use anyhow::Result;
use rig::tool::{ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;

use crate::chat::TenonAgent;
use crate::chat::log::LogProperties;
use crate::directive::{Directive, DirectiveSource, PresetContent};
use crate::tools::{ToolCore, ToolCoreCall};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListDirectivesArgs {}

/// Lists every directive the loaded configuration offers.
pub struct ListDirectives;

pub struct ListDirectivesCall;

impl ToolCore for ListDirectives {
    fn name(&self) -> String {
        "list_directives".to_string()
    }
    type Error = ToolExecutionError;
    type Args = ListDirectivesArgs;
    type Output = String;
    type Call = ListDirectivesCall;

    fn description(&self) -> String {
        "List every directive the loaded configuration offers as one YAML document: each \
         system preset and each directive configured on an agent, one entry per piece of \
         content, with its id (system name or text id) or file path as configured, and \
         origin (`system`, `inline text`, `text file`, or `file`). A directive applies to a \
         session only through an attachment to the session's agent whose condition matches, \
         except `Tenon Constitution`, which Tenon injects into every agent."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({ "type": "object", "properties": {} })
    }

    fn properties(&self, _args: &ListDirectivesArgs) -> LogProperties {
        LogProperties {
            idempotent: true,
            important: false,
        }
    }

    async fn init_call(
        &self,
        _context: &mut ToolContext,
        _args: Self::Args,
    ) -> Result<Self::Call, Self::Error> {
        Ok(ListDirectivesCall)
    }
}

impl ToolCoreCall for ListDirectivesCall {
    type Output = String;
    type Error = ToolExecutionError;

    async fn result(self, _context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        Ok(render_report(&rows(&crate::get_directive_registry())))
    }
}

/// Where a directive's content comes from. The variant order is the order
/// rows sharing an id are listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    System,
    InlineText,
    TextFile,
    File,
}

impl Origin {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Origin::System => "system",
            Origin::InlineText => "inline text",
            Origin::TextFile => "text file",
            Origin::File => "file",
        }
    }
}

/// An agent carrying a directive, with the condition of that attachment.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Attachment {
    pub(crate) agent: String,
    pub(crate) condition: Option<String>,
}

/// One piece of directive content: a preset, or one configured file.
pub(crate) struct Row {
    /// The preset id, or the file path as configured.
    pub(crate) id: String,
    pub(crate) origin: Origin,
    /// Configures exactly this piece, so equal sources mean equal content.
    pub(crate) source: DirectiveSource,
    pub(crate) attachments: Vec<Attachment>,
}

/// Every system preset and every directive configured on an agent, one row
/// per piece of content, sorted by id, origin, then attachments. Rows with
/// the same origin and content merge into one row with one attachment per
/// agent.
pub(crate) fn rows(registry: &HashMap<String, Directive>) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut names: Vec<&str> = registry.keys().map(String::as_str).collect();
    names.sort_unstable();
    for name in names {
        add_directive(&mut rows, registry, &registry[name], None);
    }
    let config = crate::get_application_config();
    let mut agents: Vec<(&String, &TenonAgent)> = config.agents.iter().collect();
    agents.sort_by(|a, b| a.0.cmp(b.0));
    for (agent_name, agent) in agents {
        for directive in &agent.directive {
            let attachment = Attachment {
                agent: agent_name.clone(),
                condition: directive.condition.clone(),
            };
            add_directive(&mut rows, registry, directive, Some(attachment));
        }
    }
    for row in &mut rows {
        row.attachments.sort();
        row.attachments.dedup();
    }
    rows.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then(a.origin.cmp(&b.origin))
            .then(a.attachments.cmp(&b.attachments))
    });
    rows
}

fn add_directive(
    rows: &mut Vec<Row>,
    registry: &HashMap<String, Directive>,
    directive: &Directive,
    attachment: Option<Attachment>,
) {
    let origin = origin_of(registry, &directive.source);
    match &directive.source {
        DirectiveSource::Preset { id, .. } => add_piece(
            rows,
            id.clone(),
            origin,
            directive.source.clone(),
            attachment,
        ),
        DirectiveSource::File { paths } => {
            for path in paths {
                add_piece(
                    rows,
                    path.display().to_string(),
                    origin,
                    DirectiveSource::File {
                        paths: vec![path.clone()],
                    },
                    attachment.clone(),
                );
            }
        }
    }
}

fn add_piece(
    rows: &mut Vec<Row>,
    id: String,
    origin: Origin,
    source: DirectiveSource,
    attachment: Option<Attachment>,
) {
    let attachments: Vec<Attachment> = attachment.into_iter().collect();
    if let Some(row) = rows
        .iter_mut()
        .find(|row| row.origin == origin && row.source == source)
    {
        row.attachments.extend(attachments);
    } else {
        rows.push(Row {
            id,
            origin,
            source,
            attachments,
        });
    }
}

/// A source equal to a system preset's is `System`; otherwise the origin
/// follows the source's form.
fn origin_of(registry: &HashMap<String, Directive>, source: &DirectiveSource) -> Origin {
    if registry.values().any(|preset| &preset.source == source) {
        return Origin::System;
    }
    match source {
        DirectiveSource::Preset {
            content: PresetContent::Text(_),
            ..
        } => Origin::InlineText,
        DirectiveSource::Preset {
            content: PresetContent::File(_),
            ..
        } => Origin::TextFile,
        DirectiveSource::File { .. } => Origin::File,
    }
}

fn render_report(rows: &[Row]) -> String {
    let directives: Vec<serde_json::Value> = rows.iter().map(render_row).collect();
    serde_yaml::to_string(&json!({ "directives": directives }))
        .expect("report should serialize to YAML")
}

fn render_row(row: &Row) -> serde_json::Value {
    json!({ "id": row.id, "origin": row.origin.as_str() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::log::window::LogWindow;
    use crate::clients::SelectedModel;
    use crate::config::TenonConfig;
    use crate::tools::{resolve_tools, tool_display_summary};
    use rig::tool::ToolContext;
    use std::path::PathBuf;
    use std::sync::{Arc, RwLock};

    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("tenon-list-directives-{}", uuid::Uuid::new_v4()));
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

    fn files(condition: Option<&str>, paths: Vec<PathBuf>) -> Directive {
        Directive {
            condition: condition.map(str::to_string),
            source: DirectiveSource::File { paths },
        }
    }

    /// A directive referencing a system preset the way `type = "system"` does.
    fn system(name: &str, condition: Option<&str>) -> Directive {
        let registry = crate::get_directive_registry();
        Directive {
            condition: condition.map(str::to_string),
            source: registry[name].source.clone(),
        }
    }

    /// Adds an agent carrying the given directives.
    fn add_agent(config: &mut TenonConfig, name: &str, directives: Vec<Directive>) {
        let model = SelectedModel::select("default", &config.models["default"]);
        config.agents.insert(
            name.into(),
            TenonAgent::new(model, directives, &[] as &[&str], vec![], false),
        );
    }

    async fn list() -> Vec<serde_json::Value> {
        let mut context = ToolContext::new();
        let report = ListDirectives
            .init_call(&mut context, ListDirectivesArgs {})
            .await
            .unwrap()
            .result(&mut context)
            .await
            .unwrap();
        let report: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        report["directives"]
            .as_array()
            .cloned()
            .expect("report lists directives")
    }

    #[tokio::test]
    async fn report_lists_every_preset_and_configured_piece_with_origin() {
        let work = Workspace::new();
        let good = work.write(
            "good.md",
            "---\ntitle: Internal\n---\nGood <!-- hidden --> body\n",
        );
        let empty = work.write("empty.md", "<!-- only a comment -->\n");
        let invalid = work.write("invalid.md", "---\ntitle: [broken\n---\nBody\n");
        let missing = work.0.join("missing.md");
        let notes = work.write("notes.md", "Notes\n");
        let house_rules =
            "---\ntitle: Internal\n---\n## House <!-- draft -->rules\n\n1. Be kind.\n";
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "zeta",
            vec![
                system("YAGNI Attitude", None),
                text_preset("House Rules", None, house_rules),
                file_preset("Notes From File", None, notes.clone()),
                file_preset("Broken From File", None, missing.clone()),
                files(
                    None,
                    vec![
                        good.clone(),
                        missing.clone(),
                        empty.clone(),
                        invalid.clone(),
                    ],
                ),
                // The same path twice on one agent: one attachment.
                files(None, vec![good.clone()]),
            ],
        );
        add_agent(
            &mut config,
            "alpha",
            vec![
                system("YAGNI Attitude", Some("when coding")),
                text_preset("House Rules", None, house_rules),
                files(None, vec![good.clone()]),
            ],
        );
        let _config = crate::ConfigOverride::set(config);

        let rows = list().await;
        let listed: Vec<(String, String)> = rows
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap().to_string(),
                    row["origin"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        fn pair(id: impl std::fmt::Display, origin: &str) -> (String, String) {
            (id.to_string(), origin.to_string())
        }
        // Sorted by id, then origin: `.` and `/` sort before letters.
        let expected_order = vec![
            pair("./AGENTS.local.md", "system"),
            pair("./AGENTS.md", "system"),
            pair(empty.display(), "file"),
            pair(good.display(), "file"),
            pair(invalid.display(), "file"),
            pair(missing.display(), "file"),
            pair("Broken From File", "text file"),
            pair("Bug Isolation", "system"),
            pair("Code Comment Basics", "system"),
            pair("House Rules", "inline text"),
            pair("No Perfect Solution Attitude", "system"),
            pair("Notes From File", "text file"),
            pair("Prompt Editing Basics", "system"),
            pair("Prompting Basics", "system"),
            pair("Read First Attitude", "system"),
            pair("Respect Writing Intent", "system"),
            pair("Speak With Facts", "system"),
            pair("Tenon Constitution", "system"),
            pair("Testing Basics", "system"),
            pair("YAGNI Attitude", "system"),
        ];
        assert_eq!(listed, expected_order);

        // Each row lists exactly id and origin.
        for row in &rows {
            let id = row["id"].as_str().unwrap();
            let origin = row["origin"].as_str().unwrap();
            assert_eq!(row, &json!({ "id": id, "origin": origin }), "row {id}");
        }
    }

    #[test]
    fn a_file_directive_matching_a_system_preset_merges_into_its_system_rows() {
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![system("AGENTS.md", Some("when in a project"))],
        );
        let _config = crate::ConfigOverride::set(config);

        let rows = rows(&crate::get_directive_registry());
        let agents_md: Vec<&Row> = rows
            .iter()
            .filter(|row| row.id.starts_with("./AGENTS"))
            .collect();
        assert_eq!(agents_md.len(), 2);
        for row in agents_md {
            assert_eq!(row.origin, Origin::System);
            assert_eq!(
                row.attachments,
                vec![Attachment {
                    agent: "main".into(),
                    condition: Some("when in a project".into()),
                }]
            );
        }
    }

    #[test]
    fn registered_tool_rejects_bad_args_and_classifies_its_log() {
        assert!(serde_json::from_value::<ListDirectivesArgs>(json!({})).is_ok());
        assert!(serde_json::from_value::<ListDirectivesArgs>(json!({"directive": "x"})).is_err());
        assert_eq!(
            ListDirectives.properties(&ListDirectivesArgs {}),
            LogProperties {
                idempotent: true,
                important: false,
            }
        );
        assert_eq!(
            tool_display_summary("list_directives", &json!({}), None),
            None
        );
    }

    #[test]
    fn resolve_tools_selects_list_directives() {
        let _config = crate::ConfigOverride::set(TenonConfig::default());
        let log_window = Arc::new(RwLock::new(LogWindow { logs: vec![] }));
        let tools = resolve_tools(&["list_directives"], log_window);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name(), "list_directives");
    }
}
