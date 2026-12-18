# OpenCode

Junction's chat and OpenCode client come from OpenCode Desktop, in [anomalyco/opencode](https://github.com/anomalyco/opencode)'s `packages/desktop` (it was [opencode-rune](https://github.com/anomalyco/opencode-rune) until that was archived and merged in, anomalyco/opencode#70567): `opencode-kit` and `session-view` are git dependencies pinned to opencode `7e1feaf`, whose Rune rev is Junction's `4bf84a6`, so the graph has one Rune.

`scripts/update-opencode` moves both pins together (opencode's latest `dev`, or a given commit, and the Rune it builds against) and updates the short revs quoted here and in `AGENTS.md`.
