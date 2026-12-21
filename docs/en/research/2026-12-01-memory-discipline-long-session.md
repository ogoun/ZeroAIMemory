# Why the agent did not track the memory task in a long session (AIIndicators, 30.11–01.12.2026)

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-12-01-memory-discipline-long-session.md)

Memory task: `k:01M8RM8BHBEHK91H3JZNDR1MAK`. The agent's self-report from that session: `i:01M8RJ8FM7E2DT547RQ8DJ5MYP`.

## Summary

The agent's self-report is broadly accurate, but it describes only its own side. Server data and the code reveal four causes on the ZeroAIMemory side, two of which the agent could not see:

1. **Signals often fail to arrive.** The hooks do not fit their budget (250–300 ms) with the live server at 240 and silently skip the hint (fail-open).
2. **The reminder about task `Stop` is one-time.** It is tied to task acquisition, and the acquisition lasts 120 min. The session never acquired the task, so in 11 h there was not a single reminder about it.
3. **A stale step is presented as current.** This is done by our own hook `PreCompact`: it writes `next_step` into the compaction summary instructions and does not compare its timestamp with the session's work.
4. **Responsibilities are not tied to events.** The v9/v10 block says "at the end of the task", and a task lasting 11 h never reaches an end. Updating the block to v10 does not solve this problem, it makes it worse.

## What the server showed

Session `a51ee39c-0a1d-4961-ac06-833376a415d0` (Claude Code, AIIndicators solution) ran from 30.11 22:57 to 01.12 10:26 UTC.

| UTC time | Work | Memory entry |
|---|---|---|
| 23:47 | quick-run code ready | `changelog`, task rev 3 "wait for owner's command" |
| 00:29 | stack measurement | gotcha |
| 02:50 | confidence in the journal, PropSim | `changelog` |
| ≈03:16 | **L7 trial run completed** | — |
| 05:45 | **full L7 run started** | — |
| 09:02 | memory of three stacks | gotcha |
| 10:22–10:26 | the human's question "was the memory fully utilized?" | task rev 4, experiment, 2 questions, self-report |

The agent did not ignore memory: it wrote gotchas and `changelog` entries as it worked. What was missing were the **task state and summaries**: the task step did not change for 10.5 h despite two milestones.

Server-side session accounting:
- `claimed_tasks = []` — the task was not picked up by the session.
- `memory_writes = 13`;
- `seen_epoch = 2`;
- Event-based delivery: `session_start` 1, `recovery` 1, `prompt` 5, `pre_tool` 9, `post_tool` 1+3.

Over 11.5 hours the hooks delivered roughly 3 thousand tokens of hints to the agent, excluding the digest and the rules.

## Cross-check of the self-report items

| № | Agent's claim | Result | Fact |
|---|---|---|---|
| 1 | There are no reminders at the milestones | **Confirmed** | There is no "calls or time without a write" counter. A successful command produces only a journal event (`post_tool.rs:685-700`). The only reminder is at `Stop`, see "What the agent did not see" |
| 2 | Staleness is background inside the snapshot, marked "data, not instructions" | **Confirmed** | The `задача k:… не обновлялась с …` line sits immediately after `NOTE` in the "Last known state" section (`snapshot.rs:136, 615-619`). That section has resilience 0 and is dropped first when space runs short (`recall/mod.rs:3862`). There is no separate action line |
| 3 | The summary after compaction presented the task as current | **Confirmed, and this is our fault** | `compact_instruction` (`checkpoint.rs:102-131`) writes "Task in progress — k:…, next_step: «…»" into the summary instructions without the step's timestamp. The task line in the recovery package (`task_block`, `recall/mod.rs:1230-1251`) also carries no age |
| 4 | Memory tools are deferred and must be loaded again after compaction | **Confirmed** | This is Claude Code behavior (tool search). It is disabled from the server side: `_meta: {"anthropic/alwaysLoad": true}` on the tool in `tools/list`, or `alwaysLoad: true` on the server in `.mcp.json` (Claude Code ≥ 2.1.121, the owner has 2.1.333). We do not use it |
| 5 | The `memory_cache_put` digest is useless in the current session | **Correct, but already accounted for** | There is no digest in the v9/v10 block. There is no server-side proactivity either |
| 6 | The Cyrillic trap in Python only fires on an error | **Incorrect** | `i:01M7G9NS9WE6EA7VSFC6A9T5JZ` (Knowledge) has a warning trigger `command_regex` on `python -I`. The likely cause is that the `pre_tool` hint is shown only once per session epoch (`pre_tool.rs:138-144`), and the next dangerous command in the same epoch went through without it. Second reason: `fix_line` and the guide recommend only `error_regex` for new traps |
| 7 | The v8 block is outdated, v10 is not visible | **Confirmed, but the conclusion is wrong** | The stale-block reminder should be the first line of the digest. But v9/v10 is a lightweight protocol: "essence at the end of the task," with no search before the task. For a long task it is worse than v8. The line "No hooks `memory_recall`: … compression — `recovery`" is ambiguous in all versions. |
| 8 | Context is around 810K tokens, and instructions lose weight. | **Confirmed as a factor** | The `/clear` advice (`context_hint.rs`, ≥150K tokens, once every 10 messages) does not account for task freshness. When the step is stale, `/clear` is harmful. |
| 9 | Two memories side by side. | **Confirmed** | Claude Code auto-memory is enabled. In the project, `autoMemoryEnabled: false` is disabled in `.claude/settings.local.json`. `zam init` does not do this, and the block says nothing about role separation. |

## What the agent missed.

### Deadline hook failures.

The hook journal for this repository (`.zeroaimemory/logs/hooks.log`) contains 383 `timeout: global` entries since 15.11. Of these, 90 are from 30.11 and 24 from the morning of 01.12. Breakdown by requests:

| Request | Failures. |
|---|---|
| `prompt` → `files/changed` | 83 |
| `recall(prompt)` | 62 |
| `recall(brief)` | 59 |
| Cache. | 48 |
| `recall(post_tool)` | 38 |
| `recall(session_start)` | 12 |

In session `0f63c9b0` on 01.12, not a single server-side hook fired: neither the digest, nor the prompt hint, nor the subagent task. At 07:15 after compression, the recovery packet did not arrive, and `PreCompact` exhausted the budget even before the request. The AIIndicators hook journal lies outside this repository and was not read, so the failure rate in that session is unknown.

The cause is the specification §10.3 budgets:
- session-start and subagent-start — 300 ms.
- prompt and post-tool — 250 ms.
- checkpoint — 100 ms.

The budget is counted from process start, and requests run sequentially and share one deadline (`client.rs`, `Timeouts::Deadline`). Server 240 runs on CPU. At idle, `recall(prompt)` takes 77–112 ms, but before it the hook also sends `files/changed`. Under load (for example, code map synchronization at startup) there is no headroom. The 0.0.5 measurement (p95 `prompt` 101 ms) was taken on a local server. Entry: `i:01M8RMBZ3ZESFTX2YSXZCM5G8X`.

### Reminder on Stop.

The reminder on `Stop` is one-time and depends on task capture (`checkpoint.rs:377-458`). There are three conditions:
- The `reminded` flag is set once per session and is not reset on compression.
- The task line appears only for a `in_progress` task captured by this session. The default capture window is 120 min (`tasks.rs:45`), and a status change does not extend it.
- The full reminder text is output only on `memory_writes == 0`.

In the AIIndicators session, none of the conditions were met, so there was no reminder.

### The client journal does not see task edits via MCP.

`memory_update_entry` and `memory_write` are not part of the `PostToolUse` matcher (`agent_setup/mod.rs:254, 264`). Therefore no rule of the form "has not updated the task in a long time" can currently be computed on the client.

## Improvement plan

### P0 — signal delivery

**P1. Hooks fit within the deadline.**
- `session-start` after `compact`/`resume`: budget of 2000 ms. Compression already takes tens of seconds, and the recovery package is the main signal after it.
- Normal start and `subagent-start`: 1000 ms.
- In `prompt`, run `recall` first, and `files/changed` after the response or as a background process, as
  `code-sync`.
- Deadline breach counter in `zam status` and in session accounting: a breach stops being invisible.

The budgets are defined in specification §10.3, so new values must be agreed with the owner.

### P1 — task stagnation as an action

**P2. Session task without a claim.**
- The server returns session tasks in `GET /sessions/{id}`: those claimed by it **or** those it edited (like `snapshot_tasks`), with `updated_at`.
- A status or step change by the same session extends the claim.

**P3. Action line about stagnation.**
- Placed at the beginning of the `### Задачи` digest section and the recovery package, with the resilience of mandatory lines.
- Text: "⚠ k:… step has not been updated for N h, but the session worked after it — update status and next_step
  (`memory_update_entry action=status`)».
- Condition: the task belongs to session `in_progress`/`blocked`, and `updated_at` is older than the threshold and earlier than the last session activity.

**P4. Step freshness during compression.**
- `compact_instruction` and `task_block` write the step time.
- If the step is outdated: "next_step from 23:47 is outdated — describe the actual state in the summary; update the task first thing after compression".

**P5. Repeatable reminder on Stop.**
- The `reminded` flag is replaced with a cooldown, for example no more than once per 60 min of work.
- The trigger is an outdated session task: no task edit within the threshold with N or more journal events after the last entry.
- `memory_update_entry` and `memory_write` are added to the `PostToolUse` matcher, and to the journal —
  `Ev::MemoryWrite{kind: task}`.
- The cost is one model turn per task edit. During a long run with `ScheduleWakeup`, every wake-up ends with `Stop`, so milestones are captured naturally.

**P6. The v11 "event → action" block.**
- Instead of "at the end of the task," introduce the following lines:
  - milestone (stage completed, run started or finished, waiting for a human) → `status` + `next_step`;
  - result or measurement → `insight` experiment;
  - gotcha → gotcha with `command_regex`/`file_glob` (warning before the command), not only
    `error_regex`;
  - question → `question`.
- An unambiguous "no hooks" line: "if there are no `ZeroAIMemory:` lines from hooks in the context — …".
- A line about the two memories: task state, summaries, and gotchas — only in ZeroAIMemory.
- The block limit is 500 tokens, so move anything extra to `zam guide`.
- When the block is outdated, the digest carries the text of the current block, not just a request for `zam init`. The agent works according to the current protocol until the file is updated.

### P2 — friction and minor items

- **P7. Memory tools are always loaded.** `_meta: {"anthropic/alwaysLoad": true}` at `memory_log`, `memory_update_entry`, `memory_search`, `memory_read`. That is about 4–5 thousand tokens of schemas (estimated by character count) in every context, cached by the prompt cache. The list is set by the server configuration. It is also worth trimming the `memory_log` schemas (≈1.4 thousand) and `memory_update_entry` (≈1.8 thousand).
- **P8. Claude Code auto-memory.** Either `zam init` disables it in `.claude/settings.local.json` (personal file, not in git) with migration of `MEMORY.md` to memory, or only the role rule remains in the block. The decision is up to the owner.
- **P9. Gotchas before the error.**
  - `pre_tool` repeats the `command_regex` hint not once per epoch, but with cooldown based on the number of
    invocations.
  - `fix_line` and the guide suggest `command_regex` for the command that led to the error.
- **P10. `/clear` advice taking the task into account.** When the step is outdated, the advice reads like "first update k:…, then `/clear`."

### Rejected or deferred

- **Reminder triggered by the words "ready," "result," "completed" in command output.** Rejected: too many false positives (run logs, tests). P5 catches the same moment more reliably — end of turn plus an outdated task.
- **Draft summary from the server or a local model.** Deferred as an idea: summaries are already outside the block, and the benefit within the current session is zero.

## Verification after the changes

- Repeat the long scenario: a background run with `ScheduleWakeup` and compression. The task step is expected to change at each milestone without asking the human.
- The rate of deadline hook failures on a production server must not exceed 1 % of calls per day.
