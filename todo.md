# todo.md

## `junction` MCP tools

- `suggest_pr`: the agent suggests a pull request (title, body, base) instead of opening one. It shows in the tray over the composer beside commit suggestions; the user edits and confirms it, and Junction pushes (`git::push`) and opens it with `gh pr create` as the `gh` account from Settings. A store table for it (or a kind on `commit_suggestions`), and a line in `BRIEFING`. It can read the session's PRs through `context_tool` to offer updating an open one instead
