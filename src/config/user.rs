use std::{collections::HashMap, path::PathBuf, sync::Arc};

use heck::ToTitleCase;
use nvim_oxi::{api::types::LogLevel, serde::DeserializeError};
use serde::Deserialize;

use crate::{
    chat::{
        TenonAgent,
        choreo::{Choreo, GotoMove, Instruction, Move, MoveGotoInstruction},
    },
    clients::{ApiKey, ProviderConfig, SelectedModel, SupportedModels},
    config::{TenonConfig, TitleConfig, ToolsConfig, WebSearchConfig, WhitelistEntry},
    directive::{Directive, DirectiveSource, PresetContent},
    utils::notify,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenonUserConfig {
    pub connectors: Option<HashMap<String, ProviderConfig>>,
    pub agent: Option<AgentUserConfig>,
    pub model: Option<ModelUserConfig>,
    pub tools: Option<ToolsUserConfig>,
    pub directory: Option<String>,
    pub title: Option<TitleUserConfig>,
    pub hooks: Option<Vec<HookUserConfig>>,
    pub choreos: Option<HashMap<String, ChoreoDefinitionUserConfig>>,
}

/// A user-defined choreo definition.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChoreoDefinitionUserConfig {
    pub title: Option<String>,
    pub description: String,
    pub moves: Vec<ChoreoMoveUserConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChoreoMoveUserConfig {
    pub title: String,
    pub instruction: InstructionUserConfig,
    #[serde(default)]
    pub goto: Vec<ChoreoGotoUserConfig>,
}

/// A move instruction: inline text, or a Markdown file path.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum InstructionUserConfig {
    Text(String),
    File { file: PathBuf },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChoreoGotoUserConfig {
    pub to: GotoTargetUserConfig,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub output_to_choreo_memory: Option<String>,
}

/// A goto target: a move number, or the keyword `next` or `end`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum GotoTargetUserConfig {
    Move(usize),
    Keyword(GotoKeyword),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum GotoKeyword {
    #[serde(rename = "next")]
    Next,
    #[serde(rename = "end")]
    End,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookUserConfig {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(rename = "type", default)]
    pub hook_type: Option<crate::hooks::HookType>,
}

impl TryFrom<HookUserConfig> for crate::hooks::Hook {
    type Error = nvim_oxi::Error;

    fn try_from(config: HookUserConfig) -> Result<Self, Self::Error> {
        let hook_type = config
            .hook_type
            .unwrap_or(crate::hooks::HookType::NeedsAttention);
        Ok(crate::hooks::Hook {
            name: config.name,
            command: config.command,
            enabled: config.enabled,
            hook_type,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleUserConfig {
    pub model: Option<Model>,
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase", deny_unknown_fields)]
pub enum WebSearchProviderConfig {
    Brave { api_key: ApiKey },
    LangSearch { api_key: ApiKey },
    Tavily { api_key: ApiKey },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolsUserConfig {
    pub fetch_webpage: Option<FetchWebpageUserConfig>,
    pub read_image: Option<ReadImageUserConfig>,
    pub run_command: Option<RunCommandUserConfig>,
    pub web_search: Option<WebSearchProviderConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCommandUserConfig {
    pub whitelist: Vec<WhitelistEntry>,

    #[serde(default)]
    pub check_models: Vec<Model>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchWebpageUserConfig {
    pub model: Option<Model>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadImageUserConfig {
    pub fallback_model: Option<Model>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenonAgentConfig {
    model: Model,
    #[serde(default)]
    directive: Vec<DirectiveConfig>,
    #[serde(default)]
    tool_names: Vec<String>,
    #[serde(default)]
    choreos: Vec<String>,
    #[serde(default)]
    project_skills: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentUserConfig {
    pub definitions: HashMap<String, TenonAgentConfig>,
    pub default: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelUserConfig {
    pub definitions: HashMap<String, ModelConfig>,
    pub default: ModelDefaultConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDefaultConfig {
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelConfig {
    connector: String,
    name: String,
    #[serde(default)]
    default_parameters: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    vision: bool,
}

/// A named reference to a model in the models registry, with optional request parameter overrides.
#[derive(Debug, Clone, Deserialize)]
pub struct Model {
    pub id: String,

    #[serde(default)]
    pub parameter_overrides: Option<serde_json::Map<String, serde_json::Value>>,
}

impl Model {
    /// Resolves against a registry definition, applying this reference's parameter overrides (if
    /// any) on top of the definition's defaults.
    fn to_selected(&self, definition: &SupportedModels) -> SelectedModel {
        let mut selected = SelectedModel::select(&self.id, definition);
        if let Some(overrides) = &self.parameter_overrides {
            selected.parameters.extend(overrides.clone());
        }
        selected
    }

    #[cfg(test)]
    fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            parameter_overrides: None,
        }
    }
}

/// Describes a directive source as provided in user configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum DirectiveSourceConfig {
    /// A preset identified by an id, whose content is inline text or a file path.
    Text(TextDirectiveConfig),

    /// File paths.
    File { paths: Vec<PathBuf> },

    /// Reference to a system directive by name.
    System { name: String },
}

/// A `text` directive: a preset id plus its inline text or file path.
#[derive(Debug, Clone, Deserialize)]
pub struct TextDirectiveConfig {
    pub id: String,
    #[serde(flatten)]
    pub content: TextContentConfig,
}

/// The content of a `text` directive: inline text or a single file path.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum TextContentConfig {
    Value { value: String },
    Path { path: PathBuf },
}

/// A directive as provided in user configuration, with an optional condition.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectiveConfig {
    /// Optional condition for conditional directive application.
    #[serde(default)]
    pub condition: Option<String>,
    /// The source of the directive content.
    #[serde(flatten)]
    pub source: DirectiveSourceConfig,
}

impl TryFrom<DirectiveConfig> for Directive {
    type Error = std::io::Error;

    fn try_from(config: DirectiveConfig) -> Result<Self, Self::Error> {
        let source = match config.source {
            DirectiveSourceConfig::Text(TextDirectiveConfig { id, content }) => {
                DirectiveSource::Preset {
                    id,
                    content: match content {
                        TextContentConfig::Value { value } => PresetContent::Text(value),
                        TextContentConfig::Path { path } => PresetContent::File(path),
                    },
                }
            }
            DirectiveSourceConfig::File { paths } => DirectiveSource::File { paths },
            DirectiveSourceConfig::System { name } => {
                let registry = crate::get_directive_registry();
                registry
                    .get(&name)
                    .map(|d| d.source.clone())
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            format!("System directive '{}' not found", name),
                        )
                    })?
            }
        };
        Ok(Directive {
            condition: config.condition,
            source,
        })
    }
}

/// Builds the runtime choreo for `choreos.<id>`; every error names that path.
fn resolve_choreo(
    id: &str,
    definition: ChoreoDefinitionUserConfig,
) -> Result<Choreo, nvim_oxi::Error> {
    let ChoreoDefinitionUserConfig {
        title,
        description,
        moves,
    } = definition;
    let total_moves = moves.len();
    if crate::get_choreo_registry().contains_key(id) {
        return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
            msg: format!("choreos.{id}: id collides with a built-in choreo"),
        }));
    }
    if title.as_ref().is_some_and(|title| title.trim().is_empty()) {
        return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
            msg: format!("choreos.{id}.title: must not be blank"),
        }));
    }
    if description.trim().is_empty() {
        return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
            msg: format!("choreos.{id}.description: must not be blank"),
        }));
    }
    if total_moves == 0 {
        return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
            msg: format!("choreos.{id}.moves: at least one move is required"),
        }));
    }
    let moves: Vec<Move> = moves
        .into_iter()
        .enumerate()
        .map(|(i, ChoreoMoveUserConfig { title, instruction, goto })| {
            let path = format!("choreos.{id}.moves[{i}]");
            let reject = |msg: String| nvim_oxi::Error::Deserialize(DeserializeError::Custom { msg });
            if title.trim().is_empty() {
                return Err(reject(format!("{path}.title: must not be blank")));
            }
            let instruction = match instruction {
                InstructionUserConfig::Text(text) => {
                    if text.trim().is_empty() {
                        return Err(reject(format!("{path}.instruction: must not be blank")));
                    }
                    Instruction::Text(text)
                }
                InstructionUserConfig::File { file } => Instruction::File { file },
            };
            let goto_count = goto.len();
            let goto_instructions = goto
                .into_iter()
                .enumerate()
                .map(|(j, ChoreoGotoUserConfig { to, condition, output_to_choreo_memory })| {
                    let path = format!("{path}.goto[{j}]");
                    if j < goto_count - 1 && condition.is_none() {
                        return Err(reject(format!(
                            "{path}: `condition` is required on every goto entry except the last"
                        )));
                    }
                    let to = match to {
                        GotoTargetUserConfig::Move(number) => {
                            if !(1..=total_moves).contains(&number) {
                                return Err(reject(format!(
                                    "{path}.to: move {number} does not exist in choreo '{id}' with {total_moves} moves"
                                )));
                            }
                            if number > i + 2 {
                                return Err(reject(format!(
                                    "{path}.to: move {number} is more than one move ahead of move {}",
                                    i + 1
                                )));
                            }
                            GotoMove::Move(number)
                        }
                        GotoTargetUserConfig::Keyword(keyword) => match keyword {
                            GotoKeyword::Next => GotoMove::Next,
                            GotoKeyword::End => GotoMove::EndChoreo,
                        },
                    };
                    Ok(MoveGotoInstruction {
                        to,
                        condition,
                        output_to_choreo_memory,
                    })
                })
                .collect::<Result<Vec<_>, nvim_oxi::Error>>()?;
            Ok(Move {
                title,
                instruction,
                goto_instructions,
            })
        })
        .collect::<Result<Vec<_>, nvim_oxi::Error>>()?;

    Ok(Choreo {
        id: id.to_string(),
        title: title.unwrap_or_else(|| id.to_title_case()),
        moves,
        description,
    })
}

impl TryFrom<TenonUserConfig> for TenonConfig {
    type Error = nvim_oxi::Error;
    fn try_from(value: TenonUserConfig) -> Result<Self, Self::Error> {
        let mut conf = TenonConfig {
            connectors: HashMap::new(),
            agents: HashMap::new(),
            default_agent: "associate".to_string(),
            models: HashMap::new(),
            tools: ToolsConfig::default(),
            directory: ".tenon".to_string(),
            title: TitleConfig::default(),
            hooks: vec![],
            choreos: HashMap::new(),
        };

        if let Some(connectors) = value.connectors {
            conf.connectors = connectors;
        }
        let model = value.model.ok_or_else(|| {
            nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                msg: "no models configured: define models in `model.definitions` and set `model.default.text`"
                    .to_string(),
            })
        })?;
        conf.models = model
            .definitions
            .into_iter()
            .map(
                |(name, m)| -> Result<(String, SupportedModels), nvim_oxi::Error> {
                    let provider_config: &ProviderConfig = conf
                        .connectors
                        .get(&m.connector)
                        .ok_or(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                            msg: format!(
                                "model.definitions.{}: unknown connector: {}",
                                name, m.connector
                            ),
                        }))?;
                    Ok((
                        name,
                        SupportedModels {
                            connector_name: m.connector.clone(),
                            config: provider_config.to_owned(),
                            model_name: m.name,
                            parameters: m.default_parameters,
                            vision: m.vision,
                        },
                    ))
                },
            )
            .collect::<Result<HashMap<_, _>, _>>()?;
        let default_model = conf.models.get(&model.default.text).ok_or_else(|| {
            nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                msg: format!("model.default.text: unknown model: {}", model.default.text),
            })
        })?;

        if let Some(choreos) = value.choreos {
            conf.choreos = choreos
                .into_iter()
                .map(|(id, definition)| {
                    resolve_choreo(&id, definition).map(|choreo| (id, Arc::new(choreo)))
                })
                .collect::<Result<HashMap<_, _>, _>>()?;
        }

        if let Some(agent) = value.agent {
            conf.agents = agent
                .definitions
                .into_iter()
                .map(|(k, v)| -> Result<_, nvim_oxi::Error> {
                    if k == "associate" {
                        return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                            msg: format!("agent.definitions.{}: reserved agent name", k),
                        }));
                    }
                    let model =
                        conf.models
                            .get(&v.model.id)
                            .ok_or(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                                msg: format!(
                                    "agent.definitions.{}: unknown model: {}",
                                    k, v.model.id
                                ),
                            }))?;
                    let directives = v
                        .directive
                        .into_iter()
                        .enumerate()
                        .map(|(i, d)| {
                            Directive::try_from(d).map_err(|e| {
                                nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                                    msg: format!("agent.definitions.{}.directive[{}]: {}", k, i, e),
                                })
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let choreos: Vec<Arc<Choreo>> = v
                        .choreos
                        .into_iter()
                        .enumerate()
                        .map(|(i, id)| {
                            conf.choreos
                                .get(&id)
                                .cloned()
                                .or_else(|| crate::get_choreo_registry().get(&id).cloned())
                                .ok_or_else(|| {
                                    nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                                        msg: format!(
                                            "agent.definitions.{}.choreos[{i}]: unknown choreo: {id}",
                                            k
                                        ),
                                    })
                                })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok((
                        k,
                        TenonAgent::new(
                            v.model.to_selected(model),
                            directives,
                            &v.tool_names,
                            choreos,
                            v.project_skills,
                        ),
                    ))
                })
                .collect::<Result<HashMap<_, _>, _>>()?;
            if let Some(default) = agent.default {
                conf.default_agent = default;
            }
        }

        // The built-in associate role is always present, so the default agent
        // resolves even without an `agent` category. Its directives stay
        // empty: the Tenon constitution is injected at engine level.
        conf.agents.insert(
            "associate".to_string(),
            TenonAgent::new(
                SelectedModel::select(model.default.text, default_model),
                vec![],
                &[] as &[&str],
                vec![],
                false,
            ),
        );
        if !conf.agents.contains_key(&conf.default_agent) {
            return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                msg: format!("agent.default: unknown agent: {}", conf.default_agent),
            }));
        }

        if let Some(tools) = value.tools {
            if let Some(fetch_webpage) = tools.fetch_webpage
                && let Some(model) = fetch_webpage.model
            {
                let definition =
                    conf.models
                        .get(&model.id)
                        .cloned()
                        .ok_or(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                            msg: format!("tools.fetch_webpage.model: unknown model: {}", model.id),
                        }))?;
                conf.tools.fetch_webpage.model = Some(model.to_selected(&definition));
            }
            if let Some(read_image) = tools.read_image
                && let Some(model) = read_image.fallback_model
            {
                let fallback =
                    conf.models
                        .get(&model.id)
                        .cloned()
                        .ok_or(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                            msg: format!(
                                "tools.read_image.fallback_model: unknown model: {}",
                                model.id
                            ),
                        }))?;
                if !fallback.vision {
                    return Err(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                        msg: format!(
                            "tools.read_image.fallback_model: model '{}' must support vision",
                            model.id
                        ),
                    }));
                }
                conf.tools.read_image.fallback_model = Some(model.to_selected(&fallback));
            }
            if let Some(run) = tools.run_command {
                conf.tools.run_command.whitelist = run.whitelist;
                conf.tools.run_command.check_models =
                    run.check_models
                        .into_iter()
                        .enumerate()
                        .map(|(i, m)| -> Result<_, nvim_oxi::Error> {
                            let definition = conf.models.get(&m.id).cloned().ok_or(
                                nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                                    msg: format!(
                                        "tools.run_command.check_models[{}]: unknown model: {}",
                                        i, m.id
                                    ),
                                }),
                            )?;
                            Ok(m.to_selected(&definition))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
            }
            conf.tools.web_search = match tools.web_search {
                Some(WebSearchProviderConfig::Brave { api_key }) => match api_key.resolve() {
                    Ok(key) => Some(WebSearchConfig::Brave { api_key: key }),
                    Err(e) => {
                        notify(format!("[tenon] web_search: {}", e), LogLevel::Warn);
                        None
                    }
                },
                Some(WebSearchProviderConfig::LangSearch { api_key }) => match api_key.resolve() {
                    Ok(key) => Some(WebSearchConfig::LangSearch { api_key: key }),
                    Err(e) => {
                        notify(format!("[tenon] web_search: {}", e), LogLevel::Warn);
                        None
                    }
                },
                Some(WebSearchProviderConfig::Tavily { api_key }) => match api_key.resolve() {
                    Ok(key) => Some(WebSearchConfig::Tavily { api_key: key }),
                    Err(e) => {
                        notify(format!("[tenon] web_search: {}", e), LogLevel::Warn);
                        None
                    }
                },
                None => None,
            };
        }

        if let Some(directory) = value.directory {
            conf.directory = directory;
        }

        if let Some(title) = value.title {
            if let Some(model) = title.model {
                let definition =
                    conf.models
                        .get(&model.id)
                        .cloned()
                        .ok_or(nvim_oxi::Error::Deserialize(DeserializeError::Custom {
                            msg: format!("title.model: unknown model: {}", model.id),
                        }))?;
                conf.title.model = Some(model.to_selected(&definition));
            }
            if let Some(prompt) = title.prompt {
                conf.title.prompt = Some(prompt);
            }
        }

        if let Some(hooks) = value.hooks {
            conf.hooks = hooks
                .into_iter()
                .map(crate::hooks::Hook::try_from)
                .collect::<Result<Vec<_>, _>>()?;
        }

        Ok(conf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::ProviderKind;
    use crate::config::WhitelistMatch;
    use std::path::Path;

    /// A bare user-selected model reference: registry id with no overrides.
    fn model_ref(id: &str) -> Model {
        Model::new(id)
    }

    /// A complete user config (one connector, one model, one default agent),
    /// satisfying the no-models/no-agents validation in `TryFrom`.
    fn complete_config() -> TenonUserConfig {
        let mut connectors = HashMap::new();
        connectors.insert(
            "ollama".to_string(),
            ProviderConfig {
                kind: ProviderKind::Ollama(Default::default()),
                parameters: HashMap::new(),
            },
        );

        let mut definitions = HashMap::new();
        definitions.insert(
            "fast".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "llama3".to_string(),
                default_parameters: serde_json::Map::new(),
                vision: false,
            },
        );

        let mut agent_definitions = HashMap::new();
        agent_definitions.insert(
            "main".to_string(),
            TenonAgentConfig {
                model: model_ref("fast"),
                directive: vec![],
                tool_names: vec![],
                choreos: vec![],
                project_skills: false,
            },
        );

        TenonUserConfig {
            connectors: Some(connectors),
            agent: Some(agent_category(agent_definitions, Some("main"))),
            model: Some(model_category(definitions, "fast")),
            tools: None,
            directory: None,
            title: None,
            hooks: None,
            choreos: None,
        }
    }

    /// A `model` config category over the given definitions, with
    /// `default_text` naming the default model.
    fn model_category(
        definitions: HashMap<String, ModelConfig>,
        default_text: &str,
    ) -> ModelUserConfig {
        ModelUserConfig {
            definitions,
            default: ModelDefaultConfig {
                text: default_text.to_string(),
            },
        }
    }

    /// An `agent` config category over the given definitions, with `default`
    /// naming the default agent (None: the built-in associate default).
    fn agent_category(
        definitions: HashMap<String, TenonAgentConfig>,
        default: Option<&str>,
    ) -> AgentUserConfig {
        AgentUserConfig {
            definitions,
            default: default.map(|d| d.to_string()),
        }
    }

    /// A user-selected model reference with parameter overrides.
    fn model_ref_with(
        id: &str,
        parameter_overrides: serde_json::Map<String, serde_json::Value>,
    ) -> Model {
        Model {
            id: id.to_string(),
            parameter_overrides: Some(parameter_overrides),
        }
    }

    #[test]
    fn whitelist_entry_deserializes_match_and_rejects_invalid() {
        let prefix: WhitelistEntry =
            serde_json::from_str(r#"{"argv": ["git", "log"], "match": "prefix"}"#).unwrap();
        assert_eq!(prefix.argv, vec!["git", "log"]);
        assert!(matches!(prefix.match_kind, WhitelistMatch::Prefix));

        // Omitted match defaults to exact.
        let exact: WhitelistEntry = serde_json::from_str(r#"{"argv": ["make"]}"#).unwrap();
        assert!(matches!(exact.match_kind, WhitelistMatch::Exact));

        // Plain string entries are rejected.
        assert!(serde_json::from_str::<WhitelistEntry>(r#""git log *""#).is_err());

        // Unknown match values are rejected.
        assert!(
            serde_json::from_str::<WhitelistEntry>(r#"{"argv": ["make"], "match": "glob"}"#,)
                .is_err()
        );

        // Unknown fields are rejected.
        assert!(
            serde_json::from_str::<WhitelistEntry>(r#"{"argv": ["make"], "mattch": "exact"}"#)
                .is_err()
        );
    }

    #[test]
    fn directory_defaults_and_overrides() {
        let result = TenonConfig::try_from(complete_config()).unwrap();
        assert_eq!(result.directory, ".tenon");

        let absolute = std::env::temp_dir().join("tenon-config-test");
        for directory in ["custom-tenon", absolute.to_str().unwrap()] {
            let mut config = complete_config();
            config.directory = Some(directory.to_string());
            let result = TenonConfig::try_from(config).unwrap();
            assert_eq!(result.directory, directory);
        }
    }

    #[test]
    fn try_from_models_builds_hashmap_with_names() {
        let mut models = HashMap::new();
        let mut params = serde_json::Map::new();
        params.insert("temperature".to_string(), serde_json::json!(0.7));
        models.insert(
            "fast".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "llama3".to_string(),
                default_parameters: params,
                vision: false,
            },
        );
        models.insert(
            "smart".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "gpt-4".to_string(),
                default_parameters: serde_json::Map::new(),
                vision: false,
            },
        );

        let mut config = complete_config();
        config.model = Some(model_category(models, "fast"));

        let result = TenonConfig::try_from(config).unwrap();
        assert_eq!(result.models.len(), 2);

        let fast = result.models.get("fast").unwrap();
        assert_eq!(fast.connector_name, "ollama");
        assert_eq!(fast.model_name, "llama3");
        assert_eq!(
            fast.parameters.get("temperature").unwrap(),
            &serde_json::json!(0.7)
        );

        let smart = result.models.get("smart").unwrap();
        assert_eq!(smart.model_name, "gpt-4");
    }

    #[test]
    fn try_from_models_propagates_vision_flag() {
        let mut models = HashMap::new();
        models.insert(
            "vision".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "llama3-vision".to_string(),
                default_parameters: serde_json::Map::new(),
                vision: true,
            },
        );

        let mut config = complete_config();
        config.model = Some(model_category(models, "vision"));
        config
            .agent
            .as_mut()
            .unwrap()
            .definitions
            .get_mut("main")
            .unwrap()
            .model = model_ref("vision");

        let result = TenonConfig::try_from(config).unwrap();
        assert!(result.models.get("vision").unwrap().vision);
    }

    #[test]
    fn model_config_vision_defaults_to_false() {
        let model: ModelConfig =
            serde_json::from_str(r#"{"connector":"ollama","name":"llama3"}"#).unwrap();
        assert!(!model.vision);
    }

    #[test]
    fn model_category_rejects_old_top_level_models_key() {
        let result = serde_json::from_str::<TenonUserConfig>(
            r#"{"models": {"fast": {"connector": "local", "name": "llama3"}}}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn model_category_requires_default_and_text() {
        let missing_default = serde_json::from_str::<TenonUserConfig>(
            r#"{"model": {"definitions": {"fast": {"connector": "local", "name": "llama3"}}}}"#,
        );
        assert!(missing_default.is_err());

        let missing_text = serde_json::from_str::<TenonUserConfig>(
            r#"{"model": {"definitions": {"fast": {"connector": "local", "name": "llama3"}}, "default": {}}}"#,
        );
        assert!(missing_text.is_err());
    }

    #[test]
    fn try_from_models_error_on_unknown_connector() {
        let mut definitions = HashMap::new();
        definitions.insert(
            "bad".to_string(),
            ModelConfig {
                connector: "nonexistent".to_string(),
                name: "model".to_string(),
                default_parameters: serde_json::Map::new(),
                vision: false,
            },
        );

        let config = TenonUserConfig {
            connectors: None,
            agent: None,
            model: Some(model_category(definitions, "bad")),
            tools: None,
            directory: None,
            title: None,
            hooks: None,
            choreos: None,
        };

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("model.definitions.bad: unknown connector: nonexistent"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_models_error_on_unknown_default_text() {
        let mut config = complete_config();
        config.model.as_mut().unwrap().default.text = "smart".to_string();

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("model.default.text: unknown model: smart"),
            "got: {err}"
        );
    }

    #[test]
    fn project_skills_defaults_off_and_propagates_opt_in() {
        for (json, expected) in [
            (r#"{"model":{"id":"fast"}}"#, false),
            (r#"{"model":{"id":"fast"},"project_skills":true}"#, true),
        ] {
            let mut config = complete_config();
            config
                .agent
                .as_mut()
                .unwrap()
                .definitions
                .insert("main".into(), serde_json::from_str(json).unwrap());
            let result = TenonConfig::try_from(config).unwrap();
            assert_eq!(result.agents["main"].project_skills, expected);
        }
    }

    #[test]
    fn choreos_config_key_deserializes() {
        // The user-facing Lua config key for per-agent choreos is "choreos".
        let config: TenonUserConfig = serde_json::from_str(
            r#"{"agent":{"definitions":{"main":{"model":{"id":"fast"},"choreos":["implement_code_together"]}},"default":"main"}}"#,
        )
        .unwrap();
        let agent = config
            .agent
            .as_ref()
            .unwrap()
            .definitions
            .get("main")
            .unwrap();
        assert_eq!(agent.choreos, vec!["implement_code_together".to_string()]);
    }

    #[test]
    fn try_from_agent_resolves_model_from_registry() {
        let mut connectors = HashMap::new();
        connectors.insert(
            "ollama".to_string(),
            ProviderConfig {
                kind: ProviderKind::Ollama(Default::default()),
                parameters: HashMap::new(),
            },
        );

        let mut models = HashMap::new();
        let mut default_params = serde_json::Map::new();
        default_params.insert("temperature".to_string(), serde_json::json!(0.7));
        models.insert(
            "fast".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "llama3".to_string(),
                default_parameters: default_params,
                vision: false,
            },
        );

        let mut agent_definitions = HashMap::new();
        agent_definitions.insert(
            "main".to_string(),
            TenonAgentConfig {
                model: model_ref("fast"),
                directive: vec![],
                tool_names: vec![],
                choreos: vec![],
                project_skills: false,
            },
        );

        let config = TenonUserConfig {
            connectors: Some(connectors),
            agent: Some(agent_category(agent_definitions, Some("main"))),
            model: Some(model_category(models, "fast")),
            tools: None,
            directory: None,
            title: None,
            hooks: None,
            choreos: None,
        };

        let result = TenonConfig::try_from(config).unwrap();
        let agent = result.agents.get("main").unwrap();
        // The agent holds the selected model by its registry ID, with the
        // model's default parameters as the starting live state.
        assert_eq!(agent.model.id, "fast");
        assert_eq!(
            agent.model.parameters.get("temperature").unwrap(),
            &serde_json::json!(0.7)
        );
    }

    #[test]
    fn try_from_agent_error_on_unknown_model() {
        let mut config = complete_config();
        config
            .agent
            .as_mut()
            .unwrap()
            .definitions
            .get_mut("main")
            .unwrap()
            .model = model_ref("nonexistent");

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("agent.definitions.main: unknown model: nonexistent"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_agent_error_names_directive_index() {
        let mut config = complete_config();
        config
            .agent
            .as_mut()
            .unwrap()
            .definitions
            .get_mut("main")
            .unwrap()
            .directive = vec![
            serde_json::from_str(r#"{"type":"text","id":"One","value":"first"}"#).unwrap(),
            serde_json::from_str(r#"{"type":"text","id":"Two","value":"second"}"#).unwrap(),
            DirectiveConfig {
                condition: None,
                source: DirectiveSourceConfig::System {
                    name: "Does Not Exist".into(),
                },
            },
        ];

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string().contains(
                "agent.definitions.main.directive[2]: System directive 'Does Not Exist' not found"
            ),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_rejects_config_with_no_models() {
        let mut config = complete_config();
        config.model = None;
        config.agent = None;
        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string().contains(
                "no models configured: define models in `model.definitions` and set `model.default.text`"
            ),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_minimal_config_materializes_associate() {
        let mut config = complete_config();
        config.agent = None;
        config
            .model
            .as_mut()
            .unwrap()
            .definitions
            .get_mut("fast")
            .unwrap()
            .default_parameters
            .insert("temperature".to_string(), serde_json::json!(0.7));

        let result = TenonConfig::try_from(config).unwrap();
        assert_eq!(result.default_agent, "associate");
        let associate = result.agents.get("associate").unwrap();
        // The model is model.default.text, resolved from its definition.
        assert_eq!(associate.model.id, "fast");
        assert_eq!(
            associate.model.parameters.get("temperature").unwrap(),
            &serde_json::json!(0.7)
        );
        assert!(associate.tool_names.is_empty());
        assert!(associate.choreos.is_empty());
        assert!(associate.directive.is_empty());
    }

    #[test]
    fn try_from_agent_default_associate_fallback() {
        for default in [None, Some("associate")] {
            let mut config = complete_config();
            config.agent.as_mut().unwrap().default = default.map(|d| d.to_string());
            let result = TenonConfig::try_from(config).unwrap();
            assert_eq!(result.default_agent, "associate");
            assert!(result.agents.contains_key("main"));
            assert!(result.agents.contains_key("associate"));
        }
    }

    #[test]
    fn try_from_agent_error_on_reserved_associate_name() {
        let mut config = complete_config();
        config.agent.as_mut().unwrap().definitions.insert(
            "associate".into(),
            serde_json::from_str(r#"{"model":{"id":"fast"}}"#).unwrap(),
        );
        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("agent.definitions.associate: reserved agent name"),
            "got: {err}"
        );
    }

    #[test]
    fn agent_category_rejects_old_top_level_agents_key() {
        let result = serde_json::from_str::<TenonUserConfig>(
            r#"{"agents": {"main": {"model": {"id": "fast"}}}}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn agent_definition_rejects_old_default_field() {
        let result = serde_json::from_str::<TenonUserConfig>(
            r#"{"agent": {"definitions": {"main": {"model": {"id": "fast"}, "default": true}}, "default": "main"}}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn try_from_agent_error_on_unknown_default() {
        let mut config = complete_config();
        config.agent.as_mut().unwrap().default = Some("worker".to_string());

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("agent.default: unknown agent: worker"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_tools_resolves_model_from_registry() {
        let mut models = HashMap::new();
        models.insert(
            "fast".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "llama3".to_string(),
                default_parameters: serde_json::Map::new(),
                // read_image's fallback_model must support vision
                vision: true,
            },
        );

        let tools = ToolsUserConfig {
            fetch_webpage: Some(FetchWebpageUserConfig {
                model: Some(model_ref("fast")),
            }),
            read_image: Some(ReadImageUserConfig {
                fallback_model: Some(model_ref("fast")),
            }),
            run_command: Some(RunCommandUserConfig {
                whitelist: vec![],
                check_models: vec![model_ref("fast")],
            }),
            web_search: None,
        };

        let title = TitleUserConfig {
            model: Some(model_ref("fast")),
            prompt: None,
        };

        let mut config = complete_config();
        config.model = Some(model_category(models, "fast"));
        config.tools = Some(tools);
        config.title = Some(title);

        let result = TenonConfig::try_from(config).unwrap();

        let fw = result.tools.fetch_webpage.model.unwrap();
        assert_eq!(fw.id, "fast");

        let ri = result.tools.read_image.fallback_model.unwrap();
        assert_eq!(ri.id, "fast");

        let rc = &result.tools.run_command.check_models;
        assert_eq!(rc.len(), 1);
        assert_eq!(rc[0].id, "fast");

        let title_model = result.title.model.unwrap();
        assert_eq!(title_model.id, "fast");
    }

    #[test]
    fn try_from_tools_applies_model_parameter_overrides() {
        let mut models = HashMap::new();
        let mut default_parameters = serde_json::Map::new();
        default_parameters.insert("temperature".to_string(), serde_json::json!(0.7));
        models.insert(
            "fast".to_string(),
            ModelConfig {
                connector: "ollama".to_string(),
                name: "llama3".to_string(),
                default_parameters,
                vision: false,
            },
        );

        let mut overrides = serde_json::Map::new();
        overrides.insert("temperature".to_string(), serde_json::json!(0.2));
        overrides.insert("top_p".to_string(), serde_json::json!(0.9));

        let tools = ToolsUserConfig {
            fetch_webpage: Some(FetchWebpageUserConfig {
                model: Some(model_ref_with("fast", overrides)),
            }),
            read_image: None,
            run_command: None,
            web_search: None,
        };

        let mut config = complete_config();
        config.model = Some(model_category(models, "fast"));
        config.tools = Some(tools);

        let result = TenonConfig::try_from(config).unwrap();
        let selected = result.tools.fetch_webpage.model.unwrap();
        // Overrides win over the definition's model-level defaults.
        assert_eq!(
            selected.parameters.get("temperature").unwrap(),
            &serde_json::json!(0.2)
        );
        assert_eq!(
            selected.parameters.get("top_p").unwrap(),
            &serde_json::json!(0.9)
        );
    }

    #[test]
    fn try_from_run_command_error_names_check_model_index() {
        let mut config = complete_config();
        config.tools = Some(ToolsUserConfig {
            fetch_webpage: None,
            read_image: None,
            run_command: Some(RunCommandUserConfig {
                whitelist: vec![],
                check_models: vec![model_ref("fast"), model_ref("nonexistent")],
            }),
            web_search: None,
        });

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("tools.run_command.check_models[1]: unknown model: nonexistent"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_title_error_on_unknown_model() {
        let mut config = complete_config();
        config.title = Some(TitleUserConfig {
            model: Some(model_ref("nonexistent")),
            prompt: None,
        });

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("title.model: unknown model: nonexistent"),
            "got: {err}"
        );
    }

    #[test]
    fn model_deserializes_table_with_and_without_parameters() {
        let with: Model =
            serde_json::from_str(r#"{"id": "fast", "parameter_overrides": {"temperature": 0.2}}"#)
                .unwrap();
        assert_eq!(with.id, "fast");
        assert_eq!(
            with.parameter_overrides
                .as_ref()
                .unwrap()
                .get("temperature")
                .unwrap(),
            &serde_json::json!(0.2)
        );

        let without: Model = serde_json::from_str(r#"{"id": "fast"}"#).unwrap();
        assert_eq!(without.id, "fast");
        assert!(without.parameter_overrides.is_none());
    }

    #[test]
    fn try_from_tools_error_on_non_vision_read_image_fallback() {
        let mut config = complete_config();
        config.tools = Some(ToolsUserConfig {
            fetch_webpage: None,
            read_image: Some(ReadImageUserConfig {
                fallback_model: Some(model_ref("nonexistent")),
            }),
            run_command: None,
            web_search: None,
        });
        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("tools.read_image.fallback_model: unknown model: nonexistent"),
            "got: {err}"
        );

        let mut config = complete_config();
        config.tools = Some(ToolsUserConfig {
            fetch_webpage: None,
            read_image: Some(ReadImageUserConfig {
                fallback_model: Some(model_ref("fast")),
            }),
            run_command: None,
            web_search: None,
        });
        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("tools.read_image.fallback_model: model 'fast' must support vision"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_tools_error_on_unknown_model() {
        let mut config = complete_config();
        config.tools = Some(ToolsUserConfig {
            fetch_webpage: Some(FetchWebpageUserConfig {
                model: Some(model_ref("nonexistent")),
            }),
            read_image: None,
            run_command: None,
            web_search: None,
        });

        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("tools.fetch_webpage.model: unknown model: nonexistent"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_tools_web_search_passes_through() {
        let tools = ToolsUserConfig {
            fetch_webpage: None,
            read_image: None,
            run_command: None,
            web_search: Some(WebSearchProviderConfig::Brave {
                api_key: ApiKey::Value("test-key".into()),
            }),
        };

        let mut config = complete_config();
        config.tools = Some(tools);

        let result = TenonConfig::try_from(config).unwrap();
        match &result.tools.web_search {
            Some(WebSearchConfig::Brave { api_key }) => {
                assert_eq!(api_key, "test-key");
            }
            other => panic!("expected Brave, got {other:?}"),
        }
    }

    #[test]
    fn try_from_text_config_preserves_condition() {
        let config: DirectiveConfig = serde_json::from_str(
            r#"{"type":"text","id":"Custom","value":"be careful","condition":"when coding"}"#,
        )
        .unwrap();
        let directive = Directive::try_from(config).unwrap();
        assert_eq!(directive.condition.as_deref(), Some("when coding"));
        assert!(matches!(
            &directive.source,
            DirectiveSource::Preset { id, content: PresetContent::Text(value) }
                if id == "Custom" && value == "be careful"
        ));
    }

    #[test]
    fn try_from_text_config_with_path_uses_preset_file_content() {
        let config: DirectiveConfig =
            serde_json::from_str(r#"{"type":"text","id":"Custom","path":"./notes.md"}"#).unwrap();
        let directive = Directive::try_from(config).unwrap();
        assert!(directive.condition.is_none());
        assert!(matches!(
            &directive.source,
            DirectiveSource::Preset { id, content: PresetContent::File(path) }
                if id == "Custom" && path == Path::new("./notes.md")
        ));
    }

    #[test]
    fn try_from_file_config_preserves_paths() {
        let config = DirectiveConfig {
            condition: None,
            source: DirectiveSourceConfig::File {
                paths: vec![PathBuf::from("./example.md")],
            },
        };
        let directive = Directive::try_from(config).unwrap();
        assert!(directive.condition.is_none());
        assert!(matches!(
            &directive.source,
            DirectiveSource::File { paths } if paths.len() == 1
        ));
    }

    #[test]
    fn try_from_system_config_expands_from_registry() {
        let config = DirectiveConfig {
            condition: Some("when making code changes".into()),
            source: DirectiveSourceConfig::System {
                name: "YAGNI Attitude".into(),
            },
        };
        let directive = Directive::try_from(config).unwrap();
        assert_eq!(
            directive.condition.as_deref(),
            Some("when making code changes")
        );
        assert!(matches!(
            &directive.source,
            DirectiveSource::Preset { id, .. } if id == "YAGNI Attitude"
        ));
    }

    #[test]
    fn hooks_deserialize_with_defaults() {
        let parsed: TenonUserConfig =
            serde_json::from_str(r#"{"hooks":[{"name":"notify","command":"echo done"}]}"#).unwrap();
        let mut config = complete_config();
        config.hooks = parsed.hooks;
        let result = TenonConfig::try_from(config).unwrap();
        assert_eq!(result.hooks.len(), 1);
        assert_eq!(result.hooks[0].name, "notify");
        assert_eq!(result.hooks[0].command, "echo done");
        assert!(!result.hooks[0].enabled);
        assert_eq!(
            result.hooks[0].hook_type,
            crate::hooks::HookType::NeedsAttention
        );
    }

    #[test]
    fn hooks_deserialize_explicit_fields() {
        let parsed: TenonUserConfig = serde_json::from_str(
            r#"{"hooks":[{"name":"off","command":"echo x","enabled":false,"type":"needs_attention"}]}"#,
        )
        .unwrap();
        let mut config = complete_config();
        config.hooks = parsed.hooks;
        let result = TenonConfig::try_from(config).unwrap();
        assert!(!result.hooks[0].enabled);
    }

    #[test]
    fn hooks_deserialize_error_on_unknown_type() {
        // The hook type is an enum, so unknown variants are rejected by the
        // deserializer, before TryFrom runs.
        assert!(
            serde_json::from_str::<TenonUserConfig>(
                r#"{"hooks":[{"name":"x","command":"echo","type":"after_edit"}]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn try_from_system_config_unknown_name_returns_not_found() {
        let config = DirectiveConfig {
            condition: None,
            source: DirectiveSourceConfig::System {
                name: "Does Not Exist".into(),
            },
        };
        let result = Directive::try_from(config);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    /// A `choreos` config category parsed from JSON over the given definitions.
    fn choreo_category(
        definitions: serde_json::Value,
    ) -> HashMap<String, ChoreoDefinitionUserConfig> {
        serde_json::from_value(definitions).unwrap()
    }

    fn choreo_ids(agent: &TenonAgent) -> Vec<&str> {
        agent
            .choreos
            .iter()
            .map(|choreo| choreo.id.as_str())
            .collect()
    }

    #[test]
    fn try_from_choreo_resolves_definitions_and_offers_them_to_listed_agents_only() {
        let mut config = complete_config();
        config.choreos = Some(choreo_category(serde_json::json!({
            "greet": {
                "description": "Greets the user",
                "moves": [
                    {"title": "Ask", "instruction": "Ask for a name"},
                    {"title": "Bye", "instruction": {"file": "farewell.md"}, "goto": [{"to": "end"}]}
                ]
            },
            "review_pr": {
                "title": "Review PR",
                "description": "Reviews a pull request",
                "moves": [
                    {"title": "Draft", "instruction": "Read the diff", "goto": [
                        {"to": 2, "condition": "needs a fix", "output_to_choreo_memory": "findings"},
                        {"to": "end"}
                    ]},
                    {"title": "Fix", "instruction": "Apply the findings"}
                ]
            }
        })));
        let agent = config.agent.as_mut().unwrap();
        agent.definitions.get_mut("main").unwrap().choreos =
            vec!["greet".into(), "implement_code".into()];
        agent.definitions.insert(
            "plain".into(),
            serde_json::from_str(r#"{"model":{"id":"fast"}}"#).unwrap(),
        );

        let result = TenonConfig::try_from(config).unwrap();

        // The title defaults to the id in title case.
        let greet = &result.choreos["greet"];
        assert_eq!(greet.id, "greet");
        assert_eq!(greet.title, "Greet");
        assert_eq!(greet.description, "Greets the user");
        assert_eq!(greet.moves.len(), 2);
        assert_eq!(greet.moves[0].title, "Ask");
        assert!(greet.moves[0].goto_instructions.is_empty());
        assert_eq!(
            greet.moves[0].instruction.resolve().unwrap(),
            "Ask for a name"
        );
        assert!(matches!(
            &greet.moves[1].instruction,
            Instruction::File { file } if file == Path::new("farewell.md")
        ));
        assert!(matches!(
            greet.moves[1].goto_instructions.as_slice(),
            [goto] if matches!(goto.to, GotoMove::EndChoreo)
                && goto.condition.is_none()
                && goto.output_to_choreo_memory.is_none()
        ));

        let review = &result.choreos["review_pr"];
        assert_eq!(review.title, "Review PR");
        assert!(matches!(
            review.moves[0].goto_instructions.as_slice(),
            [fix, end]
                if matches!(fix.to, GotoMove::Move(2))
                    && fix.condition.as_deref() == Some("needs a fix")
                    && fix.output_to_choreo_memory.as_deref() == Some("findings")
                    && matches!(end.to, GotoMove::EndChoreo)
                    && end.condition.is_none()
        ));
        assert!(review.moves[1].goto_instructions.is_empty());

        // Custom and built-in ids listed together are both offered; agents
        // that omit the ids, including the associate, get neither.
        assert_eq!(
            choreo_ids(&result.agents["main"]),
            ["greet", "implement_code"]
        );
        assert!(choreo_ids(&result.agents["plain"]).is_empty());
        assert!(choreo_ids(&result.agents["associate"]).is_empty());
    }

    #[test]
    fn try_from_choreo_rejects_invalid_definitions_naming_the_config_path() {
        let one_move = serde_json::json!({"title": "A", "instruction": "Do it"});
        let review_goto = |goto: serde_json::Value| {
            serde_json::json!([
                {"title": "A", "instruction": "Do it", "goto": goto},
                {"title": "B", "instruction": "Again"}
            ])
        };
        for (id, definition, expected) in [
            (
                "greet",
                serde_json::json!({"description": "d", "moves": []}),
                "choreos.greet.moves: at least one move is required",
            ),
            (
                "greet",
                serde_json::json!({"description": " ", "moves": [one_move.clone()]}),
                "choreos.greet.description: must not be blank",
            ),
            (
                "greet",
                serde_json::json!({"title": " ", "description": "d", "moves": [one_move.clone()]}),
                "choreos.greet.title: must not be blank",
            ),
            (
                "greet",
                serde_json::json!({"description": "d", "moves": [one_move.clone(), {"title": " ", "instruction": "x"}]}),
                "choreos.greet.moves[1].title: must not be blank",
            ),
            (
                "greet",
                serde_json::json!({"description": "d", "moves": [{"title": "A", "instruction": "  "}]}),
                "choreos.greet.moves[0].instruction: must not be blank",
            ),
            (
                "review",
                serde_json::json!({"description": "d", "moves": review_goto(serde_json::json!([{"to": 3, "condition": "c"}, {"to": "end"}]))}),
                "choreos.review.moves[0].goto[0].to: move 3 does not exist in choreo 'review' with 2 moves",
            ),
            (
                "review",
                serde_json::json!({"description": "d", "moves": review_goto(serde_json::json!([{"to": 0, "condition": "c"}, {"to": "end"}]))}),
                "choreos.review.moves[0].goto[0].to: move 0 does not exist",
            ),
            (
                "review",
                serde_json::json!({"description": "d", "moves": review_goto(serde_json::json!([{"to": 2}, {"to": "end"}]))}),
                "choreos.review.moves[0].goto[0]: `condition` is required on every goto entry except the last",
            ),
            (
                "review",
                serde_json::json!({"description": "d", "moves": [
                    {"title": "A", "instruction": "Do it", "goto": [{"to": 3, "condition": "c"}, {"to": "end"}]},
                    {"title": "B", "instruction": "Again"},
                    {"title": "C", "instruction": "More"}
                ]}),
                "choreos.review.moves[0].goto[0].to: move 3 is more than one move ahead of move 1",
            ),
            (
                "implement_code",
                serde_json::json!({"description": "d", "moves": [one_move.clone()]}),
                "choreos.implement_code: id collides with a built-in choreo",
            ),
        ] {
            let mut config = complete_config();
            config.choreos = Some(choreo_category(serde_json::json!({ id: definition })));
            let err = TenonConfig::try_from(config).expect_err("should reject");
            assert!(
                err.to_string().contains(expected),
                "expected `{expected}`, got: {err}"
            );
        }
    }

    #[test]
    fn goto_target_deserializes_only_move_numbers_and_keywords() {
        for ok in [
            serde_json::json!(2),
            serde_json::json!("next"),
            serde_json::json!("end"),
        ] {
            assert!(
                serde_json::from_value::<GotoTargetUserConfig>(ok.clone()).is_ok(),
                "should parse: {ok}"
            );
        }
        let err = serde_json::from_value::<GotoTargetUserConfig>(serde_json::json!("sideways"))
            .expect_err("should reject");
        assert!(
            err.to_string()
                .contains("data did not match any variant of untagged enum"),
            "got: {err}"
        );
    }

    #[test]
    fn try_from_agent_error_on_unknown_choreo_id() {
        let mut config = complete_config();
        config
            .agent
            .as_mut()
            .unwrap()
            .definitions
            .get_mut("main")
            .unwrap()
            .choreos = vec!["implement_code".into(), "nope".into()];
        let err = TenonConfig::try_from(config).expect_err("should reject");
        assert!(
            err.to_string()
                .contains("agent.definitions.main.choreos[1]: unknown choreo: nope"),
            "got: {err}"
        );
    }
}
