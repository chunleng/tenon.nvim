use crate::utils::has_hidden_component;
use ignore::WalkBuilder;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Whether a file read needs a gate, and why.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ReadGate {
    Free,
    Hidden,
    Gitignored,
}

/// Decides the approval/redaction gate for a file.
///
/// Inside a git working tree, gitignore visibility decides: a path the repo
/// does not ignore is `Free` (hidden or not), an ignored one is `Gitignored`.
/// `.git` internals and the `.git` marker itself are always `Hidden`. Outside
/// a working tree, or when repo/ignore status is indeterminate, the decision
/// falls back to today's hidden-component gate on `hidden_basis` (`Hidden`
/// when it has a hidden component, else `Free`).
pub fn read_gate(resolved_path: &Path, hidden_basis: &Path) -> ReadGate {
    let hidden_gate = || {
        if has_hidden_component(hidden_basis) {
            ReadGate::Hidden
        } else {
            ReadGate::Free
        }
    };

    let Ok(canonical) = std::fs::canonicalize(resolved_path) else {
        return hidden_gate();
    };
    let Some(repo_root) = find_git_root(&canonical) else {
        return hidden_gate();
    };

    if has_git_component(&canonical) {
        return ReadGate::Hidden;
    }

    match visibility(&repo_root, &canonical) {
        Visibility::Visible => ReadGate::Free,
        Visibility::Ignored => ReadGate::Gitignored,
    }
}

/// Nearest ancestor containing a `.git` marker. A `.git` file (linked worktree
/// or submodule) counts alongside a `.git` directory; an unresolvable marker
/// is not a repo.
fn find_git_root(canonical: &Path) -> Option<PathBuf> {
    canonical.ancestors().find_map(|dir| {
        std::fs::metadata(dir.join(".git"))
            .ok()
            .filter(|meta| meta.is_dir() || meta.is_file())
            .map(|_| dir.to_path_buf())
    })
}

/// Whether `path` is the `.git` marker itself or lies inside a `.git` directory
/// (in any repo, e.g. a nested `git_b/.git/config`). Checked only on paths
/// that resolve inside a working tree.
fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == ".git")
}

enum Visibility {
    Visible,
    Ignored,
}

/// Whether the read tools' walker would surface `target` when rooted at
/// `repo_root`. Rooting at the repo root is required so a `.gitignore` there
/// can prune an ignored ancestor directory of the target; `filter_entry` keeps
/// the walk on the target's ancestor chain.
///
/// `Err` items are ignored: the walker yields them for unrelated siblings too
/// (e.g. a dangling symlink), while `canonicalize` already proved the target
/// and its ancestors are reachable. A target the walker never yields is
/// therefore gitignored, not an indeterminate status.
fn visibility(repo_root: &Path, target: &Path) -> Visibility {
    let chain = ancestor_chain(target, repo_root);
    let mut walker = WalkBuilder::new(repo_root);
    walker
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .hidden(false)
        .follow_links(true)
        .require_git(true);
    walker.filter_entry(move |entry| chain.contains(entry.path()));

    // Any yielded entry counts, directories included: an ignored directory is
    // pruned by the walk and a visible one is yielded like a file.
    for entry in walker.build().flatten() {
        if entry.path() == target {
            return Visibility::Visible;
        }
    }

    Visibility::Ignored
}

fn ancestor_chain(target: &Path, repo_root: &Path) -> HashSet<PathBuf> {
    let mut chain = HashSet::new();
    let mut current = Some(target);
    while let Some(path) = current {
        chain.insert(path.to_path_buf());
        if path == repo_root {
            break;
        }
        current = path.parent();
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "tenon_read_gate_{}_{}",
                tag,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn repo(tag: &str) -> Self {
            let fixture = Self::new(tag);
            std::fs::create_dir_all(fixture.0.join(".git")).unwrap();
            fixture
        }

        fn write(&self, rel: &str, content: &str) {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, content).unwrap();
        }

        fn gate(&self, rel: &str) -> ReadGate {
            read_gate(&self.0.join(rel), Path::new(rel))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn in_repo_decides_by_ignore_only() {
        // No index exists, so every file is untracked: a hidden, non-ignored
        // file is free even though it is hidden and untracked.
        let fixture = Fixture::repo("ignore_only");
        fixture.write(".gitignore", "secret.txt\n.hidden_secret\n");
        fixture.write(".probe_hidden", "env");
        fixture.write("normal.txt", "normal");
        fixture.write("secret.txt", "secret");
        fixture.write(".hidden_secret", "hidden secret");

        assert_eq!(fixture.gate(".probe_hidden"), ReadGate::Free);
        assert_eq!(fixture.gate("normal.txt"), ReadGate::Free);
        assert_eq!(fixture.gate("secret.txt"), ReadGate::Gitignored);
        assert_eq!(fixture.gate(".hidden_secret"), ReadGate::Gitignored);
    }

    #[test]
    fn repo_root_gitignore_honors_nested_and_dir_patterns() {
        let fixture = Fixture::repo("nested");
        fixture.write(".gitignore", "*.log\nbuild/\n");
        fixture.write("sub/deep.log", "nested file ignored by root *.log");
        fixture.write("build/out.txt", "file under a dir-only ignore pattern");
        fixture.write("src/main.txt", "visible");

        assert_eq!(fixture.gate("sub/deep.log"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("build/out.txt"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("src/main.txt"), ReadGate::Free);
    }

    #[test]
    fn nested_gitignore_exclude_and_ignore_layers() {
        let fixture = Fixture::repo("layers");
        fixture.write("sub/.gitignore", "local.txt\n");
        fixture.write(".git/info/exclude", "excluded.txt\n");
        fixture.write(".ignore", "ignored.txt\n");
        fixture.write("sub/local.txt", "nested gitignore");
        fixture.write("excluded.txt", "info/exclude");
        fixture.write("ignored.txt", ".ignore file");
        fixture.write("ok.txt", "control");

        assert_eq!(fixture.gate("sub/local.txt"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("excluded.txt"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("ignored.txt"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("ok.txt"), ReadGate::Free);
    }

    #[test]
    fn directories_classified_by_ignore_too() {
        let fixture = Fixture::repo("dirs");
        fixture.write(".gitignore", "build/\n");
        std::fs::create_dir_all(fixture.0.join("build")).unwrap();
        std::fs::create_dir_all(fixture.0.join("src")).unwrap();

        // An ignored directory is pruned by the walk; a visible one is
        // yielded like a file.
        assert_eq!(fixture.gate("build"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("src"), ReadGate::Free);
    }

    #[cfg(unix)]
    #[test]
    fn unrelated_walk_error_does_not_free_gitignored_file() {
        let fixture = Fixture::repo("walk_err");
        fixture.write(".gitignore", "secret.txt\n");
        fixture.write("secret.txt", "secret");
        fixture.write("visible.txt", "visible");
        // A dangling symlink makes the walker yield an Err for an unrelated
        // sibling; that must not change the gate decision for other files.
        std::os::unix::fs::symlink("nonexistent-target", fixture.0.join("dangling")).unwrap();

        assert_eq!(fixture.gate("secret.txt"), ReadGate::Gitignored);
        assert_eq!(fixture.gate("visible.txt"), ReadGate::Free);
    }

    #[cfg(unix)]
    #[test]
    fn unresolvable_git_marker_falls_back_to_hidden_gate() {
        // A dangling `.git` symlink looks like a marker but cannot be resolved.
        // It must not count as a repo, otherwise a hidden file here would be
        // wrongly exempted through the in-repo path.
        let fixture = Fixture::new("broken_marker");
        fixture.write(".probe_hidden", "env");
        fixture.write("normal.txt", "normal");
        std::os::unix::fs::symlink("nonexistent-git-dir", fixture.0.join(".git")).unwrap();

        assert_eq!(fixture.gate(".probe_hidden"), ReadGate::Hidden);
        assert_eq!(fixture.gate("normal.txt"), ReadGate::Free);
    }

    #[test]
    fn git_file_marker_counts_as_repo() {
        // A .git FILE (linked worktree/submodule) still resolves the repo.
        let fixture = Fixture::new("gitfile");
        fixture.write(".git", "gitdir: /elsewhere\n");
        fixture.write(".gitignore", "secret.txt\n");
        fixture.write(".probe_hidden", "env");
        fixture.write("secret.txt", "secret");

        assert_eq!(fixture.gate(".probe_hidden"), ReadGate::Free);
        assert_eq!(fixture.gate("secret.txt"), ReadGate::Gitignored);
    }

    #[test]
    fn git_internals_and_marker_are_gated_in_repo() {
        // Ignore files never list `.git`, so gitignore status alone leaves repo
        // internals and a `.git` pointer file ungated inside a working tree.
        let fixture = Fixture::repo("git_internals");
        fixture.write(".probe_hidden", "env");
        fixture.write(".git/config", "[core]\n");
        fixture.write("git_b/.probe_hidden", "env");
        fixture.write("git_b/.git/config", "[core]\n");
        fixture.write("wt/.probe_hidden", "env");
        fixture.write("wt/.git", "gitdir: ../.git/worktrees/wt\n");
        fixture.write(".git/worktrees/wt/HEAD", "ref: refs/heads/main\n");
        fixture.write(".gitignore", "*.log\n");
        fixture.write(".github/workflows/ci.yml", "name: ci\n");

        // Controls: each tree takes the in-repo branch (a hidden non-ignored
        // file is free), so the gates below cannot come from the hidden fallback.
        assert_eq!(fixture.gate(".probe_hidden"), ReadGate::Free);
        assert_eq!(fixture.gate("git_b/.probe_hidden"), ReadGate::Free);
        assert_eq!(fixture.gate("wt/.probe_hidden"), ReadGate::Free);
        // Only an exact `.git` component is gated, not a name that merely
        // starts with `.git`.
        assert_eq!(fixture.gate(".gitignore"), ReadGate::Free);
        assert_eq!(fixture.gate(".github/workflows/ci.yml"), ReadGate::Free);

        for rel in [".git/config", "git_b/.git/config", "wt/.git"] {
            assert_eq!(fixture.gate(rel), ReadGate::Hidden, "{rel} must be gated");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_into_git_internals_is_gated() {
        // The gate decides on the resolved path, so an alias whose own name
        // has no `.git` component cannot bypass it.
        let fixture = Fixture::repo("symlink_git");
        fixture.write(".git/config", "[core]\n");
        std::os::unix::fs::symlink(".git/config", fixture.0.join("alias")).unwrap();

        assert_eq!(fixture.gate("alias"), ReadGate::Hidden);
    }

    #[test]
    fn outside_repo_and_indeterminate_fall_back_to_hidden_gate() {
        let fixture = Fixture::new("outside");
        fixture.write(".probe_hidden", "env");
        fixture.write("sub/.hidden/note.txt", "nested hidden");
        fixture.write("normal.txt", "normal");

        assert_eq!(fixture.gate(".probe_hidden"), ReadGate::Hidden);
        assert_eq!(fixture.gate("sub/.hidden/note.txt"), ReadGate::Hidden);
        assert_eq!(fixture.gate("normal.txt"), ReadGate::Free);

        // A missing/unresolvable file cannot be canonicalized -> hidden gate.
        let missing_hidden = fixture.0.join(".missing");
        assert_eq!(
            read_gate(&missing_hidden, Path::new(".missing")),
            ReadGate::Hidden
        );
        let missing_plain = fixture.0.join("missing_plain");
        assert_eq!(
            read_gate(&missing_plain, Path::new("missing_plain")),
            ReadGate::Free
        );
    }
}
