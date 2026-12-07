use std::path::{Path, PathBuf};

use super::DependencySource;
use crate::utils::path::TenonPath;
use rig::tool::ToolExecutionError;

pub fn validate_rust_dependency(
    dep_name: &str,
    dep_version: Option<&str>,
) -> Result<String, ToolExecutionError> {
    let cwd = std::env::current_dir()
        .map_err(|e| ToolExecutionError::other(format!("Cannot get current directory: {e}")))?;
    validate_rust_dependency_at(&cwd, dep_name, dep_version)
}

fn validate_rust_dependency_at(
    root: &Path,
    dep_name: &str,
    dep_version: Option<&str>,
) -> Result<String, ToolExecutionError> {
    if !root.join("Cargo.toml").is_file() {
        return Err(ToolExecutionError::not_found(
            "Not a Rust project: Cargo.toml not found in current directory".to_string(),
        ));
    }

    let metadata = cargo_metadata(root)?;

    let versions: Vec<String> = metadata
        .get("packages")
        .and_then(|v| v.as_array())
        .map(|packages| {
            packages
                .iter()
                .filter_map(|pkg| {
                    if pkg.get("name").and_then(|v| v.as_str()) == Some(dep_name) {
                        pkg.get("version")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    select_rust_version(dep_name, &versions, dep_version)
}

fn cargo_metadata(root: &Path) -> Result<serde_json::Value, ToolExecutionError> {
    let output = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1"])
        .current_dir(root)
        .output()
        .map_err(|e| ToolExecutionError::other(format!("Failed to run cargo metadata: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ToolExecutionError::other(format!(
            "cargo metadata failed: {}",
            stderr.trim()
        )));
    }

    serde_json::from_slice(&output.stdout).map_err(|e| {
        ToolExecutionError::other(format!("Failed to parse cargo metadata output: {e}"))
    })
}

fn select_rust_version(
    dep_name: &str,
    versions: &[String],
    requested: Option<&str>,
) -> Result<String, ToolExecutionError> {
    if versions.is_empty() {
        return Err(ToolExecutionError::not_found(format!(
            "Dependency '{}' not found in the resolved dependency graph.",
            dep_name
        )));
    }

    match requested {
        Some(requested) => {
            if !versions.iter().any(|v| v == requested) {
                return Err(ToolExecutionError::invalid_args(format!(
                    "Version mismatch: requested '{}' but the resolved dependency graph has: {}",
                    requested,
                    versions.join(", ")
                )));
            }
            Ok(requested.to_string())
        }
        None => {
            if versions.len() > 1 {
                return Err(ToolExecutionError::invalid_args(format!(
                    "Multiple versions of '{}' in the resolved dependency graph: {}. \
                     Specify which version to search.",
                    dep_name,
                    versions.join(", ")
                )));
            }
            Ok(versions[0].clone())
        }
    }
}

pub(super) fn resolve_rust_source(
    dep_name: &str,
    dep_version: &str,
) -> Result<DependencySource, ToolExecutionError> {
    let cwd = std::env::current_dir()
        .map_err(|e| ToolExecutionError::other(format!("Cannot get current directory: {e}")))?;
    let metadata = cargo_metadata(&cwd)?;

    let manifest_path = metadata
        .get("packages")
        .and_then(|v| v.as_array())
        .and_then(|packages| {
            packages.iter().find_map(|pkg| {
                let name_match = pkg.get("name").and_then(|v| v.as_str()) == Some(dep_name);
                let version_match =
                    pkg.get("version").and_then(|v| v.as_str()) == Some(dep_version);
                if name_match && version_match {
                    pkg.get("manifest_path")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| {
            ToolExecutionError::not_found(format!(
                "Dependency {} {} not found in cargo metadata",
                dep_name, dep_version
            ))
        })?;

    let source_dir = PathBuf::from(&manifest_path)
        .parent()
        .ok_or_else(|| {
            ToolExecutionError::other(format!(
                "Cannot determine parent directory of manifest_path: {}",
                TenonPath::with_cwd(&manifest_path)
            ))
        })?
        .to_path_buf();

    if !source_dir.exists() {
        return Err(ToolExecutionError::not_found(format!(
            "Dependency source directory not found: {}",
            TenonPath::with_cwd(source_dir.to_string_lossy())
        )));
    }

    Ok(DependencySource {
        root: source_dir,
        allowed_files: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Project(PathBuf);

    impl Project {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("tenon-rust-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, content: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn manifest(&self, relative: &str, lines: &[&str]) {
            self.write(relative, &lines.join("\n"));
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn requires_manifest_in_root_only() {
        let project = Project::new();
        project.manifest(
            "Cargo.toml",
            &["[package]", "name = 'parent'", "version = '0.1.0'"],
        );
        project.write("src/lib.rs", "");
        let member = project.0.join("member");
        fs::create_dir_all(&member).unwrap();

        // A parent Cargo.toml must not be found by walking upward.
        let error = validate_rust_dependency_at(&member, "parent", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Not a Rust project"), "got: {error}");
        assert!(error.contains("Cargo.toml not found"), "got: {error}");
        assert!(!error.contains("Cargo.lock"), "got: {error}");
        assert!(!error.contains("cargo build"), "got: {error}");
    }

    #[test]
    fn detection_depends_on_manifest_presence_not_metadata_success() {
        let project = Project::new();
        project.write("Cargo.toml", "[broken");
        let error = validate_rust_dependency_at(&project.0, "anything", None)
            .unwrap_err()
            .to_string();
        // Detection passed (manifest present); the failure comes from resolution.
        assert!(!error.contains("Not a Rust project"), "got: {error}");
        assert!(error.contains("cargo metadata failed"), "got: {error}");
        assert!(!error.contains("Cargo.lock"), "got: {error}");
        assert!(!error.contains("cargo build"), "got: {error}");
    }

    #[test]
    fn resolves_versions_from_graph_without_lockfile() {
        let project = Project::new();
        project.manifest(
            "Cargo.toml",
            &[
                "[package]",
                "name = 'root'",
                "version = '0.1.0'",
                "edition = '2021'",
                "[dependencies]",
                "direct-dep = { path = 'direct-dep' }",
            ],
        );
        project.write("src/lib.rs", "");
        project.manifest(
            "direct-dep/Cargo.toml",
            &[
                "[package]",
                "name = 'direct-dep'",
                "version = '0.3.0'",
                "edition = '2021'",
                "[dependencies]",
                "transitive-dep = { path = '../transitive-dep' }",
            ],
        );
        project.write("direct-dep/src/lib.rs", "");
        project.manifest(
            "transitive-dep/Cargo.toml",
            &[
                "[package]",
                "name = 'transitive-dep'",
                "version = '0.4.0'",
                "edition = '2021'",
            ],
        );
        project.write("transitive-dep/src/lib.rs", "");

        assert!(!project.0.join("Cargo.lock").exists());

        assert_eq!(
            validate_rust_dependency_at(&project.0, "direct-dep", None).unwrap(),
            "0.3.0"
        );
        // Transitive dependencies are part of the resolved graph too.
        assert_eq!(
            validate_rust_dependency_at(&project.0, "transitive-dep", None).unwrap(),
            "0.4.0"
        );
        assert_eq!(
            validate_rust_dependency_at(&project.0, "direct-dep", Some("0.3.0")).unwrap(),
            "0.3.0"
        );
        let mismatch = validate_rust_dependency_at(&project.0, "direct-dep", Some("9.9.9"))
            .unwrap_err()
            .to_string();
        assert!(mismatch.contains("Version mismatch"), "got: {mismatch}");
        assert!(!mismatch.contains("Cargo.lock"), "got: {mismatch}");
        assert!(!mismatch.contains("cargo build"), "got: {mismatch}");

        let missing = validate_rust_dependency_at(&project.0, "ghost", None)
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("not found in the resolved dependency graph"),
            "got: {missing}"
        );
        assert!(!missing.contains("Cargo.lock"), "got: {missing}");
    }

    #[test]
    fn resolves_from_workspace_member_without_local_lockfile() {
        let project = Project::new();
        project.manifest(
            "Cargo.toml",
            &["[workspace]", "members = ['member']", "resolver = '2'"],
        );
        project.manifest(
            "member/Cargo.toml",
            &[
                "[package]",
                "name = 'member'",
                "version = '0.1.0'",
                "edition = '2021'",
                "[dependencies]",
                "member-dep = { path = 'member-dep' }",
            ],
        );
        project.write("member/src/lib.rs", "");
        project.manifest(
            "member/member-dep/Cargo.toml",
            &[
                "[package]",
                "name = 'member-dep'",
                "version = '0.7.0'",
                "edition = '2021'",
            ],
        );
        project.write("member/member-dep/src/lib.rs", "");

        let member = project.0.join("member");
        assert!(member.join("Cargo.toml").is_file());
        assert!(!member.join("Cargo.lock").exists());

        assert_eq!(
            validate_rust_dependency_at(&member, "member-dep", None).unwrap(),
            "0.7.0"
        );
    }

    #[test]
    fn requires_explicit_version_for_multiple_graph_versions() {
        let project = Project::new();
        project.manifest(
            "Cargo.toml",
            &[
                "[package]",
                "name = 'root'",
                "version = '0.1.0'",
                "edition = '2021'",
                "[dependencies]",
                "shared_v1 = { package = 'shared', path = 'shared-v1' }",
                "shared_v2 = { package = 'shared', path = 'shared-v2' }",
            ],
        );
        project.write("src/lib.rs", "");
        project.manifest(
            "shared-v1/Cargo.toml",
            &[
                "[package]",
                "name = 'shared'",
                "version = '1.0.0'",
                "edition = '2021'",
            ],
        );
        project.write("shared-v1/src/lib.rs", "");
        project.manifest(
            "shared-v2/Cargo.toml",
            &[
                "[package]",
                "name = 'shared'",
                "version = '2.0.0'",
                "edition = '2021'",
            ],
        );
        project.write("shared-v2/src/lib.rs", "");

        let error = validate_rust_dependency_at(&project.0, "shared", None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Multiple versions"), "got: {error}");
        assert!(error.contains("1.0.0"), "got: {error}");
        assert!(error.contains("2.0.0"), "got: {error}");
        assert_eq!(
            validate_rust_dependency_at(&project.0, "shared", Some("2.0.0")).unwrap(),
            "2.0.0"
        );
    }

    #[test]
    fn validate_rust_resolves_version_from_metadata() {
        let version = validate_rust_dependency("toml", None).unwrap();
        assert!(
            version.starts_with("0.9."),
            "Should resolve exact version from cargo metadata, got: {}",
            version
        );
    }

    #[test]
    fn validate_then_resolve_rust_happy_path() {
        let version = validate_rust_dependency("toml", None).unwrap();
        let source = resolve_rust_source("toml", &version).unwrap();
        assert!(source.allowed_files.is_none());
        let path = source.root;
        assert!(
            path.exists(),
            "Resolved path should exist: {}",
            path.display()
        );
        assert!(path.is_dir(), "Resolved path should be a directory");
        assert!(
            path.to_string_lossy()
                .contains(&format!("toml-{}", version)),
            "Path should contain dep-version: {}",
            path.display()
        );
    }

    #[test]
    fn validate_rust_version_mismatch() {
        let result = validate_rust_dependency("toml", Some("0.0.0"));
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("Version mismatch"),
            "Should report version mismatch, got: {}",
            err
        );
    }

    #[test]
    fn validate_rust_dependency_not_found() {
        let result = validate_rust_dependency("nonexistent_dep_xyz", Some("1.0.0"));
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("not found in the resolved dependency graph"),
            "Should report dependency not found, got: {}",
            err
        );
        assert!(!err.contains("Cargo.lock"), "got: {}", err);
    }

    #[test]
    fn select_rust_version_picks_only_or_requested_version() {
        let only = vec!["0.9.0".to_string()];
        assert_eq!(select_rust_version("toml", &only, None).unwrap(), "0.9.0");
        assert_eq!(
            select_rust_version("toml", &only, Some("0.9.0")).unwrap(),
            "0.9.0"
        );

        let multiple = vec!["1.0.0".to_string(), "2.0.0".to_string()];
        assert_eq!(
            select_rust_version("serde", &multiple, Some("2.0.0")).unwrap(),
            "2.0.0"
        );
    }

    #[test]
    fn select_rust_version_errors_are_lockfile_free() {
        let multiple = vec!["1.0.0".to_string(), "2.0.0".to_string()];
        let ambiguous = select_rust_version("serde", &multiple, None)
            .unwrap_err()
            .to_string();
        assert!(
            ambiguous.contains("Multiple versions"),
            "got: {}",
            ambiguous
        );
        assert!(
            ambiguous.contains("resolved dependency graph"),
            "got: {}",
            ambiguous
        );

        let mismatch = select_rust_version("serde", &multiple, Some("9.9.9"))
            .unwrap_err()
            .to_string();
        assert!(mismatch.contains("Version mismatch"), "got: {}", mismatch);

        let missing = select_rust_version("ghost", &[], None)
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("not found in the resolved dependency graph"),
            "got: {}",
            missing
        );

        for error in [ambiguous, mismatch, missing] {
            assert!(!error.contains("Cargo.lock"), "got: {}", error);
            assert!(!error.contains("cargo build"), "got: {}", error);
        }
    }

    #[test]
    fn resolve_git_dependency() {
        // nvim-oxi is a real git dependency in this project
        let version = validate_rust_dependency("nvim-oxi", None).unwrap();
        let source = resolve_rust_source("nvim-oxi", &version).unwrap();
        assert!(source.allowed_files.is_none());
        let path = source.root;
        assert!(
            path.exists(),
            "Resolved git checkout should exist: {}",
            path.display()
        );
        assert!(path.is_dir(), "Resolved git checkout should be a directory");
    }
}
