# Overview of claude-note: what to take into ZeroAIMemory

[Documentation](../../README.md) · **English** · [Русский](../../research/2026-11-20-claude-note-review.md)

Date: 2026-11-20. ZeroAIMemory state — `0.0.12-m6.5`, specification v1.25. Stage M6.6 "Run-in shortcomings" is being closed and takes on nothing new, so candidates go to M7 and later. Version claude-note **2.1.29** was investigated, commit `1c1b111` of 2026-11-18 (branch `main`).

## 0. Summary

- claude-note is agent memory in Markdown. After each session a background process submits the transcript `claude -p` and receives typed notes. On every request a hook searches the notes and injects up to four. After a failed "hourly" command it searches for a known fix and marks failures that must not be repeated. At night the search is rechecked on frozen sample questions.
- There is **no** "merge agent" for personal memory into the shared one in the repository. There is only `push` of curated notes going into the inbound of the external Sweat store. Merging and the reviewer agent are their closed service.
- The "nightly self-check" by default is a deterministic search recomputation without model calls, plus a regression flag. The agent only reads the JSON report and fixes notes. Their own "learned memory" experience (2026-10-30) did not pass the acceptance threshold: 52 % versus 60 % for "raw history".
- We are stronger in: the hint **before** the action based on deterministic triggers (claude-note has none at all), budgets (≤ 250 ms and 0–3 lines versus a median of 3.3 s and up to 4 KB), tasks, questions, session snapshot, recovery after compaction, subagents, code map, one server for all machines, Windows.
- They are stronger in: quality checks **on their own memory** (samples, dev/test by write, nightly regression control, "did the agent open what was shown"), three-level `doctor`, failure classes.
- The recommendation is the **plan** outcome: M7 task "Nightly memory check on its own data" (K1 + K3). Alongside it, a small `post-tool` fix (K2: judging by the code and the journal, `grep` with no matches is an "error" for us) and enriching the already planned `doctor` (K4). Agent "memory cleanup" (K5) comes after the candidates in Rules. We do not take automatic note extraction by the model, reranking in the hook, or reporting every miss.

## 1. Goal and method

**Goal.** Examine the claude-note approach in three parts from the owner's wording (notes, hook and recall, nightly evals), plus shared memory and merging. Map each mechanism against ZeroAIMemory ("present", "partial", "absent"), choose what is worth taking, and determine the stage.

**Method.**
- Sources: README, `docs/`, `src/claude_note/` source code, CI, the published learning-cycle study, and the Sweat blog post. A copy of the repository was taken at `git clone --depth 1` into `.tmp/research/claude-note/` (under `.gitignore`) and was only **read**: no scripts, hooks, or installers were run.
- Tags: **[code]** — verified against the sources. **[docs]** — repository documentation. **[blog]** — the article. The quality and latency figures are the authors' claims. We did not reproduce them.
- Our side is specification v1.25 (`docs/specs/2026-10-17-zeroaimemory-tz.md`), protocol `crates/zam-server/src/agent_setup/guide.ru.md`, hook code `crates/zam-cli/src/cmd/hook/`, search `crates/zam-search/src/recall.rs`, `crates/zam-store/src/search.rs`, and the M7 backlog (`zam task list`).
- The 2026-10-28 review (`docs/research/2026-10-28-similar-projects-review.md`) did **not cover** claude-note: it covered claude-mem, graphify, Understand-Anything, ponytail, rtk, headroom, and context-mode. What was taken then (session journal, recovery after compaction, file knowledge on read, "error → fix" pairs, agent A/B, holdout) is not repeated here — it is only cross-checked.

Links to claude-note code below are given as `путь:строки` relative to the permanent link `https://github.com/crimeacs/claude-note/blob/1c1b1110c3ddeb4861f1d9474e6fffb21d8513d7/`. The full list is in section 8.

## 2. How claude-note works

### 2.1. Origin, scale, platform

- A `artemiin/claude-note` fork, MIT license (`README.md:240`, `LICENSE`, `pyproject.toml`). The article's author is Sweat AI: they have about 15,000 notes across the company, of which about 3,489 are engineering ones ([blog] "15,000 Notes Across the Company").
- Python 3.11, standard library only. External tools: QMD (BM25, vectors, and a reranker on Node and node-llama-cpp), Claude CLI for extraction, uv (`README.md:13-14`, `CLAUDE.md:7-8`, `docs/architecture.md:59`). Scheduling is launchd on macOS, and cron or systemd on other systems (`src/claude_note/setup_recall.py:476-481`, `docs/recall.md:267-273`). Locking uses `fcntl` (`src/claude_note/session_tracker.py`, `mutation.py`), so Windows is not supported.
- The store is an Obsidian folder with Markdown, and the index is external QMD. People edit notes in Obsidian.
  (`vault-template/`).

### 2.2. Notes: capture and extraction

- **Capture.** Hooks place events into a local JSONL queue: for Claude Code — `PostToolUse`, `UserPromptSubmit`, `Stop` (10 s each), for Codex — `UserPromptSubmit`, `Stop`, `SessionEnd` (`docs/hook-setup.md:14-17`). In addition there is catch-up transcript parsing, reading Cursor databases, and importing Claude/ChatGPT exports (`README.md:171-181`) [docs].
- **Extraction.** The worker waits 15 s after the last event (`src/claude_note/config.py:172`) and hands the session to `claude -p` (default model — `claude-sonnet-4-5`, `config.py:223`). The prompt includes user requests up to 8,000 characters, assistant outputs up to 12,000, up to 50 tool calls, errors, files, and the list of existing notes (`src/claude_note/synthesizer.py:27-147, 276-375`) [code]. The response is JSON `KnowledgePack` with `create | upsert_block | append | add_links` operations (`docs/synthesis-modes.md:17-19`). Prompt rules: only "useful in a week", when a note already exists — `upsert_block`, not `create`. Claims carry a `proposed` status, and links to source fragments are mandatory.
  (`synthesizer.py:343-372`).
- **Modes:** `log` (no model), `inbox` (for review), `route` (straight into notes, the default).
  (`docs/synthesis-modes.md:1-11`, `config.py:212-213`).
- **Cost:** one model call per completed session ([blog] "Install Claude Note"). Since version 2.1 an external call is allowed only by an explicit sources policy (`egress`). By default — local only and host (`docs/VERIFIED_MEMORY_IMPLEMENTATION.md:47-55`, `src/claude_note/egress.py:1-6`).
- **Manual write:** `remember --type gotcha|pattern|decision|reference|feedback|project`. If a note with the same title exists, the lesson is appended as a dated block, and recall shows the newest block first (`README.md:120-122`, `docs/recall.md:214-235`,
  `src/claude_note/remember.py:1-11`).

### 2.3. Hook and recall

- **Query (`UserPromptSubmit`, Claude Code and Codex)** [docs, code] (`README.md:149-169`,
  `docs/recall.md:49-88`, `src/claude_note/recall.py:182-310`):
  - "subject words" are taken from the query: service words and imperatives ("summarise",
    "build") are discarded, along with paths, URLs, and dates. Compound words (`task-backed`, `config.toml`) are split into parts.
    For a long query **both ends** are kept — "the decisive qualifier is often at the end".
    (`recall.py:225-256`);
  - Query ladder: the full query, then the 5, 3, and 2 most "recognizable" words (with digits, with a capital
    letter not at the start, long ones). Results from all rungs are merged, and the note found
    by several rungs ranks higher (`recall.py:258-293`).
  - Since 2.0 — a "warm" local server (QMD SDK, `127.0.0.1:8182`): the BM25 and vector search rungs
    are merged with RRF (vector weight 2), the threshold for vector-only candidates is 0.40, then a reranker
    Qwen3-Reranker-0.6B over the 12 best (`docs/evals.md:131-161, 176-191`, `recall.py:115-127`).
  - System notifications, slash commands, confirmations, and "fix it" without a subject are filtered out.
    (`recall.py:204-223`, `docs/recall.md:78-83`);
  - For short handwritten Claude Code memory entries (`~/.claude/projects/*/memory/*.md`)
    separate slots are reserved: in BM25 they lose to long notes (`docs/recall.md:73-75`).
  - Up to 4 notes go into the context: title, path, an "evidence" line (revision, lines),
    a fragment up to 260 characters. Header: "these are unverified leads — open the note". Footer: "write a
    lesson via `remember`". The limit is 4096 bytes (`recall.py:104-105, 1448-1480, 1621-1627`).
  - **A miss is declared:** "nothing was found — this does not mean nothing is known, search
    yourself". The authors' argument: silence is indistinguishable from a hook that never ran (`docs/recall.md:39-47, 76-77`).
  - Timeouts: 6 s for search, 8 s for the whole thing, hook timeout 10 s. On failure the request is not blocked, but
    an incomplete result is marked "partial" or "unavailable" (`recall.py:100-101`,
    `docs/recall.md:78-83`, `docs/hook-setup.md:44-48`). Measurements: median 3.3 s, p95 5.3 s with
    the reranker. 0.36 s and 1.3 s without it (`docs/evals.md:136-142`. [blog] "Testing Recall"). After
    tuning — median 2.3 s, p95 3.1 s (`docs/evals.md:187-191`).
- **"Hourly" (`PostToolUse` and `PostToolUseFailure` on `Bash`)** [code] (`docs/recall.md:188-212`,
  `src/claude_note/sentinel.py`):
  - reads **only the exit code**, not the command output. A zero exit code with "error" stdout is not treated as
    an error (this is usually a file read) (`sentinel.py:82-105`). The reason: an early version fired on
    `grep` for a file containing the word `401` "three times in one day" (`docs/developments.md:378-379`).
  - takes the most specific error line, searches for it by ladder and **each identifier separately**
    (`invalid_grant`, `ENOSPC`) (`sentinel.py:258-282`);
  - built-in failure classes with the advice "do not repeat the same command": authentication (401,
    `invalid_grant`), permissions (403, scope), quotas and credits, full disk, 429 (account for `Retry-After`),
    invalid input (400/422) (`sentinel.py:36-58, 190-236`).
  - `expected_nonzero` class: for `grep`, `rg`, `diff`, `cmp`, `test`, exit code 1 without stderr in a simple
    command means "no matches", not a failure (`sentinel.py:208-213, 317-318`).
  - custom rules — `[[sentinel.rules]]` (pattern and advice) in the config. One error — one display per
    session (TTL 300 s, reset on state change) (`sentinel.py:145, 302-333`).
- **Rule in CLAUDE.md and AGENTS.md** "Recall before action", five items, about 200 tokens
  (`setup_recall.py:51-66`).
- **`doctor`**: "configured" (QMD, collections, hooks, index freshness), "verified" (canary in a temporary index, run **installed** hook commands with real inputs), "in use" (share of queries with results and p50 over 7 days) (`docs/recall.md:237-265`). The very first run found an 8-hour gap in index updates caused by a full disk (`docs/recall.md:262-265`).
- **Hook journal** `recall.jsonl`: query hash, its subject words, status, latency, displayed paths, transcript path (`recall.py:1508-1530`).
- **What is missing:** a hook **before** an action (`PreToolUse`), hints for subagents, recovery after compaction — only the listed events are registered (`docs/hook-setup.md:14-17, 38-42`).

### 2.4. Nightly evals: "self-check"

- **Samples** [code] (`docs/evals.md:43-66`, `src/claude_note/evals.py:616-697`). A sample of notes, stratified by type, is sent to Claude CLI. The model writes a question that a colleague would ask, **not yet knowing** about the note: in their own words, without the note title, paths or dates. The label is the note the question was written from, which is known by construction. "Recall never evaluates itself." The share of words taken from the title (`overlap`) is calculated separately: easy questions flatter BM25. The set is frozen. A rebuild starts a new, incomparable series.
- **Dev/test split by note, not by line**: two questions about the same note are always on the same side. Tune settings on dev, report on test (`docs/evals.md:62-66`).
- **`eval run` metrics**: hit@k (the needed note made it into the injected results), MRR, "nothing found", "found but cut off by the limit", injection on unrelated questions, comparison against a single simple search (`docs/evals.md:30-41`).
- **`eval live`** links the hook journal to transcripts: did the agent open the injected note (`Read` or a command with its path) before the next human request. Report: share of opens, "most often not found", "shown but never opened" (`docs/evals.md:77-89`, `evals.py:749-833`).
- **`eval answers`**: one question with memory and without, blind judge, control — the same pair against an unrelated note, where the correct answer is "neither". If the judge says "neither" less than 80 % of the time, the run is flagged as unreliable (`docs/evals.md:91-104`).
- **`eval nightly`** (04:30, no longer than an hour) runs by default with **local searches only, no model calls** (`setup_recall.py:476-479`). Recompute frozen probes and 30 unrelated questions, compare against the median of 5 past runs **with the same settings fingerprint**. Exit code 3 and a red `doctor` when hit@4 on test drops by 8 percentage points or more, or when injection on unrelated questions rises by 10 percentage points (`docs/evals.md:163-174`, `evals.py:997-1045`). Also: a canary on the live search server and offline policy contracts. Real tasks with a model — only via an explicit setting with a model and a `budget_usd` budget (`src/claude_note/evals_cli.py:369-465`).
- **"What to fix"** — deterministic advice by area: ladder, ranking, vocabulary ("add the asker's words to the note"), competing notes ("merge or rename"), noise, latency, usefulness (`evals.py:969-994`). "JSON reports let agents parse failures and fix notes" ([blog] "Testing Recall"). That is, the agent "invents improvements" from the report. There is no automatic self-correction.
- **Results on their store** (October 12, 2026, test, 36 questions): the needed note in the top four — 78 % (28/36, 95 % CI 62–88 %), first — 56 %, without a reranker — 58 %, on unrelated questions — 1 out of 15. Answers "follow the note": in the article 7/10 with memory vs 2/10 without ([blog] "Testing Recall"), in the documentation from an early run — 5/10 vs 3/10 (`docs/evals.md:123-125`). The authors themselves call the results preliminary. The first night found a real bug: with default settings, recall saw only the memory collection, and hit dropped to 7 % (`docs/evals.md:172-174`). The accuracy gain from tuning on dev did not repeat on test, the speed gain did repeat.
  (`docs/evals.md:187-191`).
- **Training cycle** (study 2026-10-30): 5 fictional companies × 12 episodes × 3 arms (180 cells), actor `gpt-4.1-mini`. Success on the first action in transfer episodes: learned memory 13/25 (52 %), growing "raw history" 15/25 (60 %), frozen memory 3/25 (12 %). **The acceptance threshold was not met**. Learned memory made corrections broader than needed more often (7 vs 2) and in two reviewed cases ignored the current correction.
  (`docs/learning-loop-public-study-2026-10-30.md:5, 19-23, 37-41, 65-67`).
- The failure the eval was built for: a partial model load corrupted the embeddings of 992 notes, and the update reported "OK" for five days ([blog] "Testing Recall").

### 2.5. Shared memory and merging

- **`push`** [code]: types `pattern | gotcha | decision | reference | project | literature`. Sessions, folders `private/`, and notes with `share: false` are excluded. 14 kinds of secrets are masked. Receipts are bound to the recipient, organization, sender, store, and content hash. Request — `PUT /api/v1/vault/document`, path `inbox/<человек>/<дата>/<имя>.md`. Schedule — once per day.
  (`README.md:215-219`, `src/claude_note/push.py:1-22, 44`, `privacy_text.py:7-27`,
  `docs/current-system.md:86-88`).
- **Merging in a company is outside the repository**: "Do not claim an external shared merger … is bundled here" (`CLAUDE.md:16`, also `docs/current-system.md:3, 134`, `docs/developments.md:421`). Per the article: laptops submit notes to the company store once per day. The nightly merge adds new entries, skips duplicates, replaces outdated ones, and **routes conflicts to a reviewer agent**. October 11, 2026: 635 new, 329 additions, 54 duplicates, 5 replacements, 71 conflicts. Merged notes retain the access restrictions of their sources ([blog] "Capture, Compound, Recall", "Privacy and Sharing").
- **Lessons for such a merge** [doc] (`docs/current-system.md:102-134`):
  - Three protections against duplication: a journal by recipient, source, and hash. Local state
    recovery. A source tag on the applied change.
  - Tombstones instead of deletion, optimistic revisions, a copy on conflict.
  - Audiences as sets of readers: merging is allowed only if every reader of the target could
    read the source. The filter belongs in database queries, not in the interface.

### 2.6. Entry integrity

- Claims are Markdown entries with `proposed | observed | verified | approved | superseded` statuses and `supersedes | contradicts | depends_on` links. Only a separate HMAC receipt bound to the exact claim text and to unaltered evidence grants authority. An "approved" label in the text grants no rights. The key is local and does not protect against host compromise (`src/claude_note/verified_claims.py:1-22`,
  `docs/VERIFIED_MEMORY_IMPLEMENTATION.md:39-45`, `README.md:30-33`).
- Old notes remain "unverified leads." Automatic replacement of a file written by a human turns into an immutable proposal (`README.md:35-39`,
  `docs/VERIFIED_MEMORY_IMPLEMENTATION.md:45`).

## 3. Mechanism map

"In our solution" notation: **yes** / **partial** / **no**. "No†" means we deliberately do not implement it.

| № | claude-note mechanism | In our solution | Where in our solution | Substantive difference |
|---|---|---|---|---|
| 1 | Hook-based capture into a local queue, full transcript | partially | Event journal `events-<session>.jsonl` (specification §10.7), session snapshot (§10.9) | In our solution, metadata and a text allowlist are used for the snapshot. In theirs, the full hook input and transcript are sent to the model. |
| 2 | Post-session note extraction by the model (`route`, `inbox`) | No† | §2.2 (non-goal), §4.1 item 2. `checkpoint` reminder on `Stop`, "error → fix" pairs (§10.7) | In our solution, the agent writes explicitly in the same session. In theirs, it is a separate `claude -p` call per session. |
| 3 | `gotcha`/`pattern`/`decision`/`reference`/`feedback`/`project` types | available | insight `gotcha·failure·discovery·decision·experiment·pattern` + `certainty` (§7.5) | In our solution, there is also a lifecycle status and reliability attribute. |
| 4 | `remember`: append a dated block to a note with the same heading | Yes, otherwise | Deduplication on write: cosine ≥ 0.90 or heading match → 409 with candidates, `append`/`supersede`/`force` (§7.5) | In our solution, the agent decides by meaning, not by heading match. |
| 5 | Hint on every request | available | `zam hook prompt` → `/recall(prompt)`: 0–3 insight/Rules with score ≥ 0.6, ≤ 250 ms. Empty result — silence (§10.3) | They have up to 4 notes and 4 KB, median 3.3 s |
| 6 | BM25 ladder, tier merging, compound word splitting | Not needed | FTS5 on "any word" (`" OR "`, `crates/zam-store/src/search.rs`), the `unicode61` tokenizer splits `config.toml` on its own; plus dense and sparse | Their problem is conjunction (a single foreign word yields zero), ours is the opposite — "any word" noise (task M7 on the FTS silence flag) |
| 7 | Filter out notifications, confirmations, "fix it" | available | `prompt_gate` (`Relayed`, `NoSubject`), `crates/zam-search/src/recall.rs` | — |
| 8 | Long query: head **and** tail | none | Hints query — first 512 characters (§10.3) | Small candidate K6 |
| 9 | Declare a miss | No† | §2.3 (anti-goal "pollute the context"), §10.3 | Section 5 |
| 10 | Reranker in the query hook | No† | `rerank=off` at `/recall(prompt)`; rerank in an explicit `/search` (§10.3) | 250 ms versus 3.3 s |
| 11 | Hint **before** editing a file or running a command | **They don't have it** | `pre-tool`: `file_glob`, `command_regex`, no network, ≤ 5 ms; file knowledge on read (§10.3, §10.7) | Our advantage: step 3 of the CRLF scenario is impossible for them |
| 12 | "Watchman": search for a fix after a failure | available | `post-tool`: local `error_regex`, then `/recall(post_tool)` with a coverage rule (§10.3) | They also search each error identifier separately |
| 13 | "Do not retry" failure classes (401, quotas, ENOSPC, 429, 400/422) | none | — | K2 |
| 14 | "Code 1 in `grep`/`diff`/`test` is not a failure" | none | `post_tool.rs::error_text` accepts any `PostToolUseFailure.error` | K2: in our shakedown journal there are bare "Exit code <n>" entries with a single fingerprint |
| 15 | Repeat of the same error | available | "loop": on the 3rd occurrence — a line (§10.7, `post_tool.rs::repeat_hint`) | In their case, repeats are suppressed by TTL |
| 16 | The "recall before acting" rule in CLAUDE.md/AGENTS.md | available | v8 block (§14.2), `guide.ru.md` protocol | — |
| 17 | Claude Code memory entries in the shared index | No† | — | Section 5 |
| 18 | Warning about the MEMORY.md limit (200 lines / 25 KB) | none | — | outside its intended purpose. Perhaps only the `doctor` line (K4) |
| 19 | `doctor`: configured / verified / in use, canary | partially | `zam status`, `/health`, `index/status`. Tasks M7 `zam-server doctor` and "live verification of MCP and hooks binding" | K4 |
| 20 | Index update with a lock, deadlines, and a "pulse" | Yes, otherwise | Index inside the server process, queue, `degraded` (§4.1 item 6, §8.1) | In their case, an external `qmd` runs on a schedule — hence the "8 hours" and "992 embeddings" idle periods |
| 21 | Journal of every hook invocation | partially | `usage(recall_shown)`, `session_tokens` token accounting, `hooks.log` without text (§10.3, §10.8) | In their journal there are also query words. In ours, they are deliberately absent |
| 22 | "Did the agent open what was shown", "shown — not opened" | partially | `usage {shown, useful, useless}`, explicit `feedback`, "noisy entries" in the WebUI (§10.5) | In our case, the usefulness signal is only explicit and rare. K3 |
| 23 | Probes against own notes, dev/test against a note | none | Eval on synthetic data: `eval/` (182 notes, 326 queries), `eval/hints.toml`, TS-1/TS-2, `xtask/src/eval/split.rs` (§18.2) | Our methodology is stricter, but not on the owner's data. K1 |
| 24 | Nightly run and a regression flag against the median of 5 comparable runs | none | `cargo xtask eval` manually | K1 |
| 25 | Answers with and without memory, blind judge with control | partially | `cargo xtask ab`: tokens, calls, success. Arms `memory/off`, `holdout` (§18.2) | No judge. K7 (methodology) |
| 26 | Recommendations on "what to fix" based on eval results | none | — | K1 and K5 |
| 27 | Learning cycle: learned memory versus raw history | No† | — | Their result is negative — an argument against auto-extraction |
| 28 | `push` of curated notes with masking and receipts | None (different model) | Shared solution on a single server, participants `rw`/`ro` (§11.6). Scanner `zam-secrets`, Vault (§7.6) | Project memory is shared on our side without copying. There is no shared team memory "on top of projects" |
| 29 | Nightly merge, conflict reviewer agent | None (theirs is not in the repository either) | Deduplication on write (§7.5), `supersede`/`retract`, questions to the user (§7.9), idea analysis by the agent (§7.14). Candidates for Rules — M7 | K5 |
| 30 | Audience on merge: target readers ⊆ source readers | Available for the solution | Access is checked on every request, the participant does not leave the solution space (§11.6) | For future shared team memory, adopt the rule as-is |
| 31 | Assertions with an HMAC receipt bound to the evidence revision | partially | `certainty`: `theorem` only with `data.evidence`, change — revision with `reason`, principal on the server; `axiom` of the agent — "on the agent's conscience" (§7.5); "possibly outdated" when `refs` changes (§7.10) | They lose the right when the evidence changes. We have the same thing for knowledge about code, through link staleness. |
| 32 | Applicability (repository, environment, timeframes) | partially | `area`, `refs.files`, references to symbols, `verified_at`, `revisit_if` (§7.5, §7.10) | There is no "valid until" field. We are not adopting it for now. |
| 33 | Data egress policy to the model (`egress`) | Not needed | There is no LLM on the server. Human and Vault are outside the index (§2.3, §7.1, §7.6) | — |
| 34 | Tasks, questions, ideas, glossary, recovery, subagents, code map, snapshot | **They don't have it** | §7.7–§7.14, §10.7, §10.9 | Our advantage (apart from `open-questions.md` with the LLM filter on their side) |
| 35 | Platform | — | Windows and Linux (§16.3) | They target macOS first (launchd, `fcntl`) |

## 4. Candidates for adoption (ranked by value to cost)

Cost: "small" — one task, "medium" — 2–3 tasks, "high" — a stage. Tokens are a spend within an agent session.

### K1. Nightly memory check on the owner's own data (probes and regressions)

- **What.** (a) A set of probes against the owner's **working** memory: a question and an expected target (`i:`, `n:`, `t:`…). Populated without a model on the server: the agent receives a sample of entries stratified by type and writes questions following the claude-note rules (question before the knowledge entry, in its own words, without paths or dates). Bootstrap without any model at all — queries against the `memory_cache_put` digest cache and their `sources` (`cache` marker: these probes measure stability, not completeness — the labels come from a previous run). Plus about 30 unrelated questions in the set. (b) Splitting dev/test **by target** (we already have `blake3(соль ‖ id)`), the share of words from the title as a separate metric. (c) A run once a day inside the server via the same path as the agent and the hook: `/search mode=brief` and `/recall(prompt)` without counting scores. (d) A regression flag against the median of 5 runs with the same fingerprint: server version, model and quantization, search and hint settings, scorer version, set. (e) Deterministic advice on "what to fix". We already have ready-made tools for them: "not found" → term and alias (`term`), "a neighboring entry won" → `supersede` or merge, "hints on unrelated items" → threshold
  `prompt_min_score`.
- **Benefit.** Silent index corruption on the working server (CPU, HDD, Qdrant; our Qdrant WAL confirmation test already failed on a busy disk — §19, M6.5 result) is caught the same night instead of weeks later. Changes to defaults are verified on the owner's data, not only on `eval/` synthetic data. An honest evaluation of hints against a query on real memory appears: `hints.toml` is synthetic.
- **Cost.** In a session — 0 tokens. A digest line only on regression, up to 30 tokens, at the first session start. One-time probe authoring — one agent session: for claude-note it is about 8 calls of 10 notes each (`docs/evals.md:16`). Our estimate is around 40k tokens. At night on CPU — about 100 `/search` queries, a few minutes. Medium complexity: migration of the probe table outside search, scheduler in the server process, `zam eval probes|report` CLI, WebUI widget, `doctor` line.
- **Risks.** The probes are written by the same model family — the questions flatter. Measures: `overlap` metric, a separate report on "hard" questions, a manual part of the set. A regression may turn out to be noise — the threshold and "median of 5 comparable" are taken from claude-note, but they need to be calibrated against our runs. The probes are the owner's own entries: they are included in a copy, but not in a token-based export.
- **Owner constraints.** Not violated: the LLM work is done by the agent, as when processing ideas (§7.14). The server is deterministic. No external dependencies.
- **Stage — M7**, the main part of the proposed task (section 7).

### K2. Failure classes in `post-tool`: "not a failure" and "do not repeat"

- **What.** (a) **"Expected non-zero exit code"**: `grep`, `rg`, `diff`, `cmp`, `test`, `[` with exit code 1 and no stderr in a simple command (without `|`, `;`, `&&`) are not treated as errors. No `error` event is written to the journal, no "error → fix" pair is opened, no "loop" is counted, and no `/recall(post_tool)` request is made. (b) **"Do not repeat" classes**: 401 and `invalid_grant` (credentials), 403 and scope (permissions), quotas and credits, `ENOSPC` (disk), 429 (account for `Retry-After`), 400/422 (input). One line up to 30 tokens, once per session per class and fingerprint, locally, without network access. Separate rules are not needed: these are ordinary insights with `error_regex` — the mechanism already exists.
- **Argument from our trial run.** In the event journal of this working copy (`.zeroaimemory/cache/events-*.jsonl`), 3 out of 39 `error` events are bare "Exit code <n>" with a single `020c0991…` fingerprint, and one more is `grep -c` output with exit code 1. By the code (`crates/zam-cli/src/cmd/hook/post_tool.rs::error_text` and `failure`), each such case is a `/recall(post_tool)` network call within a 250 ms budget. The server searches FTS by normalized text "Exit code" (`crates/zam-server/src/api/recall/mod.rs`, the "FTS by insight" step; it does not filter out boilerplate error words), so any entry containing the words "exit code" can become an irrelevant hint. A third occurrence per session produces the line "this error has recurred for the 3rd time" (`LOOP_AT = 3`), and `grep` with edits between failure and success forms a false "error → fix" pair — and a reminder at `Stop`. This is a hypothesis based on the code and journal. The first step of the task is a RED test that will confirm or refute it. The signal in Claude Code is `PostToolUseFailure.error` from a single `Exit code 1` line without output and the first word `tool_input.command` from the list. In claude-note it is `exit_code` in `tool_response` (`sentinel.py:208-213`), so our detection method will be its own.
- **Benefit.** Fewer false hints and network calls. A failure that will not disappear on retry is recognized on the first occurrence instead of the third.
- **Cost.** Small: a client-side change, a regex table, tests. Tokens — savings. A new line only for a classified failure. Latency — under 1 ms.
- **Risks.** Misclassification: `grep -q … || exit 1` in a script. Therefore only simple commands and only exit code 1 without stderr, as in claude-note. Built-in advice is knowledge baked into the code. It must be kept in the style of "check before acting," without ready-made recipes.
- **Stage — M7**, a separate small task. It can be recorded immediately as a trial-run note so it is not lost (M6.6 does not cover this).

### K3. Implicit hint usefulness: "did the agent open what was shown"

- **What.** The agent reads the target (`/read`) in the same session and epoch after it was shown as a hint (`session_seen.part = 'recall'`) — the `usage.opened` counter increments by 1. `GET /entries/{id}` returns `usage {shown, opened, useful, useless}`. "Noisy entries" in the WebUI are identified by `shown ≥ N`, `opened = 0`, `useful = 0`. The open rate is in `zam sessions` and the `xtask ab` report. Query text is not stored: "most frequently not found" in our case is only a miss counter per event, without words.
- **Benefit.** Agents rarely set an explicit `feedback`. "Opened" is the only judge-free signal (claude-note argument, `docs/evals.md:79-83`). It feeds K1 (threshold calibration), K5 (cleanup candidates), and the open M7 task on the silence signal.
- **Cost.** Small: one UPDATE on read, a field in the response, a filter in the WebUI. 0 tokens, read latency — fractions of a millisecond.
- **Limitation.** This is a lower bound: the hint line already contains a fragment of up to 60 tokens, and the agent may not open the entry because the fragment was sufficient. Knowledge about a file (`pre-tool` line) is checked the same way, but only if the agent reads the entry by reference.
- **Stage — M7**, as part of the K1 task.

### K4. `doctor` in three levels: configured, verified, used

- **What.** Enrich the already planned M7 tasks "`zam-server doctor`" (`k:01M7GAQQJDEWG9TV3BBTG4GN40`) and "live check of MCP and hooks binding" (`k:01M7GAQQJ7EC1VK3JD5H5C9R4C`) with the claude-note schema:
  - **configured** — server and token, solution, block version, hooks in `.claude/settings.json`, and
    `.codex/hooks.json` (exec form, path and `zam` version), `.mcp.json`.
  - **verified** — run **installed** `zam hook …` commands with real inputs on a canary.
    The server responds by the `doctor` flag without touching `usage` and `session_seen`. `pre-tool` is checked by
    a temporary trigger in process memory. Timing is compared against the budgets in §10.3.
  - **used** — over 7 days by events: calls, share of non-empty hints, p50/p95, errors in
    `hooks.log`, last `session_start`. Index — queue, last successful vectorization,
    Number of Qdrant points versus `embeddings` rows, `degraded`. Last result K1. Replica age.
- **Benefit.** "Hook registered in settings" ≠ "hook works" ≠ "hook helps." claude-note found an 8-hour indexing stall this way on the very first run.
- **Cost.** Small–medium on top of what is already planned. 0 tokens.
- **Stage — M7**, within existing tasks (no new task).

### K5. Agent-driven "memory cleanup" — our analogue of overnight compaction.

- **What.** `memory_recall event=memory_review` package modeled on `idea_review`. The server deterministically assembles candidates:
  - close duplicates — active insights of the same kind and domain with cosine 0.80–0.90 (threshold 0.90
    catches duplicates only at write time);
  - `contradicts` links without permission;
  - stale references not checked for a long time;
  - "noisy" entries per K3;
  - K1 probe failures;
  - solution insights that resemble general knowledge (without paths, domains, or project terms) — candidate for
    Knowledge.
  The agent applies `supersede`, `append`, `retract`, `triggers`, `term`. Everything concerning `axiom` and human decisions is turned into `question` — like "conflicts → reviewer" in Sweat. Run as a digest line no more than once a week (up to 25 tokens) or by explicit command.
- **Lessons from claude-note.** Their training cycle showed that automatic consolidation makes corrections broader than needed and loses still-valid exceptions. Therefore — only explicit operations with a reason, history is not deleted (which is already the case for us), and the protocol includes the rule "a correction does not cancel a confirmed exception."
- **Cost.** Medium: package assembler, transitions, protocol section, possibly a new operation for moving an insight between a solution and Knowledge (Vault `move` has it, journal entries do not). In a session — only at run time, roughly 10–30k tokens per review.
- **Stage — M7 after candidates in Rules** (`k:01M7GAQQGBERPTY57K706BBTBS`): they share the mechanism "agent proposes — human approves."

### K6. FTS silence signals on "recognizable" words. Head and tail of a long query.

- **What.** Into the open M7 task "alternative FTS-only silence signal for prompt hints" (`k:01M7GAQQKDE4EAJH74ND19WPX2`) — hypotheses from the claude-note ladder:
  - coverage of the 2–3 **most recognizable** words of the query (digits, uppercase not at the start, length, IDF from
    FTS5 statistics) instead of the share of all words;
  - number of "steps" at which an entry was found. Separately — for queries longer than 512 characters, take the head and tail (and identifiers from the middle), not only the head (`recall.py:225-256, 296-310`).
- **Benefit.** No model, on a CPU server and in `degraded` mode. Currently FTS-only silence is 0.267 against a target of 0.7 (§18.2).
- **Cost.** Small. 0 tokens. Selection rule — before the run on `hints.toml`, as accepted.
- **Stage — M7**, within the existing task.

### K7. Methodology: judge with controls and "first action"

- **What.** For the task "After M7: calibrate defaults on a real large owner task and agent A/B" (`k:01M7GAQQKJET4BRZSHA23AZCK3`):
  - if an LLM judge appears — control pairs with an unrelated entry ("none" ≥ 80 %, otherwise
    the run is unreliable) and a judge from a different model family;
  - the main metric is the success of the **first** action, not the final one: the final one saturates with repeats.
    (`docs/learning-loop-public-study-2026-10-30.md:19-23`);
  - Denominators — all planned cells, including failures.
- **Cost.** Zero in code right now. **Stage — after M7.**

## 5. What we deliberately leave out and why

- **Model extraction of notes from transcripts** (`route`/`inbox` modes). It contradicts §2.2 and the principle "no LLM on the server" (§4.1 item 2). The entire transcript goes to the model — claude-note itself wrapped this in policy `egress`. Every session costs an extra model call. Most importantly, their own research showed no benefit: learned memory is worse than raw history (52 % versus 60 %) and makes corrections broader than needed. Our path — explicit writes by the agent during the session, the `checkpoint` reminder, and "error → fix" detectors — remains justified. Reconsideration is possible only through the `proposed` draft mode (§10.6, v2), where the agent forms the entry and a human approves it.
- **Reranker in the request hook.** Median 3.3 s versus our budget of 250 ms and the anti-goals "hooks slower than 300 ms" (§2.3). Reranking stays in the explicit `memory_search`.
- **Announcing every miss.** In claude-note this costs about 100 tokens per request with no findings. For us, hints stay silent by default (§10.3), the block requires `memory_search` before the task, and the startup digest itself shows that the hooks are alive. The argument that "silence reads as 'nothing is known'" is reasonable, but it must be verified by measurement, not by faith. A possible follow-up for the agent A/B after M7 — a short miss line only for queries with 3+ content words.
- **Query words in the hook journal** (`recall.jsonl` stores content words). It contradicts the principle "metadata, not content" (§10.7). Counters are enough for K3.
- **Claude Code memory entries in our index** (reserved slots for `~/.claude/projects/*/memory`). This is a second source of truth alongside our memory, and it sits outside attribution and revisions. If the owner needs it, a one-time explicit import into the solution notes is more appropriate.
- **`push` for external inbound and external merging.** Our model is a single server with shared project memory and no copying (§11.6). We have no team-wide memory "across projects." This is a possible v2 topic (owner question 1). If it appears, we take the lessons from section 2.5: target audience ⊆ source audience, three protections against duplicates, conflict → to a human.
- **HMAC receipts for assertions and the `egress` policy.** They solve problems of a local file store without a permissions server. We have permissions and history on the server, and no LLM on the server.
- **QMD, Obsidian store, launchd, Python** as dependencies — against self-sufficiency and Rust. Only algorithms are borrowed (section 6).
- **Warning about the MEMORY.md limit.** This is a Claude Code property, not ours. Except perhaps for a `doctor` line (K4), if the owner wants it.

## 6. License

claude-note is MIT (`LICENSE`; `pyproject.toml`: `license = "MIT"`; the `skills/ingest` skill — with its own `LICENSE`). Our project is also MIT. Porting algorithms to Rust is acceptable: the content word and ladder rules, the failure classifier, and the gap and regression rules. If a substantial part of the text is ported (for example, the `sentinel.py:36-58, 190-236` regex class table for failures or the `evals.py:616-628` gap rule text), the MIT attribution notice must be kept in the source or in the license summary. There is no code that would need to be taken verbatim: everything listed is easier to write from scratch based on the description. No library audit is needed — the candidates require no new dependencies.

## 7. Proposal for the plan and questions for the owner

**Outcome of the review — `plan`.** New M7 task "Nightly memory check on our own data: probes, search and hint regressions, 'did the agent open the hint'" (K1 + K3). The step plan is in `.tmp/m66/idea-review/task-body.md` (outside git; it moves into the task body when the task is created). Alongside:

| Candidate | Where | New task? |
|---|---|---|
| K1, K3 | M7 | Yes — primary |
| K2 | M7 | Yes — minor (start with the RED test for "Exit code 1" in `grep`). Before filing — a shakedown note |
| K4 | M7 | No — in `k:01M7GAQQJDEWG9TV3BBTG4GN40` and `k:01M7GAQQJ7EC1VK3JD5H5C9R4C` |
| K5 | M7 after `k:01M7GAQQGBERPTY57K706BBTBS` | Yes — later, as a shared mechanism with candidates for Rules |
| K6 | M7 | No — in `k:01M7GAQQKDE4EAJH74ND19WPX2` |
| K7 | After M7 | No — in `k:01M7GAQQKJET4BRZSHA23AZCK3` |

**Questions for the owner** (one at a time, with an explanation):

1. *Do we need shared team memory across projects?* Currently there is only per-project memory: it is visible to participants you have approved. Sweat also has a "company brain" — knowledge from all projects and all people, where the nightly agent consolidates personal lessons. If this is needed (for example, for colleagues), it is a separate large topic for v2. If not — the lessons from section 2.5 are simply stored for the future.
2. *Can the agent write probe questions about working memory in a single pass?* The nightly check (K1) asks the server questions that memory must answer correctly, and flags it if answers have degraded. The agent writes the questions in one session (about 40K tokens). Without this, only questions from the digest cache and manual ones remain: they are free, but catch only degradation, not overall completeness.
3. *At what time should the nightly check run on the production memory server?* It takes only a few minutes of CPU time. The default is 04:30 server time, with a toggle switch.

## 8. Sources

Repository: https://github.com/crimeacs/claude-note, commit `1c1b1110c3ddeb4861f1d9474e6fffb21d8513d7` (2026-11-18). Permanent file links — following the `https://github.com/crimeacs/claude-note/blob/1c1b1110c3ddeb4861f1d9474e6fffb21d8513d7/<path>#L<a>-L<b>` pattern:

- `README.md` (L13-14, L30-39, L60-66, L95-105, L120-122, L126-147, L149-169, L171-181, L215-219, L240)
- `CLAUDE.md` (L7-8, L16, L22)
- `LICENSE`, `pyproject.toml`
- `docs/architecture.md` (L5-34, L59)
- `docs/synthesis-modes.md` (L1-19)
- `docs/hook-setup.md` (L14-17, L34-53)
- `docs/recall.md` (L16-47, L49-88, L188-212, L214-235, L237-265, L267-273)
- `docs/evals.md` (L16, L22-66, L77-104, L106-129, L131-161, L163-174, L176-195, L197-205, L207-326)
- `docs/current-system.md` (L3, L75-90, L102-134, L159-175)
- `docs/VERIFIED_MEMORY_IMPLEMENTATION.md` (L11-27, L39-59)
- `docs/MEMORY_OWNERSHIP.md`
- `docs/developments.md` (L355-379, L408-421)
- `docs/learning-loop-public-study-2026-10-30.md` (L5, L19-23, L37-41, L65-67)
- `experiments/learning_curve/README.md`
- `src/claude_note/recall.py` (L93-130, L182-310, L1448-1480, L1508-1530, L1561-1588, L1598-1629)
- `src/claude_note/sentinel.py` (L1-15, L36-58, L82-105, L145, L190-236, L258-282, L302-333)
- `src/claude_note/evals.py` (L616-697, L749-833, L969-1045)
- `src/claude_note/evals_cli.py` (L369-465)
- `src/claude_note/setup_recall.py` (L51-66, L476-481)
- `src/claude_note/synthesizer.py` (L27-147, L276-375)
- `src/claude_note/config.py` (L172, L212-223)
- `src/claude_note/push.py` (L1-22, L44), `src/claude_note/privacy_text.py` (L7-27)
- `src/claude_note/remember.py` (L1-11), `src/claude_note/verified_claims.py` (L1-22),
  `src/claude_note/egress.py` (L1-6)
- `.github/workflows/learning-loop.yml`

Article: A. Novoselov, "Memory Engineering: Building Sweat's Company Brain", 2026-10-12 — https://getsweat.ai/blog/claude-note-recall/; sections "15,000 Notes Across the Company",
«Repeating a 54-Minute Mistake», «Capture, Compound, Recall», «Finding the Relevant Note» («When a
Command Fails»), «Testing Recall», «Privacy and Sharing», «Install Claude Note».

Our side: Specification v1.25 — §2.2, §2.3, §4.1, §7.1, §7.5, §7.10, §7.14, §10.3, §10.5–§10.9, §11.6,
§14.2, §18.2, §19; `crates/zam-server/src/agent_setup/guide.ru.md`;
`crates/zam-cli/src/cmd/hook/post_tool.rs` (`error_text`, `failure`, `repeat_hint`);
`crates/zam-search/src/recall.rs` (`prompt_gate`, `subject_terms`, `error_terms`);
`crates/zam-store/src/search.rs`; `crates/zam-store/migrations/user/0002_notes.sql`
(`unicode61`). Overview `docs/research/2026-10-28-similar-projects-review.md`. M7 backlog (`zam task list`, 2026-11-20).
