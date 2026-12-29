//! Which plugins a repository provides load, by trust and managed policy.

#[allow(dead_code)]
mod common;

use std::fs;
use std::path::Path;

use harness_blast_radius::claude::mcp::McpStatus;
use harness_blast_radius::claude::resolve::Status;
use harness_blast_radius::claude::{self, Paths, Resolved};
use serde_json::{Value, json};

/// The `repo-plugins` fixture with `managed` settings, extra project
/// settings merged into `.claude/settings.json`, and `trusted` folders
/// (relative to the temp root, `""` for the root itself).
fn resolve(managed: Value, project: Value, trusted: &[&str]) -> (Resolved, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/repo-plugins");
    common::copy_dir(&fixture, &root);
    let settings = root.join("project/.claude/settings.json");
    let mut doc: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    for (k, v) in project.as_object().unwrap() {
        doc[k] = v.clone();
    }
    fs::write(&settings, doc.to_string()).unwrap();
    fs::create_dir_all(root.join("managed")).unwrap();
    fs::write(
        root.join("managed/managed-settings.json"),
        managed.to_string(),
    )
    .unwrap();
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
    fs::write(
        root.join("home/.claude.json"),
        json!({ "projects": projects }).to_string(),
    )
    .unwrap();
    let paths = Paths::for_home(
        &root.join("home"),
        &root.join("project"),
        Some(root.join("managed")),
    )
    .unwrap();
    (claude::resolve(paths), tmp)
}

fn plugin(r: &Resolved, id: &str) -> Status {
    r.plugins
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("no plugin {id}"))
        .status
}

fn server(r: &Resolved, name: &str) -> McpStatus {
    r.mcp
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no server {name}"))
        .status
}

#[test]
fn parent_trust_is_not_enough() {
    let (r, _tmp) = resolve(json!({}), json!({}), &[""]);
    assert_eq!(plugin(&r, "helper@skills-dir"), Status::AfterTrust);
    assert_eq!(plugin(&r, "lint@team"), Status::AfterTrust);
    assert_eq!(server(&r, "plugin:lint:lint"), McpStatus::AfterTrust);
    assert_eq!(plugin(&r, "notes-kit@skills-dir"), Status::Active);
}

#[test]
fn trusted_folder_loads_them_and_servers_need_approval() {
    let (r, _tmp) = resolve(json!({}), json!({}), &["project"]);
    assert_eq!(plugin(&r, "helper@skills-dir"), Status::Active);
    assert_eq!(plugin(&r, "lint@team"), Status::Active);
    assert_eq!(server(&r, "plugin:lint:lint"), McpStatus::Pending);

    let approve = json!({ "enabledMcpjsonServers": ["lint"] });
    let (r, _tmp) = resolve(json!({}), approve, &["project"]);
    assert_eq!(server(&r, "plugin:lint:lint"), McpStatus::Approved);
}

#[test]
fn empty_allowlist_blocks_repo_plugins() {
    let (r, _tmp) = resolve(
        json!({ "strictKnownMarketplaces": [] }),
        json!({}),
        &["project"],
    );
    assert!(matches!(
        plugin(&r, "helper@skills-dir"),
        Status::Ignored(_)
    ));
    assert!(matches!(
        plugin(&r, "notes-kit@skills-dir"),
        Status::Ignored(_)
    ));
    assert!(r.plugins.iter().all(|p| p.id != "lint@team"));
    assert!(r.mcp.is_empty());
    assert!(r.hooks.is_empty());
}

fn marketplace(r: &Resolved, name: &str) -> Status {
    r.marketplaces
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no marketplace {name}"))
        .status
}

#[test]
fn allowlist_entry_lets_a_marketplace_through() {
    let managed = json!({ "strictKnownMarketplaces": [
        { "source": "github", "repo": "acme/claude-plugins" },
        { "source": "skills-dir" }
    ]});
    let (r, _tmp) = resolve(managed, json!({}), &["project"]);
    assert_eq!(marketplace(&r, "remote"), Status::Active);
    assert!(matches!(marketplace(&r, "team"), Status::Ignored(_)));
    assert_eq!(plugin(&r, "helper@skills-dir"), Status::Active);
}

#[test]
fn blocklist_can_target_skills_directories() {
    let managed = json!({ "blockedMarketplaces": [{ "source": "skills-dir" }] });
    let (r, _tmp) = resolve(managed, json!({}), &["project"]);
    assert!(matches!(
        plugin(&r, "helper@skills-dir"),
        Status::Ignored(_)
    ));
    assert_eq!(plugin(&r, "lint@team"), Status::Active);
}

#[test]
fn enabled_plugins_can_turn_a_skills_directory_plugin_off() {
    let off = json!({ "enabledPlugins": {
        "lint@team": true, "helper@skills-dir": false
    }});
    let (r, _tmp) = resolve(json!({}), off, &["project"]);
    assert_eq!(
        plugin(&r, "helper@skills-dir"),
        Status::Ignored("turned off in enabledPlugins")
    );
}
