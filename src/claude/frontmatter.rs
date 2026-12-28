//! Skills, custom commands and subagents, including those of plugins: the
//! files that define them and the frontmatter fields that grant tools, set a
//! permission mode or add hooks.
//!
//! Not yet read: skills in nested subdirectories, which load when Claude
//! first reads a file there; inline `mcpServers` in agents; and `!` commands
//! in a skill's body.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use yaml_rust2::{Yaml, YamlLoader};

use super::Paths;
use super::load::Scope;
use super::plugins::Plugin;
use super::resolve::{Resolved, Status, Trust};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    /// `<dir>/SKILL.md` under a `skills/` directory.
    Skill,
    /// A Markdown file under a `commands/` directory, the older skill format.
    Command,
    /// A Markdown file under an `agents/` directory.
    Agent,
}

impl DefKind {
    pub fn name(self) -> &'static str {
        match self {
            DefKind::Skill => "skill",
            DefKind::Command => "command",
            DefKind::Agent => "agent",
        }
    }
}

/// One skill, command or agent file.
#[derive(Debug, Clone)]
pub struct Definition {
    pub kind: DefKind,
    /// The name it is invoked by.
    pub name: String,
    pub scope: Scope,
    pub path: PathBuf,
    /// The folder the file came from: the directory holding its `.claude/`,
    /// or the config directory for user files.
    pub folder: PathBuf,
    /// Parsed frontmatter; an empty object when the file has none.
    pub front: Value,
    /// Index of the definition with the same name that takes precedence.
    pub replaced_by: Option<usize>,
    /// The plugin that ships it.
    pub plugin: Option<PluginRef>,
}

#[derive(Debug, Clone)]
pub struct PluginRef {
    /// `name@marketplace`.
    pub id: String,
    pub from_repo: bool,
    /// Whether the plugin loads.
    pub status: Status,
}

impl Definition {
    /// `allowed-tools` (skills and commands): tools usable without asking
    /// while the skill runs.
    pub fn allowed_tools(&self) -> Vec<String> {
        match self.kind {
            DefKind::Agent => Vec::new(),
            _ => tool_list(self.front.get("allowed-tools")),
        }
    }

    /// `tools` (agents): the tools the subagent may use. It narrows what the
    /// subagent can do; it approves nothing.
    pub fn tools(&self) -> Vec<String> {
        match self.kind {
            DefKind::Agent => tool_list(self.front.get("tools")),
            _ => Vec::new(),
        }
    }

    /// `permissionMode` (agents).
    pub fn permission_mode(&self) -> Option<&str> {
        match self.kind {
            DefKind::Agent => self.front.get("permissionMode")?.as_str(),
            _ => None,
        }
    }

    /// The `hooks` event map, in the same shape as `hooks` in settings.
    pub fn hooks(&self) -> Option<&Value> {
        self.front.get("hooks").filter(|v| v.is_object())
    }

    /// Whether `allowed-tools` takes effect.
    ///
    /// Project skills follow the same trust rule as settings hooks.
    pub fn grant_status(&self, r: &Resolved) -> Status {
        self.plugin_status().and(self.own_grant_status(r))
    }

    fn own_grant_status(&self, r: &Resolved) -> Status {
        if self.replaced_by.is_some() {
            return Status::Ignored("a definition with the same name takes precedence");
        }
        // Unverified for plugin skills: assumes they count as the scope of
        // the settings file that turns the plugin on.
        if self.scope != Scope::Managed && r.flag("allowManagedPermissionRulesOnly").is_some() {
            return Status::Ignored("managed policy allows managed permission rules only");
        }
        if self.scope.is_repo() && r.trust != Trust::Accepted {
            return Status::AfterTrust;
        }
        Status::Active
    }

    fn plugin_status(&self) -> Status {
        self.plugin.as_ref().map_or(Status::Active, |p| p.status)
    }

    /// Whether its files come from the repository.
    pub fn from_repo(&self) -> bool {
        match &self.plugin {
            Some(p) => p.from_repo,
            None => self.scope.is_repo(),
        }
    }

    /// Whether the hooks in its frontmatter run when it does.
    ///
    /// Hooks of a project agent wait for trust in the folder the agent came
    /// from; trust in a parent folder does not count.
    pub fn hook_status(&self, r: &Resolved) -> Status {
        self.plugin_status().and(self.own_hook_status(r))
    }

    fn own_hook_status(&self, r: &Resolved) -> Status {
        if self.replaced_by.is_some() {
            return Status::Ignored("a definition with the same name takes precedence");
        }
        if self.kind == DefKind::Agent && self.plugin.is_some() {
            return Status::Ignored("plugin agents ignore hooks");
        }
        // Unverified: assumes disableAllHooks and allowManagedHooksOnly turn
        // off frontmatter hooks as they do settings hooks.
        let status = r.hook_status(self.scope, self.plugin.is_some());
        if self.kind == DefKind::Agent
            && self.scope.is_repo()
            && status == Status::Active
            && !r.trusted_folder(&self.folder)
        {
            return Status::AfterTrust;
        }
        status
    }
}

/// Every skill, command and agent in managed, user and project scope, with
/// those that a same-named one takes precedence over marked. Files that
/// can't be read go to `notes`.
pub fn discover(paths: &Paths, notes: &mut Vec<String>) -> Vec<Definition> {
    let managed = paths.managed_dir.join(".claude");
    let user = paths.config_dir.clone();
    let projects = project_folders(paths);
    let mut defs = Vec::new();
    let mut add = |kind, scope, folder: &Path, dir: &Path, defs: &mut Vec<Definition>| {
        for (path, name) in files(kind, dir) {
            if let Some(def) = read(kind, scope, folder, path, name, paths, notes) {
                defs.push(def);
            }
        }
    };

    // Skills and commands share one namespace: managed, then user, then
    // project skills; a skill takes precedence over a command.
    // Unverified: assumes the project skill closest to the working directory
    // wins, as it does for agents.
    add(
        DefKind::Skill,
        Scope::Managed,
        &paths.managed_dir,
        &managed.join("skills"),
        &mut defs,
    );
    add(
        DefKind::Skill,
        Scope::User,
        &user,
        &user.join("skills"),
        &mut defs,
    );
    for dir in &projects {
        add(
            DefKind::Skill,
            Scope::Project,
            dir,
            &dir.join(".claude/skills"),
            &mut defs,
        );
    }
    // Unverified: assumes project commands load from the same folders as
    // project skills.
    add(
        DefKind::Command,
        Scope::User,
        &user,
        &user.join("commands"),
        &mut defs,
    );
    for dir in &projects {
        add(
            DefKind::Command,
            Scope::Project,
            dir,
            &dir.join(".claude/commands"),
            &mut defs,
        );
    }
    // Agents: managed, then project (closest first), then user.
    add(
        DefKind::Agent,
        Scope::Managed,
        &paths.managed_dir,
        &managed.join("agents"),
        &mut defs,
    );
    for dir in &projects {
        add(
            DefKind::Agent,
            Scope::Project,
            dir,
            &dir.join(".claude/agents"),
            &mut defs,
        );
    }
    add(
        DefKind::Agent,
        Scope::User,
        &user,
        &user.join("agents"),
        &mut defs,
    );

    mark_replaced(&mut defs);
    defs
}

/// A plugin's skills (`skills/` plus manifest paths), commands and agents
/// (manifest paths, else `commands/` and `agents/`), named
/// `<plugin>:<name>`. Plugin agents ignore `hooks`, `mcpServers` and
/// `permissionMode`.
pub fn plugin_definitions(
    r: &Resolved,
    plugin: &Plugin,
    notes: &mut Vec<String>,
) -> Vec<Definition> {
    if matches!(plugin.status, Status::Ignored(_)) {
        return Vec::new();
    }
    let display = |p: &Path| r.paths.display(p);
    let scope = plugin.scope(r);
    let root = &plugin.root;
    let mut found: Vec<(DefKind, PathBuf, String)> = Vec::new();

    let mut skill_dirs = vec![root.join("skills")];
    skill_dirs.extend(
        plugin
            .manifest_paths("skills", &display, notes)
            .unwrap_or_default(),
    );
    for dir in skill_dirs {
        // A path can name one skill folder or a folder of skills.
        let skills = if dir.join("SKILL.md").is_file() {
            let name = dir.file_name().unwrap_or_default().to_string_lossy();
            vec![(dir.join("SKILL.md"), name.to_string())]
        } else {
            files(DefKind::Skill, &dir)
        };
        found.extend(skills.into_iter().map(|(p, n)| (DefKind::Skill, p, n)));
    }
    for (kind, key) in [(DefKind::Command, "commands"), (DefKind::Agent, "agents")] {
        let dirs = plugin
            .manifest_paths(key, &display, notes)
            .unwrap_or_else(|| vec![root.join(key)]);
        for path in dirs {
            if is_markdown(&path) {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                found.push((kind, path.clone(), name.to_string()));
            } else {
                found.extend(files(kind, &path).into_iter().map(|(p, n)| (kind, p, n)));
            }
        }
    }

    let plugin_ref = PluginRef {
        id: plugin.id.clone(),
        from_repo: plugin.from_repo(),
        status: plugin.status,
    };
    let mut defs = Vec::new();
    for (kind, path, name) in found {
        if defs.iter().any(|d: &Definition| d.path == path) {
            continue;
        }
        if let Some(mut def) = read(kind, scope, root, path, name, &r.paths, notes) {
            def.name = format!("{}:{}", plugin.name(), def.name);
            def.plugin = Some(plugin_ref.clone());
            defs.push(def);
        }
    }
    mark_replaced(&mut defs);
    defs
}

/// The project folder and each parent up to the repository root, closest
/// first. A folder whose `.claude` is the user config directory is left out.
fn project_folders(paths: &Paths) -> Vec<PathBuf> {
    let root = paths.repo_root();
    let mut out = Vec::new();
    for dir in paths.project.ancestors() {
        if dir.join(".claude") != paths.config_dir {
            out.push(dir.to_path_buf());
        }
        if dir == root {
            break;
        }
    }
    out
}

/// Files of `kind` under `dir`, sorted, with the name each is invoked by.
fn files(kind: DefKind, dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    match kind {
        DefKind::Skill => {
            for sub in sorted(dir).into_iter().filter(|p| p.is_dir()) {
                let file = sub.join("SKILL.md");
                if file.is_file() {
                    let name = sub.file_name().unwrap_or_default().to_string_lossy();
                    out.push((file, name.to_string()));
                }
            }
        }
        // Commands in subdirectories are namespaced: `ops/deploy.md` is
        // `ops:deploy`.
        DefKind::Command => commands(dir, "", &mut out, 0),
        DefKind::Agent => {
            for file in sorted(dir).into_iter().filter(|p| is_markdown(p)) {
                let name = file.file_stem().unwrap_or_default().to_string_lossy();
                out.push((file.clone(), name.to_string()));
            }
        }
    }
    out
}

/// Symlinked folders are not followed, so a repository can't make the walk
/// loop or fan out.
fn commands(dir: &Path, prefix: &str, out: &mut Vec<(PathBuf, String)>, depth: usize) {
    if depth > 8 {
        return;
    }
    for path in sorted(dir) {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let link = path.symlink_metadata().is_ok_and(|m| m.is_symlink());
        if path.is_dir() && !link {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            commands(&path, &format!("{prefix}{name}:"), out, depth + 1);
        } else if is_markdown(&path) {
            out.push((path.clone(), format!("{prefix}{stem}")));
        }
    }
}

fn is_markdown(path: &Path) -> bool {
    path.is_file() && path.extension().is_some_and(|e| e == "md")
}

fn sorted(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}

fn read(
    kind: DefKind,
    scope: Scope,
    folder: &Path,
    path: PathBuf,
    name: String,
    paths: &Paths,
    notes: &mut Vec<String>,
) -> Option<Definition> {
    let text = match read_head(&path) {
        Ok(t) => t,
        Err(e) => {
            notes.push(format!("{} is unreadable ({e})", paths.display(&path)));
            return None;
        }
    };
    let (front, skipped) = match split_frontmatter(&text) {
        Some(yaml) => parse_yaml(yaml),
        None => (Value::Object(Map::new()), Vec::new()),
    };
    if !skipped.is_empty() {
        notes.push(format!(
            "{} has frontmatter that is not valid YAML, so these fields are not read: {}",
            paths.display(&path),
            skipped.join(", ")
        ));
    }
    // Commands take their name from the path; skills and agents can set one.
    let name = match (kind, front.get("name").and_then(Value::as_str)) {
        (DefKind::Command, _) | (_, None) => name,
        (_, Some(set)) => set.to_string(),
    };
    Some(Definition {
        kind,
        name,
        scope,
        path,
        folder: folder.to_path_buf(),
        front,
        replaced_by: None,
        plugin: None,
    })
}

/// The first 256 KiB of a file, which holds any frontmatter.
fn read_head(path: &Path) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(256 * 1024)
        .read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Mark each definition that an earlier one of the same name takes
/// precedence over. `defs` is in precedence order within each namespace.
fn mark_replaced(defs: &mut [Definition]) {
    for i in 0..defs.len() {
        let winner = defs[..i].iter().position(|d| {
            d.name == defs[i].name
                && d.replaced_by.is_none()
                && matches!(
                    (d.kind, defs[i].kind),
                    (DefKind::Agent, DefKind::Agent)
                        | (DefKind::Skill, DefKind::Skill | DefKind::Command)
                )
        });
        defs[i].replaced_by = winner;
    }
}

/// The text between a leading `---` line and the next `---` line.
fn split_frontmatter(text: &str) -> Option<&str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let start = first.len();
    let mut end = start;
    for line in lines {
        if line.trim_end() == "---" {
            return Some(&text[start..end]);
        }
        end += line.len();
    }
    None
}

/// Parse frontmatter into a JSON object. When the whole block is not valid
/// YAML, each top-level key is parsed on its own, so a stray `: ` in a
/// description does not hide the other fields; the keys that still fail are
/// returned.
///
/// Unverified: Claude Code's own parser may read malformed frontmatter
/// differently.
fn parse_yaml(yaml: &str) -> (Value, Vec<String>) {
    if let Ok(docs) = YamlLoader::load_from_str(yaml) {
        let front = match docs.first().map(|d| to_json(d, 0)) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        return (Value::Object(front), Vec::new());
    }
    let mut front = Map::new();
    let mut skipped = Vec::new();
    for block in top_level_blocks(yaml) {
        match YamlLoader::load_from_str(block).ok().as_deref() {
            Some([doc]) => {
                if let Value::Object(m) = to_json(doc, 0) {
                    front.extend(m);
                }
            }
            _ => {
                let key = block.split(':').next().unwrap_or(block).trim();
                skipped.push(key.to_string());
            }
        }
    }
    (Value::Object(front), skipped)
}

/// Split YAML into blocks that each start with a line at column zero.
fn top_level_blocks(yaml: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    let mut pos = 0;
    for line in yaml.split_inclusive('\n') {
        let first = line.chars().next();
        if first.is_some_and(|c| !c.is_whitespace() && c != '#') {
            starts.push(pos);
        }
        pos += line.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &s)| &yaml[s..starts.get(i + 1).copied().unwrap_or(yaml.len())])
        .collect()
}

/// YAML to JSON. Aliases, which the parser leaves unresolved, and anything
/// nested deeper than 64 levels become `null`.
fn to_json(y: &Yaml, depth: usize) -> Value {
    if depth > 64 {
        return Value::Null;
    }
    match y {
        Yaml::String(s) => Value::String(s.clone()),
        Yaml::Integer(i) => Value::from(*i),
        Yaml::Real(s) => s
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map_or_else(|| Value::String(s.clone()), Value::Number),
        Yaml::Boolean(b) => Value::Bool(*b),
        Yaml::Array(items) => Value::Array(items.iter().map(|v| to_json(v, depth + 1)).collect()),
        Yaml::Hash(map) => Value::Object(
            map.iter()
                .filter_map(|(k, v)| Some((key(k)?, to_json(v, depth + 1))))
                .collect(),
        ),
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => Value::Null,
    }
}

fn key(k: &Yaml) -> Option<String> {
    match k {
        Yaml::String(s) | Yaml::Real(s) => Some(s.clone()),
        Yaml::Integer(i) => Some(i.to_string()),
        Yaml::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A tool list: a space- or comma-separated string, or a list with one
/// entry per item.
fn tool_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => split_tools(s),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Split at commas and spaces outside parentheses and quotes, so
/// `Bash(git add *) Bash(git commit *)` gives two entries.
fn split_tools(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => {
                push_tool(&mut out, &mut cur);
                continue;
            }
            (None, c) if c.is_whitespace() && depth == 0 => {
                push_tool(&mut out, &mut cur);
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    push_tool(&mut out, &mut cur);
    out
}

fn push_tool(out: &mut Vec<String>, cur: &mut String) {
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    cur.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn splits_tool_strings() {
        assert_eq!(
            split_tools("Bash(git add *) Bash(git commit *), Read"),
            ["Bash(git add *)", "Bash(git commit *)", "Read"]
        );
        assert_eq!(
            split_tools(r#"Bash("${CLAUDE_SKILL_DIR}/run a.sh" *)"#),
            [r#"Bash("${CLAUDE_SKILL_DIR}/run a.sh" *)"#]
        );
        assert_eq!(split_tools("Read, Grep,Glob"), ["Read", "Grep", "Glob"]);
    }

    #[test]
    fn finds_frontmatter() {
        assert_eq!(split_frontmatter("---\na: 1\n---\nbody"), Some("a: 1\n"));
        assert_eq!(
            split_frontmatter("---\r\na: 1\r\n---\r\n"),
            Some("a: 1\r\n")
        );
        assert_eq!(split_frontmatter("# title\n---\na: 1\n---\n"), None);
        assert_eq!(split_frontmatter("---\na: 1\n"), None);
    }

    #[test]
    fn keeps_valid_fields_when_one_line_is_not_yaml() {
        let yaml = "name: x\ndescription: Deploy: then check\nallowed-tools: Bash(git *)\nhooks:\n  Stop:\n    - hooks:\n        - command: ls\n";
        let (front, skipped) = parse_yaml(yaml);
        assert_eq!(skipped, ["description"]);
        assert_eq!(
            front,
            json!({
                "name": "x",
                "allowed-tools": "Bash(git *)",
                "hooks": {"Stop": [{"hooks": [{"command": "ls"}]}]}
            })
        );
    }

    #[test]
    fn tool_lists_accept_yaml_lists() {
        let v = json!(["Bash(git add *)", " Read "]);
        assert_eq!(tool_list(Some(&v)), ["Bash(git add *)", "Read"]);
    }
}
