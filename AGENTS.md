# Agent instructions

## Backwards compatibility policy

This project is in the research and development state, do not preserve backwards compatibility of on disk file formats, memory formats, ABIs, APIs across iterations. All should be version V1 and you should update that version.

## Long random runs

- Do not start the long random runs of `frt-sim` by yourself, also not at the end of a phase or before a commit. Only the user decides when they run. These are the 200,000 runs in memory and the 10,000 with fdb (`--test net`), and other runs of similar length.
- This also applies if the exit check of a plan asks for them. Do the other checks, write in the results that the long runs are open, and tell the user. A phase does not have to wait for them.
- Short runs after a change are fine, up to a few thousand in memory:
  `cargo run --locked --release -p frt-sim -- --test net --store memory --runs 3000 --seed <new number>`

## Ignored directories

- Do not read, search, index, edit, or write anything under `proompts/`.
- Do not include `proompts/` contents in context, summaries, or suggestions, even if a file path or name seems relevant.
- Treat `proompts/` as out of scope for this repository.

These rules apply to all coding agents working in this repo, including Codex and Antigravity. Claude Code reads the same rule from `.claude/settings.json`, and `CLAUDE.md` is not needed for it.
