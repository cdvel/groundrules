# Claude Code behavior modeled

`harness-blast-radius` follows the Claude Code documentation. Assumptions not yet confirmed against Claude Code itself are marked `Unverified` in the source.

## Sources

- Managed policy: `managed-settings.json`, `managed-settings.d/` drop-ins and `managed-mcp.json` in the system location, or the directory given with `--managed-dir`
- User: `~/.claude/settings.json` (or `CLAUDE_CONFIG_DIR`)
- Project: `.claude/settings.json`
- Local: `.claude/settings.local.json` at the git root
- `~/.claude.json` (or `.claude.json` in `CLAUDE_CONFIG_DIR`): user and local MCP servers, and per-folder workspace trust
- `.mcp.json`: project MCP servers
- Plugins: each plugin turned on in `enabledPlugins` and recorded in `installed_plugins.json` under `~/.claude/plugins` (or `CLAUDE_CODE_PLUGIN_CACHE_DIR`). Read from each: hooks (`hooks/hooks.json`, then the manifest's `hooks` entries), MCP servers (`.mcp.json`, then the manifest's `mcpServers` entries; bundles are not read), and skills, commands and agents (`skills/` plus manifest paths; manifest `commands` and `agents` paths, else `commands/` and `agents/`). LSP servers, monitors, output styles and themes are not read. A plugin that only project or local settings enable waits for workspace trust (unverified)
- Plugins a repository provides, which load only after trust in the folder itself (trust in a parent folder doesn't count):
  - Skills-directory plugins: a folder with `.claude-plugin/plugin.json` under the working directory's `.claude/skills/` (parent folders are not searched), loaded as `<name>@skills-dir`. The same under `~/.claude/skills/` loads without trust.
  - Marketplaces in the project or local settings' `extraKnownMarketplaces`. An enabled plugin that isn't installed loads in place only when the marketplace is a local `directory` or `file` source (a relative path is read from the folder holding `.claude/`, unverified) and lists the plugin by relative path. Plugins with other sources don't load from project settings until someone installs them, and get a note.
  - Their MCP servers need the same per-server approval as `.mcp.json` servers.
  - Managed `strictKnownMarketplaces` and `blockedMarketplaces` block both kinds by source. `{ "source": "skills-dir" }` covers skills-directory plugins. `hostPattern` and `pathPattern` entries are not evaluated, so a source they might allow is treated as allowed.
- Skills, commands and agents: `SKILL.md` under `skills/<name>/`, Markdown files under `commands/` and `agents/`, in the managed directory's `.claude/`, the user config directory, and `.claude/` in the project folder and each parent up to the git root. Their frontmatter is read for `allowed-tools`, `tools`, `permissionMode` and `hooks`. A skill takes precedence over a command of the same name, and managed over user over project; for agents, managed over project (closest folder first) over user. A definition that another takes precedence over is listed but not applied. Plugin skills, commands and agents are named `<plugin>:<name>`; plugin agents ignore `hooks` and `permissionMode`. Skills in nested subdirectories, inline `mcpServers` and `!` commands in a skill's body are not read

Command-line flags such as `--settings` and `--dangerously-skip-permissions`, and policy delivered from a server, are not visible to a file-based audit.

## Merging

Permission lists union across scopes. Objects merge key by key, so `env` takes each variable from the highest-precedence scope that sets it; `modelPicker` is the exception and is taken whole. Other values take the highest-precedence scope: managed, then local, project, user. For a tool call, deny beats ask beats allow.

Files must be strict JSON. A file with comments or a trailing comma is not loaded, and every rule in it is dropped.

## Workspace trust

Repository settings wait for the trust dialog, recorded per folder in `~/.claude.json`. Inside a git repository, trust is keyed on the repository root (the main checkout's root for a worktree) and covers the whole repository; trust of a folder above the repository root doesn't count. Outside a repository, trust of a folder covers its subfolders. Checked with Claude Code 2.1.358.

When only a folder above is trusted, part of the repository's settings applies and part waits for trust in the folder itself:

- Apply: hooks in settings files, `env`, helper commands such as `apiKeyHelper` and `statusLine`, and a project skill's hooks and `allowed-tools`.
- Wait: `permissions.allow`, `permissions.additionalDirectories`, `extraKnownMarketplaces`, hooks in project agents' frontmatter, and project skills-directory plugins.

`-p` and SDK runs never show the dialog. The first group applies at once and `.mcp.json` servers connect without approval; the second group never applies.

`.claude/settings.local.json` is the user's own file and applies without the dialog, once Claude Code has checked with git that it isn't tracked and `.claude` isn't a symlink. Git runs only in a trusted folder, so before any trust the file waits like the project file. Outside a repository, the file applies under trust of a folder above unless `.claude` is a symlink; inside one, the tool doesn't run git and assumes the file is untracked (unverified).

## Hooks

Hooks come from every settings scope and from enabled plugins. `disableAllHooks` set in managed policy turns off every hook; set in another scope it turns off every hook except those in managed policy. `allowManagedHooksOnly` (managed only) turns off every hook except those in managed policy and those of plugins that managed policy enables. Hooks of a plugin that only project or local settings enable wait for workspace trust (unverified). Hooks in skill, command and agent frontmatter follow the same rules (unverified for `disableAllHooks` and `allowManagedHooksOnly`) and run only while the skill or agent does; an agent's `Stop` hook becomes `SubagentStop`. A project skill's hooks wait for workspace trust like settings hooks. A project agent's hooks wait for trust in the folder the agent file came from: trust in a parent folder does not count.

## Environment variables

`env` values are written into Claude Code's own process and the processes it starts. Values from project and local settings wait for workspace trust, apart from variables Claude Code classifies as safe, and apply at once in `-p` mode, which never shows the trust dialog. Project and local settings cannot set some variables, including the OpenTelemetry exporter variables, so those are not reported. In Claude Desktop sessions where the app manages the connection, repository proxy and TLS variables are ignored; the audit reports them because terminal sessions apply them.

## Ignored values

- `bypassPermissions` and `auto` default modes set from project or local files
- Managed-only keys outside managed policy

## Permission rules

- **Bash:** commands split at `&&`, `||`, `;`, `|`, `|&`, `&` and newlines outside quotes. Deny and ask rules also match commands inside `$(...)` and backticks. Before matching, the wrappers `timeout`, `time`, `nice`, `nohup`, `stdbuf`, `command`, `builtin` and `noglob` are stripped, and so is `xargs` without flags. Deny and ask rules also look past any leading variable assignment (`FOO=bar rm -rf tmp/`); allow rules look past only variables Claude Code treats as safe, of which the docs name only `NODE_ENV`, so the tool knows no others (unverified). `*` matches any text including spaces, and `prefix:*` is the same as `prefix *`. An allow rule must cover every part of a compound command.
- **Read and Edit:** gitignore-style patterns. `//path` is absolute, `~/path` is home-relative, and other paths are relative to the working directory. `/path` is relative to the settings source: the project for project and local settings, `~/.claude` (or `CLAUDE_CONFIG_DIR`) for user settings, and the project for managed settings and skill grants (unverified). A pattern without a slash matches at any depth.
- **WebFetch:** `domain:example.com` matches that host only, `domain:*.example.com` matches subdomains but not the apex, `domain:*` matches any host.
- **MCP:** `mcp__server` and `mcp__server__*` match every tool of a server, `mcp__server__tool` matches one tool, other globs match by wildcard.
- **Skill grants:** `allowed-tools` in a skill or command approves its entries while that skill runs, and `audit` judges them as allow rules. A project skill's grants wait for workspace trust, apply when only a folder above is trusted, and apply at once in `-p` sessions. `allowManagedPermissionRulesOnly` ignores the grants of user and project skills. An agent's `tools` field only narrows what the agent can use, so it is shown but not judged.

## MCP servers

One server wins per name, by scope. Project servers need approval, which only counts in trusted folders; unapproved servers prompt in interactive sessions but load without a prompt in `-p` and SDK runs. `managed-mcp.json` replaces every other source when present, plugin servers included. An entry with a `url` but no `type` is read as stdio and skipped. Plugin servers are named `plugin:<plugin>:<server>` and don't compete with servers of the same name in other scopes.
