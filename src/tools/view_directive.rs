use std::collections::HashMap;

use rig::tool::{ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;

use crate::chat::log::LogProperties;
use crate::directive::{Directive, DirectiveSource};
use crate::tools::list_directives::{Origin, Row, rows};
use crate::tools::view_agent::render_source_entries;
use crate::tools::{ToolCore, ToolCoreCall};
use crate::utils::format_yaml_block_scalars;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewDirectiveArgs {
    pub directive: String,
}

/// Reports the full content of every directive an argument names.
pub struct ViewDirective;

pub struct ViewDirectiveCall {
    directive: String,
    /// One per directive sharing the name, text id, or path, in the order
    /// `list_directives` lists them.
    matches: Vec<Match>,
}

#[derive(PartialEq)]
struct Match {
    origin: Origin,
    source: DirectiveSource,
}

impl ToolCore for ViewDirective {
    fn name(&self) -> String {
        "view_directive".to_string()
    }
    type Error = ToolExecutionError;
    type Args = ViewDirectiveArgs;
    type Output = String;
    type Call = ViewDirectiveCall;

    fn description(&self) -> String {
        "Show the full content of every directive named by a system preset name, text directive \
         id, or file path, as one YAML document: a `matched_directives` list with one item for \
         each directive that name matches, each giving the directive name, its origin \
         (`system`, `inline text`, `text file`, or `file`), and the resolved body of each piece \
         of content it configures (or the status or error explaining why none applies). A \
         directive applies to a session only through an attachment to the session's agent \
         whose condition matches, except `Tenon Constitution`, which Tenon injects into every \
         agent."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "directive": {
                    "type": "string",
                    "description": "System preset name, text directive id, or file path of the \
                     directive to view, as listed by `list_directives`"
                }
            },
            "required": ["directive"]
        })
    }

    fn properties(&self, _args: &ViewDirectiveArgs) -> LogProperties {
        LogProperties {
            idempotent: true,
            important: false,
        }
    }

    async fn init_call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Call, Self::Error> {
        let registry = crate::get_directive_registry();
        resolve(&rows(&registry), &registry, &args.directive)
    }
}

impl ToolCoreCall for ViewDirectiveCall {
    type Output = String;
    type Error = ToolExecutionError;

    async fn result(self, _context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        Ok(render_report(&self))
    }
}

/// Collects every directive the argument names: the rows whose id is the
/// argument (a text id, or a file path), and the system preset of that name.
/// A preset whose rows carry other ids (a preset of several files) is listed
/// whole.
fn resolve(
    rows: &[Row],
    registry: &HashMap<String, Directive>,
    directive: &str,
) -> Result<ViewDirectiveCall, ToolExecutionError> {
    let mut matches: Vec<Match> = rows
        .iter()
        .filter(|row| row.id == directive)
        .map(|row| Match {
            origin: row.origin,
            source: row.source.clone(),
        })
        .collect();
    if let Some(preset) = registry.get(directive) {
        let preset = Match {
            origin: Origin::System,
            source: preset.source.clone(),
        };
        // An agent configuring the preset's own source merges into the
        // preset's row, so that row already stands for the preset.
        if !matches.contains(&preset) {
            matches.insert(0, preset);
        }
    }
    if matches.is_empty() {
        let mut available: Vec<String> = registry
            .keys()
            .cloned()
            .chain(rows.iter().map(|row| row.id.clone()))
            .collect();
        available.sort();
        available.dedup();
        return Err(ToolExecutionError::invalid_args(format!(
            "Directive '{directive}' is not available. Available directives: {}",
            available.join(", ")
        )));
    }
    Ok(ViewDirectiveCall {
        directive: directive.to_string(),
        matches,
    })
}

fn render_report(call: &ViewDirectiveCall) -> String {
    let matches: Vec<serde_json::Value> = call
        .matches
        .iter()
        .map(|item| {
            json!({
                "directive": call.directive,
                "origin": item.origin.as_str(),
                "entries": render_source_entries(&item.source, None),
            })
        })
        .collect();
    let report = json!({ "matched_directives": matches });
    format_yaml_block_scalars(
        &serde_yaml::to_string(&report).expect("report should serialize to YAML"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::TenonAgent;
    use crate::chat::log::window::LogWindow;
    use crate::clients::SelectedModel;
    use crate::config::TenonConfig;
    use crate::directive::{DirectiveBody, PresetContent};
    use crate::tools::{resolve_tools, tool_display_summary};
    use crate::utils::markdown::TenonMarkdown;
    use rig::tool::ToolContext;
    use std::path::PathBuf;
    use std::sync::{Arc, RwLock};

    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("tenon-view-directive-{}", uuid::Uuid::new_v4()));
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

    /// Views a directive through the tool, against the session's registry.
    async fn view(directive: &str) -> Result<serde_json::Value, ToolExecutionError> {
        let mut context = ToolContext::new();
        let report = ViewDirective
            .init_call(
                &mut context,
                ViewDirectiveArgs {
                    directive: directive.into(),
                },
            )
            .await?
            .result(&mut context)
            .await
            .expect("report should render");
        Ok(serde_yaml::from_str(&report).expect("report should be one YAML document"))
    }

    /// Views a directive against a registry standing in for the session's.
    fn view_in(registry: &HashMap<String, Directive>, directive: &str) -> serde_json::Value {
        let report = render_report(&resolve(&rows(registry), registry, directive).unwrap());
        serde_yaml::from_str(&report).expect("report should be one YAML document")
    }

    #[tokio::test]
    async fn system_preset_name_shows_its_body() {
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![system("YAGNI Attitude", Some("when making code changes"))],
        );
        let _config = crate::ConfigOverride::set(config);

        let registry = crate::get_directive_registry();
        let DirectiveBody::Content(yagni) = &registry["YAGNI Attitude"]
            .source
            .clone()
            .resolve_entries()
            .unwrap()[0]
            .body
        else {
            panic!("YAGNI Attitude resolves to content");
        };
        assert_eq!(
            view("YAGNI Attitude").await.unwrap(),
            json!({
                "matched_directives": [{
                    "directive": "YAGNI Attitude",
                    "origin": "system",
                    "entries": [{ "id": "YAGNI Attitude", "body": yagni }],
                }],
            })
        );

        // Injected into every agent by the engine, so no configuration carries it.
        let constitution = view("Tenon Constitution").await.unwrap();
        let matches = constitution["matched_directives"].as_array().unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["origin"], "system");
        assert_eq!(matches[0]["entries"][0]["id"], "Tenon Constitution");
        assert!(
            matches[0]["entries"][0]["body"]
                .as_str()
                .unwrap()
                .contains("You are running on Tenon")
        );
    }

    #[test]
    fn a_name_shared_between_a_system_preset_and_a_configured_directive_lists_every_match() {
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![text_preset("House Rules", None, "Be kind\n")],
        );
        let _config = crate::ConfigOverride::set(config);

        let registry = HashMap::from([(
            "House Rules".to_string(),
            text_preset("House Rules", None, "System version\n"),
        )]);
        assert_eq!(
            view_in(&registry, "House Rules"),
            json!({
                "matched_directives": [
                    {
                        "directive": "House Rules",
                        "origin": "system",
                        "entries": [{ "id": "House Rules", "body": "System version\n" }],
                    },
                    {
                        "directive": "House Rules",
                        "origin": "inline text",
                        "entries": [{ "id": "House Rules", "body": "Be kind\n" }],
                    },
                ],
            })
        );
    }

    #[test]
    fn multi_file_preset_shows_one_entry_per_file_or_one_error_for_the_source() {
        let work = Workspace::new();
        let first = work.write(
            "first.md",
            "---\ntitle: Internal\n---\nFile A <!-- hidden --> body\n",
        );
        let empty = work.write("empty.md", "<!-- only a comment -->\n");
        let invalid = work.write("invalid.md", "---\ntitle: [broken\n---\nBody\n");
        let missing = work.0.join("missing.md");
        let _config = crate::ConfigOverride::set(TenonConfig::default());
        let pieces = vec![first.clone(), missing.clone(), empty.clone()];

        let registry = HashMap::from([("Project Files".to_string(), files(None, pieces))]);
        assert_eq!(
            view_in(&registry, "Project Files"),
            json!({
                "matched_directives": [{
                    "directive": "Project Files",
                    "origin": "system",
                    "entries": [
                        { "id": first.display().to_string(), "body": "File A body\n" },
                        { "id": missing.display().to_string(), "status": "missing, not applied" },
                        { "id": empty.display().to_string(), "status": "empty, not applied" },
                    ],
                }],
            })
        );

        // An unresolvable source is one entry, as in the agent report.
        let registry = HashMap::from([(
            "Project Files".to_string(),
            files(None, vec![first.clone(), invalid.clone()]),
        )]);
        let parse_error = format!("{:#}", TenonMarkdown::parse_file(&invalid).unwrap_err());
        assert_eq!(
            view_in(&registry, "Project Files"),
            json!({
                "matched_directives": [{
                    "directive": "Project Files",
                    "origin": "system",
                    "entries": [{
                        "id": format!("{}, {}", first.display(), invalid.display()),
                        "error": parse_error,
                    }],
                }],
            })
        );
    }

    #[tokio::test]
    async fn agents_md_preset_name_shows_one_entry_per_configured_file() {
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![system("AGENTS.md", Some("when in a project"))],
        );
        add_agent(
            &mut config,
            "other",
            vec![files(None, vec![PathBuf::from("./AGENTS.md")])],
        );
        let _config = crate::ConfigOverride::set(config);

        let report = view("AGENTS.md").await.unwrap();
        let matches = report["matched_directives"].as_array().unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["directive"], "AGENTS.md");
        assert_eq!(matches[0]["origin"], "system");
        let entries = matches[0]["entries"].as_array().unwrap();
        let ids: Vec<&str> = entries
            .iter()
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["./AGENTS.md", "./AGENTS.local.md"]);
        for entry in entries {
            let outcomes = ["body", "status", "error"]
                .iter()
                .filter(|key| entry.get(key).is_some())
                .count();
            assert_eq!(outcomes, 1, "{entry}");
        }
    }

    #[tokio::test]
    async fn text_id_and_file_path_resolve_to_their_rows() {
        let work = Workspace::new();
        let good = work.write("good.md", "---\ntitle: Internal\n---\nGood body\n");
        let notes = work.write("notes.md", "Notes\n");
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![
                text_preset("House Rules", Some("when coding"), "Be kind\n"),
                files(None, vec![good.clone()]),
                file_preset("Notes", None, notes.clone()),
            ],
        );
        let _config = crate::ConfigOverride::set(config);

        assert_eq!(
            view("House Rules").await.unwrap(),
            json!({
                "matched_directives": [{
                    "directive": "House Rules",
                    "origin": "inline text",
                    "entries": [{ "id": "House Rules", "body": "Be kind\n" }],
                }],
            })
        );
        assert_eq!(
            view(&good.display().to_string()).await.unwrap(),
            json!({
                "matched_directives": [{
                    "directive": good.display().to_string(),
                    "origin": "file",
                    "entries": [{ "id": good.display().to_string(), "body": "Good body\n" }],
                }],
            })
        );
        assert_eq!(
            view("Notes").await.unwrap(),
            json!({
                "matched_directives": [{
                    "directive": "Notes",
                    "origin": "text file",
                    "entries": [{ "id": "Notes", "body": "Notes\n" }],
                }],
            })
        );
    }

    #[tokio::test]
    async fn a_text_id_shared_by_different_directives_lists_every_match() {
        let work = Workspace::new();
        let notes = work.write("notes.md", "Notes\n");
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![text_preset("House Rules", None, "Be kind\n")],
        );
        add_agent(
            &mut config,
            "other",
            vec![file_preset("House Rules", None, notes.clone())],
        );
        let _config = crate::ConfigOverride::set(config);
        assert_eq!(
            view("House Rules").await.unwrap(),
            json!({
                "matched_directives": [
                    {
                        "directive": "House Rules",
                        "origin": "inline text",
                        "entries": [{ "id": "House Rules", "body": "Be kind\n" }],
                    },
                    {
                        "directive": "House Rules",
                        "origin": "text file",
                        "entries": [{ "id": "House Rules", "body": "Notes\n" }],
                    },
                ],
            })
        );

        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![text_preset("House Rules", None, "Be kind\n")],
        );
        add_agent(
            &mut config,
            "other",
            vec![text_preset("House Rules", None, "Be strict\n")],
        );
        let _config = crate::ConfigOverride::set(config);
        assert_eq!(
            view("House Rules").await.unwrap(),
            json!({
                "matched_directives": [
                    {
                        "directive": "House Rules",
                        "origin": "inline text",
                        "entries": [{ "id": "House Rules", "body": "Be kind\n" }],
                    },
                    {
                        "directive": "House Rules",
                        "origin": "inline text",
                        "entries": [{ "id": "House Rules", "body": "Be strict\n" }],
                    },
                ],
            })
        );
    }

    #[tokio::test]
    async fn a_path_shared_with_a_system_preset_file_lists_the_system_and_file_rows() {
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![files(
                Some("when coding"),
                vec![PathBuf::from("./AGENTS.md")],
            )],
        );
        let _config = crate::ConfigOverride::set(config);

        let report = view("./AGENTS.md").await.unwrap();
        let matches = report["matched_directives"].as_array().unwrap();
        let origins: Vec<&str> = matches
            .iter()
            .map(|item| item["origin"].as_str().unwrap())
            .collect();
        assert_eq!(origins, ["system", "file"]);
        for item in matches {
            assert_eq!(item["directive"], "./AGENTS.md");
            let entries = item["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0]["id"], "./AGENTS.md");
        }
    }

    #[test]
    fn unknown_directive_fails_with_invalid_argument_listing_available_ones() {
        let work = Workspace::new();
        let good = work.write("good.md", "Good body\n");
        let mut config = TenonConfig::default();
        add_agent(
            &mut config,
            "main",
            vec![
                text_preset("Custom", None, "Be kind\n"),
                files(None, vec![good.clone()]),
            ],
        );
        let _config = crate::ConfigOverride::set(config);

        let registry = HashMap::from([(
            "System One".to_string(),
            text_preset("System One", None, "Be calm\n"),
        )]);
        let error = resolve(&rows(&registry), &registry, "nope")
            .err()
            .expect("unknown directive should fail");
        // Sorted: `/` sorts before letters.
        assert_eq!(
            error.to_string(),
            format!(
                "Directive 'nope' is not available. Available directives: {}, Custom, System One",
                good.display()
            )
        );
    }

    #[test]
    fn registered_tool_rejects_bad_args_and_classifies_its_log() {
        assert!(serde_json::from_value::<ViewDirectiveArgs>(json!({})).is_err());
        assert!(
            serde_json::from_value::<ViewDirectiveArgs>(json!({"directive": "x", "extra": 1}))
                .is_err()
        );
        let args = ViewDirectiveArgs {
            directive: "YAGNI Attitude".into(),
        };
        assert_eq!(
            ViewDirective.properties(&args),
            LogProperties {
                idempotent: true,
                important: false,
            }
        );
        assert_eq!(
            tool_display_summary(
                "view_directive",
                &json!({"directive": "YAGNI Attitude"}),
                None
            ),
            Some("directive: YAGNI Attitude".to_string())
        );
    }

    #[test]
    fn resolve_tools_selects_view_directive() {
        let _config = crate::ConfigOverride::set(TenonConfig::default());
        let log_window = Arc::new(RwLock::new(LogWindow { logs: vec![] }));
        let tools = resolve_tools(&["view_directive"], log_window);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name(), "view_directive");
    }
}
