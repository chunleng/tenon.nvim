mod analyze_software_request;
mod assess_project_doc_needs;
mod create_pr_description;
mod edit_choreo;
mod edit_directive;
mod edit_explanation_document;
mod edit_howto_document;
mod edit_reference_document;
mod edit_software_specification;
mod edit_tutorial_document;
mod find_software_bug_root_cause;
mod implement_code;
mod implement_code_together;
mod plan_refactoring;
mod review_code;

use anyhow::{Result, anyhow};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;

use crate::chat::{TenonChoreoLog, TenonToolLog};
use crate::utils::markdown::TenonMarkdown;

/// Instruction content for a choreo move.
/// Can be inline text or a reference to a file.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Instruction {
    /// Inline text instruction
    Text(String),

    /// Path to a file containing the instruction
    File { file: PathBuf },

    // Project skills are discovered at runtime, not loaded from choreo definitions.
    #[serde(skip)]
    ProjectSkill {
        base_path: crate::utils::path::TenonPath,
    },
}

impl Instruction {
    /// Resolve the instruction to its body content.
    ///
    /// Every source is parsed as Markdown through `TenonMarkdown`, so YAML frontmatter and HTML
    /// comments are stripped from the returned body. `Text` and `File` bodies that strip to empty
    /// resolve to an empty string; a project skill's `SKILL.md` must keep a non-empty body.
    pub fn resolve(&self) -> Result<String> {
        match self {
            Instruction::Text(text) => Ok(TenonMarkdown::parse(text)?.body),
            Instruction::File { file } => Ok(TenonMarkdown::parse_file(file)?.body),
            Instruction::ProjectSkill { base_path } => {
                let path = PathBuf::from(base_path.clone()).join("SKILL.md");
                let read_error = |error| {
                    anyhow!("Failed to read instruction file '{base_path}/SKILL.md': {error}")
                };
                if !path.metadata().map_err(read_error)?.is_file() {
                    return Err(anyhow!(
                        "Expected '{base_path}/SKILL.md' to be a regular file"
                    ));
                }
                let source = std::fs::read_to_string(&path).map_err(read_error)?;
                let document = TenonMarkdown::parse(&source).map_err(|error| {
                    anyhow!("Failed to parse instruction file '{base_path}/SKILL.md': {error:#}")
                })?;
                if document.body.trim().is_empty() {
                    return Err(anyhow!(
                        "Expected '{base_path}/SKILL.md' to have a non-empty body"
                    ));
                }
                Ok(document.body)
            }
        }
    }
}

impl Default for Instruction {
    fn default() -> Self {
        Instruction::Text(String::new())
    }
}

pub fn load_system_choreos() -> Vec<Arc<Choreo>> {
    vec![
        Arc::new(find_software_bug_root_cause::choreo()),
        Arc::new(create_pr_description::choreo()),
        Arc::new(edit_software_specification::choreo()),
        Arc::new(edit_choreo::choreo()),
        Arc::new(edit_directive::choreo()),
        Arc::new(implement_code::choreo()),
        Arc::new(plan_refactoring::choreo()),
        Arc::new(implement_code_together::choreo()),
        Arc::new(analyze_software_request::choreo()),
        Arc::new(assess_project_doc_needs::choreo()),
        Arc::new(edit_tutorial_document::choreo()),
        Arc::new(edit_reference_document::choreo()),
        Arc::new(edit_explanation_document::choreo()),
        Arc::new(edit_howto_document::choreo()),
        Arc::new(review_code::choreo()),
    ]
}

pub struct ChoreoId(String);

impl From<&str> for ChoreoId {
    fn from(name: &str) -> Self {
        use heck::ToSnakeCase;
        Self(name.to_snake_case())
    }
}

impl ChoreoId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<ChoreoId> for String {
    fn from(id: ChoreoId) -> Self {
        id.0
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Choreo {
    // TODO: Change this to use ChoreoId
    pub id: String,
    pub title: String,
    pub moves: Vec<Move>,
    pub description: String,
}

impl Choreo {
    pub fn is_project_skill(&self) -> bool {
        matches!(
            self.moves.as_slice(),
            [Move {
                instruction: Instruction::ProjectSkill { .. },
                ..
            }]
        )
    }

    pub fn generate_log(
        &self,
        move_number: usize,
        tool_log: TenonToolLog,
    ) -> Result<TenonChoreoLog> {
        Ok(TenonChoreoLog {
            id: self.id.clone(),
            content: format!(
                "{} - {} ({} of {})",
                self.title.clone(),
                self.moves
                    .get(move_number - 1)
                    .ok_or(anyhow!("invalid move number"))?
                    .title
                    .clone(),
                move_number,
                self.moves.len()
            ),
            r#move: Some(move_number),
            tool_log,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub enum GotoMove {
    Next,
    Move(usize),
    EndChoreo,
}

impl GotoMove {
    /// Resolves this goto target to a concrete move index.
    /// Returns `Some(move_index)` for `Next` (based on current_move) and `Move(n)`.
    /// Returns `None` for `EndChoreo` (not a move-based target).
    pub fn resolve_move_index(&self, current_move: usize) -> Option<usize> {
        match self {
            GotoMove::Next => Some(current_move + 1),
            GotoMove::Move(n) => Some(*n),
            GotoMove::EndChoreo => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MoveGotoInstruction {
    pub to: GotoMove,
    pub condition: Option<String>,
    #[serde(default)]
    pub output_to_choreo_memory: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Move {
    pub title: String,
    #[serde(default)]
    pub instruction: Instruction,
    pub goto_instructions: Vec<MoveGotoInstruction>,
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::utils::path::TenonPath;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("tenon-choreo-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative_path: &str, contents: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(relative_path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn built_in_choreo_resolves_from_embedded_markdown() {
        let choreos = load_system_choreos();
        let choreo = choreos
            .iter()
            .find(|choreo| choreo.id == "find_software_bug_root_cause")
            .unwrap();
        let step = &choreo.moves[0];

        assert_eq!(step.title, "Define");
        assert!(matches!(step.instruction, Instruction::Text(_)));
        assert!(
            step.instruction
                .resolve()
                .unwrap()
                .contains("Gather info to understand bug trigger")
        );
    }

    #[test]
    fn identifies_only_single_move_project_skills() {
        let mut choreo = Choreo {
            id: "test".into(),
            title: "Test".into(),
            description: String::new(),
            moves: vec![],
        };

        assert!(!choreo.is_project_skill());
        choreo.moves.push(Move {
            title: "Run".into(),
            instruction: Instruction::Text("Native".into()),
            goto_instructions: vec![],
        });
        assert!(!choreo.is_project_skill());
        choreo.moves[0].instruction = Instruction::ProjectSkill {
            base_path: TenonPath::new(".agents/skills/test", None::<PathBuf>),
        };
        assert!(choreo.is_project_skill());
        choreo.moves.push(choreo.moves[0].clone());
        assert!(!choreo.is_project_skill());
    }

    #[test]
    fn resolves_text_and_file_instruction_bodies() {
        let work = Workspace::new();
        let source = "---\ntitle: Test\n---\nStep <!-- hidden --> body\n";
        let text = Instruction::Text(source.into());
        let file = work.write("move.md", source);
        let file_instruction = Instruction::File { file: file.clone() };

        assert_eq!(text.resolve().unwrap(), "Step body\n");
        assert_eq!(file_instruction.resolve().unwrap(), "Step body\n");

        fs::write(file, "Updated file body\n").unwrap();

        assert_eq!(file_instruction.resolve().unwrap(), "Updated file body\n");
    }

    #[test]
    fn file_instruction_parse_error_names_file_and_cause() {
        let work = Workspace::new();
        let file = work.write("invalid.md", "---\ntitle: [broken\n---\nBody\n");

        let error = Instruction::File { file }
            .resolve()
            .unwrap_err()
            .to_string();
        assert!(error.contains("failed to parse Markdown file"), "{error}");
        assert!(error.contains("invalid.md"), "{error}");
        assert!(error.contains("invalid YAML frontmatter"), "{error}");
        assert!(
            error.contains("did not find expected ',' or ']'"),
            "{error}"
        );
    }

    #[test]
    fn resolves_project_skill_body_and_errors_on_invalid_skill_markdown() {
        let work = Workspace::new();
        let skill = Instruction::ProjectSkill {
            base_path: TenonPath::new(".agents/skills/test", Some(&work.0)),
        };
        let relative = ".agents/skills/test/SKILL.md";

        work.write(
            relative,
            "---\nname: test\ndescription: Test\n---\nRun the skill\n",
        );
        assert_eq!(skill.resolve().unwrap(), "Run the skill\n");

        work.write(relative, "<!-- only a comment -->\n");
        let error = skill.resolve().unwrap_err().to_string();
        assert!(
            error.contains("Expected './.agents/skills/test/SKILL.md' to have a non-empty body"),
            "{error}"
        );

        work.write(relative, "---\nname: [broken\n---\nBody\n");
        let error = skill.resolve().unwrap_err().to_string();
        assert!(
            error.contains("Failed to parse instruction file './.agents/skills/test/SKILL.md'"),
            "{error}"
        );
        assert!(
            error.contains("did not find expected ',' or ']'"),
            "{error}"
        );
    }
}
