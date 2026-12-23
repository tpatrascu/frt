# Agent instructions

## Ignored directories

- Do not read, search, index, edit, or write anything under `proompts/`.
- Do not include `proompts/` contents in context, summaries, or suggestions, even if a file path or name seems relevant.
- Treat `proompts/` as out of scope for this repository.

These rules apply to all coding agents working in this repo, including Codex and Antigravity. Claude Code reads the same rule from `.claude/settings.json`, and `CLAUDE.md` is not needed for it.
