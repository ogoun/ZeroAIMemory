# Hooks and MCP agent (Claude Code, Codex) contract — for M4

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-26-agent-hooks-contract.md)

Date: 2026-10-26. Sources: https://code.claude.com/docs/en/hooks, https://code.claude.com/docs/en/mcp, https://learn.chatgpt.com/docs/hooks (formerly developers.openai.com/codex/hooks). Specification §10.3 requires verifying the hooks JSON contract against the current documentation at M4 — this is the result of that verification.

## Claude Code

### Hook settings (`.claude/settings.json`)
- `hooks` → event → array of `{matcher, hooks: [{type: "command", command, args?, timeout}]}` groups.
- `timeout` is in **seconds** (default 600 for `command`, 30 for `UserPromptSubmit`).
- If `args` is set, the command runs without a shell (exec form). Without `args`, it runs through a shell.
- `matcher`: letters, digits, `_ - , |`, and spaces only — exact names via `|` (`Write|Edit|Bash`). Otherwise it is a JS regex without anchors. Empty or `*` matches everything.
- `${CLAUDE_PROJECT_DIR}` is the project root of the session.
- `async: true` is a background hook (it does not control behavior).
- **Unconfirmed:** which shell executes `command` on Windows — verify on the owner's machine. For `zam`, the exec form (`command: "zam"`, `args: ["hook", "pre-tool"]`) is safer.

### Events and stdin (a single JSON object)
Common fields: `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `permission_mode` (not present in all), `prompt_id`, `agent_id`/`agent_type` (inside a subagent).

| Event | Event-specific fields |
|---|---|
| `SessionStart` | `source`: `startup` \| `resume` \| `clear` \| `compact` \| `fork`; `model` |
| `UserPromptSubmit` | `prompt` |
| `PreToolUse` | `tool_name`, `tool_input`, `tool_use_id` |
| `PostToolUse` | `tool_name`, `tool_input`, `tool_response`, `tool_use_id`, `duration_ms?` |
| `PostToolUseFailure` | `tool_name`, `tool_input`, `error` (string; for Bash, the first line of `Exit code N`), `is_interrupt?`, `duration_ms?`. Does not fire on pre-execution denials. |
| `Stop` | `stop_hook_active`, `last_assistant_message` |
| `SubagentStop` | `stop_hook_active`, `agent_id`, `agent_type`, `last_assistant_message` |
| `PreCompact` | `trigger`: `manual` \| `auto`; `custom_instructions` |

`tool_input`: Write — `file_path` (absolute), `content`. Edit — `file_path`, `old_string`, `new_string`, `replace_all`. Bash — `command`, `description`, `timeout`, `run_in_background`. For Bash, `tool_response` contains `stdout`, `stderr`, `interrupted`, `isImage`. It has no exit code — a Bash error arrives as a `PostToolUseFailure` event.

### Output
- Context for the agent: `{"hookSpecificOutput": {"hookEventName": "<событие>", "additionalContext": "…"}}` is accepted by SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, Stop, SubagentStop, and others. The text is wrapped into a system reminder.
- Plain stdout provides context only for SessionStart and UserPromptSubmit. Pre/PostToolUse require JSON.
- Stop: `{"decision": "block", "reason": "…"}` continues with the `reason` instruction. With `stop_hook_active == true`, do not block again (Claude Code also has a limit of 8 consecutive continuations). The softer variant is `additionalContext`.
- Exit codes: 0 — success (stdout is JSON or text). 2 — blocking error (stderr is the reason) on blocking events. Others — non-blocking error. ZeroAIMemory hooks always exit with 0 (fail-open, §10.3).
- `additionalContext` limit and stdout — 10,000 characters (anything beyond goes to a file with a 2000-character preview).

### `.mcp.json` (remote MCP over streamable HTTP)
```json
{"mcpServers": {"zeroaimemory": {"type": "http", "url": "http://memory.lan:7700/mcp",
  "headers": {"Authorization": "Bearer ${ZAM_TOKEN}", "X-Zam-Solution": "<guid>"}}}}
```
`type` is required (`http`, alias `streamable-http`). `${VAR}` and `${VAR:-default}` are substituted into `url` and `headers` (except for Anthropic/AWS/NPM credential variables). The project server is confirmed by the user on first run.

## Codex CLI
- Hooks: `<repo>/.codex/hooks.json` or `[hooks]` in `.codex/config.toml` (project layer only if trusted). Format is the same as Claude Code: event → `{matcher?, hooks: [{type: "command", command, commandWindows?, timeout}]}`.
- Events: SessionStart, SessionEnd, PreToolUse, PermissionRequest, PostToolUse, PreCompact, PostCompact, UserPromptSubmit, SubagentStart, SubagentStop, Stop, Interrupt. **No `PostToolUseFailure`** — the hook sees a Bash error in `PostToolUse.tool_response`.
- stdin and output use the same names (`hookSpecificOutput.additionalContext`, Stop — `decision: "block"` + `reason`). Context limit is ≈ 2500 tokens (`additionalContextLimit`).
- The modified hook waits for re-confirmation in `/hooks` (trust by hash).

### Clarification 2026-12-05: default timeouts (M8.9)

Verified against the agent documentation on 2026-12-05 (M8.9 integration edit wave). The defaults table in the code is `zam_core::agent_hooks::HookAgent::default_timeout_ms` and `max_timeout_s`.

- **Claude Code** (https://code.claude.com/docs/en/hooks, "Common fields" table): `timeout` defaults — 600 s for `command`, `http`, `mcp_tool`. 30 s for `UserPromptSubmit`, `PreModelSwitch`, `PostModelSwitch`. 10 s for `MessageDisplay`. `SessionEnd` hooks share a common budget of 1.5 s. A larger `timeout` write raises it to its own value, but no higher than 60 s:
  «SessionEnd hooks share a 1.5-second budget; if your settings set a longer per-hook timeout,
  Claude Code raises the budget to match, up to 60 seconds».
- **Codex** (https://learn.chatgpt.com/docs/hooks): without `timeout` — 600 s for most hooks. `SessionEnd` and `Interrupt` — 1 s by default and no more than 3 s: "SessionEnd and Interrupt use 1 second by default and support up to 3 seconds" (for `Interrupt` — also in the background).

## Conclusions for M4
1. `zam` hooks are written in exec form (`command` + `args`) — no shell dependency on Windows.
2. All hook responses are JSON with `hookSpecificOutput` (a single path for all events), except `checkpoint`: `decision: "block"` only when `stop_hook_active != true`.
3. `post-tool` handles `PostToolUseFailure.error` (Claude Code) and `PostToolUse.tool_response.stderr` (Codex and Bash without failure).
4. Output limit is 10 000 characters (Claude Code) and ~2500 tokens (Codex). The hook budgets in §10.3 (1500 tokens for the digest) fit within these limits.
5. Verify manually on the owner's machine: run `command` on Windows and the exit 2 block on PreToolUse (we don't need it — always 0).
