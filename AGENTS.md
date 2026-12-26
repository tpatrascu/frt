# Agent instructions

## Backwards compatibility policy

This project is in the research and development state, do not preserve backwards compatibility of on disk file formats, memory formats, ABIs, APIs across iterations. All should be version V1 and you should update that version.

## Ignored directories

- Do not read, search, index, edit, or write anything under `proompts/`.
- Do not include `proompts/` contents in context, summaries, or suggestions, even if a file path or name seems relevant.
- Treat `proompts/` as out of scope for this repository.

These rules apply to all coding agents working in this repo, including Codex and Antigravity. Claude Code reads the same rule from `.claude/settings.json`, and `CLAUDE.md` is not needed for it.
