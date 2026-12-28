---
name: reviewer
description: Reviews changes
tools: Read, Grep, Bash
permissionMode: acceptEdits
hooks:
  Stop:
    - hooks:
        - type: command
          command: npx lint-report
---
Review the diff.
