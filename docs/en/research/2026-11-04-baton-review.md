# Review of sukamenev/baton: what to take into ZeroAIMemory

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-04-baton-review.md)

**Status:** research, 2026-11-04. Owner request: "take a look… maybe you'll find something useful for us in the ideas." **Owner decision 2026-11-04 (baton-1 question): A** — make the session snapshot in M6, enabled by default, with secret masking and a size limit; the "rejected approaches" rule goes into the agent protocol.

## 1. What it is

[baton](https://github.com/sukamenev/baton) is a CLI written in Go (MIT, v0.3.11, 34 commits, 7 stars, last commit 2026-11-03) for handing off sessions between CLI agents: Claude Code, Codex, Antigravity, Pi, OpenCode, Cursor. It also supports transferring a session to another machine, encrypted and via public paste services.

The author's main point: an LLM-generated summary loses data — exact flags, line numbers, rejected hypotheses. In addition, when the subscription limit runs out, the agent no longer has time to write HANDOFF.md. That is why baton **does not generate a summary itself**. It reads raw agent session journals from disk (`~/.claude/projects/<slug>/<uuid>.jsonl`, `~/.codex/sessions/…/rollout-*.jsonl`, etc.) and extracts:
- the last compaction summary that the agent already wrote itself. For Claude this is the `type: "user"` entry with `isCompactSummary: true` after `{"type": "system", "subtype": "compact_boundary"}` (and the `compact_summary` field of the `PostCompact` hook); the `type: "summary"` entry is the session title for `/resume`, not a summary. For Codex — the `type: "compacted"` entry (`payload.message`); `compaction` in `response_item` is encrypted (`encrypted_content`). *Clarified by the M6 specification review, rev. 4.1; verify against a live journal.*
- the conversation after that summary;
- changed files and executed commands, reconstructed from tool calls;
- project rules (CLAUDE.md, AGENTS.md…).

The receiving agent gets a summary with COMPLETE or PARTIAL status and chunks of 28–40 KB that it reads one at a time. Integration is through a skill and `/baton`, without MCP and without a background process.

## 2. Comparison with ZeroAIMemory

| Topic | baton | ZeroAIMemory today |
|---|---|---|
| Work state | restored from the agent session journal after the fact | maintained during work: tasks with `next_step`, capture, session journal, questions, decisions (§7.8, M4.5) |
| Handoff to another agent | `baton load` | `session_start`, `recovery`, `brief` digest; the core is agent-independent |
| LLM summary | not generated | the agent produces the digest (G9) |
| Agent session journal | is read | **is not read**: hooks receive `transcript_path` but do not use it |
| Secrets | not masked (packages changed files and global rules) | Secret scanner with masking (M5.6, `secrets.rs`) |
| Transfer between machines | AES-GCM and public paste, key in `#` | Server and shared access (§11.6) |

Almost everything baton does we already have in a stricter form. State is tracked as work progresses rather than reconstructed after the fact. Only one thing is new: **the agent session journal as a free source of facts**.

## 3. What we can adopt

1. **Insurance against sudden session death** (the main one). If the agent hits a limit or the window is closed, the `next_step` task may be stale.
   - A `Stop`, `SessionEnd` or `PreCompact` hook, or on `SessionStart compact` the next run, reads the tail of `transcript_path` without an LLM and without tokens.
   - The journal yields the compression summary, the latest user requests, changed files and commands.
   - Everything goes through secret masking and is saved to the session journal as a "session snapshot" entry marked "extracted automatically".
   - The `recovery` and the digest of the next session present it as "last known state" if the task has not been updated for a long time.
2. **Changed files from tool calls.** The `Edit`/`Write`/`Bash` list from the journal gives an exact "what was touched" for `checkpoint` and the code map. The `PostToolUse` hook already sees part of this. The journal fills the gaps, for example when the hook was disabled.
3. **"Rejected hypotheses"** are what compression loses. It is worth adding a short rule to the agent protocol: record a rejected approach as `insight` or `decision` with the note "rejected, because…". Cheap, no code.
4. **Do not adopt:**
   - transfer via public paste services. It contradicts self-sufficiency and security: secrets are not masked, and the link is the only key.
   - overwriting project files without confirmation.
   - background update checks.

## 4. Risks and open questions

- **The agent journal format is undocumented** and changes from version to version. baton needed several parser fixes in one month. We need tolerant parsing (unknown entries are skipped), tests on fixtures and a kill switch.
- **Volume.** Session journals can run to tens of MB. Read only the tail, with a byte and age limit, as with hooks (§10).
- **Privacy.** The journal contains the entire conversation. Store only the extracted fields, after masking and with a size limit. Whether the feature is on or off by default is up to the owner.
- **Place in the plan.** A candidate for M6 (integration with `checkpoint` and recovery after compression) or for M7. The decision is up to the owner.
