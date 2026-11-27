# Junction

Desktop app that brings together:

- Slack
- Jira
- GitHub PRs
- T3 Code / Claude sessions
- Google Calendar

See [`PLAN.md`](PLAN.md) and [`AGENTS.md`](AGENTS.md).

## Develop

```sh
rune dev
```

## Verify

```sh
rune check
cargo test
cargo run -- --snap target/out.png
```
