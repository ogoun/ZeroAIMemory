# Overview of similar projects: what is missing in ZeroAIMemory

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-28-similar-projects-review.md)

Date: 2026-10-28. State of ZeroAIMemory as of the review date — `0.0.5-m4` (branch `m4-agents`), milestone M4.5 "Working memory" approved (`docs/research/2026-10-27-memory-gaps-agent-view.md`, §4–§5).

## 1. Goal and method

**Goal.** Study seven projects in the same niche (agent memory, context savings, codebase map), find ideas that are absent from the specification (`docs/specs/2026-10-17-zeroaimemory-tz.md`) and the M4.5 plan, and sort them by plan: take into M4.5, defer (M5–M7, v2), or drop.

**Method.**
- Sources: README, documentation, and source code on GitHub (via web and the GitHub API, without cloning), plus the Claude Code hooks reference (to cross-check the capabilities the projects rely on).
- Claims were verified against the code wherever that settled the question: claude-mem hook handlers (`src/cli/handlers/*.ts`, `src/utils/redaction.ts`, `src/utils/tag-stripping.ts`), context-mode session snapshot and event extraction (`src/session/snapshot.ts`, `src/session/extract.ts`, `hooks/pretooluse.mjs`), rtk technical documentation (`docs/contributing/TECHNICAL.md`, `src/learn/README.md`), CCR and `learn` in headroom (`headroom/ccr/marker_resolution.py`, `headroom/learn/analyzer.py`), Understand-Anything skills (`skills/understand-chat`, `skills/understand-diff`), ponytail hooks (`hooks/ponytail-map.js`, `hooks/ponytail-subagent.js`), and `ARCHITECTURE.md` and `BENCHMARKS.md` in graphify.
- The text is marked as follows: **[code]** — verified against the source code; **[README]** — based on the project description only, the code was not cross-checked. Savings figures from READMEs are the authors' claims and were not independently reproduced.
- All seven repositories are available and non-empty.

**Baseline for comparison** (§18.2, M4 results): the brief→read protocol with an L2 read on first access costs 120.6 % of the tokens of the "naive" `mode=chunks` (4000), and a repeat through the cache costs 33.0 %. The M6 goal is to reduce consumption on a typical scenario by ≥ 30 % at the same completeness.

## 2. Projects

### 2.1. claude-mem (thedotmack/claude-mem)

**Purpose.** A persistent memory plugin for Claude Code (and about 10 other agents): it records what the agent did during a session on its own, compresses it with an LLM observer, and feeds an index of the past into new sessions. TypeScript/Bun, Apache-2.0, ~104k stars, version 15.3.0.

**Mechanisms.**
- **Hooks** [code, `plugin/hooks/hooks.json`]: `SessionStart` (starts the worker; context is provided on `startup|clear|compact`, and on `resume` **nothing is emitted** so as not to break the prompt cache), `UserPromptSubmit` (registers the session, the raw prompt is saved for FTS), `PostToolUse` and `PostToolUseFailure` with matcher `*` (asynchronous queueing: tool name, input, output), `PreToolUse` on `Read|Bash|Grep|Glob` (per-file context, see below), `Stop` (session summary), `SubagentStart` (timeline for subagents), `SubagentStop`, `SessionEnd`.
- **Observer.** The worker feeds events to an LLM through the queue (Sonnet by default via the Claude Agent SDK, with Gemini, OpenRouter, and OpenAI-compatible options available) — 5–30 s per observation, sequentially. The result is typed observations (bugfix, feature, refactor, discovery, decision, change) and `<summary>` summaries with `request, investigated, learned, completed, next_steps, files_read, files_modified, notes` fields. There can be several summaries per session ("checkpoints").
- **Storage.** SQLite (`~/.claude-mem/claude-mem.db`, FTS5) plus Chroma for vectors (installed via `uv`).
- **Context injection.** At startup, a `ID | Time | T | Title | Tokens` index table by day (by default 50 observations from the last 10 sessions), without full text, with a reference to search. Search has three layers: `search` (index, ~50–100 tokens per entry) → `timeline` (temporal neighbors) → `get_observations` (full text, ~500–1000), claimed to deliver "~10× savings".
- **Per-file context on `Read`** [code, `file-context.ts`]: before reading a file of ≥ 1500 bytes, the hook requests observations for that path (`/api/observations/by-file`, up to 40), discards them if the file changed after the last observation (`mtime ≥ newest observation`), keeps one per session, ranks them (+2 if the file was modified in the observation, +2 if the observation touched ≤ 3 files), and emits up to 15 timeline lines. A repeat happens only when a new observation appears. There is a "read gate": a full read of a file ≥ 32 KiB (except md/yaml/toml) is **prohibited** (`permissionDecision: deny`) and redirects to `smart_outline`/`smart_unfold` (tree-sitter).
- **Subagents** [code, `subagent-context.ts`]: on `SubagentStart` the same timeline is used, but not in forked threads (they already carry the parent's history). Known issue: N parallel subagents multiply the injection cost.
- **Privacy** [code]: `<private>…</private>`, `<system-reminder>`, `<persisted-output>`, and custom tags are stripped at a single capture point. Secret masking by patterns (AWS, GitHub PAT, OpenAI/Anthropic, Slack, JWT, PEM, Stripe, Google) is **disabled by default** (`CLAUDE_MEM_REDACT_ENABLED`). In the `observation.ts` handler, raw `tool_input/tool_response` go into the queue without masking. Compression goes to an external LLM — file contents and command output leave the machine.

**Difference from us.** In claude-mem, writes are implicit and performed by the LLM, while in our solution writes are explicit and performed by the agent (§2.2 non-goals, principle 2 "there is no LLM on the server"). We have things they don't: revisions, `certainty`, `supersedes/retract`, triggers without a network, summary cache invalidation, shared access. They have things we don't: per-file hints on **read**, injection into subagents, an index with token cost at startup, a checkpoint summary at `Stop`.

### 2.2. graphify (Graphify-Labs/graphify)

**Purpose.** `/graphify` skill and Python library: turns a codebase, documents, schemas, and PDFs into a knowledge graph (`graph.json`, `graph.html`, `GRAPH_REPORT.md`) that the agent queries instead of grep. Python, Apache-2.0/MIT, ~137k stars.

**Mechanisms.**
- The code uses tree-sitter (~40 languages), deterministically and without an LLM: calls, imports, inheritance across files. Documents, PDFs, and images go through a semantic LLM pass (`GRAPHIFY_BACKEND=none` or Ollama). Clustering uses Leiden/Louvain. "God nodes" (the most connected ones), `# NOTE:` comments, `# WHY:` comments, and links to ADR/RFCs are separate nodes linked to the code [README].
- Edges carry `EXTRACTED | INFERRED | AMBIGUOUS` confidence [code, `ARCHITECTURE.md`, `validate.py`].
- Consumption: `graphify query|path|explain` (subgraph by question, with "ambiguous"/"none" exit codes), MCP stdio, a Claude Code hook before search calls, and `Read/Glob` "nudges" toward the graph, with instructions in AGENTS.md. Incremental: extraction cache for changed files, `watch` with a 3 s delay, git hooks on commit/checkout.
- Evaluation: a custom benchmark (LOCOMO, LongMemEval-S, ERPNext) with a single LLM judge (kappa 0.81 with a second one). On code, key-fact coverage is 82.0 % versus 70.8 % for grep/read, but the sample is 6 questions at ~140k tokens per question. "−80 % tokens" refers to the paid Graphify Cloud and is not substantiated by the methodology.

**Difference from us.** The graphify graph is a **code** graph built by a parser. Our graph (§8.5) is a graph of **notes and entries** derived from links and explicit relationships. Graphify has no knowledge of "why" (decisions, pitfalls, their obsolescence), except for `WHY` comments.

### 2.3. Understand-Anything (Egonex-AI/Understand-Anything)

**Purpose.** A Claude Code plugin and others: builds an interactive knowledge graph of the codebase with "plain language" explanations, architecture layers, a domain, and learning tours. The goal is onboarding into a project. TypeScript, MIT, ~89k stars.

**Mechanisms.**
- Hybrid: tree-sitter (WASM) handles imports, definitions, calls, and file fingerprints for incremental updates. LLM agents `project-scanner`, `file-analyzer` (in parallel, up to 5 workers), `architecture-analyzer`, `tour-builder`, `graph-reviewer` produce summaries, tags, and layers. Agents write intermediate results to files (`.ua/intermediate/`) rather than into context [README, CLAUDE.md].
- The result is `.ua/knowledge-graph.json` (committed for the team), a React Flow dashboard, and an LLM-free viewer.
- **Querying the graph** [code, `skills/understand-chat/SKILL.md`]: the skill does not read the entire JSON — it greps `name/summary/tags`, then follows edges 1 step, then layers. The answer is based only on the subgraph.
- **Freshness** [code]: the graph's `project.gitCommitHash` is checked against `git rev-parse HEAD` and `git diff` by project files. A warning is issued on mismatch.
- **Change impact** [code, `understand-diff`]: changed files from git → nodes via `filePath` → neighbors 1 step → affected layers → risk assessment (complexity, cross-layer edges).

**Difference from us.** Same class as graphify: a code map, not memory of decisions. Useful techniques for us are the cheap freshness check via git commit and "diff impact" through file binding.

### 2.4. ponytail (DietrichGebert/ponytail)

**Purpose.** A prompt skill for "write less code": a decision ladder before writing code (is it needed at all → does it exist in the codebase → standard library → installed dependency → one line → minimal version), `shortcut:` annotations, and a debt register. MIT, ~178k stars. Not a memory system and not a context compressor.

**Mechanisms.**
- A single `skills/ponytail/SKILL.md` prompt with adapters for ~20 agents.
- `hooks/ponytail-map.js` [code]: regex extraction of top-level definitions from `git ls-files`, one line per folder `dir/: name1, name2, …`, common directories (util, lib, service) first, with a 2000-character budget. The goal is reusing existing code.
- `hooks/ponytail-subagent.js` [code]: a `SubagentStart` hook injects rules into subagents, with a `agent_type` regex filter and a 100 ms timeout, fail-open.
- A "band" in the Claude Code status line: cost, tokens, time, and tests per session, locally.
- Measurement [code, `benchmarks/README.md`]: an agent benchmark — 39 tasks, headless Claude Code sessions on real repositories, 5 runs, hidden checks. The arms are "no skill", the previous version and the current version, mixed together. The authors note honestly that on some tasks the skill increases the number of calls and the cost.

**Difference from us.** The overlap is only in methodology: injection into subagents and an **agent A/B benchmark** as a way to prove the benefit, which we do not have (our eval measures server-side search and response tokens, not the outcome of the agent's task).

### 2.5. rtk (rtk-ai/rtk)

**Purpose.** A Rust proxy for commands: a hook rewrites the agent's Bash command (`git status` → `rtk git status`), rtk executes it and compresses the output before the agent reads it. A single binary, 100+ commands. The CLI is Apache-2.0, the `rtk-engine` and `rtk-proxy` engines are BUSL-1.1. ~85k stars.

**Mechanisms** [code/tech docs].
- `PreToolUse` → `rtk rewrite "<cmd>"` → `updatedInput`. Compound commands are split by operators, and in a pipeline only the safe last stage is rewritten. On an error the command goes through as is. Built-in `Read/Grep/Glob` hooks are not caught.
- Filters: Rust modules per command (tests — failures only, git — compact, grep — grouped by files, logs — collapsing repeats with a counter) and declarative TOML (8 stages: ANSI, regex, line selection, truncation, head/tail…). Levels are built-in/global/project (with trust).
- **Raw output recovery**: on a non-zero exit code or truncation, the full output goes to `recall.db` (gzip, addressed by hash), and the output contains `[full output: rtk recall <hash>]`.
- Accounting: `tracking.db` (raw and compressed size, time, project. 90 days), `rtk gain` with history. Tokens — `байты/4`. The authors state directly that the percentages are reliable, the absolute numbers are not, and that savings on Bash output "get diluted" in the full session bill. Issue #1160: in `tracking.db` the full text of commands is a risk for secrets.
- **`rtk learn`** [code, `src/learn/README.md`]: parses Claude Code session JSONL, looks for pairs "command failed → the same base command passed", classifies the error with regexes, merges them into rules, writes `.claude/rules/cli-corrections.md`. `--min-confidence` thresholds, `--min-occurrences`. No LLM.

**Difference from us.** rtk saves tokens of **tool output**, we save **memory** tokens. It does not store knowledge. It is compatible with us: our `pre-tool` only reads `tool_input.command` and rewrites nothing. With parallel hooks, `command_regex` sees the original command.

### 2.6. headroom (headroomlabs-ai/headroom)

**Purpose.** A context compression layer at the boundary with the model API: a `compress(messages)` library, a proxy, an agent wrapper (`headroom wrap claude`), MCP. Python + Rust + TS SDK, Apache-2.0, ~78k stars. The telemetry beacon is enabled by default.

**Mechanisms.**
- Pipeline CacheAligner → ContentRouter → compressors: SmartCrusher for JSON (preserves errors, outliers, and boundaries based on the statistics of field spread), an AST compressor for code, and the Kompress-v2 model for text [README].
- **Prompt cache accounting**: only the "live zone" is compressed (fresh tool output and the last turn), the early prefix stays byte-for-byte identical. Metric `headroom_cache_bust_total` (how many times compression broke the cache) [`docs/metrics-technical-guide.md`].
- **Reversibility (CCR)** [code]: instead of the cut content there is a `<<ccr:HASH,KIND,SIZE>>` marker, the original is in a local store with eviction, and the model retrieves it with the `headroom_retrieve` tool.
- Measurement: saved tokens and dollars broken down by source, "loss signals" reported separately from savings. Output token savings are counterfactual, with a confidence interval and an optional **10 % control group** (holdout) for a measured value [README].
- **`headroom learn`** [code, `analyzer.py`]: session scanner → digest (up to 80k tokens) → LLM → rules for CLAUDE.md/AGENTS.md (confidence 0.9) and MEMORY.md (0.7) by category: repetition loops, environment rules, facts about files, user preferences, recurring failures. Requirement: "≥ 2 cases or an explicit user instruction". The entry is a managed block between markers.

**Difference from us.** It works at a different boundary (the request to the model) and with losses. For us the valuable parts are not the compressors but the accounting methodology (holdout, cache-bust, savings breakdown) and the idea of "learning from failed sessions" — but without an LLM on the server.

### 2.7. context-mode (mksglu/context-mode)

**Purpose.** An MCP server and a set of hooks that solve two problems: large tool output does not enter the context (execution happens in a sandbox, and only stdout or the matched fragments reach the context), and working state survives context compaction. TypeScript, **Elastic License 2.0**, ~33k stars.

**Mechanisms.**
- Tools `ctx_execute`, `ctx_batch_execute`, `ctx_execute_file`, `ctx_index`, `ctx_search`, `ctx_fetch_and_index`. Output larger than 5 KB from `intent` is indexed, and only the matching sections are returned in the response. FTS5 (BM25, Porter, trigrams) + RRF, plus typo correction via Levenshtein distance [README].
- `PreToolUse` [code]: routes `curl/wget`, `WebFetch`, and large `Read` into the sandbox (rejects or redirects with a reason). MCP tools are not offered to subagents.
- **Session event journal** [code, `extract.ts`]: deterministically extracts ~20 categories with priority 1–5 based on tool names and regex: files (read/edit), rules (CLAUDE.md reads), `cd`, errors, git and commits, tasks (`TodoWrite/TaskCreate/TaskUpdate`), plan, environment, detected limitations ("not supported", "permission denied"), subagents and their findings, user decisions (`AskUserQuestion`), goal, blockers and their resolution, **"error → fix"** (a successful retry of the same tool), **"loop"** (≥ 3 identical calls in a row), and cost.
- **Recovery after compact** [code, `snapshot.ts`]: on `PreCompact` it produces an XML `<session_resume>` with `how_to_search, session_goal, files, errors, decisions, rules, git, task_state, environment, subagents, …, recent_user_messages` sections (the last 3 messages up to 400 characters), and each section contains a ready-made `ctx_search(queries: […])` call for details. On `SessionStart` after compaction it produces a "Session Guide". The stated "priority budget of ~2 KB" does not actually work in the code: `priority` is not read and `maxBytes` is ignored. Task matching by position is fragile.
- **Privacy** [code]: masking is applied only by key name in MCP input and `export NAME=***`. Error output, tasks, and MCP responses are stored as-is, so secrets can end up in SQLite. "Nothing leaves the machine" sits alongside a cloud Insight dashboard about which nothing is said regarding what it receives.
- The "98 %" savings (315 KB → 5.4 KB) is based on scenarios, and the methodology is not disclosed in the README.

**Difference from us.** The context-mode memory is ephemeral and session-scoped (deleted without `--continue`), with no revisions, confidence scores, or shared access. What is valuable for us is the deterministic event journal as raw material for the recovery package and handoff, and the pattern of putting "not text in the snapshot, but a ready-made request for details."

## 3. Summary table

"We have it" labels: yes / partial / no / M4.5 (agreed) / M5–M7. Cost is an estimate of effort for our codebase (small ≈ one task, medium ≈ 2–3 tasks, high — a phase).

| # | Idea | Who has it | We have it | Value | Cost | Recommendation and rationale |
|---|---|---|---|---|---|---|
| 1 | Memory injection into subagents on `SubagentStart` (not into forked threads; filtered by `agent_type`) | claude-mem [code], ponytail [code] | M4.5 (research §5 item 3) with the note ⚠️ "subagents in Claude Code have no `SessionStart`" | High: subagents currently start without memory | Small: a new `zam hook subagent-start` entry point + `/recall(brief)` | **Take into M4.5.** The Claude Code hooks reference documents `SubagentStart` with `additionalContext` and the `agent_id`, `agent_type` fields — ⚠️ this is removed for Claude Code in research §5, not only for Codex. A dedicated small budget (300–500 tokens) and a `[hooks] subagent_start` toggle are mandatory: in claude-mem the injection multiplies by the number of subagents (issue). |
| 2 | Deterministic session event journal (file edits, errors, "error → fix", git commits, tasks, questions to the user) | context-mode [code], claude-mem (via LLM) | No (only the `edits-<session>` edit marker and `shown-*.json` exist) | high: raw material for items 3, 4, 9 and for handoff (§2.1 research) | medium: a local journal in `.zeroaimemory/cache/` from `post-tool` for all tools, without sending text to the server | **Take into M4.5** as the basis of the recovery package. Store only metadata (path, tool, exit code, normalized error §10.3, commit title), without file contents or output — otherwise the anti-goal §2.3 (secrets in logs) is violated. This is not "automatic memory write" (§2.2): the journal is local and ephemeral, and only what the agent wrote explicitly ends up in memory |
| 3 | Recovery package after compact: goal, open tasks, changed files, unresolved errors, the latest user messages + ready-made queries for details | context-mode [code], claude-mem (`summary` on `Stop`) | M4.5 (research §5 item 1: tasks with `next_step`, human answers, decisions) | critical (as in research §2.1) | small, on top of item 2 | **Take into M4.5**, extending the plan: add to the tasks and human answers a section "this session before compaction" from the journal in item 2, and reference lines of the form `memory_read n:…`/`memory_search "…"` instead of text (the `how_to_search` technique). Take into account that `PreCompact` in Claude Code does not accept `additionalContext` — collect the snapshot on `PreCompact`, emit it on `SessionStart(source=compact)` |
| 4 | Do not duplicate the full digest on `resume` (the context is restored from the transcript) | claude-mem [code: context only on startup/clear/compact] | no: a digest on any `source` (§10.3, task 10 — `source` is written in DEBUG) | medium: −up to 1500 tokens on every resumption | small | **Take into M4.5** together with item 3: `resume` — only changes since the last display (new entries, human answers), `compact` — the package from item 3, `startup/clear` — as it is now |
| 5 | File-based hints on **read** (`Read`), not only on edit. Discard outdated ones by `mtime`/hash. Rank entries where the file changed | claude-mem [code, `file-context.ts`] | partially: `pre-tool` — matcher `Write\|Edit\|Bash`, `file_glob` (§10.3). Binding to files and staleness — M4.5 (research §2.4) | high: knowledge about the file is needed before editing — when the agent reads it | small: extend the matcher to `Read` (locally, without network, as it is now) | **Take into M4.5** as part of §2.4. Show once per session (`shown-*`), only entries with an explicit binding to a path or `file_glob`. No "read gate" (see section 5) |
| 6 | Freshness of code knowledge via git: entries store the commit/file hash at the time of verification, checked against `HEAD`/`git diff` | Understand-Anything [code], claude-mem (by `mtime`) | M4.5 (research §2.4 — "automatic staleness") | high | small–medium | **Take into M4.5** as a way to implement §2.4: `verified_at_commit` field + file content hash (not `mtime` — it changes on checkout), check in `session-start`/`pre-tool` locally. The result is a "possibly outdated" flag, not deletion (G6) |
| 7 | "Diff impact": for changed files (`git diff --name-only`), surface linked traps and solutions | Understand-Anything [code, `understand-diff`] | none | medium: "what can I break" before commit/review | small, on top of items 5–6 | **Later (M6)** or as part of `checkpoint` in M4.5 if time remains: match `file_glob` triggers against changed files locally, without network |
| 8 | Index at startup instead of text: a line "id · type · title · ~N tok", expand by id | claude-mem [hook documentation] | partially: brief cards with `~N tok` in search exist. The `session_start` digest is produced by L1 rules (up to 200 tokens each) | high for the M6 goal: the digest is the largest ongoing cost item | small | **Take into M6**: measure the "index + expansion" variant against the current digest on `eval/scenarios.toml` and a set of hints. Keep rules with `axiom` as text (they must be followed, not searched for) |
| 9 | "Error → fix" pairs and repetition loops (≥ 3 identical failures) → insight candidate with `error_regex` | rtk learn [code, no LLM], context-mode [code], headroom learn (LLM) | none. Rules candidates — M4.5/M6 (research §2.7, §3: M6) | high: directly feeds our CRLF scenario (`error_regex`) | medium | **Take: detector in M4.5 (on the journal from item 2), write via agent.** On `checkpoint` the hook shows "error X was fixed in this session by command Y — record a gotcha with `error_regex`" (one reminder, as now). The server generates nothing (principle 2). `proposed` drafts — per §10.6 |
| 10 | Track actual memory tokens in a session (hooks + MCP), report "how much memory the session consumed and how many entries were useful" | rtk gain, headroom savings, context-mode `ctx_stats`, ponytail band | partially: `~N tok` in responses, `usage(recall_shown)`, `--tokens` eval on scenarios | high: without this the M6 goal can only be measured on synthetic data | small: sum `tokens` of responses by `session_id` on the server | **Take into M6** (start collecting in M4.5 — it's cheap): `GET /sessions/{id}` → `tokens_served` by sources (`session_start/prompt/post_tool/search/read/cache`). State honestly, as rtk does, that this is a share of all session tokens, not a billing saving |
| 11 | Control group (holdout): share of sessions without hints, comparison of outcomes | headroom [README] | none (there is an explicit `feedback` evaluation, §10.5) | High: the only way to measure the benefit of hints outside eval. | Small in code, long-running. | **Later (M6)**: option `hooks.holdout = 0.1` — a session randomly receives a "silent" mode, the outcome is compared by `feedback`, error count, and retries (item 9). Risk: the owner loses hints in 10 % of sessions — enable only explicitly. |
| 12 | Agentic A/B benchmark: headless agent sessions on real tasks with and without memory, multiple runs, hidden checks. | ponytail [code, `benchmarks/`], graphify (QA with a judge). | No: eval measures retrieval, hints, and server response tokens, not the task outcome. | High: the M6 criterion "at the same answer completeness" is currently verified only on retrieval. | High (run tokens, testbed). | **Include in M6**, with a small set: 10–15 tasks on a test solution (CRLF and similar with a known pitfall) × 3 runs, arms "without zam / hooks / hooks + MCP", metrics — success, session tokens from the transcript, time. Account for the ponytail lesson: memory can increase the number of calls. |
| 13 | Strip service tags on write (`<system-reminder>`, `<private>`, own hints `ZeroAIMemory:`). | claude-mem [code, `tag-stripping.ts`] | none | Medium: protection against recursion (hint → written to memory → hint again) and against leaking system instructions. | small | **Include in M4.5** (hygiene, research §2.8): the server strips paired `<system-reminder>`, `<private>`, and hint lines `ZeroAIMemory: … — i:<id>` when writing a note/insight, with a warning in the response. |
| 14 | Pattern-based secret detection on write (AWS, GitHub PAT, `sk-…`, JWT, PEM…) with a "put it in Vault" suggestion. | claude-mem [code, `redaction.ts`] | Partially: `mask_text` in the digest (§7.6), Vault. | High: anti-goal §2.3. | small | **Include in M4.5**: on note/insight write — `warnings: ["possible secret: <type>"]` warning (no silent masking: G6 "nothing is silently lost"), verify the pattern set against `mask_text`. |
| 15 | Compress command output (rewriting Bash via `updatedInput`, per-command filters, raw output by hash). | rtk [code], context-mode (sandbox). | none | High for the agent's overall token count, but outside the purpose of memory. | High (100+ filters), rtk engine license — BUSL. | **Do not include in zam.** Recommend co-use: rtk is installed alongside, our `pre-tool` does not modify the command. Verify compatibility in M6: `error_regex` must trigger on compressed rtk error output (rtk preserves errors but may truncate the trace). |
| 16 | Replace tool output in `PostToolUse` (`updatedToolOutput`). | headroom-like schemes, capability of Claude Code. | none | Low for us. | small | **Do not adopt.** Substituting what the agent sees risks false conclusions (the Claude Code documentation warns about this too); hints already go through `additionalContext` |
| 17 | Reversible compression: a marker in the context, full text by hash | headroom CCR [code], rtk recall [tech doc] | Yes, in terms of meaning: brief cards → `memory_read` by id, `max_tokens` with "…N more tokens", `if_rev` | — | — | **Already exists** for memory; for tool output — not our task (item 15) |
| 18 | Third search layer, "timeline": entry neighbors by time/session | claude-mem [documentation] | Partially: `expand=graph` graph, journals by time | medium | small | **Later (M6–M7)**, if eval shows the benefit: `GET /entries/{id}/timeline` by `session_id` and time |
| 19 | Codebase graph built with a parser (tree-sitter), clusters, "god nodes", architecture report | graphify, Understand-Anything | No: our graph is by notes (§8.5) | Medium: useful, but it's a different product | High: grammars for ~40 languages, incremental processing, and the anti-goal of "external Python" in graphify | **Do not build.** Later (M7/v2) — **import** ready-made `graph.json`/`GRAPH_REPORT.md` as attachments or solution nodes, and link entries to symbols; the knowledge of "why" stays ours. The alternative is cheaper — item 20 |
| 20 | Map of existing definitions (folder → names) within a 2000-character budget | ponytail-map [code] | none | Low–medium | small | **Do not include in the core**: this is a property of the agent/skill, not of memory; if desired — a solution note that the agent updates itself |
| 21 | Confidence of `EXTRACTED / INFERRED / AMBIGUOUS` edges | graphify [code] | Partially: `origin` edges (`wikilink/frontmatter/explicit/system`), `certainty` on entries | Low | small | **Later (M7)**: `certainty` on explicit agent edges, if "guessed" links appear |
| 22 | Nudging toward memory before `Grep/Glob` | graphify [README] | No (there is a `prompt` hook) | Low | small | **Do not adopt**: noise and context bloat (anti-goal §2.3). The `prompt` hook already covers the request topic. |
| 23 | "Read gateway": prohibit full reads of large files and redirect to outline. | claude-mem [code] | none | Low for us. | Medium (tree-sitter) | **Do not adopt**: memory must not block the agent (fail-open, §10.3). |
| 24 | LLM observer: automatic observations and summaries from all tool calls. | claude-mem, headroom learn | No — deliberately (§2.2, principle 2). | Disputed | High + external LLM | **Do not adopt** (section 5) |
| 25 | Account for prompt cache on injection (stable prefix, "cache broken" metric). | headroom [README, metrics] | Implicitly: digest once at startup. | Medium for M6 | small | **Later (M6)**: when choosing the digest format, keep it deterministic for the same data (ordering, no generation time in the text) — then a restart does not break the prefix cache. |
| 26 | Trigrams and typo correction in FTS (identifiers, error names). | context-mode [README] | No: FTS5 + dense + sparse + RRF. | Low–medium | medium | **Later (M6)**, only based on eval: check on `post_tool` (error codes, function names), where dense is weak. |

## 4. Top-5 recommendations and place in the plan

1. **Memory injection into subagents on `SubagentStart`** (claude-mem, ponytail) → **M4.5**, research §5 items 2–3: the `zam hook subagent-start` hook emits a `/recall(brief)` package (rules, pitfalls, and task decisions) with a small separate budget and a kill switch. Pass through forked streams. Resolves ⚠️ research §5 item 3: the event and `additionalContext` are documented in Claude Code.
2. **Deterministic session event journal and recovery package after compact** (context-mode, claude-mem) → **M4.5**, research §5 item 1 and §2.1: a local metadata journal (files, errors, "error → fix", commits, questions to the user), a snapshot on `PreCompact`, emission on `SessionStart(compact)` with reference requests instead of text. On `resume` — only changes.
3. **File knowledge on read and freshness via git** (claude-mem `file-context`, Understand-Anything) → **M4.5**, research §2.4: `pre-tool` on `Read`, entries with `verified_at_commit` and file hash, "possibly outdated" marker. "Diff impact" follows later (M6).
4. **Measuring memory benefit at task end** (ponytail benchmarks, headroom holdout, rtk gain) → **M6**, criterion §19: account for tokens emitted by memory per session (start collecting in M4.5), a small agent A/B benchmark with and without memory, then an optional hint control group.
5. **Insight candidates from "error → fix" pairs and retry loops** (rtk learn, context-mode, headroom learn) → **M4.5** detector on the journal from item 2, write — via the agent with a `checkpoint` reminder (with `error_regex`), drafts — §10.6; Rules candidates — research §2.7.

Additionally, at low cost in M4.5 (hygiene, research §2.8): stripping service tags and warning about secrets on write (items 13–14 of the table); in M6 — a digest index with token cost (item 8) as the main lever for reducing steady-state consumption.

**What this delivers for the M6 goal.** Our measurement (120.6 % on first access) shows that reading L2 in full is expensive, not the search. Projects converge on one technique: put an index with cost into context, full text only by id and only the needed part. We already have all the mechanisms for this (`tier`, `section`, `max_tokens`, `seen`, cache); M6 is about choosing defaults (L1/section instead of L2 on first read, digest index) and validating completeness with an agent benchmark (item 4), not new subsystems.

## 5. What we deliberately do not adopt

- **LLM observer and automatic memory writes** (claude-mem, headroom learn). Contradicts §2.2 and principle 2; sends file contents and command output to an external LLM; in claude-mem secret masking is off by default, raw tool inputs/outputs end up in the queue; writes without review and without `certainty` create noise that is later served as knowledge. Our path is deterministic detectors (items 2, 9 of the table) and explicit agent writes with a reminder.
- **Tool output compression and a model API proxy** (rtk, headroom, context-mode sandbox). A different boundary and a different product; conflicts with simplicity and self-sufficiency; the rtk engine is BUSL-1.1, context-mode is ELv2 (do not borrow code). Compatibility with rtk — verify in M6.
- **Tool output substitution (`updatedToolOutput`) and a "read gateway"** (blocking full `Read`): interference with agent operation, risk of false conclusions, violation of fail-open.
- **Nudging before every `Grep/Glob`**: noise, context bloat (anti-goal §2.3).
- **A custom code graph builder** (graphify, Understand-Anything): high cost at medium value; later — import their result rather than reimplement.
- **Cloud sync, telemetry by default, hosted dashboards** (claude-mem cmem.ai, headroom beacon, context-mode Insight): contradict locality and self-sufficiency.
- **Storing raw command text and prompts in journals** (rtk `tracking.db`, issue #1160; claude-mem stores the raw prompt for FTS): our session journal holds only metadata and normalized errors, as already decided for `hooks.log` (§10.3).

**Risks of what we are adopting.** Injection into subagents multiplies consumption by their count (item 1 — small budget and a kill switch); the event journal may accumulate sensitive paths and error fragments (local only, permissions 0600 like the hook cache, 7-day retention like `shown-*`); hints on `Read` increase display frequency — measure `silence_rate` and "noisy entries" (§10.5); everything that relies on `SubagentStart`, `PreCompact` and stdin fields is tied to specific agent contracts — verify separately for Codex, keep an adapter (`--agent codex`), as in §10.3.

## 5a. Owner's decision (2026-10-28)

- Items 1, 2, 3, 5 of the top 5 — into M4.5; item 4 — into M6 (`2026-10-27-memory-gaps-agent-view.md` §4, supplement).
- **Code map builder — our own, built-in** (instead of "do not adopt / import the result"): the product is self-sufficient, no third-party projects as dependencies or external processes; code with a compatible license may be borrowed and fully integrated (ported to Rust); minimal dependencies. Phase — to be planned (proposal: M5).
- **Agent independence:** `SubagentStart`/`PreCompact` — Claude Code adapters to a shared core; for Codex and other agents — their own events where available, otherwise MCP and an instruction block.

## 6. Sources

Projects:
- claude-mem — https://github.com/thedotmack/claude-mem; hooks — https://raw.githubusercontent.com/thedotmack/claude-mem/main/plugin/hooks/hooks.json; handlers — `src/cli/handlers/file-context.ts`, `observation.ts`, `subagent-context.ts`; `src/utils/redaction.ts`, `src/utils/tag-stripping.ts`; hook documentation — https://docs.claude-mem.ai/hooks-architecture.md; settings — https://docs.claude-mem.ai/configuration
- graphify — https://github.com/Graphify-Labs/graphify; https://raw.githubusercontent.com/Graphify-Labs/graphify/v8/ARCHITECTURE.md;
  https://raw.githubusercontent.com/Graphify-Labs/graphify/v8/BENCHMARKS.md
- Understand-Anything — https://github.com/Egonex-AI/Understand-Anything; `CLAUDE.md`;
  `understand-anything-plugin/skills/understand-chat/SKILL.md`, `understand-diff/SKILL.md`
- ponytail — https://github.com/DietrichGebert/ponytail; `hooks/ponytail-map.js`,
  `hooks/ponytail-subagent.js`, `benchmarks/README.md`
- rtk — https://github.com/rtk-ai/rtk; https://raw.githubusercontent.com/rtk-ai/rtk/develop/docs/contributing/TECHNICAL.md;
  `src/learn/README.md`; issue about `tracking.db` — https://www.goodfirstissue.org/rtk-ai/rtk/issues/1160
- headroom — https://github.com/headroomlabs-ai/headroom; `docs/metrics-technical-guide.md`;
  `docs/context-mode-integration-analysis.md`; `headroom/ccr/marker_resolution.py`;
  `headroom/learn/analyzer.py`
- context-mode — https://github.com/mksglu/context-mode; `src/session/snapshot.ts`,
  `src/session/extract.ts`, `hooks/pretooluse.mjs`

Claude Code hooks reference (`SubagentStart` + `additionalContext`, `agent_id/agent_type`; `PostToolUse.updatedToolOutput`; `PreToolUse.updatedInput`; `PreCompact` — `decision` only; `source` values at `SessionStart`) — https://code.claude.com/docs/en/hooks

Internal documents: `docs/specs/2026-10-17-zeroaimemory-tz.md` (§2, §4.1, §8.5, §9.3–9.4, §10,
§18.2, §19), `docs/research/2026-10-27-memory-gaps-agent-view.md` (§2–§5),
`docs/research/2026-10-26-agent-hooks-contract.md`, `CHANGELOG.md` [0.0.5-m4].
