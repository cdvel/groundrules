---
id: ADR-0006
title: Judge configuration only by its blast radius
status: Draft
status_note: ""
date: 2026-12-28
revised: []
authors: [Cesar D. Velandia]
deciders: []
supersedes: []
supersedes_in_part: []
superseded_by: []
superseded_in_part_by: []
related:
  - {id: ADR-0001, reason: the blast radius is read from the resolved configuration}
  - {id: ADR-0002, reason: the same reason pattern-matching rule text was rejected}
terms:
  - {term: Secret reach, definition: "The credentials a harness can read and the destinations it could send them to, judged by where a value sits in the configuration (an MCP env entry, a settings env block, a credential file), never by the value's format."}
---

# ADR-0006: Judge configuration only by its blast radius

**Status:** Draft · **Date:** 2026-12-28

## Context

The tool reports the commands, files, URLs and MCP tools the harness can use without a permission prompt, and the settings file and rule that allow each (`README.md:19`, ADR-0001). Each new rule is a choice about what else to judge. Neighbouring capabilities pull in other directions: matching the format of values or text, running hooks and MCP servers, blocking tool calls, rating and mapping findings, rewriting files, and checking account settings that grant no access.

Several of those conflict with how the tool works today. It reads files only and makes no network calls (`docs/ARCHITECTURE.md:279`). The only file it writes is a baseline, and only when `--write-baseline` asks for one (`src/main.rs:108`). Its findings come from the resolved configuration (ADR-0001) and from matching rules the way Claude Code does, not from rule text (ADR-0002), so the same input gives the same findings.

The decision is needed now because the next rules cover secrets, skill and agent files, and MCP servers, and each can be built either from content matching or from the permissions the configuration grants.

## Options considered

### Blast radius only (chosen)

Every finding names a command, file, URL or MCP tool the harness can use without a prompt, a credential it can read, or a value Claude Code drops, with the settings file that causes it. Secrets are judged by where a value sits. Its supporters would say every finding then answers the tool's one question, can be checked against Claude Code itself, and stays the same between runs and machines.

### Content checks

Also flag strings that look like API keys, instructions in `CLAUDE.md`, skills and agent prompts that read as manipulation, and MCP tool descriptions that try to steer the model. Its supporters would say these are real attack paths into a harness and one tool would cover more of them. It loses because a value's format or a text's wording does not change the harness's permissions: a format match cannot tell a key from a hash, and a text heuristic depends on wording and language. Reading tool descriptions also means starting MCP servers.

### Running the harness's code

Also execute hooks and start MCP servers to observe them, or act as a guard that blocks dangerous tool calls. Its supporters would say a hook's configured command can behave differently when it runs, and blocking prevents harm instead of reporting it. It loses because running a hook or a stdio server runs code the audited repository controls, and enforcing means living inside the harness. Both contradict a read-only, offline audit.

### Ratings, mappings and rewrites

Also grade the whole setup with one number, map findings to control frameworks, have a language model review the files, and fix findings by editing the files. Its supporters would say a number fits dashboards, a mapping fits audits, a model catches what rules miss, and fixes save time. It loses because a number hides which file allows what, a mapping claims audit coverage the tool does not establish, model output varies between runs and sends configuration (which can hold credentials) to a third party, and an edit in one scope can be overridden by another, so a rewrite can leave the result unchanged or break it.

### Hygiene and style checks

Also require settings such as single sign-on, telemetry, an update channel, an allowed model list or a transcript retention period, and lint files for style and schema beyond what changes behaviour. Its supporters would say these make a complete configuration review. It loses because none of them changes the blast radius, and style findings add volume without changing an outcome.

### Capabilities left out

| Left out | Reason | Instead |
|---|---|---|
| Recognizing secrets by their format | A value's format does not show whether the harness can read it; format matching flags hashes and needs many patterns kept current, or online checks | Secret reach, by position: `mcp-plaintext-secret` (credential-named keys and `Bearer` values in MCP `env` and `headers`), `state-file-readable`, `secret-deny-without-sandbox` |
| Reading instruction text for intent | Instruction text changes the model's requests, not its permissions; the configuration sets the limit whatever the text says. Text heuristics depend on wording and language | The grants and hooks those files declare (see *Known gaps*) |
| Inspecting live MCP servers | Starting a stdio server runs its code; a remote server needs the network | Each server's launch command and source, `mcp-unpinned-package`, `mcp-insecure-http`, `mcp-project-unapproved`, `mcp-enable-all-project-servers`, `mcp-invalid-entry` |
| Running hooks to watch them | Runs code the audited repository controls | Each hook with its event, matcher and source in `show`; `repo-hook`, `hook-pipe-to-shell` and `hook-unpinned-package` parse the command as shell |
| Blocking tool calls at run time | Enforcement belongs to hooks and the sandbox inside the harness | Reports the hooks and sandbox that are configured, and the `sandbox-*` rules |
| Single-number ratings | A number hides which file allows what, and its weights move with every rule added | Severity and confidence per finding, personas, exit codes by highest severity, a baseline for reviewed findings (ADR-0003) |
| Control-framework mapping | Claims audit coverage the tool does not establish | Each finding names its rule, setting and file; `docs/rules.md` describes every rule |
| Model review of configuration | Results vary between runs, need a network and a key, and send configuration to a third party | Deterministic, offline findings |
| Rewriting or generating configuration | A change in one scope can be overridden by another; the tool never writes files the harness loads | A `fix` line on every rule (`src/claude/rules.rs`) |
| Account and hygiene settings (sign-on, telemetry, update channel, model list, transcript retention) | They grant no permissions and change no blast radius | Settings that do: `bypass-default-mode`, `auto-default-mode`, `broad-additional-directory`, the `sandbox-*` rules |
| Style and schema linting | Findings that change no outcome | Only what changes behaviour: `ignored-file`, `ignored-value`, `unsupported-rule-syntax`, `mcp-invalid-entry`. `legacy-rule-syntax` (pedantic) is the exception: a form Claude Code still accepts |

## Decision

We will judge configuration only by its blast radius: the commands, files, URLs and MCP tools the harness can use without a prompt, and the credentials it can read and the destinations it could send them to, each traced to the settings file that allows it, read from files without running anything. We will leave out checks that match the format of values or text, run hooks or MCP servers, block tool calls, rate or map findings, rewrite configuration, or check settings that grant no permissions.

## Consequences

### Positive

- Every finding answers the same question and names the file behind it, so `audit`, `show` and `why` stay consistent.
- Output is the same between runs and needs no network or keys, which keeps CI results reproducible.
- Secrets are flagged by where they sit, so hashes and other credential-shaped strings elsewhere raise no findings.
- The scope stays small enough to check against Claude Code itself, version by version.

### Negative

- A secret under a name that does not look like a credential, or in a file the tool does not read, goes unreported; a dedicated secret scanner is still needed.
- Manipulative instructions in `CLAUDE.md`, skills or agent prompts, and steering text in MCP tool descriptions, are not reported; a content scanner is still needed.
- Hooks and MCP servers are never run, so their run-time behaviour is not tested.
- There is no single rating for dashboards and no compliance mapping for audits, and every fix is applied by hand.

### Known gaps

Delivery is staged. Not built yet:

- Secret reach: plaintext credentials in a settings `env` block; environment variables HTTP hooks send to a URL (`httpHookAllowedEnvVars`); credential files the harness can read without asking, from the merged allow rules and the sandbox settings; and, after that, a readable credential with a way out that needs no prompt.
- Grants and hooks declared in skill and agent frontmatter, and plugin contents (`README.md:7`).

## References

- ADR-0001, ADR-0002, ADR-0003
- `README.md`, `docs/rules.md`, `docs/ARCHITECTURE.md`
- `src/claude/rules.rs` (rule definitions; `plaintext_secrets` at line 413), `src/main.rs`
