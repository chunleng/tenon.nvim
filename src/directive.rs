use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Result, anyhow};

use crate::utils::markdown::TenonMarkdown;

/// Describes where a directive's content comes from: user files or a named
/// registry preset.
#[derive(Debug, Clone)]
pub enum DirectiveSource {
    /// File paths. Relative paths are resolved against the current working directory.
    /// Each file resolves into its own `<directive>` tag.
    File { paths: Vec<PathBuf> },

    /// A registry preset identified by an id, with inline text or file content.
    Preset { id: String, content: PresetContent },
}

/// The content of a registry preset: inline text or a preset file.
#[derive(Debug, Clone)]
pub enum PresetContent {
    /// Inline text.
    Text(String),

    /// A preset file path.
    #[allow(dead_code, reason = "Keep support for runtime file-backed presets")]
    File(PathBuf),
}

impl DirectiveSource {
    /// Resolve the source into its final XML string format.
    ///
    /// Every source is parsed as Markdown through `TenonMarkdown`, stripping
    /// YAML frontmatter and HTML comments; only the parsed body is injected
    /// as tag content. Parse failures return errors carrying the file path
    /// and YAML cause.
    ///
    /// - `File` emits one `<directive file="...">` tag per file, skipping
    ///   missing files and bodies that strip to empty.
    /// - `Preset` emits a single `<directive preset="...">` tag; inline text
    ///   that strips to an empty body emits no tag, and a preset file that
    ///   is missing, empty, or strips to an empty body returns an error.
    ///
    /// The condition, when present, is emitted as an attribute on every
    /// produced tag.
    pub fn resolve(&self, condition: Option<&str>) -> Result<String> {
        let cond_attr = condition
            .map(|c| format!(r#" condition="{}""#, c))
            .unwrap_or_default();
        match self {
            DirectiveSource::File { paths } => {
                let mut tags = Vec::new();
                for path in paths {
                    if let Some(body) = parse_file_body(path)? {
                        tags.push(format!(
                            "<directive{} file=\"{}\">{}</directive>",
                            cond_attr,
                            path.display(),
                            body
                        ));
                    }
                }
                Ok(tags.join("\n"))
            }
            DirectiveSource::Preset { id, content } => {
                let body = match content {
                    PresetContent::Text(value) => {
                        let body = TenonMarkdown::parse(value)?.body;
                        if body.trim().is_empty() {
                            return Ok(String::new());
                        }
                        body
                    }
                    PresetContent::File(path) => {
                        let Some(body) = parse_file_body(path)? else {
                            return Err(anyhow!(
                                "Preset file not found or empty: {}",
                                path.display()
                            ));
                        };
                        body
                    }
                };
                Ok(format!(
                    "<directive{} preset=\"{}\">{}</directive>",
                    cond_attr, id, body
                ))
            }
        }
    }
}

/// Parses a Markdown file through `TenonMarkdown`, resolving relative paths
/// against the current working directory. Returns `None` when the file is
/// missing or its body is empty after frontmatter and comment stripping.
fn parse_file_body(path: &Path) -> Result<Option<String>> {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if !resolved.exists() {
        return Ok(None);
    }
    let document = TenonMarkdown::parse_file(&resolved)?;
    if document.body.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(document.body))
    }
}

/// A directive with an optional condition for conditional application.
///
/// Wraps a `DirectiveSource` with an optional condition that determines
/// when the directive should be applied. When resolved, outputs XML format.
#[derive(Debug, Clone)]
pub struct Directive {
    /// Optional condition for conditional directive application.
    pub condition: Option<String>,
    /// The source of the directive content.
    pub source: DirectiveSource,
}

impl Directive {
    /// Resolve the directive into its final XML string format.
    ///
    /// Delegates to the source; the condition, when present, is emitted as an
    /// attribute on every produced tag.
    pub fn resolve(&self) -> Result<String> {
        self.source.resolve(self.condition.as_deref())
    }
}

const TENON_CONSTITUTION_ID: &str = "Tenon Constitution";

fn text_preset(id: &str, text: &str) -> Directive {
    Directive {
        condition: None,
        source: DirectiveSource::Preset {
            id: id.into(),
            content: PresetContent::Text(text.into()),
        },
    }
}

pub(crate) fn tenon_constitution() -> Directive {
    text_preset(
        TENON_CONSTITUTION_ID,
        include_str!("../markdown/directive/tenon_constitution.md"),
    )
}

/// Returns the handcrafted system directive entries.
pub fn load_system_directives() -> HashMap<String, Directive> {
    let mut map = HashMap::new();

    map.insert(
        "AGENTS.md".into(),
        Directive {
            condition: None,
            source: DirectiveSource::File {
                paths: vec![
                    PathBuf::from("./AGENTS.md"),
                    PathBuf::from("./AGENTS.local.md"),
                ],
            },
        },
    );

    for (id, text) in [
        (
            "No Perfect Solution Attitude",
            include_str!("../markdown/directive/no_perfect_solution_attitude.md"),
        ),
        (
            "Read First Attitude",
            include_str!("../markdown/directive/read_first_attitude.md"),
        ),
        (
            "YAGNI Attitude",
            include_str!("../markdown/directive/yagni_attitude.md"),
        ),
        (
            "Bug Isolation",
            include_str!("../markdown/directive/bug_isolation.md"),
        ),
        (
            "Prompt Editing Basics",
            include_str!("../markdown/directive/prompt_editing_basics.md"),
        ),
        (
            "Prompting Basics",
            include_str!("../markdown/directive/prompting_basics.md"),
        ),
        (
            "Code Comment Basics",
            include_str!("../markdown/directive/code_comment_basics.md"),
        ),
        (
            "Testing Basics",
            include_str!("../markdown/directive/testing_basics.md"),
        ),
        (
            "Respect Writing Intent",
            include_str!("../markdown/directive/respect_writing_intent.md"),
        ),
        (
            "Speak With Facts",
            include_str!("../markdown/directive/speak_with_facts.md"),
        ),
    ] {
        map.insert(id.into(), text_preset(id, text));
    }
    map.insert(TENON_CONSTITUTION_ID.into(), tenon_constitution());

    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp_file(name: &str, content: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("tenon_directive_{}_{}", name, std::process::id()));
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn resolve_text_preset_wraps_in_directive_tag() {
        let source = DirectiveSource::Preset {
            id: "Custom".into(),
            content: PresetContent::Text(
                "---\ntitle: Internal\n---\nbe <!-- hide this --> careful\n".into(),
            ),
        };
        let resolved = source.resolve(None).unwrap();
        assert_eq!(
            resolved,
            "<directive preset=\"Custom\">be careful\n</directive>"
        );
    }

    #[test]
    fn resolve_text_preset_includes_condition_attribute() {
        let source = DirectiveSource::Preset {
            id: "Custom".into(),
            content: PresetContent::Text("be careful".into()),
        };
        let resolved = source.resolve(Some("when coding")).unwrap();
        assert_eq!(
            resolved,
            r#"<directive condition="when coding" preset="Custom">be careful</directive>"#
        );
    }

    #[test]
    fn resolve_file_emits_one_tag_per_file() {
        let a = write_temp_file("file_a", "content a");
        let b = write_temp_file("file_b", "content b");
        let source = DirectiveSource::File {
            paths: vec![a.clone(), b.clone()],
        };
        let resolved = source.resolve(None).unwrap();
        assert_eq!(
            resolved,
            format!(
                "<directive file=\"{}\">content a</directive>\n<directive file=\"{}\">content b</directive>",
                a.display(),
                b.display()
            )
        );
    }

    #[test]
    fn resolve_file_skips_missing_empty_and_comment_only_files() {
        let existing = write_temp_file("file_existing", "content");
        let empty = write_temp_file("file_empty", "");
        let comment_only = write_temp_file("file_comment_only", "<!-- only a comment -->\n");
        let missing = std::env::temp_dir().join("tenon_directive_missing_nonexistent");
        let source = DirectiveSource::File {
            paths: vec![missing, empty, comment_only, existing.clone()],
        };
        let resolved = source.resolve(None).unwrap();
        assert_eq!(
            resolved,
            format!(
                "<directive file=\"{}\">content</directive>",
                existing.display()
            )
        );
    }

    #[test]
    fn resolve_preset_emits_id_tag() {
        let file = write_temp_file("preset_file", "preset content");
        let source = DirectiveSource::Preset {
            id: "YAGNI Attitude".into(),
            content: PresetContent::File(file),
        };
        let resolved = source.resolve(Some("when making code changes")).unwrap();
        assert_eq!(
            resolved,
            r#"<directive condition="when making code changes" preset="YAGNI Attitude">preset content</directive>"#
        );
    }

    #[test]
    fn resolve_preset_missing_file_returns_error() {
        let missing = std::env::temp_dir().join("tenon_directive_preset_missing_nonexistent");
        let source = DirectiveSource::Preset {
            id: "X".into(),
            content: PresetContent::File(missing.clone()),
        };
        let err = source.resolve(None).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("Preset file not found or empty: {}", missing.display())
        );
    }

    #[test]
    fn resolve_preset_file_errors_when_body_strips_to_empty() {
        let comment_only = write_temp_file("preset_comment_only", "<!-- only a comment -->\n");
        let source = DirectiveSource::Preset {
            id: "X".into(),
            content: PresetContent::File(comment_only.clone()),
        };
        let err = source.resolve(None).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("Preset file not found or empty: {}", comment_only.display())
        );
    }

    #[test]
    fn resolve_preset_file_parse_error_names_file_and_cause() {
        let file = write_temp_file("preset_invalid_yaml", "---\ntitle: [broken\n---\nBody\n");
        let source = DirectiveSource::Preset {
            id: "X".into(),
            content: PresetContent::File(file.clone()),
        };
        let err = source.resolve(None).unwrap_err();
        let message = err.to_string();
        assert!(message.contains(&file.display().to_string()), "{message}");
        assert!(message.contains("invalid YAML frontmatter"), "{message}");
        assert!(
            message.contains("did not find expected ',' or ']'"),
            "{message}"
        );
    }

    fn run_in_workspace(test: &str) -> bool {
        const CHILD_ENV: &str = "TENON_DIRECTIVE_WORKSPACE_TEST";
        if std::env::var_os(CHILD_ENV).is_some() {
            return true;
        }
        let dir = std::env::temp_dir().join(format!("tenon-directive-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(format!("directive::tests::{test}"))
            .env(CHILD_ENV, "1")
            .current_dir(&dir)
            .status();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(status.unwrap().success());
        false
    }

    #[test]
    fn built_in_presets_resolve_independently_of_project_files() {
        if !run_in_workspace("built_in_presets_resolve_independently_of_project_files") {
            return;
        }

        let registry = crate::get_directive_registry();
        let constitution = &registry["Tenon Constitution"];
        assert!(matches!(
            &constitution.source,
            DirectiveSource::Preset {
                content: PresetContent::Text(_),
                ..
            }
        ));
        let original = constitution.resolve().unwrap();
        let body = original
            .strip_prefix("<directive preset=\"Tenon Constitution\">")
            .and_then(|rest| rest.strip_suffix("</directive>"))
            .unwrap();
        assert!(body.contains("You are running on Tenon"));

        std::fs::create_dir_all("markdown/directive").unwrap();
        std::fs::write("markdown/directive/tenon_constitution.md", [0xff]).unwrap();
        std::fs::write("AGENTS.md", "Project <!-- internal --> instructions").unwrap();
        std::fs::write(
            "AGENTS.local.md",
            "---\ntitle: Local\n---\nLocal instructions",
        )
        .unwrap();

        assert_eq!(constitution.resolve().unwrap(), original);
        let project = &registry["AGENTS.md"];
        assert_eq!(
            project.resolve().unwrap(),
            concat!(
                "<directive file=\"./AGENTS.md\">Project instructions</directive>\n",
                "<directive file=\"./AGENTS.local.md\">Local instructions</directive>",
            )
        );

        std::fs::write("AGENTS.local.md", "Updated local instructions").unwrap();

        assert!(
            project
                .resolve()
                .unwrap()
                .contains("Updated local instructions")
        );
    }
}
