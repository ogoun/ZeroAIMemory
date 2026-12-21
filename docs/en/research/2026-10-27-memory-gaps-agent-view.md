# What memory lacks for live operation: the agent's perspective

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-10-27-memory-gaps-agent-view.md)

Date: 2026-10-27. Occasion — the owner's proposal to add a domain glossary. This document is a proposal for the owner's decision. Nothing has been added to the specification or the plan.

The basis is direct experience from this development: through M3–M4 I manually maintained a task ledger, a "questions for the owner" list, a journal of owner decisions, a test environment note, and environment rules (`. scripts/dev-env.ps1`, `CARGO_TARGET_DIR`), and after every context compression I had to reconstruct state from these files. All of this is what memory itself should have held.

## 1. Domain glossary — the owner's proposal

**Why this matters.** Project terminology is scattered across notes. The agent guesses meanings from context and uses different words for the same concept. A search for one word then misses entries that use another. In this project, “решение”, solution, “проект” and “пространство решения” refer to the same concept. “выжимка” means summary or cache entry, and “перенарезка” means rechunking.

**Format — a built-in journal `glossary`** (alongside Changelog, Releases, Insights), not a notes folder. Structure, deduplication by term, and replacement history are needed.

```jsonc
{
  "kind": "term",
  "term": "Выжимка",                       // каноническое имя, уникально в пространстве (без учёта регистра)
  "aliases": ["summary", "cache entry", "выжимка кэша"],   // синонимы, сокращения, другие языки
  "definition": "Ответ агента, собранный из нескольких источников и сохранённый в кэш (§9.4).",  // ≤ 1–2 фразы = L0
  "body": "markdown: подробности, примеры, границы понятия",
  "not_to_confuse": ["Сводка L1"],        // похожие, но другие понятия
  "code": ["answer_cache", "CacheHit"],    // как термин назван в коде, таблицах, API
  "related": ["term:<id>", "node:<id>"],
  "certainty": "axiom | theorem | hypothesis",  // термин от владельца — axiom
  "area": "…", "scope": "solution | global"     // global — словарь пользователя в Knowledge
}
```

**What the glossary provides mechanically, not just as a reference:**
1. **Search query expansion.** Include aliases in the full-text search query at a lower weight than the original term. Searching for “summary” then finds entries containing “выжимка” and vice versa. This gives the largest gain in recall at no cost to the agent.
2. **Prompt hint.** A term or its alias in the user prompt → one definition line in `/recall(prompt)` (like the `keyword` trigger, once per session).
3. **Startup digest.** A line "Glossary: N terms — `zam glossary`". The definitions themselves appear only on request or on a match, so as not to consume the 1500-token budget.
4. **Entry consistency.** When writing a note or insight, the server returns `warnings: ["term: «cache entry» → «Выжимка»"]` if an alias was used instead of the canonical name (soft, no rejection). The agent corrects the text or ignores it.
5. **Links.** `[[Выжимка]]` in Markdown resolves to a term. In WebUI — a popup definition.
6. **For humans** — a "Glossary" page in WebUI: alphabetical list, search, editing.

Tools: `memory_glossary` (MCP: list/get/upsert), `zam glossary [term]`, one line in the instructions section ("new project concept — add to the glossary; use canonical terms"). Estimate: medium (journal modeled on insights + FTS expansion + write warnings).

## 2. What else I need as an agent (in order of usefulness)

### 2.1. Work state and handoff between sessions — critical
**Problem.** Memory stores knowledge but not "where I left off." After context compression or in a new session the agent does not know the current task, the plan, what is done, or what is blocked. I solved this with a ledger file — its structure is the requirement. **Proposal.** A journal `worklog` for decisions: `task` entries with `open | in_progress | blocked | done | dropped` statuses, fields `plan`, `next_step`, `blocked_by`, `owner` (agent or human), `links` for notes and commits. The startup digest shows unclosed items (`in_progress`, `blocked`) as the first lines. `checkpoint` before stopping prompts to update `next_step`. Tool `memory_task`. **Cost of the absence error:** repeating completed work — the same "agent forgets what has been done" (problem 1 of the specification), but at the task level.

### 2.2. Open questions for the human and their answers — critical
**Problem.** I kept 26 M3 questions manually in the stage journal, and the owner's answers were there too. The agent needs to: accumulate questions without interrupting the human. Not ask already-answered questions. See an answer as a decision with the human's authority. **Proposal.** A `question` entry (in the same `worklog` or separate): `question`, `options`, `recommendation`, `status: open | answered | obsolete`, `answer` (filled in by the human in WebUI — a "Questions" page with a one-click answer by option), `answered_by`. The human's answer automatically becomes an insight `decision` with `certainty: axiom` and a link to the question. Digest: "Owner answers from the previous session: …" — shown once.

### 2.3. Decisions with rationale (ADR) — high
`decision` exists in insights but without structure: no alternatives, no decision-maker, no consequences. In this project dozens of "owner decision 2026-10-26" entries live in the specification text. **Proposal.** `data.decision {context, options[], chosen, rationale, consequences, decided_by: human|agent, revisit_if}`. A "human decisions" filter. When the agent attempts to record a contradicting decision (vector proximity to `decision`-axiom) — a warning with a reference.

### 2.4. Linking knowledge to code files and automatic staleness — high
**Problem.** A note on "how `init.rs` works" silently goes stale after a file edit. `file_glob` triggers are set manually and only for insights. **Proposal.**
- For notes and entries — `refs.files` (path in the solution, optionally the git hash of the content at the time of the write).
- `pre-tool` hook: file edit → locally finds entries referencing that path and shows them (like `file_glob`, but without manual setup) — "before editing init.rs: 2 entries."
- After Write/Edit, `post-tool` reports the file hash to the server (without content). An entry whose `refs.files` hash has diverged gets `stale: source_changed` — the same mechanism as the digest cache (§9.4), visible in results as "possibly outdated."
- Reverse query: "what does memory know about this file" — `zam links file:<path>`.

### 2.5. Environment and infrastructure — high
Hosts, environments, ports, accounts (linked to Vault), developer machines, tool versions. Currently these are free-form notes (I created a note about an environment outside the project memory myself). **Proposal.** An "Environment" template (folder with a template) in each solution and in Knowledge. Entry template: purpose, address, access (`vault:<id>`), constraints ("2 GB RAM, do not measure timings"), who issued it, date. Secrets — only as links to Vault.

### 2.6. Verified commands (runbook) — medium
How to build, test, deploy, with a confirmed date and `certainty: theorem` (evidence — "run, exit code 0"). Every session I rediscover `. scripts/dev-env.ps1`, the workaround for "busy" exe files via `CARGO_TARGET_DIR`, and the duration of a full run. **Proposal.** A "Commands" template plus a `verified_at` field on notes. The startup digest includes L0 "Commands" notes for the solution. Staleness — by `refs.files` (2.4) or by expiration date.

### 2.7. Agent-suggested Rules candidates (drafts pending confirmation) — medium
Rules are written by a human. The agent notices persistent preferences ("reply in Russian", "no Docker") and currently can only record an insight. In the specification this is v2 (§10.6). **Proposal:** move the narrow scope to the nearest phase — `rule_proposal` from the agent, a "Suggestions" page in WebUI, accept → rule added to Rules (axiom), reject → do not suggest again.

### 2.8. Memory hygiene — medium
Over time memory accumulates clutter: duplicate notes, entries with `useless` > `useful`, long-unread entries, `stale` without review, `hypothesis` unverified for longer than N days. **Proposal.** A "For review" queue in WebUI and `zam review` for the agent (on user request: "clean up memory"), report without automatic actions.

### 2.9. Importing existing project documents — medium
When connecting to a live project, the repository already contains README, docs/, ADR. The agent should "read the project" once: `zam import <dir> --into <path>` (Markdown — immediately, DOCX/PDF — with M5), with `refs.files` to source files (2.4), so that a note goes stale together with the file.

### 2.10. Minor items noticed in practice
- Absolute dates: the server normalizes "yesterday", "last week" in agent entries — not allowed, only in instructions. However, results should display the entry age ("3 days ago") next to the date.
- `zam read` via link from results — fixed today (B2): links from results must be readable without transformations everywhere (CLI, MCP, WebUI).
- `zam mcp` response ordering — described. The agent performs dependent operations sequentially.

## 3. Priority recommendation

| # | What | Value | Scope | Proposed phase |
|---|---|---|---|---|
| 1 | Domain glossary (1) | high | medium | New phase M4.5 "Working memory" or the start of M6 |
| 2 | Work state / handoff (2.1) | critical | medium | M4.5 |
| 3 | Questions to the human (2.2) | critical | small–medium | M4.5 |
| 4 | File binding and staleness (2.4) | high | medium | M4.5 or M6 |
| 5 | ADR decisions (2.3) | high | small | M4.5 |
| 6 | Environment and commands (2.5, 2.6) | high | small (templates + `verified_at`) | M4.5 |
| 7 | Rules candidates (2.7) | medium | medium | M6 |
| 8 | Hygiene (2.8) | medium | medium | M7 |
| 9 | Document import (2.9) | medium | medium | M5 (together with documents) |

Items 1–6 together are what I, as an agent, would otherwise keep maintaining as parallel files alongside memory. I suggest separating them into a dedicated phase between M4 and M5 and running them through the same process (plan → tasks → review), without expanding the current M4, since its acceptance is close.

## 4. Owner decision (2026-10-27)

Phase **M4.5 "Working memory"** between M4 and M5 — approved. It includes:

| # | Item | Owner decision |
|---|---|---|
| 0 | Domain glossary (§1) | owner-initiated — yes |
| 1 | Work state / handoff (§2.1) | yes |
| 2 | Questions for the human (§2.2) | Yes, **from both sides**: the answer in the WebUI and the answer in the dialogue with the agent go to the same place. If the agent asked in the chat and the human answered — the agent records the question and answer itself (`answered_by: human`, channel `chat`), and the answer becomes `decision`/`axiom` just as it does from the WebUI |
| 3 | ADR decisions (§2.3) | yes |
| 4 | File binding and staleness (§2.4) | yes |
| 5 | Environment (§2.5) | **Lives in the Vault**: hosts, environments, access details — Vault entries of new types (see below). Verified commands (§2.6) — notes with `verified_at` **[controller interpretation; clarify with the owner]** |
| 6 | Rules candidates, hygiene, import (§2.7–2.9) | Yes (in phases — §3) |

**Environment in the Vault — what this means for the project.** Currently the Vault stores secrets and is not indexed (anti-goal §2.3: secrets do not enter the index or search results). An environment entry contains both non-secret data (purpose, address, constraints — "2 GB RAM, do not measure timings") and secret data (password). Proposal: for types `host`/`environment` — non-secret fields (`name, purpose, address, limits, notes`) are visible to the agent in the list and in the digest and are searchable via Vault FTS, while the value (`secret`) is accessible only through disclosure with audit, as it is now. The Vault vector index remains untouched.

**Addendum (owner decision 2026-10-28, based on the `2026-10-28-similar-projects-review.md` overview).** Items 1, 2, 3, and 5 of the top-5 overview are added in M4.5, and item 4 in M6:

| # | Item | Stage |
|---|---|---|
| 7 | Memory for subagents: at subagent startup — a `/recall(brief)` package with a small separate budget and a toggle | M4.5 |
| 8 | Deterministic local session event journal (metadata only) and a recovery package after compact based on it | M4.5 (specifies §5 item 1) |
| 9 | Knowledge about a file when it is read, and freshness via git (`verified_at_commit` + file hash) | M4.5 (together with §2.4) |
| 10 | Insight candidates from "error → fix" pairs and repetition loops. Recorded by the agent upon reminder | M4.5 |
| 11 | Memory benefit by task outcome: accounting of issued tokens, agent A/B "with memory / without" | M6 (accounting collection starts from M4.5) |

**Agent-independence principle.** Memory is for any agents, not only for Claude Code. Each capability is built in the core (REST/MCP/CLI: `/recall(brief)`, session journal, recovery package) identically for all. Events specific to a particular agent (`SubagentStart`, `PreCompact`, their analogs in Codex) are only thin adapters that call the core. Where an agent lacks the required event — the same function is available through MCP and an instruction block (the agent calls it itself), with a weaker guarantee of triggering.

**Code map — built-in (owner decision 2026-10-28).** The product is a "self-contained thing": a code map/graph builder is not connected as a third-party project or process. Borrowing code from projects with a compatible license is acceptable (graphify — MIT/Apache-2.0, Understand-Anything — MIT) with full porting into own code (Rust). The fewer dependencies, the better. The phase is set during planning (controller proposal: M5, together with source extraction).

## 5. How my context works and what this means for the project

**How it works (observations from this development).**
- In the window simultaneously: system instructions, CLAUDE.md, my memory index, the entire dialogue, and all tool results. Everything that enters the window stays there and is re-read at every step — large outputs (CI logs, diffs) are expensive to keep for the entire session.
- When the window fills up, the early portion is **compressed into a summary**. Details (exact decisions, commit numbers, why a variant was chosen) are lost. What survives is what lives in files. I recovered from the ledger and the stage journal — project memory was not used for this.
- A long session dilutes instructions: a rule from the beginning carries less weight than fresh context. A reminder **at the moment of action** helps (like ZeroAIMemory hooks), not one at the start.
- Subagents start with an empty context: everything they need (constraints, R1–R13 decisions, interfaces from earlier tasks) I had to restate manually in each assignment. They do not receive a memory digest: in Claude Code a subagent has no `SessionStart`.
- Parallel agents in one working copy interfere with each other (shared git), so I ran them sequentially by hand.
- I have a poor sense of time: I built estimates from the actual task durations that I recorded myself.

**What I propose adding in M4.5 (structural).**
1. **Post-compression recovery package.** `SessionStart` arrives with `source: compact|resume` (the field is already passed). For these sources the digest is built in a different order: first open tasks with `next_step` (§2.1), new human answers (§2.2), decisions from the last few days, then Rules. A separate budget — recovery matters more than a general overview.
2. **Task-scoped context package** — `POST /recall {event: "brief", task: "…", budget}`: relevant rules, related decisions, dictionary terms, topic pitfalls, related files — within budget. The agent uses it for subagent assignments (instead of manual restating), and the subagent itself uses it as its first call.
3. **Subagents.** Write to memory with `agent_id`/`agent_type` attribution (the fields are present in hook stdin). A subagent session is a child of the parent session. For Codex — `SubagentStart` with a mini-digest. For Claude Code ⚠️ check whether the assignment of a subagent launch tool (`updatedInput`) can be supplemented in `PreToolUse`. If so, the hook adds the package from item 2 on its own.
4. **Task claiming.** In the task journal (§2.1) — `claimed_by` (session/agent) with a deadline: a second agent sees that the task is already in progress and does not duplicate it.
5. **Read changes, not the whole file.** Re-reading a note with `if_rev` currently returns "unchanged". A "what changed since revision N" mode is needed (section diff) — cheaper than re-reading everything.
6. **Time in tasks.** Task journal entries carry `started_at`/`done_at`. The agent sees actual durations of similar tasks and estimates timelines from data rather than by eye.
