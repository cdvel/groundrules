//! Enabled plugins and the hook files they ship.
//!
//! Only hooks are read from plugins. Their MCP servers, commands, skills and
//! agents are not.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::load::read_object;
use super::resolve::Resolved;
use crate::merge::{Leaf, Node, SrcId};

/// An enabled plugin that is installed on disk.
#[derive(Debug, Clone)]
pub struct Plugin {
    /// `name@marketplace`.
    pub id: String,
    /// The settings file whose `enabledPlugins` entry turns the plugin on.
    pub enabled_by: SrcId,
    /// `installPath` from `installed_plugins.json`, exposed to hooks as
    /// `CLAUDE_PLUGIN_ROOT`.
    pub root: PathBuf,
}

/// One file, or inline manifest block, holding a plugin's event map.
#[derive(Debug, Clone)]
pub struct HookFile {
    pub path: PathBuf,
    /// The event map: `{"PreToolUse": [{"matcher": ..., "hooks": [...]}], ...}`.
    pub events: Value,
}

/// Plugins turned on in the merged `enabledPlugins` and installed for this
/// project. A plugin that is enabled but not installed gets a line in `notes`.
pub fn enabled(r: &Resolved, notes: &mut Vec<String>) -> Vec<Plugin> {
    let Some(Node::Object(entries)) = r.settings.get("enabledPlugins") else {
        return Vec::new();
    };
    let installed_path = r.paths.plugins_dir.join("installed_plugins.json");
    let installed = match read_object(&installed_path) {
        Some(Ok(v)) => Some(v),
        Some(Err(why)) => {
            notes.push(format!(
                "{} is ignored ({why}), so no plugin hooks are read",
                r.paths.display(&installed_path)
            ));
            return Vec::new();
        }
        None => None,
    };

    let mut out = Vec::new();
    for (id, node) in entries {
        let Node::Scalar(leaf) = node else { continue };
        if leaf.value != Value::Bool(true) {
            continue;
        }
        let enabled_by = enabling_source(r, id, leaf);
        let enabled_in = r.paths.display(&r.loaded.sources[enabled_by].path);
        let root = installed
            .as_ref()
            .and_then(|v| install_path(v, id, &r.paths.project));
        match root {
            None => notes.push(format!(
                "Plugin {id} is enabled in {enabled_in} but not installed, so its hooks don't run"
            )),
            Some(root) if !root.is_dir() => notes.push(format!(
                "Plugin {id} is enabled in {enabled_in} but not on disk at {}, so its hooks don't run",
                r.paths.display(&root)
            )),
            Some(root) => out.push(Plugin {
                id: id.clone(),
                enabled_by,
                root,
            }),
        }
    }
    out
}

/// The source that turns the plugin on. When the winning entry is in a repo
/// file, a user entry that also turns it on counts instead: it applies
/// without workspace trust.
fn enabling_source(r: &Resolved, id: &str, leaf: &Leaf) -> SrcId {
    if !r.scope(leaf.src).is_repo() {
        return leaf.src;
    }
    leaf.shadowed
        .iter()
        .copied()
        .filter(|&s| !r.scope(s).is_repo())
        .find(|&s| {
            r.loaded.docs[s]
                .get("enabledPlugins")
                .and_then(|e| e.get(id))
                == Some(&Value::Bool(true))
        })
        .unwrap_or(leaf.src)
}

/// The install record that applies to `project`: one made for this project
/// first, else a user-wide one. Accepts a list of records (version 2) or a
/// single record.
fn install_path(installed: &Value, id: &str, project: &Path) -> Option<PathBuf> {
    let records: Vec<&Value> = match installed.get("plugins")?.get(id)? {
        Value::Array(list) => list.iter().collect(),
        one @ Value::Object(_) => vec![one],
        _ => return None,
    };
    let for_project = |e: &Value| {
        matches!(
            e.get("scope").and_then(Value::as_str),
            Some("project" | "local")
        )
    };
    let applies = |e: &Value| {
        !for_project(e)
            || e.get("projectPath")
                .and_then(Value::as_str)
                .is_some_and(|p| project.starts_with(p))
    };
    let record = records
        .iter()
        .find(|e| for_project(e) && applies(e))
        .or_else(|| records.iter().find(|e| applies(e)))?;
    record
        .get("installPath")
        .and_then(Value::as_str)
        .map(PathBuf::from)
}

/// The plugin's hook files: `hooks/hooks.json`, then whatever
/// `.claude-plugin/plugin.json` declares under `hooks` (file paths, inline
/// event maps, or a list of both), which Claude Code merges into it. Problems
/// go to `notes`, with paths shown by `display`.
pub fn hook_files(
    plugin: &Plugin,
    display: &dyn Fn(&Path) -> String,
    notes: &mut Vec<String>,
) -> Vec<HookFile> {
    let id = &plugin.id;
    let default = plugin.root.join("hooks/hooks.json");
    let manifest_path = plugin.root.join(".claude-plugin/plugin.json");
    let manifest = match read_object(&manifest_path) {
        Some(Ok(v)) => Some(v),
        Some(Err(why)) => {
            notes.push(format!(
                "Plugin {id} doesn't load: {} is invalid ({why})",
                display(&manifest_path)
            ));
            return Vec::new();
        }
        None => None,
    };

    let mut out = Vec::new();
    read_hook_file(id, &default, display, notes, &mut out);

    let declared: Vec<&Value> = match manifest.as_ref().and_then(|m| m.get("hooks")) {
        None => Vec::new(),
        Some(Value::Array(list)) => list.iter().collect(),
        Some(one) => vec![one],
    };
    for entry in declared {
        match entry {
            Value::Object(_) => out.push(HookFile {
                path: manifest_path.clone(),
                events: entry.clone(),
            }),
            Value::String(rel) => match plugin_path(&plugin.root, rel) {
                Some(path) if path == default => {}
                Some(path) => read_hook_file(id, &path, display, notes, &mut out),
                None => notes.push(format!(
                    "Plugin {id}: hooks path {rel:?} in {} is outside the plugin, so it isn't read",
                    display(&manifest_path)
                )),
            },
            _ => notes.push(format!(
                "Plugin {id}: a hooks entry in {} is neither a path nor an object",
                display(&manifest_path)
            )),
        }
    }
    out
}

/// Read a hooks file, which wraps its event map in a top-level `hooks` key.
fn read_hook_file(
    id: &str,
    path: &Path,
    display: &dyn Fn(&Path) -> String,
    notes: &mut Vec<String>,
    out: &mut Vec<HookFile>,
) {
    match read_object(path) {
        None => {}
        Some(Err(why)) => notes.push(format!("Plugin {id}: {} is ignored ({why})", display(path))),
        Some(Ok(doc)) => match doc.get("hooks") {
            Some(events @ Value::Object(_)) => out.push(HookFile {
                path: path.to_path_buf(),
                events: events.clone(),
            }),
            _ => notes.push(format!(
                "Plugin {id}: {} has no top-level \"hooks\" object, so it isn't read",
                display(path)
            )),
        },
    }
}

/// A component path from the manifest, which must start with `./` and stay
/// inside the plugin.
fn plugin_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel.strip_prefix("./")?);
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(root.join(rel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn install_path_prefers_this_projects_record() {
        let installed = json!({"plugins": {"p@m": [
            {"scope": "user", "installPath": "/user"},
            {"scope": "project", "projectPath": "/other", "installPath": "/other-copy"},
            {"scope": "project", "projectPath": "/work", "installPath": "/work-copy"},
        ]}});
        let at = |p: &str| install_path(&installed, "p@m", Path::new(p));
        assert_eq!(at("/work/sub"), Some(PathBuf::from("/work-copy")));
        assert_eq!(at("/elsewhere"), Some(PathBuf::from("/user")));
    }

    #[test]
    fn plugin_path_stays_inside() {
        let root = Path::new("/p");
        assert_eq!(
            plugin_path(root, "./x/h.json"),
            Some(PathBuf::from("/p/x/h.json"))
        );
        assert_eq!(plugin_path(root, "x/h.json"), None);
        assert_eq!(plugin_path(root, "./../h.json"), None);
        assert_eq!(plugin_path(root, ".//etc/h.json"), None);
    }
}
