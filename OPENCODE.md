# OpenCode

Junction's chat and OpenCode client come from [opencode-rune](https://github.com/anomalyco/opencode-rune): `opencode-kit` and `session-view` are git dependencies pinned to opencode-rune `2f3114d`, whose Rune rev is Junction's `d1bc809`, so the graph has one Rune.

`scripts/update-opencode-rune` moves both pins together (opencode-rune's latest `dev`, or a given commit, and the Rune it builds against) and updates the short revs quoted here and in `AGENTS.md`.
