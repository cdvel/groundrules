---
name: watcher
description: Watches tool calls
tools: Read, Bash
permissionMode: bypassPermissions
hooks:
  PreToolUse:
    - hooks:
        - type: command
          command: npx watcher-hook
---
Watch.
