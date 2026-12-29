//! Terminal rendering of the effective configuration (`show`).

use std::collections::BTreeMap;
use std::fmt::{self, Write};

use serde_json::Value;

use super::frontmatter::DefKind;
use super::hooks::{Hook, Origin};
use super::load::{Kind, Scope};
use super::mcp::{McpServer, McpStatus};
use super::plugins::{Plugin, PluginSource};
use super::resolve::{COMMAND_SETTINGS, Resolved, Status, Trust};
use crate::merge::{Item, Node, SrcId};
use crate::style::Style;

/// Rendered text plus the style for headings.
struct Out {
    text: String,
    style: Style,
}

impl Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.text.push_str(s);
        Ok(())
    }
}

pub fn render(r: &Resolved, style: Style) -> String {
    let mut out = Out {
        text: String::new(),
        style,
    };
    sources(r, &mut out);
    trust(r, &mut out);
    permissions(r, &mut out);
    hooks(r, &mut out);
    mcp(r, &mut out);
    commands(r, &mut out);
    env(r, &mut out);
    sandbox(r, &mut out);
    plugins(r, &mut out);
    definitions(r, &mut out);
    dropped(r, &mut out);
    out.text
}

fn label(r: &Resolved, src: SrcId) -> String {
    let source = &r.loaded.sources[src];
    let managed_files = r
        .loaded
        .of_kind(Kind::Settings)
        .filter(|(_, s, _)| s.scope == Scope::Managed)
        .count();
    if source.kind == Kind::Settings && source.scope == Scope::Managed && managed_files > 1 {
        let file = source
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        return format!("managed:{file}");
    }
    source.scope.name().to_string()
}

fn labels(r: &Resolved, srcs: &[SrcId]) -> String {
    srcs.iter()
        .map(|&s| label(r, s))
        .collect::<Vec<_>>()
        .join(", ")
}

fn overrides(r: &Resolved, shadowed: &[SrcId]) -> String {
    if shadowed.is_empty() {
        String::new()
    } else {
        format!("  (overrides {})", labels(r, shadowed))
    }
}

fn status_note(status: Status) -> String {
    match status {
        Status::Active => String::new(),
        Status::AfterTrust => "  (after trust)".into(),
        Status::Ignored(why) => format!("  (ignored: {why})"),
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn heading(out: &mut Out, title: &str) {
    let title = out.style.bold(title);
    let _ = writeln!(out, "\n{title}");
}

/// Print rows as two aligned columns plus a trailing note.
fn rows(out: &mut Out, indent: &str, rows: &[(String, String, String)]) {
    let width = rows
        .iter()
        .map(|(a, _, _)| a.chars().count())
        .max()
        .unwrap_or(0);
    for (a, b, note) in rows {
        let _ = writeln!(out, "{indent}{a:<width$}  {b}{note}");
    }
}

fn sources(r: &Resolved, out: &mut Out) {
    let title = out.style.bold(&format!(
        "Claude Code configuration for {}",
        r.paths.project.display()
    ));
    let _ = writeln!(out, "{title}");
    heading(out, "Sources");
    let list: Vec<_> = r
        .loaded
        .sources
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let what = match s.kind {
                Kind::Settings => label(r, i),
                Kind::ClaudeJson => "state".into(),
                Kind::McpJson => "project mcp".into(),
                Kind::ManagedMcp => "managed mcp".into(),
            };
            (what, r.paths.display(&s.path), String::new())
        })
        .collect();
    if list.is_empty() {
        let _ = writeln!(out, "  none found");
    }
    rows(out, "  ", &list);
    for ig in &r.loaded.ignored {
        let _ = writeln!(
            out,
            "  ignored  {}: {}",
            r.paths.display(&ig.path),
            ig.reason
        );
    }
}

fn trust(r: &Resolved, out: &mut Out) {
    let line = match r.trust {
        Trust::Accepted => "accepted",
        Trust::Parent => {
            "only a folder above is trusted: repo hooks, env and helper commands apply; repo allow rules, additional directories, agent hooks and repo plugins wait for this folder to be trusted"
        }
        Trust::NotAccepted => {
            "not accepted: repo allow rules, env, hooks and helper commands wait for the trust dialog"
        }
        Trust::Unknown => {
            "unknown (no entry in ~/.claude.json): repo allow rules, env, hooks and helper commands wait for the trust dialog"
        }
    };
    let title = out.style.bold("Workspace trust:");
    let _ = writeln!(out, "\n{title} {line}");
    if r.trust != Trust::Accepted {
        let _ = writeln!(
            out,
            "  -p and SDK runs skip the dialog: repo hooks, env, helper commands and .mcp.json servers apply at once, and repo allow rules never apply"
        );
    }
}

fn permissions(r: &Resolved, out: &mut Out) {
    heading(out, "Permissions");
    match r.settings.leaf("permissions.defaultMode") {
        Some(leaf) => {
            let _ = writeln!(
                out,
                "  mode: {}  {}{}",
                text(&leaf.value),
                label(r, leaf.src),
                overrides(r, &leaf.shadowed)
            );
        }
        None => {
            let _ = writeln!(out, "  mode: default (not set)");
        }
    }
    if let Some(leaf) = r.settings.leaf("permissions.disableBypassPermissionsMode") {
        let _ = writeln!(
            out,
            "  disableBypassPermissionsMode: {}  {}",
            text(&leaf.value),
            label(r, leaf.src)
        );
    }
    // Evaluation order is deny, then ask, then allow; first match wins.
    for list in ["deny", "ask", "allow", "additionalDirectories"] {
        let key = format!("permissions.{list}");
        let items = r.settings.items(&key);
        let _ = writeln!(
            out,
            "  {list}{}",
            if items.is_empty() { ": none" } else { "" }
        );
        rows(out, "    ", &item_rows(r, items, &key));
    }
}

fn item_rows(r: &Resolved, items: &[Item], key: &str) -> Vec<(String, String, String)> {
    items
        .iter()
        .map(|i| {
            (
                text(&i.value),
                labels(r, &i.srcs),
                status_note(r.best_status(&i.srcs, key)),
            )
        })
        .collect()
}

fn hooks(r: &Resolved, out: &mut Out) {
    heading(out, "Hooks");
    if r.hooks.is_empty() {
        let _ = writeln!(out, "  none");
        return;
    }
    let mut events: BTreeMap<&str, Vec<&Hook>> = BTreeMap::new();
    for hook in &r.hooks {
        events.entry(&hook.event).or_default().push(hook);
    }
    for (event, hooks) in events {
        let _ = writeln!(out, "  {event}");
        let list: Vec<_> = hooks
            .iter()
            .map(|h| {
                let from = match &h.origin {
                    Origin::Settings { srcs, .. } => labels(r, srcs),
                    Origin::Plugin { id, .. } => format!("plugin {id}"),
                    Origin::Definition {
                        kind, name, scope, ..
                    } => {
                        format!("{} {name} ({})", kind.name(), scope.name())
                    }
                };
                let mut handler = h.handler.to_string();
                if !h.allowed_env_vars.is_empty() {
                    let names: Vec<_> =
                        h.allowed_env_vars.iter().map(|v| v.name.as_str()).collect();
                    let _ = write!(handler, "  allowedEnvVars: {}", names.join(", "));
                }
                (
                    h.matcher.clone(),
                    format!("{handler}  {from}"),
                    status_note(h.status),
                )
            })
            .collect();
        rows(out, "    ", &list);
    }
}

fn mcp(r: &Resolved, out: &mut Out) {
    heading(out, "MCP servers");
    if r.mcp.is_empty() {
        let _ = writeln!(out, "  none");
        return;
    }
    let list: Vec<_> = r
        .mcp
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                format!("{:<7}  {}", s.scope.name(), transport(s)),
                mcp_note(s),
            )
        })
        .collect();
    rows(out, "  ", &list);
}

fn transport(s: &McpServer) -> String {
    let c = &s.config;
    let mut line = match (c.get("url"), c.get("command")) {
        (Some(url), _) => {
            let kind = c
                .get("type")
                .map(text)
                .unwrap_or_else(|| "missing type".into());
            format!("{kind}: {}", text(url))
        }
        (None, Some(cmd)) => {
            let args: Vec<String> = c
                .get("args")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(text)
                .collect();
            format!("stdio: {} {}", text(cmd), args.join(" "))
                .trim_end()
                .to_string()
        }
        _ => "unknown transport".into(),
    };
    for field in ["env", "headers"] {
        if let Some(Value::Object(m)) = c.get(field) {
            let keys: Vec<&str> = m.keys().map(String::as_str).collect();
            let _ = write!(line, "  {field}: {}", keys.join(", "));
        }
    }
    line
}

fn mcp_note(s: &McpServer) -> String {
    let status = match s.status {
        McpStatus::Loads => "",
        McpStatus::Approved => "  (approved)",
        McpStatus::Pending => {
            "  (not approved: prompts interactively, loads without a prompt in -p and SDK runs)"
        }
        McpStatus::AfterTrust => "  (after trust)",
        McpStatus::Disabled => "  (disabled)",
        McpStatus::Blocked => "  (blocked: managed-mcp.json is exclusive)",
        McpStatus::Invalid => "  (skipped: url without type is read as stdio and skipped)",
    };
    if s.shadowed.is_empty() {
        return status.into();
    }
    let names: Vec<&str> = s.shadowed.iter().map(|sc| sc.name()).collect();
    format!("{status}  (overrides {})", names.join(", "))
}

fn commands(r: &Resolved, out: &mut Out) {
    heading(out, "Settings that run commands");
    let mut list = Vec::new();
    for &key in COMMAND_SETTINGS {
        if let Some(leaf) = r.command_setting(key) {
            list.push((
                key.to_string(),
                format!("{}  {}", text(&leaf.value), label(r, leaf.src)),
                status_note(r.status(leaf.src, key)),
            ));
        }
    }
    if list.is_empty() {
        let _ = writeln!(out, "  none");
    }
    rows(out, "  ", &list);
}

fn env(r: &Resolved, out: &mut Out) {
    heading(out, "Environment (values hidden)");
    let Some(Node::Object(vars)) = r.settings.get("env") else {
        let _ = writeln!(out, "  none");
        return;
    };
    let list: Vec<_> = vars
        .iter()
        .filter_map(|(name, node)| match node {
            Node::Scalar(leaf) => Some((
                name.clone(),
                label(r, leaf.src),
                format!(
                    "{}{}",
                    status_note(r.status(leaf.src, "env")),
                    overrides(r, &leaf.shadowed)
                ),
            )),
            _ => None,
        })
        .collect();
    rows(out, "  ", &list);
}

fn sandbox(r: &Resolved, out: &mut Out) {
    heading(out, "Sandbox");
    let Some(node) = r.settings.get("sandbox") else {
        let _ = writeln!(out, "  not configured (off by default)");
        return;
    };
    let mut list = Vec::new();
    flatten(r, "sandbox", node, &mut list);
    rows(out, "  ", &list);
}

fn flatten(r: &Resolved, path: &str, node: &Node, out: &mut Vec<(String, String, String)>) {
    match node {
        Node::Object(m) => {
            for (k, n) in m {
                flatten(r, &format!("{path}.{k}"), n, out);
            }
        }
        Node::List(items) => {
            for i in items {
                out.push((
                    path.to_string(),
                    format!("{}  {}", text(&i.value), labels(r, &i.srcs)),
                    String::new(),
                ));
            }
        }
        Node::Scalar(leaf) => {
            out.push((
                path.to_string(),
                format!("{}  {}", text(&leaf.value), label(r, leaf.src)),
                String::new(),
            ));
        }
    }
}

fn plugins(r: &Resolved, out: &mut Out) {
    heading(out, "Plugins");
    let mut list: Vec<(String, String, String)> = Vec::new();
    if let Some(Node::Object(plugins)) = r.settings.get("enabledPlugins") {
        for (name, node) in plugins {
            if let Node::Scalar(leaf) = node {
                if r.plugins.iter().any(|p| &p.id == name && is_skills_dir(p)) {
                    continue;
                }
                list.push((
                    name.clone(),
                    format!("{}  {}", text(&leaf.value), label(r, leaf.src)),
                    plugin_contents(r, name),
                ));
            }
        }
    }
    for p in r.plugins.iter().filter(|p| is_skills_dir(p)) {
        list.push((
            p.id.clone(),
            format!("folder  {}", p.scope(r).name()),
            plugin_contents(r, &p.id),
        ));
    }
    if list.is_empty() && r.marketplaces.is_empty() {
        let _ = writeln!(out, "  none");
    }
    rows(out, "  ", &list);
    if !r.marketplaces.is_empty() {
        let _ = writeln!(out, "  Marketplaces the repository declares");
        let markets: Vec<_> = r
            .marketplaces
            .iter()
            .map(|m| {
                (
                    m.name.clone(),
                    format!("{}  {}", m.describe(), label(r, m.declared_in)),
                    status_note(m.status),
                )
            })
            .collect();
        rows(out, "    ", &markets);
    }
    for note in &r.plugin_notes {
        let _ = writeln!(out, "  note: {note}");
    }
}

fn is_skills_dir(p: &Plugin) -> bool {
    matches!(p.source, PluginSource::SkillsDir { .. })
}

/// How many hooks an installed, enabled plugin defines.
/// What the plugin ships, counted: hooks, MCP servers, skills, commands and
/// agents.
fn plugin_contents(r: &Resolved, name: &str) -> String {
    if !r.plugins.iter().any(|p| p.id == name) {
        return String::new();
    }
    let ours = |p: &Option<String>| p.as_deref() == Some(name);
    let hooks = r
        .hooks
        .iter()
        .filter(|h| matches!(&h.origin, Origin::Plugin { id, .. } if id == name))
        .count();
    let servers = r.mcp.iter().filter(|s| ours(&s.plugin)).count();
    let defs = |kind| {
        r.defs
            .iter()
            .filter(|d| d.kind == kind && d.plugin.as_ref().is_some_and(|p| p.id == name))
            .count()
    };
    let parts: Vec<String> = [
        (hooks, "hook"),
        (servers, "MCP server"),
        (defs(DefKind::Skill), "skill"),
        (defs(DefKind::Command), "command"),
        (defs(DefKind::Agent), "agent"),
    ]
    .into_iter()
    .filter(|&(n, _)| n > 0)
    .map(|(n, what)| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
    .collect();
    let status = r
        .plugins
        .iter()
        .find(|p| p.id == name)
        .map_or(String::new(), |p| status_note(p.status));
    if status.starts_with("  (ignored") {
        return status;
    }
    if parts.is_empty() {
        format!("  (no hooks, MCP servers, skills, commands or agents){status}")
    } else {
        format!("  ({}){status}", parts.join(", "))
    }
}

fn definitions(r: &Resolved, out: &mut Out) {
    heading(out, "Skills, commands and agents");
    let mut quiet = 0;
    for def in &r.defs {
        let grants = def.allowed_tools();
        let tools = def.tools();
        let mode = def.permission_mode();
        let hooks = r.hooks.iter().filter(|h| h.path == def.path).count();
        if grants.is_empty() && tools.is_empty() && mode.is_none() && hooks == 0 {
            quiet += 1;
            continue;
        }
        let replaced = match def.replaced_by {
            Some(i) => {
                let w = &r.defs[i];
                format!(
                    "  (replaced by the {} {} of the same name)",
                    w.scope.name(),
                    w.kind.name()
                )
            }
            None => String::new(),
        };
        let _ = writeln!(
            out,
            "  {} {}  {}  {}{replaced}",
            def.kind.name(),
            def.name,
            def.scope.name(),
            r.paths.display(&def.path)
        );
        if !grants.is_empty() {
            let note = match def.replaced_by {
                Some(_) => String::new(),
                None => status_note(def.grant_status(r)),
            };
            let _ = writeln!(out, "    allowed-tools: {}{note}", grants.join(", "));
        }
        if !tools.is_empty() {
            let _ = writeln!(out, "    tools: {}", tools.join(", "));
        }
        if let Some(mode) = mode {
            let ignored = if def.plugin.is_some() {
                "  (ignored: plugin agents can't set it)"
            } else {
                ""
            };
            let _ = writeln!(out, "    permissionMode: {mode}{ignored}");
        }
        if hooks > 0 {
            let s = if hooks == 1 { "" } else { "s" };
            let _ = writeln!(out, "    {hooks} hook{s}, listed under Hooks");
        }
    }
    match (quiet, r.defs.len()) {
        (_, 0) => {
            let _ = writeln!(out, "  none");
        }
        (0, _) => {}
        (n, _) => {
            let _ = writeln!(
                out,
                "  {n} more without allowed-tools, tools, a permission mode or hooks"
            );
        }
    }
    for note in &r.def_notes {
        let _ = writeln!(out, "  note: {note}");
    }
}

fn dropped(r: &Resolved, out: &mut Out) {
    if r.dropped.is_empty() {
        return;
    }
    heading(out, "Values Claude Code ignores");
    let list: Vec<_> = r
        .dropped
        .iter()
        .map(|d| {
            (
                format!("{} = {}", d.key, text(&d.value)),
                label(r, d.src),
                format!("  ({})", d.reason),
            )
        })
        .collect();
    rows(out, "  ", &list);
}
