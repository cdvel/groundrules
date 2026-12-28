//! Enabled plugins and what they ship: hook files, MCP servers, and the
//! folders holding their skills, commands and agents.
//!
//! Not read: LSP servers, monitors, output styles and themes.

use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use super::load::{Scope, read_object};
use super::resolve::{Resolved, Status, Trust};
use crate::merge::{Leaf, Node, SrcId};

/// Where a plugin comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginSource {
    /// Installed from a marketplace and turned on in `enabledPlugins` by
    /// this settings file.
    Installed { enabled_by: SrcId },
}

/// An enabled plugin that is on disk.
#[derive(Debug, Clone)]
pub struct Plugin {
    /// `name@marketplace`.
    pub id: String,
    pub source: PluginSource,
    /// The plugin folder, exposed to hooks as `CLAUDE_PLUGIN_ROOT`.
    pub root: PathBuf,
    /// `.claude-plugin/plugin.json`, when the plugin has one.
    pub manifest: Option<Value>,
    /// Whether the plugin loads. Its components can be turned off on top.
    pub status: Status,
}

impl Plugin {
    /// The name its skills, commands and MCP servers are namespaced with.
    pub fn name(&self) -> &str {
        self.id.split('@').next().unwrap_or(&self.id)
    }

    /// The scope its components count as: that of the settings file that
    /// turns it on.
    pub fn scope(&self, r: &Resolved) -> Scope {
        match self.source {
            PluginSource::Installed { enabled_by } => r.scope(enabled_by),
        }
    }

    /// Whether the plugin's files come from the repository rather than from
    /// an install on this machine.
    pub fn from_repo(&self) -> bool {
        match self.source {
            PluginSource::Installed { .. } => false,
        }
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root.join(".claude-plugin/plugin.json")
    }

    /// Paths the manifest gives under `key`: one `./` path or a list of them.
    /// Paths outside the plugin go to `notes`.
    pub fn manifest_paths(
        &self,
        key: &str,
        display: &dyn Fn(&Path) -> String,
        notes: &mut Vec<String>,
    ) -> Option<Vec<PathBuf>> {
        let entries: Vec<&Value> = match self.manifest.as_ref()?.get(key)? {
            Value::Array(list) => list.iter().collect(),
            one => vec![one],
        };
        let mut out = Vec::new();
        for entry in entries {
            match entry
                .as_str()
                .map(|rel| (rel, plugin_path(&self.root, rel)))
            {
                Some((_, Some(path))) => out.push(path),
                Some((rel, None)) => notes.push(format!(
                    "Plugin {}: {key} path {rel:?} in {} is outside the plugin, so it isn't read",
                    self.id,
                    display(&self.manifest_path())
                )),
                None => notes.push(format!(
                    "Plugin {}: a {key} entry in {} is not a path",
                    self.id,
                    display(&self.manifest_path())
                )),
            }
        }
        Some(out)
    }
}

/// One MCP server a plugin declares.
#[derive(Debug, Clone)]
pub struct PluginServer {
    pub name: String,
    pub config: Value,
    /// `.mcp.json`, another file the manifest names, or the manifest itself.
    pub path: PathBuf,
    /// Settings path of the entry in `path`, for line lookups.
    pub key: String,
}

/// One file, or inline manifest block, holding a plugin's event map.
#[derive(Debug, Clone)]
pub struct HookFile {
    pub path: PathBuf,
    /// The event map: `{"PreToolUse": [{"matcher": ..., "hooks": [...]}], ...}`.
    pub events: Value,
}

/// Plugins turned on in the merged `enabledPlugins` and installed for this
/// project. A plugin that is enabled but not installed, or whose manifest is
/// invalid, gets a line in `notes`.
pub fn enabled(r: &Resolved, notes: &mut Vec<String>) -> Vec<Plugin> {
    let Some(Node::Object(entries)) = r.settings.get("enabledPlugins") else {
        return Vec::new();
    };
    let installed_path = r.paths.plugins_dir.join("installed_plugins.json");
    let installed = match read_object(&installed_path) {
        Some(Ok(v)) => Some(v),
        Some(Err(why)) => {
            notes.push(format!(
                "{} is ignored ({why}), so no installed plugin is read",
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
                "Plugin {id} is enabled in {enabled_in} but not installed, so it doesn't load"
            )),
            Some(root) if !root.is_dir() => notes.push(format!(
                "Plugin {id} is enabled in {enabled_in} but not on disk at {}, so it doesn't load",
                r.paths.display(&root)
            )),
            Some(root) => {
                // Unverified: assumes a plugin that only repo settings enable
                // waits for workspace trust.
                let status = if r.scope(enabled_by).is_repo() && r.trust != Trust::Accepted {
                    Status::AfterTrust
                } else {
                    Status::Active
                };
                let source = PluginSource::Installed { enabled_by };
                if let Some(plugin) = load(r, id.clone(), source, root, status, notes) {
                    out.push(plugin);
                }
            }
        }
    }
    out
}

/// Read the manifest of a plugin folder. An invalid manifest means the
/// plugin doesn't load.
fn load(
    r: &Resolved,
    id: String,
    source: PluginSource,
    root: PathBuf,
    status: Status,
    notes: &mut Vec<String>,
) -> Option<Plugin> {
    let manifest_path = root.join(".claude-plugin/plugin.json");
    let manifest = match read_object(&manifest_path) {
        Some(Ok(v)) => Some(v),
        Some(Err(why)) => {
            notes.push(format!(
                "Plugin {id} doesn't load: {} is invalid ({why})",
                r.paths.display(&manifest_path)
            ));
            return None;
        }
        None => None,
    };
    Some(Plugin {
        id,
        source,
        root,
        manifest,
        status,
    })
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
    let manifest_path = plugin.manifest_path();

    let mut out = Vec::new();
    read_hook_file(id, &default, display, notes, &mut out);

    let declared: Vec<&Value> = match plugin.manifest.as_ref().and_then(|m| m.get("hooks")) {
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

/// The plugin's MCP servers: `.mcp.json`, then what the manifest declares
/// under `mcpServers` (file paths, inline maps, or a list of both), which
/// Claude Code merges into it. A file can hold the server map itself or wrap
/// it in `mcpServers`. Bundles (`.mcpb`, `.dxt`) and URLs are not read.
pub fn mcp_servers(
    plugin: &Plugin,
    display: &dyn Fn(&Path) -> String,
    notes: &mut Vec<String>,
) -> Vec<PluginServer> {
    let id = &plugin.id;
    let default = plugin.root.join(".mcp.json");
    let manifest_path = plugin.manifest_path();
    let mut out = Vec::new();
    read_mcp_file(id, &default, display, notes, &mut out);

    let declared: Vec<&Value> = match plugin.manifest.as_ref().and_then(|m| m.get("mcpServers")) {
        None => Vec::new(),
        Some(Value::Array(list)) => list.iter().collect(),
        Some(one) => vec![one],
    };
    for entry in declared {
        match entry {
            Value::Object(map) => {
                add_servers(&mut out, map, &manifest_path, "mcpServers.");
            }
            Value::String(rel) if is_bundle(rel) => notes.push(format!(
                "Plugin {id}: MCP bundle {rel:?} in {} is not read",
                display(&manifest_path)
            )),
            Value::String(rel) => match plugin_path(&plugin.root, rel) {
                Some(path) if path == default => {}
                Some(path) => read_mcp_file(id, &path, display, notes, &mut out),
                None => notes.push(format!(
                    "Plugin {id}: mcpServers path {rel:?} in {} is outside the plugin, so it isn't read",
                    display(&manifest_path)
                )),
            },
            _ => notes.push(format!(
                "Plugin {id}: an mcpServers entry in {} is neither a path nor an object",
                display(&manifest_path)
            )),
        }
    }
    out
}

fn is_bundle(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".mcpb") || lower.ends_with(".dxt") || lower.contains("://")
}

fn read_mcp_file(
    id: &str,
    path: &Path,
    display: &dyn Fn(&Path) -> String,
    notes: &mut Vec<String>,
    out: &mut Vec<PluginServer>,
) {
    match read_object(path) {
        None => {}
        Some(Err(why)) => notes.push(format!("Plugin {id}: {} is ignored ({why})", display(path))),
        Some(Ok(doc)) => match doc.get("mcpServers") {
            Some(Value::Object(map)) => add_servers(out, map, path, "mcpServers."),
            _ => {
                if let Value::Object(map) = &doc {
                    add_servers(out, map, path, "");
                }
            }
        },
    }
}

/// Servers in declaration order; a name already declared keeps its first
/// definition.
fn add_servers(out: &mut Vec<PluginServer>, map: &Map<String, Value>, path: &Path, prefix: &str) {
    for (name, config) in map {
        if config.is_object() && !out.iter().any(|s| &s.name == name) {
            out.push(PluginServer {
                name: name.clone(),
                config: config.clone(),
                path: path.to_path_buf(),
                key: format!("{prefix}{name}"),
            });
        }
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
    fn reads_wrapped_and_bare_server_maps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers": {"a": {"command": "a"}}}"#,
        )
        .unwrap();
        std::fs::write(root.join("more.json"), r#"{"b": {"url": "https://b"}}"#).unwrap();
        let plugin = Plugin {
            id: "p@m".into(),
            source: PluginSource::Installed { enabled_by: 0 },
            root: root.to_path_buf(),
            manifest: Some(json!({"mcpServers": [
                "./more.json",
                {"c": {"command": "c"}, "a": {"command": "dup"}},
                "./bundle.mcpb"
            ]})),
            status: Status::Active,
        };
        let mut notes = Vec::new();
        let servers = mcp_servers(&plugin, &|p| p.display().to_string(), &mut notes);
        let found: Vec<(&str, &str)> = servers
            .iter()
            .map(|s| (s.name.as_str(), s.key.as_str()))
            .collect();
        assert_eq!(
            found,
            [("a", "mcpServers.a"), ("b", "b"), ("c", "mcpServers.c")]
        );
        assert_eq!(notes.len(), 1, "{notes:?}");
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
