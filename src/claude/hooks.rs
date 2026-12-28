//! Hooks from settings files, enabled plugins, and skill and agent
//! frontmatter: where each is defined and whether Claude Code runs it.
//!
//! Not yet read: hooks passed with `--settings` or `--agents`, and hooks of
//! plugin skills and agents.

use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::frontmatter::{DefKind, Definition};
use super::load::Scope;
use super::plugins::{self, Plugin};
use super::resolve::{Resolved, Status};
use crate::merge::{Node, SrcId};

/// What a hook handler does when its event fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handler {
    /// Runs a shell command.
    Command(String),
    /// Sends the hook input to a URL.
    Http(String),
    /// Any other type (prompt, agent, a tool call), or a command or http
    /// handler without its target: the type and its main text.
    Other { kind: String, text: String },
}

impl Handler {
    fn parse(h: &Value) -> Self {
        let kind = h.get("type").map(text).unwrap_or_else(|| "command".into());
        let field = |k: &str| h.get(k).and_then(Value::as_str).map(str::to_string);
        match (kind.as_str(), field("command"), field("url")) {
            ("command", Some(command), _) => return Handler::Command(command),
            ("http", _, Some(url)) => return Handler::Http(url),
            _ => {}
        }
        let text = ["command", "url", "tool", "prompt"]
            .iter()
            .find_map(|k| h.get(*k))
            .map(text)
            .unwrap_or_default();
        Handler::Other { kind, text }
    }
}

impl fmt::Display for Handler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Handler::Command(command) => write!(f, "command: {command}"),
            Handler::Http(url) => write!(f, "http: {url}"),
            Handler::Other { kind, text } => write!(f, "{kind}: {text}"),
        }
    }
}

/// Where a hook is defined.
#[derive(Debug, Clone)]
pub enum Origin {
    /// A group in settings files. `srcs` lists every file with the same
    /// group, in ascending precedence; `src` is the one whose copy takes
    /// effect, or the first when none does.
    Settings { srcs: Vec<SrcId>, src: SrcId },
    /// A hook file of an enabled plugin. `from_repo` when the plugin's files
    /// come from the repository rather than an install on this machine.
    Plugin { id: String, from_repo: bool },
    /// The frontmatter of a skill, command or agent. Its hooks run only
    /// while it does.
    Definition {
        kind: DefKind,
        name: String,
        scope: Scope,
        /// Whether the file comes from the repository.
        from_repo: bool,
    },
}

/// One hook handler, where it is defined, and whether it runs.
#[derive(Debug, Clone)]
pub struct Hook {
    pub event: String,
    /// `*` when the group has no matcher or an empty one.
    pub matcher: String,
    pub handler: Handler,
    pub origin: Origin,
    /// The file that defines it: the settings file of `Origin::Settings::src`,
    /// the plugin's hook file or manifest, or the skill or agent file.
    pub path: PathBuf,
    pub status: Status,
}

/// Every hook handler: settings groups first, by event, then each plugin's,
/// then each skill's, command's and agent's.
pub fn collect(
    r: &Resolved,
    plugins: &[Plugin],
    defs: &[Definition],
    notes: &mut Vec<String>,
) -> Vec<Hook> {
    let mut out = Vec::new();

    if let Some(Node::Object(events)) = r.settings.get("hooks") {
        for (event, node) in events {
            let Node::List(groups) = node else { continue };
            for group in groups {
                let (src, status) = settings_status(r, &group.srcs);
                let origin = Origin::Settings {
                    srcs: group.srcs.clone(),
                    src,
                };
                let path = &r.loaded.sources[src].path;
                add_group(&mut out, event, &group.value, &origin, path, status);
            }
        }
    }

    let display = |p: &Path| r.paths.display(p);
    for plugin in plugins {
        if matches!(plugin.status, Status::Ignored(_)) {
            continue;
        }
        let status = plugin.status.and(r.hook_status(plugin.scope(r), true));
        let origin = Origin::Plugin {
            id: plugin.id.clone(),
            from_repo: plugin.from_repo(),
        };
        for file in plugins::hook_files(plugin, &display, notes) {
            let Value::Object(events) = &file.events else {
                continue;
            };
            for (event, groups) in events {
                for group in groups.as_array().into_iter().flatten() {
                    add_group(&mut out, event, group, &origin, &file.path, status);
                }
            }
        }
    }

    for def in defs {
        let Some(Value::Object(events)) = def.hooks() else {
            continue;
        };
        let status = def.hook_status(r);
        let origin = Origin::Definition {
            kind: def.kind,
            name: def.name.clone(),
            scope: def.scope,
            from_repo: def.from_repo(),
        };
        for (event, groups) in events {
            // Claude Code turns an agent's Stop hook into SubagentStop.
            let event = match (def.kind, event.as_str()) {
                (DefKind::Agent, "Stop") => "SubagentStop",
                _ => event,
            };
            for group in groups.as_array().into_iter().flatten() {
                add_group(&mut out, event, group, &origin, &def.path, status);
            }
        }
    }
    out
}

/// The source whose copy of a settings group takes effect, and its status:
/// the first active one, else the first that waits for trust, else the first.
fn settings_status(r: &Resolved, srcs: &[SrcId]) -> (SrcId, Status) {
    let statuses: Vec<(SrcId, Status)> = srcs
        .iter()
        .map(|&s| (s, r.hook_status(r.scope(s), false)))
        .collect();
    [Status::Active, Status::AfterTrust]
        .iter()
        .find_map(|want| statuses.iter().find(|(_, s)| s == want))
        .or(statuses.first())
        .copied()
        .unwrap_or((0, Status::Active))
}

/// Add each handler of one `{matcher, hooks: [...]}` group. Malformed groups
/// and handlers are skipped.
fn add_group(
    out: &mut Vec<Hook>,
    event: &str,
    group: &Value,
    origin: &Origin,
    path: &Path,
    status: Status,
) {
    let matcher = group.get("matcher").map(text).unwrap_or_default();
    let matcher = if matcher.is_empty() {
        "*".into()
    } else {
        matcher
    };
    let handlers = group.get("hooks").and_then(Value::as_array);
    for h in handlers.into_iter().flatten() {
        out.push(Hook {
            event: event.to_string(),
            matcher: matcher.clone(),
            handler: Handler::parse(h),
            origin: origin.clone(),
            path: path.to_path_buf(),
            status,
        });
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn handler_kinds() {
        let parse = |v| Handler::parse(&v).to_string();
        assert_eq!(parse(json!({"command": "ls"})), "command: ls");
        assert_eq!(
            parse(json!({"type": "http", "url": "https://x"})),
            "http: https://x"
        );
        assert_eq!(
            parse(json!({"type": "prompt", "prompt": "check it"})),
            "prompt: check it"
        );
        assert_eq!(
            Handler::parse(&json!({"type": "command"})),
            Handler::Other {
                kind: "command".into(),
                text: String::new()
            }
        );
    }
}
