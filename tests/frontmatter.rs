//! Which skill grants and frontmatter hooks take effect, by scope and trust.

use std::fs;
use std::path::Path;

use harness_blast_radius::claude::frontmatter::DefKind;
use harness_blast_radius::claude::resolve::Status;
use harness_blast_radius::claude::{self, Paths, Resolved};
use serde_json::{Value, json};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

const SKILL: &str = "---\nname: ship\nallowed-tools: Bash(git push *)\nhooks:\n  PreToolUse:\n    - hooks:\n        - command: skill-hook\n---\n";
const AGENT: &str =
    "---\nname: helper\nhooks:\n  PreToolUse:\n    - hooks:\n        - command: agent-hook\n---\n";

/// A project with one skill and one agent, a managed skill and a user
/// skill, resolved with `managed` settings and `trusted` folders (relative
/// to the temp root, `""` for the root itself).
fn resolve(managed: Value, trusted: &[&str]) -> (Resolved, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (home, project, managed_dir) = (
        root.join("home"),
        root.join("project"),
        root.join("managed"),
    );
    write(&project.join(".claude/skills/ship/SKILL.md"), SKILL);
    write(&project.join(".claude/agents/helper.md"), AGENT);
    write(
        &home.join(".claude/skills/mine/SKILL.md"),
        "---\nallowed-tools: Read\n---\n",
    );
    write(
        &managed_dir.join(".claude/skills/policy/SKILL.md"),
        "---\nallowed-tools: Read\n---\n",
    );
    write(
        &managed_dir.join("managed-settings.json"),
        &managed.to_string(),
    );
    let projects: serde_json::Map<String, Value> = trusted
        .iter()
        .map(|rel| {
            let dir = if rel.is_empty() {
                root.clone()
            } else {
                root.join(rel)
            };
            (
                dir.to_str().unwrap().to_string(),
                json!({ "hasTrustDialogAccepted": true }),
            )
        })
        .collect();
    write(
        &home.join(".claude.json"),
        &json!({ "projects": projects }).to_string(),
    );
    let paths = Paths::for_home(&home, &project, Some(managed_dir)).unwrap();
    (claude::resolve(paths), tmp)
}

fn hook(r: &Resolved, command: &str) -> Status {
    r.hooks
        .iter()
        .find(|h| h.handler.to_string() == format!("command: {command}"))
        .unwrap_or_else(|| panic!("no hook {command}"))
        .status
}

fn grant(r: &Resolved, name: &str) -> Status {
    let def = r
        .defs
        .iter()
        .find(|d| d.kind == DefKind::Skill && d.name == name)
        .unwrap_or_else(|| panic!("no skill {name}"));
    def.grant_status(r)
}

#[test]
fn untrusted_project_waits_for_trust() {
    let (r, _tmp) = resolve(json!({}), &[]);
    assert_eq!(grant(&r, "ship"), Status::AfterTrust);
    assert_eq!(hook(&r, "skill-hook"), Status::AfterTrust);
    assert_eq!(hook(&r, "agent-hook"), Status::AfterTrust);
    assert_eq!(grant(&r, "mine"), Status::Active);
}

#[test]
fn parent_trust_covers_skills_but_not_agent_hooks() {
    let (r, _tmp) = resolve(json!({}), &[""]);
    assert_eq!(grant(&r, "ship"), Status::Active);
    assert_eq!(hook(&r, "skill-hook"), Status::Active);
    assert_eq!(hook(&r, "agent-hook"), Status::AfterTrust);
}

#[test]
fn trusting_the_agents_folder_runs_its_hooks() {
    let (r, _tmp) = resolve(json!({}), &["project"]);
    assert_eq!(hook(&r, "agent-hook"), Status::Active);
}

#[test]
fn managed_permission_rules_only_keeps_managed_skill_grants() {
    let (r, _tmp) = resolve(
        json!({ "allowManagedPermissionRulesOnly": true }),
        &["project"],
    );
    let off = Status::Ignored("managed policy allows managed permission rules only");
    assert_eq!(grant(&r, "ship"), off);
    assert_eq!(grant(&r, "mine"), off);
    assert_eq!(grant(&r, "policy"), Status::Active);
}

#[test]
fn managed_disable_all_hooks_turns_off_frontmatter_hooks() {
    let (r, _tmp) = resolve(json!({ "disableAllHooks": true }), &["project"]);
    let off = Status::Ignored("disableAllHooks is set in managed settings");
    assert_eq!(hook(&r, "skill-hook"), off);
    assert_eq!(hook(&r, "agent-hook"), off);
}

#[cfg(unix)]
#[test]
fn symlinked_command_folders_are_not_followed() {
    let (_, tmp) = resolve(json!({}), &[]);
    let root = tmp.path().canonicalize().unwrap();
    let commands = root.join("project/.claude/commands");
    write(&commands.join("ops.md"), "---\nallowed-tools: Read\n---\n");
    for name in ["a", "b", "c"] {
        std::os::unix::fs::symlink(&commands, commands.join(name)).unwrap();
    }
    let paths = Paths::for_home(
        &root.join("home"),
        &root.join("project"),
        Some(root.join("managed")),
    )
    .unwrap();
    let r = claude::resolve(paths);
    let names: Vec<&str> = r
        .defs
        .iter()
        .filter(|d| d.kind == DefKind::Command)
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(names, ["ops"]);
}
