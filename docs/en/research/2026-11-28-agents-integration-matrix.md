# ZeroAIMemory integration with other agents: capability matrix

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-28-agents-integration-matrix.md)

Research date: 2026-11-28. All information is taken from official documentation and official repositories (links in each section). Anything that could not be confirmed by a primary source is marked **"unconfirmed"**. Information from forums and third-party parsers is marked **"unofficial"**.

Our event identifiers (as in the Claude/Codex adapter): `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `SubagentStart`, `Stop`, `PreCompact`, `PostCompact`, `SessionEnd`. In the examples below, the subcommand names `zam hook <...> --agent <kind>` follow the pattern of the current ones (`pre-tool`, `prompt`, `checkpoint`, `post-tool`). The final names must be verified against `crates/zam-cli/src/cmd/init/merge.rs`.

## 1. Summary matrix

| Agent (version) | Instructions | MCP (stdio) | Hooks | Session journals | Headless | Recommended level |
|---|---|---|---|---|---|---|
| **Kimi Code CLI** 2.8.1 (2026-11-26) | `AGENTS.md`, `.kimi-code/AGENTS.md`, global `~/.kimi-code/AGENTS.md`. CLAUDE.md — unconfirmed | yes: `.kimi-code/mcp.json` (project, after trust) and `~/.kimi-code/mcp.json`, `mcpServers` | yes, Claude dialect (20 events), but **only at the user level**: `~/.kimi-code/config.toml` `[[hooks]]` or a plugin | JSONL: `~/.kimi-code/sessions/<ws>/<sid>/agents/main/wire.jsonl`, schema not documented | `kimi -p … --output-format stream-json` | **full**, hooks via a user plugin `zam` |
| **Qwen Code** 0.29.0 (Nov 28) | `QWEN.md`, `.qwen/QWEN.local.md`, `~/.qwen/QWEN.md`, plus `AGENTS.md` | yes: `.qwen/settings.json` / `~/.qwen/settings.json`, `mcpServers` | yes, nearly 1:1 with Claude (23 events, `hookSpecificOutput.additionalContext`), project level | JSONL: `~/.qwen/projects/<cwd>/chats/<sessionId>.jsonl`, the `ChatRecord` schema is available in the source code | `qwen -p … -o json\|stream-json` | **full**, the cheapest option |
| **Google Antigravity** (App 2.36.0 from 2026-11-27, IDE, CLI `agy`) | `AGENTS.md`/`GEMINI.md`, `.agents/rules/*.md`, global `~/.gemini/…`. CLAUDE.md — unconfirmed | yes: `.agents/mcp_config.json`, `~/.gemini/config/mcp_config.json`, `mcpServers` | yes, its own dialect: 6 events, `injectSteps`, `decision`. `.agents/hooks.json` (shared across App, IDE, and CLI) | JSONL: `<app_data_dir>/brain/<conversationId>/.system_generated/logs/transcript.jsonl`, fields are not documented | CLI only: `agy -p … --output-format json\|stream-json` | **Full** (CLI and IDE share one implementation), events are less rich |
| **Cursor** (IDE; CLI `agent` 2026.11.19) | `.cursor/rules/*.mdc`, `AGENTS.md` (nested). CLI also reads `CLAUDE.md` at the root | yes: `.cursor/mcp.json`, `~/.cursor/mcp.json`, `mcpServers` | Yes, its own dialect (18 agent events), `.cursor/hooks.json`. **Picks up Claude hooks from `.claude/settings*.json`** | The path is provided by the hook (`transcript_path`); on disk it is `~/.cursor/projects/<slug>/agent-transcripts/…jsonl` (unofficial) | `agent -p … --output-format json\|stream-json --force` | **Full**, with protection against double invocation |
| **GitHub Copilot**: VS Code (Copilot harness), Copilot CLI, cloud agent | `.github/copilot-instructions.md`, `.github/instructions/*.instructions.md`, `AGENTS.md`; CLI and cloud agent also read `CLAUDE.md`, `GEMINI.md` | Yes: CLI — `.mcp.json`, `.github/mcp.json`, `~/.copilot/mcp-config.json`; VS Code (Copilot harness) — `~/.copilot/mcp-config.json` and root-level `.mcp.json`; cloud agent — JSON in repository settings | Yes, shared harness format: `.github/hooks/*.json`, `~/.copilot/hooks/`; VS Code — preview. **VS Code also reads `.claude/settings*.json`** | CLI: `~/.copilot/session-state/<id>/events.jsonl` and `session-store.db`, schema is not documented; VS Code: local SQLite | CLI: `copilot -p … --allow-all-tools --output-format json` | CLI and VS Code — **full** (one implementation); cloud agent — **instructions only** (the server is unreachable on the LAN) |
| **OpenCode** v2.4.2 (Nov 26; the v1.19.6 branch is also still active) | `AGENTS.md` (traverses up to the root), global `~/.config/opencode/AGENTS.md`; `CLAUDE.md` as a fallback | Yes: `opencode.json(c)`, `mcp.servers` (V2), `command` — an array | No command hooks; there are **TS/JS plugins** (V2 API: `prompt`, `context`, `execute.before/after`, `permission`, `compaction`) | SQLite `~/.local/share/opencode/opencode.db`; export `opencode session export <id>` | `opencode run --format json --auto …` | First **MCP + instructions**, then full support via a plugin adapter layer |

## 2. Kimi Code CLI (Moonshot)

> **Clarified by reconnaissance of the installed Kimi Code 2.7.3 (2026-11-29, M8 wave 1,
> `docs/specs/2026-11-29-m8-agents.md` §2.1)** — it is more accurate than the 2.8.1 documentation below: the hook input is
> `prompt` as an array of parts, the file path is `tool_input.path`, the error is an object; **`transcript_path`
> is not present in the input** (the journal is via `session_index.jsonl`); text into context — only via `message` or
> non-JSON stdout (`additionalContext` in Claude format is discarded) and **only for
> `UserPromptSubmit`** — the `SessionStart` response is not read, `PreToolUse` is block-only,
> `PostToolUse*` — without waiting for a response. Hooks are implemented as `[[hooks]]` entries in `config.toml`.
> (verified in `kimi doctor`), not as a plugin.

Sources: <https://github.com/MoonshotAI/kimi-code> repository (MIT license), <https://moonshotai.github.io/kimi-code/en/> documentation, <https://moonshotai.github.io/kimi-code/en/release-notes/changelog.html> changelog (latest version 2.8.1 dated 2026-11-26). Kimi Code replaced the old `kimi-cli` (`~/.kimi`), and the migration is described in <https://moonshotai.github.io/kimi-code/en/guides/migration.html>. The old kimi.com reference pages with `~/.kimi/…` paths are outdated.

1. **Instructions.** <https://moonshotai.github.io/kimi-code/en/customization/agents.html>
   - Project: `AGENTS.md` or `.kimi-code/AGENTS.md`. The content is injected into the system prompt through the `${agents_md}` variable.
   - Globally: `$KIMI_CODE_HOME/AGENTS.md` (`~/.kimi-code/AGENTS.md` by default) and cross-tool `~/.agents/AGENTS.md`.
   - The merge order and the reading of nested `AGENTS.md` per page are not confirmed. Reading CLAUDE.md is not confirmed.
2. **MCP.** <https://moonshotai.github.io/kimi-code/en/customization/mcp.html>
   - User: `~/.kimi-code/mcp.json`. Project: `.kimi-code/mcp.json` at the root of the git repository, and it works only after the project is trusted. Project entries with the same name override user entries.
   - Transports: stdio (`command`), HTTP (`url`), and the deprecated SSE (`"transport": "sse"`).
   - `startupTimeoutMs` defaults to 30000. No limit on the number of tools is specified. Management in the interface: `/mcp-config`, `/mcp`.
   ```json
   { "mcpServers": { "zam": { "command": "zam", "args": ["mcp"] } } }
   ```
3. **Hooks.** <https://moonshotai.github.io/kimi-code/en/customization/hooks.html>, <https://moonshotai.github.io/kimi-code/en/customization/plugins.html>
   - **Events:** `SessionStart` (matcher `startup`/`resume`), `UserPromptSubmit`, `UserPromptQueued`, `TurnStarted`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PermissionRequest`, `PermissionResult`, `SubagentStart`, `SubagentStop`, `TaskStarted`, `Stop`, `StopFailure`, `Interrupt`, `PreCompact`, `PostCompact` (`manual`/`auto`), `Notification`, `SessionHeartbeat`, `SessionEnd` (`exit`/`archive`).
   - **Where they are defined:** `[[hooks]]` in `~/.kimi-code/config.toml` (exactly 4 fields: `event`, `matcher`, `command`, `timeout`; an extra field breaks loading of the entire config) or in a plugin (`kimi.plugin.json`, an array of `hooks`). **There are no project-level hooks, and there are no project-level plugins either.**
   - **Input (stdin):** `hook_event_name`, `session_id`, `session_title`, `client_type`, `cwd`. `Stop` also has `transcript_path`, `turn_id`, `response_text`, `stop_hook_active`. The `tool_name`/`tool_input` fields are not formally documented, but they are used in the example.
   - **Response:** exit code 0 allows the action, and stdout "may be added to the context." Exit code 2 blocks it, and the reason is taken from stderr. All other codes and timeouts let the action through (fail-open). JSON response: `hookSpecificOutput.permissionDecision: "deny"`, `additionalContext` (only `SessionStart`), `updatedInput` (`PreToolUse`), `updatedToolOutput` (`PostToolUse`). Only `PreToolUse`, `Stop`, and `UserPromptSubmit` can block. Injecting text from `UserPromptSubmit` confirms the fix in 2.2.0.
   - **Mapping to our events:** all 10 exist one-to-one (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `SubagentStart`, `Stop`, `PreCompact`, `PostCompact`, `SessionEnd`).
4. **Journals.** <https://moonshotai.github.io/kimi-code/en/configuration/data-locations.html>
   - Root: `~/.kimi-code` (Windows: `C:\Users\<name>\.kimi-code`), moved via `KIMI_CODE_HOME`.
   - Session: `sessions/<workspaceId>/<sessionId>/`, where `workspaceId = wd_<slug>_<первые 12 символов sha256 корня проекта>` (for managed workspaces, `wm_<uuid>`; worktrees share the directory with the main checkout).
   - Session files: `agents/main/wire.jsonl` (the full conversation record, used for resume and replay), `agents/agent-N/wire.jsonl` for subagents, and metadata in `state.json` (title, last prompt, created/updated, forkedFrom).
   - Session index: `session_index.jsonl` at the root (`sessionId`, `sessionDir`, `workDir`, `projectRoot`).
   - **The `wire.jsonl` entry schema is not documented — not confirmed.** Fixtures from real runs are needed.
5. **Headless.** <https://moonshotai.github.io/kimi-code/en/reference/kimi-command.html>
   - `kimi -p "<prompt>" --output-format text|stream-json` (in this mode confirmations are disabled), continuation: `-S/--session <id>` and `-c/--continue`.
   - `session_id` is printed to stderr (text) or as a `session.resume_hint` string (stream-json). Exit code 4 means the session is busy.
   - In the hook, the id is taken from `session_id`. There is no environment variable with the id. The id is not passed in MCP.
   - There is also `kimi acp` (Agent Client Protocol) for managing from the editor.
6. **Recommendation: full.** `zam init --agent kimi` writes:
   - a block in `AGENTS.md` (shared with Codex).
   - `.kimi-code/mcp.json`;
   - Hooks exist only at the user level. A user-level `zam` plugin (a directory with `kimi.plugin.json` and `hooks[]`, installed via `/plugins install <path>`, copied into `~/.kimi-code/plugins/managed/zam/`) is better than editing `config.toml`, because the strict `[[hooks]]` schema risks breaking the config. Since the hook is global, `zam hook` must exit silently if `cwd` is not bound to the solution.

   Example (TOML, if you still write into `config.toml`):
   ```toml
   [[hooks]]
   event = "SessionStart"
   command = "zam hook session-start --agent kimi"
   timeout = 10
   [[hooks]]
   event = "PreToolUse"
   matcher = "Bash|Write|Edit"   # имена инструментов Kimi — не подтверждено
   command = "zam hook pre-tool --agent kimi"
   timeout = 5
   ```
   **Risks:**
   - a high release pace (2.6→2.8 in a week).
   - Hooks and plugins are never project-scoped.
   - The `wire.jsonl` schema is not documented.
   - The plugin is copied at install time, so a reinstall is required after a `zam` update.

## 3. Qwen Code (Alibaba)

Sources: <https://github.com/QwenLM/qwen-code> (latest stable v0.29.0 from November 28, the year is not stated on the page), <https://qwenlm.github.io/qwen-code-docs/en/> documentation. The site has a "1.x" branch, which is a documentation branch label, not a CLI version. Qwen Code is a fork of Gemini CLI.

1. **Instructions.** <https://qwenlm.github.io/qwen-code-docs/en/users/features/memory/> (updated 2026-11-13)
   - Files: `~/.qwen/QWEN.md` (global), `QWEN.md` at the project root, `.qwen/QWEN.local.md` (personal, loaded after the project one). Import: `@path`.
   - An existing `AGENTS.md` is also read ("Qwen reads that too"). The `context.fileName` setting (a string or an array, default `undefined`) sets different names.
   - CLAUDE.md is not mentioned, so this is unconfirmed.
2. **MCP.** <https://qwenlm.github.io/qwen-code-docs/en/users/features/mcp/> (2026-10-19)
   - Set in the `mcpServers` file `.qwen/settings.json` (project) or `~/.qwen/settings.json` (user). Command: `qwen mcp add -s project zam zam mcp`.
   - Fields: `command`, `args`, `env`, `cwd`, `timeout` (ms, default 600000), `trust`, `includeTools`/`excludeTools`.
   - Transports: stdio, `httpUrl` (Streamable HTTP), `url` (deprecated SSE). The documentation states no limit on the number of tools.
   ```json
   { "mcpServers": { "zam": { "command": "zam", "args": ["mcp"], "timeout": 30000 } } }
   ```
3. **Hooks.** <https://raw.githubusercontent.com/QwenLM/qwen-code/main/docs/users/features/hooks.md>, <https://qwenlm.github.io/qwen-code-docs/en/users/features/hooks/>
   - **Structure** — same as Claude: `"hooks": { "<Event>": [ { "matcher": "...", "hooks": [ { "type": "command", "command": "...", "timeout": 10 } ] } ] }`. Handler types: `command`, `http`, `prompt`.
   - **Where they are set:** `.qwen/settings.json`, `.qwen/settings.local.json`, `~/.qwen/settings.json`, system files, and the frontmatter of skills and subagents. Project hooks require approval (`~/.qwen/hookApprovals.json`) and folder trust. `disableAllHooks` disables all of them.
   - **Events (23):** `PreToolUse`, `PostToolUse`, `PostToolUseFailure`, `PostToolBatch`, `UserPromptSubmit`, `UserPromptExpansion`, `SessionStart` (`startup`/`resume`/`clear`/`compact`), `SessionEnd`, `SessionDelete`, `MessageDisplay`, `Stop`, `StopFailure`, `SubagentStart`, `SubagentStop`, `PreCompact`, `PostCompact`, `Notification`, `PermissionRequest`, `PermissionDenied`, `TodoCreated`, `TodoCompleted`, `InstructionsLoaded`, `FileChanged`.
   - **Input:** `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `timestamp`, `permission_mode`, and inside a subagent also `agent_id`. Per event:
     - `UserPromptSubmit`: `prompt`;
     - `PreToolUse`: `tool_name`, `tool_input`, `tool_use_id`;
     - `PostToolUseFailure`: `error`, `is_interrupt`, `duration_ms`;
     - `SubagentStart`: `agent_id`, `agent_type`;
     - `PreCompact`: `trigger`;
     - `SessionEnd`: `reason`.
   - **Response:** exit code 0 — stdout is parsed as JSON. Exit code 2 — block, and stderr goes to the model. JSON fields: `continue`, `stopReason`, `systemMessage`, `decision`, `reason`, `hookSpecificOutput{hookEventName, additionalContext, permissionDecision: allow|deny|ask}`.
   - **Compatibility with Claude:** matchers accept Claude tool names (`Bash`, `Read`, `Write`, `Edit`), hooks are given `QWEN_PROJECT_DIR`, `CLAUDE_PROJECT_DIR`, `GEMINI_PROJECT_DIR`, and there is `qwen hooks migrate --from-claude`. v0.28.7 added loading of Claude Code mods.
   - **Match with our events:** all 10 — one to one.
4. **Journals.** Sources: <https://raw.githubusercontent.com/QwenLM/qwen-code/main/packages/core/src/services/chatRecordingService.ts>, <https://raw.githubusercontent.com/QwenLM/qwen-code/main/packages/core/src/config/storage.ts>
   - **Path:** `<runtimeBaseDir>/projects/<sanitizeCwd(projectRoot)>/chats/<sessionId>.jsonl`, defaults to `~/.qwen/…`. Overridden via `QWEN_HOME` and `QWEN_RUNTIME_DIR`.
   - A comment in the code names a different path, `~/.qwen/tmp/<project_id>/chats/`. Because of this discrepancy, it is more reliable to take the path from the `transcript_path` hook.
   - **`ChatRecord` write:** `uuid`, `parentUuid` (tree; branches after rewind are kept), `sessionId`, `timestamp` (ISO 8601), `type` (`user|assistant|tool_result|system`), `subtype` (`chat_compression`, `custom_title`…), `message` (role and parts in API format), `cwd`, `version`, `gitBranch`, `toolCallResult`, `usageMetadata`, `model`, `promptId`. The file is only appended to.
   - There are also structural logs `~/.qwen/logs/sessions/<projectId>/<sessionId>/segments/<runId>.jsonl` (<https://qwenlm.github.io/qwen-code-docs/1.x/en/users/data-privacy/>).
5. **Headless.** <https://qwenlm.github.io/qwen-code-docs/en/users/features/headless/> (2026-11-13)
   - `qwen -p "<prompt>" -o json|stream-json`, `--input-format stream-json`, `--approval-mode yolo` or `-y`, `--continue`, `--resume`.
   - In JSON, every message has `session_id`. `--session-id` is undocumented. `--safe-mode` disables hooks and MCP.
   - In the hook, the id is taken from `session_id`.
6. **Recommendation: full, first in the queue.** `zam init --agent qwen` writes:
   - block in `AGENTS.md` (Qwen reads it; a separate `QWEN.md` is not needed);
   - `.qwen/settings.json`: merging `mcpServers.zam` and `hooks` in Claude format, with the same `Write|Edit|Bash` matchers.

   The hook response uses the same renderer as for Claude (`hookSpecificOutput`).

   **Risks:**
   - approval of project hooks is needed (the first run is interactive, and in headless tests it is unconfirmed);
   - high release cadence;
   - the path to chats in the code diverges from the comment.

## 4. Google Antigravity (App, IDE, CLI `agy`)

Sources: <https://antigravity.google/llms.txt> index; pages in `.md` form: <https://antigravity.google/docs/hooks.md>, <https://antigravity.google/docs/rules.md>, <https://antigravity.google/docs/mcp.md>, <https://antigravity.google/docs/cli/headless.md>, <https://antigravity.google/docs/cli/commands/resume.md>, <https://antigravity.google/docs/cli/gcli-migration.md>, <https://antigravity.google/docs/changelog.md> (App v2.36.0 dated 2026-11-27; the IDE and CLI versions are not on the page — unconfirmed). Antigravity CLI (`agy`) — update path from Gemini CLI.

1. **Instructions.** All found files are merged, nothing is overridden.
   - **Working directory** and its parents up to the repository root: `AGENTS.md` or `GEMINI.md`, `.agents/AGENTS.md`, `.agents/GEMINI.md`, `.agents/rules/*.md` (requires `trigger` frontmatter: `always_on`, `model_decision`, `glob`, `manual`; the deprecated `.agent/rules` also works). Subfolders below the working directory are not read.
   - **Globally:** `~/.gemini/AGENTS.md`, `~/.gemini/GEMINI.md`, `~/.gemini/config/AGENTS.md`, `~/.gemini/config/GEMINI.md`, `~/.gemini/config/rules/*.md`.
   - **Limits:** file up to 24,000 bytes, budget for global and `always_on` rules — 20,000 tokens.
   - CLAUDE.md is not mentioned — unconfirmed (App 2.30.0 can import Claude Code, Codex, and Cursor instructions into the plugin).
2. **MCP.**
   - Globally: `~/.gemini/config/mcp_config.json`. Working directory: `<workspace>/.agents/mcp_config.json`. Plus plugins.
   - Transports: stdio and Streamable HTTP only (`serverUrl` or `url`). `httpUrl` and SSE are not supported.
   - `timeoutSeconds`: connection 300 s, invocation 180 s. The limits on the number of tools are not stated in the documentation — unconfirmed.
   ```json
   { "mcpServers": { "zam": { "command": "zam", "args": ["mcp"] } } }
   ```
3. **Hooks.**
   - **Where they are defined:** `.agents/hooks.json` (working directory) and `~/.gemini/config/hooks.json` — shared by App, IDE and CLI, plus the `hooks.json` plugin (App and CLI). The `hooks` key in `~/.gemini/antigravity-cli/settings.json` is not loaded.
   - **Structure:** the top level consists of named hook sets, and events live inside them. Tool events have `matcher` (a regular expression, where `*` means all) and a `hooks` array, while the rest go straight to a list of handlers. A handler has `type: "command"`, `command`, `timeout` (in seconds, 30 by default) and `enabled`.
   - **Events (6 in total):** `SessionStart`, `PreInvocation`, `PostInvocation`, `PreToolUse`, `PostToolUse`, `Stop`.
   - **Input (camelCase):** `conversationId`, `workspacePaths`, `transcriptPath`, `artifactDirectoryPath`, `modelName`, `lastUserInput` (since 2.28.0). For tools: `toolCall.name`, `toolCall.args`, `stepIdx`, and `PostToolUse` also has `error`. `Stop` has `terminationReason` and `fullyIdle`.
   - **Response:**
     - `PreToolUse`: required `decision` (`allow`, `auto_approve`, `deny`, `ask`, `force_ask`, `deny_unless_prior_grant`), `reason`, `overwrite`.
     - `SessionStart`, `PreInvocation`, `PostInvocation`: `injectSteps: [{ "systemMessage": { "systemMessage": "..." } }]` — **context injection is present**, the steps are saved in the history, so it is worth injecting only when there are changes.
     - `Stop`: `decision: "continue"` + `reason`.

     Exit codes are not documented.
   - **Mapping to our events:**

     | Our event | Antigravity |
     |---|---|
     | `SessionStart` | `SessionStart` |
     | `UserPromptSubmit` | `PreInvocation` (the text goes in `lastUserInput`, the first invocation of the turn is by `invocationNum`) |
     | `PreToolUse` | `PreToolUse` |
     | `PostToolUse` | `PostToolUse` |
     | `PostToolUseFailure` | `PostToolUse` with a non-empty `error` |
     | `Stop` | `Stop` |
     | `SubagentStart`, `PreCompact`, `PostCompact`, `SessionEnd` | **no** |

   - Third-party sources contradict the documentation. The Medium article (<https://medium.com/google-cloud/a-developers-guide-to-agent-hooks-in-antigravity-cli-4c1440febd11>) talks about consolidating 11 old hooks into 5. The SonarSource page (<https://docs.sonarsource.com/sonarqube-cli/integrations/antigravity>) says there is no context injection. The official documentation describes `injectSteps`. The contradiction is unresolved.
4. **Journals.** `transcriptPath` = `<app_data_dir>/brain/<conversationId>/.system_generated/logs/transcript.jsonl`.
   - `<app_data_dir>`: `~/.gemini/antigravity` (App), `~/.gemini/antigravity-cli` (CLI), `~/.gemini/antigravity-ide` (IDE).
   - **The JSONL fields are not described — unconfirmed.**
   - The `~/.gemini/antigravity-cli/cache/last_conversations.json` CLI cache maps the working directory path to the latest `conversationId` (UUID).
   - Windows paths are not specified (probably `%USERPROFILE%\.gemini\…`) — unconfirmed.
5. **Headless** (CLI only).
   - `agy -p "<prompt>" --output-format text|json|stream-json`, `--input-format stream-json`, `--conversation <id>`, `-c`, `--dangerously-skip-permissions`, `--json-schema`.
   - JSON envelope: `conversation_id`, `status`, `response`, `num_turns`, `usage`. stream-json events: `init`, `step_update`, `result`.
   - Whether hooks work in `-p` is unconfirmed. In a hook, the session id is `conversationId`. There is no headless mode for App and IDE. `agy acp` exists.
6. **Recommendation: full support, a single implementation for App, IDE and CLI** (shared `.agents/hooks.json` and `.agents/mcp_config.json`). `zam init --agent antigravity` writes:
   - a block in `AGENTS.md`.
   - `.agents/mcp_config.json`;
   - `.agents/hooks.json` — the example below is assembled from the schema description, since a verbatim example could not be obtained.
   ```json
   {
     "zam": {
       "SessionStart":  [ { "type": "command", "command": "zam hook session-start --agent antigravity", "timeout": 10 } ],
       "PreInvocation": [ { "type": "command", "command": "zam hook prompt --agent antigravity", "timeout": 5 } ],
       "PreToolUse":    [ { "matcher": "run_command|write_to_file|replace_file_content",
                            "hooks": [ { "type": "command", "command": "zam hook pre-tool --agent antigravity", "timeout": 5 } ] } ],
       "PostToolUse":   [ { "matcher": "*", "hooks": [ { "type": "command", "command": "zam hook post-tool --agent antigravity" } ] } ],
       "Stop":          [ { "type": "command", "command": "zam hook checkpoint --agent antigravity" } ]
     }
   }
   ```
   The names of the file-writing tools (`write_to_file`, `replace_file_content`) are unconfirmed. Only `run_command`, `view_file`, `browser_.*` appear in the documentation.

   **Risks:**
   - The product changes fast (2.17.0: settings moved to `.gemini/config.json`. 2.33.0: on Windows, `hooks.json` with a BOM was ignored — write UTF-8 without a BOM).
   - There are no `SessionEnd`, `PreCompact`, `SubagentStart` events.
   - `injectSteps` accumulate in the history.

## 5. Cursor (IDE and CLI `agent`)

Sources: <https://cursor.com/docs/agent/hooks>, <https://cursor.com/docs/reference/third-party-hooks>, <https://cursor.com/docs/context/rules>, <https://cursor.com/docs/context/mcp>, <https://cursor.com/docs/cli/overview>, <https://cursor.com/docs/cli/using>, <https://cursor.com/docs/cli/headless>, <https://cursor.com/docs/cli/changelog> (CLI v2026.11.19). The IDE version is not stated on the pages, so it is unconfirmed (3.24.9 is mentioned on the forum). The documentation pages have no dates.

1. **Instructions.**
   - **IDE:** `.cursor/rules/**/*.mdc` (only `.mdc`; frontmatter `alwaysApply`, `globs`, `description`), `AGENTS.md` at the root and nested (merged with the parent ones, the closer one takes precedence). User and command rules are stored in the interface or the cloud, not in files. Order: Team → Project → User.
   - **CLI:** the same rules, plus "also reads `AGENTS.md` and `CLAUDE.md` at the project root". Whether the IDE reads CLAUDE.md is unconfirmed.
2. **MCP.**
   - Files: `.cursor/mcp.json` (project) and `~/.cursor/mcp.json` (global; works in both the IDE and the CLI). The CLI picks up `mcp.json` on its own.
   - Fields: `type: "stdio"` (required in the table), `command`, `args`, `env`, `envFile`. `${workspaceFolder}` and `${env:…}` substitutions.
   - Transports: stdio, SSE, Streamable HTTP. The tool count limit (40 was mentioned earlier) is not stated in the current documentation, so it is unconfirmed. In headless mode without `--force` or permissions, MCP tools are rejected.
   ```json
   { "mcpServers": { "zam": { "type": "stdio", "command": "zam", "args": ["mcp"] } } }
   ```
3. **Hooks.**
   - **Where they are set** (in descending order of priority): Enterprise (`/etc/cursor/hooks.json`, `C:\ProgramData\Cursor\hooks.json`), Team, `.cursor/hooks.json`, `~/.cursor/hooks.json`, then the Claude hooks: `.claude/settings.local.json`, `.claude/settings.json`, `~/.claude/settings.json`. Reading Claude hooks is enabled by default (Settings → Agents → Third-Party Imports). According to a forum post, it cannot be disabled in the CLI.
   - **Format:** `{ "version": 1, "hooks": { "<event>": [ { "command": "...", "type"?, "timeout"?, "matcher"?, "loop_limit"?, "failClosed"? } ] } }`.
   - **Agent events:** `sessionStart`, `sessionEnd`, `preToolUse`, `postToolUse`, `postToolUseFailure`, `subagentStart`, `subagentStop`, `beforeShellExecution`, `afterShellExecution`, `beforeMCPExecution`, `afterMCPExecution`, `beforeReadFile`, `afterFileEdit`, `beforeSubmitPrompt`, `preCompact`, `stop`, `afterAgentResponse`, `afterAgentThought`, plus `workspaceOpen` and the Tab hooks.
   - **Input (common fields):** `conversation_id`, `generation_id`, `model`, `hook_event_name`, `cursor_version`, `workspace_roots`, `user_email`, `transcript_path`. Environment variables: `CURSOR_PROJECT_DIR`, `CURSOR_VERSION`, `CURSOR_TRANSCRIPT_PATH`, `CLAUDE_PROJECT_DIR`.
   - **Responses by event:**
     - `sessionStart`: `additional_context` ("to the initial system context"), but the hook runs without waiting for a response — whether the context makes it into the first turn is unconfirmed.
     - `beforeSubmitPrompt`: only `continue` and `user_message` — **you cannot add context to the request**.
     - `preToolUse`: `permission: allow|deny`, `updated_input`, `agent_message` (`ask` is not executed yet).
     - `postToolUseFailure`: `additional_context`;
     - `subagentStart`: only `permission` — there is no context.
     - `stop`: `followup_message` (sent automatically, `loop_limit` 5).
     - `preCompact`: observation only.

     Code 2 blocks (as with Claude).
   - **Mapping to our events:**

     | Our event | Cursor |
     |---|---|
     | `SessionStart` | `sessionStart` |
     | `UserPromptSubmit` | `beforeSubmitPrompt` (without injection; hints — via `sessionStart` or `postToolUse`) |
     | `PreToolUse` | `preToolUse` (also `beforeShellExecution`, `beforeReadFile`) |
     | `PostToolUse` | `postToolUse` / `afterFileEdit` |
     | `PostToolUseFailure` | `postToolUseFailure` |
     | `SubagentStart` | `subagentStart` |
     | `Stop` | `stop` |
     | `PreCompact` | `preCompact` |
     | `PostCompact` | **no** |
     | `SessionEnd` | `sessionEnd` |

   - **In the CLI:** as of January 2026, session, stop, pre-compact, and subagent hooks are supported, and `settings.json` Claude is read. As of April 2026, responses in the Claude format are accepted.
   - **Cloud agents** run only the repository's command hooks, without `sessionStart`/`sessionEnd` and without `~/.cursor`.
4. **Journals.**
   - Officially: the path arrives in `transcript_path` and `CURSOR_TRANSCRIPT_PATH` (`null` if transcripts are disabled). In the CLI, transcripts are saved to disk as of January 2026. Headless transcripts are "Claude Code-compatible JSONL" (February 2026). Subagents go to `agent-transcripts/<parent>/subagents/`.
   - Unofficially (forum and the codeburn parser): `~/.cursor/projects/<slug>/agent-transcripts/<uuid>/<uuid>.jsonl` (previously flat `.txt`), with no tool output. IDE chat metadata is stored in SQLite `state.vscdb`.
   - The field schema is not officially documented.
5. **Headless.**
   - `agent -p "<prompt>" --output-format text|json|stream-json [--stream-partial-output] --force|--yolo`, `--resume <chatId>`, `--continue`, `agent ls`, `CURSOR_API_KEY` key.
   - stream-json events: `type` (`system`, `assistant`, `tool_call`, `result`) and `subtype`. The `session_id` field is not shown on the page — unconfirmed.
   - Id in the hook: `conversation_id`, also `session_id` in `sessionStart`.
6. **Recommendation: full.** `zam init --agent cursor` writes:
   - block in `AGENTS.md` (IDE and CLI) or `.cursor/rules/zam.mdc` with `alwaysApply: true`.
   - `.cursor/mcp.json`;
   - `.cursor/hooks.json`:
   ```json
   { "version": 1, "hooks": {
     "sessionStart":       [ { "command": "zam hook session-start --agent cursor", "timeout": 10 } ],
     "beforeSubmitPrompt": [ { "command": "zam hook prompt --agent cursor", "timeout": 5 } ],
     "preToolUse":         [ { "matcher": "Shell|Write", "command": "zam hook pre-tool --agent cursor", "timeout": 5 } ],
     "postToolUse":        [ { "command": "zam hook post-tool --agent cursor" } ],
     "postToolUseFailure": [ { "command": "zam hook post-tool-failure --agent cursor" } ],
     "subagentStart":      [ { "command": "zam hook subagent-start --agent cursor" } ],
     "preCompact":         [ { "command": "zam hook checkpoint --agent cursor" } ],
     "stop":               [ { "command": "zam hook checkpoint --agent cursor" } ],
     "sessionEnd":         [ { "command": "zam hook session-end --agent cursor" } ]
   } }
   ```
   **The main risk is double invocation.** If a project already has Claude hooks (`.claude/settings.json`), Cursor will run those too, and with a payload in the Cursor format. A forum post describes how PreToolUse gates then skip the action (fail-open), and on Windows the command is assembled for PowerShell but executed through bash. You need to:
   - `zam hook --agent claude` exits silently when `CURSOR_VERSION` is in the environment or `cursor_version` is in the payload.
   - The Cursor adapter works only from `.cursor/hooks.json`.

   Other risks: frequent CLI releases. Hook behavior without `matcher` (the forum reports that it is skipped).

## 6. GitHub Copilot (VS Code, Copilot CLI, cloud agent)

Sources:
- VS Code (pages from 2026-11-25): <https://code.visualstudio.com/docs/copilot/customization/hooks> (preview), <https://code.visualstudio.com/docs/copilot/customization/custom-instructions>, <https://code.visualstudio.com/docs/agents/reference/mcp-configuration>, <https://code.visualstudio.com/docs/agents/overview>, <https://code.visualstudio.com/docs/agents/run/sessions/session-history>.
- GitHub Docs (undated): <https://docs.github.com/en/copilot/reference/hooks-reference>, <https://docs.github.com/en/copilot/reference/custom-instructions-support>, <https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers>, <https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference>, <https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-programmatic-reference>, <https://docs.github.com/en/copilot/how-tos/use-copilot-agents/coding-agent/extend-coding-agent-with-mcp>.

Important change in 2026: in VS Code the agent picks a "harness" — Copilot, Claude, Codex, or Local. Local is deprecated and will be removed in February 2027. **The Copilot harness is shared across VS Code, Copilot CLI, and the GitHub Copilot app**, with shared hook and MCP formats. The Claude and Codex harnesses in VS Code use their own hooks (`.claude/settings.json`, AGENTS.md), so our current Claude and Codex integration already works there.

1. **Instructions.**
   - `.github/copilot-instructions.md`, `.github/instructions/**/*.instructions.md` (`applyTo`), and `AGENTS.md` — across all surfaces.
   - `CLAUDE.md` and `GEMINI.md` — CLI and cloud agent (not listed for Copilot Chat in VS Code).
   - Personal: `~/.copilot/copilot-instructions.md`, `~/.copilot/instructions/` (CLI only).
   - The precedence order is not officially defined ("Don't rely on a universal precedence order").
2. **MCP.**
   - **CLI:** `~/.copilot/mcp-config.json` (`copilot mcp add zam -- zam mcp`), `.github/mcp.json` (global), `.mcp.json` in any folder from `cwd` to the repository root (overrides `.github/mcp.json`). **Same `.mcp.json` file as Claude Code.** `.vscode/mcp.json` CLI does not read.
   - Fields: `type: local|stdio|http|sse`, `command`, `args`, `env`, `tools: ["*"]`.
   - Project servers load only after the folder is trusted. In `-p`, load on trust, or with `GITHUB_COPILOT_PROMPT_MODE_WORKSPACE_MCP=true`.
   - **VS Code (Copilot harness):** `~/.copilot/mcp-config.json` and root `.mcp.json` (stdio and HTTP; in the settings wizard, under experimental `chat.mcp.workspaceRootConfig.enabled`). `.vscode/mcp.json` with `servers` key is a Local legacy. The 128-tool limit was not found in the current documentation and is unconfirmed.
   - **Cloud agent:** JSON only in repository settings on GitHub.com (Settings → Copilot → MCP servers). Only tools are supported. Secrets use the `COPILOT_MCP_` prefix. The agent runs in a disposable GitHub Linux sandbox with a firewall, **so a server on the LAN is unreachable to it**.
   ```json
   { "mcpServers": { "zam": { "type": "stdio", "command": "zam", "args": ["mcp"], "tools": ["*"] } } }
   ```
   Whether Claude Code tolerates the extra `tools` field in the global `.mcp.json` is unconfirmed. Verify with a test.
3. **Hooks.**
   - **Where they are configured:**
     - CLI: `.github/hooks/*.json`, `~/.copilot/hooks/*.json`, built-in `hooks` in `.github/copilot/settings(.local).json` and `~/.copilot/settings.json`, plugins, policies (`/etc/github-copilot/policy.d/`, `C:\ProgramData\GitHub\Copilot\policy.d\`).
     - VS Code: the same plus **`.claude/settings(.local).json`** (compatibility; disable with `chat.useHooks: false`).
     - Cloud agent: only `.github/hooks/*.json`, only `bash` or `command`.
   - **Format:** `{ "version": 1, "hooks": { "<event>": [ { "type": "command", "command" | "bash" | "powershell": "...", "cwd"?, "env"?, "timeoutSec": 30 } ] } }`. The `http` type exists. Events use camelCase. PascalCase is a compatible alias with snake_case fields.
   - **Events and input:**

     | Event | Input fields |
     |---|---|
     | `sessionStart` | `source`, `initialPrompt` |
     | `sessionEnd` | `reason` |
     | `userPromptSubmitted` | `prompt` |
     | `userPromptTransformed` | — |
     | `preToolUse` | `toolName`, `toolArgs` |
     | `postToolUse` | `toolResult` |
     | `postToolUseFailure` | `error` |
     | `permissionRequest` | CLI only |
     | `agentStop` | `stopReason`, `stop_hook_active` |
     | `subagentStart` | `agentName` |
     | `subagentStop` | — |
     | `errorOccurred` | — |
     | `preCompact` | `trigger` |
     | `notification` | — |

     Common fields: `sessionId`, `timestamp`, `cwd`. `transcriptPath` exists only in `agentStop`, `subagentStart`, `subagentStop`, `preCompact`.
   - **Response:**
     - `additionalContext` goes into `sessionStart`, `subagentStart` (at the start of the subagent's first message), `postToolUse`, `postToolUseFailure` (via exit code 2), `notification`.
     - `preToolUse`: `permissionDecision` (`allow|deny|ask`; in the cloud agent, `ask` = `deny`), `permissionDecisionReason`, `modifiedArgs`.
     - `agentStop`: `decision: "block"` + `reason`;
     - **`userPromptSubmitted` on command hooks injects nothing** (`modifiedPrompt` works only in the SDK).
     - `sessionEnd` and `preCompact` do not process output.

     Exit codes: 0 means success. 2 means a warning, but for `preToolUse` it means rejection. Any other nonzero code skips the action, except in `preToolUse`, where it means rejection (fail-closed). A timeout skips the action.
   - **Mapping to our events:**

     | Our event | Copilot |
     |---|---|
     | `SessionStart` | `sessionStart` |
     | `UserPromptSubmit` | `userPromptSubmitted` (observation only; return the hint through `postToolUse.additionalContext`) |
     | `PreToolUse` | `preToolUse` |
     | `PostToolUse` | `postToolUse` |
     | `PostToolUseFailure` | `postToolUseFailure` |
     | `SubagentStart` | `subagentStart` |
     | `Stop` | `agentStop` |
     | `PreCompact` | `preCompact` |
     | `PostCompact` | **no** |
     | `SessionEnd` | `sessionEnd` |

   - The matcher for command hooks is undocumented. Filter tools inside `zam hook`.
4. **Journals.**
   - **CLI:** `~/.copilot/session-state/<sessionId>/events.jsonl` (event journal; alongside plans, checkpoints, and tracked files) and `~/.copilot/session-store.db` (SQLite, index, and search). Windows: `C:\Users\<user>\.copilot\`. The directory moves via `COPILOT_HOME`. **The `events.jsonl` schema is not officially documented.** According to third-party source code (unofficial), before version 1.0 it was a flat `session-state/<uuid>.jsonl`.
   - **VS Code:** local SQLite (path not documented) and "Chat: Export Chat…" export to JSON.
   - **Cloud agent:** no local journal.
5. **Headless.**
   - **CLI:** `copilot -p "<prompt>" --allow-all-tools|--yolo --output-format json` (JSONL), `-s`, `--resume=<id>`, `--continue`, `--trust-folder` (trust for hooks and project MCP for a single non-interactive run). The session id field in JSON is not documented — unconfirmed. In the hook, the id is taken from `sessionId`.
   - **VS Code and cloud agent:** no headless mode for tests. The cloud agent is started by assigning a task (issue) on GitHub.
6. **Recommendation.**
   - **Copilot CLI and VS Code (Copilot harness) — full coverage with a single implementation.** `zam init --agent copilot` writes:
     - a block in `AGENTS.md`.
     - `.mcp.json` (already shared with Claude) or `.github/mcp.json`.
     - `.github/hooks/zam.json`:
     ```json
     { "version": 1, "hooks": {
       "sessionStart":        [ { "type": "command", "command": "zam hook session-start --agent copilot", "timeoutSec": 10 } ],
       "userPromptSubmitted": [ { "type": "command", "command": "zam hook prompt --agent copilot", "timeoutSec": 5 } ],
       "preToolUse":          [ { "type": "command", "command": "zam hook pre-tool --agent copilot", "timeoutSec": 5 } ],
       "postToolUse":         [ { "type": "command", "command": "zam hook post-tool --agent copilot", "timeoutSec": 5 } ],
       "postToolUseFailure":  [ { "type": "command", "command": "zam hook post-tool-failure --agent copilot" } ],
       "subagentStart":       [ { "type": "command", "command": "zam hook subagent-start --agent copilot" } ],
       "preCompact":          [ { "type": "command", "command": "zam hook checkpoint --agent copilot" } ],
       "agentStop":           [ { "type": "command", "command": "zam hook checkpoint --agent copilot" } ],
       "sessionEnd":          [ { "type": "command", "command": "zam hook session-end --agent copilot" } ]
     } }
     ```
     Note: `preToolUse` is fail-closed. If `zam` is unavailable or has crashed, Copilot will refuse the tool call, so `zam hook pre-tool` must exit with code 0 on any internal error.
   - **Cloud agent — instructions only:** the memory server on the LAN is unreachable from the cloud, and `.github/hooks` runs there in a disposable sandbox.
   - **Risks:**
     - VS Code hooks are in preview status.
     - VS Code picks up `.claude/settings.json` — the same double-call risk as with Cursor.
     - The `events.jsonl` schema is not documented.
     - Migration from Local harness to Copilot harness by February 2027.

## 7. OpenCode

Sources: <https://opencode.ai/docs/rules/>, <https://opencode.ai/docs/mcp-servers/>, <https://opencode.ai/docs/config/>, <https://opencode.ai/docs/plugins/>, <https://opencode.ai/docs/build/plugins/server/>, <https://opencode.ai/v2/docs/cli/commands/>, <https://opencode.ai/docs/troubleshooting/>, and the <https://github.com/sst/opencode/releases> releases: v2.4.2 dated November 26. The "Latest" badge points to v1.19.6 dated November 17, and the V1 documentation is hosted separately at <https://opencode.ai/v1/docs/>. This means **two branches with incompatible plugin APIs and MCP config formats coexist**.

1. **Instructions.**
   - Load order: the global `~/.config/opencode/AGENTS.md` first, then all `AGENTS.md` from the working folder upward (outside the home directory — up to the project root), then the `instructions` field in the config (paths, globs, URLs).
   - In a folder without `AGENTS.md`, `CLAUDE.md` is read. Without a global `AGENTS.md`, `~/.claude/CLAUDE.md` is used (restored in v2.3.1).
   - All files are merged without conflict resolution. To disable: `OPENCODE_DISABLE_CLAUDE_CODE_PROMPT=1` and others.
2. **MCP.**
   - Files: `opencode.json(c)` or `.opencode/opencode.json(c)` in the project, `~/.config/opencode/opencode.json(c)` globally. Command: `opencode mcp add zam -- zam mcp` (`--global` — for all projects).
   - In V2, servers are placed in `mcp.servers` ("V2 does not place server names directly under `mcp`").
   - Transports: stdio and Streamable HTTP. Code Mode is enabled by default (`codemode: false` returns tools directly to the model). There are no numeric limits, only a warning about context consumption.
   ```jsonc
   { "$schema": "https://opencode.ai/config.json",
     "mcp": { "servers": { "zam": { "type": "local", "command": ["zam", "mcp"] } } } }
   ```
   In V1, a server is defined as `"mcp": { "zam": { "type": "local", "command": [...], "enabled": true } }`. This is from memory of the old documentation. It has not been re-verified on the V1 page — unconfirmed.
3. **Hooks** — there are no command hooks, only plugins.
   - **Plugins:** TS/JS in `.opencode/plugins/` or `~/.config/opencode/plugins/`, or npm packages in `"plugins": [...]`. Types: `Plugin.define({ id, setup(ctx) })`. `ctx.location.directory`, `ctx.location.project`, `ctx.event.subscribe`.
   - **V2 hooks:**
     - `ctx.session.hook("prompt")` — user request approval: text can be edited, `files` and `metadata` can be added. There is no typed denial.
     - `"context"` — before every model call: `event.system.push({type:"text", text})`, editing of `messages` and `tools`. Changes are not saved to history.
     - `"compaction"`, `"fork"`, `"retry"`, `"title"`;
     - Tools: `execute.before` (`tool`, `input`), `execute.after` (`status: completed|error`, `error.message`). Registration via `ctx.tool.hook(...)` is presumed but unconfirmed.
     - `permission.hook("evaluate")` — `effect: allow|ask|deny` and `message`. This blocks the action.
     - Stable context: `ctx.session.instructions.entry.put({ sessionID, key, value })`.
   - Session start and end events, idle, and subagents — only through `ctx.event.subscribe`. Event names are undocumented and unconfirmed.
   - V1 hooks (`"tool.execute.before"` and similar) are not ported to V2.
   - **Mapping to our events:**

     | Our event | OpenCode V2 |
     |---|---|
     | `UserPromptSubmit` | `prompt` |
     | Context on every turn. | `context` |
     | `PreToolUse` | `execute.before` + `permission evaluate` |
     | `PostToolUse`, `PostToolUseFailure` | `execute.after` |
     | `PreCompact` | `compaction` |
     | `SessionStart`, `SessionEnd`, `SubagentStart`, `Stop` | `event.subscribe` (unconfirmed). |
     | `PostCompact` | **no** |

4. **Journals.**
   - SQLite `~/.local/share/opencode/opencode.db`. The path can be overridden via `OPENCODE_DB` and queried with the `opencode debug paths db` command. In v2.4.0, parts of the assistant response are stored as separate rows.
   - The path on Windows is undocumented and unconfirmed.
   - Direct database parsing is fragile. The stable path is `opencode session export <id>` (JSON, schema not described) or the `opencode serve` HTTP API.
5. **Headless.**
   - `opencode run "<prompt>" --format json` (NDJSON) `--auto --session <ses_…> --continue --model --agent --archived`, `opencode session list --format json`, `opencode serve` (HTTP API and SDK).
   - The `sessionID` field in JSON events is confirmed only by third-party parsers and remains unconfirmed.
   - In the plugin, the session id is `sessionID` in events.
6. **Recommendation: start with MCP + instructions** (`AGENTS.md` + `opencode.jsonc` with `mcp.servers.zam`). Then go full — through the `.opencode/plugins/zam.ts` plugin layer, which:
   - calls `zam hook <event> --agent opencode` and passes normalized JSON (or queries the server HTTP API).
   - injects hints through `context` and `instructions.entry.put`.

   Write `opencode.jsonc` while preserving comments (JSONC).

   **Risks:**
   - Two branches, V1 and V2, with different APIs and configuration.
   - The plugin requires a JS/TS runtime inside OpenCode (built-in Bun — unconfirmed), which contradicts the self-sufficiency of `zam` on Rust.
   - A SQLite store with a changing schema.

## 8. General conclusions for the M8 project

1. **AGENTS.md is the common denominator.** It is read by Codex, Kimi Code, Qwen Code, Antigravity, Cursor (IDE and CLI), Copilot (all surfaces), and OpenCode.
   - Proposal: make `AGENTS.md` the canonical carrier of the ZAM block, and write only the `@AGENTS.md` import into `CLAUDE.md` (Claude Code supports `@` imports).
   - Rationale: Cursor CLI, Copilot CLI, and the cloud agent read **both** files, so the block would currently end up in context twice (wasted tokens). OpenCode does not read `CLAUDE.md` when `AGENTS.md` is present.
   - Constraint: Antigravity truncates the rules file at 24,000 bytes, so the ZAM block must stay compact.
2. **MCP — one generator with three formats.**
   - The `mcpServers{command,args}` family covers nearly everyone. The path and minor details differ: `type: stdio` for Cursor, `type` + `tools` for Copilot, `timeout` for Qwen.
   - Paths: Claude `.mcp.json`, Kimi `.kimi-code/mcp.json`, Qwen `.qwen/settings.json` (merged inward), Antigravity `.agents/mcp_config.json`, Cursor `.cursor/mcp.json`, Copilot CLI and VS Code (Copilot harness) — `.mcp.json` (shared with Claude) or `.github/mcp.json`.
   - Special case: OpenCode V2 `mcp.servers{type:"local",command:[...]}` in JSONC and the deprecated `servers` in `.vscode/mcp.json` (do not write it).
   - No agent passes the session ID over MCP. The MCP-to-session link stays with the hooks (registering the "current session" via `cwd`), as it is now.
3. **Hooks — one generic adapter, "normalizer + renderer."**
   - **Input:** parsing several dialects into the internal `HookEvent{agent, event, session_id, cwd, prompt, tool{name,input}, error, transcript_path}`:
     - snake_case Claude (Claude, Codex, Qwen, Kimi);
     - camelCase Copilot (`sessionId`, `toolName`, `toolArgs`);
     - Cursor (`conversation_id`, `cursor_version`);
     - Antigravity (`conversationId`, `toolCall.{name,args}`, `lastUserInput`).
   - **Output:**
     - `hookSpecificOutput{additionalContext, permissionDecision}` — Claude, Qwen, Kimi;
     - `{additional_context, permission, agent_message, followup_message}` — Cursor;
     - top-level `{additionalContext, permissionDecision}` — Copilot;
     - `{injectSteps:[{systemMessage:{systemMessage}}], decision}` — Antigravity;
     - plugin layer — OpenCode.
   - The **event table** is data (agent × our event → the agent's name, whether it can inject context, whether it can block), not code. This will let us cover all agents with a single set of fixtures.
   - **Per-request injection** exists in Claude, Qwen, Kimi (stdout), and Antigravity (`PreInvocation`). Cursor and Copilot do not have it: the hint must be moved into `sessionStart` and `postToolUse`/`postToolUseFailure.additionalContext`. Account for this in the M4.5 and M7.5 hint logic.
   - **Identify the agent** by `--agent` plus checks on the payload and environment (`CURSOR_VERSION`, `cursor_version`, camelCase fields). Reason: **Cursor and VS Code (Copilot harness) execute hooks from `.claude/settings.json` themselves**. The `--agent claude` hook, when not invoked from Claude, must exit silently, otherwise you get duplicate writes and a misparsed payload. A test is needed: "Claude hook receives a Cursor or Copilot payload."
   - **Fault tolerance:** Copilot `preToolUse` closes on error; Kimi, Qwen, Cursor, and Antigravity let the action through on error. Therefore `pre-tool` must always exit with code 0 and `{}` on internal errors, and must stay within 1–5 s.
   - **Encoding:** write configuration files in UTF-8 without BOM (on Windows, Antigravity up to 2.33 ignored files with a BOM).
4. **Journals and snapshots — take the path from the hook, parse with tolerance.**
   - In almost every case the journal path arrives in the hook payload: `transcript_path` for Qwen and Cursor, `transcriptPath` for Antigravity and Copilot (in Stop and PreCompact), `transcript_path` for Kimi (in Stop). Do not search directories heuristically; record the path from the first hook of the session.
   - Formats: JSONL for Kimi (`wire.jsonl`), Qwen (`ChatRecord`, schema in the source code), Antigravity, Cursor (declared compatible with Claude), and Copilot (`events.jsonl`); SQLite for OpenCode (preferably `opencode session export`) and VS Code.
   - Schemas other than Qwen's are not officially documented. Versioned parsers with graceful degradation are needed (an unknown entry is skipped, the snapshot is built from whatever was recognized), plus fixtures from real runs: one journal per agent, following the resolution pattern of 17a.
5. **What a single implementation can cover.**
   - Claude dialect: Claude + Codex + Qwen (almost unchanged) + Kimi (same JSON, only a TOML wrapper or plugin).
   - Copilot CLI = Copilot harness in VS Code. Cloud agent is a subset.
   - Antigravity App, IDE, and CLI — one implementation (shared `.agents/*`).
   - Cursor IDE and CLI — one.
   - OpenCode — separate.
6. **Testing.**
   - The foundation is payload fixtures for each dialect plus expected stdout, with no live agents in CI (all of them require accounts and keys).
   - Live headless smoke runs (`qwen -p`, `kimi -p`, `agy -p`, `agent -p`, `copilot -p`, `opencode run`) — on the owner's side, optionally.
   - Idea: Kimi (`kimi acp`) and Antigravity (`agy acp`) support Agent Client Protocol. ACP can be used to build a single test bench for multiple agents.
7. **Order by value/cost ratio.**
   1. **Qwen Code** — nearly free and full-featured: same dialect, project files, documented journal schema.
   2. **Copilot CLI + VS Code** — large audience, one format across two surfaces, `.mcp.json` already shared. Medium cost (custom renderer, fail-closed, no per-request injection). Cloud agent — instructions only.
   3. **Cursor** — large audience, rich hooks. Medium cost. Protection against double invocation via `.claude/settings.json` is required.
   4. **Kimi Code** — same dialect, but hooks are user-defined only (plugin). Medium cost.
   5. **Antigravity** — custom dialect and fewer events, but one implementation across three products. Medium cost.
   6. **OpenCode** — MCP + instructions first (cheap), full version last: TS plugin, two branches V1 and V2, SQLite.

   Regardless of order, a **shared step** should come first: `AGENTS.md` generator and MCP for all agents (the "MCP + instructions" level — low cost, 6 agents at once), then a normalizer and hook renderer.
8. **Unconfirmed (requires verification on real versions):**
   - `wire.jsonl` schemas (Kimi), `transcript.jsonl` (Antigravity), `events.jsonl` (Copilot), Cursor transcripts, OpenCode export.
   - Kimi and Antigravity tool names for file-write matchers.
   - `CLAUDE.md` reading in Kimi, Qwen, Antigravity, and Cursor IDE.
   - Whether `additional_context` from `sessionStart` at Cursor makes it into the first turn (the hook runs without waiting).
   - Whether hooks work in headless mode at Antigravity, Copilot (except `--trust-folder`), and Qwen (approval of project hooks).
   - Session id field in JSON output of Cursor, Copilot, and OpenCode.
   - Claude Code tolerance for the `tools` field in a shared `.mcp.json`.
   - Whether VS Code reads the root `.mcp.json` without experimental configuration.
   - The MCP format in OpenCode V1.
   - Windows paths for Antigravity and OpenCode.
   - Versions of Antigravity IDE and CLI and Cursor IDE.
   - Limits on the number of MCP tools (none were found in the current documentation for any agent).
