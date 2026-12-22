use std::sync::Arc;

use rig::tool::{ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;

use crate::chat::choreo::Choreo;
use crate::chat::log::LogProperties;
use crate::chat::project_skills;
use crate::tools::{ToolCore, ToolCoreCall};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListChoreosArgs {}

/// Lists every choreo Tenon has, whether or not it is attached to an agent.
pub struct ListChoreos;

pub struct ListChoreosCall;

impl ToolCore for ListChoreos {
    fn name(&self) -> String {
        "list_choreos".to_string()
    }
    type Error = ToolExecutionError;
    type Args = ListChoreosArgs;
    type Output = String;
    type Call = ListChoreosCall;

    fn description(&self) -> String {
        // The last sentence exist because an agent treated this listing as the set of choreos it
        // could start
        "List every choreo Tenon has as one YAML document, including those not loaded to the \
         current session: each built-in choreo, user-defined `choreos.<id>` entry, and discovered \
         project skill with its id, title, description, and origin (`built-in`, `user-defined`, or \
         `project skill`). Only choreos loaded into the current session can be started, and a \
         choreo in this listing is not necessarily one of them"
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({ "type": "object", "properties": {} })
    }

    fn properties(&self, _args: &ListChoreosArgs) -> LogProperties {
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
        Ok(ListChoreosCall)
    }
}

impl ToolCoreCall for ListChoreosCall {
    type Output = String;
    type Error = ToolExecutionError;

    async fn result(self, _context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        Ok(render_report(&entries()))
    }
}

/// Where a choreo returned by `entries()` comes from. The variant order is the
/// order an id resolves in: a project skill shadows a user-defined choreo,
/// which shadows a built-in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    ProjectSkill,
    UserDefined,
    BuiltIn,
}

impl Origin {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Origin::ProjectSkill => "project skill",
            Origin::UserDefined => "user-defined",
            Origin::BuiltIn => "built-in",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) origin: Origin,
    pub(crate) choreo: Arc<Choreo>,
}

/// Every choreo Tenon has, whether or not it is attached to an agent, sorted by id
/// and then by origin, so entries sharing an id stay adjacent in resolution order.
pub(crate) fn entries() -> Vec<Entry> {
    let config = crate::get_application_config();
    let mut entries: Vec<Entry> = project_skills::cached()
        .iter()
        .map(|skill| Entry {
            origin: Origin::ProjectSkill,
            choreo: Arc::new(skill.clone().into()),
        })
        .collect();
    entries.extend(config.choreos.values().map(|choreo| Entry {
        origin: Origin::UserDefined,
        choreo: choreo.clone(),
    }));
    entries.extend(
        crate::get_choreo_registry()
            .into_values()
            .map(|choreo| Entry {
                origin: Origin::BuiltIn,
                choreo,
            }),
    );
    entries.sort_by(|a, b| a.choreo.id.cmp(&b.choreo.id).then(a.origin.cmp(&b.origin)));
    entries
}

fn render_report(entries: &[Entry]) -> String {
    let choreos: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| {
            json!({
                "id": entry.choreo.id,
                "title": entry.choreo.title,
                "description": entry.choreo.description,
                "origin": entry.origin.as_str(),
            })
        })
        .collect();
    serde_yaml::to_string(&json!({ "choreos": choreos })).expect("report should serialize to YAML")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::log::LogProperties;
    use crate::chat::project_skills::Skill;
    use crate::config::TenonConfig;
    use crate::tools::{resolve_tools, tool_display_summary};
    use crate::utils::path::TenonPath;
    use rig::tool::ToolContext;
    use std::sync::RwLock;

    fn choreo(id: &str) -> Choreo {
        Choreo {
            id: id.into(),
            title: format!("{id} title"),
            description: format!("{id} description"),
            moves: vec![],
        }
    }

    fn entry(origin: Origin, choreo: Choreo) -> Entry {
        Entry {
            origin,
            choreo: Arc::new(choreo),
        }
    }

    fn skill_choreo(name: &str, base_path: TenonPath) -> Choreo {
        Skill {
            name: name.into(),
            description: "Review changes".into(),
            base_path,
        }
        .into()
    }

    #[test]
    fn report_lists_each_origin() {
        let built_in = crate::get_choreo_registry()["implement_code"]
            .as_ref()
            .clone();
        let skill = skill_choreo(
            "code-review",
            TenonPath::new(".agents/skills/review", Some(std::env::temp_dir())),
        );
        let entries = [
            entry(Origin::BuiltIn, built_in.clone()),
            entry(Origin::ProjectSkill, skill),
            entry(Origin::UserDefined, choreo("custom")),
        ];

        let expected = json!({
            "choreos": [
                {
                    "id": built_in.id,
                    "title": built_in.title,
                    "description": built_in.description,
                    "origin": "built-in",
                },
                {
                    "id": "code_review",
                    "title": "Code Review",
                    "description": "Review changes",
                    "origin": "project skill",
                },
                {
                    "id": "custom",
                    "title": "custom title",
                    "description": "custom description",
                    "origin": "user-defined",
                },
            ]
        });
        let report = render_report(&entries);
        let actual: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn session_report_sorts_by_id_and_keeps_a_shadowed_id_in_resolution_order() {
        let mut config = TenonConfig::default();
        // A user-defined choreo sharing a built-in's id stands in for a project
        // skill shadowing one: the cache of discovered skills is process-wide.
        config
            .choreos
            .insert("implement_code".into(), Arc::new(choreo("implement_code")));
        config
            .choreos
            .insert("zzz_custom".into(), Arc::new(choreo("zzz_custom")));
        let _config = crate::ConfigOverride::set(config);

        let mut context = ToolContext::new();
        let report = ListChoreos
            .init_call(&mut context, ListChoreosArgs {})
            .await
            .unwrap()
            .result(&mut context)
            .await
            .unwrap();
        let report: serde_json::Value =
            serde_yaml::from_str(&report).expect("report should be one YAML document");
        let rows = report["choreos"].as_array().unwrap();
        let ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids.last(), Some(&"zzz_custom"));
        assert!(
            ids.windows(2).all(|pair| pair[0] <= pair[1]),
            "ids are not sorted: {ids:?}"
        );
        let shadowed: Vec<(usize, &str)> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row["id"] == "implement_code")
            .map(|(index, row)| (index, row["origin"].as_str().unwrap()))
            .collect();
        assert_eq!(
            shadowed
                .iter()
                .map(|(_, origin)| *origin)
                .collect::<Vec<_>>(),
            ["user-defined", "built-in"]
        );
        assert_eq!(shadowed[1].0, shadowed[0].0 + 1, "ids: {ids:?}");
    }

    #[test]
    fn registered_tool_rejects_bad_args_and_classifies_its_log() {
        assert!(serde_json::from_value::<ListChoreosArgs>(json!({})).is_ok());
        assert!(serde_json::from_value::<ListChoreosArgs>(json!({"choreo_id": "x"})).is_err());
        assert_eq!(
            ListChoreos.properties(&ListChoreosArgs {}),
            LogProperties {
                idempotent: true,
                important: false,
            }
        );
        assert_eq!(tool_display_summary("list_choreos", &json!({}), None), None);
    }

    #[test]
    fn resolve_tools_selects_list_choreos() {
        let _config = crate::ConfigOverride::set(TenonConfig::default());
        let log_window = Arc::new(RwLock::new(crate::chat::log::window::LogWindow {
            logs: vec![],
        }));
        let tools = resolve_tools(&["list_choreos"], log_window);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name(), "list_choreos");
    }
}
