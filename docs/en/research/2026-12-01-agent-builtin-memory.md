# Built-in agent memory: where it lives, how to disable it, how to migrate it

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-01-agent-builtin-memory.md)

Date: 2026-12-01. For M8.7 §7: `zam init` disables built-in agent memory and migrates its entries to ZeroAIMemory (`q:01M8RMPP75EF1BPRD08MSCA8QJ` → option A, extended by the owner to all agents).

Sources are documentation, changelogs, and source code on GitHub (links in the table). "Not found" means it was not found in the sources. This is not proof that the feature does not exist.

## Summary

| Agent (version) | Memory | Where | Disable per project | Globally | Migration |
|---|---|---|---|---|---|
| Claude Code 2.1.333 | auto memory, enabled | `~/.claude/projects/<slug>/memory/*.md` + `MEMORY.md` index; `CLAUDE_CONFIG_DIR`, `autoMemoryDirectory` | `autoMemoryEnabled: false` in `.claude/settings.local.json` | same in `~/.claude/settings.json`; `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` | md with frontmatter `name`, `description`, `metadata.type` |
| Codex CLI rust-v0.172.0 | Memories, `[features] memories`, disabled by default | one per machine: `$CODEX_HOME/memories/` (v1) or `memories_v2/`; md under git + SQLite; entries contain `cwd:`, `git_branch:` lines | `.codex/config.toml`: `[features] memories = false`, `[memories] generate_memories = false`, `use_memories = false`; applies only in a trusted project | same keys in `~/.codex/config.toml` | md, filtered by `cwd:` |
| Kimi Code 2.8.1 | not found | — | — | — | — |
| Qwen Code v0.29.1 | Managed Auto-Memory and Auto-Dream, **enabled** (since v0.15.0) | `~/.qwen/projects/<sanitizeCwd>/memory/` (`MEMORY.md` index, md with frontmatter, `pinned/`); `~/.qwen/memories/` is cross-project; `QWEN_CODE_MEMORY_BASE_DIR`, `QWEN_CODE_MEMORY_LOCAL=1` → `<project>/.qwen/memory` | `.qwen/settings.json`: `memory.enableManagedAutoMemory = false`, `memory.enableManagedAutoDream = false` | same in `~/.qwen/settings.json` | md |
| Gemini CLI v0.71.1 | explicit (model edits md) always; Auto Memory is disabled | `~/.gemini/GEMINI.md`, `~/.gemini/tmp/<slug>/memory/MEMORY.md` (slug is the `~/.gemini/projects.json` registry) | `.gemini/settings.json`: `experimental.autoMemory = false`; writing to a private `MEMORY.md` by key cannot be disabled | same in `~/.gemini/settings.json` | md |
| Cursor | removed in IDE (2.1.x, November 2025); Memories tool available in cloud Automations | cloud | nothing to disable | — | "Export memories" (older versions) |
| GitHub Copilot | Copilot Memory, cloud. Pro/Pro+ — enabled since 2026-03-04 | GitHub (repository facts, preferences). VS Code — local `/memories/`, optional `.github/copilot-memories.jsonl` | Interface only: Repository Settings → Copilot → Memory | `~/.copilot/settings.json` `"memory": false`, `/memory off` | No API |
| Google Antigravity | Knowledge Items | `~/.gemini/antigravity/knowledge/` (per third-party description) | Key not found | Not found | Not confirmed |
| OpenCode v2.4.3 | `experimental.home_memory`, disabled in releases | `~/.local/share/opencode/files/memory/[projects/<name>/]` | `opencode.json`: `experimental.home_memory = false` | `~/.config/opencode/opencode.json` or `OPENCODE_FLAGS=-home_memory` | md |

Path derivation by agent:
- **Claude Code:** slug — the project path, where every character outside `[A-Za-z0-9]` is replaced with `-`. For example, `H:\Documents\GitHub\ZeroAIMemory` → `H--Documents-GitHub-ZeroAIMemory`.
- **Qwen Code:** `sanitizeCwd` — absolute path, lowercase on Windows, characters outside
  `[a-zA-Z0-9]` → `-`.
- **Gemini CLI:** slug — lowercase directory name, characters outside `[a-z0-9]` → `-`, on collision — `-N`, tracked in the registry.

## Solutions for `zam init` (M8.7 §7)

**An adapter exists if** the agent has on-disk memory or a disable key:
- **Claude Code and Qwen Code** — migration and disabling per project.
- **Codex** — disabling per project and migration of entries whose `cwd:` is inside the project.
- **OpenCode** — disabling per project, migration from `memory/projects/<project-name>/`.
- **Gemini CLI** — disabling Auto Memory per project and migration of private `MEMORY.md`. Writes to this file cannot be disabled — `zam init` and `zam status` state this.

**Stub adapter with no actions** — for Kimi Code, Cursor, Antigravity:
- Kimi Code and Cursor (IDE) have no memory.
- Antigravity has no key and no confirmed format.

**Advice to the user only** — for Copilot. Memory is in the cloud, there is no key in project files. Advice: "Repository Settings → Copilot → Memory" and `~/.copilot/settings.json` `"memory": false`.

**Globally, `zam init` does not disable anything.** If it is not allowed for a project, the key is named in the output.

**Where the adapter applies.** An agent is considered in use in a project if one of the following conditions is met:
- `zam init` installs hooks for it.
- The project contains its settings directory: `.claude/`, `.codex/`, `.qwen/`, `.gemini/`, or
  `opencode.json`;
- The agent has memory for this project.

`zam init` does not create files for agents that are not in use.

## Links

- Claude Code: https://code.claude.com/docs/en/memory.md#enable-or-disable-auto-memory
- Codex: https://github.com/openai/codex/blob/main/codex-rs/memories/write/src/storage.rs ,
  https://github.com/openai/codex/blob/main/codex-rs/config/src/types.rs ,
  https://learn.chatgpt.com/docs/config-file/config-reference
- Kimi Code: https://www.kimi.com/code/docs/en/kimi-code-cli/changelog
- Qwen Code: https://github.com/QwenLM/qwen-code/blob/main/docs/users/features/memory.md ,
  https://github.com/QwenLM/qwen-code/blob/main/packages/core/src/memory/paths.ts
- Gemini CLI: https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/auto-memory.md ,
  https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/config/storage.ts
- Cursor: https://forum.cursor.com/t/are-my-memories-gone/144057
- Copilot: https://docs.github.com/en/copilot/concepts/agents/copilot-memory ,
  https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference
- Antigravity: https://antigravity.google/docs/agent-settings.md
- OpenCode: https://github.com/anomalyco/opencode/blob/v2.4.3/packages/core/src/plugin/home-memory.ts
