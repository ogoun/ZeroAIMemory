# Agent hook events for M4.5 "Working memory"

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-28-agent-hook-events.md)

Date: 2026-10-28. All links verified 2026-10-28 (WebFetch/WebSearch). The "unconfirmed" label means the source contains no direct answer. Current state of the code: `zam hook` knows `session-start | prompt | pre-tool | post-tool | checkpoint` (crates/zam-cli/src/cmd/hook/mod.rs), agents `claude | codex`. The base M4 contract is docs/research/2026-10-26-agent-hooks-contract.md. Only new and clarified facts are covered here.

## 1. Claude Code (https://code.claude.com/docs/en/hooks)

Events (33 in the table): SessionStart, Setup, UserPromptSubmit, UserPromptExpansion, PreToolUse, PermissionRequest, PermissionDenied, PostToolUse, PostToolUseFailure, PostToolBatch, Notification, MessageDisplay, SubagentStart, SubagentStop, TaskCreated, TaskCompleted, Stop, StopFailure, TeammateIdle, InstructionsLoaded, ConfigChange, CwdChanged, DirectoryAdded, FileChanged, WorktreeCreate, WorktreeRemove, PreCompact, PostCompact, PreModelSwitch, PostModelSwitch, Elicitation, ElicitationResult, SessionEnd.

| Event | Matcher | Input fields (beyond the common `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `agent_id`/`agent_type` inside a subagent) | Text injection |
|---|---|---|---|
| SessionStart | `startup`, `resume`, `clear`, `compact`, `fork` | `source`, `model?`, `agent_type?`, `session_title?` | `hookSpecificOutput.additionalContext` or regular stdout (exit code 0): "at the beginning of the conversation, before the first prompt". Fires both after compact (`source=compact`) and on resume |
| UserPromptSubmit | None (per prompt, including automatic turns) | `prompt`, `session_title?` | `additionalContext` or stdout. The prompt cannot be replaced. `decision: block` / exit 2 blocks it. Default timeout is 30 s |
| SubagentStart | Agent type (`general-purpose`, `Explore`, `Plan`, custom) | `agent_id`, `agent_type` | **Yes, into the subagent context**: "can inject context into the subagent". `additionalContext` is added "at the start of its conversation, before its first prompt". Creation cannot be blocked. Re-running for the same subagent inserts the text again only if it is not already there |
| SubagentStop | Agent type | `stop_hook_active`, `agent_id`, `agent_type`, `agent_transcript_path` (nested `subagents/` folder), `last_assistant_message`, `background_tasks`, `session_crons` | `decision` and `additionalContext` (feedback that continues the work). exit 2 prevents the subagent from stopping |
| PreCompact | `manual`, `auto` | `trigger`, `custom_instructions` (for `manual` it is the `/compact` text, otherwise null) | Blocking: exit 2 or `decision: block`. `systemMessage` and `continue` are discarded. `additionalContext` for PreCompact is **unconfirmed** in the documentation |
| PostCompact | `manual`, `auto` | `trigger`, `compact_summary` (the summary created by compact) | No solutions. `systemMessage`/`continue` are discarded. Context injection is not documented. To restore memory after compact, use SessionStart with `source=compact` |
| PostToolUse | Tool name | `tool_name`, `tool_input`, `tool_response`, `tool_use_id`, `duration_ms?`, `mcp_server?` (for MCP) | `additionalContext` "alongside the tool result". `updatedToolOutput` replaces the result |
| PostToolUseFailure | Tool name | `tool_name`, `tool_input`, `error`, `is_interrupt?`, `duration_ms` | `additionalContext` (per the 2026-10-26 report) |

General:
- Limit: `additionalContext`, `systemMessage`, `initialUserMessage` and regular stdout are 10,000 characters each. Anything beyond that goes to a file in the session directory, and the context receives the path and a 2,000-character preview. Claude is not asked to read the file.
- SessionStart additionally accepts `initialUserMessage`, `watchPaths`, `sessionTitle`, `reloadSkills`.
- Documentation council advice: write in declarative statements rather than imperative "system" commands, otherwise prompt injection protection kicks in and the text is shown to the user.
- Hook environment variables: `CLAUDE_PROJECT_DIR` (project root, fixed), `CLAUDE_ENV_FILE` (only SessionStart/Setup/CwdChanged/FileChanged; unavailable in the PowerShell hook), `CLAUDE_PLUGIN_ROOT`/`CLAUDE_PLUGIN_DATA`, `CLAUDE_CODE_REMOTE`, `CLAUDE_EFFORT`. Hooks inherit the parent environment without `OTEL_*`.
- `CLAUDE_CODE_SESSION_ID`: **not confirmed** on the official hooks page. According to a secondary source (issue #56879, May 2026) it appeared in v2.1.132 in the Bash tool environment. For hooks, the reliable identifier is the `session_id` field from stdin.
- Known bug (secondary source, issue #50467): PreCompact did not fire on auto-compaction in v2.1.105–2.1.114. Do not rely on it as the only path.

## 2. OpenAI Codex CLI (https://learn.chatgpt.com/docs/hooks, was previously developers.openai.com/codex/hooks, 308 redirect)

- Config: `hooks.json` or `[hooks]` in `config.toml`: `~/.codex/`, `<repo>/.codex/`. Plugins — `hooks/hooks.json`. The project layer works only in a trusted project. Hooks must be confirmed in `/hooks`. Hooks are enabled by default (`[features] hooks = false` disables them, `codex_hooks` is a deprecated alias).
- Events: SessionStart, SessionEnd, PreToolUse, PermissionRequest, PostToolUse, PreCompact, PostCompact, UserPromptSubmit, SubagentStart, SubagentStop, Stop, Interrupt. There is no PostToolUseFailure.
- Matcher is a regex. It is ignored for UserPromptSubmit/Stop/Interrupt. Tools: `apply_patch` matches `apply_patch`, `Edit`, and `Write` (in stdin, `tool_name` is always `apply_patch`). PreCompact/PostCompact: `manual`/`auto`. SessionStart: `startup|resume|clear|compact|fork`. SubagentStart/Stop: agent type.
- Common stdin fields: `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `model`, most often `permission_mode`. Turn events also include `turn_id`. SubagentStart: `agent_id`, `agent_type`. PreCompact/PostCompact: `trigger` (no summary). SubagentStop: `agent_transcript_path`, `last_assistant_message`.
- Context injection: SessionStart, SubagentStart, UserPromptSubmit — via stdout or `hookSpecificOutput.additionalContext`. PreToolUse (JSON only) and PostToolUse — `additionalContext`. Injection is not documented for PermissionRequest, PreCompact, PostCompact, SubagentStop, Stop, or SessionEnd. After compact, the root session runs SessionStart hooks with `source: "compact"` until the next model request.
- SubagentStart in Codex: `additionalContext` is documented, but the page does not state explicitly whether it lands in the subagent's context — **not confirmed**. `continue:false` does not stop the run.
- Limit: about 2500 tokens per hook message (`additionalContextLimit`, 0 means no limit). Excess goes to the `<temp>/hook_outputs/<session_id>/<uuid>.txt` file. Default timeout is 600 s.
- Environment variables: `PLUGIN_ROOT`, `PLUGIN_DATA`, and compatible `CLAUDE_PLUGIN_ROOT/DATA`. There is no session identifier in env — take `session_id` from stdin. The working directory is the `cwd` of the session. Tool hooks are "a useful safeguard, but not a complete boundary."
- PR openai/codex#19905 (secondary): `decision: block` in PreCompact does not block compaction.

## 3. Other agents

| Agent | What is available | Conclusion for M4.5 |
|---|---|---|
| Cursor (https://cursor.com/docs/agent/hooks) | `.cursor/hooks.json`. Events: sessionStart, sessionEnd, preToolUse, postToolUse, postToolUseFailure, subagentStart, subagentStop, beforeReadFile, afterFileEdit, beforeSubmitPrompt, preCompact, stop, and others. `additional_context` accepts only sessionStart (into the initial system context), postToolUse, and postToolUseFailure. subagentStart: only `permission`/`user_message`. preCompact: only `user_message`. beforeSubmitPrompt: `continue`/`user_message`. Env: `CURSOR_PROJECT_DIR`, `CURSOR_TRANSCRIPT_PATH`, alias `CLAUDE_PROJECT_DIR` | Session start and error→fix via hooks. Subagent, compact, and reading via MCP and rules. |
| Gemini CLI (https://geminicli.com/docs/hooks/) | `settings.json`. SessionStart (inject context), BeforeAgent (context), AfterTool (context), PreCompress (notification only), BeforeTool, AfterAgent, BeforeModel/AfterModel, BeforeToolSelection, Notification, SessionEnd. Env: `GEMINI_PROJECT_DIR`, `GEMINI_SESSION_ID`, `GEMINI_CWD`, alias `CLAUDE_PROJECT_DIR`. Subagents in hooks are not described (not confirmed). The `additionalContext` field is not named on the page. | Start, prompt, and post-tool via hooks. Compact and subagent via fallback. |
| Cline (https://docs.cline.bot/sdk/plugins;, the customization/hooks page redirects here) | SDK plugins: beforeRun (`appendContext`: text in the first model request), beforeTool/afterTool (`appendContext`), beforeModel, afterModel, afterRun, onEvent. There are no compact or session start hooks. Classic Cline hooks (TaskStart/PreCompact): **not confirmed** | Start and tool via SDK plugin (this is not `zam hook`). The rest via MCP and rules. |
| Windsurf / Devin Desktop (https://docs.devin.ai/desktop/cascade/hooks, formerly docs.windsurf.com) | `hooks.json` (`.devin/hooks.json`, `~/.codeium/windsurf/hooks.json`). 12 events: pre/post_read_code, pre/post_write_code, pre/post_run_command, pre/post_mcp_tool_use, pre_user_prompt, post_cascade_response(+_with_transcript), post_setup_worktree. No context injection: the agent only sees stderr after exit 2 on a pre-hook. No session start, subagent, or compact. | MCP and rules file only. Hooks serve only for journaling and blocking. |
| GitHub Copilot (https://docs.github.com/en/copilot/reference/hooks-configuration) | Files in `.github/hooks/` (for the coding agent — on the default branch). sessionStart (`additionalContext`: yes), userPromptSubmitted (`modifiedPrompt` SDK only; `additionalContext` unclear), preToolUse (no), postToolUse and postToolUseFailure (yes), subagentStart (yes, "prepended to the subagent's prompt"), subagentStop (block/`modifiedResponse`), agentStop, preCompact (notification only), errorOccurred, sessionEnd. AGENTS.md and `.github/copilot-instructions.md` instructions are loaded at startup. | Nearly complete set of hooks. Compact via fallback. Differences between CLI and cloud coding agent by event are unconfirmed. |

For agents without hooks or without injection: core MCP tools (recall/remember/session) plus a rules block in AGENTS.md / CLAUDE.md / `.cursor/rules` / `.github/copilot-instructions.md` (`zam init` already writes such a block into CLAUDE.md and AGENTS.md).

## 4. Summary table: core event M4.5 × agent

Notation: H — hook with context injection. h — hook without injection (write, journal, side effect). MCP — fallback: core tool invocation via a rule in AGENTS.md.

| Core event | Claude Code | Codex | Cursor | Gemini CLI | Copilot | Cline | Windsurf |
|---|---|---|---|---|---|---|---|
| Session start | H: SessionStart `startup` | H: SessionStart | H: sessionStart | H: SessionStart | H: sessionStart | H: SDK beforeRun | MCP + rules |
| Subagent start | H: SubagentStart, `additionalContext` directly into the subagent (matcher by `agent_type`) | H?: SubagentStart (recipient unconfirmed) | h: subagentStart without context. MCP | Unconfirmed. MCP | H: subagentStart (prepended to the subagent's prompt) | MCP | MCP |
| Before compact | h: PreCompact (`trigger`, `custom_instructions`; injection unconfirmed; save state to server). Stop/checkpoint as fallback. | h: PreCompact (`trigger` only) | h: preCompact | h: PreCompress | h: preCompact | MCP | MCP |
| After compact / resume | H: SessionStart `compact` and `resume`. PostCompact provides `compact_summary`, without injection. | H: SessionStart `compact`/`resume` | H: sessionStart (resume). Compact unconfirmed. MCP | H: SessionStart (startup/resume/clear). No compact. | H: sessionStart. Not confirmed after compact. | MCP | MCP |
| File read. | H: PostToolUse (matcher `Read`), text up to 10,000 characters. | H: PostToolUse. A separate read tool is not confirmed. | h: beforeReadFile (`permission` only). H: postToolUse. MCP. | H: AfterTool | H: postToolUse | H: SDK afterTool | h: pre/post_read_code; MCP |
| Error → fix. | H: PostToolUseFailure + PostToolUse(Edit/Write), state in `.zeroaimemory/cache`. | H: PostToolUse (`tool_response`, no rejection event). Edit = `apply_patch`. | H: postToolUseFailure + afterFileEdit(h) | H: AfterTool | H: postToolUseFailure + postToolUse | H: SDK afterTool | h: post_run_command; MCP |

## 5. Conclusions for the plan.

1. Confirmed: SubagentStart in Claude Code places `additionalContext` into the subagent's own context. In Copilot, according to the documentation table, it goes at the beginning of its prompt. Cursor does not allow it. The recipient for Codex is not confirmed. For the rest, a fallback is needed: a "call recall at startup" rule in the subagent definition, or AGENTS.md and a hint in the parent prompt.
2. For Claude Code and Codex, perform recovery after compact via SessionStart with matcher `compact` (PostCompact does not inject context). Save state on the server at PreCompact/Stop (PreCompact has no injection, so it is suitable for side effects).
3. Reliable session identifier: `session_id` from stdin (Claude, Codex, Gemini; Gemini also has `GEMINI_SESSION_ID`). `CLAUDE_CODE_SESSION_ID` is not officially confirmed.
4. Output limit: Claude 10,000 characters per field, Codex about 2500 tokens. A 1500-token M4.5 digest fits within both. Write text as facts, not commands.
5. New adapter commands: extend `session-start` (matcher `compact|resume`), add `subagent-start`, `pre-compact`, `post-compact`. For Cursor and Copilot the output format differs (Cursor: snake_case `additional_context`), so `--agent` must be extended with separate formatters.
6. Codex: the edit tool in the matcher is `apply_patch` (also matches `Edit`/`Write`). No separate read tool was found in the documentation.

## Sources
- https://code.claude.com/docs/en/hooks (Claude Code hooks reference, 2026-10-28)
- https://learn.chatgpt.com/docs/hooks (Codex hooks. Previous address https://developers.openai.com/codex/hooks, 2026-10-28)
- https://github.com/openai/codex/pull/19905 (PreCompact/PostCompact in Codex. Secondary, based on search results)
- https://cursor.com/docs/agent/hooks (2026-10-28)
- https://geminicli.com/docs/hooks/ (2026-10-28)
- https://docs.cline.bot/sdk/plugins (2026-10-28)
- https://docs.devin.ai/desktop/cascade/hooks (previously https://docs.windsurf.com/windsurf/cascade/hooks, 2026-10-28)
- https://docs.github.com/en/copilot/reference/hooks-configuration (2026-10-28)
- https://docs.github.com/en/copilot/how-tos/use-copilot-agents/coding-agent/use-hooks (based on search results, page was not opened)
- https://claudeissues.com/issue/56879-docs-environment-variables-claude-code-session-id-not-documented-in-env-vars-ref (secondary: CLAUDE_CODE_SESSION_ID)
- https://claudeissues.com/issue/50467-precompact-hook-never-fires-on-auto-compaction-v2-1-105-v2-1-114-refs-13572 (secondary: PreCompact auto failure)
- docs/research/2026-10-26-agent-hooks-contract.md (internal, M4 base)
