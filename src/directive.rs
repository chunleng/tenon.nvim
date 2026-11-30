use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Result, anyhow};

use crate::utils::{markdown::TenonMarkdown, plugin_path};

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

pub static DIRECTIVE_BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn directive_path(relative: impl AsRef<Path>) -> PathBuf {
    DIRECTIVE_BASE
        .get_or_init(|| plugin_path(PathBuf::from("markdown/directive")))
        .join(relative)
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

    map.insert(
        "No Perfect Solution Attitude".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "No Perfect Solution Attitude".into(),
                content: PresetContent::File(directive_path("no_perfect_solution_attitude.md")),
            },
        },
    );

    map.insert(
        "Read First Attitude".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Read First Attitude".into(),
                content: PresetContent::File(directive_path("read_first_attitude.md")),
            },
        },
    );

    map.insert(
        "YAGNI Attitude".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "YAGNI Attitude".into(),
                content: PresetContent::File(directive_path("yagni_attitude.md")),
            },
        },
    );

    map.insert(
        "Fix Software Bug Process".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Fix Software Bug Process".into(),
                content: PresetContent::File(directive_path("fix_software_bug_process.md")),
            },
        },
    );

    map.insert(
        "Bug Isolation".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Bug Isolation".into(),
                content: PresetContent::File(directive_path("bug_isolation.md")),
            },
        },
    );

    map.insert(
        "Prompt Editing Basics".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Prompt Editing Basics".into(),
                content: PresetContent::File(directive_path("prompt_editing_basics.md")),
            },
        },
    );

    map.insert(
        "Prompting Basics".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Prompting Basics".into(),
                content: PresetContent::File(directive_path("prompting_basics.md")),
            },
        },
    );

    map.insert(
        "Code Comment Basics".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Code Comment Basics".into(),
                content: PresetContent::File(directive_path("code_comment_basics.md")),
            },
        },
    );

    map.insert(
        "Testing Basics".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Testing Basics".into(),
                content: PresetContent::File(directive_path("testing_basics.md")),
            },
        },
    );

    map.insert(
        "Respect Writing Intent".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Respect Writing Intent".into(),
                content: PresetContent::File(directive_path("respect_writing_intent.md")),
            },
        },
    );

    map.insert(
        "Speak With Facts".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Speak With Facts".into(),
                content: PresetContent::File(directive_path("speak_with_facts.md")),
            },
        },
    );

    map.insert(
        "Tenon Constitution".into(),
        Directive {
            condition: None,
            source: DirectiveSource::Preset {
                id: "Tenon Constitution".into(),
                content: PresetContent::File(directive_path("tenon_constitution.md")),
            },
        },
    );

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
            content: PresetContent::Text("be careful".into()),
        };
        let resolved = source.resolve(None).unwrap();
        assert_eq!(
            resolved,
            "<directive preset=\"Custom\">be careful</directive>"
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

    #[test]
    fn load_system_directives_agents_md_stays_file_others_preset() {
        let _ = crate::utils::PLUGIN_ROOT.set(PathBuf::from("."));
        let map = load_system_directives();
        assert!(matches!(
            &map["AGENTS.md"].source,
            DirectiveSource::File { .. }
        ));
        assert!(matches!(
            &map["YAGNI Attitude"].source,
            DirectiveSource::Preset { id, .. } if id == "YAGNI Attitude"
        ));
    }
}
