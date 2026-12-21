# Evidence study: does memory save tokens and improve agent quality

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-30-memory-effect-study.md)

Date: 2026-11-30. Status — design, pending owner approval. Agents: Claude Code, Codex CLI, Kimi Code. Owner constraint — do not spend many tokens.

## 1. What exactly we prove

Hypotheses (preregistration — before the first run, in this file; do not change afterwards):

- **H1 (token savings).** On a task where the project has accumulated knowledge, an agent with memory spends fewer billable tokens on the solved task than without it. Measure — `R = ON / OFF`, geometric mean across task pairs. Confirmed if the upper bound of the 95 % interval
  `R < 1`.
- **H2 (quality).** With memory the agent solves the task more often (hidden check), follows project rules more often, and repeats known errors less often. Confirmed if the lower bound of the 95 % interval of the `> 0` difference in proportions is positive for at least one of the three metrics with no degradation in the others.
- **H0-harm (control).** On tasks where memory has nothing to say, it does not harm: upper bound `R ≤ 1,10`, success rate no lower.

A negative or null result is published the same way as a positive one.

What previous measurements did not show: TS-1/TS-2 M6 measured **output tokens of the memory itself** (size of the digest and hints versus the previous version), not the agent's spend with and without memory. The `cargo xtask ab` and `eval/ab/tasks.toml` stand (M6 §12) was built for this, but was never run on a live agent.

## 2. Three layers — from free to expensive

### Layer 0. Without agents (0 agent tokens)

- **Memory cost** — exact, from server accounting (`session_tokens`, `GET /sessions?tokens=true`): how many tokens memory adds to a session (digest, hints, MCP responses). This is the constant part of the cost of the ON arm.
- **Output quality** — already available: the `eval/` corpus (recall, nDCG). It shows that retrieval is relevant, but not that the agent got better.

### Layer 1. Passive randomized experiment on real work (≈0 extra tokens)

- Enable `hooks.holdout = 0,2` (the M6 §12 mechanism already exists): 20 % of sessions by hash of id fall into the control group, and their hooks stay silent. Work proceeds as usual — no extra runs.
- Add a **shadow mode**: for a control session the server still computes what it would have returned, and writes it to the journal without returning it. This makes it visible whether the control stepped on an error that memory knew about (a `post_tool` error matching a trap from memory), and how many tokens were spent after it.
- Measures from agent journals (counters only, no text): tokens by type, tool calls, failed calls, repeats of known errors.
- Weaknesses: tasks are heterogeneous, and dozens of sessions per arm are needed. The owner rarely uses Codex and Kimi — for them this layer yields little. The control may itself call memory MCP tools: this understates the effect, so the estimate is conservative. Therefore layer 1 is confirmation on real work, not the primary evidence.

### Layer 2. Controlled paired experiment — the primary evidence

**Tasks come from real project history, with a memory "time machine."** On every release the update script saved a copy of the server data (`.bak-0.0.NN`): memory snapshots as of that date. For a snapshot as of date T, tasks are taken from commits **after** T: the agent reproduces the change, and the hidden check is the test from that same commit. Memory cannot contain the answer: at time T the solution did not yet exist. This rules out the main source of bias — selecting tasks to fit the memory contents. Snapshots exist: on the production server there are 8 data copies on releases (`.bak-0.0.14` … `.bak-0.0.21`, 2026-11-22 … 2026-11-29) and 7 daily copies (2026-11-23 … 2026-11-29), with hundreds of commits between them. If suitable tasks are scarce, there is a fallback path: `eval/ab/tasks.toml` tasks (written in M6, before the current memory accumulated), approved by the owner before the runs.

**Composition (12 tasks, preregistered list):**

| Type | Tasks | What it checks |
| --- | --- | --- |
| Knowledge not in the code (a solution, an agreement — only in journals and Rules) | 4 | H2 quality, H1 |
| Trap (a known gotcha with a trigger: environment, build, tool) | 4 | H2 repeated mistakes, H1 |
| Navigating a large codebase (code map, notes) | 2 | H1 |
| Neutral (general knowledge, memory has nothing to say) | 2 | H0-harm |

Short tasks (solved in ≤ 15 turns) are the main lever for saving tokens.

**Arms.** ON is the standard setup (`zam init`: hooks, MCP, block in CLAUDE.md/AGENTS.md). OFF has no block, hooks, or MCP. The rest of the project documents are the same. The same model, reasoning effort, and limits apply to both arms.

**Isolation (without it there is no evidence):**

- A separate copy of the repository at the task commit (`git worktree`). Share `CARGO_TARGET_DIR` across runs — that is build time, not tokens.
- Memory is a local test server from a snapshot, **reset to the snapshot before each run**. Entries from one run do not help the next one. The production server is not touched.
- Clean agent settings directories (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, a separate Kimi home directory — verify in the pilot) containing only authorization. Otherwise Claude Code's built-in memory, global CLAUDE.md, plugins, and the owner's hooks leak into the OFF arm. This also greatly reduces the system prompt and saves tokens in both arms.
- A quiet machine (no gaming or builds running nearby) — lesson M6: hook budget misses on a loaded HDD ruined A/A.

**Order.** The arms of one task run consecutively, in random order, interleaved in time (model drift hits both equally). Record model versions and CLI versions.

**Result verification — no LLM judge** (expensive and biased): a hidden test from the commit (pass/fail), project rules via deterministic checks (LF line endings, no `git add -A`, commit message format, comments in Russian, etc.), and recurrence of a known mistake via the call journal (the error matches the trap trigger).

**Memory delivery is verified.** An ON run without an accepted digest is flagged. The primary analysis is "as intended" (a miss counts against the ON arm), and the supplementary analysis is "as actually delivered."

### Layer 2b. Real owner projects (owner decision 2026-11-30)

The owner provided tasks from two other agents: Kimi — the TheLes game (`Z:\GAMES\TheLes`, Unreal Engine 5.8: C++ `Source/Forest`, Python `Tools`, `Content/Python`), Codex — ES futures forecast research (`Z:\RESEARCH`, no git). Claude — this repository. Originals are read-only. Runs use copies of code and documents in `.tmp/study/` of the project (TheLes without `Content`, `refs`, `References` — about 1.6 MB. RESEARCH without data — several MB).

**Anatomy of real sessions** (token counters from journals only, no text):

| Agent, project | Sessions | Total input | Of which cache reads | Output |
| --- | --- | --- | --- | --- |
| Codex, RESEARCH (November 11–26) | 32 | 620 million | 593 million (96 %) | 4.35 million |
| Kimi, TheLes (main session) | 1 | 1.27 billion | 1.25 billion (99 %), 3,880 model calls | 1.39 million |

Hence: task cost is number of steps × context size. A custom memory output (1–2 thousand tokens per event) is small against that. Memory saves when it shortens steps: it removes repeated searches, dead-end attempts, and falling into a known trap. Therefore the primary cost measure is the paid equivalent **per solved task**, while steps and tool calls are explanatory measures. A single such Kimi session cost more than the entire study: the pilot is on the order of 1–3 % of it (for Kimi each cost entry in `wire.jsonl` is repeated in event `step.end` — count only one, otherwise the cost doubles).

**Distribution.** Each agent works on its own project: Claude — ZeroAIMemory, Codex — RESEARCH, Kimi — TheLes. This way the tasks are real and the environment is familiar to the agent. To separate the agent's contribution from the project's contribution, each agent additionally solves 2 tasks from another project.

**Arms for TheLes and RESEARCH.** These projects already have their own memory in files (TheLes: `docs/STATUS.md` with the "Errors" section, `expirience.md`, `docs/session.md`; RESEARCH: `insight.md`, `DECISIONS.md`, `MEMORY/`, `history.md`). Therefore there are three honest arms:

- **A0 "no memory"** — code only, memory files removed.
- **A1 "files"** — as is now, memory files in the project.
- **A2 "ZeroAIMemory"** — the same knowledge transferred into memory ("Connect with data migration", M7.6), memory files removed from the copy.

The main comparison is A2 against A1: is targeted delivery of the needed lesson at the right moment better than a file the agent reads in full (expensive) or does not read at all (quality). A0 covers half of the tasks, for the absolute effect.

**Tasks come from documented lessons.** Each task leads to a trap or a solution that is recorded in the project's memory. Examples of TheLes lessons: the alpha mask of foliage — output `A` (index 4) of the UE 5.8 sampler, not 1; `-DisablePython` in `-game` tests; bounds — after a full build. The check is static and deterministic: what is recorded in code or a script. The MCP of the live Unreal editor is disabled during the runs, and heavy RESEARCH computations (training, backtests) are limited by a time limit.

This evaluates the effect **when the needed knowledge is present** — the task selection here is deliberate and named. How often such knowledge is needed in real work will be shown by layer 1. The overall benefit is the product of two numbers. Neutral tasks (H0) remain in the set.

**Retrospective — almost free.** A script over the journals (counters and call types, without an LLM) finds in real sessions episodes where the agent struggled for a long time with something that later became a lesson (series of identical errors, repeated builds). The cost of an episode in tokens is an upper estimate of what memory would have saved had it delivered the lesson at the first sign. This is not proof (a counterfactual), but it selects tasks well and shows the order of magnitude.

### Layer 3. Continuation between sessions (the main value of memory)

3–4 tasks across two sessions. The first does part A and writes to memory as usual. The second is a new session, the context is lost, and it does part B. The second sessions are compared: ON (memory after the first) and OFF (only the repository state). The bonus is almost free: the first session is Claude, the second is Kimi or Codex; this checks knowledge transfer **between agents**.

## 3. Measures and statistics

- **Tokens — by type and in the paid equivalent.** Fresh input, cache write, cache read, and output are counted separately, plus a cost index at provider prices (cache read is about 10 times cheaper than fresh input). The raw token total inflates the cost because of the cache, so "how many tokens" alone does not work.
- **Primary:** `R` (H1) — geometric mean of `ON/OFF` over pairs, paired bootstrap over tasks; success (H2) — paired difference of proportions, exact McNemar test and bootstrap; rule compliance and error repeats — the same way.
- **Additional:** tool calls, failed calls, moves, time, share of memory in tokens.
- **Per agent and combined:** an estimate for each agent with an interval and an overall one — with strata by agent. Holm correction for 3 agents × 2 primary measures.
- **Sequential stopping:** analyze after each block of 4 tasks. Stop if the interval already answers the question or the effect is clearly unattainable (sequential test, rule — here, before the runs). Repeat only for tasks with a diverging outcome.

**Power.** With a log-ratio spread of about 0.35, a set of 12 tasks per agent detects a token reduction of roughly 25 %. Twelve tasks per agent are too few for success — success is assessed jointly across three agents (36 pairs). The pilot will clarify the spread, then recalculate after the pilot.

## 4. Token consumption

| Stage | Number of runs | What it provides |
| --- | --- | --- |
| Layer 0 | 0 | memory cost, output quality |
| Layer 1 | 0 extra | real work, mostly Claude |
| Layer 2 pilot | 4 tasks × 2 arms × 3 agents = 24 | bench check, spread, first estimate |
| Layer 2 in full | up to 72 (fewer with stopping) | main evidence |
| Layer 3 | 4 × 2 sessions × 2 arms = 16 | continuation and handoff between agents |

A short agent run is on the order of 0.3–1.5 million "raw" tokens, most of it cache reads. In paid-equivalent terms it is about 0.05–0.25 million. The pilot will give exact numbers, and the owner will use them to decide whether to proceed. Cost-saving measures:

- short tasks and a turn limit;
- clean agent settings — a short system prompt;
- sequential stopping;
- layers 0–1 with no extra runs;
- models — the owner's choice: the main one they work with, or a cheaper one for the bulk of the runs and the main one for the 4 confirming tasks.

I have almost no tokens left for runs: the testbed runs on its own, I write the scripts and read the final report.

## 5. What to do to start the run

1. Analyzing the Kimi journal in `xtask ab`: `wire.jsonl` contains `usage` (`inputOther`, `inputCacheRead`, `inputCacheCreation`, `output`). Claude and Codex are already being analyzed.
2. Run script with no human involvement: worktree at a commit, reset the test memory to a snapshot, shoulder ON/OFF, clean agent settings, run (`claude -p --output-format json`, `codex exec --json`, `kimi -p --output-format …`), hidden verification, write a line to
   `eval/ab/runs.toml`.
3. Task selection: ZeroAIMemory — by git history and `.bak-*` snapshots. TheLes and RESEARCH — by documented lessons and the retrospective of their sessions. Submit the list and the verification rules to the owner for approval before the runs.
4. Copies of the TheLes and RESEARCH code and documents in `.tmp/study/`. Shoulder A2 — a local test server with the project files' memory migrated into it (migrate once, then take a snapshot and reset before each run, as with ZeroAIMemory).
5. Shadow mode of the control group (layer 1) — check what the server already writes at `holdout` and add what is missing.
6. Report: `cargo xtask ab` → `eval/results/<date>-memory-effect.md` and `zam report` to the owner.

Owner approval of 2026-11-30: memory snapshots from the production server — for the local testbed. Kimi (TheLes) and Codex (RESEARCH) tasks — into research. Pilot — yes. Open: model selection.

## 6. Pilot results (2026-11-30)

24 runs, 12 paired comparisons with one repetition each. Agents on the owner's models (Claude Code opus/xhigh, Codex gpt-6.2-sol/high, Kimi Code k3.1-pro). Short tasks (5–20 steps). Testbed — local server 0.0.22-m8.1 with a copy of the working memory, reset before each run. Isolation of agent settings verified from the journals. Tasks and detailed data are private (the owner's projects). The report is in the "Reports" journal of the owner's memory.

| Slice | Pairs | R of the "memory / without" cost | 95 % interval | Success with memory | Success without |
| --- | --- | --- | --- | --- | --- |
| All | 12 | 2,14 | 1,66–2,71 | 11/12 | 10/12 |
| Claude | 4 | 1,80 | 1,15–3,04 | 4/4 | 3/4 |
| Codex | 4 | 1,83 | 1,43–2,33 | 4/4 | 3/4 |
| Kimi | 4 | 2,96 | 2,26–3,89 | 3/4 | 4/4 |
| Traps | 6 | 1,57 | 1,23–1,98 | 5/6 | 6/6 |
| Knowledge not in the code | 2 | 3,04 | 2,45–3,77 | 2/2 | 1/2 |
| Neutral | 4 | 2,84 | 2,05–3,94 | 4/4 | 3/4 |

- **H1 is refuted for short tasks under the current protocol**: with memory it costs more in 11 pairs out of 12, and the interval is far from 1.
- **The cause is the instruction block protocol v8.** 37 % of calls in the shoulder with memory (110 out of 301) are memory operations: search before the task, reading, writing a summary, changelog after a change, task accounting, reading the protocol. Each one is a step, and each step re-reads the entire context. Codex with memory makes almost half as many other calls (17 against 31 over 4 tasks). Without the share of memory steps, its
  R ≈ 0,5–0,7.
  This is a rough estimate: it does not account for context growth from memory output.
- **H2 is neither confirmed nor refuted**: 11/12 vs. 10/12. Memory won on knowledge contained in a large project file that the agent would not have read without it, and lost on a trap whose lesson was inside a large transferred note without a separate entry with a trigger.
- **H0-harm**: on neutral tasks — ×2.8 in consumption at the same success rate.
- Pilot consumption was 11.5 million "raw" tokens (about 1% of a single real Kimi session).

Limitations: short tasks (in long sessions the fixed protocol overhead is amortized); a single run; file memory transfer is simplified ("a folder of .md files", without lessons with triggers); Kimi is CLI-only.

Next steps: a lightweight protocol (relying on hook delivery, explicit search only when needed, one write at the end, no digests for small reads) and a repeat A/B pilot "v8 / lightweight" on the same tasks; memory transfer by the agent and trap repeats; long tasks and continuation across sessions (layer 3).

## 6a. M8.3 measurement: lightweight protocol (2026-11-30)

Owner's decision based on the pilot results: "Current metrics are unacceptable for paid models, one of the goals of memory is to save tokens." The v9 instruction block (M8.3): rely on hook hints, search only when needed, write at the end of the task and only the essentials, without digests and `changelog` on every change. The same 12 tasks, the "v9" arm and a second run without memory (24 runs; `m8.3-lean` branch build).

| Comparison | Pairs | R of consumption | 95% bootstrap |
| --- | --- | --- | --- |
| v9 / without memory, all | 12 | 1,59 | 1,32–1,92 |
| v9 / without memory, Kimi and Codex | 8 | 1,43 | 1,18–1,76 |
| v9 / v8, all | 12 | 0,80 | 0,58–1,17 |
| v9 / v8, Kimi and Codex | 8 | 0,62 | 0,50–0,79 |
| v9 / v8, Kimi | 4 | 0,49 | 0,42–0,57 |
| without memory: run 2 / run 1 (noise) | 12 | 1,17 | 1,00–1,37 |

Success: v9 — 10/12, without memory — 10/12 and 12/12. The Claude tasks (`xtask` build during the run) were distorted by machine load: parallel builds extended `cargo`, and the repeat run without memory cost 1.49 times more — these pairs are being re-measured on a quiet machine.

The measurement journals revealed causes of extra steps unrelated to the protocol, fixed in M8.3:
- Codex: writes via MCP were rejected by Codex itself (`codex exec`, `approval_policy = "never"`: the writing tools lacked `destructiveHint`/`openWorldHint = false`) — in the pilot Codex did not write anything to memory; now only `memory_vault` is marked as irreversible;
- Kimi: the `zam log` write from Bash was not credited to the session (`KIMI_CODE_SESSION_ID`) → false reminder and duplicate writes; MCP tool names used as commands (`zam memory_log`) — now hidden synonyms;
- all agents: 422 errors for a missing `data.kind` in the changelog (now `other` by default) and for `triggers` fields (the MCP schema had no such fields);
- the line in the block "without hooks — `memory_recall` at the start of work" prompted Codex to duplicate the startup digest — removed.

Conclusion: the lightweight protocol reduced memory overhead by 38% (Kimi — by half), but on short tasks memory is still more expensive than working without it (×1.4). On such tasks the agent without memory has almost nothing to re-investigate — the memory savings should show up in long sessions (layer 3a).

### Layer 3a. Long sessions: consumption is determined by context size

A real Kimi Code session in the owner's project (2026-11-24): 3880 model steps, 1.27 billion input tokens, **average context per step — 327K tokens** (maximum 897K); of 744 file reads, 511 were repeats, 69 files were read three or more times; 714 of 965 `Grep` searches were repeats of the same pattern. The cost of a long session ≈ steps × average context, so the main lever is to keep context several times smaller: compress earlier (in Kimi Code — `max_input_size`, `[loop_control] reserved_context_size`) and restore working state from memory (the task with `next_step`, decisions, key facts, knowledge about files) instead of re-investigating. The owner's expectation is 0.1–0.3 of the consumption without memory; the test is a long task on a copy of the project: arms "without memory, default window" / "memory + early compression".

## 6b. Final measurement (2026-12-01, release 0.0.25)

The same 12 tasks on the final build (v9 block, entry accounting fixes), the "memory" and "memory + query preprocessing" arms (M8.4, owner's local model) against two memoryless repeats. Claude accounting is by the `modelUsage` journal field (`usage` can be incomplete: in the pilot it understated Claude spend by 3.6×, and the pilot R was recalculated from 2.14 to 2.26).

| Comparison | All | Claude | Codex | Kimi |
| --- | --- | --- | --- | --- |
| v8 (pilot) / without memory | 2,26 | 2,22 | 1,83 | 2,96 |
| v9 final / without memory | 1,53 [1,28–1,83] | 2,15 | 1,29 | 1,29 |
| v9 final + preprocessing / without memory | 1,51 | 2,22 | 1,22 | 1,28 |
| v9 final / v8 | 0,68 [0,54–0,85] | 0,97 | 0,70 | 0,46 |

Success: 10/12 with memory, 11/12 with preprocessing, 10/12 and 12/12 without memory. Preprocessing does not change spend (0.99 of v9), but it solved a task that no memory-enabled run solved without it (a rule in a large solution file). Offline check of reference selection: the key fact in the reference appeared in 10 of 16 runs (the first schema with a multi-step model loop — 2 of 16), latency 2–3 s. Found "delivery ≠ application": the lesson from the trap task reached the agent verbatim but was not applied — the next improvement to the reference (traps and rules at the beginning, explicitly stated).

### Layer 3b. "Clean context" chains (2026-12-01, build M8.5)

A chain is 5 linked requests to a single project (each one builds on the result of the previous one), with verification of each step and of regressions in earlier ones. Three arms: one session without memory (`long`), one session with memory (`long-mem`), a new session for each request with memory (`fresh`, handoff — the "Previous work" section of M8.5). Spend is in thousands of paid-equivalent units.

| Agent | long | long-mem | fresh |
| --- | --- | --- | --- |
| Kimi | 448 (5/5) | 562 (5/5) | 702 (5/5) |
| Codex | 392 (4/5) | 538 (5/5) | 614 (5/5) |
| Claude | 2198 (5/5) | 3518 (5/5) | 4386 (4/5) |

Over five steps a long session accumulates only 53–228 thousand context tokens, and a new session per request is even more expensive (×1.14–1.25 of a single session with memory): its cost is re-familiarization with the project (for Kimi, ~140 thousand per step at a context of 23–28 thousand). For Kimi, by the fifth step the per-step cost of the long session caught up with the new one (119 vs. 126 thousand). Projected onto a real-session profile (average context 327 thousand, layer 3a), it is 0.15–0.35 of a long session for Kimi: 0.14 is the lower estimate from the journal without accounting for re-exploration, 0.34 comes from regressing per-step cost on context. For Codex the benefit of a reset is small: cache reads at OpenAI are 10× cheaper than fresh input, and per-step cost barely grows with context. For Claude, spend with memory is mixed with execution of the project rules — no conclusion drawn. `zam init --compact auto` kept Claude's context around 75 thousand instead of 228 thousand.

Direct check — a 12-step KL chain on Kimi (build M8.5, `kimi-code/k3.1-pro`, one run per arm). The first `fresh` and `long-mem` runs on 2026-12-01 were interrupted and discarded: first the network (TCP to `api.kimi.ai` — timeout), then the monthly Kimi subscription limit was exhausted. Kimi Code reports a limit failure only in the session journal (`wire.jsonl`), while the output shows a generic "reason: failed", so the series stop on hitting the limit was invisible to it — the testbed script was fixed. The repeat was done the same day after moving Kimi to the max subscription.

| Arm | Solved | Calls | Equivalent, thousands | / long | Steps 1–5 | Steps 6–12 | Call context, thousands (step 1 → 12) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| long | 12/12 | 129 | 2431 | — | 375 | 2056 | 19 → 106 |
| fresh | 12/12 | 197 | 1937 | **0,80** | 567 (×1,51) | 1372 (**×0,67**) | 21 → 27 (no higher than 35) |
| long-mem | 12/12 | 143 | 3653 | 1,50 | 624 (×1,66) | 3030 (×1,47) | 23 → 155 |

No regressions in any arm. Results:

1. **A new session per request beats a long session as the chain grows.** The per-step cost of `fresh` does not depend on context (51–337 thousand, average call context 20–35 thousand), while for `long` it grows with context. `fresh` is cheaper per step from the sixth step onward and cheaper in total from the eighth. Over the second half of the chain it is 0.67 of the long session. The cost of re-familiarizing with the project is 1.5× more calls (197 vs. 129), but they are short.
2. **Memory in a long session without a context reset is harmful (×1.50).** Memory output (digest, cards, what was read) stays in the context: by step 12 the call context is 155 thousand vs. 106 thousand without memory, and every subsequent call costs more. Memory pays off only together with a context reset: a new session per task (handoff — the "Previous work" section) or early compaction (`zam init --compact auto`, and for Kimi Code — `max_input_size`).
3. **The projection onto a real session remains in effect.** The context of step 12 (106k) is three times smaller than the average of a real session (327k, layer 3a), so the gain on real work is expected to be greater than 0.67. The 0.15–0.35 estimate from the chain is neither refuted nor directly verified (a 25–40 step chain is needed). Limitations: one run per arm, the arms ran at different times of day (`api.kimi.ai` load), Kimi only.

For improvements: the cheapest option is to split work into sessions by task rather than growing a single one. In a long session, memory delivery should be made shorter (repeated reads — a reference saying "already delivered", M8.7 — reminders instead of repeated digests), and the agent should not be left without compression.

## 7. Sources

- S. Kapoor et al. "AI Agents That Matter" (2024): evaluating agents by cost alone, repeated runs due to randomness — https://arxiv.org/pdf/2407.01502.pdf
- "Token Reduction Is Not Cost Reduction" (2026): for code agents, report success and billed cost on a paired task — https://arxiv.org/pdf/2607.12161
- SWE-ContextBench (2026): reuse of experience by code agents — accuracy, time, cost — https://arxiv.org/html/2602.08316v3
- Cross-scenario evaluation of agent memory systems (2026): reporting accuracy, tokens, and latency together — https://arxiv.org/html/2606.04315v1
- «When More Runs Cannot Help: Fixed-Budget Stopping for Agent Evaluation» (NeurIPS 2026):
  stopping rules and what exactly the repeats measure — https://neurips.cc/virtual/2026/173022
- Experience of comparing with and without memory across 55 runs: on simple tasks, success does not distinguish the arms
  — https://dzone.com/articles/coding-agent-memory
