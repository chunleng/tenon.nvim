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
    File(PathBuf),
}

/// One piece of content a source resolves to: the preset, or one configured file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectiveEntry {
    /// The preset id, or the file path as configured.
    pub id: String,
    pub body: DirectiveBody,
}

/// The content of a resolved entry. The prompt builder applies only `Content`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectiveBody {
    /// The Markdown body with frontmatter and HTML comments stripped.
    Content(String),
    /// The configured file does not exist.
    Missing,
    /// The content is empty once frontmatter and HTML comments are stripped.
    Empty,
}

impl DirectiveSource {
    /// Resolve the source into one entry per piece of content it configures:
    /// a single preset entry, or one entry per configured file.
    ///
    /// Every source is parsed as Markdown through `TenonMarkdown`, stripping
    /// YAML frontmatter and HTML comments. A preset file that is missing or
    /// empty returns an error, as does a file that cannot be read or parsed;
    /// these errors carry the file path and YAML cause.
    pub fn resolve_entries(&self) -> Result<Vec<DirectiveEntry>> {
        match self {
            DirectiveSource::File { paths } => paths
                .iter()
                .map(|path| {
                    Ok(DirectiveEntry {
                        id: path.display().to_string(),
                        body: parse_file_body(path)?,
                    })
                })
                .collect(),
            DirectiveSource::Preset { id, content } => {
                let body = match content {
                    PresetContent::Text(value) => {
                        content_or_empty(TenonMarkdown::parse(value)?.body)
                    }
                    PresetContent::File(path) => match parse_file_body(path)? {
                        DirectiveBody::Content(body) => DirectiveBody::Content(body),
                        _ => {
                            return Err(anyhow!(
                                "Preset file not found or empty: {}",
                                path.display()
                            ));
                        }
                    },
                };
                Ok(vec![DirectiveEntry {
                    id: id.clone(),
                    body,
                }])
            }
        }
    }

    /// Resolve the source into its final XML string format.
    ///
    /// Emits one `<directive file="...">` tag per file entry and a single
    /// `<directive preset="...">` tag per preset, each carrying the parsed
    /// body. Entries without content emit no tag. The condition, when present,
    /// is emitted as an attribute on every produced tag.
    pub fn resolve(&self, condition: Option<&str>) -> Result<String> {
        let cond_attr = condition
            .map(|c| format!(r#" condition="{}""#, c))
            .unwrap_or_default();
        let attribute = match self {
            DirectiveSource::File { .. } => "file",
            DirectiveSource::Preset { .. } => "preset",
        };
        let tags = self
            .resolve_entries()?
            .into_iter()
            .filter_map(|DirectiveEntry { id, body }| match body {
                DirectiveBody::Content(body) => Some(format!(
                    "<directive{cond_attr} {attribute}=\"{id}\">{body}</directive>"
                )),
                DirectiveBody::Missing | DirectiveBody::Empty => None,
            })
            .collect::<Vec<_>>();
        Ok(tags.join("\n"))
    }
}

/// Parses a Markdown file through `TenonMarkdown`, resolving relative paths
/// against the current working directory.
fn parse_file_body(path: &Path) -> Result<DirectiveBody> {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if !resolved.exists() {
        return Ok(DirectiveBody::Missing);
    }
    Ok(content_or_empty(TenonMarkdown::parse_file(&resolved)?.body))
}

fn content_or_empty(body: String) -> DirectiveBody {
    if body.trim().is_empty() {
        DirectiveBody::Empty
    } else {
        DirectiveBody::Content(body)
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
    fn resolve_entries_reports_content_missing_and_empty_per_configured_file() {
        let existing = write_temp_file(
            "entries_existing",
            "---\ntitle: Internal\n---\ncontent <!-- hidden -->tail\n",
        );
        let empty = write_temp_file("entries_empty", "<!-- only a comment -->\n");
        let missing = std::env::temp_dir().join("tenon_directive_entries_missing_nonexistent");
        let source = DirectiveSource::File {
            paths: vec![missing.clone(), empty.clone(), existing.clone()],
        };
        assert_eq!(
            source.resolve_entries().unwrap(),
            vec![
                DirectiveEntry {
                    id: missing.display().to_string(),
                    body: DirectiveBody::Missing,
                },
                DirectiveEntry {
                    id: empty.display().to_string(),
                    body: DirectiveBody::Empty,
                },
                DirectiveEntry {
                    id: existing.display().to_string(),
                    body: DirectiveBody::Content("content tail\n".into()),
                },
            ]
        );

        let source = DirectiveSource::Preset {
            id: "Custom".into(),
            content: PresetContent::Text("<!-- only a comment -->\n".into()),
        };
        assert_eq!(
            source.resolve_entries().unwrap(),
            vec![DirectiveEntry {
                id: "Custom".into(),
                body: DirectiveBody::Empty,
            }]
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
