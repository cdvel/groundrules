//! Workspace trust: which folder's entry counts, and what applies when only a
//! folder above the project is trusted.

use std::fs;
use std::path::{Path, PathBuf};

use harness_blast_radius::claude::resolve::{Status, Trust};
use harness_blast_radius::claude::{self, Paths, Resolved};
use serde_json::{Value, json};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A tree under a temp root: `top/repo` is a git repository with `sub`
/// inside it, `top/plain/sub` is outside any repository.
struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("top/repo/.git")).unwrap();
        fs::create_dir_all(root.join("top/repo/sub")).unwrap();
        fs::create_dir_all(root.join("top/plain/sub")).unwrap();
        fs::create_dir_all(root.join("home")).unwrap();
        Tree { _tmp: tmp, root }
    }

    /// Mark folders (relative to the root) as trusted in `~/.claude.json`.
    fn trust(&self, folders: &[&str]) {
        let projects: serde_json::Map<String, Value> = folders
            .iter()
            .map(|f| {
                let dir = self.root.join(f);
                (
                    dir.to_str().unwrap().to_string(),
                    json!({ "hasTrustDialogAccepted": true }),
                )
            })
            .collect();
        write(
            &self.root.join("home/.claude.json"),
            &json!({ "projects": projects }).to_string(),
        );
    }

    /// Resolve with the project at `dir` (relative to the root).
    fn resolve(&self, dir: &str) -> Resolved {
        let paths = Paths::for_home(
            &self.root.join("home"),
            &self.root.join(dir),
            Some(self.root.join("managed")),
        )
        .unwrap();
        claude::resolve(paths)
    }
}

#[test]
fn repository_root_trust_covers_its_subfolders() {
    let t = Tree::new();
    t.trust(&["top/repo"]);
    assert_eq!(t.resolve("top/repo/sub").trust, Trust::Accepted);
}

#[test]
fn trust_above_a_repository_does_not_reach_into_it() {
    let t = Tree::new();
    t.trust(&["top"]);
    assert_eq!(t.resolve("top/repo").trust, Trust::NotAccepted);
}

#[test]
fn start_folder_entry_inside_a_repository_counts() {
    let t = Tree::new();
    t.trust(&["top/repo/sub"]);
    assert_eq!(t.resolve("top/repo/sub").trust, Trust::Accepted);
    assert_eq!(t.resolve("top/repo").trust, Trust::Unknown);
}

#[test]
fn worktree_uses_the_main_checkout() {
    let t = Tree::new();
    let main_git = t.root.join("top/repo/.git/worktrees/wt");
    fs::create_dir_all(&main_git).unwrap();
    write(
        &t.root.join("top/wt/.git"),
        &format!("gitdir: {}\n", main_git.display()),
    );
    t.trust(&["top/repo"]);
    assert_eq!(t.resolve("top/wt").trust, Trust::Accepted);
}

#[test]
fn folder_above_outside_a_repository_is_parent_trust() {
    let t = Tree::new();
    t.trust(&["top/plain"]);
    assert_eq!(t.resolve("top/plain/sub").trust, Trust::Parent);
    assert_eq!(t.resolve("top/plain").trust, Trust::Accepted);
}

/// Project and local settings in `top/plain/sub`, resolved with only
/// `top/plain` trusted. The tree is returned so it outlives the checks.
fn parent_trusted(local_symlink: bool) -> (Resolved, Tree) {
    let t = Tree::new();
    let dir = t.root.join("top/plain/sub");
    let project = json!({
        "permissions": { "allow": ["Bash(make *)"] },
        "env": { "MODE": "dev" },
        "apiKeyHelper": "./key.sh",
    });
    write(&dir.join(".claude/settings.json"), &project.to_string());
    let local = json!({ "permissions": { "allow": ["Bash(cargo *)"] } }).to_string();
    if local_symlink {
        // `.claude` is a symlink: Claude Code treats the local file as
        // repository-supplied.
        let real = t.root.join("top/plain/real-claude");
        fs::rename(dir.join(".claude"), &real).unwrap();
        write(&real.join("settings.local.json"), &local);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, dir.join(".claude")).unwrap();
    } else {
        write(&dir.join(".claude/settings.local.json"), &local);
    }
    t.trust(&["top/plain"]);
    (t.resolve("top/plain/sub"), t)
}

fn allow_status(r: &Resolved, rule: &str) -> Status {
    let item = r
        .settings
        .items("permissions.allow")
        .iter()
        .find(|i| i.value.as_str() == Some(rule))
        .unwrap_or_else(|| panic!("no allow rule {rule}"));
    r.status(item.srcs[0], "permissions.allow")
}

fn status_of(r: &Resolved, key: &str) -> Status {
    let leaf = r.settings.leaf(key).unwrap_or_else(|| panic!("no {key}"));
    r.status(leaf.src, key)
}

#[test]
fn parent_trust_applies_hooks_env_and_helpers_but_not_allow_rules() {
    let (r, _tree) = parent_trusted(false);
    assert_eq!(r.trust, Trust::Parent);
    assert_eq!(status_of(&r, "env.MODE"), Status::Active);
    assert_eq!(status_of(&r, "apiKeyHelper"), Status::Active);
    assert_eq!(allow_status(&r, "Bash(make *)"), Status::AfterTrust);
    // The local file outside a repository is the user's own.
    assert_eq!(allow_status(&r, "Bash(cargo *)"), Status::Active);
}

#[cfg(unix)]
#[test]
fn symlinked_claude_folder_holds_local_rules() {
    let (r, _tree) = parent_trusted(true);
    assert_eq!(allow_status(&r, "Bash(cargo *)"), Status::AfterTrust);
}

#[test]
fn untrusted_repository_helpers_wait_for_trust() {
    let t = Tree::new();
    write(
        &t.root.join("top/repo/.claude/settings.json"),
        &json!({ "apiKeyHelper": "./key.sh" }).to_string(),
    );
    t.trust(&[]);
    let r = t.resolve("top/repo");
    assert_eq!(status_of(&r, "apiKeyHelper"), Status::AfterTrust);
}
