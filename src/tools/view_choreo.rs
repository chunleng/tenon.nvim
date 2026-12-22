use std::collections::BTreeSet;
use std::path::PathBuf;

use rig::tool::{ToolContext, ToolExecutionError};
use serde::Deserialize;
use serde_json::json;

use crate::chat::choreo::{Instruction, Move};
use crate::chat::log::LogProperties;
use crate::tools::list_choreos::{Entry, entries};
use crate::tools::view_agent::{render_goto_rules, set_instruction_outcome};
use crate::tools::{ToolCore, ToolCoreCall};
use crate::utils::format_yaml_block_scalars;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewChoreoArgs {
    pub choreo_id: String,
}

/// Reports one choreo's full definition.
pub struct ViewChoreo;

pub struct ViewChoreoCall {
    entry: Entry,
}

impl ToolCore for ViewChoreo {
    fn name(&self) -> String {
        "view_choreo".to_string()
    }
    type Error = ToolExecutionError;
    type Args = ViewChoreoArgs;
    type Output = String;
    type Call = ViewChoreoCall;

    fn description(&self) -> String {
        "Show the full definition of any choreo, including one not loaded into the current session, \
         as one YAML document: its id, title, origin, description, and every move with its title, \
         the resolved instruction text (or the status or error explaining why none applies), and \
         goto rules."
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "choreo_id": {
                    "type": "string",
                    "description": "Id of the choreo to view, as listed by `list_choreos`"
                }
            },
            "required": ["choreo_id"]
        })
    }

    fn properties(&self, _args: &ViewChoreoArgs) -> LogProperties {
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
        let entry = resolve(&entries(), &args.choreo_id)?;
        Ok(ViewChoreoCall { entry })
    }
}

impl ToolCoreCall for ViewChoreoCall {
    type Output = String;
    type Error = ToolExecutionError;

    async fn result(self, _context: &mut ToolContext) -> Result<Self::Output, Self::Error> {
        Ok(render_report(&self.entry))
    }
}

/// The first entry with the id, which is the one an id resolves to given the
/// order of [`entries`].
fn resolve(entries: &[Entry], id: &str) -> Result<Entry, ToolExecutionError> {
    entries
        .iter()
        .find(|entry| entry.choreo.id == id)
        .cloned()
        .ok_or_else(|| {
            let ids: BTreeSet<&str> = entries
                .iter()
                .map(|entry| entry.choreo.id.as_str())
                .collect();
            ToolExecutionError::invalid_args(format!(
                "Choreo '{id}' is not available. Available choreos: {}",
                ids.into_iter().collect::<Vec<_>>().join(", ")
            ))
        })
}

fn render_report(entry: &Entry) -> String {
    let total = entry.choreo.moves.len();
    let moves: Vec<serde_json::Value> = entry
        .choreo
        .moves
        .iter()
        .enumerate()
        .map(|(index, choreo_move)| render_move(index + 1, total, choreo_move))
        .collect();
    let report = json!({
        "id": entry.choreo.id,
        "title": entry.choreo.title,
        "origin": entry.origin.as_str(),
        "description": entry.choreo.description,
        "moves": moves,
    });
    format_yaml_block_scalars(
        &serde_yaml::to_string(&report).expect("report should serialize to YAML"),
    )
}

fn render_move(number: usize, total: usize, choreo_move: &Move) -> serde_json::Value {
    let mut item = json!({ "title": choreo_move.title });
    if instruction_file_is_gone(&choreo_move.instruction) {
        item["status"] = json!("missing, not applied");
    } else {
        set_instruction_outcome(&mut item, &choreo_move.instruction);
    }
    item["goto_rules"] = render_goto_rules(number, total, &choreo_move.goto_instructions);
    item
}

/// Checked before `set_instruction_outcome`, which would report a gone file
/// as a read error.
fn instruction_file_is_gone(instruction: &Instruction) -> bool {
    let file = match instruction {
        Instruction::File { file } => file.clone(),
        Instruction::ProjectSkill { base_path } => {
            PathBuf::from(base_path.clone()).join("SKILL.md")
        }
        Instruction::Text(_) => return false,
    };
    !file.exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::choreo::{Choreo, GotoMove, MoveGotoInstruction};
    use crate::chat::log::LogProperties;
    use crate::chat::project_skills::Skill;
    use crate::config::TenonConfig;
    use crate::tools::list_choreos::Origin;
    use crate::tools::{resolve_tools, tool_display_summary};
    use crate::utils::markdown::TenonMarkdown;
    use crate::utils::path::TenonPath;
    use rig::tool::ToolContext;
    use std::sync::{Arc, RwLock};

    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("tenon-view-choreo-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn goto(to: GotoMove, condition: Option<&str>, memory: Option<&str>) -> MoveGotoInstruction {
        MoveGotoInstruction {
            to,
            condition: condition.map(str::to_string),
            output_to_choreo_memory: memory.map(str::to_string),
        }
    }

    fn choreo(id: &str, moves: Vec<Move>) -> Choreo {
        Choreo {
            id: id.into(),
            title: format!("{id} title"),
            description: format!("{id} description"),
            moves,
        }
    }

    fn entry(origin: Origin, choreo: Choreo) -> Entry {
        Entry {
            origin,
            choreo: Arc::new(choreo),
        }
    }

    fn render(origin: Origin, choreo: Choreo) -> serde_json::Value {
        let report = render_report(&entry(origin, choreo));
        serde_yaml::from_str(&report).expect("report should be one YAML document")
    }

    async fn view(choreo_id: &str) -> Result<serde_json::Value, ToolExecutionError> {
        let mut context = ToolContext::new();
        let report = ViewChoreo
            .init_call(
                &mut context,
                ViewChoreoArgs {
                    choreo_id: choreo_id.into(),
                },
            )
            .await?
            .result(&mut context)
            .await
            .expect("report should render");
        Ok(serde_yaml::from_str(&report).expect("report should be one YAML document"))
    }

    #[test]
    fn report_lists_every_move_with_its_instruction_and_goto_rules() {
        let work = Workspace::new();
        let make_file = work.write("make.md", "Run:\n\n```sh\nmake build\n```\n");
        let missing = work.0.join("missing_move.md");
        let unreadable = work.0.join("unreadable.md");
        std::fs::create_dir(&unreadable).unwrap();
        let empty = work.write("empty.md", "<!-- only a comment -->\n");
        let invalid = work.write("invalid.md", "---\ntitle: [broken\n---\nBody\n");
        let move_ =
            |title: &str, instruction: Instruction, goto_rules: Vec<MoveGotoInstruction>| Move {
                title: title.into(),
                instruction,
                goto_instructions: goto_rules,
            };
        let choreo = choreo(
            "custom",
            vec![
                move_(
                    "Start",
                    Instruction::Text(
                        "---\ntitle: Hidden\n---\nStep <!-- hidden --> body\n".into(),
                    ),
                    vec![goto(GotoMove::Next, None, Some("goal"))],
                ),
                move_(
                    "Check",
                    Instruction::File {
                        file: make_file.clone(),
                    },
                    vec![
                        goto(GotoMove::Move(1), Some("retry needed"), None),
                        goto(GotoMove::EndChoreo, Some("done"), Some("result")),
                    ],
                ),
                move_(
                    "Missing",
                    Instruction::File {
                        file: missing.clone(),
                    },
                    vec![goto(GotoMove::Next, None, None)],
                ),
                move_(
                    "Unreadable",
                    Instruction::File {
                        file: unreadable.clone(),
                    },
                    vec![],
                ),
                move_(
                    "Empty",
                    Instruction::File {
                        file: empty.clone(),
                    },
                    vec![],
                ),
                move_(
                    "Broken",
                    Instruction::File {
                        file: invalid.clone(),
                    },
                    vec![],
                ),
                move_(
                    "Out of range",
                    Instruction::Text("<!-- nothing -->\n".into()),
                    vec![
                        goto(GotoMove::Move(9), Some("out of range"), None),
                        goto(GotoMove::Move(8), Some("within range"), None),
                    ],
                ),
                move_("Done", Instruction::Text("Last body\n".into()), vec![]),
            ],
        );

        let unreadable_error = format!(
            "failed to read Markdown file {}: Is a directory (os error 21)",
            unreadable.display()
        );
        let parse_error = format!("{:#}", TenonMarkdown::parse_file(&invalid).unwrap_err());
        let expected = json!({
            "id": "custom",
            "title": "custom title",
            "origin": "user-defined",
            "description": "custom description",
            "moves": [
                {
                    "title": "Start",
                    "instruction": "Step body\n",
                    "goto_rules": [
                        { "condition": "any", "to": "next move", "memory": "goal" },
                    ],
                },
                {
                    "title": "Check",
                    "instruction": "Run:\n\n```sh\nmake build\n```\n",
                    "goto_rules": [
                        { "condition": "retry needed", "to": "move 1" },
                        { "condition": "done", "to": "end choreo", "memory": "result" },
                    ],
                },
                {
                    "title": "Missing",
                    "status": "missing, not applied",
                    "goto_rules": [ { "condition": "any", "to": "next move" } ],
                },
                {
                    "title": "Unreadable",
                    "error": unreadable_error,
                    "goto_rules": [],
                },
                {
                    "title": "Empty",
                    "status": "empty, not applied",
                    "goto_rules": [],
                },
                {
                    "title": "Broken",
                    "error": parse_error,
                    "goto_rules": [],
                },
                {
                    "title": "Out of range",
                    "status": "empty, not applied",
                    "goto_rules": [
                        { "condition": "out of range", "to": "end choreo" },
                        { "condition": "within range", "to": "move 8" },
                    ],
                },
                {
                    "title": "Done",
                    "instruction": "Last body\n",
                    "goto_rules": [],
                },
            ]
        });
        assert_eq!(render(Origin::UserDefined, choreo), expected);
    }

    #[test]
    fn project_skill_move_renders_its_instruction_or_a_gone_file() {
        let work = Workspace::new();
        work.write(
            ".agents/skills/review/SKILL.md",
            "---\nname: code-review\ndescription: Review changes\n---\nRun the skill\n",
        );
        let skill = Skill {
            name: "code-review".into(),
            description: "Review changes".into(),
            base_path: TenonPath::new(".agents/skills/review", Some(&work.0)),
        };

        let expected = json!({
            "id": "code_review",
            "title": "Code Review",
            "origin": "project skill",
            "description": "Review changes",
            "moves": [
                {
                    "title": "Run Skill",
                    "instruction": "Run the skill\n",
                    "goto_rules": [ { "condition": "skill complete", "to": "end choreo" } ],
                },
            ]
        });
        assert_eq!(render(Origin::ProjectSkill, skill.into()), expected);

        let gone = Skill {
            name: "gone-skill".into(),
            description: "Skill whose file is gone".into(),
            base_path: TenonPath::new(".agents/skills/gone", Some(&work.0)),
        };
        let expected = json!({
            "id": "gone_skill",
            "title": "Gone Skill",
            "origin": "project skill",
            "description": "Skill whose file is gone",
            "moves": [
                {
                    "title": "Run Skill",
                    "status": "missing, not applied",
                    "goto_rules": [ { "condition": "skill complete", "to": "end choreo" } ],
                },
            ]
        });
        assert_eq!(render(Origin::ProjectSkill, gone.into()), expected);
    }

    #[test]
    fn resolution_prefers_project_skill_then_user_defined_choreo_then_built_in() {
        let shared = |origin| entry(origin, choreo("shared", vec![]));
        let skill = shared(Origin::ProjectSkill);
        let user_defined = shared(Origin::UserDefined);
        let built_in = shared(Origin::BuiltIn);

        let resolve_origin = |entries: &[Entry]| resolve(entries, "shared").unwrap().origin;
        // Entries in the order `entries` sorts them when they share an id.
        assert_eq!(
            resolve_origin(&[skill.clone(), user_defined.clone(), built_in.clone()]),
            Origin::ProjectSkill
        );
        assert_eq!(
            resolve_origin(&[user_defined, built_in]),
            Origin::UserDefined
        );
    }

    #[test]
    fn unknown_choreo_fails_with_invalid_argument_listing_available_ids() {
        let entries = [
            entry(Origin::BuiltIn, choreo("second", vec![])),
            entry(Origin::UserDefined, choreo("first", vec![])),
        ];
        let error = resolve(&entries, "nope")
            .err()
            .expect("unknown choreo should fail");
        assert_eq!(
            error.to_string(),
            "Choreo 'nope' is not available. Available choreos: first, second"
        );
    }

    #[tokio::test]
    async fn session_choreos_resolve_to_their_origin() {
        let mut config = TenonConfig::default();
        config
            .choreos
            .insert("zzz_custom".into(), Arc::new(choreo("zzz_custom", vec![])));
        let _config = crate::ConfigOverride::set(config);

        let custom = view("zzz_custom").await.unwrap();
        assert_eq!(custom["origin"], "user-defined");
        assert_eq!(custom["title"], "zzz_custom title");

        let built_in = view("implement_code").await.unwrap();
        assert_eq!(built_in["origin"], "built-in");
        assert_eq!(built_in["moves"][0]["title"], "Understand");
    }

    #[test]
    fn registered_tool_rejects_bad_args_and_classifies_its_log() {
        assert!(serde_json::from_value::<ViewChoreoArgs>(json!({})).is_err());
        assert!(
            serde_json::from_value::<ViewChoreoArgs>(json!({"choreo_id": "x", "extra": 1}))
                .is_err()
        );
        let args = ViewChoreoArgs {
            choreo_id: "implement_code".into(),
        };
        assert_eq!(
            ViewChoreo.properties(&args),
            LogProperties {
                idempotent: true,
                important: false,
            }
        );
        assert_eq!(
            tool_display_summary("view_choreo", &json!({"choreo_id": "implement_code"}), None),
            Some("choreo_id: implement_code".to_string())
        );
    }

    #[test]
    fn resolve_tools_selects_view_choreo() {
        let _config = crate::ConfigOverride::set(TenonConfig::default());
        let log_window = Arc::new(RwLock::new(crate::chat::log::window::LogWindow {
            logs: vec![],
        }));
        let tools = resolve_tools(&["view_choreo"], log_window);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name(), "view_choreo");
    }
}
