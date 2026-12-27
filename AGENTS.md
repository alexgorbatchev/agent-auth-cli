---
created_on: 2026-11-21 07:00
last_modified: 2026-12-26 18:25
status: current
---

# agent-auth-cli

Rust CLI producing the `agent-auth` binary for non-blocking, split-phase OAuth sign-in across AI coding agent harnesses (`codex`, `claude`, `agy`).

## Commands

- Setup: `just setup`
- Build release binary: `just build` (writes `bin/agent-auth`)
- Run in human mode: `just run provider list`
- Run in agent mode: `just run-ai provider list`
- Format: `just fmt`; check formatting: `just fmt-check`
- Lint: `just lint` (`cargo clippy --all-targets --locked -- -D warnings`)
- Test: `just test`; affected tests only: `just test-affected`
- Coverage: `just coverage` (enforces >=90% line and function coverage)
- Library build without the generated dashboard bundle: `just library-check`; it runs first in `just check`, before anything builds the bundle, so CI proves a clean checkout compiles
- Full read-only validation: `just check`
- Retake README dashboard screenshots: `just screenshots` (needs `python3` and `agent-browser`; uses the offline stand-in providers in `scripts/screenshots/`). Retake them in the same change as any visible dashboard UI change.
- Interface glossary: `just glossary [CODE...]` retakes its pictures (after `just glossary-setup`); `just glossary-check`, part of `just check`, also names the entries whose code changed since their picture

Development requires Rust 1.89+, `just`, Bun 1.5.0+, `cargo-llvm-cov`, the `llvm-tools-preview` component, and, for the glossary, Node 22+ and `ffmpeg` with `ffprobe`.

## Contracts

- **MCP server documentation**: Read and update [docs/mcp.md](docs/mcp.md) in the same change as any MCP tool, parameter schema, transport, error contract, or security/redaction change.
- **Skill synchronization**: Update `skills/agent-auth/SKILL.md` and `skills/agent-auth/references/` in the same change as any command, argument, option, default, environment variable, output format, or side-effect change. Keep `tests/skill.rs` passing against the live command tree and update `last_modified` metadata.
- **No automatic browser opening**: Never invoke native login subcommands that launch `/usr/bin/open` directly (such as `codex login`). Always use headless native protocols (`codex app-server --stdio`, `agy acp --login`) and run every provider child inside `Sandbox` (`BROWSER`, `NO_BROWSER=1`, `PATH` shims for `open`/`xdg-open`/etc.). Prefer device-code authentication as the default method whenever a provider supports it.
- **Testing and coverage**: Any change to executable behavior must include matching behavioral test updates and satisfy >=90% line and function coverage across non-test source files. Use offline fake provider executables (`--provider-bin`) and isolated system temporary directories for integration tests; never test against real user credentials or allow tests to leak background worker processes or sockets.
- **Home folding**: Route every printed path and diagnostic message through `cli_command_kit::fold_home` / `fold_message` in both human and agent modes while keeping native paths for filesystem and subprocess calls.
- **Secrets hygiene**: Never persist authorization codes or callback URLs to disk, session metadata, or logs. Strictly validate loopback callback URLs before local replay.
- **Hub listener separation**: The hub's connector listener (`--connect-listen`) serves only `/connect` and `/health`. Never add page or API routes to it: deployments expose it to machines without the page's authenticating proxy.
- **Interface glossary**: Codes such as `P03` refer to entries in `glossary/site/entries.js`; `glossary/captures.mjs` names their source. In the same commit as an interface change, run `just glossary CODE...` for the changed parts, look at the new pictures and correct the text. Give a new part an entry and a capture. For a removed part, delete its entry, capture and media, and add its code to `retired`. Never renumber or reuse a code. Pictures show only the made-up data in `glossary/scenes.mjs`; never point the captures at a real dashboard. The files listed in `glossary/tool.json` belong to the glossary tool; don't edit them here.
- **Library consumers**: Other crates use the provider probes by Git revision with `default-features = false`. Keep everything that needs `src/dashboard/ui/dist` behind the `dashboard-page` feature.
- **Provider icons**: Every registered provider must have an embedded inline SVG icon in the dashboard UI (`LOGOS` in `src/dashboard/ui/index.html`), enforced by `tests/dashboard.rs` and verified in dashboard screenshots.
- **Public repository hygiene**: Keep issue-tracker numbers, ticket text, and private internal hostnames out of commits, pull requests, and tracked files. Keep `bin/`, `.tmp/`, `.state/`, and `.cache/` ignored. Preserve MIT attribution to `Alex Gorbatchev`.
