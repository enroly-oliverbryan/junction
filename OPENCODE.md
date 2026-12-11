# OpenCode

Junction's chat and OpenCode client come from [opencode-rune](https://github.com/anomalyco/opencode-rune): `opencode-kit` and `session-view` are git dependencies pinned to opencode-rune `7f4fc98`, whose Rune rev is Junction's `247b3eb`, so the graph has one Rune.

`scripts/update-opencode-rune` moves both pins together (opencode-rune's latest `dev`, or a given commit, and the Rune it builds against) and updates the short revs quoted here and in `AGENTS.md`.
