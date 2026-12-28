//! Resolve loaded files into the effective Claude Code configuration.

use std::path::Path;

use serde_json::Value;

use super::Paths;
use super::frontmatter::{self, Definition};
use super::hooks::{self, Hook};
use super::load::{Kind, Loaded, Scope, load};
use super::mcp::{self, McpServer, resolve_mcp};
use super::plugins::{self, Marketplace, Plugin};
use crate::merge::{Leaf, Node, SrcId};

/// Settings only honored in managed policy.
const MANAGED_ONLY: &[&str] = &[
    "allowManagedHooksOnly",
    "allowManagedPermissionRulesOnly",
    "allowManagedMcpServersOnly",
    "managedMcpServers",
    "policyHelper",
    "strictKnownMarketplaces",
    "blockedMarketplaces",
];

/// Repo-controlled settings that apply only after the workspace trust dialog.
/// Deny and ask rules apply immediately.
const AFTER_TRUST: &[&str] = &[
    "permissions.allow",
    "permissions.additionalDirectories",
    "extraKnownMarketplaces",
    "env",
    "hooks",
];

/// Settings that run a command or script.
pub const COMMAND_SETTINGS: &[&str] = &[
    "apiKeyHelper",
    "statusLine",
    "fileSuggestion",
    "subagentStatusLine",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
    "otelHeadersHelper",
    "processWrapper",
    "policyHelper",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Accepted,
    NotAccepted,
    /// No entry for this project in `~/.claude.json`.
    Unknown,
}

/// A value present in a file that Claude Code does not apply.
#[derive(Debug, Clone)]
pub struct Dropped {
    pub key: &'static str,
    pub value: Value,
    pub src: SrcId,
    pub reason: &'static str,
}

/// Whether a value from a given source takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    /// Repo-controlled value waiting for workspace trust.
    AfterTrust,
    Ignored(&'static str),
}

impl Status {
    /// Both must hold: ignored wins over waiting for trust, which wins over
    /// active.
    pub fn and(self, other: Status) -> Status {
        match (self, other) {
            (Status::Ignored(why), _) | (_, Status::Ignored(why)) => Status::Ignored(why),
            (Status::AfterTrust, _) | (_, Status::AfterTrust) => Status::AfterTrust,
            _ => Status::Active,
        }
    }
}

#[derive(Debug)]
pub struct Resolved {
    pub paths: Paths,
    pub loaded: Loaded,
    /// Merged settings across all scopes, with provenance.
    pub settings: Node,
    pub dropped: Vec<Dropped>,
    pub trust: Trust,
    pub mcp: Vec<McpServer>,
    /// Marketplaces repository settings declare.
    pub marketplaces: Vec<Marketplace>,
    /// Enabled plugins on disk.
    pub plugins: Vec<Plugin>,
    /// Skills, commands and agents in managed, user and project scope, then
    /// those of each plugin.
    pub defs: Vec<Definition>,
    /// Hooks from settings files, enabled plugins, and skill and agent
    /// frontmatter.
    pub hooks: Vec<Hook>,
    /// Plugins that are enabled but don't load, and plugin files that are
    /// ignored.
    pub plugin_notes: Vec<String>,
    /// Skill, command and agent files that are ignored in whole or in part.
    pub def_notes: Vec<String>,
}

pub fn resolve(paths: Paths) -> Resolved {
    let loaded = load(&paths);
    let mut settings = Node::empty();
    let mut dropped = Vec::new();

    for (id, source, doc) in loaded.of_kind(Kind::Settings) {
        let mut doc = doc.clone();
        drop_unsupported(source.scope, id, &mut doc, &mut dropped);
        settings.merge(&doc, id);
    }

    let trust = trust_state(&paths, &loaded);
    let mcp = resolve_mcp(&paths, &loaded, &settings, trust);
    let mut r = Resolved {
        paths,
        loaded,
        settings,
        dropped,
        trust,
        mcp,
        marketplaces: Vec::new(),
        plugins: Vec::new(),
        defs: Vec::new(),
        hooks: Vec::new(),
        plugin_notes: Vec::new(),
        def_notes: Vec::new(),
    };
    let mut notes = Vec::new();
    r.marketplaces = plugins::repo_marketplaces(&r);
    r.plugins = plugins::enabled(&r, &r.marketplaces, &mut notes);
    let mut def_notes = Vec::new();
    let mut defs = frontmatter::discover(&r.paths, &mut def_notes);
    for plugin in &r.plugins {
        defs.extend(frontmatter::plugin_definitions(&r, plugin, &mut notes));
    }
    r.defs = defs;
    r.def_notes = def_notes;
    let servers = mcp::plugin_servers(&r, &r.plugins, &mut notes);
    r.mcp.extend(servers);
    r.hooks = hooks::collect(&r, &r.plugins, &r.defs, &mut notes);
    r.plugin_notes = notes;
    r
}

impl Resolved {
    pub fn scope(&self, src: SrcId) -> Scope {
        self.loaded.sources[src].scope
    }

    /// The source that sets `key` to `true` in the merged settings, if any.
    pub fn flag(&self, key: &str) -> Option<SrcId> {
        self.settings
            .leaf(key)
            .filter(|l| l.value == Value::Bool(true))
            .map(|l| l.src)
    }

    fn managed_flag(&self, key: &str) -> bool {
        self.flag(key).is_some()
    }

    /// Whether Claude Code runs a hook defined in settings of `scope`, or,
    /// with `plugin`, a hook of a plugin that settings of `scope` enable.
    ///
    /// `allowManagedHooksOnly` (managed only) turns off every hook except
    /// those in managed settings and those of plugins managed settings enable.
    /// `disableAllHooks` in managed settings turns off every hook; set
    /// elsewhere it turns off every hook except those in managed settings.
    /// Hooks in repo files wait for workspace trust.
    pub fn hook_status(&self, scope: Scope, plugin: bool) -> Status {
        if scope != Scope::Managed && self.managed_flag("allowManagedHooksOnly") {
            return Status::Ignored("managed policy allows managed hooks only");
        }
        if let Some(src) = self.flag("disableAllHooks") {
            if self.scope(src) == Scope::Managed {
                return Status::Ignored("disableAllHooks is set in managed settings");
            }
            // Unverified: assumes plugins that managed settings enable are
            // not managed hooks here, as they are for allowManagedHooksOnly.
            if plugin || scope != Scope::Managed {
                return Status::Ignored("disableAllHooks is set");
            }
        }
        // Unverified for plugins: assumes hooks of a plugin that only repo
        // settings enable wait for trust, as the plugin's other parts do.
        if scope.is_repo() && self.trust != Trust::Accepted {
            return Status::AfterTrust;
        }
        Status::Active
    }

    /// Whether the trust dialog was accepted for `dir` itself, not only for
    /// a folder above it.
    pub fn trusted_folder(&self, dir: &Path) -> bool {
        projects(&self.loaded)
            .and_then(|p| p.get(dir.to_str()?))
            .and_then(|e| e.get("hasTrustDialogAccepted"))
            == Some(&Value::Bool(true))
    }

    /// Status of a value under `key` (dotted path) contributed by `src`.
    pub fn status(&self, src: SrcId, key: &str) -> Status {
        let scope = self.scope(src);
        if key.starts_with("hooks") {
            return self.hook_status(scope, false);
        }
        if key.starts_with("permissions.")
            && scope != Scope::Managed
            && self.managed_flag("allowManagedPermissionRulesOnly")
        {
            return Status::Ignored("managed policy allows managed permission rules only");
        }
        if scope.is_repo()
            && self.trust != Trust::Accepted
            && AFTER_TRUST.iter().any(|k| key.starts_with(k))
        {
            return Status::AfterTrust;
        }
        Status::Active
    }

    /// Effective value of a command-running setting. `statusLine` and
    /// similar settings are objects with a `command` field.
    pub fn command_setting(&self, key: &str) -> Option<&Leaf> {
        self.settings
            .leaf(key)
            .or_else(|| self.settings.leaf(&format!("{key}.command")))
    }

    /// Best status across every source that listed the same value.
    pub fn best_status(&self, srcs: &[SrcId], key: &str) -> Status {
        let statuses: Vec<Status> = srcs.iter().map(|&s| self.status(s, key)).collect();
        for want in [Status::Active, Status::AfterTrust] {
            if statuses.contains(&want) {
                return want;
            }
        }
        statuses.first().copied().unwrap_or(Status::Active)
    }
}

/// Remove values Claude Code ignores for this scope, recording why.
fn drop_unsupported(scope: Scope, src: SrcId, doc: &mut Value, dropped: &mut Vec<Dropped>) {
    let Value::Object(map) = doc else { return };

    if scope != Scope::Managed {
        for &key in MANAGED_ONLY {
            if let Some(value) = map.remove(key) {
                dropped.push(Dropped {
                    key,
                    value,
                    src,
                    reason: "only read from managed settings",
                });
            }
        }
    }
    if scope.is_repo() {
        if let Some(value) = map.remove("processWrapper") {
            dropped.push(Dropped {
                key: "processWrapper",
                value,
                src,
                reason: "only read from user or managed settings",
            });
        }
        // Since v2.1.257; earlier versions accepted bypassPermissions here.
        if let Some(Value::Object(perms)) = map.get_mut("permissions") {
            let mode = perms.get("defaultMode").and_then(Value::as_str);
            if matches!(mode, Some("auto" | "bypassPermissions")) {
                let value = perms.remove("defaultMode").unwrap_or_default();
                dropped.push(Dropped {
                    key: "permissions.defaultMode",
                    value,
                    src,
                    reason: "project and local files cannot set this mode",
                });
            }
        }
    }
}

/// The `~/.claude.json` entry for this project, keyed by absolute path.
pub fn project_entry<'a>(paths: &Paths, loaded: &'a Loaded) -> Option<&'a Value> {
    let projects = projects(loaded)?;
    [paths.project.clone(), paths.local_settings_root()]
        .iter()
        .find_map(|p| projects.get(p.to_str()?))
}

fn projects(loaded: &Loaded) -> Option<&Value> {
    loaded.first(Kind::ClaudeJson)?.1.get("projects")
}

/// Trust accepted for the project or any parent directory.
///
/// Unverified: assumes trusting a folder also trusts its subfolders.
fn trust_state(paths: &Paths, loaded: &Loaded) -> Trust {
    let Some(projects) = projects(loaded) else {
        return Trust::Unknown;
    };
    let mut seen = false;
    for dir in paths.project.ancestors() {
        match dir
            .to_str()
            .and_then(|d| projects.get(d)?.get("hasTrustDialogAccepted"))
        {
            Some(Value::Bool(true)) => return Trust::Accepted,
            Some(_) => seen = true,
            None => {}
        }
    }
    if seen {
        Trust::NotAccepted
    } else {
        Trust::Unknown
    }
}
